//! A thread's turns: when the next queued message is written to Claude, how a message joins the
//! turn that runs, how a stop ends it, and how a result closes it.
//!
//! A turn lasts while any message written to Claude lacks a result. Claude may take a
//! message into the running turn or run it after, so each result closes the run it reports, and a
//! message still waiting for its result starts the next run when Claude takes it.

use kratos_claude_client::{Control, TurnResult};
use kratos_protocol::{
    LiveUpdate, Message, MessageId, MessageStatus, Place, Provider, ThreadId, ThreadSettings,
    TurnId, TurnOrigin,
};
use kratos_store::{StoreError, ThreadWrite};

use super::actor::{Actor, Done, Reply};
use super::ends::{Stop, TurnEnd, end_turn};
use super::session::answer_stops;
use super::threads::{
    InFlight, JoinedTurn, ProcessProgress, SessionConfig, StopAtTurnEnd, StopId, ThreadState,
};
use super::{ProviderError, wire};
use crate::providers::queue::mark_refused;
use crate::providers::worktree_gone;
use crate::usage::LimitStop;

/// Why Kratos ends a CLI that was asked to stop and did not.
const STOP_FAILED: &str = "Claude did not stop the turn; its process was closed";

impl Actor {
    /// Writes the thread's next queued message to Claude when nothing holds the queue: no message
    /// is in flight, the queue is not paused, and a process with the right settings runs. Safe to
    /// call at any time; it does nothing otherwise.
    pub(super) async fn dispatch(&mut self, thread_id: &ThreadId) {
        if !self.lifecycle.may_start_messages() {
            return;
        }
        let Some(thread) = self.threads.get(thread_id) else {
            return;
        };
        if thread.is_busy() || thread.is_closing() {
            return;
        }
        let Some((next, place)) = self.next_to_start(thread_id).await else {
            // Nothing waits to be sent, so a pending start has no work.
            self.threads
                .get_mut(thread_id)
                .expect("found above")
                .restarts
                .cancel_timer();
            return;
        };
        if let Some(error) = worktree_gone(&self.store, &place).await {
            self.pause_unavailable_if_waiting(thread_id, error).await;
            return;
        }
        self.dispatch_message(thread_id, next).await;
    }

    async fn dispatch_message(&mut self, thread_id: &ThreadId, next: Message) {
        let thread = &self.threads[thread_id];
        if let Err(error) = thread.settings.validate_report_format() {
            self.pause_unavailable_if_waiting(
                thread_id,
                format!("{error}. Replace or clear the report format, then resume the thread."),
            )
            .await;
            return;
        }
        let wanted = SessionConfig::of(&thread.settings.limited_by(next.origin.limit()));
        if let Some(open) = thread.open() {
            if let Some(reason) = open.message_wait_reason(&wanted) {
                self.hub.publish(
                    thread_id,
                    LiveUpdate::Waiting {
                        reason: reason.to_owned(),
                    },
                );
                return;
            }
            if open.config == wanted {
                self.start_turn(thread_id, next).await;
                return;
            }
            self.retire_session(thread_id);
        }
        let _ = self.open_session(thread_id, wanted, Vec::new()).await;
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

    async fn start_turn(&mut self, thread_id: &ThreadId, message: Message) {
        let settings = &self.threads[thread_id].settings;
        let lowered = message
            .origin
            .limit()
            .map(|limit| settings.limited_to(limit))
            .filter(|lowered| lowered != settings);
        let recorded = self
            .write(thread_id, {
                let (message_id, lowered) = (message.id.clone(), lowered.clone());
                move |write| {
                    write.set_message_status(&message_id, MessageStatus::Submitting)?;
                    lowered.map_or(Ok(()), |settings| write.set_settings(settings))
                }
            })
            .await;
        if recorded.is_err() {
            return;
        }
        let thread = self.threads.get_mut(thread_id).expect("dispatch loaded it");
        if let Some(lowered) = lowered {
            thread.settings = lowered;
        }
        let settings = thread.settings.clone();
        self.deliver(thread_id, &message, settings);
    }

    /// Writes `message` to Claude. It counts as in flight from here until a result names it, and a
    /// turn it starts runs with `settings`.
    fn deliver(&mut self, thread_id: &ThreadId, message: &Message, settings: ThreadSettings) {
        let Some(thread) = self.threads.get_mut(thread_id) else {
            return;
        };
        let epoch = thread.epoch;
        let Some(open) = thread.open_mut() else {
            return;
        };
        let claude = open.claude.clone();
        let native = wire::native_id(&message.id).to_string();
        open.work.send(InFlight {
            message_id: message.id.clone(),
            native: native.clone(),
            settings,
        });
        let (thread_id, message_id) = (thread_id.clone(), message.id.clone());
        let content = wire::user_content(message);
        self.spawn(async move {
            let result = claude.send(&native, content).await;
            Done::Sent {
                thread_id,
                epoch,
                message_id,
                result,
            }
        });
    }

    pub(super) async fn on_sent(
        &mut self,
        thread_id: ThreadId,
        epoch: u64,
        message_id: MessageId,
        result: Result<(), kratos_claude_client::RequestError>,
    ) {
        let Some(thread) = self.threads.get_mut(&thread_id) else {
            return;
        };
        if thread.epoch != epoch {
            return;
        }
        match result {
            Ok(()) => {
                let asked_before_send = thread
                    .open_mut()
                    .map(|open| open.work.take_stops_after_send())
                    .unwrap_or_default();
                if !asked_before_send.is_empty() {
                    self.interrupt(&thread_id, asked_before_send);
                }
            }
            Err(error) => {
                // The message never reached Claude's input, so sending it again is safe.
                let nothing_to_stop = thread
                    .open_mut()
                    .map(|open| open.work.unsent(&message_id))
                    .unwrap_or_default();
                let error = format!("Claude was not sent the message: {error}");
                let _ = self
                    .write(&thread_id, move |write| {
                        mark_refused(write, message_id, error)
                    })
                    .await;
                answer_stops(nothing_to_stop);
            }
        }
    }

    /// Adds a queued message to the turn that runs instead of waiting for it to end.
    pub(super) async fn steer(
        &mut self,
        thread_id: &ThreadId,
        message_id: MessageId,
    ) -> Result<Message, ProviderError> {
        self.refuse_if_parked()?;
        self.load(thread_id).await?;
        let thread = &self.threads[thread_id];
        let has_in_flight = thread.open().is_some_and(|open| open.work.has_in_flight());
        if !has_in_flight || thread.is_stopping() || thread.is_closing() {
            return Err(ProviderError::Conflict(
                "Only a running turn can be steered".into(),
            ));
        }
        let message = self.message(thread_id, &message_id).await?;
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
        let submitting = self
            .set_message_status(thread_id, &message_id, MessageStatus::Submitting)
            .await?;
        let settings = self.threads[thread_id].turn_settings().clone();
        self.deliver(thread_id, &message, settings);
        Ok(submitting)
    }

    pub(super) async fn set_message_status(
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

    /// Claude took the message with this uuid: the turn it joins is the one running, or starts.
    pub(super) async fn on_replay(&mut self, thread_id: &ThreadId, uuid: &str) {
        let taken = self
            .threads
            .get(thread_id)
            .and_then(ThreadState::open)
            .and_then(|open| open.work.taken(uuid));
        let Some(message_id) = taken else {
            return;
        };
        let _ = self.record_run(thread_id, vec![message_id], None).await;
    }

    async fn messages_for_result(
        &mut self,
        thread_id: &ThreadId,
        ids: &[String],
    ) -> Option<Vec<MessageId>> {
        let thread = self.threads.get(thread_id)?;
        if !ids.is_empty() {
            let delivered = thread.messages_named(ids);
            return (!delivered.is_empty()).then_some(delivered);
        }
        if thread.awaits_background_turn() {
            self.start_background_turn(thread_id).await;
        }
        self.threads[thread_id].runs_own_turn().then(Vec::new)
    }

    pub(super) async fn on_result(&mut self, thread_id: &ThreadId, result: TurnResult) {
        if self.refuse_if_parked().is_err() {
            return;
        }
        let Some(ended) = self
            .messages_for_result(thread_id, &result.message_ids)
            .await
        else {
            return;
        };
        let thread = self
            .threads
            .get_mut(thread_id)
            .expect("matched a result for this thread");
        if let Some(open) = thread.open_mut() {
            open.progress = ProcessProgress::FinishedTurn;
        }
        thread.restarts.reset();
        if self
            .close_requests(thread_id, None, "Claude's turn ended")
            .await
            .is_err()
        {
            return;
        }
        let thread = self.threads.get_mut(thread_id).expect("found above");
        let end = thread.reported_end(&result);
        let (context, stop) = (end.context.clone(), end.stop.clone());
        let Ok(turn_id) = self.record_run(thread_id, ended.clone(), Some(end)).await else {
            return;
        };
        if let Some(usage) = context {
            if let (Some(window), Some(thread)) =
                (usage.context_window, self.threads.get_mut(thread_id))
            {
                thread.context_window = Some(window);
            }
            let turn_id = turn_id.clone();
            self.hub
                .publish(thread_id, LiveUpdate::Context { turn_id, usage });
        }
        if matches!(stop, Stop::UsageLimit { .. }) {
            LimitStop {
                thread_id: thread_id.clone(),
                turn_id,
                provider: Provider::Claude,
            }
            .report(&self.limit_stops);
        }
        self.dispatch(thread_id).await;
    }

    /// Claude Code 2.1.322 can start a turn to report finished background work before reading its next input.
    pub(super) async fn start_background_turn(&mut self, thread_id: &ThreadId) {
        let Some(thread) = self.threads.get_mut(thread_id) else {
            return;
        };
        let Some(open) = thread
            .open_mut()
            .filter(|open| open.work.turn_id().is_none())
        else {
            return;
        };
        let finished = open
            .report
            .take()
            .map(|report| report.finished_tasks)
            .unwrap_or_default();
        let origin = TurnOrigin::BackgroundTask {
            summary: (!finished.is_empty()).then(|| finished.join("\n")),
        };
        let settings = thread.settings.clone();
        let turn_id = TurnId::new(uuid::Uuid::new_v4().to_string());
        let recorded = turn_id.clone();
        let started = self
            .write(thread_id, move |write| write.start_turn(recorded, origin))
            .await;
        if started.is_ok()
            && let Some(open) = self
                .threads
                .get_mut(thread_id)
                .and_then(ThreadState::open_mut)
        {
            open.work.start_background_turn(turn_id, settings);
        }
    }

    /// Records that Claude took `accept` into the turn that runs, starting one when none does, and
    /// ends the turn with `end` when it has an outcome. The first write for a thread also records
    /// the session and the plan that pays for it. One write, so the log never shows a message
    /// accepted by a turn it has not started.
    pub(super) async fn record_run(
        &mut self,
        thread_id: &ThreadId,
        accept: Vec<MessageId>,
        end: Option<TurnEnd>,
    ) -> Result<TurnId, ProviderError> {
        let thread = &self.threads[thread_id];
        let Some(open) = thread.open() else {
            return Err(ProviderError::Unavailable("Claude is not running".into()));
        };
        let Some(joined) = open.work.turn_joined_by(&accept) else {
            return Err(ProviderError::Conflict(
                "No Claude turn runs for this result".into(),
            ));
        };
        let session =
            (!thread.recorded).then(|| (thread.session_id.to_string(), open.plan.clone()));
        let reported = end.is_some().then(|| accept.clone());
        let end = end.map(|end| {
            let turn = self
                .threads
                .get_mut(thread_id)
                .and_then(ThreadState::running_turn_mut);
            let changes = turn
                .map(|turn| std::mem::take(&mut turn.changes))
                .unwrap_or_default();
            (end, changes.finish())
        });
        let recorded = joined.clone();
        self.write(thread_id, move |write| {
            write_run(write, session, &accept, &recorded, end)
        })
        .await?;
        let turn_id = joined.id().clone();
        let thread = self.threads.get_mut(thread_id).expect("found above");
        thread.recorded = true;
        let Some(open) = thread.open_mut() else {
            return Ok(turn_id);
        };
        match (reported, joined) {
            (Some(reported), _) => match open.work.end_turn(&reported) {
                StopAtTurnEnd::Ended(waiters) => answer_stops(waiters),
                StopAtTurnEnd::InterruptAgain(waiters) => self.interrupt(thread_id, waiters),
            },
            (None, JoinedTurn::New { id, settings }) => {
                open.work.note_turn_started(id, settings);
            }
            (None, JoinedTurn::Running(_)) => {}
        }
        Ok(turn_id)
    }

    pub(super) async fn stop(&mut self, thread_id: &ThreadId, reply: Reply<()>) {
        if let Err(error) = self.load(thread_id).await {
            let _ = reply.send(Err(error));
            return;
        }
        if !self.threads[thread_id].is_busy() {
            let _ = reply.send(Ok(()));
            return;
        }
        let drafted = self
            .write(thread_id, |write| write.draft_queued_messages())
            .await;
        if let Err(error) = drafted {
            let _ = reply.send(Err(error));
            return;
        }
        let thread = self.threads.get_mut(thread_id).expect("loaded above");
        if let Some(reply) = thread.join_stop(reply) {
            self.interrupt(thread_id, vec![reply]);
        }
    }

    /// Asks Claude to interrupt the session's work. `waiters` and the stops already waiting hear
    /// once Claude acknowledges or the work ends.
    pub(super) fn interrupt(&mut self, thread_id: &ThreadId, waiters: Vec<Reply<()>>) {
        let Some(open) = self
            .threads
            .get_mut(thread_id)
            .and_then(ThreadState::open_mut)
        else {
            for waiter in waiters {
                let _ = waiter.send(Err(ProviderError::Unavailable(
                    "Claude is not running".into(),
                )));
            }
            return;
        };
        let stop_id = StopId(uuid::Uuid::new_v4());
        if let Err(nothing_to_stop) = open.work.begin_interrupt(stop_id, waiters) {
            answer_stops(nothing_to_stop);
            return;
        }
        let claude = open.claude.clone();
        let (timeout, control_timeout) =
            (self.settings.stop_timeout, self.settings.control_timeout);
        let thread_id = thread_id.clone();
        let expired = thread_id.clone();
        self.spawn(async move {
            let result = claude
                .control_within(Control::Interrupt, control_timeout)
                .await
                .map(|_| ());
            Done::Interrupted {
                thread_id,
                stop_id,
                result,
            }
        });
        self.spawn(async move {
            tokio::time::sleep(timeout).await;
            Done::StopExpired {
                thread_id: expired,
                stop_id,
            }
        });
    }

    pub(super) fn on_interrupted(
        &mut self,
        thread_id: &ThreadId,
        stop_id: StopId,
        result: Result<(), kratos_claude_client::RequestError>,
    ) {
        let Some(open) = self
            .threads
            .get_mut(thread_id)
            .and_then(ThreadState::open_mut)
            .filter(|open| open.work.is_interrupting(stop_id))
        else {
            return;
        };
        match result {
            // The CLI is ending, and its exit answers every waiting stop.
            Err(
                kratos_claude_client::RequestError::Exited(_)
                | kratos_claude_client::RequestError::Closing,
            ) => {}
            other => {
                if let Err(error) = other {
                    eprintln!("Claude did not answer the stop of thread {thread_id}: {error}");
                }
                answer_stops(open.work.interrupt_answered(stop_id));
            }
        }
    }

    /// The turn was asked to stop and still runs, so Claude is closed.
    pub(super) fn on_stop_expired(&mut self, thread_id: &ThreadId, stop_id: StopId) {
        let expired = self
            .threads
            .get(thread_id)
            .and_then(ThreadState::open)
            .is_some_and(|open| open.work.is_interrupting(stop_id));
        if expired {
            self.close_session(thread_id, STOP_FAILED);
        }
    }
}

/// The write of `record_run`: the thread's first session, the messages Claude took, the turn they
/// join and its start when it is new, and its end when it has one.
fn write_run(
    write: &mut ThreadWrite<'_>,
    session: Option<(String, Option<String>)>,
    accept: &[MessageId],
    joined: &JoinedTurn,
    end: Option<(TurnEnd, kratos_protocol::TurnChanges)>,
) -> Result<(), StoreError> {
    if let Some((native_id, plan)) = session {
        write.begin_provider_session(Provider::Claude, &native_id, plan)?;
    }
    let turn_id = joined.id();
    accept_submitted(write, accept, turn_id)?;
    if let JoinedTurn::New { .. } = joined {
        write.start_turn(turn_id.clone(), TurnOrigin::Messages)?;
    }
    end.map_or(Ok(()), |(end, changes)| {
        end_turn(write, turn_id.clone(), end, changes)
    })
}

/// Accepts each of `messages` that is still being sent into `turn_id`, in the caller's write.
fn accept_submitted(
    write: &mut ThreadWrite<'_>,
    messages: &[MessageId],
    turn_id: &TurnId,
) -> Result<(), StoreError> {
    let submitting: Vec<MessageId> = write
        .pending_messages()?
        .into_iter()
        .filter(|message| {
            message.status == MessageStatus::Submitting && messages.contains(&message.id)
        })
        .map(|message| message.id)
        .collect();
    for message_id in submitting {
        let accepted = MessageStatus::Accepted {
            turn_id: turn_id.clone(),
        };
        write.set_message_status(&message_id, accepted)?;
    }
    Ok(())
}
