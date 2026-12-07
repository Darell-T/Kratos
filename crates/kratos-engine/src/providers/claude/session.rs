//! Starting a thread's CLI process and ending it. Each thread has a process of its own, started
//! when its next message needs one (L4, L5), or when the usage scheduler or the skills route needs
//! a session to ask. A CLI that failed to start is tried again by a message, by the user, or by
//! the next usage read or skills request, each of which asks for a session.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use kratos_claude_client::{Incoming, Launch, SessionId, SessionStart, SettingSource, connect};
use kratos_protocol::{Provider, ThreadId};
use tokio::sync::{mpsc, oneshot};

use super::actor::{Actor, Connected, Done, ProviderLifecycle, Reply, SessionEvent};
use super::threads::{
    OpenSession, OpeningSession, Session, SessionConfig, Start, TakenProcess, TakenSession,
    ThreadState, Waiter,
};
use super::{ClaudeSettings, ProviderError, hooks, permissions, release, wire};

const DISALLOWED_TOOLS: [&str; 1] = ["Monitor"];

impl Actor {
    /// The thread's state, read from the store the first time the actor sees the thread.
    pub(super) async fn load(&mut self, thread_id: &ThreadId) -> Result<(), ProviderError> {
        if self.threads.contains_key(thread_id) {
            return Ok(());
        }
        let stored = self
            .store
            .call({
                let thread_id = thread_id.clone();
                move |store| store.provider_thread(&thread_id)
            })
            .await
            .map_err(|error| match error {
                kratos_store::StoreError::UnknownThread(id) => ProviderError::UnknownThread(id),
                other => ProviderError::Store(other),
            })?;
        if stored.thread.provider != Provider::Claude {
            return Err(ProviderError::Conflict(format!(
                "Thread {thread_id} is not a Claude thread"
            )));
        }
        let session_id = stored
            .native_id
            .as_deref()
            .map(str::parse::<SessionId>)
            .transpose()
            .map_err(|error| {
                ProviderError::Unavailable(format!("The thread's saved Claude session: {error}"))
            })?;
        let (session_id, recorded) = match session_id {
            Some(stored) => (stored, true),
            None => (wire::first_session(thread_id), false),
        };
        self.threads.insert(
            thread_id.clone(),
            ThreadState::new(stored.folder, stored.settings, session_id, recorded),
        );
        Ok(())
    }

    /// Starts the thread's CLI. Inside the wait after a failure it starts nothing: the message
    /// stays queued and a timer asks again when the wait ends. A start that cannot happen at all,
    /// such as one past the failure limit, pauses the thread and leaves its message queued. The
    /// error says why nothing started, and `waiters` hear it too; otherwise they wait for the
    /// start.
    pub(super) async fn open_session(
        &mut self,
        thread_id: &ThreadId,
        config: SessionConfig,
        waiters: Vec<Waiter>,
    ) -> Result<(), String> {
        let thread = self.threads.get_mut(thread_id).expect("dispatch loaded it");
        let launch = match thread
            .restarts
            .start_at(Instant::now(), self.settings.max_restarts)
        {
            Start::Now => launch(&self.settings, thread, &config),
            Start::After(wait) => {
                self.start_after(thread_id, wait);
                let why =
                    format!("Claude failed to start a moment ago and may start again in {wait:?}");
                fail_all(waiters, &why);
                return Err(why);
            }
            Start::Refused(why) => Err(why),
        };
        let launch = match launch {
            Ok(launch) => launch,
            Err(why) => {
                self.pause_unavailable_if_waiting(thread_id, why.clone())
                    .await;
                fail_all(waiters, &why);
                return Err(why);
            }
        };
        thread.epoch += 1;
        let (connect_finished_tx, connect_finished_rx) = oneshot::channel();
        thread.session = Session::Opening(OpeningSession {
            connect_finished: connect_finished_rx,
            waiters,
            stop_waiters: Vec::new(),
        });
        let epoch = thread.epoch;
        let thread_id = thread_id.clone();
        let report_format = config.report_format.clone();
        let program = self.settings.program.clone();
        let env_set = self.settings.env_set.clone();
        let done = self.done.clone();
        tokio::spawn(async move {
            let result = match release::supported(&program, &env_set).await {
                Err(why) => Err(why),
                Ok(()) => connect(
                    launch,
                    hooks::initialize(report_format),
                    permissions::startup,
                )
                .await
                .map_err(|error| error.to_string()),
            };
            let completion = Done::Opened {
                thread_id,
                epoch,
                config,
                result: result.map(|(claude, incoming, initialized)| {
                    Box::new(Connected {
                        claude,
                        incoming,
                        initialized,
                    })
                }),
                connect_finished: connect_finished_tx,
            };
            if let Err(mpsc::error::SendError(Done::Opened {
                result: Ok(connected),
                connect_finished,
                ..
            })) = done.send(completion)
            {
                connected.claude.close().await;
                drop(connect_finished);
            }
        });
        Ok(())
    }

    /// Runs `waiter` once the thread's CLI is up, starting one when none runs. A CLI that cannot
    /// start answers the waiter with why.
    pub(super) async fn when_open(&mut self, thread_id: &ThreadId, waiter: Waiter) {
        match &self.lifecycle {
            ProviderLifecycle::Running => {}
            ProviderLifecycle::ClosingForUpdate { .. } | ProviderLifecycle::HeldForUpdate => {
                waiter.reject(ProviderError::Conflict(
                    "Claude Code is updating. Ask again once it finishes".to_owned(),
                ));
                return;
            }
            ProviderLifecycle::Parked { reason } => {
                waiter.reject(ProviderError::Unavailable(reason.clone()));
                return;
            }
        }
        if let Err(error) = self.load(thread_id).await {
            waiter.reject(error);
            return;
        }
        let thread = self
            .threads
            .get_mut(thread_id)
            .expect("when_open loaded the thread above");
        match &mut thread.session {
            Session::Open(open) | Session::Closing { open, .. } => {
                open.last_active = Instant::now();
                self.serve(thread_id, waiter);
            }
            Session::Opening(opening) => opening.waiters.push(waiter),
            Session::Closed => {
                let config = SessionConfig::of(&thread.settings);
                let _ = self.open_session(thread_id, config, vec![waiter]).await;
            }
        }
    }

    fn serve(&self, thread_id: &ThreadId, waiter: Waiter) {
        match waiter {
            Waiter::Usage(reply) => self.read_usage(thread_id, Some(reply)),
            Waiter::Commands(reply) => {
                let open = self.threads.get(thread_id).and_then(|thread| thread.open());
                let _ = reply.send(match open {
                    Some(open) => Ok(wire::slash_commands(&open.commands)),
                    None => Err(ProviderError::Unavailable("Claude is not running".into())),
                });
            }
        }
    }

    /// Asks the thread to look for work again once `wait` has passed. One timer serves the thread,
    /// however many sends and retries ask in the meantime.
    fn start_after(&mut self, thread_id: &ThreadId, wait: Duration) {
        let thread = self.threads.get_mut(thread_id).expect("dispatch loaded it");
        if thread.restarts.is_waiting() {
            return;
        }
        let (done, thread_id) = (self.done.clone(), thread_id.clone());
        let timer = tokio::spawn({
            let thread_id = thread_id.clone();
            async move {
                tokio::time::sleep(wait).await;
                // The actor holds the receiver for as long as it runs.
                let _ = done.send(Done::RestartDue { thread_id });
            }
        });
        thread.restarts.wait_with(timer.abort_handle());
    }

    /// The wait after a failure ended. The thread starts its CLI if a message still waits.
    pub(super) async fn on_restart_due(&mut self, thread_id: ThreadId) {
        if let Some(thread) = self.threads.get_mut(&thread_id) {
            thread.restarts.cancel_timer();
            self.dispatch(&thread_id).await;
        }
    }

    pub(super) async fn on_opened(
        &mut self,
        thread_id: ThreadId,
        epoch: u64,
        config: SessionConfig,
        result: Result<Box<Connected>, String>,
        connect_finished: oneshot::Sender<()>,
    ) {
        let opening = self
            .threads
            .get_mut(&thread_id)
            .filter(|thread| thread.epoch == epoch)
            .and_then(ThreadState::take_opening);
        let Some(opening) = opening else {
            if let Ok(connected) = result {
                self.retiring.spawn(async move {
                    connected.claude.close().await;
                    drop(connect_finished);
                });
            }
            return;
        };
        drop(connect_finished);
        match result {
            Ok(connected) => {
                self.on_started(thread_id.clone(), epoch, config, *connected, opening)
                    .await;
            }
            Err(error) => {
                let reason = format!("Claude could not start: {error}");
                fail_all(opening.waiters, &reason);
                answer_stops(opening.stop_waiters);
                if let Some(thread) = self.threads.get_mut(&thread_id) {
                    thread.restarts.failed(
                        Instant::now(),
                        self.settings.restart_wait,
                        reason.clone(),
                    );
                }
                self.pause_unavailable_if_waiting(&thread_id, reason).await;
            }
        }
    }

    async fn on_started(
        &mut self,
        thread_id: ThreadId,
        epoch: u64,
        config: SessionConfig,
        connected: Connected,
        opening: OpeningSession,
    ) {
        let Connected {
            claude,
            incoming,
            initialized,
        } = connected;
        let OpeningSession {
            waiters,
            stop_waiters,
            ..
        } = opening;
        let plan = wire::plan(&initialized);
        self.note_plan(plan.as_deref());
        let Some(thread) = self.threads.get_mut(&thread_id) else {
            return;
        };
        thread.session = Session::Open(Box::new(OpenSession::new(
            claude,
            config,
            plan,
            initialized.commands,
        )));
        // A new process has seen no rate limit event, so one left by an earlier process must not
        // decide how this process's first turn ended.
        thread.rejection = None;
        tokio::spawn(forward(
            thread_id.clone(),
            epoch,
            incoming,
            self.frames.clone(),
        ));
        self.read_usage(&thread_id, None);
        for waiter in waiters {
            self.serve(&thread_id, waiter);
        }
        self.dispatch(&thread_id).await;
        let nothing_to_stop = match self.threads.get_mut(&thread_id) {
            Some(thread) => thread.stop_after_send(stop_waiters),
            None => stop_waiters,
        };
        answer_stops(nothing_to_stop);
    }

    /// Ends the thread's CLI while it is idle, so the next message starts one with the settings
    /// then in force. Its exit is not heard.
    pub(super) fn retire_session(&mut self, thread_id: &ThreadId) {
        // A closing CLI is already ending, and its close task in `retiring` covers it.
        if self
            .threads
            .get(thread_id)
            .is_some_and(ThreadState::is_closing)
        {
            return;
        }
        if let Some(process) =
            self.take_session(thread_id, "Claude's session closed before it started")
        {
            self.retiring.spawn(process.close());
        }
    }

    /// Ends an archived thread's CLI and answers once it exited, so no process holds the thread's
    /// folder. Nothing starts it again: the store refuses an archived thread's messages.
    pub(super) fn close_archived(&mut self, thread_id: &ThreadId, reply: Reply<()>) {
        let taken = self.take_session(thread_id, "The thread is archived");
        self.retiring.spawn(async move {
            if let Some(process) = taken {
                process.close().await;
            }
            let _ = reply.send(Ok(()));
        });
    }

    /// Takes the thread's CLI out of its state. Callers waiting for a CLI that was still starting
    /// hear `why_waiters_fail`, and stops are answered: nothing is left running to stop.
    fn take_session(
        &mut self,
        thread_id: &ThreadId,
        why_waiters_fail: &str,
    ) -> Option<TakenProcess> {
        let TakenSession {
            process,
            start_waiters,
            stop_waiters,
        } = self.threads.get_mut(thread_id)?.take_session()?;
        fail_all(start_waiters, why_waiters_fail);
        answer_stops(stop_waiters);
        Some(process)
    }

    /// The native updater replaces files the CLI may still have open.
    pub(super) async fn hold_for_update(&mut self, reply: Reply<()>) {
        if reply.is_closed() {
            return;
        }
        match &self.lifecycle {
            ProviderLifecycle::Running => {}
            ProviderLifecycle::Parked { reason } => {
                let _ = reply.send(Err(ProviderError::Unavailable(reason.clone())));
                return;
            }
            ProviderLifecycle::ClosingForUpdate { .. } | ProviderLifecycle::HeldForUpdate => {
                let _ = reply.send(Err(ProviderError::Conflict(
                    "Claude Code is already updating".to_owned(),
                )));
                return;
            }
        }
        if self.threads.values().any(ThreadState::is_busy) {
            let _ = reply.send(Err(ProviderError::Conflict(
                "Claude Code cannot update while a Claude thread is working. Update once its turn ends"
                    .to_owned(),
            )));
            return;
        }
        if self
            .threads
            .values()
            .any(ThreadState::holds_background_work)
        {
            let _ = reply.send(Err(ProviderError::Conflict(
                "Claude Code cannot update while a Claude thread runs a background command, which \
                 closing its CLI would end. Update once the command ends"
                    .to_owned(),
            )));
            return;
        }
        self.lifecycle = ProviderLifecycle::ClosingForUpdate { waiter: reply };
        for thread_id in self.threads.keys().cloned().collect::<Vec<_>>() {
            self.retire_session(&thread_id);
        }
        self.release_updater_when_idle().await;
    }

    pub(super) async fn release_updater_when_idle(&mut self) {
        if !self.retiring.is_empty()
            || !matches!(self.lifecycle, ProviderLifecycle::ClosingForUpdate { .. })
        {
            return;
        }
        let ProviderLifecycle::ClosingForUpdate { waiter } =
            std::mem::replace(&mut self.lifecycle, ProviderLifecycle::HeldForUpdate)
        else {
            return;
        };
        if waiter.send(Ok(())).is_err() {
            self.lifecycle = ProviderLifecycle::Running;
            self.dispatch_all().await;
        }
    }

    pub(super) async fn end_update_hold(&mut self) -> Result<(), ProviderError> {
        match &self.lifecycle {
            ProviderLifecycle::HeldForUpdate => {
                self.lifecycle = ProviderLifecycle::Running;
                self.dispatch_all().await;
                Ok(())
            }
            ProviderLifecycle::ClosingForUpdate { waiter } if waiter.is_closed() => {
                self.lifecycle = ProviderLifecycle::Running;
                self.dispatch_all().await;
                Ok(())
            }
            ProviderLifecycle::ClosingForUpdate { .. } => Err(ProviderError::Conflict(
                "Claude Code is still closing sessions for an update".to_owned(),
            )),
            ProviderLifecycle::Running => Ok(()),
            ProviderLifecycle::Parked { reason } => Err(ProviderError::Unavailable(reason.clone())),
        }
    }

    async fn dispatch_all(&mut self) {
        let thread_ids: Vec<_> = self.threads.keys().cloned().collect();
        for thread_id in thread_ids {
            self.dispatch(&thread_id).await;
        }
    }

    pub(super) fn close_sessions_idle_for(&mut self, idle_for: Duration) {
        let now = Instant::now();
        let idle: Vec<ThreadId> = self
            .threads
            .iter()
            .filter(|(_, thread)| {
                thread
                    .idle_since()
                    .is_some_and(|since| now.duration_since(since) >= idle_for)
            })
            .map(|(thread_id, _)| thread_id.clone())
            .collect();
        for thread_id in idle {
            self.retire_session(&thread_id);
        }
    }

    /// Ends the thread's CLI because Kratos chose to. Its exit arrives as usual, and `reason`
    /// stands in for the exit's own text.
    pub(super) fn close_session(&mut self, thread_id: &ThreadId, reason: &str) {
        let Some(claude) = self
            .threads
            .get_mut(thread_id)
            .and_then(|thread| thread.begin_closing(reason))
        else {
            return;
        };
        eprintln!("closing Claude for thread {thread_id}: {reason}");
        self.retiring.spawn(async move { claude.close().await });
    }
}

pub(super) fn answer_stops(waiters: Vec<Reply<()>>) {
    for waiter in waiters {
        let _ = waiter.send(Ok(()));
    }
}

pub(super) fn fail_all(waiters: Vec<Waiter>, why: &str) {
    for waiter in waiters {
        waiter.fail(why);
    }
}

/// The launch of `thread`'s CLI. Refuses a thread whose saved session has no transcript left to
/// resume, because starting a new session in its place would lose the thread's history without
/// telling the user (L7).
fn launch(
    settings: &ClaudeSettings,
    thread: &mut ThreadState,
    config: &SessionConfig,
) -> Result<Launch, String> {
    let id = thread.session_id;
    let start = SessionStart::for_session(&settings.claude_home, Path::new(&thread.folder), id)
        .map_err(|error| format!("Kratos cannot check Claude's saved session: {error}"))?;
    if thread.recorded && matches!(start, SessionStart::New(_)) {
        return Err(format!(
            "Claude cannot resume this thread: its saved session {id} is gone from Claude's own history. Kratos does not start a new session in its place"
        ));
    }
    let mut launch = Launch::new(
        settings.program.clone(),
        PathBuf::from(&thread.folder),
        start,
    );
    launch.model = config.model.clone();
    launch.permission_mode = config.mode;
    // The user's own settings, never the folder's: a repository cannot change what the agent may do (D21).
    launch.setting_sources = vec![SettingSource::User];
    launch.disallowed_tools = DISALLOWED_TOOLS.map(str::to_owned).to_vec();
    launch.env_set = settings.env_set.clone();
    launch.control_timeout = settings.control_timeout;
    launch.max_line_bytes = settings.max_line_bytes;
    Ok(launch)
}

/// Hands the actor each frame the CLI writes, tagged with its session.
async fn forward(
    thread_id: ThreadId,
    epoch: u64,
    mut incoming: mpsc::Receiver<Incoming>,
    frames: mpsc::Sender<SessionEvent>,
) {
    while let Some(incoming) = incoming.recv().await {
        let event = SessionEvent {
            thread_id: thread_id.clone(),
            epoch,
            incoming,
        };
        if frames.send(event).await.is_err() {
            return;
        }
    }
}
