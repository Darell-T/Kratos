mod agent;
mod changes;
pub mod claude;
pub mod codex;
mod commands;
mod danger;
mod paths;
pub(crate) mod queue;
mod recovery;
mod requests;
pub(crate) mod writes;

pub(crate) use agent::Agent;
pub use agent::Providers;
pub use paths::ProtectedFolders;

use kratos_protocol::{
    AgentItem, ApprovalId, Message, MessageId, MessageOrigin, Permission, Place, QuestionId,
    ThreadId, TurnId,
};
use kratos_store::StoreError;

use crate::store_thread::StoreThread;
use crate::worktrees::check_still_there;

pub(crate) const MAX_PENDING_MESSAGES: usize = 10;

pub(crate) async fn worktree_gone(store: &StoreThread, place: &Place) -> Option<String> {
    check_still_there(store, place)
        .await
        .err()
        .map(|error| error.to_string())
}

pub(crate) fn report_item(turn_id: &TurnId, report: serde_json::Value) -> AgentItem {
    AgentItem::Report {
        id: format!("{turn_id}-report"),
        report,
    }
}

pub(crate) fn sender_label(origin: &MessageOrigin) -> Option<String> {
    let MessageOrigin::Thread { thread_id, limit } = origin else {
        return None;
    };
    let access = match (limit.plan_mode, limit.permission) {
        (true, _) => "Plan mode, which changes nothing",
        (false, Permission::AskMe) => "Ask me",
        (false, Permission::ApproveForMe) => "Approve for me",
        (false, Permission::FullAccess) => "Full access",
    };
    Some(format!(
        "[Message from Kratos thread {}. From this turn on, this thread runs with no more than that \
         thread's permission, {access}, until the user raises it. If that stops you from doing \
         something, say so in your reply instead of working around it. Answer in your reply, which \
         that thread reads. Message it back only if it asks you to.]",
        thread_id.as_str()
    ))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Continued {
    Queued,
    NotOpen,
    NotYet(String),
    NeedsUser(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Sent {
    Queued(Message),
    Existing(Message),
    Full { pending: usize },
}

#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    #[error("Unknown thread {0}")]
    UnknownThread(ThreadId),
    #[error("Unknown message {0}")]
    UnknownMessage(MessageId),
    #[error("Unknown approval {0}")]
    UnknownApproval(ApprovalId),
    #[error("Unknown question {0}")]
    UnknownQuestion(QuestionId),
    #[error("{0}")]
    Conflict(String),
    #[error("{0}")]
    Forbidden(String),
    #[error("{0}")]
    Unsupported(String),
    #[error("{0}")]
    Unavailable(String),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("The provider has stopped")]
    Stopped,
}
