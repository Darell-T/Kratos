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
    UsageLimitAsk, Waiting, Work,
};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Decision {
    ApprovePlan {
        conditions: Option<String>,
    },
    RevisePlan {
        feedback: String,
    },
    Answer {
        text: String,
    },
    Rule {
        not_bug: Vec<FindingId>,
    },
    PlanChange {
        response: PlanChangeResponse,
        instructions: Option<String>,
    },
    Direct {
        text: String,
    },
    StepBack,
    Resume,
    Accept,
    Finish {
        outcome: Finish,
    },
    Cancel,
    KeepProbes {
        keep: Vec<String>,
    },
    ReassignRoles {
        to: Bindings,
    },
    KeepWaiting,
    ApproveHandoff,
    DeclineHandoff,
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

impl Decision {
    // #lizard forgives
    pub fn kind(&self) -> DecisionKind {
        match self {
            Decision::ApprovePlan { .. } => DecisionKind::ApprovePlan,
            Decision::RevisePlan { .. } => DecisionKind::RevisePlan,
            Decision::Answer { .. } => DecisionKind::Answer,
            Decision::Rule { .. } => DecisionKind::Rule,
            Decision::PlanChange { .. } => DecisionKind::PlanChange,
            Decision::Direct { .. } => DecisionKind::Direct,
            Decision::StepBack => DecisionKind::StepBack,
            Decision::Resume => DecisionKind::Resume,
            Decision::Accept => DecisionKind::Accept,
            Decision::Finish { .. } => DecisionKind::Finish,
            Decision::Cancel => DecisionKind::Cancel,
            Decision::KeepProbes { .. } => DecisionKind::KeepProbes,
            Decision::ReassignRoles { .. } => DecisionKind::ReassignRoles,
            Decision::KeepWaiting => DecisionKind::KeepWaiting,
            Decision::ApproveHandoff => DecisionKind::ApproveHandoff,
            Decision::DeclineHandoff => DecisionKind::DeclineHandoff,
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
    match waiting {
        Waiting::PlanApproval => vec![ApprovePlan, RevisePlan, Cancel],
        Waiting::Answer => vec![Answer, Cancel],
        Waiting::Ruling { .. } => vec![Rule, Accept, Cancel],
        Waiting::PlanChange => vec![PlanChange, Cancel],
        Waiting::Findings { .. } => vec![Direct, StepBack, Accept, Cancel],
        Waiting::Trouble { left, .. } => trouble_decisions(left),
        Waiting::UsageLimit {
            ask: UsageLimitAsk::Handoff,
            ..
        } => vec![ApproveHandoff, DeclineHandoff, Cancel],
        Waiting::UsageLimit {
            ask: UsageLimitAsk::LongWait { .. },
            ..
        } => vec![KeepWaiting, Cancel],
        Waiting::Approved { .. } if probes_offered(view) => {
            vec![Direct, Finish, KeepProbes, Cancel]
        }
        Waiting::Approved { .. } => vec![Direct, Finish, Cancel],
    }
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
    [&[Resume], fits, &[Cancel]].concat()
}

fn probes_offered(view: &TaskView) -> bool {
    matches!(view.policy.probes, ProbePolicy::UserDecides)
        && view
            .probes
            .iter()
            .any(|probe| probe.status == ProbeStatus::Offered)
}

// #lizard forgives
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
        Decision::ApprovePlan { conditions } => approve_plan(view, conditions, seq, &invalid),
        Decision::RevisePlan { feedback } => revise_plan(view, feedback, seq, &invalid),
        Decision::Answer { text } => answer(view, text, seq, &invalid),
        Decision::Rule { not_bug } => rule(view, &not_bug, seq, &invalid),
        Decision::PlanChange {
            response,
            instructions,
        } => plan_change(view, response, instructions, seq),
        Decision::Direct { text } => direct(view, Brief::Direction { text }, seq, &invalid),
        Decision::StepBack => direct(view, Brief::StepBack, seq, &invalid),
        Decision::Resume => resume(view, seq),
        Decision::Accept => accept(view, seq),
        Decision::Finish { outcome } => Ok(view.close(outcome.into())),
        Decision::Cancel => Ok(view.close(Outcome::Cancelled)),
        Decision::KeepProbes { keep } => keep_probes(view, &keep, seq, &invalid),
        Decision::ReassignRoles { to } => reassign(view, to, &invalid),
        Decision::KeepWaiting => keep_waiting(view),
        Decision::ApproveHandoff => hold_limited_turn(view, DecisionKind::ApproveHandoff, |stop| {
            Hold::HandOff { stop }
        }),
        Decision::DeclineHandoff => hold_limited_turn(view, DecisionKind::DeclineHandoff, |stop| {
            Hold::ToScheduler { stop }
        }),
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

#[expect(
    clippy::unreachable,
    reason = "apply_decision checks allowed_decisions first; the phase is not passed in as a type yet"
)]
fn approve_plan(
    mut view: Box<TaskView>,
    conditions: Option<String>,
    seq: FactSeq,
    invalid: Invalid<'_>,
) -> Result<Box<TaskView>, Rejection> {
    if let Some(text) = &conditions {
        not_blank(text, "the conditions", invalid)?;
    }
    let PlanState::Drafted {
        plan,
        author,
        revision,
    } = mem::replace(&mut view.plan, PlanState::NoPlan)
    else {
        unreachable!("plan approval waits for a drafted plan");
    };
    view.plan = PlanState::Approved {
        plan,
        author,
        revision,
        conditions,
    };
    view.begin_step(
        Work::Implement {
            brief: Brief::Planned,
        },
        seq,
    )
}

#[expect(
    clippy::unreachable,
    reason = "apply_decision checks allowed_decisions first; the phase is not passed in as a type yet"
)]
fn revise_plan(
    view: Box<TaskView>,
    feedback: String,
    seq: FactSeq,
    invalid: Invalid<'_>,
) -> Result<Box<TaskView>, Rejection> {
    not_blank(&feedback, "the feedback", invalid)?;
    let PlanState::Drafted { author, .. } = &view.plan else {
        unreachable!("plan revision waits for a drafted plan");
    };
    let work = Work::Plan {
        author: *author,
        feedback: Some(feedback),
    };
    view.begin_step(work, seq)
}

#[expect(
    clippy::unreachable,
    reason = "apply_decision checks allowed_decisions first; the phase is not passed in as a type yet"
)]
fn answer(
    view: Box<TaskView>,
    text: String,
    seq: FactSeq,
    invalid: Invalid<'_>,
) -> Result<Box<TaskView>, Rejection> {
    not_blank(&text, "the answer", invalid)?;
    let Some(question) = view.pending_question() else {
        unreachable!("Answer is allowed only while a question is pending");
    };
    let resolution = Resolution::Answered {
        question: question.text.clone(),
        answer: text,
        by: Answerer::User,
    };
    view.resume_step(resolution, seq)
}

#[expect(
    clippy::unreachable,
    reason = "apply_decision checks allowed_decisions first; the phase is not passed in as a type yet"
)]
fn rule(
    mut view: Box<TaskView>,
    not_bug: &[FindingId],
    seq: FactSeq,
    invalid: Invalid<'_>,
) -> Result<Box<TaskView>, Rejection> {
    let Phase::Waiting { waiting } = &view.phase else {
        unreachable!("Rule is allowed only while waiting for a ruling");
    };
    let (disputed, commit) = match waiting {
        Waiting::Ruling { disputed, commit } => (disputed.clone(), commit.clone()),
        Waiting::Trouble {
            left: Activity::Turn { turn, .. },
            ..
        } => {
            let Work::Rule { disputed, commit } = &turn.work else {
                unreachable!("Rule is allowed in trouble only after a ruling step");
            };
            (disputed.clone(), commit.clone())
        }
        _ => unreachable!("Rule is allowed only for a pending or failed ruling"),
    };
    if let Some(stranger) = not_bug.iter().find(|id| !disputed.contains(id)) {
        return Err(invalid(&format!("{stranger} is not a disputed finding")));
    }
    for id in &disputed {
        let verdict = if not_bug.contains(id) {
            RulingVerdict::NotBug
        } else {
            RulingVerdict::Bug
        };
        view.rulings.push(RulingRecord {
            finding: *id,
            verdict,
            reason: String::new(),
            by: Answerer::User,
        });
    }
    view.apply_rulings(not_bug, &disputed, commit, seq)
}

#[expect(
    clippy::unreachable,
    reason = "apply_decision checks allowed_decisions first; the phase is not passed in as a type yet"
)]
fn plan_change(
    mut view: Box<TaskView>,
    response: PlanChangeResponse,
    instructions: Option<String>,
    seq: FactSeq,
) -> Result<Box<TaskView>, Rejection> {
    let Some(request) = view.pending_plan_change().cloned() else {
        unreachable!("PlanChange is allowed only while a plan change is pending");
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
        PlanState::Approved {
            plan,
            author,
            revision,
            ..
        } => PlanState::Drafted {
            plan,
            author,
            revision,
        },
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

fn keep_waiting(view: Box<TaskView>) -> Result<Box<TaskView>, Rejection> {
    hold_limited_turn(view, DecisionKind::KeepWaiting, |mut stop| {
        stop.user_accepted_wait = true;
        Hold::ToScheduler { stop }
    })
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
