use kratos_protocol::{AccessLimit, ApprovalId, ApprovalOutcome, QuestionId, QuestionOutcome};

use super::ProviderError;
use crate::store_thread::StoreThread;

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
