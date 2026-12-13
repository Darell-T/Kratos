use std::collections::BTreeMap;

use kratos_protocol::{
    AccessLimit, ApprovalDecision, ApprovalId, ApprovalOutcome, ContinuationId, Message, MessageId,
    MessageInput, MessageOrigin, Provider, QuestionId, QuestionOutcome, ThreadId, ThreadSettings,
    ThreadSkills,
};
use kratos_store::StoreError;
use tokio::sync::mpsc;

use super::claude::{self, ClaudeProvider, ClaudeSettings};
use super::codex::{self, CodexProvider, CodexSettings};
use super::{Continued, ProviderError, Sent};
use crate::hub::Hub;
use crate::store_thread::StoreThread;
use crate::usage::{LimitStop, UsageTracker};

const NO_CODEX_SLASH_COMMANDS: &str =
    "Codex's app-server protocol does not list its slash commands, so Kratos cannot offer them";

const CLAUDE_COMMANDS_FROM_USER_SETTINGS: &str = "Kratos loads only your Claude settings, so a project's own slash commands and skills are not listed";

#[derive(Clone)]
pub struct Providers {
    pub codex: Result<CodexProvider, String>,
    pub claude: Result<ClaudeProvider, String>,
}

impl Providers {
    pub async fn start_all(
        codex_settings: Result<CodexSettings, String>,
        claude_settings: Result<ClaudeSettings, String>,
        hub: &Hub,
        store: &StoreThread,
        usage: &UsageTracker,
        limit_stops: mpsc::UnboundedSender<LimitStop>,
    ) -> Result<Providers, StoreError> {
        let codex = match codex_settings {
            Ok(settings) => Ok(codex::start(
                settings,
                hub.clone(),
                store.clone(),
                usage.clone(),
                limit_stops.clone(),
            )
            .await?),
            Err(missing) => {
                eprintln!("Codex threads are unavailable: {missing}");
                Err(missing)
            }
        };
        let claude = match claude_settings {
            Ok(settings) => Ok(claude::start(
                settings,
                hub.clone(),
                store.clone(),
                usage.clone(),
                limit_stops,
            )
            .await?),
            Err(missing) => {
                eprintln!("Claude threads are unavailable: {missing}");
                Err(missing)
            }
        };
        Ok(Providers { codex, claude })
    }

    pub async fn shutdown(&self) {
        if let Ok(claude) = &self.claude {
            claude.shutdown().await;
        }
        if let Ok(codex) = &self.codex {
            codex.shutdown().await;
        }
    }

    pub(crate) fn agent(&self, provider: Provider) -> Result<Agent<'_>, String> {
        match provider {
            Provider::Codex => self.codex.as_ref().map(Agent::Codex),
            Provider::Claude => self.claude.as_ref().map(Agent::Claude),
        }
        .map_err(Clone::clone)
    }

    pub fn none_running(&self) -> bool {
        self.codex.is_err() && self.claude.is_err()
    }
}

pub(crate) enum Agent<'a> {
    Codex(&'a CodexProvider),
    Claude(&'a ClaudeProvider),
}

macro_rules! delegate {
    ($self:ident, $method:ident($($arg:expr),* $(,)?)) => {
        match $self {
            Agent::Codex(provider) => provider.$method($($arg),*).await,
            Agent::Claude(provider) => provider.$method($($arg),*).await,
        }
    };
}

impl Agent<'_> {
    pub(crate) async fn refresh_usage(&self, thread_id: &ThreadId) -> Result<(), ProviderError> {
        match self {
            Agent::Codex(codex) => codex.refresh_usage().await,
            Agent::Claude(claude) => claude.refresh_usage(thread_id.clone()).await,
        }
    }

    pub(crate) async fn skills(&self, thread_id: ThreadId) -> Result<ThreadSkills, ProviderError> {
        Ok(match self {
            Agent::Codex(codex) => ThreadSkills {
                skills: codex.skills(thread_id).await?,
                slash_commands: Vec::new(),
                slash_commands_gap: Some(NO_CODEX_SLASH_COMMANDS.to_owned()),
            },
            Agent::Claude(claude) => ThreadSkills {
                skills: Vec::new(),
                slash_commands: claude.slash_commands(thread_id).await?,
                slash_commands_gap: Some(CLAUDE_COMMANDS_FROM_USER_SETTINGS.to_owned()),
            },
        })
    }

    pub(crate) async fn refuse_while_running(
        &self,
        thread_id: ThreadId,
    ) -> Result<(), ProviderError> {
        if delegate!(self, runs_background_work(thread_id.clone()))? {
            return Err(ProviderError::Conflict(format!(
                "Thread {thread_id} cannot be archived while it runs a background command, such \
                 as a dev server. Ask its agent to stop the command, then archive the thread"
            )));
        }
        Ok(())
    }

    pub(crate) async fn close_archived(&self, thread_id: ThreadId) -> Result<(), ProviderError> {
        delegate!(self, close_archived(thread_id))
    }

    pub(crate) async fn continue_thread(
        &self,
        thread_id: ThreadId,
        continuation_id: ContinuationId,
    ) -> Result<Continued, ProviderError> {
        delegate!(self, continue_thread(thread_id, continuation_id))
    }

    pub(crate) async fn decide(
        &self,
        id: ApprovalId,
        decision: ApprovalDecision,
    ) -> Result<ApprovalOutcome, ProviderError> {
        delegate!(self, decide(id, decision))
    }

    pub(crate) async fn answer(
        &self,
        id: QuestionId,
        answers: BTreeMap<String, Vec<String>>,
        limit: Option<AccessLimit>,
    ) -> Result<QuestionOutcome, ProviderError> {
        delegate!(self, answer(id, answers, limit))
    }

    pub(crate) async fn send(
        &self,
        thread_id: ThreadId,
        message_id: MessageId,
        input: Vec<MessageInput>,
        origin: MessageOrigin,
    ) -> Result<Sent, ProviderError> {
        delegate!(self, send(thread_id, message_id, input, origin))
    }

    pub(crate) async fn steer(
        &self,
        thread_id: ThreadId,
        message_id: MessageId,
    ) -> Result<Message, ProviderError> {
        delegate!(self, steer(thread_id, message_id))
    }

    pub(crate) async fn remove(
        &self,
        thread_id: ThreadId,
        message_id: MessageId,
    ) -> Result<Message, ProviderError> {
        delegate!(self, remove(thread_id, message_id))
    }

    pub(crate) async fn retry(
        &self,
        thread_id: ThreadId,
        message_id: MessageId,
    ) -> Result<Message, ProviderError> {
        delegate!(self, retry(thread_id, message_id))
    }

    pub(crate) async fn discard(
        &self,
        thread_id: ThreadId,
        message_id: MessageId,
    ) -> Result<Message, ProviderError> {
        delegate!(self, discard(thread_id, message_id))
    }

    pub(crate) async fn check_settings(
        &self,
        settings: ThreadSettings,
    ) -> Result<(), ProviderError> {
        delegate!(self, check_settings(settings))
    }

    pub(crate) async fn stop(&self, thread_id: ThreadId) -> Result<(), ProviderError> {
        delegate!(self, stop(thread_id))
    }

    pub(crate) async fn resume(&self, thread_id: ThreadId) -> Result<(), ProviderError> {
        delegate!(self, resume(thread_id))
    }

    pub(crate) async fn set_settings(
        &self,
        thread_id: ThreadId,
        settings: ThreadSettings,
    ) -> Result<(), ProviderError> {
        delegate!(self, set_settings(thread_id, settings))
    }

    pub(crate) async fn access(&self, thread_id: ThreadId) -> Result<AccessLimit, ProviderError> {
        delegate!(self, access(thread_id))
    }
}
