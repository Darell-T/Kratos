mod account;
mod actor;
mod approvals;
mod commands;
mod connection;
mod incoming;
pub mod policy;
mod profiles;
mod queue;
mod recovery;
mod room;
#[cfg(windows)]
mod sandbox;
mod servers;
mod settings;
mod threads;
mod turns;
mod wire;

use std::path::PathBuf;
use std::time::Duration;

use kratos_command_safety::DangerousCommandPlatform;
use kratos_protocol::{CommandResult, Message, MessageId, Skill, ThreadId};
use kratos_store::StoreError;
use tokio::sync::mpsc;

use crate::hub::Hub;
use crate::mcp::McpServer;
use crate::providers::ProviderError;
use crate::providers::commands::{CommandClient, forward_common_methods};
use crate::store_thread::StoreThread;
use crate::usage::{LimitStop, UsageTracker};

pub use crate::providers::ProtectedFolders;

#[derive(Clone, Debug)]
pub struct CodexSettings {
    pub program: PathBuf,
    pub extra_args: Vec<std::ffi::OsString>,
    pub env_set: Vec<(std::ffi::OsString, std::ffi::OsString)>,
    pub server_folder: PathBuf,
    pub protected: ProtectedFolders,
    pub stop_timeout: Duration,
    pub request_timeout: Duration,
    pub platform: DangerousCommandPlatform,
    pub mcp: Option<McpServer>,
}

#[derive(Clone)]
pub struct CodexProvider {
    commands: CommandClient<actor::Command>,
}

const QUEUED_COMMANDS: usize = 64;

pub async fn start(
    settings: CodexSettings,
    hub: Hub,
    store: StoreThread,
    usage: UsageTracker,
    limit_stops: mpsc::UnboundedSender<LimitStop>,
) -> Result<CodexProvider, StoreError> {
    let (commands, inbox) = mpsc::channel(QUEUED_COMMANDS);
    let (actor, uncertain) =
        actor::Actor::recover(settings, hub, store, usage, limit_stops).await?;
    tokio::spawn(actor.run(inbox, uncertain));
    Ok(CodexProvider {
        commands: CommandClient::new(commands),
    })
}

impl CodexProvider {
    forward_common_methods!();

    pub async fn discard(
        &self,
        thread_id: ThreadId,
        message_id: MessageId,
    ) -> Result<Message, ProviderError> {
        self.commands
            .ask(|reply| {
                actor::Command::Deferrable(actor::DeferrableCommand::Discard {
                    thread_id,
                    message_id,
                    reply,
                })
            })
            .await
    }

    pub async fn skills(&self, thread_id: ThreadId) -> Result<Vec<Skill>, ProviderError> {
        self.commands
            .ask(|reply| {
                actor::Command::Deferrable(actor::DeferrableCommand::Skills { thread_id, reply })
            })
            .await
    }

    pub async fn run_command(
        &self,
        thread_id: ThreadId,
        command: Vec<String>,
        timeout: Duration,
    ) -> Result<CommandResult, ProviderError> {
        self.commands
            .ask(|reply| {
                actor::Command::Deferrable(actor::DeferrableCommand::Run {
                    thread_id,
                    command,
                    timeout,
                    reply,
                })
            })
            .await
    }

    pub async fn refresh_usage(&self) -> Result<(), ProviderError> {
        self.commands
            .ask(|reply| {
                actor::Command::Deferrable(actor::DeferrableCommand::RefreshUsage { reply })
            })
            .await
    }

    pub async fn shutdown(&self) {
        self.commands
            .shutdown(|reply| actor::Command::Shutdown { reply })
            .await;
    }
}
