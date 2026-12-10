use kratos_protocol::{ContinuationId, Provider, ThreadId, ThreadSkills};

use super::claude::ClaudeProvider;
use super::codex::CodexProvider;
use super::{Continued, ProviderError};

const NO_CODEX_SLASH_COMMANDS: &str =
    "Codex's app-server protocol does not list its slash commands, so Kratos cannot offer them";

const CLAUDE_COMMANDS_FROM_USER_SETTINGS: &str = "Kratos loads only your Claude settings, so a project's own slash commands and skills are not listed";

#[derive(Clone)]
pub struct Providers {
    pub codex: Result<CodexProvider, String>,
    pub claude: Result<ClaudeProvider, String>,
}

impl Providers {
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
        let runs = match self {
            Agent::Codex(codex) => codex.runs_background_work(thread_id.clone()).await?,
            Agent::Claude(claude) => claude.runs_background_work(thread_id.clone()).await?,
        };
        if runs {
            return Err(ProviderError::Conflict(format!(
                "Thread {thread_id} cannot be archived while it runs a background command, such \
                 as a dev server. Ask its agent to stop the command, then archive the thread"
            )));
        }
        Ok(())
    }

    pub(crate) async fn close_archived(&self, thread_id: ThreadId) -> Result<(), ProviderError> {
        match self {
            Agent::Codex(codex) => codex.close_archived(thread_id).await,
            Agent::Claude(claude) => claude.close_archived(thread_id).await,
        }
    }

    pub(crate) async fn continue_thread(
        &self,
        thread_id: ThreadId,
        continuation_id: ContinuationId,
    ) -> Result<Continued, ProviderError> {
        match self {
            Agent::Codex(codex) => codex.continue_thread(thread_id, continuation_id).await,
            Agent::Claude(claude) => claude.continue_thread(thread_id, continuation_id).await,
        }
    }
}
