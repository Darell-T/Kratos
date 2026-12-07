//! Claude controls waiting on the user, persisted through the same store and Hub flow as Codex.
//! A waiting request belongs to the running turn that asked it, so it ends with that turn.

use std::collections::{BTreeMap, HashMap};

use kratos_claude_client::IncomingControl;
use kratos_protocol::{
    AccessLimit, Approval, ApprovalDecision, ApprovalId, ApprovalOutcome, AskReason, Question,
    QuestionId, QuestionOutcome, ThreadId,
};
use kratos_store::Settle;
use serde_json::{Value, json};
use uuid::Uuid;

use super::ProviderError;
use super::actor::Actor;

const NO_LONGER_NEEDED: &str = "Claude no longer needs an answer";

/// A tool call that waits for the user's approval.
pub(super) struct PendingApproval {
    pub control: IncomingControl,
    /// The tool's input, handed back unchanged when the user allows the call.
    pub input: Value,
}

impl PendingApproval {
    pub(super) fn deny(self) {
        let _ = self
            .control
            .answer(json!({ "behavior": "deny", "message": "The user declined this action" }));
    }
}

/// Who asked a waiting question, which decides how the answer is written back.
pub(super) enum QuestionAsker {
    /// The `AskUserQuestion` tool, whose input carries the answers back.
    Tool(Value),
    /// An MCP server's elicitation.
    Elicitation,
}

/// A question that waits for the user's answer.
pub(super) struct PendingQuestion {
    pub control: IncomingControl,
    pub asker: QuestionAsker,
}

impl PendingQuestion {
    pub(super) fn deny(self) {
        let body = match self.asker {
            QuestionAsker::Tool(_) => {
                json!({ "behavior": "deny", "message": "The user declined this action" })
            }
            QuestionAsker::Elicitation => json!({ "action": "cancel" }),
        };
        let _ = self.control.answer(body);
    }
}

/// The requests of a running turn that wait on the user. The store holds each one unsettled for
/// as long as it is here.
#[derive(Default)]
pub(super) struct WaitingRequests {
    approvals: HashMap<ApprovalId, PendingApproval>,
    questions: HashMap<QuestionId, PendingQuestion>,
}

impl Actor {
    pub(super) async fn request_approval(
        &mut self,
        thread_id: &ThreadId,
        pending: PendingApproval,
        why: AskReason,
    ) {
        let thread = &self.threads[thread_id];
        let Some(turn_id) = thread.running_id().cloned() else {
            pending.deny();
            return;
        };
        let request = super::permissions::shown(&pending.control, &thread.folder);
        let approval = Approval {
            id: ApprovalId::new(Uuid::new_v4().to_string()),
            turn_id,
            request,
            why,
        };
        let id = approval.id.clone();
        let requested = self
            .write(thread_id, move |write| write.request_approval(approval))
            .await;
        match (requested, self.waiting_requests(thread_id)) {
            (Ok(_), Some(requests)) => {
                requests.approvals.insert(id, pending);
            }
            _ => pending.deny(),
        }
    }

    pub(super) async fn request_question(
        &mut self,
        thread_id: &ThreadId,
        pending: PendingQuestion,
        question: Question,
    ) {
        let id = question.id.clone();
        let asked = self
            .write(thread_id, move |write| write.ask_question(question))
            .await;
        match (asked, self.waiting_requests(thread_id)) {
            (Ok(_), Some(requests)) => {
                requests.questions.insert(id, pending);
            }
            _ => pending.deny(),
        }
    }

    fn waiting_requests(&mut self, thread_id: &ThreadId) -> Option<&mut WaitingRequests> {
        self.threads
            .get_mut(thread_id)?
            .open_mut()?
            .work
            .requests_mut()
    }

    /// Allows the tool call unless Claude is stopping its turn, and denies it then.
    pub(super) fn allow_pending(&mut self, thread_id: &ThreadId, pending: PendingApproval) {
        let allowed = self
            .threads
            .get(thread_id)
            .is_some_and(|thread| !thread.is_stopping());
        if allowed {
            let _ = pending
                .control
                .answer(json!({ "behavior": "allow", "updatedInput": pending.input }));
        } else {
            pending.deny();
        }
    }

    /// Takes the approval out of the turn that waits on it, with that turn's thread.
    fn take_approval(&mut self, id: &ApprovalId) -> Option<(ThreadId, PendingApproval)> {
        self.threads.iter_mut().find_map(|(thread_id, thread)| {
            let pending = thread
                .open_mut()?
                .work
                .requests_mut()?
                .approvals
                .remove(id)?;
            Some((thread_id.clone(), pending))
        })
    }

    fn take_question(&mut self, id: &QuestionId) -> Option<(ThreadId, PendingQuestion)> {
        self.threads.iter_mut().find_map(|(thread_id, thread)| {
            let pending = thread
                .open_mut()?
                .work
                .requests_mut()?
                .questions
                .remove(id)?;
            Some((thread_id.clone(), pending))
        })
    }

    /// Whether Claude still waits for the request's answer, so the user's answer can be honored.
    fn still_needed(&self, thread_id: &ThreadId, control: &IncomingControl) -> bool {
        control.is_pending()
            && self
                .threads
                .get(thread_id)
                .is_some_and(|thread| !thread.is_stopping())
    }

    pub(super) async fn decide(
        &mut self,
        id: ApprovalId,
        decision: ApprovalDecision,
    ) -> Result<ApprovalOutcome, ProviderError> {
        self.refuse_if_parked()?;
        let Some((thread_id, pending)) = self.take_approval(&id) else {
            let lookup = id.clone();
            return self
                .store
                .call(move |store| store.approval(&lookup))
                .await?
                .map(|stored| stored.outcome)
                .ok_or(ProviderError::UnknownApproval(id));
        };
        let settlement = if self.still_needed(&thread_id, &pending.control) {
            Settle::Decide(decision)
        } else {
            Settle::Close(NO_LONGER_NEEDED.into())
        };
        let outcome = self
            .write(&thread_id, move |write| {
                write.settle_approval(&id, settlement)
            })
            .await;
        match &outcome {
            Ok(ApprovalOutcome::Decided { decision: recorded })
                if *recorded == decision && pending.control.is_pending() =>
            {
                match decision {
                    ApprovalDecision::Accept | ApprovalDecision::AcceptForSession => {
                        self.allow_pending(&thread_id, pending);
                    }
                    ApprovalDecision::Decline | ApprovalDecision::Cancel => pending.deny(),
                }
                if decision == ApprovalDecision::Cancel {
                    self.interrupt(&thread_id, Vec::new());
                }
            }
            _ => pending.deny(),
        }
        outcome
    }

    pub(super) async fn answer(
        &mut self,
        id: QuestionId,
        answers: BTreeMap<String, Vec<String>>,
        limit: Option<AccessLimit>,
    ) -> Result<QuestionOutcome, ProviderError> {
        self.refuse_if_parked()?;
        if let Some(limit) = limit
            && self.question_runs_above(&id, limit)
        {
            return Err(ProviderError::Forbidden(
                "A thread cannot answer a question running with more permission than its own."
                    .into(),
            ));
        }
        let Some((thread_id, pending)) = self.take_question(&id) else {
            let lookup = id.clone();
            return self
                .store
                .call(move |store| store.question(&lookup))
                .await?
                .map(|stored| stored.outcome)
                .ok_or(ProviderError::UnknownQuestion(id));
        };
        let settlement = if self.still_needed(&thread_id, &pending.control) {
            Settle::Decide(())
        } else {
            Settle::Close(NO_LONGER_NEEDED.into())
        };
        let outcome = self
            .write(&thread_id, move |write| {
                write.settle_question(&id, settlement)
            })
            .await;
        if matches!(outcome, Ok(QuestionOutcome::Answered)) {
            let body = question_response(pending.asker, answers);
            let _ = pending.control.answer(body);
        } else {
            pending.deny();
        }
        outcome
    }

    /// Whether the waiting question's turn runs with more access than `limit` allows.
    fn question_runs_above(&self, id: &QuestionId, limit: AccessLimit) -> bool {
        self.threads.values().any(|thread| {
            thread
                .open()
                .and_then(|open| open.work.requests())
                .is_some_and(|requests| requests.questions.contains_key(id))
                && !limit.covers(thread.turn_settings().access())
        })
    }

    /// Closes the thread's waiting requests, or only the one `control_id` names, and denies them
    /// to Claude. An error means the store did not record the close.
    pub(super) async fn close_requests(
        &mut self,
        thread_id: &ThreadId,
        control_id: Option<&str>,
        reason: &str,
    ) -> Result<(), ProviderError> {
        let Some(requests) = self.waiting_requests(thread_id) else {
            return Ok(());
        };
        let selected = |control: &IncomingControl| control_id.is_none_or(|id| control.id == id);
        let approvals: Vec<_> = requests
            .approvals
            .extract_if(|_, pending| selected(&pending.control))
            .collect();
        let questions: Vec<_> = requests
            .questions
            .extract_if(|_, pending| selected(&pending.control))
            .collect();
        if approvals.is_empty() && questions.is_empty() {
            return Ok(());
        }
        let reason = reason.to_owned();
        let approval_ids: Vec<_> = approvals.iter().map(|(id, _)| id.clone()).collect();
        let question_ids: Vec<_> = questions.iter().map(|(id, _)| id.clone()).collect();
        let closed = self
            .write(thread_id, move |write| {
                for id in approval_ids {
                    write.settle_approval(&id, Settle::Close(reason.clone()))?;
                }
                for id in question_ids {
                    write.settle_question(&id, Settle::Close(reason.clone()))?;
                }
                Ok(())
            })
            .await;
        for (_, pending) in approvals {
            pending.deny();
        }
        for (_, pending) in questions {
            pending.deny();
        }
        closed
    }
}

fn question_response(asker: QuestionAsker, answers: BTreeMap<String, Vec<String>>) -> Value {
    match asker {
        QuestionAsker::Tool(mut input) => {
            let answers: BTreeMap<_, _> = answers
                .into_iter()
                .map(|(key, values)| (key, values.join(", ")))
                .collect();
            input["answers"] = json!(answers);
            json!({ "behavior": "allow", "updatedInput": input })
        }
        QuestionAsker::Elicitation if answers.is_empty() => json!({ "action": "cancel" }),
        QuestionAsker::Elicitation => json!({ "action": "accept", "content": answers }),
    }
}
