use std::{fmt, mem};

use serde::{Deserialize, Serialize};

use crate::facts::{FactSeq, Outcome, ProbePolicy, Sha, StepId};
use crate::fold::Rejection;
use crate::members::Bindings;
use crate::reports::{FindingId, RulingVerdict};
use crate::task_plan::Amendment;
use crate::view::{
    Activity, AfterCommit, Answerer, ApprovedBy, Brief, Finding, FindingStatus, Hold, Phase,
    PlanState, Probe, ProbeRejection, ProbeStatus, Resolution, RulingRecord, Stop, TaskView,
    WaitPolicy, Waiting, Work,
};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Decision {
    Plan(PlanDecision),
    Hold(HoldDecision),
    Review(ReviewDecision),
    Task(TaskDecision),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PlanDecision {
    ApprovePlan {
        conditions: Option<String>,
    },
    RevisePlan {
        feedback: String,
    },
    PlanChange {
        response: PlanChangeResponse,
        instructions: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HoldDecision {
    Answer { text: String },
    Resume,
    KeepWaiting,
    ApproveHandoff,
    DeclineHandoff,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ReviewDecision {
    Rule { not_bug: Vec<FindingId> },
    Direct { text: String },
    StepBack,
    Accept,
    KeepProbes { keep: Vec<String> },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TaskDecision {
    Finish { outcome: Finish },
    Cancel,
    ReassignRoles { to: Bindings },
}

impl From<PlanDecision> for Decision {
    fn from(decision: PlanDecision) -> Self {
        Decision::Plan(decision)
    }
}

impl From<HoldDecision> for Decision {
    fn from(decision: HoldDecision) -> Self {
        Decision::Hold(decision)
    }
}

impl From<ReviewDecision> for Decision {
    fn from(decision: ReviewDecision) -> Self {
        Decision::Review(decision)
    }
}

impl From<TaskDecision> for Decision {
    fn from(decision: TaskDecision) -> Self {
        Decision::Task(decision)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanChangeResponse {
    Allow,
    Decline,
    Replan,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Finish {
    Merged,
    Rejected,
}

impl From<Finish> for Outcome {
    fn from(finish: Finish) -> Outcome {
        match finish {
            Finish::Merged => Outcome::Merged,
            Finish::Rejected => Outcome::Rejected,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionKind {
    ApprovePlan,
    RevisePlan,
    Answer,
    Rule,
    PlanChange,
    Direct,
    StepBack,
    Resume,
    Accept,
    Finish,
    Cancel,
    KeepProbes,
    ReassignRoles,
    KeepWaiting,
    ApproveHandoff,
    DeclineHandoff,
}

impl fmt::Display for DecisionKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = serde_json::to_value(self)
            .ok()
            .and_then(|value| value.as_str().map(str::to_owned))
            .unwrap_or_default();
        formatter.write_str(&name)
    }
}

impl PlanDecision {
    pub fn kind(&self) -> DecisionKind {
        match self {
            PlanDecision::ApprovePlan { .. } => DecisionKind::ApprovePlan,
            PlanDecision::RevisePlan { .. } => DecisionKind::RevisePlan,
            PlanDecision::PlanChange { .. } => DecisionKind::PlanChange,
        }
    }
}

impl HoldDecision {
    pub fn kind(&self) -> DecisionKind {
        match self {
            HoldDecision::Answer { .. } => DecisionKind::Answer,
            HoldDecision::Resume => DecisionKind::Resume,
            HoldDecision::KeepWaiting => DecisionKind::KeepWaiting,
            HoldDecision::ApproveHandoff => DecisionKind::ApproveHandoff,
            HoldDecision::DeclineHandoff => DecisionKind::DeclineHandoff,
        }
    }
}

impl ReviewDecision {
    pub fn kind(&self) -> DecisionKind {
        match self {
            ReviewDecision::Rule { .. } => DecisionKind::Rule,
            ReviewDecision::Direct { .. } => DecisionKind::Direct,
            ReviewDecision::StepBack => DecisionKind::StepBack,
            ReviewDecision::Accept => DecisionKind::Accept,
            ReviewDecision::KeepProbes { .. } => DecisionKind::KeepProbes,
        }
    }
}

impl TaskDecision {
    pub fn kind(&self) -> DecisionKind {
        match self {
            TaskDecision::Finish { .. } => DecisionKind::Finish,
            TaskDecision::Cancel => DecisionKind::Cancel,
            TaskDecision::ReassignRoles { .. } => DecisionKind::ReassignRoles,
        }
    }
}

impl Decision {
    pub fn kind(&self) -> DecisionKind {
        match self {
            Decision::Plan(plan) => plan.kind(),
            Decision::Hold(hold) => hold.kind(),
            Decision::Review(review) => review.kind(),
            Decision::Task(task) => task.kind(),
        }
    }
}

pub fn allowed_decisions(view: &TaskView) -> Vec<DecisionKind> {
    let mut allowed = match &view.phase {
        Phase::Active {
            activity: Activity::Rebinding { .. },
        } => return vec![DecisionKind::Cancel],
        Phase::Active { .. } => vec![DecisionKind::Cancel],
        Phase::Waiting { waiting } => waiting_decisions(view, waiting),
        Phase::Closing { .. } | Phase::Closed { .. } => return Vec::new(),
    };
    allowed.push(DecisionKind::ReassignRoles);
    allowed
}

fn waiting_decisions(view: &TaskView, waiting: &Waiting) -> Vec<DecisionKind> {
    use DecisionKind::*;
    let mut choices = match waiting {
        Waiting::PlanApproval => vec![ApprovePlan, RevisePlan],
        Waiting::Answer => vec![Answer],
        Waiting::Ruling { .. } => vec![Rule, Accept],
        Waiting::PlanChange => vec![PlanChange],
        Waiting::Findings { .. } => vec![Direct, StepBack, Accept],
        Waiting::Trouble { left, .. } => trouble_decisions(left),
        Waiting::UsageLimit { ask, .. } => ask.decisions().to_vec(),
        Waiting::Approved { .. } => {
            let mut list = vec![Direct, Finish];
            list.extend(probes_offered(view).then_some(KeepProbes));
            list
        }
    };
    choices.push(Cancel);
    choices
}

fn trouble_decisions(left: &Activity) -> Vec<DecisionKind> {
    use DecisionKind::*;
    let work = match left {
        Activity::Turn { turn, .. } => Some(&turn.work),
        _ => None,
    };
    let fits: &[DecisionKind] = match (left, work) {
        (Activity::Preparing { .. } | Activity::Rebinding { .. }, _) => &[],
        (_, Some(Work::Plan { .. })) => &[],
        (_, Some(Work::Answer { .. })) => &[Answer],
        (_, Some(Work::Rule { .. })) => &[Rule],
        _ => &[Direct, StepBack, Accept],
    };
    [&[Resume], fits].concat()
}

fn probes_offered(view: &TaskView) -> bool {
    matches!(view.policy.probes, ProbePolicy::UserDecides)
        && view
            .probes
            .iter()
            .any(|probe| probe.status == ProbeStatus::Offered)
}

pub(crate) fn apply_decision(
    view: Box<TaskView>,
    decision: Decision,
    seq: FactSeq,
) -> Result<Box<TaskView>, Rejection> {
    let kind = decision.kind();
    if !allowed_decisions(&view).contains(&kind) {
        return Err(not_allowed(&view, kind));
    }
    let invalid = |reason: &str| Rejection::InvalidDecision {
        decision: kind,
        reason: reason.to_owned(),
    };
    match decision {
        Decision::Plan(plan) => apply_plan(view, plan, seq, &invalid),
        Decision::Hold(hold) => apply_hold(view, hold, seq, &invalid),
        Decision::Review(review) => apply_review(view, review, seq, &invalid),
        Decision::Task(task) => apply_task(view, task, &invalid),
    }
}

fn apply_plan(
    view: Box<TaskView>,
    decision: PlanDecision,
    seq: FactSeq,
    invalid: Invalid<'_>,
) -> Result<Box<TaskView>, Rejection> {
    match decision {
        PlanDecision::ApprovePlan { conditions } => approve_plan(view, conditions, seq, invalid),
        PlanDecision::RevisePlan { feedback } => revise_plan(view, feedback, seq, invalid),
        PlanDecision::PlanChange {
            response,
            instructions,
        } => plan_change(view, response, instructions, seq),
    }
}

fn apply_hold(
    view: Box<TaskView>,
    decision: HoldDecision,
    seq: FactSeq,
    invalid: Invalid<'_>,
) -> Result<Box<TaskView>, Rejection> {
    match decision {
        HoldDecision::Answer { text } => answer(view, text, seq, invalid),
        HoldDecision::Resume => resume(view, seq),
        HoldDecision::KeepWaiting => {
            hold_limited_turn(view, DecisionKind::KeepWaiting, |stop| Hold::ToScheduler {
                stop,
                wait_policy: WaitPolicy::UserAcceptedWait,
            })
        }
        HoldDecision::ApproveHandoff => {
            hold_limited_turn(view, DecisionKind::ApproveHandoff, |stop| Hold::HandOff {
                stop,
            })
        }
        HoldDecision::DeclineHandoff => {
            hold_limited_turn(view, DecisionKind::DeclineHandoff, |stop| {
                Hold::ToScheduler {
                    stop,
                    wait_policy: WaitPolicy::EnforceCap,
                }
            })
        }
    }
}

fn apply_review(
    view: Box<TaskView>,
    decision: ReviewDecision,
    seq: FactSeq,
    invalid: Invalid<'_>,
) -> Result<Box<TaskView>, Rejection> {
    match decision {
        ReviewDecision::Rule { not_bug } => rule(view, &not_bug, seq, invalid),
        ReviewDecision::Direct { text } => direct(view, Brief::Direction { text }, seq, invalid),
        ReviewDecision::StepBack => direct(view, Brief::StepBack, seq, invalid),
        ReviewDecision::Accept => accept(view, seq),
        ReviewDecision::KeepProbes { keep } => keep_probes(view, &keep, seq, invalid),
    }
}

fn apply_task(
    view: Box<TaskView>,
    decision: TaskDecision,
    invalid: Invalid<'_>,
) -> Result<Box<TaskView>, Rejection> {
    match decision {
        TaskDecision::Finish { outcome } => Ok(view.close(outcome.into())),
        TaskDecision::Cancel => Ok(view.close(Outcome::Cancelled)),
        TaskDecision::ReassignRoles { to } => reassign(view, to, invalid),
    }
}

type Invalid<'a> = &'a dyn Fn(&str) -> Rejection;

fn not_allowed(view: &TaskView, decision: DecisionKind) -> Rejection {
    Rejection::NotAllowed {
        decision,
        phase: view.phase.name(),
    }
}

fn not_blank(text: &str, what: &str, invalid: Invalid<'_>) -> Result<(), Rejection> {
    if crate::is_blank(text) {
        return Err(invalid(&format!("{what} must not be blank")));
    }
    Ok(())
}

fn approve_plan(
    mut view: Box<TaskView>,
    conditions: Option<String>,
    seq: FactSeq,
    invalid: Invalid<'_>,
) -> Result<Box<TaskView>, Rejection> {
    if let Some(text) = &conditions {
        not_blank(text, "the conditions", invalid)?;
    }
    let (
        Phase::Waiting {
            waiting: Waiting::PlanApproval,
        },
        PlanState::Drafted(record),
    ) = (&view.phase, mem::replace(&mut view.plan, PlanState::NoPlan))
    else {
        return Err(not_allowed(&view, DecisionKind::ApprovePlan));
    };
    view.plan = PlanState::Approved { record, conditions };
    view.begin_step(
        Work::Implement {
            brief: Brief::Planned,
        },
        seq,
    )
}

fn revise_plan(
    view: Box<TaskView>,
    feedback: String,
    seq: FactSeq,
    invalid: Invalid<'_>,
) -> Result<Box<TaskView>, Rejection> {
    not_blank(&feedback, "the feedback", invalid)?;
    let (
        Phase::Waiting {
            waiting: Waiting::PlanApproval,
        },
        PlanState::Drafted(record),
    ) = (&view.phase, &view.plan)
    else {
        return Err(not_allowed(&view, DecisionKind::RevisePlan));
    };
    let work = Work::Plan {
        author: record.author,
        feedback: Some(feedback),
    };
    view.begin_step(work, seq)
}

fn answer(
    view: Box<TaskView>,
    text: String,
    seq: FactSeq,
    invalid: Invalid<'_>,
) -> Result<Box<TaskView>, Rejection> {
    not_blank(&text, "the answer", invalid)?;
    let Some(question) = view.pending_question() else {
        return Err(not_allowed(&view, DecisionKind::Answer));
    };
    let resolution = Resolution::Answered {
        question: question.text.clone(),
        answer: text,
        by: Answerer::User,
    };
    view.resume_step(resolution, seq)
}

fn rule(
    mut view: Box<TaskView>,
    not_bug: &[FindingId],
    seq: FactSeq,
    invalid: Invalid<'_>,
) -> Result<Box<TaskView>, Rejection> {
    let Some((disputed, commit)) = view.pending_ruling() else {
        return Err(not_allowed(&view, DecisionKind::Rule));
    };
    let (disputed, commit) = (disputed.to_vec(), commit.clone());
    if let Some(stranger) = not_bug.iter().find(|id| !disputed.contains(id)) {
        return Err(invalid(&format!("{stranger} is not a disputed finding")));
    }
    view.rulings.extend(disputed.iter().map(|id| RulingRecord {
        finding: *id,
        verdict: if not_bug.contains(id) {
            RulingVerdict::NotBug
        } else {
            RulingVerdict::Bug
        },
        reason: String::new(),
        by: Answerer::User,
    }));
    view.apply_rulings(not_bug, &disputed, commit, seq)
}

fn plan_change(
    mut view: Box<TaskView>,
    response: PlanChangeResponse,
    instructions: Option<String>,
    seq: FactSeq,
) -> Result<Box<TaskView>, Rejection> {
    let (
        Phase::Waiting {
            waiting: Waiting::PlanChange,
        },
        Some(request),
    ) = (&view.phase, view.pending_plan_change().cloned())
    else {
        return Err(not_allowed(&view, DecisionKind::PlanChange));
    };
    if response == PlanChangeResponse::Replan {
        return replan(view, &request.reason, instructions, seq);
    }
    let allowed = response == PlanChangeResponse::Allow;
    if allowed {
        view.amendments.push(Amendment {
            reason: request.reason.clone(),
            extra_scope: request.extra_scope,
            instructions: instructions.clone(),
        });
    }
    let resolution = Resolution::PlanChanged {
        reason: request.reason,
        allowed,
        instructions,
    };
    view.resume_step(resolution, seq)
}

fn replan(
    mut view: Box<TaskView>,
    reason: &str,
    instructions: Option<String>,
    seq: FactSeq,
) -> Result<Box<TaskView>, Rejection> {
    view.suspended.clear();
    view.plan = match mem::replace(&mut view.plan, PlanState::NoPlan) {
        PlanState::Approved { record, .. } => PlanState::Drafted(record),
        other => other,
    };
    let feedback = match instructions {
        Some(text) => format!("{reason}\n\n{text}"),
        None => reason.to_owned(),
    };
    let author = view.plan_author();
    view.begin_step(
        Work::Plan {
            author,
            feedback: Some(feedback),
        },
        seq,
    )
}

fn direct(
    mut view: Box<TaskView>,
    brief: Brief,
    seq: FactSeq,
    invalid: Invalid<'_>,
) -> Result<Box<TaskView>, Rejection> {
    if let Brief::Direction { text } = &brief {
        not_blank(text, "the direction", invalid)?;
        view.requirements.push(text.clone());
    }
    view.suspended.clear();
    view.new_leg().begin_step(Work::Implement { brief }, seq)
}

fn resume(mut view: Box<TaskView>, seq: FactSeq) -> Result<Box<TaskView>, Rejection> {
    let phase = view.take_phase();
    let Phase::Waiting {
        waiting: Waiting::Trouble { left, .. },
    } = phase
    else {
        view.phase = phase;
        return Err(not_allowed(&view, DecisionKind::Resume));
    };
    Ok(view.retake(left, seq))
}

fn accept(mut view: Box<TaskView>, seq: FactSeq) -> Result<Box<TaskView>, Rejection> {
    view.suspended.clear();
    let step = StepId(seq);
    Ok(view.active(Activity::Committing {
        step,
        then: AfterCommit::Accept,
    }))
}

fn keep_probes(
    mut view: Box<TaskView>,
    keep: &[String],
    seq: FactSeq,
    invalid: Invalid<'_>,
) -> Result<Box<TaskView>, Rejection> {
    if let Some(stranger) = keep.iter().find(|path| !view.offers_probe(path)) {
        return Err(invalid(&format!("{stranger} is not an offered probe")));
    }
    view.reject_offered_probes(keep, ProbeRejection::UserDeclined);
    if keep.is_empty() {
        return Ok(view);
    }
    let brief = Brief::KeepProbes {
        paths: keep.to_vec(),
    };
    view.new_leg().begin_step(Work::Implement { brief }, seq)
}

fn reassign(
    mut view: Box<TaskView>,
    to: Bindings,
    invalid: Invalid<'_>,
) -> Result<Box<TaskView>, Rejection> {
    if view.pending_roles.is_some() && to == view.bindings {
        view.pending_roles = None;
        return Ok(view);
    }
    if let Some(problem) = view.bindings.reassignment_problem(&to) {
        return Err(invalid(&problem.to_string()));
    }
    view.pending_roles = Some(to);
    Ok(view)
}

fn hold_limited_turn(
    view: Box<TaskView>,
    decision: DecisionKind,
    hold: impl FnOnce(Stop) -> Hold,
) -> Result<Box<TaskView>, Rejection> {
    let Phase::Waiting {
        waiting: Waiting::UsageLimit { turn, stop, .. },
    } = &view.phase
    else {
        return Err(not_allowed(&view, decision));
    };
    let turn = turn.clone();
    let hold = Some(hold(stop.clone()));
    Ok(view.active(Activity::Turn { turn, hold }))
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ApprovalReport {
    pub commit: Sha,
    pub approved_by: ApprovedBy,
    pub rounds: usize,
    pub listed: Vec<Finding>,
    pub dropped: Vec<Finding>,
    pub outside_scope: Vec<String>,
    pub probes: Vec<Probe>,
}

pub fn approval_report(view: &TaskView) -> Option<ApprovalReport> {
    let Phase::Waiting {
        waiting: Waiting::Approved { commit, by },
    } = &view.phase
    else {
        return None;
    };
    let mut listed: Vec<Finding> = view
        .findings
        .iter()
        .filter(|f| matches!(f.status, FindingStatus::Listed { .. }))
        .cloned()
        .collect();
    listed.sort_by_key(Finding::rank);
    let dropped = view
        .findings
        .iter()
        .filter(|f| matches!(f.status, FindingStatus::Dropped { .. }))
        .cloned()
        .collect();
    Some(ApprovalReport {
        commit: commit.clone(),
        approved_by: *by,
        rounds: view.rounds.len(),
        listed,
        dropped,
        outside_scope: view.outside_scope(),
        probes: view.probes.clone(),
    })
}
