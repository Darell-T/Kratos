use std::time::Duration;

use kratos_codex_client::{Codex, RequestError, methods, rejected_before_execution, types};
use kratos_protocol::{
    Message, MessageId, MessageStatus, PauseReason, Place, ThreadId, ThreadSettings, TurnId,
    TurnOutcome,
};
use kratos_store::{StoreError, ThreadWrite};
use serde_json::json;

use super::actor::{Actor, Reply, TurnDone};
use super::profiles::Profile;
use super::recovery::{RecordedTurnEnd, settle_recorded_turn};
use super::servers::{CloseReason, ServerKey};
use super::threads::{StopRequest, ThreadState, TurnState, TurnWork, answer_stopped};
use super::{ProviderError, policy, wire};
use crate::providers::queue::{self, QueueHost};
use crate::providers::recovery::settle_closed;
use crate::providers::worktree_gone;

const INTERRUPT_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone)]
pub(super) enum After {
    Continue,
    PauseIfWaiting(PauseReason),
    Pause(PauseReason),
}

impl After {
    pub(super) fn record(self, write: &mut ThreadWrite<'_>) -> Result<(), StoreError> {
        match self {
            After::Continue => Ok(()),
            After::PauseIfWaiting(reason) => queue::pause_if_waiting(write, reason),
            After::Pause(reason) => write.pause(reason).map(drop),
        }
    }
}

pub(super) enum Delivery {
    Start,
    Steer,
}

pub(super) struct StartRequest {
    pub(super) thread_id: ThreadId,
    pub(super) message_id: MessageId,
    pub(super) params: Box<types::TurnStartParams>,
    pub(super) attempt: StartTry,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum StartTry {
    First,
    Last,
}

impl Actor {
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
            TurnDone::StartAnswered { request, result }.into()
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
            Ok(turn) => self.accept_start(&thread_id, &message_id, *turn).await,
            Err(RequestError::Rpc { code, message }) if rejected_before_execution(code) => {
                self.refuse_start(&thread_id, &message_id, message).await;
            }
            Err(error) => {
                self.check_delivery(&thread_id, &message_id, Delivery::Start, error.to_string());
            }
        }
    }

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

    fn is_starting(&self, thread_id: &ThreadId, message_id: &MessageId) -> bool {
        matches!(
            self.turn_of(thread_id),
            Some(TurnState::Starting { message_id: starting, .. }) if starting == message_id
        )
    }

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
            TurnDone::Steered {
                thread_id,
                message_id,
                result,
            }
            .into()
        });
        Ok(submitting)
    }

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
                MessageStatus::Queued
            }
            (result, _) => {
                let error = result.err().map_or_else(
                    || "The turn ended before Codex confirmed the steer".to_owned(),
                    |error| error.to_string(),
                );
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
            TurnDone::DeliveryChecked {
                thread_id,
                message_id,
                delivery,
                error,
                found,
            }
            .into()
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
        let Some((mut completed_before_answer, needs_interrupt)) = self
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
            self.finish_turn(thread_id, finished).await;
            return;
        }
        if needs_interrupt {
            self.interrupt(thread_id);
        }
    }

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
        let (outcome, after, at_limit) =
            classify_turn_end(&turn, work.is_stop_requested(), &turn_id);
        if self
            .record_turn_end(thread_id, turn_id.clone(), outcome, work, after)
            .await
            .is_err()
        {
            return;
        }
        if at_limit {
            let _ = self.limit_stops.send(crate::usage::LimitStop {
                thread_id: thread_id.clone(),
                turn_id,
                provider: kratos_protocol::Provider::Codex,
            });
        }
        self.dispatch(thread_id).await;
    }

    pub(super) async fn record_turn_end(
        &mut self,
        thread_id: &ThreadId,
        turn_id: TurnId,
        outcome: TurnOutcome,
        mut work: TurnWork,
        after: After,
    ) -> Result<(), ProviderError> {
        let report: Option<serde_json::Value> = self
            .threads
            .get(thread_id)
            .and_then(|thread| thread.turn_settings().turn_report_format())
            .filter(|_| outcome == TurnOutcome::Completed)
            .and(work.last_reply.take())
            .and_then(|reply| serde_json::from_str(&reply).ok());
        let (ending, requests) = work.into_ending(turn_id);
        let closing = requests.ids();
        let recorded = RecordedTurnEnd {
            turn: ending,
            outcome,
            report,
            after,
        };
        let written = self
            .write_recorded_turn_end(thread_id, closing, &recorded)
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
                    attached.turn = TurnState::EndNotRecorded(Box::new(recorded));
                }
            }
        }
        written
    }

    async fn write_recorded_turn_end(
        &mut self,
        thread_id: &ThreadId,
        closing: crate::providers::recovery::Closed,
        recorded: &RecordedTurnEnd,
    ) -> Result<(), ProviderError> {
        let saved = RecordedTurnEnd {
            turn: super::recovery::EndingTurn {
                id: recorded.turn.id.clone(),
                stopped: recorded.turn.stopped,
                changes: recorded.turn.changes.clone(),
                context: recorded.turn.context.clone(),
            },
            outcome: recorded.outcome.clone(),
            report: recorded.report.clone(),
            after: recorded.after.clone(),
        };
        self.write(thread_id, move |write| {
            settle_closed(write, &closing, "The turn ended")?;
            settle_recorded_turn(write, saved)
        })
        .await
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
            Some(TurnState::Starting { work, .. }) => work.stop.request(Some(reply)),
            Some(TurnState::Running { work, .. }) => {
                let new_stop = work.stop.request(Some(reply));
                if new_stop.is_some() {
                    self.interrupt(thread_id);
                }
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
            TurnDone::StopExpired { thread_id, stop_id }.into()
        });
    }

    pub(super) fn turn_work_mut(&mut self, thread_id: &ThreadId) -> Option<&mut TurnWork> {
        self.threads
            .get_mut(thread_id)
            .and_then(ThreadState::attached_mut)
            .and_then(|attached| attached.turn.work_mut())
    }

    pub(super) fn interrupt(&mut self, thread_id: &ThreadId) {
        let running = self
            .threads
            .get(thread_id)
            .and_then(ThreadState::attached)
            .and_then(|attached| {
                let turn_id = attached.turn.running_id()?;
                Some((turn_id.clone(), attached.native_id.clone()))
            });
        let Some((turn_id, native_id)) = running else {
            self.answer_turn_stops(thread_id);
            return;
        };
        let Some((codex, _)) = self
            .connection(&ServerKey::Thread(thread_id.clone()))
            .ok()
            .flatten()
        else {
            if let Some(work) = self.turn_work_mut(thread_id) {
                for waiter in work.stop.take_waiters() {
                    let _ = waiter.send(Err(ProviderError::Unavailable(
                        "Codex is not running".into(),
                    )));
                }
            }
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
            TurnDone::Interrupted {
                thread_id,
                turn_id,
                result,
            }
            .into()
        });
    }

    pub(super) fn on_interrupted(
        &mut self,
        thread_id: &ThreadId,
        turn_id: &TurnId,
        result: Result<(), RequestError>,
    ) {
        if let Err(error) = result {
            eprintln!("Codex did not answer Stop for {thread_id:?} turn {turn_id}: {error}");
        }
        self.answer_turn_stops(thread_id);
    }

    fn answer_turn_stops(&mut self, thread_id: &ThreadId) {
        if let Some(work) = self.turn_work_mut(thread_id) {
            answer_stopped(work.stop.take_waiters());
        }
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

fn classify_turn_end(
    turn: &types::Turn,
    stopped: bool,
    turn_id: &TurnId,
) -> (TurnOutcome, After, bool) {
    let outcome = if stopped {
        TurnOutcome::Interrupted
    } else {
        wire::turn_outcome(turn).unwrap_or(TurnOutcome::Failed {
            error: "Codex reported the turn finished while still in progress".to_owned(),
        })
    };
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
    (outcome, after, at_limit)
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
    let effort = settings
        .effort
        .and_then(|effort| types::ReasoningEffort::try_from(effort.as_str()).ok());
    params.effort = effort.clone();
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
            reasoning_effort: effort,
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
