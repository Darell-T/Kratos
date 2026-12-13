use std::collections::{HashMap, HashSet};

use kratos_codex_client::types;
use kratos_protocol::{
    AccessLimit, ContextLimit, ContextUsage, FileChange, Message, MessageId, ThreadSettings, TurnId,
};

use super::actor::Reply;
use super::approvals::WaitingRequests;
use super::profiles::NpmCache;
use super::recovery::{EndingTurn, RecordedTurnEnd, SettlingTurn};
use crate::providers::changes::ChangesRecorder;

pub(super) struct ThreadState {
    pub folder: String,
    pub settings: ThreadSettings,
    pub turn_settings: Option<ThreadSettings>,
    pub link: ThreadLink,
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

    pub(super) fn model(&self) -> Option<&str> {
        match (&self.settings.model, self.attached()) {
            (Some(model), _) => Some(model.as_str()),
            (None, Some(attached)) => Some(&attached.model),
            (None, None) => None,
        }
    }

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

    pub(super) fn is_busy(&self) -> bool {
        self.attached().is_some_and(AttachedThread::is_busy)
    }
}

pub(super) enum ThreadLink {
    Detached,
    Attaching {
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

pub(super) struct AttachedThread {
    pub native_id: String,
    pub model: String,
    pub context_limit: Option<ContextLimit>,
    pub access: AccessLimit,
    pub npm_cache: NpmCache,
    pub turn: TurnState,
    pub steering: HashSet<MessageId>,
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

    pub(super) fn steerable_turn(&self) -> Option<&TurnId> {
        match &self.turn {
            TurnState::Running { turn_id, work } if !work.is_stop_requested() => Some(turn_id),
            TurnState::Idle
            | TurnState::Starting { .. }
            | TurnState::Running { .. }
            | TurnState::EndNotRecorded(_) => None,
        }
    }

    pub(super) fn into_unsettled(self) -> (Vec<MessageId>, Option<SettlingTurn>, WaitingRequests) {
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
                (Some(SettlingTurn::InProgress(ending)), requests)
            }
            TurnState::EndNotRecorded(recorded) => (
                Some(SettlingTurn::Finished(recorded)),
                WaitingRequests::default(),
            ),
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
    Requested {
        stop_id: uuid::Uuid,
        waiters: Vec<Reply<()>>,
    },
}

impl StopRequest {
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

    pub(super) fn take_waiters(&mut self) -> Vec<Reply<()>> {
        match self {
            StopRequest::Requested { waiters, .. } => std::mem::take(waiters),
            StopRequest::NotRequested => Vec::new(),
        }
    }

    pub(super) fn is_requested(&self) -> bool {
        matches!(self, StopRequest::Requested { .. })
    }
}

#[derive(Default)]
pub(super) struct TurnWork {
    pub stop: StopRequest,
    pub changes: ChangesRecorder,
    pub context: Option<ContextUsage>,
    pub last_reply: Option<String>,
    pub requests: WaitingRequests,
}

impl TurnWork {
    pub(super) fn is_stop_requested(&self) -> bool {
        self.stop.is_requested()
    }

    pub(super) fn into_ending(mut self, turn_id: TurnId) -> (EndingTurn, WaitingRequests) {
        answer_stopped(self.stop.take_waiters());
        let ending = EndingTurn {
            stopped: self.stop.is_requested(),
            id: turn_id,
            changes: self.changes.finish(),
            context: self.context,
        };
        (ending, self.requests)
    }
}

pub(super) type CompletedTurns = HashMap<String, types::Turn>;

pub(super) enum TurnState {
    Idle,
    Starting {
        message_id: MessageId,
        completed_before_answer: CompletedTurns,
        work: TurnWork,
    },
    Running {
        turn_id: TurnId,
        work: TurnWork,
    },
    EndNotRecorded(Box<RecordedTurnEnd>),
}

impl TurnState {
    pub(super) fn starting(message_id: MessageId) -> TurnState {
        TurnState::Starting {
            message_id,
            completed_before_answer: HashMap::new(),
            work: TurnWork::default(),
        }
    }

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

    pub(super) fn begin_running(&mut self, turn_id: TurnId) -> Option<(CompletedTurns, bool)> {
        match std::mem::replace(self, TurnState::Idle) {
            TurnState::Starting {
                completed_before_answer,
                work,
                ..
            } => {
                let needs_interrupt = work.is_stop_requested();
                *self = TurnState::Running { turn_id, work };
                Some((completed_before_answer, needs_interrupt))
            }
            other => {
                *self = other;
                None
            }
        }
    }

    pub(super) fn end_start(&mut self) -> (Vec<Reply<()>>, WaitingRequests) {
        match std::mem::replace(self, TurnState::Idle) {
            TurnState::Starting { mut work, .. } => (work.stop.take_waiters(), work.requests),
            other => {
                *self = other;
                (Vec::new(), WaitingRequests::default())
            }
        }
    }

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
