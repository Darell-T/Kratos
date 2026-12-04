//! The Kratos engine on this machine, which runs real agents. A thread whose agent the engine drives (Claude or
//! Codex) is sent there and followed live; any other runs the sample turn. Every call here blocks on the network, so
//! callers run them off the window's thread.

use std::{env, path::Path, thread, time::Duration};

use kratos_api_client::{Client, ClientError, Followed};
use kratos_protocol::{
    ApprovalDecision, ApprovalId, CreateThread, CreateWorkspace, DEFAULT_PORT, DecideApproval,
    HOME_VAR, MessageInput, Permission, Provider as EngineProvider, RequiredText, SendMessage, Seq,
    ThreadId, ThreadSettings, Workspace, engine_home, routes,
};

use crate::{access::Access, provider::Provider, threads::Thread};

/// How long the follower waits on a quiet socket before checking whether the window still listens.
const QUIET: Duration = Duration::from_secs(1);

#[derive(Clone)]
pub(crate) struct Engine {
    client: Client,
}

/// What a thread asks the engine to run.
pub(crate) struct Order {
    pub(crate) provider: EngineProvider,
    pub(crate) settings: ThreadSettings,
}

impl Engine {
    /// The engine at its usual address, if it answers.
    pub(crate) fn local() -> Option<Self> {
        let home = engine_home(env::var_os(HOME_VAR), env::home_dir().as_deref())?;
        let client = Client::new(&format!("http://127.0.0.1:{DEFAULT_PORT}"))
            .ok()?
            .with_token_from(&home);
        let alive = client
            .get(routes::HEALTH)
            .is_ok_and(|reply| reply.status == 200);
        alive.then_some(Self { client })
    }

    /// Starts a thread for `folder` and sends it the first message.
    pub(crate) fn start(
        &self,
        folder: &Path,
        title: &str,
        order: Order,
        text: &str,
    ) -> Result<ThreadId, ClientError> {
        let workspace = self.workspace(folder)?;
        let thread = self.client.create_thread(&CreateThread {
            workspace_id: workspace.id,
            title: required(title, "New thread"),
            provider: order.provider,
            settings: Some(order.settings),
            place: None,
        })?;
        self.send(&thread.id, text)?;
        Ok(thread.id)
    }

    /// Sends another message to a thread the engine runs.
    pub(crate) fn send(&self, thread: &ThreadId, text: &str) -> Result<(), ClientError> {
        let message = SendMessage {
            message_id: None,
            input: vec![MessageInput::Text {
                text: required(text, "Continue"),
            }],
        };
        self.client
            .post(&routes::thread_messages(thread), &message)?
            .parse::<serde_json::Value>()
            .map(drop)
    }

    pub(crate) fn stop(&self, thread: &ThreadId) -> Result<(), ClientError> {
        self.client
            .post(&routes::thread_stop(thread), &serde_json::json!({}))
            .map(drop)
    }

    pub(crate) fn decide(
        &self,
        approval: &ApprovalId,
        decision: ApprovalDecision,
    ) -> Result<(), ClientError> {
        self.client
            .post(&routes::approval(approval), &DecideApproval { decision })
            .map(drop)
    }

    /// Everything the engine reports for `thread` from its start, on a background thread, until the receiver is
    /// dropped.
    pub(crate) fn follow(&self, thread: ThreadId) -> async_channel::Receiver<Followed> {
        let (sender, receiver) = async_channel::unbounded();
        let mut follower = self.client.follow(thread, Seq::BEFORE_FIRST);
        thread::spawn(move || {
            while !sender.is_closed() {
                match follower.next(QUIET) {
                    Ok(followed) => {
                        if sender.send_blocking(followed).is_err() {
                            return;
                        }
                    }
                    Err(ClientError::TimedOut(_)) => {}
                    Err(_) => return,
                }
            }
        });
        receiver
    }

    /// The engine's workspace for `folder`, registering it the first time.
    fn workspace(&self, folder: &Path) -> Result<Workspace, ClientError> {
        let path = folder.to_string_lossy().into_owned();
        let known: Vec<Workspace> = self.client.get(routes::WORKSPACES)?.parse()?;
        if let Some(workspace) = known.into_iter().find(|workspace| workspace.path == path) {
            return Ok(workspace);
        }
        let name = folder
            .file_name()
            .map_or_else(|| path.clone(), |name| name.to_string_lossy().into_owned());
        self.client.create_workspace(&CreateWorkspace {
            name: required(&name, "Project"),
            path: required(&path, "."),
        })
    }
}

/// What the engine needs to run `thread`, if it drives the thread's agent.
pub(crate) fn order(thread: &Thread) -> Option<Order> {
    let provider = match thread.model.subscription {
        Provider::Claude => EngineProvider::Claude,
        Provider::OpenAi => EngineProvider::Codex,
        Provider::Grok | Provider::Cursor => return None,
    };
    let permission = match thread.access {
        Access::Ask => Permission::AskMe,
        Access::Approve => Permission::ApproveForMe,
        Access::Yolo => Permission::FullAccess,
    };
    let model = model_alias(provider, thread.model.name).and_then(RequiredText::new);
    Some(Order {
        provider,
        settings: ThreadSettings {
            model,
            permission,
            plan_mode: thread.plan,
            ..ThreadSettings::default()
        },
    })
}

/// The name the agent's CLI takes for a model the picker names, or none to run the CLI's default.
fn model_alias(provider: EngineProvider, name: &str) -> Option<&'static str> {
    let name = name.to_lowercase();
    match provider {
        EngineProvider::Claude => ["opus", "sonnet", "haiku"]
            .into_iter()
            .find(|alias| name.contains(alias)),
        EngineProvider::Codex => None,
    }
}

fn required(text: &str, fallback: &str) -> RequiredText {
    RequiredText::new(text.trim())
        .or_else(|| RequiredText::new(fallback))
        .expect("the fallback is not blank")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_claude_model_runs_by_the_cli_alias_and_others_by_default() {
        assert_eq!(
            model_alias(EngineProvider::Claude, "Opus 5.5"),
            Some("opus")
        );
        assert_eq!(
            model_alias(EngineProvider::Claude, "Haiku 5.5"),
            Some("haiku")
        );
        assert_eq!(model_alias(EngineProvider::Claude, "Mythos"), None);
        assert_eq!(model_alias(EngineProvider::Codex, "GPT-5.5"), None);
    }
}
