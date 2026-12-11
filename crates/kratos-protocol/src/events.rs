use serde::{Deserialize, Serialize};

use crate::{
    AgentItem, Approval, ApprovalDecision, ApprovalId, ContextUsage, Continuation, MessageId,
    MessageInput, MessageOrigin, MessageStatus, Provider, Question, QuestionId, ThreadId,
    ThreadSettings, Timestamp, TurnChanges, TurnId, TurnOutcome,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Seq(u64);

impl Seq {
    pub const BEFORE_FIRST: Seq = Seq(0);

    pub fn new(position: u64) -> Seq {
        Seq(position)
    }

    pub fn get(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum ThreadEventBody {
    #[serde(rename = "user.message")]
    UserMessage { text: String },
    #[serde(rename = "message.queued", rename_all = "camelCase")]
    MessageQueued {
        message_id: MessageId,
        input: Vec<MessageInput>,
        #[serde(flatten)]
        origin: MessageOrigin,
    },
    #[serde(rename = "message.status", rename_all = "camelCase")]
    MessageStatusChanged {
        message_id: MessageId,
        #[serde(flatten)]
        status: MessageStatus,
    },
    #[serde(rename = "turn.started", rename_all = "camelCase")]
    TurnStarted {
        turn_id: TurnId,
        #[serde(default, skip_serializing_if = "TurnOrigin::is_messages")]
        origin: TurnOrigin,
    },
    #[serde(rename = "item.completed", rename_all = "camelCase")]
    ItemCompleted { turn_id: TurnId, item: AgentItem },
    #[serde(rename = "turn.completed", rename_all = "camelCase")]
    TurnCompleted {
        turn_id: TurnId,
        #[serde(flatten)]
        outcome: TurnOutcome,
        changes: TurnChanges,
        context: Option<ContextUsage>,
    },
    #[serde(rename = "approval.requested")]
    ApprovalRequested { approval: Approval },
    #[serde(rename = "approval.decided", rename_all = "camelCase")]
    ApprovalDecided {
        approval_id: ApprovalId,
        decision: ApprovalDecision,
    },
    #[serde(rename = "approval.closed", rename_all = "camelCase")]
    ApprovalClosed {
        approval_id: ApprovalId,
        reason: String,
    },
    #[serde(rename = "question.asked")]
    QuestionAsked { question: Question },
    #[serde(rename = "question.answered", rename_all = "camelCase")]
    QuestionAnswered { question_id: QuestionId },
    #[serde(rename = "question.closed", rename_all = "camelCase")]
    QuestionClosed {
        question_id: QuestionId,
        reason: String,
    },
    #[serde(rename = "thread.paused")]
    ThreadPaused {
        #[serde(flatten)]
        reason: PauseReason,
    },
    #[serde(rename = "thread.resumed")]
    ThreadResumed,
    #[serde(rename = "thread.archived")]
    ThreadArchived,
    #[serde(rename = "settings.changed")]
    SettingsChanged { settings: ThreadSettings },
    #[serde(rename = "provider.error", rename_all = "camelCase")]
    ProviderError {
        turn_id: TurnId,
        message: String,
        will_retry: bool,
    },
    #[serde(rename = "continuation.changed")]
    ContinuationChanged { continuation: Continuation },
    #[serde(rename = "provider.session")]
    ProviderSession {
        provider: Provider,
        plan: Option<String>,
    },
    #[serde(rename = "thread.handedOff")]
    HandedOff { from: Provider, to: Provider },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "reason",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum PauseReason {
    TurnFailed {
        turn_id: TurnId,
        error: String,
    },
    TimedOut {
        turn_id: TurnId,
    },
    Interrupted,
    Refused {
        message_id: MessageId,
        error: String,
    },
    DeliveryUncertain {
        message_id: MessageId,
        error: String,
    },
    Unavailable {
        error: String,
    },
    UsageLimit {
        turn_id: TurnId,
        resets_at: Option<Timestamp>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadEvent {
    pub thread_id: ThreadId,
    pub seq: Seq,
    pub at: Timestamp,
    pub event: ThreadEventBody,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum TurnOrigin {
    #[default]
    Messages,
    #[serde(rename_all = "camelCase")]
    BackgroundTask {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        summary: Option<String>,
    },
}

impl TurnOrigin {
    pub fn is_messages(&self) -> bool {
        matches!(self, TurnOrigin::Messages)
    }
}
