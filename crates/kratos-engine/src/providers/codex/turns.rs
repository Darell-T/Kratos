//! A thread's turns: when the next queued message starts, how a queued message steers the running
//! turn, how a start or steer whose answer was lost is settled, how a turn is stopped, and how it
//! ends.

use std::time::Duration;

use kratos_codex_client::{Codex, RequestError, methods, rejected_before_execution, types};
use kratos_protocol::{
    Message, MessageId, MessageStatus, PauseReason, Place, ThreadEventBody, ThreadId,
    ThreadSettings, TurnId, TurnOutcome,
};
use kratos_store::{StoreError, ThreadWrite};
use serde_json::json;

use super::actor::{Actor, Done, Reply};
use super::approvals::settle_closed;
use super::profiles::Profile;
use super::servers::{CloseReason, ServerKey};
use super::threads::{StopRequest, ThreadState, TurnState, TurnWork, answer_stopped};
use super::{ProviderError, policy, wire};
use crate::providers::worktree_gone;
use crate::providers::{queue, report_item};

/// How long `turn/interrupt` may take to answer.
const INTERRUPT_TIMEOUT: Duration = Duration::from_secs(5);

/// What follows a turn's end for the messages queued behind it.
pub(super) enum After {
    Continue,
    /// Pause when messages wait, so none starts after a turn that did not finish cleanly.
    PauseIfWaiting(PauseReason),
    /// Pause whatever waits, because something other than the queue decides what comes next.
    Pause(PauseReason),
}

impl After {
    fn record(self, write: &mut ThreadWrite<'_>) -> Result<(), StoreError> {
        match self {
            After::Continue => Ok(()),
            After::PauseIfWaiting(reason) => queue::pause_if_waiting(write, reason),
            After::Pause(reason) => write.pause(reason).map(drop),
        }
    }
}

/// The request whose answer was lost: a start or a steer.
pub(super) enum Delivery {
    Start,
    Steer,
}

/// A `turn/start` sent for a message. Its answer changes nothing unless the message is still the
/// one the thread is starting.
pub(super) struct StartRequest {
    pub(super) thread_id: ThreadId,
    pub(super) message_id: MessageId,
    pub(super) params: Box<types::TurnStartParams>,
    pub(super) attempt: StartTry,
}

/// Codex may refuse a start before running it. The actor then sends it once more, on the
/// `Last` try.
#[derive(Clone, Copy, Debug)]
pub(super) enum StartTry {
    First,
    Last,
}

/// The users who asked Codex to stop a turn. They hear whether Codex stopped it, and may ask
/// again.
pub(super) struct StopWaiters(pub(super) Vec<Reply<()>>);

impl StopWaiters {
    pub(super) fn tell(self, result: impl Fn() -> Result<(), ProviderError>) {
        for waiter in self.0 {
            let _ = waiter.send(result());
        }
    }
}

impl Actor {
    /// Starts the thread's next queued message when nothing holds the queue: the turn before it is
    /// confirmed finished, no steer is out, the queue is not paused, and Codex has the thread
    /// loaded. Safe to call at any time; it does nothing otherwise.
    pub(super) async fn dispatch(&mut self, thread_id: &ThreadId) {
        if self.threads.get(thread_id).is_none_or(ThreadState::is_busy) {
            return;
        }
        let Some((next, place)) = self.next_to_start(thread_id).await else {
            return;
        };
        if let Some(error) = worktree_gone(&self.store, &place).await {
            self.pause_unavailable_if_waiting(thread_id, error).await;
            return;
        }
        if let Err(error) = self.threads[thread_id].settings.validate_report_format() {
            self.pause_unavailable_if_waiting(
                thread_id,
                format!("{error}. Replace or clear the report format, then resume the thread."),
            )
            .await;
            return;
        }
        let native_id = match self.attached(thread_id, next.origin.limit()).await {
            Ok(Some(native_id)) => native_id,
            // Loading; the load's completion dispatches again.
            Ok(None) => return,
            Err(error) => {
                let error = error.to_string();
                self.pause_unavailable_if_waiting(thread_id, error).await;
                return;
            }
        };
        if self.fork_for_access(thread_id, next.origin.limit()) {
            return;
        }
        self.start_turn(thread_id, native_id, next).await;
    }

    /// The thread's first waiting message when it may start: the queue is not paused, and the
    /// message is queued. A failed or uncertain message holds the queue until the user settles it.
    async fn next_to_start(&self, thread_id: &ThreadId) -> Option<(Message, Place)> {
        let thread_id = thread_id.clone();
        let next = self
            .store
            .call(move |store| {
                let thread = store.provider_thread(&thread_id)?;
                let first = store.pending_messages(&thread_id)?.into_iter().next();
                let pause_reason = thread.lifecycle.pause_reason().cloned();
                Ok::<_, kratos_store::StoreError>((pause_reason, thread.place, first))
            })
            .await;
        match next {
            Ok((None, place, Some(next))) if next.status == MessageStatus::Queued => {
                Some((next, place))
            }
            _ => None,
        }
    }

    async fn start_turn(&mut self, thread_id: &ThreadId, native_id: String, message: Message) {
        let Some((codex, _)) = self
            .connection(&ServerKey::Thread(thread_id.clone()))
            .ok()
            .flatten()
        else {
            return;
        };
        let message_id = message.id.clone();
        let settings = &self.threads[thread_id].settings;
        let lowered = message
            .origin
            .limit()
            .map(|limit| settings.limited_to(limit))
            .filter(|lowered| lowered != settings);
        let recorded = self
            .write(thread_id, {
                let (message_id, lowered) = (message_id.clone(), lowered.clone());
                move |write| {
                    write.set_message_status(&message_id, MessageStatus::Submitting)?;
                    lowered.map_or(Ok(()), |settings| write.set_settings(settings))
                }
            })
            .await;
        if recorded.is_err() {
            return;
        }
        let Some(thread) = self.threads.get_mut(thread_id) else {
            return;
        };
        if let Some(lowered) = lowered {
            thread.settings = lowered;
        }
        thread.turn_settings = Some(thread.settings.clone());
        let mut params = turn_start_params(native_id, &message, thread.model(), &thread.settings);
        params.runtime_workspace_roots = Some(vec![types::AbsolutePathBuf(thread.folder.clone())]);
        let access = thread.settings.access();
        let Some(attached) = thread.attached_mut() else {
            return;
        };
        attached.access = access;
        attached.file_items.clear();
        attached.turn = TurnState::starting(message_id.clone());
        let request = StartRequest {
            thread_id: thread_id.clone(),
            message_id,
            params: Box::new(params),
            attempt: StartTry::First,
        };
        self.request_start(codex, request);
    }

    fn request_start(&self, codex: Codex, request: StartRequest) {
        self.spawn(&ServerKey::Thread(request.thread_id.clone()), async move {
            let result = codex
                .request::<methods::TurnStart>(&request.params)
                .await
                .map(|started| Box::new(started.turn));
            Done::StartAnswered { request, result }
        });
    }

    pub(super) async fn on_start_answered(
        &mut self,
        request: StartRequest,
        result: Result<Box<types::Turn>, RequestError>,
    ) {
        let (thread_id, message_id) = (request.thread_id.clone(), request.message_id.clone());
        if !self.is_starting(&thread_id, &message_id) {
            return;
        }
        if self.may_retry_start(&request, &result)
            && let Some(codex) = self.servers.codex(&ServerKey::Thread(thread_id.clone()))
        {
            let request = StartRequest {
                attempt: StartTry::Last,
                ..request
            };
            self.request_start(codex, request);
            return;
        }
        match result {
            // A Stop asked for meanwhile interrupts the turn once it is accepted.
            Ok(turn) => self.accept_start(&thread_id, &message_id, *turn).await,
            Err(RequestError::Rpc { code, message }) if rejected_before_execution(code) => {
                self.refuse_start(&thread_id, &message_id, message).await;
            }
            Err(error) => {
                self.check_delivery(&thread_id, &message_id, Delivery::Start, error.to_string());
            }
        }
    }

    /// A refused start is sent once more only when the refusal proves the first try never ran,
    /// the same message is still the one starting, and the user has not asked to stop it.
    fn may_retry_start(
        &self,
        request: &StartRequest,
        result: &Result<Box<types::Turn>, RequestError>,
    ) -> bool {
        let never_ran = matches!(
            result,
            Err(RequestError::Rpc { code, .. }) if rejected_before_execution(*code)
        );
        let still_wanted = matches!(
            self.turn_of(&request.thread_id),
            Some(TurnState::Starting { message_id, work, .. })
                if *message_id == request.message_id && !work.is_stop_requested()
        );
        never_ran && still_wanted && matches!(request.attempt, StartTry::First)
    }

    /// Whether `message_id` is the message the thread is starting a turn for. A `turn/start`
    /// answer or history check for any other message belongs to a start that already ended.
    fn is_starting(&self, thread_id: &ThreadId, message_id: &MessageId) -> bool {
        matches!(
            self.turn_of(thread_id),
            Some(TurnState::Starting { message_id: starting, .. }) if starting == message_id
        )
    }

    /// Whether `message_id` is being steered into the thread's current session. A `turn/steer`
    /// answer or history check for any other message belongs to a steer already settled, by its
    /// own answer or by Codex letting go of the thread.
    fn is_steering(&self, thread_id: &ThreadId, message_id: &MessageId) -> bool {
        self.threads
            .get(thread_id)
            .and_then(ThreadState::attached)
            .is_some_and(|attached| attached.steering.contains(message_id))
    }

    fn turn_of(&self, thread_id: &ThreadId) -> Option<&TurnState> {
        self.threads
            .get(thread_id)
            .and_then(ThreadState::attached)
            .map(|attached| &attached.turn)
    }

    /// Codex refused the message before acting on it. It may be sent again, by the user.
    async fn refuse_start(&mut self, thread_id: &ThreadId, message_id: &MessageId, error: String) {
        self.end_start(thread_id);
        let message_id = message_id.clone();
        let _ = self
            .write(thread_id, move |write| {
                queue::mark_refused(write, message_id, error)
            })
            .await;
    }

    pub(super) async fn steer(
        &mut self,
        thread_id: &ThreadId,
        message_id: MessageId,
    ) -> Result<Message, ProviderError> {
        self.load(thread_id).await?;
        let claimed = self
            .threads
            .get_mut(thread_id)
            .and_then(ThreadState::attached_mut)
            .and_then(|attached| {
                let turn_id = attached.steerable_turn()?.clone();
                let newly_claimed = attached.steering.insert(message_id.clone());
                Some((turn_id, attached.native_id.clone(), newly_claimed))
            });
        let Some((turn_id, native_id, newly_claimed)) = claimed else {
            return Err(ProviderError::Conflict(
                "Only a running turn can be steered".into(),
            ));
        };
        let (message, codex, submitting) = match self.submit_steer(thread_id, &message_id).await {
            Ok(submitted) => submitted,
            Err(error) => {
                if newly_claimed {
                    self.end_steer(thread_id, &message_id);
                }
                return Err(error);
            }
        };
        let params = types::TurnSteerParams {
            additional_context: None,
            client_user_message_id: Some(message_id.as_str().to_owned()),
            expected_turn_id: turn_id.as_str().to_owned(),
            input: wire::user_input(&message),
            responsesapi_client_metadata: None,
            thread_id: native_id,
        };
        let thread_id = thread_id.clone();
        self.spawn(&ServerKey::Thread(thread_id.clone()), async move {
            let result = codex
                .request::<methods::TurnSteer>(&params)
                .await
                .map(|_| ());
            Done::Steered {
                thread_id,
                message_id,
                result,
            }
        });
        Ok(submitting)
    }

    /// Records `message_id` as submitting once it may steer the turn. Returns the message, the
    /// server to send it to, and the message as recorded.
    async fn submit_steer(
        &mut self,
        thread_id: &ThreadId,
        message_id: &MessageId,
    ) -> Result<(Message, Codex, Message), ProviderError> {
        let message = self.message(thread_id, message_id).await?;
        if message.status != MessageStatus::Queued {
            return Err(ProviderError::Conflict(format!(
                "Only a queued message can steer the turn; message {message_id} is not queued"
            )));
        }
        if message.origin.limit().is_some() {
            return Err(ProviderError::Conflict(
                "A message from another thread runs in a turn of its own, with no more than that thread's permission".into(),
            ));
        }
        let (codex, _) = self
            .connection(&ServerKey::Thread(thread_id.clone()))?
            .ok_or_else(|| ProviderError::Unavailable("Codex is starting".into()))?;
        let submitting = self
            .set_message_status(thread_id, message_id, MessageStatus::Submitting)
            .await?;
        Ok((message, codex, submitting))
    }

    pub(super) async fn on_steered(
        &mut self,
        thread_id: ThreadId,
        message_id: MessageId,
        result: Result<(), RequestError>,
    ) {
        if !self.is_steering(&thread_id, &message_id) {
            return;
        }
        let turn_id = self
            .turn_of(&thread_id)
            .and_then(|turn| turn.running_id().cloned());
        let status = match (result, turn_id) {
            (Ok(()), Some(turn_id)) => MessageStatus::Accepted { turn_id },
            (Err(RequestError::Rpc { code, .. }), _)
                if kratos_codex_client::rejected_before_execution(code) =>
            {
                // Refused before it ran: the message goes back to the queue.
                MessageStatus::Queued
            }
            (result, _) => {
                let error = result.err().map_or_else(
                    || "The turn ended before Codex confirmed the steer".to_owned(),
                    |error| error.to_string(),
                );
                // The message stays in `steering` until the history check settles it.
                self.check_delivery(&thread_id, &message_id, Delivery::Steer, error);
                return;
            }
        };
        let _ = self
            .set_message_status(&thread_id, &message_id, status)
            .await;
        self.end_steer(&thread_id, &message_id);
        self.dispatch(&thread_id).await;
    }

    /// The answer to `turn/start` or `turn/steer` was lost, so Codex may or may not have taken the
    /// message. Codex's history says which; the message is never sent again to find out.
    pub(super) fn check_delivery(
        &self,
        thread_id: &ThreadId,
        message_id: &MessageId,
        delivery: Delivery,
        error: String,
    ) {
        let (thread_id, message_id) = (thread_id.clone(), message_id.clone());
        let codex = self.servers.codex(&ServerKey::Thread(thread_id.clone()));
        let native_id = self
            .threads
            .get(&thread_id)
            .and_then(|thread| thread.native_id().map(str::to_owned));
        self.spawn(&ServerKey::Thread(thread_id.clone()), async move {
            let found = match (codex, native_id) {
                (Some(codex), Some(native_id)) => read_history(&codex, &native_id)
                    .await
                    .ok()
                    .and_then(|thread| {
                        wire::turn_with_message(&thread.turns, message_id.as_str())
                            .cloned()
                            .map(Box::new)
                    }),
                _ => None,
            };
            Done::DeliveryChecked {
                thread_id,
                message_id,
                delivery,
                error,
                found,
            }
        });
    }

    pub(super) async fn on_delivery_checked(
        &mut self,
        thread_id: ThreadId,
        message_id: MessageId,
        delivery: Delivery,
        error: String,
        found: Option<Box<types::Turn>>,
    ) {
        match delivery {
            Delivery::Start if !self.is_starting(&thread_id, &message_id) => {}
            Delivery::Start => match found {
                Some(turn) => self.accept_start(&thread_id, &message_id, *turn).await,
                None => {
                    self.end_start(&thread_id);
                    self.record_uncertain(&thread_id, message_id, error).await;
                }
            },
            Delivery::Steer if !self.is_steering(&thread_id, &message_id) => {}
            Delivery::Steer => {
                self.end_steer(&thread_id, &message_id);
                match found {
                    Some(turn) => {
                        let turn_id = TurnId::new(turn.id);
                        let _ = self
                            .write(&thread_id, move |write| {
                                write.set_message_status(
                                    &message_id,
                                    MessageStatus::Accepted { turn_id },
                                )
                            })
                            .await;
                    }
                    None => self.record_uncertain(&thread_id, message_id, error).await,
                }
                self.dispatch(&thread_id).await;
            }
        }
    }

    fn end_steer(&mut self, thread_id: &ThreadId, message_id: &MessageId) {
        if let Some(attached) = self
            .threads
            .get_mut(thread_id)
            .and_then(ThreadState::attached_mut)
        {
            attached.steering.remove(message_id);
        }
    }

    async fn record_uncertain(
        &mut self,
        thread_id: &ThreadId,
        message_id: MessageId,
        error: String,
    ) {
        let _ = self
            .write(thread_id, move |write| {
                queue::mark_uncertain(write, message_id, error)
            })
            .await;
    }

    /// Codex took the message into `turn`. A turn already finished, by the time its id was known,
    /// ends here too. Until the acceptance is recorded the turn stays starting, so a failed write
    /// leaves Codex's exit to settle the message as uncertain and answer the stops.
    async fn accept_start(
        &mut self,
        thread_id: &ThreadId,
        message_id: &MessageId,
        turn: types::Turn,
    ) {
        let turn_id = TurnId::new(turn.id.clone());
        let recorded = self
            .write(thread_id, {
                let (message_id, turn_id) = (message_id.clone(), turn_id.clone());
                move |write| {
                    write.set_message_status(
                        &message_id,
                        MessageStatus::Accepted {
                            turn_id: turn_id.clone(),
                        },
                    )?;
                    write.start_turn(turn_id, kratos_protocol::TurnOrigin::Messages)
                }
            })
            .await;
        if recorded.is_err() {
            return;
        }
        let Some((mut completed_before_answer, stop_waiters)) = self
            .threads
            .get_mut(thread_id)
            .and_then(ThreadState::attached_mut)
            .and_then(|attached| attached.turn.begin_running(turn_id))
        else {
            return;
        };
        let finished = completed_before_answer
            .remove(&turn.id)
            .or_else(|| wire::turn_outcome(&turn).is_some().then_some(turn));
        if let Some(finished) = finished {
            answer_stopped(stop_waiters);
            self.finish_turn(thread_id, finished).await;
            return;
        }
        if !stop_waiters.is_empty() {
            self.interrupt(thread_id, StopWaiters(stop_waiters));
        }
    }

    /// Leaves the starting state. No turn runs, so any stop that waited for the start succeeded,
    /// and the requests Codex sent during the start wait outside any turn.
    pub(super) fn end_start(&mut self, thread_id: &ThreadId) {
        let Some(thread) = self.threads.get_mut(thread_id) else {
            return;
        };
        if let Some(attached) = thread.attached_mut() {
            let (stop_waiters, requests) = attached.turn.end_start();
            answer_stopped(stop_waiters);
            thread.requests_outside_turn.append(requests);
        }
    }

    /// Codex reported `turn` finished. A completion that arrives before the start's answer waits
    /// for it; one for a turn not running, such as one already recorded, changes nothing.
    pub(super) async fn finish_turn(&mut self, thread_id: &ThreadId, turn: types::Turn) {
        let Some(attached) = self
            .threads
            .get_mut(thread_id)
            .and_then(ThreadState::attached_mut)
        else {
            return;
        };
        if let TurnState::Starting {
            completed_before_answer,
            ..
        } = &mut attached.turn
        {
            completed_before_answer.insert(turn.id.clone(), turn);
            return;
        }
        let Some((turn_id, work)) = attached.turn.end_running(&turn.id) else {
            return;
        };
        let stopped = work.is_stop_requested();
        let outcome = if stopped {
            TurnOutcome::Interrupted
        } else {
            wire::turn_outcome(&turn).unwrap_or(TurnOutcome::Failed {
                error: "Codex reported the turn finished while still in progress".to_owned(),
            })
        };
        // Whether the turn stopped because the account ran out of its included usage.
        let at_limit = !stopped
            && matches!(
                turn.error
                    .as_ref()
                    .and_then(|error| error.codex_error_info.as_ref()),
                Some(types::CodexErrorInfo::UsageLimitExceeded)
            );
        let after = match &outcome {
            _ if at_limit => After::Pause(PauseReason::UsageLimit {
                turn_id: turn_id.clone(),
                resets_at: None,
            }),
            TurnOutcome::Failed { error } => After::PauseIfWaiting(PauseReason::TurnFailed {
                turn_id: turn_id.clone(),
                error: error.clone(),
            }),
            TurnOutcome::Completed | TurnOutcome::Interrupted => After::Continue,
        };
        if self
            .record_turn_end(thread_id, turn_id.clone(), outcome, work, after)
            .await
            .is_err()
        {
            return;
        }
        if at_limit {
            crate::usage::LimitStop {
                thread_id: thread_id.clone(),
                turn_id,
                provider: kratos_protocol::Provider::Codex,
            }
            .report(&self.limit_stops);
        }
        self.dispatch(thread_id).await;
    }

    /// Records how a turn ended and closes what waited on it, then pauses the queue as `after`
    /// says. The waiting requests close only once that is recorded; a write that fails leaves the
    /// turn's end, and the requests, for Codex's exit to settle.
    pub(super) async fn record_turn_end(
        &mut self,
        thread_id: &ThreadId,
        turn_id: kratos_protocol::TurnId,
        outcome: TurnOutcome,
        mut work: TurnWork,
        after: After,
    ) -> Result<(), ProviderError> {
        // Codex holds the final reply to the format, so a reply that is not JSON means the turn
        // did not end on its report, and none is recorded.
        let report: Option<serde_json::Value> = self
            .threads
            .get(thread_id)
            .and_then(|thread| thread.turn_settings().turn_report_format())
            .filter(|_| outcome == TurnOutcome::Completed)
            .and(work.last_reply.take())
            .and_then(|reply| serde_json::from_str(&reply).ok());
        let (ending, requests) = work.into_ending(turn_id);
        let closing = requests.ids();
        let (turn_id, changes, context) = (
            ending.id.clone(),
            ending.changes.clone(),
            ending.context.clone(),
        );
        let written = self
            .write(thread_id, move |write| {
                settle_closed(write, &closing, "The turn ended")?;
                if let Some(report) = report {
                    write.append(ThreadEventBody::ItemCompleted {
                        item: report_item(&turn_id, report),
                        turn_id: turn_id.clone(),
                    })?;
                }
                write.complete_turn(turn_id, outcome, changes, context)?;
                after.record(write)
            })
            .await;
        let Some(thread) = self.threads.get_mut(thread_id) else {
            return written;
        };
        match &written {
            Ok(()) => {
                if let Some(attached) = thread.attached_mut() {
                    attached.file_items.clear();
                }
            }
            Err(_) => {
                thread.requests_outside_turn.append(requests);
                if let Some(attached) = thread.attached_mut() {
                    attached.turn = TurnState::EndNotRecorded(ending);
                }
            }
        }
        written
    }

    pub(super) async fn stop(&mut self, thread_id: &ThreadId, reply: Reply<()>) {
        if let Err(error) = self.load(thread_id).await {
            let _ = reply.send(Err(error));
            return;
        }
        if self.turn_work_mut(thread_id).is_some() {
            let drafted = self
                .write(thread_id, |write| write.draft_queued_messages())
                .await;
            if let Err(error) = drafted {
                let _ = reply.send(Err(error));
                return;
            }
        }
        let turn = self
            .threads
            .get_mut(thread_id)
            .and_then(ThreadState::attached_mut)
            .map(|attached| &mut attached.turn);
        let new_stop = match turn {
            None | Some(TurnState::Idle | TurnState::EndNotRecorded(_)) => {
                let _ = reply.send(Ok(()));
                return;
            }
            // Stopped as soon as its id is known.
            Some(TurnState::Starting { work, .. }) => work.stop.request(Some(reply)),
            Some(TurnState::Running { work, .. }) => {
                let new_stop = work.stop.request(None);
                self.interrupt(thread_id, StopWaiters(vec![reply]));
                new_stop
            }
        };
        if let Some(stop_id) = new_stop {
            self.start_stop_deadline(thread_id, stop_id);
        }
    }

    fn start_stop_deadline(&mut self, thread_id: &ThreadId, stop_id: uuid::Uuid) {
        let deadline = tokio::time::Instant::now() + self.settings.stop_timeout;
        let thread_id = thread_id.clone();
        self.spawn(&ServerKey::Thread(thread_id.clone()), async move {
            tokio::time::sleep_until(deadline).await;
            Done::StopExpired { thread_id, stop_id }
        });
    }

    pub(super) fn turn_work_mut(&mut self, thread_id: &ThreadId) -> Option<&mut TurnWork> {
        self.threads
            .get_mut(thread_id)
            .and_then(ThreadState::attached_mut)
            .and_then(|attached| attached.turn.work_mut())
    }

    pub(super) fn interrupt(&mut self, thread_id: &ThreadId, waiters: StopWaiters) {
        let running = self
            .threads
            .get(thread_id)
            .and_then(ThreadState::attached)
            .and_then(|attached| {
                let turn_id = attached.turn.running_id()?;
                Some((turn_id.clone(), attached.native_id.clone()))
            });
        let Some((turn_id, native_id)) = running else {
            waiters.tell(|| Ok(()));
            return;
        };
        let Some((codex, _)) = self
            .connection(&ServerKey::Thread(thread_id.clone()))
            .ok()
            .flatten()
        else {
            waiters.tell(|| Err(ProviderError::Unavailable("Codex is not running".into())));
            return;
        };
        let thread_id = thread_id.clone();
        self.spawn(&ServerKey::Thread(thread_id.clone()), async move {
            let params = types::TurnInterruptParams {
                thread_id: native_id,
                turn_id: turn_id.as_str().to_owned(),
            };
            let result = codex
                .request_within::<methods::TurnInterrupt>(&params, INTERRUPT_TIMEOUT)
                .await
                .map(|_| ());
            Done::Interrupted {
                thread_id,
                turn_id,
                result,
                waiters,
            }
        });
    }

    pub(super) fn on_stop_expired(&mut self, thread_id: &ThreadId, stop_id: uuid::Uuid) {
        let is_current = self.turn_work_mut(thread_id).is_some_and(|work| {
            matches!(work.stop, StopRequest::Requested { stop_id: current, .. } if current == stop_id)
        });
        if is_current {
            let key = ServerKey::Thread(thread_id.clone());
            if let Some(codex) = self.servers.begin_close(&key, CloseReason::StopTimeout) {
                tokio::spawn(async move { codex.terminate().await });
            }
        }
    }
}

fn turn_start_params(
    native_id: String,
    message: &Message,
    model: Option<&str>,
    settings: &ThreadSettings,
) -> types::TurnStartParams {
    let mut params: types::TurnStartParams = wire::required(json!({
        "threadId": native_id,
        "input": wire::user_input(message),
    }));
    params.client_user_message_id = Some(message.id.as_str().to_owned());
    params.model = settings
        .model
        .as_ref()
        .map(|model| model.as_str().to_owned());
    params.approval_policy = Some(policy::APPROVAL_POLICY);
    params.approvals_reviewer = Some(policy::APPROVALS_REVIEWER);
    params.permissions = Some(Profile::for_settings(settings).id().to_owned());
    params.output_schema = settings
        .turn_report_format()
        .map(|format| serde_json::Value::Object(format.schema().clone()));
    params.collaboration_mode = model.map(|model| types::CollaborationMode {
        mode: if settings.plan_mode {
            types::ModeKind::Plan
        } else {
            types::ModeKind::Default
        },
        settings: types::Settings {
            developer_instructions: None,
            model: model.to_owned(),
            reasoning_effort: None,
        },
    });
    params
}

pub(super) async fn read_history(
    codex: &Codex,
    native_id: &str,
) -> Result<types::Thread, RequestError> {
    let params = types::ThreadReadParams {
        include_turns: Some(true),
        thread_id: native_id.to_owned(),
    };
    Ok(codex.request::<methods::ThreadRead>(&params).await?.thread)
}
