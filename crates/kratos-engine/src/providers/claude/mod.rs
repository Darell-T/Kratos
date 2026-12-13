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

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use kratos_protocol::{CliRelease, Message, MessageId, SlashCommand, ThreadId};
use kratos_store::StoreError;
use tokio::sync::mpsc;

use crate::hub::Hub;
use crate::providers::ProviderError;
use crate::providers::commands::{CommandClient, forward_common_methods};
use crate::store_thread::StoreThread;
use crate::usage::{LimitStop, UsageTracker};
use threads::Waiter;

pub use wire::native_id;

#[derive(Clone, Debug)]
pub struct ClaudeSettings {
    pub protected: crate::providers::ProtectedFolders,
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
    commands: CommandClient<actor::Command>,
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
    Ok(ClaudeProvider {
        commands: CommandClient::new(commands),
        release,
    })
}

impl ClaudeProvider {
    forward_common_methods!();

    pub async fn discard(
        &self,
        thread_id: ThreadId,
        message_id: MessageId,
    ) -> Result<Message, ProviderError> {
        self.commands
            .ask(|reply| actor::Command::Discard {
                thread_id,
                message_id,
                reply,
            })
            .await
    }

    pub async fn refresh_usage(&self, thread_id: ThreadId) -> Result<(), ProviderError> {
        self.commands
            .ask(|reply| actor::Command::WhenOpen {
                thread_id,
                waiter: Waiter::Usage(reply),
            })
            .await
    }

    pub async fn refresh_account_usage(&self) -> Result<(), ProviderError> {
        self.commands
            .ask(|reply| actor::Command::RefreshAccountUsage { reply })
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
                .commands
                .ask(|reply| actor::Command::HoldForUpdate { reply })
                .await?;
            let updated = if provider.release.begin_install() {
                provider.release.update().await
            } else {
                Err(ProviderError::Stopped)
            };
            provider
                .commands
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
        self.commands
            .ask(|reply| actor::Command::WhenOpen {
                thread_id,
                waiter: Waiter::Commands(reply),
            })
            .await
    }

    pub async fn shutdown(&self) {
        self.release.settle_for_shutdown().await;
        self.commands
            .shutdown(|reply| actor::Command::Shutdown { reply })
            .await;
    }
}
