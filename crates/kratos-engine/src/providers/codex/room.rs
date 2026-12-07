use std::time::{Duration, Instant};

use kratos_codex_client::{Codex, methods, types};
use kratos_protocol::ThreadId;
use serde_json::json;

use super::ProviderError;
use super::actor::{Actor, Done, Reply};
use super::connection::{connect_ready, launch};
use super::servers::{
    CloseReason, MAX_SERVERS, RequestGuard, ServerKey, ServerState, TerminalCheck,
};
use super::threads::ThreadLink;

pub(super) fn backoff_error(wait: Duration) -> ProviderError {
    ProviderError::Unavailable(format!(
        "Codex keeps failing to start; Kratos tries again in {} s",
        wait.as_secs().max(1)
    ))
}

impl Actor {
    pub(super) fn connection(&mut self, key: &ServerKey) -> Result<Option<Codex>, ProviderError> {
        if let Some(running) = self.servers.running_mut(key) {
            running.last_used = Instant::now();
            return Ok(Some(running.codex.clone()));
        }
        if self.servers.is_closing_archived(key) {
            return Err(ProviderError::Conflict("The thread is archived".into()));
        }
        let slot = self.servers.slot(key);
        if slot.is_live() {
            return Ok(None);
        }
        if let Err(wait) = slot.restarts.may_start() {
            return Err(backoff_error(wait));
        }
        if self.servers.live() >= MAX_SERVERS {
            self.wait_for_room(key);
        } else {
            self.start_server(key);
        }
        Ok(None)
    }

    pub(super) fn connection_with_guard(
        &mut self,
        key: &ServerKey,
    ) -> Result<Option<(Codex, RequestGuard)>, ProviderError> {
        let Some(_) = self.connection(key)? else {
            return Ok(None);
        };
        Ok(self.servers.codex_with_guard(key))
    }

    fn start_server(&mut self, key: &ServerKey) {
        self.servers.advance_generation(key);
        self.servers.slot(key).server = ServerState::Starting;
        let launch = launch(&self.settings);
        self.spawn(key, async move {
            let capabilities = serde_json::from_value(json!({ "experimentalApi": true }))
                .expect("the capabilities match the generated type");
            Done::Connected {
                result: connect_ready(launch, capabilities).await,
            }
        });
    }

    fn wait_for_room(&mut self, key: &ServerKey) {
        self.servers.wait(key);
        self.servers.recheck_busy();
        if self.retire_one_idle() {
            return;
        }
        if let ServerKey::Thread(thread_id) = key {
            self.hub.publish(
                thread_id,
                kratos_protocol::LiveUpdate::Waiting {
                    reason: format!(
                        "Codex is running {MAX_SERVERS} threads, the most Kratos runs at once. \
                         This thread's message waits and starts when one of them finishes"
                    ),
                },
            );
        }
    }

    pub(super) fn admit_waiting(&mut self) {
        while self.servers.live() < MAX_SERVERS {
            let Some(key) = self.servers.next_waiting() else {
                return;
            };
            if !self.servers.get(&key).is_some_and(|slot| slot.is_live()) {
                self.start_server(&key);
            }
        }
        self.make_room_if_waited_for();
    }

    pub(super) fn make_room_if_waited_for(&mut self) {
        if self.servers.anyone_waits() {
            self.servers.recheck_busy();
            self.retire_one_idle();
        }
    }

    fn retire_one_idle(&mut self) -> bool {
        let candidate = self
            .servers
            .up_by_age()
            .into_iter()
            .find(|key| self.has_no_engine_work(key) && !self.servers.waits(key));
        let Some(key) = candidate else {
            return false;
        };
        self.retire_if_quiet(&key);
        true
    }

    /// Asks the thread's server whether a background terminal still runs. A thread with no
    /// server up runs none, since closing a server ends its terminals.
    pub(super) fn runs_background_work(&mut self, thread_id: &ThreadId, reply: Reply<bool>) {
        let key = ServerKey::Thread(thread_id.clone());
        let native_id = self
            .threads
            .get(thread_id)
            .and_then(|thread| thread.native_id().map(str::to_owned));
        let (Some((codex, pending_request)), Some(native_id)) =
            (self.servers.codex_with_guard(&key), native_id)
        else {
            let _ = reply.send(Ok(false));
            return;
        };
        tokio::spawn(async move {
            let _guard = pending_request;
            let params = types::ThreadBackgroundTerminalsListParams {
                thread_id: native_id,
                cursor: None,
                limit: None,
            };
            let listed = codex
                .request::<methods::ThreadBackgroundTerminalsList>(&params)
                .await
                .map(|listed| !listed.data.is_empty())
                .map_err(|error| {
                    ProviderError::Unavailable(format!(
                        "Codex did not say whether the thread still runs a background command: \
                         {error}"
                    ))
                });
            let _ = reply.send(listed);
        });
    }

    /// Ends an archived thread's server and answers once its processes exited, so none holds the
    /// thread's folder. Nothing starts it again: the store refuses an archived thread's messages.
    pub(super) fn close_archived(&mut self, thread_id: &ThreadId, reply: Reply<()>) {
        let key = ServerKey::Thread(thread_id.clone());
        self.servers.cancel_wait(&key);
        let Some(slot) = self.servers.get_mut(&key) else {
            let _ = reply.send(Ok(()));
            return;
        };
        for deferred in std::mem::take(&mut slot.deferred) {
            deferred.fail(ProviderError::Conflict("The thread is archived".into()));
        }
        let closing = match &mut slot.server {
            ServerState::Starting => {
                slot.server = ServerState::ClosingStart(vec![reply]);
                return;
            }
            ServerState::ClosingStart(waiters) => {
                waiters.push(reply);
                return;
            }
            ServerState::Closing { codex, reason } => {
                *reason = CloseReason::Archived;
                Some(codex.clone())
            }
            ServerState::Up(running) => {
                let codex = running.codex.clone();
                slot.server = ServerState::Closing {
                    codex: codex.clone(),
                    reason: CloseReason::Archived,
                };
                Some(codex)
            }
            ServerState::Down => None,
        };
        if let Some(codex) = closing {
            tokio::spawn(async move {
                codex.close().await;
                let _ = reply.send(Ok(()));
            });
        } else {
            self.servers.forget_if_unused(&key);
            let _ = reply.send(Ok(()));
        }
    }

    /// Codex can finish a background terminal without notifying the engine.
    pub(super) fn retire_idle(&mut self, now: Instant) {
        self.make_room_if_waited_for();
        self.servers.recheck_busy_unused(now);
        for key in self.servers.up_by_age() {
            let unused_for = self
                .servers
                .running(&key)
                .map_or(Duration::ZERO, |running| {
                    now.duration_since(running.last_used)
                });
            if unused_for >= key.idle_close() && self.has_no_engine_work(&key) {
                self.retire_if_quiet(&key);
            }
        }
    }

    fn has_no_engine_work(&self, key: &ServerKey) -> bool {
        let quiet_slot = self
            .servers
            .get(key)
            .is_some_and(|slot| !slot.has_pending_requests());
        let ServerKey::Thread(thread_id) = key else {
            return quiet_slot;
        };
        let thread_idle = self
            .threads
            .get(thread_id)
            .is_none_or(|thread| match &thread.link {
                ThreadLink::Detached => true,
                ThreadLink::Attaching { .. } => false,
                ThreadLink::Attached(attached) => !attached.is_busy(),
            });
        quiet_slot && thread_idle && !self.requests.awaits_user(thread_id)
    }

    fn retire_if_quiet(&mut self, key: &ServerKey) {
        let native_id = match key {
            ServerKey::Thread(thread_id) => self
                .threads
                .get(thread_id)
                .and_then(|thread| thread.native_id().map(str::to_owned)),
            ServerKey::Account => None,
        };
        let Some(running) = self.servers.running_mut(key) else {
            return;
        };
        running.terminals = TerminalCheck::Asking;
        let codex = running.codex.clone();
        self.spawn(key, async move {
            let quiet = match native_id {
                None => Ok(true),
                Some(thread_id) => {
                    let params = types::ThreadBackgroundTerminalsListParams {
                        thread_id,
                        cursor: None,
                        limit: None,
                    };
                    codex
                        .request::<methods::ThreadBackgroundTerminalsList>(&params)
                        .await
                        .map(|listed| listed.data.is_empty())
                        .map_err(|error| error.to_string())
                }
            };
            Done::Quiet { quiet }
        });
    }

    /// The answer to [`Actor::retire_if_quiet`]'s question. A server found busy counts as used
    /// now, so the idle sweep asks again only after another idle time. A server Codex would not
    /// answer for counts as busy: closing it could end a terminal Kratos cannot see.
    pub(super) async fn on_quiet(&mut self, key: ServerKey, quiet: Result<bool, String>) {
        if self.servers.running(&key).is_none() {
            return;
        }
        let quiet = quiet.unwrap_or_else(|error| {
            eprintln!("Codex did not list the background terminals of {key:?}: {error}");
            false
        });
        if quiet && self.has_no_engine_work(&key) {
            if let Some(codex) = self.servers.begin_close(&key, CloseReason::Idle) {
                tokio::spawn(async move { codex.close().await });
            }
            return;
        }
        if let Some(running) = self.servers.running_mut(&key) {
            running.terminals = if quiet {
                TerminalCheck::NotAsked
            } else {
                TerminalCheck::KeepAlive
            };
            running.last_used = Instant::now();
        }
        if self.servers.anyone_waits() {
            self.retire_one_idle();
        }
    }
}
