//! The actor: its inputs, its state, and the loop that serves them one at a time.
//!
//! Three inputs: commands from handles, frames from the CLI processes, and completions of the work
//! the actor started (opening a process, writing a message, a timer). Each handler runs to its
//! end before the next input, so no two handlers see a thread half changed. A handler awaits only
//! the store, never a CLI.

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::time::Duration;

use kratos_claude_client::{
    Claude, DeliveredMessages, Incoming, Initialized, RequestError, TranscriptError, UsageRead,
};
use kratos_protocol::{
    AccessLimit, ApprovalDecision, ApprovalId, ApprovalOutcome, ContinuationId, Message, MessageId,
    MessageInput, MessageOrigin, QuestionId, QuestionOutcome, ThreadId, ThreadSettings,
};
use kratos_store::{StoreError, ThreadWrite};
use tokio::sync::{mpsc, oneshot};

use super::recovery::Settling;
use super::threads::{Session, SessionConfig, ThreadState, Waiter};
use super::{ClaudeSettings, Continued, ProviderError, Sent};
use crate::hub::Hub;
use crate::store_thread::StoreThread;
use crate::usage::{LimitStop, UsageTracker};

/// How many frames from the CLI processes wait for the actor. A full queue stops the readers,
/// which stops the CLIs writing, so a slow actor slows Claude instead of growing without bound.
const QUEUED_FRAMES: usize = 256;
/// How often the actor looks for sessions idle past the idle window, so one closes at most this
/// long after its window ends.
const IDLE_CHECK_EVERY: Duration = Duration::from_secs(60);

pub(super) type Reply<T> = oneshot::Sender<Result<T, ProviderError>>;

pub(super) enum Command {
    Decide {
        approval_id: ApprovalId,
        decision: ApprovalDecision,
        reply: Reply<ApprovalOutcome>,
    },
    Answer {
        question_id: QuestionId,
        answers: BTreeMap<String, Vec<String>>,
        limit: Option<AccessLimit>,
        reply: Reply<QuestionOutcome>,
    },
    Send {
        thread_id: ThreadId,
        message_id: MessageId,
        input: Vec<MessageInput>,
        origin: MessageOrigin,
        reply: Reply<Sent>,
    },
    Steer {
        thread_id: ThreadId,
        message_id: MessageId,
        reply: Reply<Message>,
    },
    Remove {
        thread_id: ThreadId,
        message_id: MessageId,
        reply: Reply<Message>,
    },
    Retry {
        thread_id: ThreadId,
        message_id: MessageId,
        reply: Reply<Message>,
    },
    Discard {
        thread_id: ThreadId,
        message_id: MessageId,
        reply: Reply<Message>,
    },
    Stop {
        thread_id: ThreadId,
        reply: Reply<()>,
    },
    Continue {
        thread_id: ThreadId,
        continuation_id: ContinuationId,
        reply: Reply<Continued>,
    },
    /// Reads the account's usage through the open session used last, and starts none.
    RefreshOpenUsage {
        reply: Reply<()>,
    },
    /// Closes every session and starts none until `EndUpdateHold`, so Claude Code's updater
    /// replaces no file a CLI uses. Refused while a thread works or another update runs.
    HoldForUpdate {
        reply: Reply<()>,
    },
    /// Ends the hold: queued messages start on the release now installed.
    EndUpdateHold {
        reply: Reply<()>,
    },
    /// Runs `waiter` once the thread's CLI is up, starting one when none runs.
    WhenOpen {
        thread_id: ThreadId,
        waiter: Waiter,
    },
    Resume {
        thread_id: ThreadId,
        reply: Reply<()>,
    },
    SetSettings {
        thread_id: ThreadId,
        settings: ThreadSettings,
        reply: Reply<()>,
    },
    CheckSettings {
        settings: ThreadSettings,
        reply: Reply<()>,
    },
    Access {
        thread_id: ThreadId,
        reply: Reply<AccessLimit>,
    },
    /// Whether the thread still runs a background command, which outlives its turns.
    RunsBackgroundWork {
        thread_id: ThreadId,
        reply: Reply<bool>,
    },
    /// Ends the thread's process and answers once it exited. Sent for an archived thread only.
    Close {
        thread_id: ThreadId,
        reply: Reply<()>,
    },
    Shutdown {
        reply: oneshot::Sender<()>,
    },
}

/// A frame from a CLI process, with the session that read it.
pub(super) struct SessionEvent {
    pub thread_id: ThreadId,
    pub epoch: u64,
    pub incoming: Incoming,
}

pub(super) struct Connected {
    pub claude: Claude,
    pub incoming: mpsc::Receiver<Incoming>,
    pub initialized: Initialized,
}

/// What a transcript was read for.
pub(super) enum TranscriptWork {
    /// A process ended with messages in flight.
    Settle(Settling),
    /// The user discards a message whose delivery is uncertain.
    Discard {
        message_id: MessageId,
        reply: Reply<Message>,
    },
}

/// Finished work that changes actor state. Work for a session that has ended carries its `epoch`
/// and is dropped.
pub(super) enum Done {
    Opened {
        thread_id: ThreadId,
        epoch: u64,
        config: SessionConfig,
        /// Why the CLI did not start, when it did not.
        result: Result<Box<Connected>, String>,
        settled: oneshot::Sender<()>,
    },
    Sent {
        thread_id: ThreadId,
        epoch: u64,
        message_id: MessageId,
        result: Result<(), RequestError>,
    },
    Interrupted {
        thread_id: ThreadId,
        epoch: u64,
        stop_epoch: u64,
        result: Result<(), RequestError>,
    },
    StopExpired {
        thread_id: ThreadId,
        stop_epoch: u64,
    },
    /// The wait after a CLI failure ended.
    RestartDue { thread_id: ThreadId },
    ReportOverdue {
        thread_id: ThreadId,
        epoch: u64,
        report_id: super::threads::ReportId,
    },
    Transcript {
        thread_id: ThreadId,
        work: TranscriptWork,
        result: Result<DeliveredMessages, TranscriptError>,
    },
    /// A `get_usage` read finished. The account's usage outlives the session that read it, so the
    /// answer needs no epoch; a read of an account that has since changed is dropped by its
    /// generation.
    UsageRead {
        generation: u64,
        plan: Option<String>,
        result: Result<UsageRead, RequestError>,
        reply: Option<Reply<()>>,
    },
}

pub(super) enum ProviderLifecycle {
    Running,
    ClosingForUpdate { waiter: Reply<()> },
    HeldForUpdate,
    Parked { reason: String },
}

impl ProviderLifecycle {
    pub(super) fn check_not_parked(&self) -> Result<(), ProviderError> {
        match self {
            Self::Parked { reason } => Err(ProviderError::Unavailable(reason.clone())),
            Self::Running | Self::ClosingForUpdate { .. } | Self::HeldForUpdate => Ok(()),
        }
    }

    pub(super) fn is_running(&self) -> bool {
        matches!(self, Self::Running)
    }

    pub(super) fn is_parked(&self) -> bool {
        matches!(self, Self::Parked { .. })
    }
}

pub(crate) struct Actor {
    pub(super) requests: super::requests::Requests,
    pub(super) settings: ClaudeSettings,
    pub(super) hub: Hub,
    pub(super) store: StoreThread,
    pub(super) usage: UsageTracker,
    /// The plan of the session that initialized last, which is the account that is signed in.
    /// `None` for an account with no plan. Every read and event comes from a session that
    /// initialized, so it is never read before a session has set it.
    pub(super) signed_in: Option<String>,
    pub(super) limit_stops: mpsc::UnboundedSender<LimitStop>,
    pub(super) threads: HashMap<ThreadId, ThreadState>,
    pub(super) lifecycle: ProviderLifecycle,
    pub(super) retiring: tokio::task::JoinSet<()>,
    pub(super) done: mpsc::UnboundedSender<Done>,
    completions: mpsc::UnboundedReceiver<Done>,
    pub(super) frames: mpsc::Sender<SessionEvent>,
    incoming: mpsc::Receiver<SessionEvent>,
}

impl Actor {
    pub(super) fn new(
        settings: ClaudeSettings,
        hub: Hub,
        store: StoreThread,
        usage: UsageTracker,
        limit_stops: mpsc::UnboundedSender<LimitStop>,
    ) -> Actor {
        let (done, completions) = mpsc::unbounded_channel();
        let (frames, incoming) = mpsc::channel(QUEUED_FRAMES);
        Actor {
            requests: super::requests::Requests::default(),
            settings,
            hub,
            store,
            usage,
            signed_in: None,
            limit_stops,
            threads: HashMap::new(),
            lifecycle: ProviderLifecycle::Running,
            retiring: tokio::task::JoinSet::new(),
            done,
            completions,
            frames,
            incoming,
        }
    }

    pub(super) async fn run(mut self, mut commands: mpsc::Receiver<Command>) {
        let mut idle_check = tokio::time::interval(self.settings.idle_close.min(IDLE_CHECK_EVERY));
        idle_check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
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
                Some(done) = self.completions.recv() => self.on_done(done).await,
                Some(closed) = self.retiring.join_next(), if !self.retiring.is_empty() => {
                    closed.expect("Claude session close task panicked");
                    self.release_updater_when_idle().await;
                }
                Some(event) = self.incoming.recv() => self.on_event(event).await,
                _ = idle_check.tick() => self.close_sessions_idle_for(self.settings.idle_close),
            }
        }
    }

    /// Starts `work` in a task of its own and hands its result back as a completion.
    pub(super) fn spawn<F>(&self, work: F)
    where
        F: Future<Output = Done> + Send + 'static,
    {
        let done = self.done.clone();
        tokio::spawn(async move {
            // The actor holds the receiver for as long as it runs.
            let _ = done.send(work.await);
        });
    }

    // #lizard forgives: one arm per kind of completion, each a call.
    async fn on_done(&mut self, done: Done) {
        match done {
            Done::Opened {
                thread_id,
                epoch,
                config,
                result,
                settled,
            } => {
                self.on_opened(thread_id, epoch, config, result, settled)
                    .await
            }
            Done::Sent {
                thread_id,
                epoch,
                message_id,
                result,
            } => self.on_sent(thread_id, epoch, message_id, result).await,
            Done::Interrupted {
                thread_id,
                epoch,
                stop_epoch,
                result,
            } => {
                self.on_interrupted(thread_id, epoch, stop_epoch, result)
                    .await
            }
            Done::StopExpired {
                thread_id,
                stop_epoch,
            } => self.on_stop_expired(&thread_id, stop_epoch),
            Done::RestartDue { thread_id } => self.on_restart_due(thread_id).await,
            Done::ReportOverdue {
                thread_id,
                epoch,
                report_id,
            } => self.on_report_overdue(&thread_id, epoch, report_id).await,
            Done::Transcript {
                thread_id,
                work,
                result,
            } => self.on_transcript(thread_id, work, result).await,
            Done::UsageRead {
                generation,
                plan,
                result,
                reply,
            } => self.on_usage_read(generation, plan, result, reply),
        }
    }

    /// Runs `job` as one write to the thread's records. A write that fails parks the provider
    /// rather than let Claude run unrecorded (L2), and the caller gets the error.
    pub(super) async fn write<T, F>(
        &mut self,
        thread_id: &ThreadId,
        job: F,
    ) -> Result<T, ProviderError>
    where
        F: FnOnce(&mut ThreadWrite<'_>) -> Result<T, StoreError> + Send + 'static,
        T: Send + 'static,
    {
        self.running()?;
        match self.hub.write(thread_id.clone(), job).await {
            Ok(written) => Ok(written.value),
            Err(error) if error.is_refusal() => Err(ProviderError::Store(error)),
            Err(error) => {
                let reason = format!("Kratos could not record Claude's work: {error}");
                eprintln!("{reason}, so Claude stops");
                self.park(reason);
                Err(ProviderError::Store(error))
            }
        }
    }

    /// Ends every CLI and refuses new work, because the records can no longer keep up with Claude.
    /// Messages in flight stay as they are; the next engine start settles them from the
    /// transcript (L1).
    fn park(&mut self, reason: String) {
        if self.lifecycle.is_parked() {
            return;
        }
        let previous = std::mem::replace(
            &mut self.lifecycle,
            ProviderLifecycle::Parked {
                reason: reason.clone(),
            },
        );
        if let ProviderLifecycle::ClosingForUpdate { waiter } = previous {
            let _ = waiter.send(Err(ProviderError::Unavailable(reason.clone())));
        }
        for thread in self.threads.values_mut() {
            thread.epoch += 1;
            thread.restarts.cancel_timer();
            match std::mem::replace(&mut thread.session, Session::Closed) {
                Session::Open(open) => {
                    self.retiring
                        .spawn(async move { open.claude.close().await });
                }
                Session::Opening { settled } => {
                    self.retiring.spawn(async move {
                        let _ = settled.await;
                    });
                }
                Session::Closed => {}
            }
            thread.pending.clear();
            thread.run = None;
            for waiter in std::mem::take(&mut thread.waiters) {
                waiter.fail(&reason);
            }
            thread.stopping = false;
            for waiter in std::mem::take(&mut thread.stop_waiters) {
                let _ = waiter.send(Err(ProviderError::Unavailable(reason.clone())));
            }
        }
    }

    /// The error that refuses work while the provider is parked.
    pub(super) fn running(&self) -> Result<(), ProviderError> {
        self.lifecycle.check_not_parked()
    }

    async fn shutdown(&mut self) {
        for id in self.threads.keys().cloned().collect::<Vec<_>>() {
            self.close_requests(&id, None, "Kratos is shutting down")
                .await;
        }

        for thread in self.threads.values_mut() {
            thread.epoch += 1;
            thread.restarts.cancel_timer();
            match std::mem::replace(&mut thread.session, Session::Closed) {
                Session::Open(open) => {
                    self.retiring
                        .spawn(async move { open.claude.close().await });
                }
                Session::Opening { settled } => {
                    self.retiring.spawn(async move {
                        let _ = settled.await;
                    });
                }
                Session::Closed => {}
            }
        }
        self.completions.close();
        while let Ok(done) = self.completions.try_recv() {
            if let Done::Opened {
                result: Ok(connected),
                settled,
                ..
            } = done
            {
                self.retiring.spawn(async move {
                    connected.claude.close().await;
                    drop(settled);
                });
            }
        }
        while let Some(closed) = self.retiring.join_next().await {
            closed.expect("Claude session close task panicked");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::Path;
    use std::time::Duration;

    use kratos_protocol::{CreateThread, CreateWorkspace, ThreadId, ThreadSettings};
    use kratos_store::{NewPlace, Store};
    use serde_json::json;
    use tokio::sync::{mpsc, oneshot};

    use super::*;
    use crate::providers::claude::ClaudeSettings;
    use crate::providers::claude::release::Updating;
    use crate::providers::codex::ProtectedFolders;
    use crate::store_thread;

    struct TestActorEnv {
        _root: tempfile::TempDir,
        thread_id: ThreadId,
        actor: Actor,
        _stops: mpsc::UnboundedReceiver<LimitStop>,
    }

    fn test_settings(root: &Path, exit_delay: Duration) -> ClaudeSettings {
        let feed = root.join("feed");
        std::fs::create_dir_all(&feed).unwrap();
        let feed_url = format!(
            "file:///{}",
            feed.to_string_lossy()
                .replace('\\', "/")
                .trim_start_matches('/')
        );
        let env_set: Vec<(OsString, OsString)> = vec![
            ("FAKE_CLAUDE_LOG".into(), root.join("fake.log").into()),
            ("FAKE_CLAUDE_RELEASE".into(), root.join("release").into()),
            ("FAKE_CLAUDE_UPDATE_TO".into(), "2.1.400".into()),
            ("FAKE_CLAUDE_INSTALL".into(), "native".into()),
            (
                "FAKE_CLAUDE_EXIT_DELAY_MS".into(),
                exit_delay.as_millis().to_string().into(),
            ),
        ];
        ClaudeSettings {
            protected: ProtectedFolders::new(
                root.join("kratos"),
                Some(root.join("home/.codex")),
                Some(root.join("home")),
            ),
            program: fake_agents::executable("fake-claude"),
            release_feed: feed_url,
            claude_home: root.join("home"),
            env_set,
            stop_timeout: Duration::from_secs(5),
            idle_close: Duration::from_secs(30 * 60),
            report_turn_wait: Duration::from_secs(10),
            control_timeout: Duration::from_secs(10),
            max_line_bytes: kratos_claude_client::MAX_LINE_BYTES,
            restart_wait: Duration::from_millis(1),
            max_restarts: 5,
        }
    }

    fn setup_actor(exit_delay: Duration) -> TestActorEnv {
        #[cfg(windows)]
        kratos_process::contain_current_process().unwrap();
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("project");
        std::fs::create_dir_all(&folder).unwrap();
        let mut store = Store::open(&root.path().join("kratos")).unwrap();
        let workspace: CreateWorkspace =
            serde_json::from_value(json!({ "name": "project", "path": folder })).unwrap();
        let workspace = store.create_workspace(&workspace).unwrap();
        let mut request: CreateThread = serde_json::from_value(
            json!({ "workspaceId": workspace.id, "title": "chat", "provider": "claude" }),
        )
        .unwrap();
        request.settings = Some(ThreadSettings::default());
        let thread_id = store
            .create_thread(
                &request,
                &NewPlace::ProjectFolder {
                    folder: workspace.path,
                },
            )
            .unwrap()
            .id;
        let (store_thread, jobs) = store_thread::channel();
        std::thread::spawn(move || jobs.run(store));
        let hub = Hub::new(store_thread.clone());
        let (limit_stops, stops) = mpsc::unbounded_channel();
        let actor = Actor::new(
            test_settings(root.path(), exit_delay),
            hub,
            store_thread,
            UsageTracker::default(),
            limit_stops,
        );
        TestActorEnv {
            _root: root,
            thread_id,
            actor,
            _stops: stops,
        }
    }

    #[tokio::test]
    async fn end_update_hold_while_closing_does_not_drop_the_hold_waiter() {
        let mut env = setup_actor(Duration::ZERO);
        let (unblock_retiring, retiring_done) = oneshot::channel::<()>();
        env.actor.retiring.spawn(async move {
            let _ = retiring_done.await;
        });
        let (hold_reply, mut hold_rx) = oneshot::channel();
        env.actor.hold_for_update(hold_reply).await;
        assert!(matches!(
            hold_rx.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));

        let (end_reply, end_rx) = oneshot::channel();
        env.actor
            .on_command(Command::EndUpdateHold { reply: end_reply })
            .await;

        assert!(
            matches!(hold_rx.try_recv(), Err(oneshot::error::TryRecvError::Empty)),
            "EndUpdateHold while closing must not drop the HoldForUpdate waiter"
        );
        let end_result = end_rx.await.unwrap();
        assert!(
            matches!(end_result, Err(ProviderError::Conflict(_))),
            "{end_result:?}"
        );
        let _ = unblock_retiring.send(());
        env.actor.retiring.join_next().await.unwrap().unwrap();
        env.actor.release_updater_when_idle().await;
        assert!(matches!(hold_rx.await, Ok(Ok(()))));
    }

    #[tokio::test]
    async fn parking_while_closing_for_update_answers_the_hold_waiter_with_the_park_error() {
        let mut env = setup_actor(Duration::ZERO);
        let (_keep_retiring, retiring_done) = oneshot::channel::<()>();
        env.actor.retiring.spawn(async move {
            let _ = retiring_done.await;
        });
        let (hold_reply, hold_rx) = oneshot::channel();
        env.actor.hold_for_update(hold_reply).await;

        env.actor.park("disk full".to_owned());

        let result = tokio::time::timeout(Duration::from_secs(1), hold_rx)
            .await
            .expect("park must answer the waiting HoldForUpdate caller")
            .expect("waiter must receive an explicit error, not channel drop");
        assert!(
            matches!(&result, Err(ProviderError::Unavailable(reason)) if reason.contains("disk full")),
            "{result:?}"
        );
    }

    #[tokio::test]
    async fn close_session_tracks_its_close_task_in_retiring() {
        let mut env = setup_actor(Duration::from_millis(200));
        env.actor.load(&env.thread_id).await.unwrap();
        let config = SessionConfig::of(&env.actor.threads[&env.thread_id].settings);
        env.actor
            .open_session(&env.thread_id, config)
            .await
            .unwrap();
        let done = env.actor.completions.recv().await.unwrap();
        env.actor.on_done(done).await;
        assert!(env.actor.retiring.is_empty());

        env.actor.close_session(&env.thread_id, "test close");

        assert!(
            !env.actor.retiring.is_empty(),
            "close_session must track its close handle in retiring"
        );
        env.actor.shutdown().await;
    }

    #[tokio::test]
    async fn hold_for_update_waits_for_an_abandoned_opening_session() {
        let mut env = setup_actor(Duration::from_millis(200));
        env.actor.load(&env.thread_id).await.unwrap();
        let config = SessionConfig::of(&env.actor.threads[&env.thread_id].settings);
        env.actor
            .open_session(&env.thread_id, config)
            .await
            .unwrap();

        env.actor.retire_session(&env.thread_id);
        let (hold_reply, mut hold_rx) = oneshot::channel();
        env.actor.hold_for_update(hold_reply).await;

        assert!(
            matches!(hold_rx.try_recv(), Err(oneshot::error::TryRecvError::Empty)),
            "hold_for_update must wait until the abandoned opening session finishes and closes"
        );
        let done = env.actor.completions.recv().await.unwrap();
        env.actor.on_done(done).await;
        while let Some(closed) = env.actor.retiring.join_next().await {
            closed.unwrap();
            env.actor.release_updater_when_idle().await;
        }
        assert!(matches!(hold_rx.await, Ok(Ok(()))));
    }

    #[tokio::test]
    async fn aborting_an_update_while_closing_sessions_releases_the_actor_hold() {
        #[cfg(windows)]
        kratos_process::contain_current_process().unwrap();
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("project");
        std::fs::create_dir_all(&folder).unwrap();
        let mut store = Store::open(&root.path().join("kratos")).unwrap();
        let workspace: CreateWorkspace =
            serde_json::from_value(json!({ "name": "project", "path": folder })).unwrap();
        let workspace = store.create_workspace(&workspace).unwrap();
        let mut request: CreateThread = serde_json::from_value(
            json!({ "workspaceId": workspace.id, "title": "chat", "provider": "claude" }),
        )
        .unwrap();
        request.settings = Some(ThreadSettings::default());
        let thread_id = store
            .create_thread(
                &request,
                &NewPlace::ProjectFolder {
                    folder: workspace.path,
                },
            )
            .unwrap()
            .id;
        let (store_thread, jobs) = store_thread::channel();
        std::thread::spawn(move || jobs.run(store));
        let hub = Hub::new(store_thread.clone());
        let (limit_stops, _stops) = mpsc::unbounded_channel();
        let provider = super::super::start(
            test_settings(root.path(), Duration::from_millis(400)),
            hub,
            store_thread,
            UsageTracker::default(),
            limit_stops,
        )
        .await
        .unwrap();
        provider.slash_commands(thread_id.clone()).await.unwrap();

        let provider_for_update = provider.clone();
        let update_caller = tokio::spawn(async move { provider_for_update.update_cli().await });
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        // Wait until HoldForUpdate has reached the actor and placed it in Closing.
        loop {
            if matches!(
                provider.slash_commands(thread_id.clone()).await,
                Err(ProviderError::Conflict(_))
            ) {
                break;
            }
            assert!(tokio::time::Instant::now() < deadline);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        {
            let updating = provider.release.updating.lock().unwrap();
            let Updating::Preparing { task, .. } = &*updating else {
                panic!("expected Preparing while sessions are closing");
            };
            task.abort();
        }
        let _ = update_caller.await;
        // Let the retiring session finish closing after the aborted update.
        tokio::time::sleep(Duration::from_millis(600)).await;

        let retry = provider.update_cli().await;
        assert!(
            retry.is_ok(),
            "a later update must not stay blocked after an earlier update aborted: {retry:?}"
        );
        provider.shutdown().await;
    }
}
