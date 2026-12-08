//! The queue rules every provider shares. Each is one step of a write to a thread's records:
//! which message holds the queue, what pauses it, and what lets it run again.

use kratos_protocol::{
    ContinuationId, ContinuationState, Message, MessageId, MessageInput, MessageStatus,
    PauseReason, RequiredText, TurnId,
};
use kratos_store::{ContinuationNotSendable, Enqueued, StoreError, ThreadWrite};
use uuid::Uuid;

use super::{Continued, MAX_PENDING_MESSAGES};

/// The text of the message Kratos sends to carry on a turn that stopped at a usage limit.
const CONTINUATION_TEXT: &str = "Continue the task you were working on. You stopped earlier because the usage limit was reached.";

/// Whether a message holds the queue until the user settles it: the provider refused it, or its delivery
/// is uncertain.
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

/// Marks a message the provider refused before acting on it, and pauses the queue on it until the user
/// retries or removes it.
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

/// Marks a message whose delivery is uncertain, and pauses the queue on it until the provider's history or
/// the user settles it.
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

/// Records each found message as accepted by its turn, then lifts a delivery pause once nothing
/// uncertain is left, or turns it into an interrupted pause while messages wait.
pub(crate) fn settle_from_history(
    write: &mut ThreadWrite<'_>,
    found: Vec<(kratos_protocol::MessageId, TurnId)>,
) -> Result<(), StoreError> {
    for (message_id, turn_id) in found {
        write.set_message_status(&message_id, MessageStatus::Accepted { turn_id })?;
    }
    let pending = write.pending_messages()?;
    let held = pending.iter().any(|message| holds_queue(&message.status));
    // Only a delivery pause lifts here; resume_when_settled also lifts a refusal's.
    let paused_for_delivery = matches!(
        write.provider_thread()?.lifecycle.pause_reason(),
        Some(PauseReason::DeliveryUncertain { .. })
    );
    match (paused_for_delivery && !held, pending.is_empty()) {
        (false, _) => {}
        (true, true) => {
            write.resume()?;
        }
        (true, false) => {
            write.pause(PauseReason::Interrupted)?;
        }
    }
    Ok(())
}

/// Lets a paused queue run again, in the caller's write. Refused with the action the user must
/// take while a message is still being sent, which the user can only wait out, and while a message
/// holds the queue, because only the user may settle it. An open continuation is cancelled:
/// the user took over.
pub(crate) fn resume_queue(write: &mut ThreadWrite<'_>) -> Result<Result<(), String>, StoreError> {
    // Unlike held_message, a message still being sent refuses the resume too.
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

/// The write that queues a continuation's message ahead of the waiting ones, marks the
/// continuation sent, and lets the queue run, in one write. A continuation that is no longer
/// scheduled sends nothing. One that would run past a message still being sent, or that finds a
/// turn running, is not sent yet. One that would run past a message waiting on the user, or that
/// finds the queue full, goes back to the user. Retrying with the same `continuation_id`
/// queues nothing twice, because the store keeps one message per continuation.
pub(crate) fn continuation_write(
    continuation_id: ContinuationId,
) -> impl FnOnce(&mut ThreadWrite<'_>) -> Result<Continued, StoreError> + Send + 'static {
    let message_id = MessageId::new(Uuid::new_v4().to_string());
    let input = vec![MessageInput::Text {
        text: RequiredText::new(CONTINUATION_TEXT).expect("the continuation text is not blank"),
    }];
    move |write| {
        let pending = write.pending_messages()?;
        let mut held = pending
            .iter()
            .filter(|message| holds_queue(&message.status));
        if let Some(action) = held.find_map(settling_action) {
            return Ok(Continued::NeedsUser(action));
        }
        if let Some(action) = pending.iter().find_map(settling_action) {
            return Ok(Continued::NotYet(action));
        }
        let sent =
            write.send_continuation(&continuation_id, &message_id, input, MAX_PENDING_MESSAGES)?;
        Ok(match sent {
            Ok(Enqueued::Added(_) | Enqueued::Existing(_)) => {
                write.resume()?;
                Continued::Queued
            }
            Ok(Enqueued::Full { pending }) => Continued::NeedsUser(format!(
                "The thread's queue is full with {pending} messages: remove one, then let Kratos continue"
            )),
            Err(ContinuationNotSendable::NotScheduled) => Continued::NotOpen,
            Err(ContinuationNotSendable::TurnRunning) => {
                Continued::NotYet("A turn is running in the thread".to_owned())
            }
        })
    }
}
