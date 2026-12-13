use kratos_protocol::{
    ContinuationId, ContinuationState, Message, MessageId, MessageInput, MessageOrigin,
    MessageStatus, PauseReason, Place, RequiredText, ThreadId, ThreadSettings, TurnId,
};
use kratos_store::{ContinuationNotSendable, Enqueued, QueuePlace, StoreError, ThreadWrite};
use uuid::Uuid;

use super::{Continued, MAX_PENDING_MESSAGES, ProviderError, Sent};
use crate::store_thread::StoreThread;

const CONTINUATION_TEXT: &str = "Continue the task you were working on. You stopped earlier because the usage limit was reached.";

pub(crate) trait QueueHost {
    const RETRY_NOT_ALLOWED: &'static str;

    fn store(&self) -> &StoreThread;
    async fn prepare_thread(&mut self, thread_id: &ThreadId) -> Result<(), ProviderError>;
    async fn write<T, F>(&mut self, thread_id: &ThreadId, job: F) -> Result<T, ProviderError>
    where
        F: FnOnce(&mut ThreadWrite<'_>) -> Result<T, StoreError> + Send + 'static,
        T: Send + 'static;

    async fn message(
        &self,
        thread_id: &ThreadId,
        message_id: &MessageId,
    ) -> Result<Message, ProviderError> {
        lookup_message(self.store(), thread_id, message_id).await
    }

    async fn set_message_status(
        &mut self,
        thread_id: &ThreadId,
        message_id: &MessageId,
        status: MessageStatus,
    ) -> Result<Message, ProviderError> {
        let message_id = message_id.clone();
        self.write(thread_id, move |write| {
            write.set_message_status(&message_id, status)
        })
        .await
    }

    async fn pause_unavailable_if_waiting(&mut self, thread_id: &ThreadId, error: String)
    where
        Self: Sized,
    {
        pause_unavailable_if_waiting(self, thread_id, error).await;
    }
}

pub(crate) async fn next_ready_message(
    store: &StoreThread,
    thread_id: &ThreadId,
) -> Option<(Message, Place)> {
    let thread_id = thread_id.clone();
    let next = store
        .call(move |store| {
            let thread = store.provider_thread(&thread_id)?;
            let first = store.pending_messages(&thread_id)?.into_iter().next();
            let pause_reason = thread.lifecycle.pause_reason().cloned();
            Ok::<_, StoreError>((pause_reason, thread.place, first))
        })
        .await;
    match next {
        Ok((None, place, Some(next))) if next.status == MessageStatus::Queued => {
            Some((next, place))
        }
        _ => None,
    }
}

pub(crate) fn check_report_format(settings: &ThreadSettings) -> Result<(), ProviderError> {
    settings
        .validate_report_format()
        .map_err(|error| ProviderError::Unsupported(error.to_string()))
}

pub(crate) fn report_format_pause_message(error: &impl std::fmt::Display) -> String {
    format!("{error}. Replace or clear the report format, then resume the thread.")
}

pub(crate) fn lowered_settings(
    settings: &ThreadSettings,
    origin: &MessageOrigin,
) -> Option<ThreadSettings> {
    origin
        .limit()
        .map(|limit| settings.limited_to(limit))
        .filter(|lowered| lowered != settings)
}

pub(crate) async fn begin_submission<H: QueueHost>(
    host: &mut H,
    thread_id: &ThreadId,
    message_id: MessageId,
    lowered: Option<ThreadSettings>,
) -> Result<(), ProviderError> {
    host.write(thread_id, move |write| {
        write.set_message_status(&message_id, MessageStatus::Submitting)?;
        lowered.map_or(Ok(()), |settings| write.set_settings(settings))
    })
    .await
}

pub(crate) fn check_steerable(message: &Message) -> Result<(), ProviderError> {
    if message.status != MessageStatus::Queued {
        return Err(ProviderError::Conflict(format!(
            "Only a queued message can steer the turn; message {} is not queued",
            message.id
        )));
    }
    if message.origin.limit().is_some() {
        return Err(ProviderError::Conflict(
            "A message from another thread runs in a turn of its own, with no more than that thread's permission".into(),
        ));
    }
    Ok(())
}

pub(crate) async fn check_discardable<H: QueueHost>(
    host: &mut H,
    thread_id: &ThreadId,
    message_id: &MessageId,
    is_busy: impl FnOnce(&H) -> bool,
) -> Result<(), ProviderError> {
    host.prepare_thread(thread_id).await?;
    let message = host.message(thread_id, message_id).await?;
    if !matches!(message.status, MessageStatus::Unknown { .. }) {
        return Err(ProviderError::Conflict(
            "Only a message whose delivery is uncertain can be discarded".into(),
        ));
    }
    if is_busy(host) {
        return Err(ProviderError::Conflict(
            "Stop the turn before discarding a message".into(),
        ));
    }
    Ok(())
}

pub(crate) async fn send<H: QueueHost>(
    host: &mut H,
    thread_id: &ThreadId,
    message_id: MessageId,
    input: Vec<MessageInput>,
    origin: MessageOrigin,
) -> Result<Sent, ProviderError> {
    host.prepare_thread(thread_id).await?;
    let enqueued = host
        .write(thread_id, move |write| {
            write.enqueue_message(
                &message_id,
                input,
                origin,
                QueuePlace::Back,
                MAX_PENDING_MESSAGES,
            )
        })
        .await?;
    Ok(match enqueued {
        Enqueued::Added(message) => Sent::Queued(message),
        Enqueued::Existing(message) => Sent::Existing(message),
        Enqueued::Full { pending } => Sent::Full { pending },
    })
}

pub(crate) async fn remove<H: QueueHost>(
    host: &mut H,
    thread_id: &ThreadId,
    message_id: MessageId,
) -> Result<Message, ProviderError> {
    host.prepare_thread(thread_id).await?;
    let message = lookup_message(host.store(), thread_id, &message_id).await?;
    if !matches!(
        message.status,
        MessageStatus::Queued | MessageStatus::Draft | MessageStatus::Failed { .. }
    ) {
        return Err(ProviderError::Conflict(
            "Only a queued, draft, or failed message can be removed".into(),
        ));
    }
    host.write(thread_id, move |write| {
        let removed = write.set_message_status(&message_id, MessageStatus::Cancelled)?;
        resume_when_settled(write)?;
        Ok(removed)
    })
    .await
}

pub(crate) async fn retry<H: QueueHost>(
    host: &mut H,
    thread_id: &ThreadId,
    message_id: MessageId,
) -> Result<Message, ProviderError> {
    host.prepare_thread(thread_id).await?;
    let message = lookup_message(host.store(), thread_id, &message_id).await?;
    if !matches!(
        message.status,
        MessageStatus::Draft | MessageStatus::Failed { .. }
    ) {
        return Err(ProviderError::Conflict(H::RETRY_NOT_ALLOWED.into()));
    }
    host.write(thread_id, move |write| send_again(write, &message))
        .await?
        .map_err(ProviderError::Conflict)
}

pub(crate) async fn resume<H: QueueHost>(
    host: &mut H,
    thread_id: &ThreadId,
) -> Result<(), ProviderError> {
    host.prepare_thread(thread_id).await?;
    let resumed = host.write(thread_id, resume_queue).await?;
    resumed.map_err(ProviderError::Conflict)
}

pub(crate) async fn continue_thread<H: QueueHost>(
    host: &mut H,
    thread_id: &ThreadId,
    continuation_id: ContinuationId,
) -> Result<Continued, ProviderError> {
    host.prepare_thread(thread_id).await?;
    host.write(thread_id, move |write| {
        continue_write(write, continuation_id)
    })
    .await
}

pub(crate) async fn lookup_message(
    store: &StoreThread,
    thread_id: &ThreadId,
    message_id: &MessageId,
) -> Result<Message, ProviderError> {
    let (thread, lookup) = (thread_id.clone(), message_id.clone());
    store
        .call(move |store| store.message(&thread, &lookup))
        .await?
        .ok_or_else(|| ProviderError::UnknownMessage(message_id.clone()))
}

pub(crate) async fn pause_unavailable_if_waiting<H: QueueHost>(
    host: &mut H,
    thread_id: &ThreadId,
    error: String,
) {
    let _ = host
        .write(thread_id, move |write| {
            if write.provider_thread()?.lifecycle.pause_reason().is_none() {
                pause_if_waiting(write, PauseReason::Unavailable { error })?;
            }
            Ok(())
        })
        .await;
}

pub(crate) async fn settle_discard<H: QueueHost>(
    host: &mut H,
    thread_id: &ThreadId,
    message_id: MessageId,
    found: Option<TurnId>,
) -> Result<Message, ProviderError> {
    host.write(thread_id, move |write| {
        let status = match found {
            Some(turn_id) => MessageStatus::Accepted { turn_id },
            None => MessageStatus::Cancelled,
        };
        let settled = write.set_message_status(&message_id, status)?;
        resume_when_settled(write)?;
        Ok(settled)
    })
    .await
}

pub(crate) fn holds_queue(status: &MessageStatus) -> bool {
    matches!(
        status,
        MessageStatus::Failed { .. } | MessageStatus::Unknown { .. }
    )
}

pub(crate) fn settling_action(message: &Message) -> Option<String> {
    let message_id = &message.id;
    match message.status {
        MessageStatus::Submitting => {
            Some(format!("Wait for message {message_id} to finish sending"))
        }
        MessageStatus::Failed { .. } => Some(format!("Retry or remove message {message_id}")),
        MessageStatus::Unknown { .. } => Some(format!("Discard message {message_id}")),
        MessageStatus::Queued
        | MessageStatus::Draft
        | MessageStatus::Accepted { .. }
        | MessageStatus::Cancelled => None,
    }
}

pub(crate) fn held_message(write: &ThreadWrite<'_>) -> Result<Option<Message>, StoreError> {
    Ok(write
        .pending_messages()?
        .into_iter()
        .find(|message| holds_queue(&message.status)))
}

pub(crate) fn pause_if_waiting(
    write: &mut ThreadWrite<'_>,
    reason: PauseReason,
) -> Result<(), StoreError> {
    if !write.pending_messages()?.is_empty() {
        write.pause(reason)?;
    }
    Ok(())
}

pub(crate) fn mark_refused(
    write: &mut ThreadWrite<'_>,
    message_id: MessageId,
    error: String,
) -> Result<(), StoreError> {
    write.set_message_status(
        &message_id,
        MessageStatus::Failed {
            error: error.clone(),
        },
    )?;
    write.pause(PauseReason::Refused { message_id, error })?;
    Ok(())
}

pub(crate) fn mark_uncertain(
    write: &mut ThreadWrite<'_>,
    message_id: MessageId,
    error: String,
) -> Result<(), StoreError> {
    write.set_message_status(
        &message_id,
        MessageStatus::Unknown {
            error: error.clone(),
        },
    )?;
    write.pause(PauseReason::DeliveryUncertain { message_id, error })?;
    Ok(())
}

pub(crate) fn send_again(
    write: &mut ThreadWrite<'_>,
    message: &Message,
) -> Result<Result<Message, String>, StoreError> {
    let queued = if message.status == MessageStatus::Draft {
        let Some(queued) = write.send_draft(&message.id, MAX_PENDING_MESSAGES)? else {
            return Ok(Err(format!(
                "The thread's queue is full with {MAX_PENDING_MESSAGES} messages: remove one, then send the draft"
            )));
        };
        queued
    } else {
        write.set_message_status(&message.id, MessageStatus::Queued)?
    };
    resume_when_settled(write)?;
    Ok(Ok(queued))
}

pub(crate) fn resume_when_settled(write: &mut ThreadWrite<'_>) -> Result<(), StoreError> {
    let held = held_message(write)?.is_some();
    let paused_by_message = matches!(
        write.provider_thread()?.lifecycle.pause_reason(),
        Some(PauseReason::Refused { .. } | PauseReason::DeliveryUncertain { .. })
    );
    if paused_by_message && !held {
        write.resume()?;
    }
    Ok(())
}

pub(crate) fn settle_from_history(
    write: &mut ThreadWrite<'_>,
    found: Vec<(MessageId, TurnId)>,
) -> Result<(), StoreError> {
    for (message_id, turn_id) in found {
        write.set_message_status(&message_id, MessageStatus::Accepted { turn_id })?;
    }
    if !matches!(
        write.provider_thread()?.lifecycle.pause_reason(),
        Some(PauseReason::DeliveryUncertain { .. })
    ) {
        return Ok(());
    }
    let pending = write.pending_messages()?;
    if pending.iter().any(|message| holds_queue(&message.status)) {
        return Ok(());
    }
    if pending.is_empty() {
        write.resume().map(drop)
    } else {
        write.pause(PauseReason::Interrupted).map(drop)
    }
}

pub(crate) fn resume_queue(write: &mut ThreadWrite<'_>) -> Result<Result<(), String>, StoreError> {
    let refusal = write.pending_messages()?.iter().find_map(settling_action);
    if let Some(refusal) = refusal {
        return Ok(Err(format!("{refusal} before resuming")));
    }
    if let Some(open) = write.open_continuation()? {
        write.update_continuation(
            &open.id,
            open.resets_at,
            ContinuationState::Cancelled {
                reason: "The user resumed the thread".into(),
            },
        )?;
    }
    write.resume()?;
    Ok(Ok(()))
}

fn blocked_by_pending(pending: &[Message]) -> Option<Continued> {
    if let Some(action) = pending
        .iter()
        .find(|message| holds_queue(&message.status))
        .and_then(settling_action)
    {
        return Some(Continued::NeedsUser(action));
    }
    pending
        .iter()
        .find_map(settling_action)
        .map(Continued::NotYet)
}

pub(crate) fn continue_write(
    write: &mut ThreadWrite<'_>,
    continuation_id: ContinuationId,
) -> Result<Continued, StoreError> {
    let pending = write.pending_messages()?;
    if let Some(blocked) = blocked_by_pending(&pending) {
        return Ok(blocked);
    }
    let sent = send_continuation_message(write, &continuation_id)?;
    Ok(match sent {
        Ok(Enqueued::Full { pending }) => Continued::NeedsUser(format!(
            "The thread's queue is full with {pending} messages: remove one, then let Kratos continue"
        )),
        Ok(_) => {
            write.resume()?;
            Continued::Queued
        }
        Err(ContinuationNotSendable::NotScheduled) => Continued::NotOpen,
        Err(ContinuationNotSendable::TurnRunning) => {
            Continued::NotYet("A turn is running in the thread".to_owned())
        }
    })
}

fn send_continuation_message(
    write: &mut ThreadWrite<'_>,
    continuation_id: &ContinuationId,
) -> Result<Result<Enqueued, ContinuationNotSendable>, StoreError> {
    let message_id = MessageId::new(Uuid::new_v4().to_string());
    let input = vec![MessageInput::Text {
        text: RequiredText::new(CONTINUATION_TEXT).expect("the continuation text is not blank"),
    }];
    write.send_continuation(continuation_id, &message_id, input, MAX_PENDING_MESSAGES)
}
