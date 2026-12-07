//! What the actor knows about one Claude thread between store reads: its CLI process, the messages
//! written to it, and the turn they make.

use std::time::{Duration, Instant};

use kratos_claude_client::{Claude, PermissionMode, SessionId};
use kratos_protocol::{MessageId, ReportFormat, SlashCommand, ThreadSettings, Timestamp, TurnId};
use tokio::sync::oneshot;
use tokio::task::AbortHandle;

use super::actor::Reply;
use super::requests::WaitingRequests;

/// The longest wait before a CLI that keeps dying is started again.
const LONGEST_RESTART_WAIT: Duration = Duration::from_secs(60);

/// What a CLI process is launched with. A thread whose next message needs another launch gets a
/// new process, because Claude applies these only when it starts (D87).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SessionConfig {
    pub model: Option<String>,
    pub mode: PermissionMode,
    /// Claude takes the report format in `initialize`, so a change needs a new process too.
    pub report_format: Option<ReportFormat>,
}

impl SessionConfig {
    /// Default and plan modes preserve the permission callbacks Kratos decides (D21).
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
/// decides whether the turn stopped at the usage limit (D39), so the refusal is kept until then.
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

/// Where a stop of the session's work stands. Every stop ends with the work it stopped or with
/// the session, so an idle or closed session is never stopping.
pub(super) enum StopState {
    NotStopping,
    /// A stop asked before the message being written reached Claude. Claude is interrupted once
    /// it has the message.
    AfterSend {
        waiters: Vec<Reply<()>>,
    },
    /// Claude was asked to interrupt. `waiters` hear once Claude acknowledges, or the stopped work
    /// ends.
    Interrupting {
        id: StopId,
        waiters: Vec<Reply<()>>,
    },
}

impl StopState {
    fn into_waiters(self) -> Vec<Reply<()>> {
        match self {
            StopState::NotStopping => Vec::new(),
            StopState::AfterSend { waiters } | StopState::Interrupting { waiters, .. } => waiters,
        }
    }
}

pub(super) struct OpenSession {
    pub claude: Claude,
    pub config: SessionConfig,
    /// Claude has begun a turn in this process, so it has taken a message.
    pub started: bool,
    /// Claude finished a turn in this process, so it works.
    pub worked: bool,
    pub plan: Option<String>,
    /// The slash commands `initialize` listed, which the CLI fixes for the life of the process.
    pub commands: Vec<kratos_claude_client::SlashCommand>,
    /// When the process last sent a frame or served a request.
    pub last_active: Instant,
    pub background_tasks: usize,
    pub report: Option<DueReport>,
    /// Messages written to this process that no result has reported yet. The thread is busy while
    /// any remain (D11).
    pub in_flight: Vec<InFlight>,
    /// The turn the log shows running. It ends at a result, and messages still in flight after it
    /// start the next turn when Claude takes them.
    pub turn: Option<ActiveTurn>,
    /// Why Kratos is closing this process, when it chose to, in place of the exit's own text.
    pub close_reason: Option<String>,
    pub stop: StopState,
    pub requests: WaitingRequests,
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
        stops_asked_while_starting: Vec<Reply<()>>,
    ) -> OpenSession {
        OpenSession {
            claude,
            config,
            started: false,
            worked: false,
            plan,
            commands,
            last_active: Instant::now(),
            background_tasks: 0,
            report: None,
            in_flight: Vec::new(),
            turn: None,
            close_reason: None,
            requests: WaitingRequests::default(),
            stop: if stops_asked_while_starting.is_empty() {
                StopState::NotStopping
            } else {
                StopState::AfterSend {
                    waiters: stops_asked_while_starting,
                }
            },
        }
    }

    /// Ends the stop, if one is under way, and returns the callers waiting for it.
    pub(super) fn finish_stop(&mut self) -> Vec<Reply<()>> {
        std::mem::replace(&mut self.stop, StopState::NotStopping).into_waiters()
    }

    fn is_working(&self) -> bool {
        !self.in_flight.is_empty() || self.turn.is_some()
    }

    /// The log now shows `turn_id` running, or ended when `ended`.
    pub(super) fn note_recorded_turn(&mut self, turn_id: &TurnId, ended: bool) {
        if ended {
            self.turn = None;
        } else {
            self.turn
                .get_or_insert_with(|| ActiveTurn::Messages(turn_id.clone()));
        }
    }

    /// The turn that messages Claude took join, and whether the log already shows it started: the
    /// running turn, or a new one named for the first of `accepted`.
    pub(super) fn turn_joined_by(&self, accepted: &[MessageId]) -> Option<(TurnId, bool)> {
        match (&self.turn, accepted.first()) {
            (Some(turn), _) => Some((turn.id().clone(), true)),
            (None, Some(first)) => Some((super::wire::turn_of(first), false)),
            (None, None) => None,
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
}

/// Failures of the CLI to run, which delay and finally refuse starting it again (L4).
#[derive(Default)]
pub(super) struct Restarts {
    failures_in_a_row: u32,
    not_before: Option<Instant>,
    last_error: String,
    /// The timer that starts the CLI when the wait ends. At most one runs.
    timer: Option<AbortHandle>,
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
        if self.failures_in_a_row >= max_restarts {
            return Start::Refused(format!(
                "Claude failed {} times in a row; the last failure was: {}. Fix what stops it, then resume the thread",
                self.failures_in_a_row, self.last_error
            ));
        }
        match self.not_before {
            Some(not_before) if now < not_before => Start::After(not_before - now),
            _ => Start::Now,
        }
    }

    /// Each failure in a row doubles the wait, up to a minute.
    pub(super) fn failed(&mut self, now: Instant, first_wait: Duration, error: String) {
        let wait = first_wait
            .saturating_mul(1 << self.failures_in_a_row.min(6))
            .min(LONGEST_RESTART_WAIT);
        self.failures_in_a_row += 1;
        self.not_before = Some(now + wait);
        self.last_error = error;
    }

    /// Whether a timer will start the CLI when the wait ends.
    pub(super) fn is_waiting(&self) -> bool {
        self.timer.is_some()
    }

    pub(super) fn wait_with(&mut self, timer: AbortHandle) {
        self.cancel_timer();
        self.timer = Some(timer);
    }

    /// Drops the pending start. A timer that already fired is harmless: it only asks the thread to
    /// look for work again.
    pub(super) fn cancel_timer(&mut self) {
        if let Some(timer) = self.timer.take() {
            timer.abort();
        }
    }

    /// A turn finished, or the user resumed the thread.
    pub(super) fn reset(&mut self) {
        self.cancel_timer();
        *self = Restarts::default();
    }
}

pub(super) enum ActiveTurn {
    Messages(TurnId),
    Background(TurnId),
}

impl ActiveTurn {
    pub fn id(&self) -> &TurnId {
        match self {
            Self::Messages(id) | Self::Background(id) => id,
        }
    }
}

pub(super) struct ThreadState {
    pub turn_settings: Option<ThreadSettings>,
    pub changes: crate::providers::changes::ChangesRecorder,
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
    /// The refusal the latest rate limit event reports, or nothing when that event allowed. Read by
    /// the turn's result.
    pub rejection: Option<Rejection>,
    /// The model that wrote the last reply, which names the window of the turn's context (D76).
    pub answering_model: Option<String>,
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
            turn_settings: None,
            changes: crate::providers::changes::ChangesRecorder::default(),
            folder,
            settings,
            recorded,
            session_id,
            session: Session::Closed,
            epoch: 0,
            restarts: Restarts::default(),
            rejection: None,
            answering_model: None,
            context_window: None,
        }
    }

    pub(super) fn is_busy(&self) -> bool {
        match &self.session {
            Session::Closed => false,
            Session::Opening(_) => true,
            Session::Open(open) => open.is_working(),
        }
    }

    pub(super) fn runs_own_turn(&self) -> bool {
        self.open()
            .is_some_and(|open| matches!(open.turn, Some(ActiveTurn::Background(_))))
    }

    pub(super) fn awaits_background_turn(&self) -> bool {
        self.open()
            .is_some_and(|open| open.turn.is_none() && open.report.is_some())
    }

    pub(super) fn messages_named(&self, ids: &[String]) -> Vec<MessageId> {
        self.open()
            .map(|open| {
                open.in_flight
                    .iter()
                    .filter(|flight| ids.contains(&flight.native))
                    .map(|flight| flight.message_id.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn running_id(&self) -> Option<&TurnId> {
        self.open()?.turn.as_ref().map(ActiveTurn::id)
    }

    /// Claude was asked to interrupt the session's work, which has not ended yet.
    pub(super) fn is_stopping(&self) -> bool {
        self.open()
            .is_some_and(|open| matches!(open.stop, StopState::Interrupting { .. }))
    }

    /// Adds `reply` to the interrupt under way, or to the stops a starting CLI holds. Returns it
    /// when Claude must be interrupted now.
    pub(super) fn join_stop(&mut self, reply: Reply<()>) -> Option<Reply<()>> {
        match &mut self.session {
            Session::Opening(opening) => opening.stop_waiters.push(reply),
            Session::Open(open) => match &mut open.stop {
                StopState::Interrupting { waiters, .. } => waiters.push(reply),
                StopState::NotStopping | StopState::AfterSend { .. } => return Some(reply),
            },
            Session::Closed => return Some(reply),
        }
        None
    }

    pub(super) fn holds_background_work(&self) -> bool {
        self.open().is_some_and(OpenSession::holds_background_work)
    }

    /// When the open process last did anything, if it has nothing to do.
    pub(super) fn idle_since(&self) -> Option<Instant> {
        let open = self.open()?;
        (!self.is_busy() && !self.holds_background_work()).then_some(open.last_active)
    }

    pub(super) fn turn_settings(&self) -> &ThreadSettings {
        self.turn_settings.as_ref().unwrap_or(&self.settings)
    }

    pub(super) fn open(&self) -> Option<&OpenSession> {
        match &self.session {
            Session::Open(open) => Some(open),
            Session::Closed | Session::Opening(_) => None,
        }
    }

    pub(super) fn open_mut(&mut self) -> Option<&mut OpenSession> {
        match &mut self.session {
            Session::Open(open) => Some(open),
            Session::Closed | Session::Opening(_) => None,
        }
    }

    /// Takes the open CLI out of the thread, leaving a starting or closed one in place.
    pub(super) fn take_open_session(&mut self) -> Option<Box<OpenSession>> {
        if !matches!(self.session, Session::Open(_)) {
            return None;
        }
        self.epoch += 1;
        match std::mem::replace(&mut self.session, Session::Closed) {
            Session::Open(open) => Some(open),
            Session::Closed | Session::Opening(_) => None,
        }
    }

    /// Takes the CLI out of the thread, so nothing it sends is heard again.
    pub(super) fn take_session(&mut self) -> Option<TakenSession> {
        self.epoch += 1;
        match std::mem::replace(&mut self.session, Session::Closed) {
            Session::Open(mut open) => Some(TakenSession {
                stop_waiters: open.finish_stop(),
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
        // CLI at a steady rate instead of backing off (L4).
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
        // Catches a stop that hides what the CLI last failed with (L8), and a reset that leaves the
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
}
