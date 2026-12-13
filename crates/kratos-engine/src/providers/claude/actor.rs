use std::collections::HashMap;
use std::future::Future;
use std::time::Duration;

use kratos_claude_client::{
    Claude, DeliveredMessages, Incoming, Initialized, RequestError, TranscriptError, UsageRead,
};
use kratos_protocol::{Message, MessageId, ThreadId};
use kratos_store::{StoreError, ThreadWrite};
use tokio::sync::{mpsc, oneshot};

use super::recovery::Settling;
use super::session::fail_all;
use super::threads::{SessionConfig, StopId, ThreadState, Waiter};
use super::{ClaudeSettings, ProviderError};
use crate::hub::Hub;
pub(super) use crate::providers::commands::Reply;
use crate::providers::commands::{CommonCommand, QueueCommand, ThreadCommand};
use crate::store_thread::StoreThread;
use crate::usage::{LimitStop, UsageTracker};

const QUEUED_FRAMES: usize = 256;
const IDLE_CHECK_EVERY: Duration = Duration::from_secs(60);

pub(super) enum Command {
    Common(CommonCommand),
    Discard {
        thread_id: ThreadId,
        message_id: MessageId,
        reply: Reply<Message>,
    },
    RefreshAccountUsage {
        reply: Reply<()>,
    },
    HoldForUpdate {
        reply: Reply<()>,
    },
    EndUpdateHold {
        reply: Reply<()>,
    },
    WhenOpen {
        thread_id: ThreadId,
        waiter: Waiter,
    },
    Shutdown {
        reply: oneshot::Sender<()>,
    },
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

pub(super) enum TranscriptWork {
    Settle(Settling),
    Discard {
        message_id: MessageId,
        reply: Reply<Message>,
    },
}

pub(super) enum TurnDone {
    Sent {
        thread_id: ThreadId,
        epoch: u64,
        message_id: MessageId,
        result: Result<(), RequestError>,
    },
    Interrupted {
        thread_id: ThreadId,
        stop_id: StopId,
        result: Result<(), RequestError>,
    },
    StopExpired {
        thread_id: ThreadId,
        stop_id: StopId,
    },
    ReportOverdue {
        thread_id: ThreadId,
        epoch: u64,
        report_id: super::threads::ReportId,
    },
}

pub(super) enum UsageDone {
    Read {
        generation: u64,
        plan: Option<String>,
        result: Result<UsageRead, RequestError>,
        reply: Option<Reply<()>>,
    },
    Probed {
        generation: u64,
        plan: Option<String>,
        result: Result<UsageRead, String>,
    },
}

pub(super) enum Done {
    Opened {
        thread_id: ThreadId,
        epoch: u64,
        config: SessionConfig,
        result: Result<Box<Connected>, String>,
        connect_finished: oneshot::Sender<()>,
    },
    Turn(TurnDone),
    RestartDue {
        thread_id: ThreadId,
    },
    Transcript {
        thread_id: ThreadId,
        work: TranscriptWork,
        result: Result<DeliveredMessages, TranscriptError>,
    },
    Usage(UsageDone),
}

impl From<TurnDone> for Done {
    fn from(done: TurnDone) -> Self {
        Self::Turn(done)
    }
}

impl From<UsageDone> for Done {
    fn from(done: UsageDone) -> Self {
        Self::Usage(done)
    }
}

pub(super) enum ProviderLifecycle {
    Running,
    ClosingForUpdate { waiter: Reply<()> },
    HeldForUpdate,
    Parked { reason: String },
}

impl ProviderLifecycle {
    pub(super) fn may_start_messages(&self) -> bool {
        matches!(self, Self::Running)
    }

    pub(super) fn is_parked(&self) -> bool {
        matches!(self, Self::Parked { .. })
    }
}

pub(crate) struct Actor {
    pub(super) settings: ClaudeSettings,
    pub(super) hub: Hub,
    pub(super) store: StoreThread,
    pub(super) usage: UsageTracker,
    pub(super) signed_in: Option<String>,
    pub(super) usage_probe: Vec<Reply<()>>,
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
            settings,
            hub,
            store,
            usage,
            signed_in: None,
            usage_probe: Vec::new(),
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

    pub(super) fn spawn<F>(&self, work: F)
    where
        F: Future<Output = Done> + Send + 'static,
    {
        let done = self.done.clone();
        tokio::spawn(async move {
            let _ = done.send(work.await);
        });
    }

    async fn on_done(&mut self, done: Done) {
        match done {
            Done::Opened {
                thread_id,
                epoch,
                config,
                result,
                connect_finished,
            } => {
                self.on_opened(thread_id, epoch, config, result, connect_finished)
                    .await
            }
            Done::Turn(turn) => self.on_turn_done(turn).await,
            Done::RestartDue { thread_id } => self.on_restart_due(thread_id).await,
            Done::Transcript {
                thread_id,
                work,
                result,
            } => self.on_transcript(thread_id, work, result).await,
            Done::Usage(usage) => self.on_usage_done(usage),
        }
    }

    async fn on_turn_done(&mut self, done: TurnDone) {
        match done {
            TurnDone::Sent {
                thread_id,
                epoch,
                message_id,
                result,
            } => self.on_sent(thread_id, epoch, message_id, result).await,
            TurnDone::Interrupted {
                thread_id,
                stop_id,
                result,
            } => self.on_interrupted(&thread_id, stop_id, result),
            TurnDone::StopExpired { thread_id, stop_id } => {
                self.on_stop_expired(&thread_id, stop_id)
            }
            TurnDone::ReportOverdue {
                thread_id,
                epoch,
                report_id,
            } => self.on_report_overdue(&thread_id, epoch, report_id).await,
        }
    }

    fn on_usage_done(&mut self, done: UsageDone) {
        match done {
            UsageDone::Read {
                generation,
                plan,
                result,
                reply,
            } => self.on_usage_read(generation, plan, result, reply),
            UsageDone::Probed {
                generation,
                plan,
                result,
            } => self.on_usage_probed(generation, plan, result),
        }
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
        self.refuse_if_parked()?;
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
            thread.restarts.cancel_timer();
            let Some(taken) = thread.take_session() else {
                continue;
            };
            self.retiring.spawn(taken.process.close());
            fail_all(taken.start_waiters, &reason);
            for waiter in taken.stop_waiters {
                let _ = waiter.send(Err(ProviderError::Unavailable(reason.clone())));
            }
        }
    }

    pub(super) fn refuse_if_parked(&self) -> Result<(), ProviderError> {
        match &self.lifecycle {
            ProviderLifecycle::Parked { reason } => Err(ProviderError::Unavailable(reason.clone())),
            ProviderLifecycle::Running
            | ProviderLifecycle::ClosingForUpdate { .. }
            | ProviderLifecycle::HeldForUpdate => Ok(()),
        }
    }

    async fn shutdown(&mut self) {
        for id in self.threads.keys().cloned().collect::<Vec<_>>() {
            let _ = self
                .close_requests(&id, None, "Kratos is shutting down")
                .await;
        }

        for thread in self.threads.values_mut() {
            thread.restarts.cancel_timer();
            if let Some(taken) = thread.take_session() {
                self.retiring.spawn(taken.process.close());
            }
        }
        self.completions.close();
        while let Ok(done) = self.completions.try_recv() {
            if let Done::Opened {
                result: Ok(connected),
                connect_finished,
                ..
            } = done
            {
                self.retiring.spawn(async move {
                    connected.claude.close().await;
                    drop(connect_finished);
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
    async fn the_update_hold_waits_until_a_cli_kratos_closes_has_exited() {
        let mut env = setup_actor(Duration::from_millis(200));
        env.actor.load(&env.thread_id).await.unwrap();
        let config = SessionConfig::of(&env.actor.threads[&env.thread_id].settings);
        env.actor
            .open_session(&env.thread_id, config, Vec::new())
            .await
            .unwrap();
        let opened = env.actor.completions.recv().await.unwrap();
        env.actor.on_done(opened).await;

        env.actor.close_session(&env.thread_id, "test close");
        let (hold_reply, mut hold_rx) = oneshot::channel();
        env.actor.hold_for_update(hold_reply).await;

        assert!(
            matches!(hold_rx.try_recv(), Err(oneshot::error::TryRecvError::Empty)),
            "the update must wait until the closing CLI exited"
        );
        while let Some(closed) = env.actor.retiring.join_next().await {
            closed.unwrap();
            env.actor.release_updater_when_idle().await;
        }
        assert!(matches!(hold_rx.await, Ok(Ok(()))));
    }

    #[tokio::test]
    async fn archiving_a_thread_whose_cli_is_opening_answers_once_that_cli_has_closed() {
        let mut env = setup_actor(Duration::from_millis(200));
        env.actor.load(&env.thread_id).await.unwrap();
        let config = SessionConfig::of(&env.actor.threads[&env.thread_id].settings);
        env.actor
            .open_session(&env.thread_id, config, Vec::new())
            .await
            .unwrap();

        let (archive_reply, mut archived) = oneshot::channel();
        env.actor.close_archived(&env.thread_id, archive_reply);
        let opened = env.actor.completions.recv().await.unwrap();

        assert!(
            matches!(
                archived.try_recv(),
                Err(oneshot::error::TryRecvError::Empty)
            ),
            "archiving must not answer while a CLI it started runs in the thread's folder"
        );
        env.actor.on_done(opened).await;
        while let Some(closed) = env.actor.retiring.join_next().await {
            closed.unwrap();
        }
        assert!(matches!(archived.await, Ok(Ok(()))));
    }

    #[tokio::test]
    async fn background_turn_and_record_run_preserve_state_when_write_fails() {
        let mut env = setup_actor(Duration::ZERO);
        env.actor.load(&env.thread_id).await.unwrap();
        let config = SessionConfig::of(&env.actor.threads[&env.thread_id].settings);
        env.actor
            .open_session(&env.thread_id, config, Vec::new())
            .await
            .unwrap();
        let opened = env.actor.completions.recv().await.unwrap();
        env.actor.on_done(opened).await;
        if let Some(open) = env
            .actor
            .threads
            .get_mut(&env.thread_id)
            .and_then(ThreadState::open_mut)
        {
            open.report = Some(super::super::threads::DueReport {
                id: super::super::threads::ReportId(uuid::Uuid::new_v4()),
                finished_tasks: vec!["kept-task".into()],
                holds_queue: true,
            });
        }

        env.actor
            .write(&env.thread_id, |write| write.archive())
            .await
            .unwrap();
        env.actor.start_background_turn(&env.thread_id).await;
        let report_preserved = env.actor.threads[&env.thread_id]
            .open()
            .and_then(|open| open.report.as_ref())
            .is_some_and(|report| report.finished_tasks == ["kept-task"]);
        assert!(
            report_preserved,
            "start_background_turn wiped open.report on write failure"
        );

        let turn_id = kratos_protocol::TurnId::new("t-bug3".into());
        if let Some(open) = env
            .actor
            .threads
            .get_mut(&env.thread_id)
            .and_then(ThreadState::open_mut)
        {
            open.work
                .start_background_turn(turn_id, ThreadSettings::default());
        }
        if let Some(turn) = env
            .actor
            .threads
            .get_mut(&env.thread_id)
            .and_then(ThreadState::running_turn_mut)
        {
            turn.changes.record(&kratos_protocol::AgentItem::Command {
                id: "cmd-1".into(),
                command: "echo hi".into(),
                cwd: None,
                status: kratos_protocol::ItemStatus::Completed,
                output: kratos_protocol::CappedText::new("", 0),
                exit_code: Some(0),
            });
        }

        let recorded = env
            .actor
            .record_run(
                &env.thread_id,
                Vec::new(),
                Some(super::super::ends::TurnEnd::interrupted()),
            )
            .await;
        assert!(recorded.is_err());
        let activity = env.actor.threads[&env.thread_id]
            .running_turn()
            .expect("turn remains active when write fails")
            .changes
            .snapshot()
            .activity;
        assert_eq!(activity, kratos_protocol::EditActivity::RanCommand);
    }
}
