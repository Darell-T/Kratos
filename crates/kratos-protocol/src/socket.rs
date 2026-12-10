use serde::{Deserialize, Serialize};

use crate::{AgentItem, ContextUsage, Seq, ThreadEvent, ThreadId, TurnId, UsageReport};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ClientMessage {
    Subscribe { thread_id: ThreadId, after: Seq },
    Unsubscribe { thread_id: ThreadId },
    WatchUsage,
    UnwatchUsage,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ServerMessage {
    Event {
        event: ThreadEvent,
    },
    Error {
        message: String,
    },
    Live {
        thread_id: ThreadId,
        update: LiveUpdate,
    },
    Usage {
        report: UsageReport,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum LiveUpdate {
    ReplyDelta {
        turn_id: TurnId,
        item_id: String,
        delta: String,
    },
    Snapshot {
        turn_id: TurnId,
        replies: Vec<ReplySoFar>,
    },
    ItemStarted {
        turn_id: TurnId,
        item: AgentItem,
    },
    Context {
        turn_id: TurnId,
        usage: ContextUsage,
    },
    Waiting {
        reason: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplySoFar {
    pub item_id: String,
    pub text: String,
}
