use std::path::Path;

use kratos_claude_client::{DeliveredMessages, transcript_path};
use kratos_protocol::{Message, MessageId, MessageStatus, ThreadId};

use super::ProviderError;
use super::actor::{Actor, Done, TranscriptWork};
use super::wire;
use crate::providers::commands::Reply;
use crate::providers::queue::{self, QueueHost};

impl Actor {
    pub(super) async fn discard(
        &mut self,
        thread_id: ThreadId,
        message_id: MessageId,
        reply: Reply<Message>,
    ) {
        let path = match self.discard_ready(&thread_id, &message_id).await {
            Ok(path) => path,
            Err(error) => {
                let _ = reply.send(Err(error));
                return;
            }
        };
        self.spawn(async move {
            let result = match path {
                Some(path) => kratos_claude_client::delivered_message_ids(&path).await,
                None => Ok(DeliveredMessages::default()),
            };
            Done::Transcript {
                thread_id,
                work: TranscriptWork::Discard { message_id, reply },
                result,
            }
        });
    }

    async fn discard_ready(
        &mut self,
        thread_id: &ThreadId,
        message_id: &MessageId,
    ) -> Result<Option<std::path::PathBuf>, ProviderError> {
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
        Ok(self.transcript_of(thread_id))
    }

    pub(super) fn transcript_of(&self, thread_id: &ThreadId) -> Option<std::path::PathBuf> {
        let thread = self.threads.get(thread_id)?;
        let id = thread.session_record.id();
        Some(transcript_path(
            &self.settings.claude_home,
            Path::new(&thread.folder),
            id,
        ))
    }

    pub(super) async fn finish_discard(
        &mut self,
        thread_id: ThreadId,
        message_id: MessageId,
        reply: Reply<Message>,
        result: Result<DeliveredMessages, kratos_claude_client::TranscriptError>,
    ) {
        if let Err(error) = self.refuse_if_parked() {
            let _ = reply.send(Err(error));
            return;
        }
        let delivered = match result {
            Ok(delivered) => delivered,
            Err(error) => {
                let _ = reply.send(Err(ProviderError::Unavailable(format!(
                    "Kratos could not read Claude's history: {error}"
                ))));
                return;
            }
        };
        if self
            .threads
            .get(&thread_id)
            .is_some_and(|thread| thread.is_busy())
        {
            let _ = reply.send(Err(ProviderError::Conflict(
                "Claude must be idle before a message is discarded".into(),
            )));
            return;
        }
        let found = delivered
            .ids
            .contains(&wire::native_id(&message_id).to_string())
            .then(|| wire::turn_of(&message_id));
        let settled = queue::settle_discard(self, &thread_id, message_id, found).await;
        let _ = reply.send(settled);
        self.dispatch(&thread_id).await;
    }
}
