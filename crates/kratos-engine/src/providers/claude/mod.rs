mod account;
mod actor;
mod background;
mod commands;
mod ends;
mod hooks;
mod incoming;
mod limits;
mod paths;
mod permissions;
mod policy;
mod queue;
mod recovery;
mod release;
mod requests;
mod session;
mod settings;
mod shell;
mod threads;
mod turns;
mod wire;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use kratos_protocol::{
    AccessLimit, ApprovalDecision, ApprovalId, ApprovalOutcome, CliRelease, ContinuationId,
    Message, MessageId, MessageInput, MessageOrigin, QuestionId, QuestionOutcome, SlashCommand,
    ThreadId, ThreadSettings,
};
use kratos_store::StoreError;
use tokio::sync::{mpsc, oneshot};

use crate::hub::Hub;
use crate::providers::{Continued, ProviderError, Sent};
use crate::store_thread::StoreThread;
use crate::usage::{LimitStop, UsageTracker};
use threads::Waiter;

use crate::providers::MAX_PENDING_MESSAGES;

pub use wire::native_id;

#[derive(Clone, Debug)]
pub struct ClaudeSettings {
    pub protected: super::codex::ProtectedFolders,
    pub program: PathBuf,
    pub release_feed: String,
    pub claude_home: PathBuf,
    pub env_set: Vec<(OsString, OsString)>,
    pub stop_timeout: Duration,
    pub idle_close: Duration,
    pub report_turn_wait: Duration,
    pub control_timeout: Duration,
    pub max_line_bytes: usize,
    pub restart_wait: Duration,
    pub max_restarts: u32,
}

const QUEUED_COMMANDS: usize = 64;

#[derive(Clone)]
pub struct ClaudeProvider {
    commands: mpsc::Sender<actor::Command>,
    release: Arc<release::Release>,
}

pub async fn start(
    settings: ClaudeSettings,
    hub: Hub,
    store: StoreThread,
    usage: UsageTracker,
    limit_stops: mpsc::UnboundedSender<LimitStop>,
) -> Result<ClaudeProvider, StoreError> {
    let (commands, inbox) = mpsc::channel(QUEUED_COMMANDS);
    let release = Arc::new(release::Release {
        program: settings.program.clone(),
        env_set: settings.env_set.clone(),
        feed: settings.release_feed.clone(),
        updating: std::sync::Mutex::default(),
    });
    let actor = actor::Actor::recover(settings, hub, store, usage, limit_stops).await?;
    tokio::spawn(actor.run(inbox));
    Ok(ClaudeProvider { commands, release })
}

impl ClaudeProvider {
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
        self.ask(|reply| actor::Command::Discard {
            thread_id,
            message_id,
            reply,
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

    pub async fn refresh_usage(&self, thread_id: ThreadId) -> Result<(), ProviderError> {
        self.ask(|reply| actor::Command::WhenOpen {
            thread_id,
            waiter: Waiter::Usage(reply),
        })
        .await
    }

    pub async fn refresh_account_usage(&self) -> Result<(), ProviderError> {
        self.ask(|reply| actor::Command::RefreshAccountUsage { reply })
            .await
    }

    pub async fn cli_release(&self) -> CliRelease {
        self.release.status().await
    }

    pub async fn update_cli(&self) -> Result<CliRelease, ProviderError> {
        let provider = self.clone();
        let task = self.release.spawn_update(async move {
            provider.release.check_native().await?;
            provider
                .ask(|reply| actor::Command::HoldForUpdate { reply })
                .await?;
            let updated = if provider.release.begin_install() {
                provider.release.update().await
            } else {
                Err(ProviderError::Stopped)
            };
            provider
                .ask(|reply| actor::Command::EndUpdateHold { reply })
                .await?;
            updated?;
            Ok(provider.release.status().await)
        })?;
        task.await.map_err(|_| ProviderError::Stopped)?
    }

    pub(crate) async fn slash_commands(
        &self,
        thread_id: ThreadId,
    ) -> Result<Vec<SlashCommand>, ProviderError> {
        self.ask(|reply| actor::Command::WhenOpen {
            thread_id,
            waiter: Waiter::Commands(reply),
        })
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

    pub async fn shutdown(&self) {
        self.release.settle_for_shutdown().await;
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
