use std::collections::BTreeMap;

use kratos_protocol::{
    AccessLimit, ApprovalDecision, ApprovalId, ApprovalOutcome, Message, MessageId, QuestionId,
    QuestionOutcome, ThreadId, ThreadSettings,
};
use kratos_store::{StoreError, ThreadWrite};

use super::ProviderError;
use super::actor::{Actor, Command};
use super::settings::check_settings;
use crate::providers::commands::{CommonActor, Reply, handle_common};
use crate::providers::queue::QueueHost;
use crate::store_thread::StoreThread;

impl QueueHost for Actor {
    const RETRY_NOT_ALLOWED: &'static str =
        "Only a draft or a message Claude never received can be sent again";

    fn store(&self) -> &StoreThread {
        &self.store
    }

    async fn prepare_thread(&mut self, thread_id: &ThreadId) -> Result<(), ProviderError> {
        self.refuse_if_parked()?;
        self.load(thread_id).await
    }

    async fn write<T, F>(&mut self, thread_id: &ThreadId, job: F) -> Result<T, ProviderError>
    where
        F: FnOnce(&mut ThreadWrite<'_>) -> Result<T, StoreError> + Send + 'static,
        T: Send + 'static,
    {
        self.write(thread_id, job).await
    }
}

impl CommonActor for Actor {
    async fn dispatch(&mut self, thread_id: &ThreadId) {
        self.dispatch(thread_id).await;
    }

    async fn steer(
        &mut self,
        thread_id: &ThreadId,
        message_id: MessageId,
    ) -> Result<Message, ProviderError> {
        self.steer(thread_id, message_id).await
    }

    async fn stop(&mut self, thread_id: &ThreadId, reply: Reply<()>) {
        self.stop(thread_id, reply).await;
    }

    fn on_resumed(&mut self, thread_id: &ThreadId, result: &Result<(), ProviderError>) {
        if result.is_ok()
            && let Some(thread) = self.threads.get_mut(thread_id)
        {
            thread.restarts.reset();
        }
    }

    async fn set_settings(
        &mut self,
        thread_id: &ThreadId,
        settings: ThreadSettings,
    ) -> Result<(), ProviderError> {
        self.set_settings(thread_id, settings).await
    }

    fn check_settings(&self, settings: &ThreadSettings) -> Result<(), ProviderError> {
        check_settings(settings)
    }

    async fn access(&mut self, thread_id: &ThreadId) -> Result<AccessLimit, ProviderError> {
        self.load(thread_id)
            .await
            .map(|()| self.threads[thread_id].turn_settings().access())
    }

    fn runs_background_work(&mut self, thread_id: &ThreadId, reply: Reply<bool>) {
        let runs = self
            .threads
            .get(thread_id)
            .is_some_and(super::threads::ThreadState::holds_background_work);
        let _ = reply.send(Ok(runs));
    }

    fn close_archived(&mut self, thread_id: &ThreadId, reply: Reply<()>) {
        self.close_archived(thread_id, reply);
    }

    async fn decide(
        &mut self,
        approval_id: ApprovalId,
        decision: ApprovalDecision,
    ) -> Result<ApprovalOutcome, ProviderError> {
        self.decide(approval_id, decision).await
    }

    async fn answer(
        &mut self,
        question_id: QuestionId,
        answers: BTreeMap<String, Vec<String>>,
        limit: Option<AccessLimit>,
    ) -> Result<QuestionOutcome, ProviderError> {
        self.answer(question_id, answers, limit).await
    }
}

impl Actor {
    pub(super) async fn on_command(&mut self, command: Command) {
        match command {
            Command::Common(common) => handle_common(self, common).await,
            Command::Discard {
                thread_id,
                message_id,
                reply,
            } => self.discard(thread_id, message_id, reply).await,
            Command::RefreshAccountUsage { reply } => self.refresh_account_usage(reply),
            Command::HoldForUpdate { reply } => self.hold_for_update(reply).await,
            Command::EndUpdateHold { reply } => {
                let ended = self.end_update_hold().await;
                let _ = reply.send(ended);
            }
            Command::WhenOpen { thread_id, waiter } => {
                self.when_open(&thread_id, waiter).await;
            }
            Command::Shutdown { .. } => {}
        }
    }
}
