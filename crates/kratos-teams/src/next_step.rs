use serde::Serialize;

use crate::facts::{Outcome, ProbePolicy, Sha, StepId};
use crate::members::{Bindings, MemberId};
use crate::naming::commit_subject;
use crate::reports::{AddedProbe, FindingId, FindingReport, Kind, ReviewDone};
use crate::security_triggers::Trigger;
use crate::task_plan::ProbeConstraints;
use crate::view::{
    Activity, AfterCommit, Finding, Hold, PassKind, Phase, ReviewJob, Run, Stop, TaskView, Turn,
    WaitPolicy,
};

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Step {
    Prepare,
    Run {
        run: Box<Run>,
    },
    Commit {
        commit: CommitStep,
    },
    Check {
        check: Box<CheckStep>,
    },
    ApplyRoles {
        from: Bindings,
        to: Bindings,
    },
    HandOffAccount {
        step: StepId,
        member: MemberId,
    },
    HandToScheduler {
        step: StepId,
        stop: Stop,
        wait_policy: WaitPolicy,
    },
    Cleanup {
        outcome: Outcome,
    },
    Wait {
        on: Wait,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Wait {
    User,
    Engine { step: StepId },
    Done,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CommitStep {
    pub step: StepId,
    pub round: u32,
    pub since: Sha,
    pub review_base: Sha,
    pub subject: String,
    pub added_probes: Vec<AddedProbe>,
    pub constraints: Option<ProbeConstraints>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Scan {
    pub triggers: Vec<Trigger>,
    pub base: Sha,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Candidate {
    pub id: FindingId,
    pub report: FindingReport,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct CheckStep {
    pub step: StepId,
    pub commit: Sha,
    pub ranges_base: Option<Sha>,
    pub candidates: Vec<Candidate>,
    pub recheck: Vec<Candidate>,
    pub scan: Option<Scan>,
    pub sources: Vec<String>,
}

pub fn next_step(view: &TaskView) -> Step {
    match &view.phase {
        Phase::Active { activity } => active_step(view, activity),
        Phase::Waiting { .. } => Step::Wait { on: Wait::User },
        Phase::Closing { outcome } => Step::Cleanup { outcome: *outcome },
        Phase::Closed { .. } => Step::Wait { on: Wait::Done },
    }
}

fn active_step(view: &TaskView, activity: &Activity) -> Step {
    match activity {
        Activity::Preparing { .. } => Step::Prepare,
        Activity::Turn { turn, hold } => turn_step(view, turn, hold.as_ref()),
        Activity::Committing { step, then } => commit_step(view, *step, then),
        Activity::Checking { turn, job, report } => check_step(view, turn.step, job, report),
        Activity::Rebinding { to, .. } => Step::ApplyRoles {
            from: view.bindings.clone(),
            to: to.clone(),
        },
    }
}

fn turn_step(view: &TaskView, turn: &Turn, hold: Option<&Hold>) -> Step {
    match hold {
        None => Step::Run {
            run: Box::new(view.run_of(turn)),
        },
        Some(Hold::HandOff { .. }) => Step::HandOffAccount {
            step: turn.step,
            member: turn.member.clone(),
        },
        Some(Hold::ToScheduler { stop, wait_policy }) => Step::HandToScheduler {
            step: turn.step,
            stop: stop.clone(),
            wait_policy: *wait_policy,
        },
        Some(Hold::Scheduled { .. }) => Step::Wait {
            on: Wait::Engine { step: turn.step },
        },
    }
}

fn commit_step(view: &TaskView, step: StepId, then: &AfterCommit) -> Step {
    let round = view.next_round();
    let added_probes = match then {
        AfterCommit::Review { report } => report.added_probes.clone(),
        AfterCommit::Accept => Vec::new(),
    };
    let constraints = match &view.policy.probes {
        ProbePolicy::Delegated { constraints } => Some(constraints.clone()),
        ProbePolicy::UserDecides => None,
    };
    Step::Commit {
        commit: CommitStep {
            step,
            round,
            since: view.head().clone(),
            review_base: view.standard_review_base().clone(),
            subject: commit_subject(&view.title, round),
            added_probes,
            constraints,
        },
    }
}

fn check_step(view: &TaskView, step: StepId, job: &ReviewJob, report: &ReviewDone) -> Step {
    let is_standard = job.pass.kind() == PassKind::Standard;
    let candidates = view
        .new_finding_ids(report)
        .filter(|(_, report)| report.can_block())
        .map(|(id, report)| Candidate {
            id,
            report: report.clone(),
        })
        .collect();
    let recheck = view
        .open_findings()
        .filter(|finding| finding.report.kind == Kind::Bug)
        .map(candidate)
        .collect();
    let scan = (is_standard && view.scans_for_security()).then(|| Scan {
        triggers: view.triggers.clone(),
        base: view.base.clone(),
    });
    let ranges_base = (is_standard && view.last_reviewed.is_some()).then(|| job.diff_base.clone());
    Step::Check {
        check: Box::new(CheckStep {
            step,
            commit: job.commit.clone(),
            ranges_base,
            candidates,
            recheck,
            scan,
            sources: view
                .quote_sources()
                .into_iter()
                .map(str::to_owned)
                .collect(),
        }),
    }
}

fn candidate(finding: &Finding) -> Candidate {
    Candidate {
        id: finding.id,
        report: finding.report.clone(),
    }
}
