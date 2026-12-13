use kratos_codex_client::{RequestError, types};
use kratos_protocol::{Message, MessageId, MessageStatus, ThreadId};

use super::actor::{Actor, DeferrableCommand, Done, Reply};
use super::servers::ServerKey;
use super::threads::ThreadLink;
use super::turns::read_history;
use super::{ProviderError, wire};
use crate::providers::queue::{self, QueueHost};

impl Actor {
    pub(super) async fn discard(
        &mut self,
        thread_id: ThreadId,
        message_id: MessageId,
        reply: Reply<Message>,
    ) {
        let ready = self.discard_ready(&thread_id, &message_id).await;
        let native_id = match ready {
            Ok(Some(native_id)) => native_id,
            Ok(None) => {
                if let Some(ThreadLink::Attaching { discards }) = self
                    .threads
                    .get_mut(&thread_id)
                    .map(|thread| &mut thread.link)
                {
                    discards.push((message_id, reply));
                } else {
                    let key = ServerKey::Thread(thread_id.clone());
                    let command = DeferrableCommand::Discard {
                        thread_id,
                        message_id,
                        reply,
                    };
                    self.servers.defer(&key, command);
                }
                return;
            }
            Err(error) => {
                let _ = reply.send(Err(error));
                return;
            }
        };
        let key = ServerKey::Thread(thread_id.clone());
        let Some((codex, pending_request)) = self.servers.codex_for_request(&key) else {
            let _ = reply.send(Err(ProviderError::Unavailable(
                "Codex is not running".into(),
            )));
            return;
        };
        self.spawn(&key, async move {
            let _guard = pending_request;
            let result = read_history(&codex, &native_id).await.map(Box::new);
            Done::HistoryForDiscard {
                thread_id,
                message_id,
                result,
                reply,
            }
        });
    }

    async fn discard_ready(
        &mut self,
        thread_id: &ThreadId,
        message_id: &MessageId,
    ) -> Result<Option<String>, ProviderError> {
        self.prepare_thread(thread_id).await?;
        let message = self.message(thread_id, message_id).await?;
        if !matches!(message.status, MessageStatus::Unknown { .. }) {
            return Err(ProviderError::Conflict(
                "Only a message whose delivery is uncertain can be discarded".into(),
            ));
        }
        if self.threads[thread_id].is_busy() {
            return Err(ProviderError::Conflict(
                "Stop the turn before discarding a message".into(),
            ));
        }
        self.attached(thread_id, None).await
    }

    pub(super) async fn on_history_for_discard(
        &mut self,
        thread_id: ThreadId,
        message_id: MessageId,
        result: Result<Box<types::Thread>, RequestError>,
        reply: Reply<Message>,
    ) {
        let history = match result {
            Ok(history) => history,
            Err(error) => {
                let _ = reply.send(Err(ProviderError::Unavailable(format!(
                    "Codex could not show the thread's history: {error}"
                ))));
                return;
            }
        };
        if !matches!(history.status, types::ThreadStatus::Idle) {
            let _ = reply.send(Err(ProviderError::Conflict(
                "Codex must be idle before a message is discarded".into(),
            )));
            return;
        }
        let found = wire::turn_with_message(&history.turns, message_id.as_str())
            .map(|turn| kratos_protocol::TurnId::new(turn.id.clone()));
        self.settle_discard(&thread_id, message_id, found, reply)
            .await;
    }

    pub(super) async fn settle_discard(
        &mut self,
        thread_id: &ThreadId,
        message_id: MessageId,
        found: Option<kratos_protocol::TurnId>,
        reply: Reply<Message>,
    ) {
        let settled = queue::settle_discard(self, thread_id, message_id, found).await;
        let _ = reply.send(settled);
        self.dispatch(thread_id).await;
    }
}
