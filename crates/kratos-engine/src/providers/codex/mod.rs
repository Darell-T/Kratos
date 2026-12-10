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

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use kratos_command_safety::DangerousCommandPlatform;
use kratos_protocol::{
    AccessLimit, ApprovalDecision, ApprovalId, ApprovalOutcome, CommandResult, ContinuationId,
    Message, MessageId, MessageInput, MessageOrigin, QuestionId, QuestionOutcome, Skill, ThreadId,
    ThreadSettings,
};
use kratos_store::StoreError;
use tokio::sync::{mpsc, oneshot};

use crate::hub::Hub;
use crate::mcp::McpServer;
use crate::providers::{Continued, MAX_PENDING_MESSAGES, ProviderError, Sent};
use crate::store_thread::StoreThread;
use crate::usage::{LimitStop, UsageTracker};

pub use profiles::ProtectedFolders;
pub(crate) use profiles::{resolve_destination, sandbox_may_write};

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
    commands: mpsc::Sender<actor::Command>,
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
    Ok(CodexProvider { commands })
}

impl CodexProvider {
    async fn ask<T>(
        &self,
        command: impl FnOnce(oneshot::Sender<Result<T, ProviderError>>) -> actor::Command,
    ) -> Result<T, ProviderError> {
        let (reply, result) = oneshot::channel();
        self.commands
            .send(command(reply))
            .await
            .map_err(|_| ProviderError::Stopped)?;
        result.await.map_err(|_| ProviderError::Stopped)?
    }

    pub async fn send(
        &self,
        thread_id: ThreadId,
        message_id: MessageId,
        input: Vec<MessageInput>,
        origin: MessageOrigin,
    ) -> Result<Sent, ProviderError> {
        self.ask(|reply| actor::Command::Send {
            thread_id,
            message_id,
            input,
            origin,
            reply,
        })
        .await
    }

    pub async fn steer(
        &self,
        thread_id: ThreadId,
        message_id: MessageId,
    ) -> Result<Message, ProviderError> {
        self.ask(|reply| actor::Command::Steer {
            thread_id,
            message_id,
            reply,
        })
        .await
    }

    pub async fn remove(
        &self,
        thread_id: ThreadId,
        message_id: MessageId,
    ) -> Result<Message, ProviderError> {
        self.ask(|reply| actor::Command::Remove {
            thread_id,
            message_id,
            reply,
        })
        .await
    }

    pub async fn retry(
        &self,
        thread_id: ThreadId,
        message_id: MessageId,
    ) -> Result<Message, ProviderError> {
        self.ask(|reply| actor::Command::Retry {
            thread_id,
            message_id,
            reply,
        })
        .await
    }

    pub async fn discard(
        &self,
        thread_id: ThreadId,
        message_id: MessageId,
    ) -> Result<Message, ProviderError> {
        self.ask(|reply| {
            actor::Command::Deferrable(actor::DeferrableCommand::Discard {
                thread_id,
                message_id,
                reply,
            })
        })
        .await
    }

    pub async fn stop(&self, thread_id: ThreadId) -> Result<(), ProviderError> {
        self.ask(|reply| actor::Command::Stop { thread_id, reply })
            .await
    }

    pub async fn resume(&self, thread_id: ThreadId) -> Result<(), ProviderError> {
        self.ask(|reply| actor::Command::Resume { thread_id, reply })
            .await
    }

    pub async fn set_settings(
        &self,
        thread_id: ThreadId,
        settings: ThreadSettings,
    ) -> Result<(), ProviderError> {
        self.ask(|reply| actor::Command::SetSettings {
            thread_id,
            settings,
            reply,
        })
        .await
    }

    pub(crate) async fn check_settings(
        &self,
        settings: ThreadSettings,
    ) -> Result<(), ProviderError> {
        self.ask(|reply| actor::Command::CheckSettings { settings, reply })
            .await
    }

    pub async fn access(&self, thread_id: ThreadId) -> Result<AccessLimit, ProviderError> {
        self.ask(|reply| actor::Command::Access { thread_id, reply })
            .await
    }

    pub async fn runs_background_work(&self, thread_id: ThreadId) -> Result<bool, ProviderError> {
        self.ask(|reply| actor::Command::RunsBackgroundWork { thread_id, reply })
            .await
    }

    pub async fn close_archived(&self, thread_id: ThreadId) -> Result<(), ProviderError> {
        self.ask(|reply| actor::Command::Close { thread_id, reply })
            .await
    }

    pub async fn decide(
        &self,
        approval_id: ApprovalId,
        decision: ApprovalDecision,
    ) -> Result<ApprovalOutcome, ProviderError> {
        self.ask(|reply| actor::Command::Decide {
            approval_id,
            decision,
            reply,
        })
        .await
    }

    pub async fn answer(
        &self,
        question_id: QuestionId,
        answers: BTreeMap<String, Vec<String>>,
        limit: Option<AccessLimit>,
    ) -> Result<QuestionOutcome, ProviderError> {
        self.ask(|reply| actor::Command::Answer {
            question_id,
            answers,
            limit,
            reply,
        })
        .await
    }

    pub async fn skills(&self, thread_id: ThreadId) -> Result<Vec<Skill>, ProviderError> {
        self.ask(|reply| {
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
        self.ask(|reply| {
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
        self.ask(|reply| {
            actor::Command::Deferrable(actor::DeferrableCommand::RefreshUsage { reply })
        })
        .await
    }

    pub(crate) async fn continue_thread(
        &self,
        thread_id: ThreadId,
        continuation_id: ContinuationId,
    ) -> Result<Continued, ProviderError> {
        self.ask(|reply| actor::Command::Continue {
            thread_id,
            continuation_id,
            reply,
        })
        .await
    }

    pub async fn shutdown(&self) {
        let (reply, done) = oneshot::channel();
        if self
            .commands
            .send(actor::Command::Shutdown { reply })
            .await
            .is_ok()
        {
            let _ = done.await;
        }
    }
}
