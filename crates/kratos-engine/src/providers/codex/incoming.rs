use kratos_codex_client::{Incoming, Notification, RequestId, types};
use kratos_protocol::{AgentItem, LiveUpdate, Provider, ThreadEventBody, ThreadId, TurnId};

use super::actor::Actor;
use super::servers::ServerKey;
use super::threads::{ThreadLink, ThreadState};
use super::wire;

impl Actor {
    pub(super) async fn on_incoming(&mut self, key: ServerKey, incoming: Incoming) {
        match incoming {
            Incoming::Notification(notification) => {
                self.on_notification(&key, notification).await;
            }
            Incoming::Request(request) => self.on_request(&key, request).await,
            Incoming::Exited(exit) => self.on_exit(key, exit).await,
        }
    }

    async fn on_notification(&mut self, key: &ServerKey, notification: Notification) {
        match notification {
            Notification::ServerRequestResolved(resolved) => {
                self.withdraw(key, &RequestId::from(&resolved.request_id))
                    .await;
            }
            Notification::AccountUpdated(_) => self.usage.account_changed(Provider::Codex),
            Notification::AccountRateLimitsUpdated(updated) => {
                self.usage
                    .merge_bucket(Provider::Codex, wire::usage_bucket(&updated.rate_limits));
            }
            Notification::Malformed { method, error } => {
                eprintln!("codex: cannot read the parameters of {method}: {error}");
            }
            other => self.on_thread_notification(key, other).await,
        }
    }

    async fn on_thread_notification(&mut self, key: &ServerKey, notification: Notification) {
        match notification {
            Notification::AgentMessageDelta(delta) => self.on_agent_delta(key, delta),
            Notification::ItemStarted(started) => self.on_item_started(key, started),
            Notification::ItemCompleted(completed) => self.on_item_completed(key, completed).await,
            Notification::TurnCompleted(completed) => self.on_turn_completed(key, completed).await,
            Notification::Error(error) => self.on_error(key, error).await,
            Notification::ThreadClosed(closed) => self.on_thread_closed_event(key, closed).await,
            Notification::ThreadTokenUsageUpdated(usage) => self.on_token_usage(key, usage),
            _ => {}
        }
    }

    fn on_agent_delta(&self, key: &ServerKey, delta: types::AgentMessageDeltaNotification) {
        if let Some(thread_id) = self.thread_of(key, &delta.thread_id) {
            self.hub.publish(
                &thread_id,
                LiveUpdate::ReplyDelta {
                    turn_id: TurnId::new(delta.turn_id),
                    item_id: delta.item_id,
                    delta: delta.delta,
                },
            );
        }
    }

    async fn on_turn_completed(
        &mut self,
        key: &ServerKey,
        completed: types::TurnCompletedNotification,
    ) {
        if let Some(thread_id) = self.thread_of(key, &completed.thread_id) {
            self.finish_turn(&thread_id, completed.turn).await;
            self.make_room_if_waited_for();
        }
    }

    async fn on_thread_closed_event(
        &mut self,
        key: &ServerKey,
        closed: types::ThreadClosedNotification,
    ) {
        if let Some(thread_id) = self.thread_of(key, &closed.thread_id) {
            self.on_thread_closed(&thread_id).await;
        }
    }

    async fn on_thread_closed(&mut self, thread_id: &ThreadId) {
        let Some(thread) = self.threads.get_mut(thread_id) else {
            return;
        };
        if !thread.is_busy() {
            thread.link = ThreadLink::Detached;
            return;
        }
        self.detach(thread_id, "Codex closed the thread while it worked")
            .await;
        self.dispatch(thread_id).await;
    }

    pub(super) fn thread_of(&self, key: &ServerKey, native_id: &str) -> Option<ThreadId> {
        let ServerKey::Thread(thread_id) = key else {
            return None;
        };
        let thread = self.threads.get(thread_id)?;
        (thread.native_id() == Some(native_id)).then(|| thread_id.clone())
    }

    fn on_item_started(&mut self, key: &ServerKey, started: types::ItemStartedNotification) {
        let Some(thread_id) = self.thread_of(key, &started.thread_id) else {
            return;
        };
        if let types::ThreadItem::FileChange { id, changes, .. } = &started.item
            && let Some(attached) = self
                .threads
                .get_mut(&thread_id)
                .and_then(ThreadState::attached_mut)
        {
            attached
                .file_items
                .insert(id.clone(), wire::file_changes(changes));
        }
        if let Some(item) = wire::agent_item(&started.item) {
            self.hub.publish(
                &thread_id,
                LiveUpdate::ItemStarted {
                    turn_id: TurnId::new(started.turn_id),
                    item,
                },
            );
        }
    }

    async fn on_item_completed(
        &mut self,
        key: &ServerKey,
        completed: types::ItemCompletedNotification,
    ) {
        let Some(thread_id) = self.thread_of(key, &completed.thread_id) else {
            return;
        };
        let Some(item) = wire::agent_item(&completed.item) else {
            return;
        };
        if let Some(work) = self.turn_work_mut(&thread_id) {
            work.changes.record(&item);
            if let AgentItem::Message { text, .. } = &item {
                work.last_reply = Some(text.clone());
            }
        }
        let turn_id = TurnId::new(completed.turn_id);
        let _ = self
            .write(&thread_id, move |write| {
                write.append(ThreadEventBody::ItemCompleted { turn_id, item })?;
                Ok(())
            })
            .await;
    }

    async fn on_error(&mut self, key: &ServerKey, error: types::ErrorNotification) {
        let Some(thread_id) = self.thread_of(key, &error.thread_id) else {
            return;
        };
        let body = ThreadEventBody::ProviderError {
            turn_id: TurnId::new(error.turn_id),
            message: error.error.message,
            will_retry: error.will_retry,
        };
        let _ = self
            .write(&thread_id, move |write| {
                write.append(body)?;
                Ok(())
            })
            .await;
    }

    fn on_token_usage(
        &mut self,
        key: &ServerKey,
        usage: types::ThreadTokenUsageUpdatedNotification,
    ) {
        let Some(thread_id) = self.thread_of(key, &usage.thread_id) else {
            return;
        };
        let context = wire::context_usage(&usage.token_usage);
        self.learn_window(&thread_id, context.context_window);
        if let Some(work) = self.turn_work_mut(&thread_id) {
            work.context = Some(context.clone());
        }
        self.hub.publish(
            &thread_id,
            LiveUpdate::Context {
                turn_id: TurnId::new(usage.turn_id),
                usage: context,
            },
        );
    }
}
