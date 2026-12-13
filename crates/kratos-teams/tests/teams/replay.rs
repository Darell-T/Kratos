use kratos_teams::decisions::{
    Decision, DecisionKind, Finish, HoldDecision, PlanChangeResponse, PlanDecision, ReviewDecision,
    TaskDecision, allowed_decisions,
};
use kratos_teams::facts::{Fact, MessageId, StepFact, StoredFact, TaskFact};
use kratos_teams::fold::{Rejection, fold};
use kratos_teams::members::{Bindings, Role};
use kratos_teams::next_step::{CheckStep, Step, next_step};
use kratos_teams::prompts::{Platform, PromptContext, Session, message};
use kratos_teams::view::{
    Activity, ApprovedBy, Phase, ProbeStatus, Run, TaskView, Trouble, Turn, Waiting, Work,
};

use crate::observe::tag_of;
use crate::support::{ScriptedTask, sha};

pub fn approved(commit: u64, by: ApprovedBy) -> Phase {
    Phase::Waiting {
        waiting: Waiting::Approved {
            commit: sha(commit),
            by,
        },
    }
}

pub fn waiting(view: &TaskView) -> Option<&Waiting> {
    match &view.phase {
        Phase::Waiting { waiting } => Some(waiting),
        _ => None,
    }
}

pub fn trouble(view: &TaskView) -> Option<(Trouble, Role, &str)> {
    match waiting(view)? {
        Waiting::Trouble { why, detail, left } => Some((*why, left.role(), detail)),
        _ => None,
    }
}

pub fn decisions(view: &TaskView) -> Vec<DecisionKind> {
    allowed_decisions(view)
        .into_iter()
        .filter(|kind| *kind != DecisionKind::ReassignRoles)
        .collect()
}

pub fn runs(task: &ScriptedTask, role: Role) -> Vec<&Run> {
    task.steps
        .iter()
        .filter_map(|step| match step {
            Step::Run { run } if run.role == role => Some(&**run),
            _ => None,
        })
        .collect()
}

pub fn notes(runs: &[&Run]) -> Vec<Option<String>> {
    runs.iter()
        .map(|run| run.note.as_ref().map(tag_of))
        .collect()
}

pub fn checks(task: &ScriptedTask) -> Vec<&CheckStep> {
    task.steps
        .iter()
        .filter_map(|step| match step {
            Step::Check { check } => Some(&**check),
            _ => None,
        })
        .collect()
}

pub fn outcomes(view: &TaskView) -> Vec<String> {
    use kratos_teams::view::FindingStatus as Status;
    view.findings
        .iter()
        .map(|finding| match &finding.status {
            Status::Listed { why } => format!("{why:?}"),
            Status::Dropped { reason } => format!("{:?}", reason.why),
            Status::Closed { how } => format!("Closed {how:?}"),
            Status::Open { .. } => "Open".to_owned(),
        })
        .collect()
}

fn samples(view: &TaskView) -> Vec<Decision> {
    let disputed = match waiting(view) {
        Some(Waiting::Ruling { disputed, .. }) => disputed.clone(),
        Some(Waiting::Trouble {
            left:
                Activity::Turn {
                    turn:
                        Turn {
                            work: Work::Rule { disputed, .. },
                            ..
                        },
                    ..
                },
            ..
        }) => disputed.clone(),
        _ => Vec::new(),
    };
    let offered = view
        .probes
        .iter()
        .filter(|probe| probe.status == ProbeStatus::Offered)
        .map(|probe| probe.path.clone())
        .take(1)
        .collect();
    vec![
        Decision::Plan(PlanDecision::ApprovePlan { conditions: None }),
        Decision::Plan(PlanDecision::RevisePlan {
            feedback: "Narrow the scope.".to_owned(),
        }),
        Decision::Hold(HoldDecision::Answer {
            text: "Use the session helper.".to_owned(),
        }),
        Decision::Review(ReviewDecision::Rule {
            not_bug: disputed.into_iter().take(1).collect(),
        }),
        Decision::Plan(PlanDecision::PlanChange {
            response: PlanChangeResponse::Allow,
            instructions: None,
        }),
        Decision::Review(ReviewDecision::Direct {
            text: "Use the session helper.".to_owned(),
        }),
        Decision::Review(ReviewDecision::StepBack),
        Decision::Hold(HoldDecision::Resume),
        Decision::Review(ReviewDecision::Accept),
        Decision::Task(TaskDecision::Finish {
            outcome: Finish::Merged,
        }),
        Decision::Task(TaskDecision::Cancel),
        Decision::Review(ReviewDecision::KeepProbes { keep: offered }),
        Decision::Task(TaskDecision::ReassignRoles {
            to: swap_implementer_and_reviewer(&view.bindings),
        }),
        Decision::Hold(HoldDecision::KeepWaiting),
        Decision::Hold(HoldDecision::ApproveHandoff),
        Decision::Hold(HoldDecision::DeclineHandoff),
    ]
}

pub fn swap_implementer_and_reviewer(bindings: &Bindings) -> Bindings {
    let implementer = bindings.member(Role::Implementer).expect("bound").clone();
    let reviewer = bindings.member(Role::Reviewer).expect("bound").clone();
    match bindings.member(Role::Planner) {
        Some(planner) => Bindings::three(planner.clone(), reviewer, implementer),
        None => Bindings::two(reviewer, implementer),
    }
    .expect("distinct members")
}

pub fn prefix_views(log: &[StoredFact]) -> Vec<TaskView> {
    (1..=log.len())
        .map(|n| fold(&log[..n]).expect("every prefix folds"))
        .collect()
}

pub fn assert_decisions_match(view: &TaskView) {
    let allowed = allowed_decisions(view);
    let samples = samples(view);
    for kind in &allowed {
        assert!(
            samples.iter().any(|decision| decision.kind() == *kind),
            "no sample for {kind}"
        );
    }
    for decision in samples {
        let kind = decision.kind();
        let expected = if allowed.contains(&kind) {
            Ok(())
        } else {
            Err(Rejection::NotAllowed {
                decision: kind,
                phase: view.phase.name(),
            })
        };
        assert_eq!(
            view.accepts(&Fact::Task(TaskFact::UserDecided { decision })),
            expected,
            "{kind} disagrees with allowed_decisions at {:?}",
            view.phase
        );
    }
}

pub fn assert_log_replayable(log: &[StoredFact]) {
    let mut completed: Vec<MessageId> = Vec::new();
    for (n, view) in (1..).zip(prefix_views(log)) {
        let prefix = &log[..n];
        let stored: Vec<StoredFact> = prefix
            .iter()
            .map(|fact| {
                let json = serde_json::to_string(fact).expect("a fact serializes");
                serde_json::from_str(&json).expect("a fact reads back")
            })
            .collect();
        let restored = fold(&stored).expect("the stored copy folds");
        assert_eq!(
            restored, view,
            "a stored copy of the first {n} facts folds differently"
        );
        assert_eq!(next_step(&restored), next_step(&view));
        assert_decisions_match(&view);
        if let Some(message) = view.phase.waiting_message() {
            assert!(
                !completed.contains(message),
                "after fact {n} the task waits again for {message:?}, which already ended"
            );
        }
        if let Fact::Step(StepFact::TurnEnded { message, .. }) = &log[n - 1].fact {
            completed.push(message.clone());
        }
    }
}

pub fn assert_replayable(task: &ScriptedTask) {
    let mut messages: Vec<&MessageId> = task
        .steps
        .iter()
        .filter_map(|step| match step {
            Step::Run { run } => Some(&run.message),
            _ => None,
        })
        .collect();
    let sent = messages.len();
    messages.sort();
    messages.dedup();
    assert_eq!(messages.len(), sent, "a message id was sent twice");
    assert_log_replayable(task.log());
}

pub fn view_when_sent(task: &ScriptedTask, run: &Run) -> TaskView {
    prefix_views(task.log())
        .into_iter()
        .find(|view| view.phase.waiting_message() == Some(&run.message))
        .unwrap_or_else(|| panic!("no prefix of the log waits for {:?}", run.message))
}

pub fn text_of(task: &ScriptedTask, run: &Run, session: Session) -> String {
    let view = view_when_sent(task, run);
    let context = PromptContext {
        session,
        diff_stat: " src/a.rs | 2 +-",
        platform: Platform::Windows,
    };
    message(&view, run, &context)
}
