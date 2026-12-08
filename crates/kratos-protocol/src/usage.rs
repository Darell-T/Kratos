use serde::{Deserialize, Serialize};

use crate::{MessageId, Provider, Timestamp, TurnId};

/// The body of `GET /api/usage`: every provider account the engine has read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageReport {
    pub accounts: Vec<AccountUsage>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountUsage {
    pub provider: Provider,
    /// The provider's id for the account, never its email, when the provider gave one.
    pub account: Option<String>,
    /// The plan that pays, such as `plus`, when the provider said.
    pub plan: Option<String>,
    pub allowance: Allowance,
    pub buckets: Vec<UsageBucket>,
    /// When Kratos last heard from the provider about this account.
    pub read_at: Timestamp,
}

/// Whether the provider lets the account use its included quota now. Kratos never turns missing
/// information into permission: no answer is `Unavailable`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "state",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Allowance {
    Allowed,
    Blocked,
    Unavailable { reason: String },
}

/// One metered limit, such as Codex's `codex` bucket, with its windows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageBucket {
    pub limit_id: String,
    pub name: Option<String>,
    /// The shorter window, such as five hours.
    pub primary: Option<UsageWindow>,
    /// The longer window, such as a week.
    pub secondary: Option<UsageWindow>,
    /// Set when the provider says the bucket ran out, for example `rate_limit_reached`.
    pub reached: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageWindow {
    pub used_percent: i32,
    pub window_minutes: Option<i64>,
    pub resets_at: Option<Timestamp>,
}

string_id! {
    /// A continuation's id, issued by the scheduler before it sends anything, so a retry of the
    /// same continuation is recognizable.
    #[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
    ContinuationId
}

/// The scheduler's plan to carry on a turn that stopped at a usage limit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Continuation {
    pub id: ContinuationId,
    /// The turn that stopped.
    pub turn_id: TurnId,
    pub waits_on: UsageWait,
    /// When the provider said the limit resets, if it said.
    pub resets_at: Option<Timestamp>,
    #[serde(flatten)]
    pub state: ContinuationState,
}

/// The account and buckets a continuation waits on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageWait {
    pub provider: Provider,
    pub account: Option<String>,
    pub limit_ids: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "state",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ContinuationState {
    /// The "continue when usage is back" box is checked. Kratos asks the provider at `resetsAt`,
    /// or every five minutes when `resetsAt` is null, and continues once it says the account may
    /// run. A check with no answer, or a thread still busy, only means another check later.
    Scheduled,
    /// The box is unchecked, and `why` says why: the user unchecked it, the stop started unchecked
    /// because its wait is longer than a five-hour window or unknown, or something only the
    /// user can settle came up: another signed-in account, a full queue, or a message that failed
    /// or whose delivery is unknown.
    AwaitingUser {
        why: String,
    },
    /// The continuation message is in the thread's queue.
    Sent {
        message_id: MessageId,
    },
    Cancelled {
        reason: String,
    },
}
