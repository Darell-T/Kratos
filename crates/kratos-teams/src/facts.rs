use std::collections::BTreeMap;
use std::fmt;
use std::num::NonZeroU32;

use kratos_protocol::Permission;
use serde::{Deserialize, Serialize};

use crate::decisions::Decision;
use crate::evidence::{EvidenceCheck, ProbeCapture, Rerun};
use crate::members::{Bindings, MemberId};
use crate::reports::{FindingId, Reported};
use crate::security_triggers::{Trigger, TriggerHit};
use crate::task_plan::{ProbeConstraints, ScopePattern};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct FactSeq(pub u64);

impl FactSeq {
    pub fn next(self) -> FactSeq {
        FactSeq(self.0 + 1)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct StepId(pub FactSeq);

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct MessageId(String);

impl MessageId {
    pub(crate) fn due_at(seq: FactSeq) -> MessageId {
        MessageId(format!("m{}", seq.0))
    }

    pub fn new(id: impl Into<String>) -> MessageId {
        MessageId(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DeliveryId(String);

impl DeliveryId {
    pub fn new(id: impl Into<String>) -> DeliveryId {
        DeliveryId(id.into())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ContinuationId(String);

impl ContinuationId {
    pub fn new(id: impl Into<String>) -> ContinuationId {
        ContinuationId(id.into())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Sha(String);

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("`{0}` is not a git object id (40 or 64 lowercase hex digits)")]
pub struct ShaError(pub String);

impl Sha {
    pub fn parse(text: &str) -> Result<Sha, ShaError> {
        let is_hex = text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
        if is_hex && matches!(text.len(), 40 | 64) {
            Ok(Sha(text.to_owned()))
        } else {
            Err(ShaError(text.to_owned()))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Sha {
    type Error = ShaError;

    fn try_from(text: String) -> Result<Sha, ShaError> {
        Sha::parse(&text)
    }
}

impl From<Sha> for String {
    fn from(sha: Sha) -> String {
        sha.0
    }
}

impl fmt::Display for Sha {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct UnixMillis(pub u64);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RulesSnapshot {
    pub agents_md: Option<String>,
    pub claude_md: Option<String>,
    pub review_md: Option<String>,
}

impl RulesSnapshot {
    pub(crate) fn instruction_files(&self) -> [(&'static str, Option<&str>); 2] {
        [
            ("AGENTS.md", self.agents_md.as_deref()),
            ("CLAUDE.md", self.claude_md.as_deref()),
        ]
    }

    pub fn files(&self) -> [(&'static str, Option<&str>); 3] {
        let [agents, claude] = self.instruction_files();
        [agents, claude, ("REVIEW.md", self.review_md.as_deref())]
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProbePolicy {
    #[default]
    UserDecides,
    Delegated {
        constraints: ProbeConstraints,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RoundCap(NonZeroU32);

impl RoundCap {
    pub fn new(rounds: u32) -> Option<RoundCap> {
        NonZeroU32::new(rounds).map(RoundCap)
    }

    pub fn get(self) -> u32 {
        self.0.get()
    }
}

impl Default for RoundCap {
    fn default() -> RoundCap {
        const THREE: NonZeroU32 = NonZeroU32::new(3).unwrap();
        RoundCap(THREE)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LargeChange {
    pub files: u32,
    pub lines: u32,
}

impl Default for LargeChange {
    fn default() -> LargeChange {
        LargeChange {
            files: 10,
            lines: 400,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeSize {
    pub files: u32,
    pub lines: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Depth {
    Single,
    Thorough,
}

impl LargeChange {
    pub(crate) fn depth_of(self, size: ChangeSize) -> Depth {
        if size.files >= self.files || size.lines >= self.lines {
            Depth::Thorough
        } else {
            Depth::Single
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "bool", into = "bool")]
pub enum PlanFirst {
    #[default]
    Off,
    On,
}

impl From<bool> for PlanFirst {
    fn from(enabled: bool) -> Self {
        if enabled { Self::On } else { Self::Off }
    }
}

impl From<PlanFirst> for bool {
    fn from(value: PlanFirst) -> Self {
        value == PlanFirst::On
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "bool", into = "bool")]
pub enum SecurityPass {
    Off,
    #[default]
    On,
}

impl From<bool> for SecurityPass {
    fn from(enabled: bool) -> Self {
        if enabled { Self::On } else { Self::Off }
    }
}

impl From<SecurityPass> for bool {
    fn from(value: SecurityPass) -> Self {
        value == SecurityPass::On
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "bool", into = "bool")]
pub enum AccountHandoff {
    #[default]
    Off,
    On,
}

impl From<bool> for AccountHandoff {
    fn from(enabled: bool) -> Self {
        if enabled { Self::On } else { Self::Off }
    }
}

impl From<AccountHandoff> for bool {
    fn from(value: AccountHandoff) -> Self {
        value == AccountHandoff::On
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskPolicy {
    #[serde(default)]
    pub plan_first: PlanFirst,
    #[serde(default)]
    pub security_pass: SecurityPass,
    #[serde(default)]
    pub probes: ProbePolicy,
    #[serde(default)]
    pub account_handoff: AccountHandoff,
    #[serde(default)]
    pub round_cap: RoundCap,
    #[serde(default)]
    pub large_change: LargeChange,
    pub permission: Permission,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskStarted {
    pub request: String,
    pub constraints: Vec<String>,
    pub scope: Vec<ScopePattern>,
    pub title: String,
    pub branch: String,
    pub base: Sha,
    pub rules: RulesSnapshot,
    pub triggers: Vec<Trigger>,
    pub policy: TaskPolicy,
    pub bindings: Bindings,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StoredFact {
    pub seq: FactSeq,
    pub fact: Fact,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum Fact {
    Task(TaskFact),
    Step(StepFact),
    Quota(QuotaFact),
    Message(MessageFact),
    Roles(RolesFact),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TaskFact {
    TaskStarted { started: Box<TaskStarted> },
    UserDecided { decision: Decision },
    Cleaned { leftover: Vec<String> },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StepFact {
    Prepared,
    TurnEnded {
        message: MessageId,
        ended: Box<Ended>,
    },
    Committed {
        commit: Sha,
        files: Vec<String>,
        size: ChangeSize,
        probe_runs: Vec<ProbeRun>,
    },
    EvidenceChecked {
        checked: Box<EvidenceChecked>,
    },
    StepFailed {
        step: FailedStep,
        error: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum QuotaFact {
    ContinuationScheduled {
        step: StepId,
        continuation: ContinuationId,
        message: MessageId,
        resumes_at: Option<UnixMillis>,
    },
    ContinuationDeclined {
        step: StepId,
        why: Declined,
    },
    AccountHandoff {
        step: StepId,
        outcome: HandoffOutcome,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MessageFact {
    UserMessage {
        delivery: DeliveryId,
        member: MemberId,
        text: String,
    },
    MessageDisposed {
        delivery: DeliveryId,
        how: Disposition,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RolesFact {
    RolesReassigned,
    RoleChangeRejected { reason: String },
}

impl From<TaskFact> for Fact {
    fn from(fact: TaskFact) -> Self {
        Fact::Task(fact)
    }
}

impl From<StepFact> for Fact {
    fn from(fact: StepFact) -> Self {
        Fact::Step(fact)
    }
}

impl From<QuotaFact> for Fact {
    fn from(fact: QuotaFact) -> Self {
        Fact::Quota(fact)
    }
}

impl From<MessageFact> for Fact {
    fn from(fact: MessageFact) -> Self {
        Fact::Message(fact)
    }
}

impl From<RolesFact> for Fact {
    fn from(fact: RolesFact) -> Self {
        Fact::Roles(fact)
    }
}

impl<'de> Deserialize<'de> for Fact {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        let Some(kind) = value.get("kind").and_then(serde_json::Value::as_str) else {
            return Err(serde::de::Error::missing_field("kind"));
        };
        match kind {
            "task_started" | "user_decided" | "cleaned" => {
                serde_json::from_value(value).map(Fact::Task)
            }
            "prepared" | "turn_ended" | "committed" | "evidence_checked" | "step_failed" => {
                serde_json::from_value(value).map(Fact::Step)
            }
            "continuation_scheduled" | "continuation_declined" | "account_handoff" => {
                serde_json::from_value(value).map(Fact::Quota)
            }
            "user_message" | "message_disposed" => serde_json::from_value(value).map(Fact::Message),
            "roles_reassigned" | "role_change_rejected" => {
                serde_json::from_value(value).map(Fact::Roles)
            }
            other => return Err(serde::de::Error::unknown_variant(other, &[])),
        }
        .map_err(serde::de::Error::custom)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Ended {
    Reported { reported: Reported },
    Lost { reason: String },
    QuotaLimit { delivered: bool },
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct EvidenceChecked {
    pub checks: BTreeMap<FindingId, EvidenceCheck>,
    pub rechecks: BTreeMap<FindingId, Rerun>,
    pub probes: Vec<ProbeCapture>,
    pub security_hits: Option<Vec<TriggerHit>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProbeRunOutcome {
    PassedBeforeFix,
    FailedAfterFix,
    Verified { evidence: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "ProbeRunWire", into = "ProbeRunWire")]
pub struct ProbeRun {
    pub from: String,
    pub outcome: ProbeRunOutcome,
}

#[derive(Serialize, Deserialize)]
#[serde(transparent)]
struct WireFlag(bool);

#[derive(Serialize, Deserialize)]
struct ProbeRunWire {
    from: String,
    failed_before_fix: WireFlag,
    passed_after_fix: WireFlag,
    evidence: String,
}

impl From<ProbeRunWire> for ProbeRun {
    fn from(wire: ProbeRunWire) -> Self {
        let outcome = match (wire.failed_before_fix.0, wire.passed_after_fix.0) {
            (false, _) => ProbeRunOutcome::PassedBeforeFix,
            (true, false) => ProbeRunOutcome::FailedAfterFix,
            (true, true) => ProbeRunOutcome::Verified {
                evidence: wire.evidence,
            },
        };
        Self {
            from: wire.from,
            outcome,
        }
    }
}

impl From<ProbeRun> for ProbeRunWire {
    fn from(run: ProbeRun) -> Self {
        let (failed_before_fix, passed_after_fix, evidence) = match run.outcome {
            ProbeRunOutcome::PassedBeforeFix => (WireFlag(false), WireFlag(false), String::new()),
            ProbeRunOutcome::FailedAfterFix => (WireFlag(true), WireFlag(false), String::new()),
            ProbeRunOutcome::Verified { evidence } => (WireFlag(true), WireFlag(true), evidence),
        };
        Self {
            from: run.from,
            failed_before_fix,
            passed_after_fix,
            evidence,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailedStep {
    Prepare,
    Commit,
    Check,
}

impl FailedStep {
    pub fn as_str(self) -> &'static str {
        match self {
            FailedStep::Prepare => "prepare",
            FailedStep::Commit => "commit",
            FailedStep::Check => "check",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Disposition {
    Steered,
    Queued,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Declined {
    TooLong,
    NoResetTime,
    NoRecoveryEvidence,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HandoffOutcome {
    HandedOff,
    Unavailable { reason: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Merged,
    Rejected,
    Cancelled,
}
