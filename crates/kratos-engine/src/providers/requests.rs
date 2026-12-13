use std::collections::HashMap;

use kratos_protocol::{
    AccessLimit, Approval, ApprovalDecision, ApprovalId, ApprovalOutcome, QuestionId,
    QuestionOutcome, ThreadEventBody, ThreadId, TurnId,
};
use kratos_store::Settle;

use super::ProviderError;
use super::queue::QueueHost;
use super::recovery::Closed;
use crate::store_thread::StoreThread;

pub(crate) struct WaitingMap<A, Q> {
    pub approvals: HashMap<ApprovalId, A>,
    pub questions: HashMap<QuestionId, Q>,
}

impl<A, Q> Default for WaitingMap<A, Q> {
    fn default() -> Self {
        Self {
            approvals: HashMap::new(),
            questions: HashMap::new(),
        }
    }
}

pub(crate) struct Extracted<A, Q> {
    pub approvals: Vec<(ApprovalId, A)>,
    pub questions: Vec<(QuestionId, Q)>,
    pub closed: Closed,
}

impl<A, Q> WaitingMap<A, Q> {
    pub(crate) fn is_empty(&self) -> bool {
        self.approvals.is_empty() && self.questions.is_empty()
    }

    pub(crate) fn ids(&self) -> Closed {
        Closed {
            approvals: self.approvals.keys().cloned().collect(),
            questions: self.questions.keys().cloned().collect(),
        }
    }

    pub(crate) fn append(&mut self, other: Self) {
        self.approvals.extend(other.approvals);
        self.questions.extend(other.questions);
    }

    pub(crate) fn extract_matching(
        &mut self,
        mut match_approval: impl FnMut(&A) -> bool,
        mut match_question: impl FnMut(&Q) -> bool,
    ) -> Extracted<A, Q> {
        let approvals: Vec<_> = self
            .approvals
            .extract_if(|_, entry| match_approval(entry))
            .collect();
        let questions: Vec<_> = self
            .questions
            .extract_if(|_, entry| match_question(entry))
            .collect();
        let closed = Closed {
            approvals: approvals.iter().map(|(id, _)| id.clone()).collect(),
            questions: questions.iter().map(|(id, _)| id.clone()).collect(),
        };
        Extracted {
            approvals,
            questions,
            closed,
        }
    }
}

pub(crate) async fn record_approval<H: QueueHost>(
    host: &mut H,
    thread_id: &ThreadId,
    approval: Approval,
) -> Result<(), ProviderError> {
    host.write(thread_id, move |write| write.request_approval(approval))
        .await
}

pub(crate) async fn settle_approval_write<H: QueueHost>(
    host: &mut H,
    thread_id: &ThreadId,
    id: ApprovalId,
    settlement: Settle<ApprovalDecision>,
) -> Result<ApprovalOutcome, ProviderError> {
    host.write(thread_id, move |write| {
        write.settle_approval(&id, settlement)
    })
    .await
}

pub(crate) async fn settle_question_write<H: QueueHost>(
    host: &mut H,
    thread_id: &ThreadId,
    id: QuestionId,
    settlement: Settle<()>,
) -> Result<QuestionOutcome, ProviderError> {
    host.write(thread_id, move |write| {
        write.settle_question(&id, settlement)
    })
    .await
}

pub(crate) async fn append_provider_error<H: QueueHost>(
    host: &mut H,
    thread_id: &ThreadId,
    turn_id: TurnId,
    message: String,
    will_retry: bool,
) {
    let _ = host
        .write(thread_id, move |write| {
            write.append(ThreadEventBody::ProviderError {
                turn_id,
                message,
                will_retry,
            })?;
            Ok(())
        })
        .await;
}

pub(crate) async fn stored_approval(
    store: &StoreThread,
    approval_id: &ApprovalId,
) -> Result<ApprovalOutcome, ProviderError> {
    let lookup = approval_id.clone();
    store
        .call(move |store| store.approval(&lookup))
        .await?
        .map(|stored| stored.outcome)
        .ok_or_else(|| ProviderError::UnknownApproval(approval_id.clone()))
}

pub(crate) async fn stored_question(
    store: &StoreThread,
    question_id: &QuestionId,
) -> Result<QuestionOutcome, ProviderError> {
    let lookup = question_id.clone();
    store
        .call(move |store| store.question(&lookup))
        .await?
        .map(|stored| stored.outcome)
        .ok_or_else(|| ProviderError::UnknownQuestion(question_id.clone()))
}

pub(crate) fn check_question_limit(
    caller_limit: Option<AccessLimit>,
    asking_access: Option<AccessLimit>,
) -> Result<(), ProviderError> {
    if let (Some(limit), Some(access)) = (caller_limit, asking_access)
        && !limit.covers(access)
    {
        return Err(ProviderError::Forbidden(
            "A thread cannot answer a question running with more permission than its own."
                .to_owned(),
        ));
    }
    Ok(())
}
