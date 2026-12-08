//! What the actor knows about one Claude thread between store reads: its CLI process, the messages
//! written to it, and the turn they make.

use std::time::{Duration, Instant};

use kratos_claude_client::{Claude, PermissionMode, SessionId};
use kratos_protocol::{MessageId, ReportFormat, SlashCommand, ThreadSettings, Timestamp, TurnId};
use tokio::sync::oneshot;
use tokio::task::AbortHandle;

use super::actor::Reply;
use super::requests::WaitingRequests;
use crate::providers::changes::ChangesRecorder;

/// The longest wait before a CLI that keeps dying is started again.
const LONGEST_RESTART_WAIT: Duration = Duration::from_secs(60);

/// What a CLI process is launched with. A thread whose next message needs another launch gets a
/// new process, because Claude applies these only when it starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SessionConfig {
    pub model: Option<String>,
    pub mode: PermissionMode,
    /// Claude takes the report format in `initialize`, so a change needs a new process too.
    pub report_format: Option<ReportFormat>,
}

impl SessionConfig {
    /// Default and plan modes preserve the permission callbacks Kratos decides.
    pub(super) fn of(settings: &ThreadSettings) -> SessionConfig {
        SessionConfig {
            model: settings
                .model
                .as_ref()
                .map(|model| model.as_str().to_owned()),
            mode: if settings.plan_mode {
                PermissionMode::Plan
            } else {
                PermissionMode::Default
            },
            report_format: settings.turn_report_format().cloned(),
        }
    }
}

/// The server refused a request, as the latest `rate_limit_event` says. Only the turn's result
/// decides whether the turn stopped at the usage limit, so the refusal is kept until then.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Rejection {
    pub resets_at: Option<Timestamp>,
    /// Extra usage pays for the requests, so the refusal of the included quota stops nothing.
    pub is_using_overage: bool,
}

/// A caller waiting for the thread's CLI to be up.
pub(super) enum Waiter {
    /// Reads the account's usage through the session.
    Usage(Reply<()>),
    /// Lists the slash commands the session's `initialize` reported.
    Commands(Reply<Vec<SlashCommand>>),
}

impl Waiter {
    /// Answers the waiter that the CLI cannot be had, with `reason`.
    pub(super) fn fail(self, reason: &str) {
        self.reject(super::ProviderError::Unavailable(reason.to_owned()));
    }

    pub(super) fn reject(self, error: super::ProviderError) {
        match self {
            Waiter::Usage(reply) => drop(reply.send(Err(error))),
            Waiter::Commands(reply) => drop(reply.send(Err(error))),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct ReportId(pub uuid::Uuid);

/// One interrupt Kratos sent, so an earlier interrupt's answer or timer is ignored.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct StopId(pub uuid::Uuid);

/// Where a stop of the session's work stands.
#[derive(Default)]
enum StopState {
    #[default]
    NotStopping,
    /// A stop asked before the message being written reached Claude. Claude is interrupted once
    /// it has the message.
    AfterSend { waiters: Vec<Reply<()>> },
    /// Claude was asked to interrupt. `waiters` hear once Claude acknowledges, or the stopped work
    /// ends.
    Interrupting { id: StopId, waiters: Vec<Reply<()>> },
}

impl StopState {
    fn into_waiters(self) -> Vec<Reply<()>> {
        match self {
            StopState::NotStopping => Vec::new(),
            StopState::AfterSend { waiters } | StopState::Interrupting { waiters, .. } => waiters,
        }
    }
}

/// What a session is doing: the messages written to it, the turn they make, and a stop of that
/// work. Every change that ends the work also ends its stop, so idle work is never stopping.
#[derive(Default)]
pub(super) struct SessionWork {
    /// Messages written to the process that no result has reported yet. The thread is busy while
    /// any remain.
    in_flight: Vec<InFlight>,
    /// The turn the log shows running. It ends at a result, and messages still in flight after it
    /// start the next turn when Claude takes them.
    turn: Option<RunningTurn>,
    stop: StopState,
}

pub(super) enum StopAtTurnEnd {
    Ended(Vec<Reply<()>>),
    InterruptAgain(Vec<Reply<()>>),
}

/// The work a session held when it ended, for its exit to settle.
pub(super) struct EndedWork {
    pub in_flight: Vec<InFlight>,
    pub turn_id: Option<TurnId>,
    /// The files the running turn changed, empty when no turn ran.
    pub changes: kratos_protocol::TurnChanges,
    /// Claude was asked to interrupt the work, so its turn ends interrupted.
    pub stopped: bool,
    pub stop_waiters: Vec<Reply<()>>,
}

impl SessionWork {
    pub(super) fn is_working(&self) -> bool {
        !self.in_flight.is_empty() || self.turn.is_some()
    }

    pub(super) fn has_in_flight(&self) -> bool {
        !self.in_flight.is_empty()
    }

    /// `flight` was written to the process.
    pub(super) fn send(&mut self, flight: InFlight) {
        self.in_flight.push(flight);
    }

    /// Drops a message that never reached Claude. Returns the stop's waiters when no work is left
    /// for the stop.
    pub(super) fn unsent(&mut self, message_id: &MessageId) -> Vec<Reply<()>> {
        self.in_flight
            .retain(|flight| &flight.message_id != message_id);
        if self.is_working() {
            Vec::new()
        } else {
            self.finish_stop()
        }
    }

    pub(super) fn in_flight_named(&self, natives: &[String]) -> Vec<MessageId> {
        self.in_flight
            .iter()
            .filter(|flight| natives.contains(&flight.native))
            .map(|flight| flight.message_id.clone())
            .collect()
    }

    /// The message in flight that Claude took, by its native id.
    pub(super) fn taken(&self, native: &str) -> Option<MessageId> {
        self.in_flight
            .iter()
            .find(|flight| flight.native == native)
            .map(|flight| flight.message_id.clone())
    }

    pub(super) fn turn_id(&self) -> Option<&TurnId> {
        self.turn.as_ref().map(|turn| &turn.id)
    }

    pub(super) fn runs_background_turn(&self) -> bool {
        self.turn
            .as_ref()
            .is_some_and(|turn| turn.kind == TurnKind::BackgroundReport)
    }

    /// Claude began a turn of its own to report background commands.
    pub(super) fn start_background_turn(&mut self, turn_id: TurnId, settings: ThreadSettings) {
        self.turn
            .get_or_insert_with(|| RunningTurn::new(turn_id, TurnKind::BackgroundReport, settings));
    }

    /// The log now shows `turn_id` running, with the settings its first message was sent with.
    pub(super) fn note_turn_started(&mut self, turn_id: TurnId, settings: ThreadSettings) {
        self.turn
            .get_or_insert_with(|| RunningTurn::new(turn_id, TurnKind::Messages, settings));
    }

    /// The settings the work runs with: the running turn's, else those of the first message on its
    /// way to Claude.
    fn settings(&self) -> Option<&ThreadSettings> {
        match &self.turn {
            Some(turn) => Some(&turn.settings),
            None => self.in_flight.first().map(|flight| &flight.settings),
        }
    }

    /// The running turn's requests that wait on the user. There are none without a turn.
    pub(super) fn requests(&self) -> Option<&WaitingRequests> {
        self.turn.as_ref().map(|turn| &turn.requests)
    }

    pub(super) fn requests_mut(&mut self) -> Option<&mut WaitingRequests> {
        self.turn.as_mut().map(|turn| &mut turn.requests)
    }

    /// The turn that messages Claude took join: the running turn, or a new one started by the
    /// first of `accepted` that is in flight.
    pub(super) fn turn_joined_by(&self, accepted: &[MessageId]) -> Option<JoinedTurn> {
        if let Some(turn) = &self.turn {
            return Some(JoinedTurn::Running(turn.id.clone()));
        }
        let first = self
            .in_flight
            .iter()
            .find(|flight| accepted.contains(&flight.message_id))?;
        Some(JoinedTurn::New {
            id: super::wire::turn_of(&first.message_id),
            settings: first.settings.clone(),
        })
    }

    /// The running turn reached its result: it ends, the messages it reported leave, and any stop
    /// ends with it, unless the stop must go on to messages still in flight.
    pub(super) fn end_turn(&mut self, reported: &[MessageId]) -> StopAtTurnEnd {
        let was_stopping = self.is_stopping();
        self.turn = None;
        self.in_flight
            .retain(|flight| !reported.contains(&flight.message_id));
        let waiters = self.finish_stop();
        if was_stopping && self.has_in_flight() {
            StopAtTurnEnd::InterruptAgain(waiters)
        } else {
            StopAtTurnEnd::Ended(waiters)
        }
    }

    /// Claude was asked to interrupt the work, which has not ended yet.
    pub(super) fn is_stopping(&self) -> bool {
        matches!(self.stop, StopState::Interrupting { .. })
    }

    pub(super) fn is_interrupting(&self, id: StopId) -> bool {
        matches!(self.stop, StopState::Interrupting { id: current, .. } if current == id)
    }

    /// Adds `reply` to the interrupt under way. Returns it when Claude must be interrupted now.
    pub(super) fn join_stop(&mut self, reply: Reply<()>) -> Option<Reply<()>> {
        match &mut self.stop {
            StopState::Interrupting { waiters, .. } => {
                waiters.push(reply);
                None
            }
            StopState::NotStopping | StopState::AfterSend { .. } => Some(reply),
        }
    }

    /// Holds stops asked while the CLI started until the message it started for reaches Claude.
    /// Returns them when no message is on its way, as there is nothing to stop.
    pub(super) fn stop_after_send(&mut self, mut waiters: Vec<Reply<()>>) -> Vec<Reply<()>> {
        if waiters.is_empty() || !self.has_in_flight() {
            return waiters;
        }
        waiters.extend(self.finish_stop());
        self.stop = StopState::AfterSend { waiters };
        Vec::new()
    }

    /// The stops that waited for the message being written to reach Claude, which it now has.
    pub(super) fn take_stops_after_send(&mut self) -> Vec<Reply<()>> {
        match std::mem::take(&mut self.stop) {
            StopState::AfterSend { waiters } => waiters,
            other => {
                self.stop = other;
                Vec::new()
            }
        }
    }

    /// Marks the work as interrupted by `id`, joining the stops already waiting to `waiters`. Idle
    /// work has nothing to interrupt, so it hands every waiter back.
    pub(super) fn begin_interrupt(
        &mut self,
        id: StopId,
        waiters: Vec<Reply<()>>,
    ) -> Result<(), Vec<Reply<()>>> {
        let mut all_waiters = self.finish_stop();
        all_waiters.extend(waiters);
        if !self.is_working() {
            return Err(all_waiters);
        }
        self.stop = StopState::Interrupting {
            id,
            waiters: all_waiters,
        };
        Ok(())
    }

    /// Claude acknowledged the interrupt `id`: returns its waiters. The work stays stopping until
    /// it ends.
    pub(super) fn interrupt_answered(&mut self, id: StopId) -> Vec<Reply<()>> {
        match &mut self.stop {
            StopState::Interrupting {
                id: current,
                waiters,
            } if *current == id => std::mem::take(waiters),
            _ => Vec::new(),
        }
    }

    /// Ends the stop, if one is under way, and returns the callers waiting for it.
    fn finish_stop(&mut self) -> Vec<Reply<()>> {
        std::mem::take(&mut self.stop).into_waiters()
    }

    /// The work of a session that ended, with its stop's waiters to answer.
    pub(super) fn end(mut self) -> EndedWork {
        let stopped = self.is_stopping();
        let stop_waiters = self.finish_stop();
        let (turn_id, changes) = match self.turn {
            Some(turn) => (Some(turn.id), turn.changes),
            None => (None, ChangesRecorder::default()),
        };
        EndedWork {
            stop_waiters,
            stopped,
            turn_id,
            changes: changes.finish(),
            in_flight: self.in_flight,
        }
    }
}

/// The turn that messages Claude took join.
#[derive(Clone)]
pub(super) enum JoinedTurn {
    /// The turn the log already shows running.
    Running(TurnId),
    /// A new turn, named for its first message and run with the settings that message was sent
    /// with.
    New {
        id: TurnId,
        settings: ThreadSettings,
    },
}

impl JoinedTurn {
    pub(super) fn id(&self) -> &TurnId {
        match self {
            JoinedTurn::Running(id) | JoinedTurn::New { id, .. } => id,
        }
    }
}

pub(super) struct OpenSession {
    pub claude: Claude,
    pub config: SessionConfig,
    pub progress: ProcessProgress,
    pub plan: Option<String>,
    /// The slash commands `initialize` listed, which the CLI fixes for the life of the process.
    pub commands: Vec<kratos_claude_client::SlashCommand>,
    /// When the process last sent a frame or served a request.
    pub last_active: Instant,
    pub background_tasks: usize,
    pub report: Option<DueReport>,
    pub work: SessionWork,
}

/// How far Claude got with turns in one process, which says how to read its exit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ProcessProgress {
    /// Claude has begun no turn, so it took no message.
    Fresh,
    /// Claude has begun a turn, so a message it was sent may have been taken.
    BeganTurn,
    /// Claude finished a turn, so the process works.
    FinishedTurn,
}

/// A turn Claude owes to report background commands that finished.
pub(super) struct DueReport {
    pub id: ReportId,
    pub finished_tasks: Vec<String>,
    /// Messages wait for the report until the report wait passes. After that Claude may still
    /// send it, and it is still recorded as its own turn.
    pub holds_queue: bool,
}

impl OpenSession {
    pub(super) fn new(
        claude: Claude,
        config: SessionConfig,
        plan: Option<String>,
        commands: Vec<kratos_claude_client::SlashCommand>,
    ) -> OpenSession {
        OpenSession {
            claude,
            config,
            progress: ProcessProgress::Fresh,
            plan,
            commands,
            last_active: Instant::now(),
            background_tasks: 0,
            report: None,
            work: SessionWork::default(),
        }
    }

    pub(super) fn message_wait_reason(&self, wanted: &SessionConfig) -> Option<&'static str> {
        if self
            .report
            .as_ref()
            .is_some_and(|report| report.holds_queue)
        {
            return Some(
                "Claude is finishing a background command report. This message will start afterward.",
            );
        }
        (self.background_tasks > 0 && &self.config != wanted).then_some(super::background::WAITING)
    }

    pub(super) fn note(
        &mut self,
        background: kratos_claude_client::Background,
    ) -> Option<ReportId> {
        match background {
            kratos_claude_client::Background::Running(running) => {
                self.background_tasks = running;
                None
            }
            kratos_claude_client::Background::Ended { summary } => {
                let id = ReportId(uuid::Uuid::new_v4());
                let mut finished_tasks = self
                    .report
                    .take()
                    .map(|report| report.finished_tasks)
                    .unwrap_or_default();
                finished_tasks.extend(summary);
                self.report = Some(DueReport {
                    id,
                    finished_tasks,
                    holds_queue: true,
                });
                Some(id)
            }
        }
    }

    pub(super) fn holds_background_work(&self) -> bool {
        self.background_tasks > 0
            || self
                .report
                .as_ref()
                .is_some_and(|report| report.holds_queue)
    }
}

pub(super) enum Session {
    Closed,
    Opening(OpeningSession),
    Open(Box<OpenSession>),
    /// Kratos is closing the CLI. It takes no new message, but the work it has runs on until it
    /// exits, and its exit reports `reason` in place of its own text.
    Closing {
        open: Box<OpenSession>,
        reason: String,
    },
}

/// A CLI process that is starting.
pub(super) struct OpeningSession {
    /// Ends once the task connecting the CLI finished and closed any CLI the actor no longer
    /// wants. Archive, parking, the update hold, and shutdown wait on it.
    pub connect_finished: oneshot::Receiver<()>,
    /// Callers that wait for the CLI to be up, answered when it is or when it cannot start.
    pub waiters: Vec<Waiter>,
    /// Stops asked while the CLI starts. They wait for the message it is started for.
    pub stop_waiters: Vec<Reply<()>>,
}

/// A session taken out of its thread, with the callers that waited on it, for the caller to
/// answer.
pub(super) struct TakenSession {
    pub process: TakenProcess,
    pub start_waiters: Vec<Waiter>,
    pub stop_waiters: Vec<Reply<()>>,
}

/// A CLI process taken out of its thread, so nothing it sends is heard again.
pub(super) enum TakenProcess {
    Open(Box<OpenSession>),
    Starting(oneshot::Receiver<()>),
}

impl TakenProcess {
    /// Closes the process, or waits until the one still starting has been closed.
    pub(super) async fn close(self) {
        match self {
            TakenProcess::Open(open) => open.claude.close().await,
            TakenProcess::Starting(connect_finished) => {
                let _ = connect_finished.await;
            }
        }
    }
}

/// A message written to the CLI that no result has reported yet.
pub(super) struct InFlight {
    pub message_id: MessageId,
    pub native: String,
    /// The settings a turn this message starts runs with.
    pub settings: ThreadSettings,
}

/// Failures of the CLI to run, which delay and finally refuse starting it again.
#[derive(Default)]
pub(super) enum Restarts {
    #[default]
    NoFailures,
    Failing {
        failures: u32,
        not_before: Instant,
        last_error: String,
        /// The timer that starts the CLI when the wait ends. At most one runs.
        timer: Option<AbortHandle>,
    },
}

/// Whether a new CLI may start now.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Start {
    Now,
    /// The last failure's wait has not ended.
    After(Duration),
    /// The failures reached the limit, so only the user may start the CLI again. Holds why.
    Refused(String),
}

impl Restarts {
    pub(super) fn start_at(&self, now: Instant, max_restarts: u32) -> Start {
        match self {
            Restarts::Failing {
                failures,
                last_error,
                ..
            } if *failures >= max_restarts => Start::Refused(format!(
                "Claude failed {failures} times in a row; the last failure was: {last_error}. Fix what stops it, then resume the thread"
            )),
            Restarts::Failing { not_before, .. } if now < *not_before => {
                Start::After(*not_before - now)
            }
            _ => Start::Now,
        }
    }

    /// Each failure in a row doubles the wait, up to a minute.
    pub(super) fn failed(&mut self, now: Instant, first_wait: Duration, error: String) {
        let (failures, timer) = match std::mem::take(self) {
            Restarts::NoFailures => (0, None),
            Restarts::Failing {
                failures, timer, ..
            } => (failures, timer),
        };
        let wait = first_wait
            .saturating_mul(1 << failures.min(6))
            .min(LONGEST_RESTART_WAIT);
        *self = Restarts::Failing {
            failures: failures + 1,
            not_before: now + wait,
            last_error: error,
            timer,
        };
    }

    /// Whether a timer will start the CLI when the wait ends.
    pub(super) fn is_waiting(&self) -> bool {
        matches!(self, Restarts::Failing { timer: Some(_), .. })
    }

    /// Only a failure's wait starts a timer, so with no failures there is nothing to keep.
    pub(super) fn wait_with(&mut self, new_timer: AbortHandle) {
        if let Restarts::Failing { timer, .. } = self
            && let Some(old_timer) = timer.replace(new_timer)
        {
            old_timer.abort();
        }
    }

    /// Drops the pending start. A timer that already fired is harmless: it only asks the thread to
    /// look for work again.
    pub(super) fn cancel_timer(&mut self) {
        if let Restarts::Failing { timer, .. } = self
            && let Some(timer) = timer.take()
        {
            timer.abort();
        }
    }

    /// A turn finished, or the user resumed the thread.
    pub(super) fn reset(&mut self) {
        self.cancel_timer();
        *self = Restarts::NoFailures;
    }
}

/// The turn the log shows running, with what only this turn uses, so it all ends with the turn.
pub(super) struct RunningTurn {
    id: TurnId,
    kind: TurnKind,
    /// What the turn runs with. A settings change applies from the next turn.
    settings: ThreadSettings,
    requests: WaitingRequests,
    /// The refusal the turn's latest rate limit event reports, or nothing when that event allowed.
    /// Read by the turn's result.
    pub rejection: Option<Rejection>,
    /// The model that wrote the turn's last reply, which names the window of its context.
    pub answering_model: Option<String>,
    pub changes: ChangesRecorder,
}

impl RunningTurn {
    fn new(id: TurnId, kind: TurnKind, settings: ThreadSettings) -> RunningTurn {
        RunningTurn {
            id,
            kind,
            settings,
            requests: WaitingRequests::default(),
            rejection: None,
            answering_model: None,
            changes: ChangesRecorder::default(),
        }
    }
}

#[derive(PartialEq, Eq)]
enum TurnKind {
    /// Messages Claude took started it.
    Messages,
    /// Claude began it on its own to report background commands.
    BackgroundReport,
}

pub(super) struct ThreadState {
    pub folder: String,
    pub settings: ThreadSettings,
    /// The session Claude keeps the thread's history in: the stored one, or the thread's first
    /// session (`wire::first_session`) while the store has none.
    pub session_id: SessionId,
    /// The store holds `session_id`, so Claude has a transcript to resume from.
    pub recorded: bool,
    pub session: Session,
    /// Advances whenever the session ends or another starts, so work for an earlier one is dropped.
    pub epoch: u64,
    pub restarts: Restarts,
    /// The context window the thread's last turn reported, shown with the context each request
    /// reports while a turn runs. `None` until a turn has reported one.
    pub context_window: Option<i64>,
}

impl ThreadState {
    pub(super) fn new(
        folder: String,
        settings: ThreadSettings,
        session_id: SessionId,
        recorded: bool,
    ) -> ThreadState {
        ThreadState {
            folder,
            settings,
            recorded,
            session_id,
            session: Session::Closed,
            epoch: 0,
            restarts: Restarts::default(),
            context_window: None,
        }
    }

    pub(super) fn is_busy(&self) -> bool {
        match &self.session {
            Session::Closed => false,
            Session::Opening(_) => true,
            Session::Open(open) | Session::Closing { open, .. } => open.work.is_working(),
        }
    }

    /// Kratos is closing the thread's CLI, so it takes no new message.
    pub(super) fn is_closing(&self) -> bool {
        matches!(self.session, Session::Closing { .. })
    }

    /// Marks the thread's CLI as closing because Kratos chose to, for `reason`, and returns it to
    /// close.
    pub(super) fn begin_closing(&mut self, reason: &str) -> Option<Claude> {
        let open = match std::mem::replace(&mut self.session, Session::Closed) {
            Session::Open(open) | Session::Closing { open, .. } => open,
            other => {
                self.session = other;
                return None;
            }
        };
        let claude = open.claude.clone();
        self.session = Session::Closing {
            open,
            reason: reason.to_owned(),
        };
        Some(claude)
    }

    pub(super) fn runs_own_turn(&self) -> bool {
        self.open()
            .is_some_and(|open| open.work.runs_background_turn())
    }

    pub(super) fn awaits_background_turn(&self) -> bool {
        self.open()
            .is_some_and(|open| open.work.turn_id().is_none() && open.report.is_some())
    }

    pub(super) fn messages_named(&self, ids: &[String]) -> Vec<MessageId> {
        self.open()
            .map(|open| open.work.in_flight_named(ids))
            .unwrap_or_default()
    }

    pub fn running_id(&self) -> Option<&TurnId> {
        self.open()?.work.turn_id()
    }

    /// Claude was asked to interrupt the session's work, which has not ended yet.
    pub(super) fn is_stopping(&self) -> bool {
        self.open().is_some_and(|open| open.work.is_stopping())
    }

    /// Adds `reply` to the interrupt under way, or to the stops a starting CLI holds. Returns it
    /// when Claude must be interrupted now.
    pub(super) fn join_stop(&mut self, reply: Reply<()>) -> Option<Reply<()>> {
        match &mut self.session {
            Session::Opening(opening) => {
                opening.stop_waiters.push(reply);
                None
            }
            Session::Open(open) | Session::Closing { open, .. } => open.work.join_stop(reply),
            Session::Closed => Some(reply),
        }
    }

    /// Holds stops asked while the CLI started until its message reaches Claude. Returns those
    /// with nothing to stop.
    pub(super) fn stop_after_send(&mut self, waiters: Vec<Reply<()>>) -> Vec<Reply<()>> {
        match self.open_mut() {
            Some(open) => open.work.stop_after_send(waiters),
            None => waiters,
        }
    }

    pub(super) fn holds_background_work(&self) -> bool {
        self.open().is_some_and(OpenSession::holds_background_work)
    }

    /// When the open process last did anything, if it has nothing to do. A closing process is
    /// already ending.
    pub(super) fn idle_since(&self) -> Option<Instant> {
        let Session::Open(open) = &self.session else {
            return None;
        };
        (!self.is_busy() && !self.holds_background_work()).then_some(open.last_active)
    }

    /// The settings the session's work runs with, or the thread's when it has none.
    pub(super) fn turn_settings(&self) -> &ThreadSettings {
        self.open()
            .and_then(|open| open.work.settings())
            .unwrap_or(&self.settings)
    }

    pub(super) fn running_turn(&self) -> Option<&RunningTurn> {
        self.open()?.work.turn.as_ref()
    }

    pub(super) fn running_turn_mut(&mut self) -> Option<&mut RunningTurn> {
        self.open_mut()?.work.turn.as_mut()
    }

    /// The running CLI, open or closing.
    pub(super) fn open(&self) -> Option<&OpenSession> {
        match &self.session {
            Session::Open(open) | Session::Closing { open, .. } => Some(open),
            Session::Closed | Session::Opening(_) => None,
        }
    }

    pub(super) fn open_mut(&mut self) -> Option<&mut OpenSession> {
        match &mut self.session {
            Session::Open(open) | Session::Closing { open, .. } => Some(open),
            Session::Closed | Session::Opening(_) => None,
        }
    }

    /// Takes the running CLI out of the thread, with why Kratos was closing it, leaving a starting
    /// or closed one in place.
    pub(super) fn take_open_session(&mut self) -> Option<(Box<OpenSession>, Option<String>)> {
        self.open()?;
        self.epoch += 1;
        match std::mem::replace(&mut self.session, Session::Closed) {
            Session::Open(open) => Some((open, None)),
            Session::Closing { open, reason } => Some((open, Some(reason))),
            Session::Closed | Session::Opening(_) => None,
        }
    }

    /// Takes the CLI out of the thread, so nothing it sends is heard again.
    pub(super) fn take_session(&mut self) -> Option<TakenSession> {
        self.epoch += 1;
        match std::mem::replace(&mut self.session, Session::Closed) {
            Session::Open(mut open) | Session::Closing { mut open, .. } => Some(TakenSession {
                stop_waiters: open.work.finish_stop(),
                process: TakenProcess::Open(open),
                start_waiters: Vec::new(),
            }),
            Session::Opening(OpeningSession {
                connect_finished,
                waiters,
                stop_waiters,
            }) => Some(TakenSession {
                process: TakenProcess::Starting(connect_finished),
                start_waiters: waiters,
                stop_waiters,
            }),
            Session::Closed => None,
        }
    }

    /// Takes the starting session out of the thread, once its start's result arrived.
    pub(super) fn take_opening(&mut self) -> Option<OpeningSession> {
        match std::mem::replace(&mut self.session, Session::Closed) {
            Session::Opening(opening) => Some(opening),
            other => {
                self.session = other;
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRST_WAIT: Duration = Duration::from_secs(1);

    fn failed_times(restarts: &mut Restarts, start: Instant, times: u32) {
        let mut now = start;
        for number in 1..=times {
            restarts.failed(now, FIRST_WAIT, format!("failure {number}"));
            now += Duration::from_secs(1000);
        }
    }

    #[test]
    fn each_failure_in_a_row_doubles_the_wait_before_the_next_start() {
        // Catches a wait that stays the same after a second death, which would restart a dying
        // CLI at a steady rate instead of backing off.
        let start = Instant::now();
        let mut restarts = Restarts::default();

        assert_eq!(restarts.start_at(start, 5), Start::Now);
        restarts.failed(start, FIRST_WAIT, "one".into());
        assert_eq!(restarts.start_at(start, 5), Start::After(FIRST_WAIT));
        let later = start + FIRST_WAIT;
        assert_eq!(restarts.start_at(later, 5), Start::Now, "the wait ended");
        restarts.failed(later, FIRST_WAIT, "two".into());
        assert_eq!(restarts.start_at(later, 5), Start::After(FIRST_WAIT * 2));
        let again = later + FIRST_WAIT * 2;
        restarts.failed(again, FIRST_WAIT, "three".into());
        assert_eq!(restarts.start_at(again, 5), Start::After(FIRST_WAIT * 4));
    }

    #[test]
    fn the_wait_stops_growing_at_a_minute() {
        // Catches a wait that doubles without end, which would hold a thread for hours.
        let start = Instant::now();
        let mut restarts = Restarts::default();
        failed_times(&mut restarts, start, 4);
        let now = start + Duration::from_secs(10_000);

        restarts.failed(now, Duration::from_secs(40), "slow".into());

        assert_eq!(
            restarts.start_at(now, 99),
            Start::After(LONGEST_RESTART_WAIT)
        );
    }

    #[test]
    fn the_failure_that_reaches_the_limit_refuses_with_the_last_error_until_a_reset() {
        // Catches a stop that hides what the CLI last failed with, and a reset that leaves the
        // count behind, so a user who fixed the problem still cannot start it.
        let start = Instant::now();
        let mut restarts = Restarts::default();
        failed_times(&mut restarts, start, 3);

        let refused = restarts.start_at(start + Duration::from_secs(10_000), 3);
        restarts.reset();

        assert!(
            matches!(&refused, Start::Refused(why)
                if why.contains("3 times in a row") && why.contains("failure 3")),
            "{refused:?}"
        );
        assert_eq!(restarts.start_at(start, 3), Start::Now);
    }

    fn sent(work: &mut SessionWork, id: &str) -> MessageId {
        let message_id = MessageId::new(id.to_owned());
        work.send(InFlight {
            message_id: message_id.clone(),
            native: id.to_owned(),
            settings: ThreadSettings::default(),
        });
        message_id
    }

    fn stop_waiter() -> (
        Reply<()>,
        oneshot::Receiver<Result<(), super::super::ProviderError>>,
    ) {
        oneshot::channel()
    }

    fn stop_id() -> StopId {
        StopId(uuid::Uuid::new_v4())
    }

    #[test]
    fn a_message_that_never_reached_claude_ends_the_stop_once_no_work_is_left() {
        // Catches a stop that outlives the only message it waited on, which left an idle session
        // stopping: its next turn's tools were denied and an old stop timer closed it.
        let mut work = SessionWork::default();
        let message = sent(&mut work, "b");
        let (reply, _answer) = stop_waiter();
        assert!(work.begin_interrupt(stop_id(), vec![reply]).is_ok());

        let answered = work.unsent(&message);

        assert_eq!(answered.len(), 1);
        assert!(!work.is_working());
        assert!(!work.is_stopping());
    }

    #[test]
    fn a_failed_send_keeps_the_stop_while_a_turn_still_runs_and_the_turn_end_ends_it() {
        // Catches a stop answered while its turn still runs, and one the turn's end leaves behind.
        let mut work = SessionWork::default();
        let first = sent(&mut work, "a");
        work.note_turn_started(TurnId::new("turn".to_owned()), ThreadSettings::default());
        let steered = sent(&mut work, "b");
        let (reply, _answer) = stop_waiter();
        assert!(work.begin_interrupt(stop_id(), vec![reply]).is_ok());

        let early = work.unsent(&steered);
        let at_the_end = work.end_turn(&[first]);

        assert!(early.is_empty(), "the turn still runs, so the stop waits");
        assert!(matches!(at_the_end, StopAtTurnEnd::Ended(waiters) if waiters.len() == 1));
        assert!(!work.is_working());
        assert!(!work.is_stopping());
    }

    #[test]
    fn idle_work_hands_an_interrupt_back_instead_of_stopping() {
        // Catches an interrupt that marks idle work as stopping, which no result or exit would end.
        let mut work = SessionWork::default();
        let (reply, _answer) = stop_waiter();

        let refused = work.begin_interrupt(stop_id(), vec![reply]);

        assert!(matches!(refused, Err(waiters) if waiters.len() == 1));
        assert!(!work.is_stopping());
    }

    #[test]
    fn stops_asked_while_starting_wait_for_a_message_on_its_way_and_return_when_none_is() {
        // Catches a starting CLI's stops held by a session with nothing to stop.
        let mut idle = SessionWork::default();
        let (early, _early_answer) = stop_waiter();
        assert_eq!(idle.stop_after_send(vec![early]).len(), 1);
        assert!(idle.take_stops_after_send().is_empty());

        let mut sending = SessionWork::default();
        sent(&mut sending, "a");
        let (held, _held_answer) = stop_waiter();
        assert!(sending.stop_after_send(vec![held]).is_empty());
        assert_eq!(sending.take_stops_after_send().len(), 1);
    }

    #[test]
    fn only_the_current_interrupts_answer_releases_its_waiters() {
        // Catches an earlier interrupt's answer or timer that ends a later stop.
        let mut work = SessionWork::default();
        sent(&mut work, "a");
        let (earlier, later) = (stop_id(), stop_id());
        let (first, _first_answer) = stop_waiter();
        let (second, _second_answer) = stop_waiter();
        assert!(work.begin_interrupt(earlier, vec![first]).is_ok());
        assert!(work.begin_interrupt(later, vec![second]).is_ok());

        let stale = work.interrupt_answered(earlier);
        let current = work.interrupt_answered(later);

        assert!(stale.is_empty());
        assert!(!work.is_interrupting(earlier));
        assert_eq!(current.len(), 2);
        assert!(work.is_stopping(), "the work stays stopping until it ends");
    }

    #[test]
    fn waiting_requests_exist_only_inside_a_running_turn_and_end_with_it() {
        // Catches requests kept beside the turn, which could outlive it and be allowed for a turn
        // that no longer runs.
        let mut work = SessionWork::default();
        assert!(work.requests_mut().is_none(), "no turn runs");
        let message = sent(&mut work, "a");
        work.note_turn_started(TurnId::new("turn".to_owned()), ThreadSettings::default());
        assert!(work.requests_mut().is_some());

        let _ = work.end_turn(&[message]);

        assert!(
            work.requests().is_none(),
            "the turn's requests ended with it"
        );
    }
}
