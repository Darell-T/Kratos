use kratos_protocol::{
    AccessLimit, ApprovalDecision, ApprovalOutcome, Message, MessageId, MessageInput,
    MessageOrigin, Provider, QuestionOutcome, ThreadId, ThreadSettings,
};
use kratos_store::{ProviderThread, StoreError};

use super::acting::{AuthorizedApprovalDecision, AuthorizedQuestionAnswer, AuthorizedTargetThread};
use super::{ApiError, ServerState};
use crate::providers::{Agent, ProviderError, Sent};

impl ServerState {
    pub(super) async fn provider_thread(
        &self,
        thread_id: &ThreadId,
    ) -> Result<ProviderThread, ApiError> {
        let lookup = thread_id.clone();
        Ok(self
            .store
            .call(move |store| store.provider_thread(&lookup))
            .await?)
    }

    pub(super) async fn active_provider_thread(
        &self,
        thread_id: &ThreadId,
    ) -> Result<ProviderThread, ApiError> {
        let thread = self.provider_thread(thread_id).await?;
        if thread.lifecycle.is_archived() {
            return Err(StoreError::ThreadArchived(thread_id.clone()).into());
        }
        Ok(thread)
    }

    pub(super) async fn provider_of(&self, thread_id: &ThreadId) -> Result<Provider, ApiError> {
        Ok(self
            .active_provider_thread(thread_id)
            .await?
            .thread
            .provider)
    }

    pub(super) fn agent_of(&self, provider: Provider) -> Result<Agent<'_>, ApiError> {
        self.providers
            .agent(provider)
            .map_err(ApiError::unavailable)
    }

    pub(super) async fn agent(&self, thread_id: &ThreadId) -> Result<Agent<'_>, ApiError> {
        self.agent_of(self.provider_of(thread_id).await?)
    }
}

impl Agent<'_> {
    pub(super) async fn decide(
        &self,
        authorized: AuthorizedApprovalDecision,
        decision: ApprovalDecision,
    ) -> Result<ApprovalOutcome, ProviderError> {
        let id = authorized.into_approval_id();
        match self {
            Agent::Codex(provider) => provider.decide(id, decision).await,
            Agent::Claude(provider) => provider.decide(id, decision).await,
        }
    }

    pub(super) async fn answer(
        &self,
        authorized: AuthorizedQuestionAnswer,
        answers: std::collections::BTreeMap<String, Vec<String>>,
    ) -> Result<QuestionOutcome, ProviderError> {
        let (id, limit) = authorized.into_question_and_access_limit();
        match self {
            Agent::Codex(provider) => provider.answer(id, answers, limit).await,
            Agent::Claude(provider) => provider.answer(id, answers, limit).await,
        }
    }

    pub(super) async fn send(
        &self,
        target: AuthorizedTargetThread,
        message_id: MessageId,
        input: Vec<MessageInput>,
    ) -> Result<Sent, ProviderError> {
        let (thread_id, origin) = target.into_message_target();
        self.send_as(thread_id, message_id, input, origin).await
    }

    pub(super) async fn send_as(
        &self,
        thread_id: ThreadId,
        message_id: MessageId,
        input: Vec<MessageInput>,
        origin: MessageOrigin,
    ) -> Result<Sent, ProviderError> {
        match self {
            Agent::Codex(codex) => codex.send(thread_id, message_id, input, origin).await,
            Agent::Claude(claude) => claude.send(thread_id, message_id, input, origin).await,
        }
    }

    pub(super) async fn steer(
        &self,
        thread_id: ThreadId,
        message_id: MessageId,
    ) -> Result<Message, ProviderError> {
        match self {
            Agent::Codex(codex) => codex.steer(thread_id, message_id).await,
            Agent::Claude(claude) => claude.steer(thread_id, message_id).await,
        }
    }

    pub(super) async fn remove(
        &self,
        thread_id: ThreadId,
        message_id: MessageId,
    ) -> Result<Message, ProviderError> {
        match self {
            Agent::Codex(codex) => codex.remove(thread_id, message_id).await,
            Agent::Claude(claude) => claude.remove(thread_id, message_id).await,
        }
    }

    pub(super) async fn retry(
        &self,
        thread_id: ThreadId,
        message_id: MessageId,
    ) -> Result<Message, ProviderError> {
        match self {
            Agent::Codex(codex) => codex.retry(thread_id, message_id).await,
            Agent::Claude(claude) => claude.retry(thread_id, message_id).await,
        }
    }

    pub(super) async fn discard(
        &self,
        thread_id: ThreadId,
        message_id: MessageId,
    ) -> Result<Message, ProviderError> {
        match self {
            Agent::Codex(codex) => codex.discard(thread_id, message_id).await,
            Agent::Claude(claude) => claude.discard(thread_id, message_id).await,
        }
    }

    pub(super) async fn check_settings(
        &self,
        settings: ThreadSettings,
    ) -> Result<(), ProviderError> {
        match self {
            Agent::Codex(codex) => codex.check_settings(settings).await,
            Agent::Claude(claude) => claude.check_settings(settings).await,
        }
    }

    pub(super) async fn stop(&self, target: AuthorizedTargetThread) -> Result<(), ProviderError> {
        let thread_id = target.into_thread_id();
        match self {
            Agent::Codex(codex) => codex.stop(thread_id).await,
            Agent::Claude(claude) => claude.stop(thread_id).await,
        }
    }

    pub(super) async fn resume(&self, thread_id: ThreadId) -> Result<(), ProviderError> {
        match self {
            Agent::Codex(codex) => codex.resume(thread_id).await,
            Agent::Claude(claude) => claude.resume(thread_id).await,
        }
    }

    pub(super) async fn set_settings(
        &self,
        thread_id: ThreadId,
        settings: ThreadSettings,
    ) -> Result<(), ProviderError> {
        match self {
            Agent::Codex(codex) => codex.set_settings(thread_id, settings).await,
            Agent::Claude(claude) => claude.set_settings(thread_id, settings).await,
        }
    }

    pub(super) async fn access(&self, thread_id: ThreadId) -> Result<AccessLimit, ProviderError> {
        match self {
            Agent::Codex(codex) => codex.access(thread_id).await,
            Agent::Claude(claude) => claude.access(thread_id).await,
        }
    }
}
