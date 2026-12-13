use kratos_protocol::{EditActivity, TurnChanges};

use crate::facts::{
    AccountHandoff, ContinuationId, Declined, Ended, FactSeq, HandoffOutcome, MessageId, StepId,
    UnixMillis,
};
use crate::fold::Rejection;
use crate::members::Role;
use crate::reports::{AnswerDone, ImplementerDone, Report, Reported};
use crate::task_plan::{PlanChangeRequest, TaskPlan};
use crate::view::{
    Activity, AfterCommit, Answerer, Hold, MAX_QUESTIONS_PER_STEP, Note, Pending, Phase,
    PlanRecord, PlanState, Question, Resolution, Retry, Stop, Suspended, TaskView, Trouble, Turn,
    UsageLimitAsk, WaitPolicy, Waiting, Work, awaits_result,
};

impl TaskView {
    pub(crate) fn take_waiting_turn(
        mut self: Box<Self>,
        message: &MessageId,
    ) -> Result<(Box<TaskView>, Turn), Rejection> {
        match self.take_phase() {
            Phase::Active {
                activity: Activity::Turn { turn, hold },
            } if turn.message == *message && awaits_result(hold.as_ref()) => Ok((self, turn)),
            other => {
                let waiting = other.waiting_message().cloned();
                self.phase = other;
                Err(Rejection::Stale {
                    got: message.clone(),
                    waiting,
                })
            }
        }
    }

    pub(crate) fn on_turn_ended(
        self: Box<Self>,
        seq: FactSeq,
        message: MessageId,
        ended: Ended,
    ) -> Result<Box<TaskView>, Rejection> {
        let (mut view, turn) = self.take_waiting_turn(&message)?;
        match ended {
            Ended::Lost { reason } => Ok(view.turn_lost(turn, reason, seq)),
            Ended::QuotaLimit { delivered } => Ok(view.hold_turn(turn, delivered)),
            Ended::Reported { reported } => {
                view.refuse_undisposed(&turn.member)?;
                view.deliver_to(&turn);
                view.on_reported(seq, turn, reported)
            }
        }
    }

    fn on_reported(
        mut self: Box<Self>,
        seq: FactSeq,
        turn: Turn,
        reported: Reported,
    ) -> Result<Box<TaskView>, Rejection> {
        match (&turn.work, reported) {
            (Work::Plan { .. }, Reported::Plan { report }) => {
                self.settle(seq, turn, report, TaskView::on_plan_done)
            }
            (Work::Implement { .. }, Reported::Implementer { report, changes }) => {
                self.dirty = fold_dirty(self.dirty, &changes);
                self.settle(seq, turn, report, TaskView::on_implementer_done)
            }
            (Work::Review { job }, Reported::Review { report }) => {
                let job = job.clone();
                self.settle(seq, turn, report, |view, _, turn, done| {
                    Ok(view.active(Activity::Checking {
                        turn,
                        job,
                        report: done,
                    }))
                })
            }
            (Work::Answer { question }, Reported::Answer { report }) => {
                let question = question.clone();
                self.settle(seq, turn, report, |view, seq, _, done| {
                    view.on_answer_done(seq, question, done)
                })
            }
            (Work::Rule { disputed, commit }, Reported::Rulings { report }) => {
                let (disputed, commit) = (disputed.clone(), commit.clone());
                self.settle(seq, turn, report, |view, seq, turn, done| {
                    view.on_rulings_done(seq, turn, &disputed, commit, done)
                })
            }
            (work, reported) => Err(Rejection::WrongReport {
                work: work.name(),
                reported: reported.kind(),
            }),
        }
    }

    fn settle<T>(
        self: Box<Self>,
        seq: FactSeq,
        mut turn: Turn,
        report: Report<T>,
        finished: impl FnOnce(Box<TaskView>, FactSeq, Turn, T) -> Result<Box<TaskView>, Rejection>,
    ) -> Result<Box<TaskView>, Rejection> {
        match report {
            Report::Invalid { error, .. } => {
                Ok(self.retry_turn(turn, Note::InvalidReport { error }, seq))
            }
            Report::Blocked { summary } => {
                turn.note = None;
                Ok(self.pause_turn(Trouble::Blocked, turn, summary))
            }
            Report::Question { summary, question } => self.ask(seq, turn, summary, question),
            Report::PlanChange { request, .. } => Ok(self.request_plan_change(turn, request)),
            Report::Finished { done } => finished(self, seq, turn, done),
        }
    }

    pub(crate) fn retry_turn(
        self: Box<Self>,
        mut turn: Turn,
        note: Note,
        seq: FactSeq,
    ) -> Box<TaskView> {
        let cause = note.cause();
        if turn.retries.contains(&cause) {
            let detail = note.detail();
            turn.note = Note::reaches_new_session(turn.work.role()).then_some(note);
            return self.pause_turn(cause.into(), turn, detail);
        }
        turn.retries.push(cause);
        let follows = (cause != Retry::Lost).then(|| turn.message.clone());
        turn.resend(seq, follows);
        turn.note = Some(note);
        self.active(Activity::Turn { turn, hold: None })
    }

    pub(crate) fn pause_turn(
        self: Box<Self>,
        why: Trouble,
        turn: Turn,
        detail: String,
    ) -> Box<TaskView> {
        self.pause_in_trouble(why, detail, Activity::Turn { turn, hold: None })
    }

    fn turn_lost(mut self: Box<Self>, turn: Turn, reason: String, seq: FactSeq) -> Box<TaskView> {
        if matches!(turn.work, Work::Implement { .. }) {
            self.dirty = true;
        }
        self.requeue_steered(&turn.member);
        self.retry_turn(turn, Note::Lost { reason }, seq)
    }

    fn hold_turn(self: Box<Self>, turn: Turn, delivered: bool) -> Box<TaskView> {
        let stop = Stop {
            message: turn.message.clone(),
            delivered,
        };
        if self.policy.account_handoff == AccountHandoff::On {
            let ask = UsageLimitAsk::Handoff;
            return self.waiting(Waiting::UsageLimit { turn, stop, ask });
        }
        self.active(Activity::Turn {
            turn,
            hold: Some(Hold::ToScheduler {
                stop,
                wait_policy: WaitPolicy::EnforceCap,
            }),
        })
    }

    fn held_turn(&self, step: StepId, fact: &'static str) -> Result<(Turn, Hold), Rejection> {
        match &self.phase {
            Phase::Active {
                activity:
                    Activity::Turn {
                        turn,
                        hold: Some(hold),
                    },
            } if turn.step == step => Ok((turn.clone(), hold.clone())),
            _ => Err(self.misfit(fact)),
        }
    }

    pub(crate) fn on_continuation_scheduled(
        self: Box<Self>,
        step: StepId,
        continuation: ContinuationId,
        message: MessageId,
        resumes_at: Option<UnixMillis>,
    ) -> Result<Box<TaskView>, Rejection> {
        let (mut turn, hold) = self.held_turn(step, "continuation_scheduled")?;
        let Hold::ToScheduler { stop, .. } = hold else {
            return Err(self.misfit("continuation_scheduled"));
        };
        if stop.message == message {
            return Err(Rejection::InvalidFact(format!(
                "the continuation must have a message id of its own, and not {message:?}, the one that was stopped"
            )));
        }
        turn.message = message;
        let hold = Some(Hold::Scheduled {
            continuation,
            resumes_at,
        });
        Ok(self.active(Activity::Turn { turn, hold }))
    }

    pub(crate) fn on_continuation_declined(
        self: Box<Self>,
        step: StepId,
        why: Declined,
    ) -> Result<Box<TaskView>, Rejection> {
        let (turn, hold) = self.held_turn(step, "continuation_declined")?;
        let Hold::ToScheduler { stop, .. } = hold else {
            return Err(self.misfit("continuation_declined"));
        };
        let ask = UsageLimitAsk::LongWait { why };
        Ok(self.waiting(Waiting::UsageLimit { turn, stop, ask }))
    }

    pub(crate) fn on_account_handoff(
        self: Box<Self>,
        seq: FactSeq,
        step: StepId,
        outcome: HandoffOutcome,
    ) -> Result<Box<TaskView>, Rejection> {
        let (mut turn, hold) = self.held_turn(step, "account_handoff")?;
        let Hold::HandOff { stop } = hold else {
            return Err(self.misfit("account_handoff"));
        };
        let hold = match outcome {
            HandoffOutcome::HandedOff => {
                turn.resend(seq, None);
                None
            }
            HandoffOutcome::Unavailable { .. } => Some(Hold::ToScheduler {
                stop,
                wait_policy: WaitPolicy::EnforceCap,
            }),
        };
        Ok(self.active(Activity::Turn { turn, hold }))
    }

    fn ask(
        mut self: Box<Self>,
        seq: FactSeq,
        mut turn: Turn,
        summary: String,
        text: String,
    ) -> Result<Box<TaskView>, Rejection> {
        let role = turn.work.role();
        let question = Question {
            asker: turn.member.clone(),
            role,
            summary,
            text,
        };
        let to_planner = self.bindings.has_planner()
            && role != Role::Planner
            && turn.questions_asked < MAX_QUESTIONS_PER_STEP;
        turn.questions_asked += 1;
        self.suspended.push(Suspended {
            turn,
            on: Pending::Question {
                question: question.clone(),
            },
        });
        if to_planner {
            return self.begin_step(Work::Answer { question }, seq);
        }
        Ok(self.waiting(Waiting::Answer))
    }

    fn request_plan_change(
        mut self: Box<Self>,
        turn: Turn,
        request: PlanChangeRequest,
    ) -> Box<TaskView> {
        self.suspended.push(Suspended {
            turn,
            on: Pending::PlanChange { request },
        });
        self.waiting(Waiting::PlanChange)
    }

    pub(crate) fn resume_step(
        mut self: Box<Self>,
        resolution: Resolution,
        seq: FactSeq,
    ) -> Result<Box<TaskView>, Rejection> {
        let Some(Suspended { mut turn, .. }) = self.suspended.pop() else {
            return Err(self.misfit("an answer"));
        };
        turn.resolutions.push(resolution);
        let follows = Some(turn.message.clone());
        turn.resend(seq, follows);
        turn.note = None;
        Ok(self.active(Activity::Turn { turn, hold: None }))
    }

    fn on_answer_done(
        self: Box<Self>,
        seq: FactSeq,
        question: Question,
        answer: AnswerDone,
    ) -> Result<Box<TaskView>, Rejection> {
        let resolution = Resolution::Answered {
            question: question.text,
            answer: answer.answer,
            by: Answerer::Planner,
        };
        self.resume_step(resolution, seq)
    }

    fn on_plan_done(
        mut self: Box<Self>,
        _seq: FactSeq,
        turn: Turn,
        plan: TaskPlan,
    ) -> Result<Box<TaskView>, Rejection> {
        let revision = match &self.plan {
            PlanState::NoPlan => 1,
            PlanState::Drafted(record) | PlanState::Approved { record, .. } => record.revision + 1,
        };
        self.plan = PlanState::Drafted(PlanRecord {
            plan,
            author: turn.work.role(),
            revision,
        });
        Ok(self.waiting(Waiting::PlanApproval))
    }

    fn on_implementer_done(
        self: Box<Self>,
        seq: FactSeq,
        turn: Turn,
        done: ImplementerDone,
    ) -> Result<Box<TaskView>, Rejection> {
        if let Some(error) = self
            .responses_problem(&done.responses)
            .or_else(|| self.probes_problem(&turn.work, &done))
        {
            return Ok(self.retry_turn(turn, Note::InvalidReport { error }, seq));
        }
        if self.dirty {
            return Ok(self.retry_turn(turn, Note::UncheckedEdits, seq));
        }
        Ok(self.active(Activity::Committing {
            step: turn.step,
            then: AfterCommit::Review { report: done },
        }))
    }
}

fn fold_dirty(dirty: bool, changes: &TurnChanges) -> bool {
    match changes.activity {
        EditActivity::None => dirty,
        EditActivity::RanCommand => false,
        EditActivity::EditedOnly | EditActivity::EditedAfterCommand => true,
    }
}
