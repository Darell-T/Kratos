//! What the actor knows about one Codex thread between store reads.

use std::collections::{HashMap, HashSet};

use kratos_codex_client::types;
use kratos_protocol::{
    AccessLimit, ContextLimit, ContextUsage, FileChange, Message, MessageId, ThreadSettings, TurnId,
};

use super::actor::Reply;
use super::approvals::WaitingRequests;
use super::profiles::NpmCache;
use super::recovery::EndingTurn;
use crate::providers::changes::ChangesRecorder;

pub(super) struct ThreadState {
    pub folder: String,
    pub settings: ThreadSettings,
    /// The settings the current or last turn started with. Codex's requests during a turn are
    /// decided by these, so a change applies from the next turn (D87). A request that arrives with
    /// no turn is decided by the last turn's.
    /// `None` before the first turn, when settings changes have no running work to affect.
    pub turn_settings: Option<ThreadSettings>,
    pub link: ThreadLink,
    /// Requests that wait on the user outside the turn under way: ones naming no turn Kratos
    /// runs, ones from a start that ended with no turn, and ones whose turn's end could not be
    /// recorded. They wait until the user settles them, Codex withdraws them, or the thread
    /// detaches from Codex.
    pub requests_outside_turn: WaitingRequests,
}

impl ThreadState {
    pub(super) fn new(folder: String, settings: ThreadSettings) -> ThreadState {
        ThreadState {
            folder,
            turn_settings: None,
            settings,
            link: ThreadLink::Detached,
            requests_outside_turn: WaitingRequests::default(),
        }
    }

    pub(super) fn turn_settings(&self) -> &ThreadSettings {
        self.turn_settings.as_ref().unwrap_or(&self.settings)
    }

    pub(super) fn attached(&self) -> Option<&AttachedThread> {
        match &self.link {
            ThreadLink::Attached(attached) => Some(attached.as_ref()),
            ThreadLink::Detached | ThreadLink::Attaching { .. } => None,
        }
    }

    pub(super) fn attached_mut(&mut self) -> Option<&mut AttachedThread> {
        match &mut self.link {
            ThreadLink::Attached(attached) => Some(attached.as_mut()),
            ThreadLink::Detached | ThreadLink::Attaching { .. } => None,
        }
    }

    pub(super) fn native_id(&self) -> Option<&str> {
        self.attached().map(|attached| attached.native_id.as_str())
    }

    /// The model Codex runs the thread's turns with: the setting, else the one Codex chose.
    pub(super) fn model(&self) -> Option<&str> {
        match (&self.settings.model, self.attached()) {
            (Some(model), _) => Some(model.as_str()),
            (None, Some(attached)) => Some(&attached.model),
            (None, None) => None,
        }
    }

    /// Every request of the thread that waits on the user: the turn's under way, then those
    /// outside it.
    pub(super) fn waiting_requests(&self) -> impl Iterator<Item = &WaitingRequests> {
        let turn_requests = self
            .attached()
            .and_then(|attached| attached.turn.work())
            .map(|work| &work.requests);
        turn_requests
            .into_iter()
            .chain([&self.requests_outside_turn])
    }

    pub(super) fn waiting_requests_mut(&mut self) -> impl Iterator<Item = &mut WaitingRequests> {
        let turn_requests = match &mut self.link {
            ThreadLink::Attached(attached) => {
                attached.turn.work_mut().map(|work| &mut work.requests)
            }
            ThreadLink::Detached | ThreadLink::Attaching { .. } => None,
        };
        turn_requests
            .into_iter()
            .chain([&mut self.requests_outside_turn])
    }

    /// Where a request Codex sent for `turn_id` waits: with the starting turn, whose id Codex has
    /// not answered yet, or with the running turn of that id. Any other waits outside the turn.
    pub(super) fn where_request_waits(&mut self, turn_id: &TurnId) -> &mut WaitingRequests {
        let turn_work = match &mut self.link {
            ThreadLink::Attached(attached) => attached.turn.work_for_request_mut(turn_id),
            ThreadLink::Detached | ThreadLink::Attaching { .. } => None,
        };
        match turn_work {
            Some(work) => &mut work.requests,
            None => &mut self.requests_outside_turn,
        }
    }

    /// Whether a turn or a steer holds the queue.
    pub(super) fn is_busy(&self) -> bool {
        self.attached().is_some_and(AttachedThread::is_busy)
    }
}

pub(super) enum ThreadLink {
    /// Not loaded. A load that failed leaves the thread here, and the pause says why. Kratos does
    /// not start a new Codex thread in its place (L7), and the next use tries again.
    Detached,
    Attaching {
        /// Discards that wait for Codex to load the thread, run again once it has.
        discards: Vec<(MessageId, Reply<Message>)>,
    },
    Attached(Box<AttachedThread>),
}

impl ThreadLink {
    pub(super) fn attaching() -> ThreadLink {
        ThreadLink::Attaching {
            discards: Vec::new(),
        }
    }

    pub(super) fn take_discards(&mut self) -> Vec<(MessageId, Reply<Message>)> {
        match self {
            ThreadLink::Attaching { discards } => std::mem::take(discards),
            ThreadLink::Detached | ThreadLink::Attached(_) => Vec::new(),
        }
    }
}

/// A thread Codex has loaded, and the work under way in that session. Letting go of the session
/// lets go of its turn, steers, and file changes with it.
pub(super) struct AttachedThread {
    pub native_id: String,
    pub model: String,
    /// The context limit Codex loaded the thread with (D76).
    pub context_limit: Option<ContextLimit>,
    /// The access under which this session may have cached approval grants.
    pub access: AccessLimit,
    pub npm_cache: NpmCache,
    pub turn: TurnState,
    /// Messages being steered into the running turn. The queue waits for their answers.
    pub steering: HashSet<MessageId>,
    /// File changes by item id, for the approval Codex sends after the item starts. A turn's start
    /// clears them, and so does recording its end. A request that arrives with no turn reads what
    /// is left.
    pub file_items: HashMap<String, Vec<FileChange>>,
}

impl AttachedThread {
    pub(super) fn new(
        native_id: String,
        model: String,
        context_limit: Option<ContextLimit>,
        access: AccessLimit,
        npm_cache: NpmCache,
    ) -> AttachedThread {
        AttachedThread {
            native_id,
            model,
            context_limit,
            access,
            npm_cache,
            turn: TurnState::Idle,
            steering: HashSet::new(),
            file_items: HashMap::new(),
        }
    }

    pub(super) fn is_busy(&self) -> bool {
        !matches!(self.turn, TurnState::Idle) || !self.steering.is_empty()
    }

    /// The running turn a queued message may steer into: one the user has not asked to stop.
    pub(super) fn steerable_turn(&self) -> Option<&TurnId> {
        match &self.turn {
            TurnState::Running { turn_id, work } if !work.is_stop_requested() => Some(turn_id),
            TurnState::Idle
            | TurnState::Starting { .. }
            | TurnState::Running { .. }
            | TurnState::EndNotRecorded(_) => None,
        }
    }

    /// What the session leaves unsettled when Codex lets go of the thread: the messages Codex may
    /// or may not have taken, the turn under way, and that turn's waiting requests. Stops that
    /// waited for a start succeed, since no turn runs.
    pub(super) fn into_unsettled(self) -> (Vec<MessageId>, Option<EndingTurn>, WaitingRequests) {
        let mut sending: Vec<MessageId> = self.steering.into_iter().collect();
        let (running_turn, requests) = match self.turn {
            TurnState::Idle => (None, WaitingRequests::default()),
            TurnState::Starting {
                message_id,
                mut work,
                ..
            } => {
                sending.push(message_id);
                answer_stopped(work.stop.take_waiters());
                (None, work.requests)
            }
            TurnState::Running { turn_id, work } => {
                let (ending, requests) = work.into_ending(turn_id);
                (Some(ending), requests)
            }
            TurnState::EndNotRecorded(ending) => (Some(ending), WaitingRequests::default()),
        };
        (sending, running_turn, requests)
    }
}

pub(super) fn answer_stopped(stop_waiters: Vec<Reply<()>>) {
    for waiter in stop_waiters {
        let _ = waiter.send(Ok(()));
    }
}

#[derive(Default)]
pub(super) enum StopRequest {
    #[default]
    NotRequested,
    /// The user asked to stop the turn. `stop_id` names this request's deadline, so a deadline
    /// left from an earlier turn changes nothing. `waiters` are the stops asked for while the
    /// turn started, answered once its id is known.
    Requested {
        stop_id: uuid::Uuid,
        waiters: Vec<Reply<()>>,
    },
}

impl StopRequest {
    /// Records a stop. Returns the new request's id when none was out, so its deadline can start.
    /// `waiter` waits for a starting turn's id.
    pub(super) fn request(&mut self, waiter: Option<Reply<()>>) -> Option<uuid::Uuid> {
        match self {
            StopRequest::Requested { waiters, .. } => {
                waiters.extend(waiter);
                None
            }
            StopRequest::NotRequested => {
                let stop_id = uuid::Uuid::new_v4();
                *self = StopRequest::Requested {
                    stop_id,
                    waiters: waiter.into_iter().collect(),
                };
                Some(stop_id)
            }
        }
    }

    fn take_waiters(&mut self) -> Vec<Reply<()>> {
        match self {
            StopRequest::Requested { waiters, .. } => std::mem::take(waiters),
            StopRequest::NotRequested => Vec::new(),
        }
    }
}

/// What Codex reported during a turn, kept from its start, since reports can arrive before the
/// start's answer, until its end is recorded.
#[derive(Default)]
pub(super) struct TurnWork {
    pub stop: StopRequest,
    pub changes: ChangesRecorder,
    /// The latest context report (D76).
    pub context: Option<ContextUsage>,
    /// The text of the turn's latest reply, which is the report under a report format.
    pub last_reply: Option<String>,
    /// The turn's approvals and questions that wait on the user, so they end with it.
    pub requests: WaitingRequests,
}

impl TurnWork {
    pub(super) fn is_stop_requested(&self) -> bool {
        matches!(self.stop, StopRequest::Requested { .. })
    }

    /// The turn's end as the records keep it, and its requests still waiting.
    pub(super) fn into_ending(self, turn_id: TurnId) -> (EndingTurn, WaitingRequests) {
        let ending = EndingTurn {
            stopped: self.is_stop_requested(),
            id: turn_id,
            changes: self.changes.finish(),
            context: self.context,
        };
        (ending, self.requests)
    }
}

/// Turns Codex reported finished, by their Codex ids.
pub(super) type CompletedTurns = HashMap<String, types::Turn>;

pub(super) enum TurnState {
    Idle,
    /// `turn/start` is out for `message_id`.
    Starting {
        message_id: MessageId,
        /// Turns Codex reported finished before it answered. The starting turn's is among them
        /// when it ended that fast, and it ends as soon as its id is known.
        completed_before_answer: CompletedTurns,
        work: TurnWork,
    },
    Running {
        turn_id: TurnId,
        work: TurnWork,
    },
    /// Codex ended the turn, but the write that records the end failed, so Codex is stopping
    /// (L2). Its exit settles the turn.
    EndNotRecorded(EndingTurn),
}

impl TurnState {
    pub(super) fn starting(message_id: MessageId) -> TurnState {
        TurnState::Starting {
            message_id,
            completed_before_answer: HashMap::new(),
            work: TurnWork::default(),
        }
    }

    /// What the starting or running turn has gathered. `None` with no turn under way, where
    /// Codex's reports belong to no turn and are not kept.
    pub(super) fn work_mut(&mut self) -> Option<&mut TurnWork> {
        match self {
            TurnState::Starting { work, .. } | TurnState::Running { work, .. } => Some(work),
            TurnState::Idle | TurnState::EndNotRecorded(_) => None,
        }
    }

    fn work(&self) -> Option<&TurnWork> {
        match self {
            TurnState::Starting { work, .. } | TurnState::Running { work, .. } => Some(work),
            TurnState::Idle | TurnState::EndNotRecorded(_) => None,
        }
    }

    fn work_for_request_mut(&mut self, turn_id: &TurnId) -> Option<&mut TurnWork> {
        match self {
            TurnState::Starting { work, .. } => Some(work),
            TurnState::Running {
                turn_id: running,
                work,
            } if running == turn_id => Some(work),
            TurnState::Idle | TurnState::Running { .. } | TurnState::EndNotRecorded(_) => None,
        }
    }

    pub(super) fn running_id(&self) -> Option<&TurnId> {
        match self {
            TurnState::Running { turn_id, .. } => Some(turn_id),
            TurnState::Idle | TurnState::Starting { .. } | TurnState::EndNotRecorded(_) => None,
        }
    }

    /// Makes the starting turn the running turn `turn_id`. Returns the completions Codex reported
    /// before its answer and the stops that waited for it, or `None`, changing nothing, when no
    /// turn is starting.
    pub(super) fn begin_running(
        &mut self,
        turn_id: TurnId,
    ) -> Option<(CompletedTurns, Vec<Reply<()>>)> {
        match std::mem::replace(self, TurnState::Idle) {
            TurnState::Starting {
                completed_before_answer,
                mut work,
                ..
            } => {
                let stop_waiters = work.stop.take_waiters();
                *self = TurnState::Running { turn_id, work };
                Some((completed_before_answer, stop_waiters))
            }
            other => {
                *self = other;
                None
            }
        }
    }

    /// Leaves a starting turn, returning the stops that waited for it and the requests Codex sent
    /// during the start. Any other turn stays.
    pub(super) fn end_start(&mut self) -> (Vec<Reply<()>>, WaitingRequests) {
        match std::mem::replace(self, TurnState::Idle) {
            TurnState::Starting { mut work, .. } => (work.stop.take_waiters(), work.requests),
            other => {
                *self = other;
                (Vec::new(), WaitingRequests::default())
            }
        }
    }

    /// Ends the running turn when Codex's id for it is `finished`, returning its id and what it
    /// gathered. Any other turn stays.
    pub(super) fn end_running(&mut self, finished: &str) -> Option<(TurnId, TurnWork)> {
        match std::mem::replace(self, TurnState::Idle) {
            TurnState::Running { turn_id, work } if turn_id.as_str() == finished => {
                Some((turn_id, work))
            }
            other => {
                *self = other;
                None
            }
        }
    }
}
