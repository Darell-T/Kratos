use std::collections::HashMap;
use std::time::{Duration, Instant};

use kratos_codex_client::{Codex, Incoming, RequestError, types};
use kratos_protocol::{
    CommandResult, ContextLimit, Message, MessageId, MessageStatus, Skill, ThreadId,
};
use kratos_store::{StoreError, ThreadWrite};
use tokio::sync::{mpsc, oneshot};

use super::connection::StartError;
use super::profiles::NpmCache;
use super::servers::{ServerKey, Servers};
use super::threads::ThreadState;
use super::turns::Delivery;
use super::{CodexSettings, ProviderError};
use crate::hub::Hub;
pub(super) use crate::providers::commands::Reply;
use crate::providers::commands::{CommonCommand, QueueCommand, ThreadCommand};
use crate::store_thread::StoreThread;
use crate::usage::UsageTracker;

pub(super) enum Command {
    Common(CommonCommand),
    Deferrable(DeferrableCommand),
    Shutdown { reply: oneshot::Sender<()> },
}

impl From<QueueCommand> for Command {
    fn from(command: QueueCommand) -> Self {
        Self::Common(CommonCommand::Queue(command))
    }
}

impl From<ThreadCommand> for Command {
    fn from(command: ThreadCommand) -> Self {
        Self::Common(CommonCommand::Thread(command))
    }
}

pub(super) enum DeferrableCommand {
    Discard {
        thread_id: ThreadId,
        message_id: MessageId,
        reply: Reply<Message>,
    },
    RefreshUsage {
        reply: Reply<()>,
    },
    Skills {
        thread_id: ThreadId,
        reply: Reply<Vec<Skill>>,
    },
    Run {
        thread_id: ThreadId,
        command: Vec<String>,
        timeout: Duration,
        reply: Reply<CommandResult>,
    },
}

impl DeferrableCommand {
    pub(super) fn fail(self, error: ProviderError) {
        match self {
            Self::Discard { reply, .. } => drop(reply.send(Err(error))),
            Self::RefreshUsage { reply } => drop(reply.send(Err(error))),
            Self::Skills { reply, .. } => drop(reply.send(Err(error))),
            Self::Run { reply, .. } => drop(reply.send(Err(error))),
        }
    }
}

pub(super) enum ServerDone {
    Connected {
        result: Result<(Codex, mpsc::Receiver<Incoming>), StartError>,
    },
    Account {
        plan: Option<String>,
    },
    Quiet {
        quiet: Result<bool, String>,
    },
    UsageRead {
        tracker_generation: u64,
        result: Result<Box<types::GetAccountRateLimitsResponse>, RequestError>,
        reply: Option<Reply<()>>,
    },
}

pub(super) enum TurnDone {
    StartAnswered {
        request: super::turns::StartRequest,
        result: Result<Box<types::Turn>, RequestError>,
    },
    DeliveryChecked {
        thread_id: ThreadId,
        message_id: MessageId,
        delivery: Delivery,
        error: String,
        found: Option<Box<types::Turn>>,
    },
    Steered {
        thread_id: ThreadId,
        message_id: MessageId,
        result: Result<(), RequestError>,
    },
    Interrupted {
        thread_id: ThreadId,
        turn_id: kratos_protocol::TurnId,
        result: Result<(), RequestError>,
    },
    StopExpired {
        thread_id: ThreadId,
        stop_id: uuid::Uuid,
    },
}

pub(super) enum Done {
    Server(ServerDone),
    Attached {
        thread_id: ThreadId,
        context_limit: Option<ContextLimit>,
        access: kratos_protocol::AccessLimit,
        npm_cache: NpmCache,
        result: Result<Opened, RequestError>,
    },
    Turn(TurnDone),
    HistoryForDiscard {
        thread_id: ThreadId,
        message_id: MessageId,
        result: Result<Box<types::Thread>, RequestError>,
        reply: Reply<Message>,
    },
}

impl From<ServerDone> for Done {
    fn from(done: ServerDone) -> Self {
        Self::Server(done)
    }
}

impl From<TurnDone> for Done {
    fn from(done: TurnDone) -> Self {
        Self::Turn(done)
    }
}

pub(super) struct Completion {
    pub(super) key: ServerKey,
    pub(super) generation: u64,
    pub(super) done: Done,
}

impl Completion {
    async fn apply(self, actor: &mut Actor) {
        if self.generation == actor.servers.generation(&self.key) {
            actor.on_done(self.key, self.done).await;
        } else {
            self.done.discard_stale().await;
        }
    }
}

pub(super) struct Frame {
    pub key: ServerKey,
    pub generation: u64,
    pub incoming: Incoming,
}

fn process_exited() -> ProviderError {
    ProviderError::Unavailable("The Codex process that handled this request has exited".into())
}

impl Done {
    pub(super) async fn discard_stale(self) {
        match self {
            Done::Server(server) => server.discard_stale().await,
            Done::HistoryForDiscard { reply, .. } => drop(reply.send(Err(process_exited()))),
            Done::Attached { .. } | Done::Turn(_) => {}
        }
    }
}

impl ServerDone {
    async fn discard_stale(self) {
        match self {
            ServerDone::Connected {
                result: Ok((codex, _)),
            } => codex.close().await,
            ServerDone::UsageRead {
                reply: Some(reply), ..
            } => drop(reply.send(Err(process_exited()))),
            ServerDone::Connected { result: Err(_) }
            | ServerDone::Account { .. }
            | ServerDone::Quiet { .. }
            | ServerDone::UsageRead { reply: None, .. } => {}
        }
    }
}

pub(super) struct Opened {
    pub native_id: String,
    pub model: String,
    pub turns: Vec<types::Turn>,
    pub is_new: bool,
}

pub(crate) struct Actor {
    pub(super) settings: CodexSettings,
    pub(super) hub: Hub,
    pub(super) store: StoreThread,
    pub(super) usage: UsageTracker,
    pub(super) servers: Servers,
    pub(super) frames: mpsc::Receiver<Frame>,
    pub(super) frame_sender: mpsc::Sender<Frame>,
    pub(super) windows: HashMap<String, u64>,
    pub(super) plan: Option<String>,
    pub(super) threads: HashMap<ThreadId, ThreadState>,
    pub(super) reconcile: Vec<ThreadId>,
    pub(super) done: mpsc::UnboundedSender<Completion>,
    pub(super) completions: mpsc::UnboundedReceiver<Completion>,
    pub(super) limit_stops: mpsc::UnboundedSender<crate::usage::LimitStop>,
}

impl Actor {
    pub(super) async fn run(
        mut self,
        mut commands: mpsc::Receiver<Command>,
        uncertain: Vec<ThreadId>,
    ) {
        for thread_id in uncertain {
            if self.load(&thread_id).await.is_ok() {
                self.reconcile.push(thread_id);
            }
        }
        self.reconcile_waiting().await;
        let mut idle_check = tokio::time::interval(IDLE_CHECK);
        loop {
            tokio::select! {
                command = commands.recv() => match command {
                    Some(Command::Shutdown { reply }) => {
                        self.shutdown().await;
                        let _ = reply.send(());
                        return;
                    }
                    Some(command) => self.on_command(command).await,
                    None => {
                        self.shutdown().await;
                        return;
                    }
                },
                Some(done) = self.completions.recv() => done.apply(&mut self).await,
                Some(frame) = self.frames.recv() => {
                    if frame.generation == self.servers.generation(&frame.key) {
                        self.on_incoming(frame.key, frame.incoming).await;
                    }
                }
                _ = idle_check.tick() => self.retire_idle(Instant::now()),
            }
        }
    }

    pub(super) fn spawn<F>(&self, key: &ServerKey, work: F)
    where
        F: Future<Output = Done> + Send + 'static,
    {
        let done = self.done.clone();
        let key = key.clone();
        let generation = self.servers.generation(&key);
        tokio::spawn(async move {
            let _ = done.send(Completion {
                key,
                generation,
                done: work.await,
            });
        });
    }

    async fn on_done(&mut self, key: ServerKey, done: Done) {
        match done {
            Done::Server(server) => self.on_server_done(key, server).await,
            Done::Attached {
                thread_id,
                context_limit,
                access,
                npm_cache,
                result,
            } => {
                self.on_attached(thread_id, context_limit, access, npm_cache, result)
                    .await
            }
            Done::Turn(turn) => self.on_turn_done(turn).await,
            Done::HistoryForDiscard {
                thread_id,
                message_id,
                result,
                reply,
            } => {
                self.on_history_for_discard(thread_id, message_id, result, reply)
                    .await
            }
        }
    }

    async fn on_server_done(&mut self, key: ServerKey, done: ServerDone) {
        match done {
            ServerDone::Connected { result } => self.on_connected(key, result).await,
            ServerDone::Account { plan } => self.plan = plan,
            ServerDone::Quiet { quiet } => self.on_quiet(key, quiet).await,
            ServerDone::UsageRead {
                tracker_generation,
                result,
                reply,
            } => self.on_usage_read(tracker_generation, result, reply),
        }
    }

    async fn on_turn_done(&mut self, done: TurnDone) {
        match done {
            TurnDone::StartAnswered { request, result } => {
                self.on_start_answered(request, result).await
            }
            TurnDone::DeliveryChecked {
                thread_id,
                message_id,
                delivery,
                error,
                found,
            } => {
                self.on_delivery_checked(thread_id, message_id, delivery, error, found)
                    .await;
            }
            TurnDone::Steered {
                thread_id,
                message_id,
                result,
            } => self.on_steered(thread_id, message_id, result).await,
            TurnDone::Interrupted {
                thread_id,
                turn_id,
                result,
            } => self.on_interrupted(&thread_id, &turn_id, result),
            TurnDone::StopExpired { thread_id, stop_id } => {
                self.on_stop_expired(&thread_id, stop_id)
            }
        }
    }

    pub(super) async fn set_message_status(
        &mut self,
        thread_id: &ThreadId,
        message_id: &MessageId,
        status: MessageStatus,
    ) -> Result<Message, ProviderError> {
        let message_id = message_id.clone();
        self.write(thread_id, move |write| {
            write.set_message_status(&message_id, status)
        })
        .await
    }

    pub(super) async fn write<T, F>(
        &mut self,
        thread_id: &ThreadId,
        job: F,
    ) -> Result<T, ProviderError>
    where
        F: FnOnce(&mut ThreadWrite<'_>) -> Result<T, StoreError> + Send + 'static,
        T: Send + 'static,
    {
        match self.hub.write(thread_id.clone(), job).await {
            Ok(written) => Ok(written.value),
            Err(error) if error.is_refusal() => Err(ProviderError::Store(error)),
            Err(error) => {
                eprintln!("cannot record Codex work, so the thread's Codex stops: {error}");
                let key = ServerKey::Thread(thread_id.clone());
                self.stop_server(
                    &key,
                    &format!("Kratos could not record Codex's work: {error}"),
                )
                .await;
                Err(ProviderError::Store(error))
            }
        }
    }

    async fn shutdown(&mut self) {
        self.close_all().await;
    }
}

const IDLE_CHECK: Duration = Duration::from_secs(30);

#[cfg(test)]
mod tests;
