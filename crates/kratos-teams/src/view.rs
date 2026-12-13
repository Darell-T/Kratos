use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::decisions::DecisionKind;
use crate::evidence::{CapturedText, DropReason, EvidenceCheck, Rerun};
use crate::facts::{
    ChangeSize, ContinuationId, Declined, DeliveryId, Depth, FactSeq, MessageId, Outcome,
    PlanFirst, RulesSnapshot, Sha, StepId, TaskPolicy, UnixMillis,
};
use crate::members::{Bindings, MemberId, Role};
use crate::reports::{
    FindingId, FindingReport, ImplementerDone, Kind, ResponseOutcome, ReviewDone, RulingVerdict,
    Severity, Verdict,
};
use crate::security_triggers::{Trigger, TriggerHit};
use crate::task_plan::{Amendment, PlanChangeRequest, Scope, ScopePattern, ScopeSource, TaskPlan};

pub(crate) const FIX_ATTEMPTS: u32 = 2;
pub(crate) const MAX_QUESTIONS_PER_STEP: u32 = 3;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct TaskView {
    pub request: String,
    pub constraints: Vec<String>,
    pub explicit_scope: Vec<ScopePattern>,
    pub title: String,
    pub branch: String,
    pub base: Sha,
    pub rules: RulesSnapshot,
    pub triggers: Vec<Trigger>,
    pub policy: TaskPolicy,

    pub bindings: Bindings,
    pub pending_roles: Option<Bindings>,

    pub plan: PlanState,
    pub amendments: Vec<Amendment>,
    pub requirements: Vec<String>,

    pub rounds: Vec<Round>,
    pub findings: Vec<Finding>,
    pub rulings: Vec<RulingRecord>,
    pub probes: Vec<Probe>,
    pub directions: Vec<Direction>,
    pub changed_files: BTreeSet<String>,

    pub dirty: bool,
    pub leg_start: usize,
    pub last_reviewed: Option<Sha>,
    pub passes_done: BTreeSet<PassKind>,

    pub suspended: Vec<Suspended>,
    pub phase: Phase,
    pub seq: FactSeq,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PlanRecord {
    pub plan: TaskPlan,
    pub author: Role,
    pub revision: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PlanState {
    NoPlan,
    Drafted(PlanRecord),
    Approved {
        record: PlanRecord,
        conditions: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Phase {
    Active { activity: Activity },
    Waiting { waiting: Waiting },
    Closing { outcome: Outcome },
    Closed { outcome: Outcome },
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Activity {
    Preparing {
        step: StepId,
    },
    Turn {
        turn: Turn,
        hold: Option<Hold>,
    },
    Committing {
        step: StepId,
        then: AfterCommit,
    },
    Checking {
        turn: Turn,
        job: ReviewJob,
        report: ReviewDone,
    },
    Rebinding {
        step: StepId,
        to: Bindings,
        then: Work,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AfterCommit {
    Review { report: ImplementerDone },
    Accept,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Waiting {
    PlanApproval,
    Answer,
    Ruling {
        disputed: Vec<FindingId>,
        commit: Sha,
    },
    PlanChange,
    Findings {
        why: FindingsPause,
        ids: Vec<FindingId>,
    },
    Trouble {
        why: Trouble,
        detail: String,
        left: Activity,
    },
    UsageLimit {
        turn: Turn,
        stop: Stop,
        ask: UsageLimitAsk,
    },
    Approved {
        commit: Sha,
        by: ApprovedBy,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingsPause {
    Stuck,
    Cap,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Trouble {
    InvalidReport,
    Lost,
    UncheckedEdits,
    VerdictMismatch,
    Blocked,
    System,
    RoleChange,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UsageLimitAsk {
    Handoff,
    LongWait { why: Declined },
}

impl UsageLimitAsk {
    pub(crate) fn decisions(self) -> &'static [DecisionKind] {
        match self {
            UsageLimitAsk::Handoff => &[DecisionKind::ApproveHandoff, DecisionKind::DeclineHandoff],
            UsageLimitAsk::LongWait { .. } => &[DecisionKind::KeepWaiting],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovedBy {
    Reviewer,
    User,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Work {
    Plan {
        author: Role,
        feedback: Option<String>,
    },
    Implement {
        brief: Brief,
    },
    Answer {
        question: Question,
    },
    Rule {
        disputed: Vec<FindingId>,
        commit: Sha,
    },
    Review {
        job: ReviewJob,
    },
}

impl Work {
    pub fn name(&self) -> &'static str {
        match self {
            Work::Plan { .. } => "plan",
            Work::Implement { .. } => "implementer",
            Work::Answer { .. } => "answer",
            Work::Rule { .. } => "ruling",
            Work::Review { .. } => "review",
        }
    }

    pub fn role(&self) -> Role {
        match self {
            Work::Plan { author, .. } => *author,
            Work::Implement { .. } => Role::Implementer,
            Work::Answer { .. } | Work::Rule { .. } => Role::Planner,
            Work::Review { .. } => Role::Reviewer,
        }
    }

    pub fn plan_mode(&self) -> bool {
        matches!(
            self,
            Work::Plan { .. } | Work::Answer { .. } | Work::Rule { .. }
        )
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Brief {
    Start,
    Planned,
    Findings,
    Direction { text: String },
    StepBack,
    Rulings { bugs: Vec<FindingId> },
    KeepProbes { paths: Vec<String> },
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Pass {
    Standard,
    Security { hits: Vec<TriggerHit> },
    Regressions,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PassKind {
    Standard,
    Security,
    Regressions,
}

impl Pass {
    pub fn kind(&self) -> PassKind {
        match self {
            Pass::Standard => PassKind::Standard,
            Pass::Security { .. } => PassKind::Security,
            Pass::Regressions => PassKind::Regressions,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ReviewJob {
    pub pass: Pass,
    pub commit: Sha,
    pub diff_base: Sha,
    pub depth: Depth,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Retry {
    InvalidReport,
    Lost,
    UncheckedEdits,
    VerdictMismatch,
}

impl From<Retry> for Trouble {
    fn from(retry: Retry) -> Trouble {
        match retry {
            Retry::InvalidReport => Trouble::InvalidReport,
            Retry::Lost => Trouble::Lost,
            Retry::UncheckedEdits => Trouble::UncheckedEdits,
            Retry::VerdictMismatch => Trouble::VerdictMismatch,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Note {
    InvalidReport {
        error: String,
    },
    UncheckedEdits,
    Lost {
        reason: String,
    },
    VerdictMismatch {
        verdict: Verdict,
        findings: Vec<Finding>,
    },
}

impl Note {
    pub(crate) fn reaches_new_session(role: Role) -> bool {
        role != Role::Reviewer
    }

    pub(crate) fn cause(&self) -> Retry {
        match self {
            Note::InvalidReport { .. } => Retry::InvalidReport,
            Note::UncheckedEdits => Retry::UncheckedEdits,
            Note::Lost { .. } => Retry::Lost,
            Note::VerdictMismatch { .. } => Retry::VerdictMismatch,
        }
    }

    pub fn detail(&self) -> String {
        match self {
            Note::InvalidReport { error } => error.clone(),
            Note::UncheckedEdits => "A file changed after the last command.".to_owned(),
            Note::Lost { reason } => reason.clone(),
            Note::VerdictMismatch { verdict, findings } => {
                let blocking = findings.iter().filter(|f| f.is_open()).count();
                format!(
                    "The reviewer's verdict was {}, and Kratos confirmed {blocking} blocking findings.",
                    verdict.as_str()
                )
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitPolicy {
    EnforceCap,
    UserAcceptedWait,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Stop {
    pub message: MessageId,
    pub delivered: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Hold {
    HandOff {
        stop: Stop,
    },
    ToScheduler {
        stop: Stop,
        wait_policy: WaitPolicy,
    },
    Scheduled {
        continuation: ContinuationId,
        resumes_at: Option<UnixMillis>,
    },
}

pub(crate) fn awaits_result(hold: Option<&Hold>) -> bool {
    matches!(hold, None | Some(Hold::Scheduled { .. }))
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Resolution {
    Answered {
        question: String,
        answer: String,
        by: Answerer,
    },
    PlanChanged {
        reason: String,
        allowed: bool,
        instructions: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Turn {
    pub step: StepId,
    pub member: MemberId,
    pub work: Work,
    pub message: MessageId,
    pub follows: Option<MessageId>,
    pub due: FactSeq,
    pub retries: Vec<Retry>,
    pub note: Option<Note>,
    pub resolutions: Vec<Resolution>,
    pub questions_asked: u32,
}

impl Turn {
    pub(crate) fn resend(&mut self, seq: FactSeq, follows: Option<MessageId>) {
        self.message = MessageId::due_at(seq);
        self.due = seq;
        self.follows = follows;
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Run {
    pub step: StepId,
    pub message: MessageId,
    pub follows: Option<MessageId>,
    pub member: MemberId,
    pub role: Role,
    pub work: Work,
    pub plan_mode: bool,
    pub note: Option<Note>,
    pub resolutions: Vec<Resolution>,
    pub carried: Vec<Direction>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Question {
    pub asker: MemberId,
    pub role: Role,
    pub summary: String,
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Answerer {
    Planner,
    User,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Suspended {
    pub turn: Turn,
    pub on: Pending,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Pending {
    Question { question: Question },
    PlanChange { request: PlanChangeRequest },
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Round {
    pub n: u32,
    pub commit: Sha,
    pub report: Option<ImplementerDone>,
    pub files: Vec<String>,
    pub size: ChangeSize,
    pub reviews: Vec<Review>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Review {
    pub pass: PassKind,
    pub report: ReviewDone,
    pub accepted: bool,
    pub checks: BTreeMap<FindingId, EvidenceCheck>,
    pub rechecks: BTreeMap<FindingId, Rerun>,
    pub hits: Option<Vec<TriggerHit>>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Finding {
    pub id: FindingId,
    pub round: u32,
    pub pass: PassKind,
    pub report: FindingReport,
    pub status: FindingStatus,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FindingStatus {
    Open {
        attempts: u32,
        response: Option<ResponseOutcome>,
        diagnosis: Option<String>,
    },
    Closed {
        how: ClosedHow,
    },
    Dropped {
        reason: DropReason,
    },
    Listed {
        why: ListedWhy,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ClosedHow {
    Fixed,
    RuledNotBug,
}

impl ClosedHow {
    pub(crate) fn explanation(self) -> &'static str {
        match self {
            ClosedHow::Fixed => "fixed",
            ClosedHow::RuledNotBug => "ruled not a bug",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ListedWhy {
    Nit,
    PreExisting,
    Design,
    OutsideDiff,
}

impl ListedWhy {
    pub(crate) fn explanation(self) -> &'static str {
        match self {
            ListedWhy::Nit => "listed for the user as a nit",
            ListedWhy::PreExisting => "listed for the user as a pre-existing problem",
            ListedWhy::Design => "listed for the user as a design opinion",
            ListedWhy::OutsideDiff => {
                "listed for the user, because it is outside the lines changed since the last review"
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RulingRecord {
    pub finding: FindingId,
    pub verdict: RulingVerdict,
    pub reason: String,
    pub by: Answerer,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ProbeOrigin {
    pub finding: FindingId,
    pub showed: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Probe {
    pub path: String,
    pub content: Option<CapturedText>,
    pub origin: Option<ProbeOrigin>,
    pub status: ProbeStatus,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProbeStatus {
    Offered,
    Retained { as_path: String, evidence: String },
    Rejected { reason: ProbeRejection },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeRejection {
    OutsideAllowedPaths,
    OutsideScope,
    PassedBeforeTheFix,
    FailedAfterTheFix,
    UserDeclined,
    NotAdded,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Direction {
    pub delivery: DeliveryId,
    pub member: MemberId,
    pub role: Role,
    pub text: String,
    pub recorded_at: FactSeq,
    pub status: DirectionStatus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DirectionStatus {
    Received,
    Steered,
    Queued,
    Delivered,
    Dropped,
}

impl TaskView {
    pub(crate) fn plans_first(&self) -> bool {
        self.bindings.has_planner() || self.policy.plan_first == PlanFirst::On
    }

    pub(crate) fn plan_author(&self) -> Role {
        if self.bindings.has_planner() {
            Role::Planner
        } else {
            Role::Implementer
        }
    }

    pub fn scope(&self) -> Scope {
        let (source, base) = match &self.plan {
            PlanState::Approved { record, .. } => {
                (ScopeSource::ApprovedPlan, record.plan.scope.clone())
            }
            _ => (ScopeSource::TaskRequest, self.explicit_scope.clone()),
        };
        let widened = if base.is_empty() {
            base
        } else {
            let extra = self
                .amendments
                .iter()
                .flat_map(|a| a.extra_scope.iter().cloned());
            base.into_iter().chain(extra).collect()
        };
        Scope {
            source,
            patterns: widened,
        }
    }

    pub fn outside_scope(&self) -> Vec<String> {
        self.scope()
            .outside(self.changed_files.iter().map(String::as_str))
    }

    pub(crate) fn open_findings(&self) -> impl Iterator<Item = &Finding> {
        self.findings.iter().filter(|finding| finding.is_open())
    }

    pub(crate) fn new_finding_ids<'a>(
        &self,
        report: &'a ReviewDone,
    ) -> impl Iterator<Item = (FindingId, &'a FindingReport)> + use<'a> {
        let first = self.findings.len();
        report
            .findings
            .iter()
            .enumerate()
            .map(move |(index, finding)| (FindingId::nth(first + index), finding))
    }

    pub fn quote_sources(&self) -> Vec<&str> {
        let plan = match &self.plan {
            PlanState::Approved { record, conditions } => record
                .plan
                .quotable()
                .chain(conditions.as_deref())
                .collect::<Vec<_>>(),
            _ => Vec::new(),
        };
        let amendments = self
            .amendments
            .iter()
            .flat_map(|a| a.instructions.as_deref());
        let rules = self.rules.files().into_iter().flat_map(|(_, text)| text);
        std::iter::once(self.request.as_str())
            .chain(self.constraints.iter().map(String::as_str))
            .chain(self.requirements.iter().map(String::as_str))
            .chain(self.directions.iter().map(|d| d.text.as_str()))
            .chain(plan)
            .chain(amendments)
            .chain(rules)
            .collect()
    }

    pub(crate) fn rounds_left(&self) -> usize {
        let cap = usize::try_from(self.policy.round_cap.get()).unwrap_or(usize::MAX);
        let reviewed = self
            .rounds
            .iter()
            .skip(self.leg_start)
            .filter(|round| !round.reviews.is_empty())
            .count();
        cap.saturating_sub(reviewed)
    }

    pub fn pending_question(&self) -> Option<&Question> {
        match self.suspended.last() {
            Some(Suspended {
                on: Pending::Question { question },
                ..
            }) => Some(question),
            _ => None,
        }
    }

    pub fn pending_plan_change(&self) -> Option<&PlanChangeRequest> {
        match self.suspended.last() {
            Some(Suspended {
                on: Pending::PlanChange { request },
                ..
            }) => Some(request),
            _ => None,
        }
    }

    pub(crate) fn pending_ruling(&self) -> Option<(&[FindingId], &Sha)> {
        match &self.phase {
            Phase::Waiting {
                waiting: Waiting::Ruling { disputed, commit },
            } => Some((disputed, commit)),
            Phase::Waiting {
                waiting:
                    Waiting::Trouble {
                        left: Activity::Turn { turn, .. },
                        ..
                    },
            } => match &turn.work {
                Work::Rule { disputed, commit } => Some((disputed, commit)),
                _ => None,
            },
            _ => None,
        }
    }

    pub fn head(&self) -> &Sha {
        self.rounds.last().map_or(&self.base, |round| &round.commit)
    }

    pub(crate) fn next_round(&self) -> u32 {
        u32::try_from(self.rounds.len() + 1).unwrap_or(u32::MAX)
    }

    pub(crate) fn standard_review_base(&self) -> &Sha {
        self.last_reviewed.as_ref().unwrap_or(&self.base)
    }
}

impl Phase {
    pub fn name(&self) -> &'static str {
        match self {
            Phase::Active { activity } => activity.name(),
            Phase::Waiting { waiting } => waiting.name(),
            Phase::Closing { .. } => "closing",
            Phase::Closed { .. } => "closed",
        }
    }

    pub fn waiting_message(&self) -> Option<&MessageId> {
        match self {
            Phase::Active {
                activity: Activity::Turn { turn, hold },
            } if awaits_result(hold.as_ref()) => Some(&turn.message),
            _ => None,
        }
    }
}

impl Activity {
    pub fn name(&self) -> &'static str {
        match self {
            Activity::Preparing { .. } => "preparing",
            Activity::Turn { .. } => "working",
            Activity::Committing { .. } => "committing",
            Activity::Checking { .. } => "checking",
            Activity::Rebinding { .. } => "changing roles",
        }
    }

    pub fn role(&self) -> Role {
        match self {
            Activity::Turn { turn, .. } => turn.work.role(),
            Activity::Checking { .. } => Role::Reviewer,
            Activity::Rebinding { then, .. } => then.role(),
            Activity::Preparing { .. } | Activity::Committing { .. } => Role::Implementer,
        }
    }
}

impl Waiting {
    pub fn name(&self) -> &'static str {
        match self {
            Waiting::PlanApproval => "waiting for plan approval",
            Waiting::Answer => "waiting for an answer",
            Waiting::Ruling { .. } => "waiting for a ruling",
            Waiting::PlanChange => "waiting on a plan change",
            Waiting::Findings { .. } => "paused on findings",
            Waiting::Trouble { .. } => "paused in trouble",
            Waiting::UsageLimit { .. } => "paused at a usage limit",
            Waiting::Approved { .. } => "approved",
        }
    }
}

impl Finding {
    pub fn is_open(&self) -> bool {
        matches!(self.status, FindingStatus::Open { .. })
    }

    pub fn rank(&self) -> (Severity, Kind, FindingId) {
        (self.report.severity, self.report.kind, self.id)
    }
}
