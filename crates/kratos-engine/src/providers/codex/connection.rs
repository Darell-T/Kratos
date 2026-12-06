use std::collections::HashMap;
use std::ffi::OsString;
use std::time::{Duration, Instant};

use kratos_codex_client::{
    Codex, ConnectError, Exit, Incoming, Launch, RequestError, connect, methods, types,
};
use kratos_protocol::{ContextLimit, MessageStatus, Provider, RequiredText, ThreadId, TurnId};
use serde_json::json;
use tokio::sync::mpsc;

use super::actor::{Actor, Done, Frame, Opened, Reply};
use super::profiles::{NpmCache, Profile, temp_folder};
use super::recovery::{self, EndReason, EndingTurn, Unfinished};
use super::room::backoff_error;
use super::servers::{CloseReason, RunningServer, ServerKey, ServerState};
use super::threads::{Link, ThreadState, Turn};
use super::{CodexSettings, ProviderError, policy, wire};
use crate::mcp::{self, McpServer};
use crate::providers::queue;

const FIRST_RETRY_WAIT: Duration = Duration::from_secs(1);
const LONGEST_RETRY_WAIT: Duration = Duration::from_secs(60);
/// An exit sooner than this after the start counts as a failed start.
const SETTLED_AFTER: Duration = Duration::from_secs(60);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

type PendingStarts = HashMap<(ServerKey, u64), Vec<Reply<()>>>;

#[derive(Debug, thiserror::Error)]
pub(super) enum StartError {
    #[error(transparent)]
    Connect(#[from] ConnectError),
    /// The server started, but its sandbox is not ready, so it was closed.
    #[cfg(windows)]
    #[error("Codex did not complete the handshake: {0}")]
    Sandbox(#[source] super::sandbox::SandboxError),
}

#[derive(Default)]
pub(super) struct Restarts {
    failures_in_a_row: u32,
    not_before: Option<Instant>,
    started_at: Option<Instant>,
}

impl Restarts {
    pub(super) fn in_backoff(&self) -> bool {
        self.may_start().is_err()
    }

    /// `Err` with the wait left while the last failure's backoff runs.
    pub(super) fn may_start(&self) -> Result<(), Duration> {
        match self.not_before {
            Some(not_before) if Instant::now() < not_before => Err(not_before - Instant::now()),
            _ => Ok(()),
        }
    }

    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }

    fn started(&mut self) {
        self.started_at = Some(Instant::now());
    }

    /// A failed start, a forced close, or an exit soon after a start.
    fn failed(&mut self) {
        let wait = FIRST_RETRY_WAIT
            .saturating_mul(1 << self.failures_in_a_row.min(6))
            .min(LONGEST_RETRY_WAIT);
        self.failures_in_a_row += 1;
        self.not_before = Some(Instant::now() + wait);
        self.started_at = None;
    }

    fn exited(&mut self) {
        let settled = self
            .started_at
            .take()
            .is_some_and(|started| started.elapsed() >= SETTLED_AFTER);
        if settled {
            self.failures_in_a_row = 0;
            self.not_before = None;
        } else {
            self.failed();
        }
    }
}

/// So a `wait_for_turn` answers `timedOut` itself before Codex gives up on the call.
const MCP_TOOL_TIMEOUT_SECONDS: u64 = mcp::MAX_WAIT_SECONDS + 100;

fn thread_config(
    context_limit: Option<ContextLimit>,
    mcp: Option<&McpServer>,
    thread_id: &ThreadId,
    npm_cache: NpmCache,
) -> serde_json::Map<String, serde_json::Value> {
    let mut config = serde_json::Map::new();
    if let Some(tokens) = context_limit {
        config.insert("model_context_window".to_owned(), json!(tokens.get()));
    }
    if let Some(mcp) = mcp {
        let mut kratos = mcp.launch(thread_id);
        kratos["default_tools_approval_mode"] = json!("approve");
        kratos["tool_timeout_sec"] = json!(MCP_TOOL_TIMEOUT_SECONDS);
        config.insert("mcp_servers".to_owned(), json!({ "kratos": kratos }));
    }
    // Always write `shell_environment_policy.set` so resuming a previously sandboxed thread under
    // Full access clears Kratos's temp-folder override while keeping any user config.toml entries.
    let env_set = match npm_cache.path() {
        Some(path) => json!({ "npm_config_cache": path.to_string_lossy() }),
        None => json!({}),
    };
    config.insert(
        "shell_environment_policy".to_owned(),
        json!({ "set": env_set }),
    );
    config
}

pub(super) fn launch(settings: &CodexSettings) -> Launch {
    let mut args: Vec<OsString> = vec!["app-server".into()];
    args.extend(settings.extra_args.iter().cloned());
    #[cfg(windows)]
    args.extend(super::sandbox::launch_arguments());
    args.extend(settings.protected.launch_arguments(&temp_folder()));
    Launch {
        program: settings.program.clone(),
        args,
        cwd: settings.server_folder.clone(),
        // Codex and the tools it runs get none of Kratos's own settings (L8).
        env_remove: std::env::vars_os()
            .map(|(name, _)| name)
            .filter(|name| is_kratos_variable(name))
            .collect(),
        env_set: settings.env_set.clone(),
        client_info: types::ClientInfo {
            name: "kratos".to_owned(),
            title: Some("Kratos".to_owned()),
            version: env!("CARGO_PKG_VERSION").to_owned(),
        },
        request_timeout: settings.request_timeout,
        close_timeout: CLOSE_TIMEOUT,
        max_line_bytes: kratos_codex_client::MAX_LINE_BYTES,
    }
}

/// One of Kratos's own variables. Windows ignores the case of a variable's name, so `kratos_x`
/// is read as `KRATOS_X` there; the check folds case on every system, as Claude's launch does.
fn is_kratos_variable(name: &std::ffi::OsStr) -> bool {
    name.to_string_lossy()
        .to_ascii_uppercase()
        .starts_with("KRATOS_")
}

impl Actor {
    pub(super) async fn on_connected(
        &mut self,
        key: ServerKey,
        result: Result<(Codex, mpsc::Receiver<Incoming>), StartError>,
    ) {
        if let Some(waiters) = self.servers.take_closing_start(&key) {
            self.finish_closing_start(&key, waiters, result);
            return;
        }
        match result {
            Ok((codex, incoming)) => {
                let generation = self.servers.generation(&key);
                let slot = self.servers.slot(&key);
                slot.restarts.started();
                slot.server = ServerState::Up(RunningServer::new(codex.clone()));
                let deferred = std::mem::take(&mut slot.deferred);
                tokio::spawn(forward(
                    key.clone(),
                    generation,
                    incoming,
                    self.frame_sender.clone(),
                ));
                self.read_account(&key);
                for deferred in deferred {
                    self.on_command(deferred.into_command()).await;
                }
                self.reconcile_waiting().await;
                if let ServerKey::Thread(thread_id) = &key {
                    self.dispatch(thread_id).await;
                }
            }
            Err(error) => {
                let slot = self.servers.slot(&key);
                slot.restarts.failed();
                slot.server = ServerState::Down;
                let message = error.to_string();
                for deferred in std::mem::take(&mut slot.deferred) {
                    deferred.fail(ProviderError::Unavailable(message.clone()));
                }
                if let ServerKey::Thread(thread_id) = &key {
                    self.pause_unavailable_if_waiting(thread_id, message).await;
                }
                self.admit_waiting();
            }
        }
    }

    fn finish_closing_start(
        &mut self,
        key: &ServerKey,
        waiters: Vec<Reply<()>>,
        result: Result<(Codex, mpsc::Receiver<Incoming>), StartError>,
    ) {
        if let Some(slot) = self.servers.get_mut(key) {
            for deferred in std::mem::take(&mut slot.deferred) {
                deferred.fail(ProviderError::Conflict("The thread is archived".into()));
            }
        }
        self.servers.advance_generation(key);
        self.servers.forget_if_unused(key);
        self.admit_waiting();
        tokio::spawn(async move {
            if let Ok((codex, _)) = result {
                codex.close().await;
            }
            for reply in waiters {
                let _ = reply.send(Ok(()));
            }
        });
    }

    /// Loads the thread into the running app-server, resuming its Codex thread or starting one for
    /// a thread that has none. Returns its Codex id once loaded; `None` while that is under way.
    pub(super) async fn attached(
        &mut self,
        thread_id: &ThreadId,
        limit: Option<kratos_protocol::AccessLimit>,
    ) -> Result<Option<String>, ProviderError> {
        self.load(thread_id).await?;
        let key = ServerKey::Thread(thread_id.clone());
        if self.servers.is_closing_archived(&key) {
            return Err(ProviderError::Conflict("The thread is archived".into()));
        }
        if self
            .servers
            .get(&key)
            .is_some_and(|slot| matches!(slot.server, ServerState::Closing { .. }))
        {
            return Ok(None);
        }
        let thread = self.threads.get(thread_id).expect("loaded above");
        let effective = thread.settings.limited_by(limit);
        let desired_npm_cache = NpmCache::for_profile(Profile::for_settings(&effective));
        let (reload, access) = match attach_action(thread, &effective, desired_npm_cache) {
            AttachAction::Ready(native_id) => return Ok(Some(native_id)),
            AttachAction::Wait => return Ok(None),
            AttachAction::Open { reload, access } => (reload, access),
        };
        let Some(codex) = self.connection(&key)? else {
            return Ok(None);
        };
        let native_id = self
            .store
            .call({
                let thread_id = thread_id.clone();
                move |store| store.provider_thread(&thread_id)
            })
            .await?
            .native_id;
        let thread = self.threads.get_mut(thread_id).expect("loaded above");
        thread.link = Link::Attaching;
        let profile = Profile::for_settings(&effective).id().to_owned();
        let context_limit = effective.context_limit_tokens;
        let config = thread_config(
            context_limit,
            self.settings.mcp.as_ref(),
            thread_id,
            desired_npm_cache,
        );
        let folder = thread.folder.clone();
        let model = effective
            .model
            .as_ref()
            .map(|model| model.as_str().to_owned());
        let thread_id = thread_id.clone();
        self.spawn(&key, async move {
            let result = async {
                if let Some(native_id) = reload {
                    let params = types::ThreadUnsubscribeParams {
                        thread_id: native_id,
                    };
                    codex.request::<methods::ThreadUnsubscribe>(&params).await?;
                }
                open_thread(&codex, native_id, folder, model, profile, config).await
            }
            .await;
            Done::Attached {
                thread_id,
                context_limit,
                access,
                npm_cache: desired_npm_cache,
                result,
            }
        });
        Ok(None)
    }

    pub(super) async fn on_attached(
        &mut self,
        thread_id: ThreadId,
        context_limit: Option<ContextLimit>,
        access: kratos_protocol::AccessLimit,
        npm_cache: NpmCache,
        result: Result<Opened, RequestError>,
    ) {
        let Some(thread) = self.threads.get_mut(&thread_id) else {
            return;
        };
        match result {
            Ok(opened) => {
                thread.link = Link::Attached {
                    native_id: opened.native_id.clone(),
                    model: opened.model.clone(),
                    context_limit,
                    access,
                    npm_cache,
                };
                let recorded = if opened.is_new {
                    let plan = self.plan.clone();
                    let native_id = opened.native_id.clone();
                    self.write(&thread_id, move |write| {
                        write.begin_provider_session(Provider::Codex, &native_id, plan)
                    })
                    .await
                } else {
                    self.reconcile_history(&thread_id, &opened.turns).await
                };
                let discards = self
                    .threads
                    .get_mut(&thread_id)
                    .map(|thread| std::mem::take(&mut thread.discards))
                    .unwrap_or_default();
                for (message_id, reply) in discards {
                    self.discard(thread_id.clone(), message_id, reply).await;
                }
                if recorded.is_ok() {
                    self.dispatch(&thread_id).await;
                }
            }
            Err(error) => {
                let message = format!("Codex could not load the thread: {error}");
                thread.link = Link::Detached;
                if error.is_missing_rollout() {
                    for (message_id, reply) in std::mem::take(&mut thread.discards) {
                        self.settle_discard(&thread_id, message_id, None, reply)
                            .await;
                    }
                } else {
                    fail_discards(thread, &message);
                }
                self.pause_unavailable_if_waiting(&thread_id, message).await;
            }
        }
    }

    /// A fresh session keeps the history but drops approvals granted under wider access.
    pub(super) fn fork_for_access(
        &mut self,
        thread_id: &ThreadId,
        limit: Option<kratos_protocol::AccessLimit>,
    ) -> bool {
        let thread = self.threads.get_mut(thread_id).expect("thread loaded");
        let settings = thread.settings.limited_by(limit);
        let Link::Attached {
            native_id, access, ..
        } = &thread.link
        else {
            unreachable!("the caller attached this thread");
        };
        if !needs_access_fork(thread, &settings, *access) {
            return false;
        }
        let context_limit = settings.context_limit_tokens;
        let access = settings.access();
        let profile = Profile::for_settings(&settings);
        let npm_cache = NpmCache::for_profile(profile);
        let mut params: types::ThreadForkParams = wire::required(json!({
            "threadId": native_id, "ephemeral": false, "excludeTurns": true,
            "deferGoalContinuation": true,
        }));
        params.cwd = Some(thread.folder.clone());
        params.runtime_workspace_roots = Some(vec![types::AbsolutePathBuf(thread.folder.clone())]);
        params.approval_policy = Some(policy::APPROVAL_POLICY);
        params.approvals_reviewer = Some(policy::APPROVALS_REVIEWER);
        params.permissions = Some(profile.id().to_owned());
        params.model = settings.model.map(RequiredText::into_string);
        params.config = Some(thread_config(
            context_limit,
            self.settings.mcp.as_ref(),
            thread_id,
            npm_cache,
        ));
        let native_id = native_id.clone();
        thread.link = Link::Attaching;
        let key = ServerKey::Thread(thread_id.clone());
        let codex = self
            .servers
            .codex(&key)
            .expect("an attached thread's server is up");
        let thread_id = thread_id.clone();
        self.spawn(&key, async move {
            let result = codex
                .request::<methods::ThreadFork>(&params)
                .await
                .map(|forked| Opened {
                    native_id: forked.thread.id,
                    model: forked.model,
                    turns: forked.thread.turns,
                    is_new: true,
                });
            if result.is_ok()
                && let Err(error) = codex
                    .request::<methods::ThreadUnsubscribe>(&types::ThreadUnsubscribeParams {
                        thread_id: native_id,
                    })
                    .await
            {
                eprintln!("could not unsubscribe the previous Codex session: {error}");
            }
            Done::Attached {
                thread_id,
                context_limit,
                access,
                npm_cache,
                result,
            }
        });
        true
    }

    /// Loads each thread waiting on Codex's history, starting Codex when it is down. A thread
    /// keeps its place while Codex starts; a start that fails leaves it for the user to settle.
    pub(super) async fn reconcile_waiting(&mut self) {
        for thread_id in std::mem::take(&mut self.reconcile) {
            let key = ServerKey::Thread(thread_id.clone());
            let waits_for_codex = matches!(self.attached(&thread_id, None).await, Ok(None))
                && (self
                    .servers
                    .get(&key)
                    .is_some_and(|slot| matches!(slot.server, ServerState::Starting))
                    || self.servers.waits(&key));
            if waits_for_codex {
                self.reconcile.push(thread_id);
            }
        }
    }

    /// Settles each message whose delivery was uncertain against Codex's history: a message the
    /// history holds was accepted. One the history lacks stays uncertain for the user (D11). Once
    /// nothing uncertain is left, the pause lifts, unless messages wait: the turn that took the
    /// message ended with the Codex that ran it, so it counts as interrupted.
    pub(super) async fn reconcile_history(
        &mut self,
        thread_id: &ThreadId,
        turns: &[types::Turn],
    ) -> Result<(), ProviderError> {
        let found: Vec<(kratos_protocol::MessageId, TurnId)> = self
            .store
            .call({
                let thread_id = thread_id.clone();
                move |store| store.pending_messages(&thread_id)
            })
            .await?
            .into_iter()
            .filter(|message| matches!(message.status, MessageStatus::Unknown { .. }))
            .filter_map(|message| {
                wire::turn_with_message(turns, message.id.as_str())
                    .map(|turn| (message.id, TurnId::new(turn.id.clone())))
            })
            .collect();
        if found.is_empty() {
            return Ok(());
        }
        self.write(thread_id, move |write| {
            queue::settle_from_history(write, found)
        })
        .await
    }

    pub(super) async fn detach(&mut self, thread_id: &ThreadId, error: &str) {
        let Some(thread) = self.threads.get_mut(thread_id) else {
            return;
        };
        thread.link = Link::Detached;
        fail_discards(thread, &format!("Codex could not load the thread: {error}"));
        let mut sending = std::mem::take(&mut thread.steering);
        if let Turn::Starting { message_id, .. } = &thread.turn {
            sending.insert(message_id.clone());
        }
        let mut unfinished = Unfinished {
            sending: sending.into_iter().collect(),
            requests: self.requests.close(thread_id, |_| true),
            ..Unfinished::default()
        };
        if let Some((turn_id, work)) = thread.turn.end_running() {
            unfinished.running_turn = Some(EndingTurn {
                id: turn_id,
                stopped: work.stop_id.is_some(),
                changes: work.changes.finish(),
                context: work.context,
            });
        }
        thread.file_items.clear();
        self.end_start(thread_id);
        let reason = EndReason::Exited(error.to_owned());
        let _ = self
            .write(thread_id, move |write| {
                recovery::settle(write, unfinished, reason)
            })
            .await;
    }

    pub(super) async fn on_exit(&mut self, key: ServerKey, exit: Exit) {
        self.servers.advance_generation(&key);
        let slot = self.servers.slot(&key);
        let ended = std::mem::replace(&mut slot.server, ServerState::Down);
        let archived = matches!(
            ended,
            ServerState::Closing {
                reason: CloseReason::Archived,
                ..
            }
        );
        match ended {
            ServerState::Closing {
                reason: CloseReason::Idle | CloseReason::Archived,
                ..
            } => slot.restarts.reset(),
            ServerState::Closing {
                reason: CloseReason::StopTimeout | CloseReason::WriteFailed,
                ..
            } => slot.restarts.failed(),
            ServerState::Up(_)
            | ServerState::Down
            | ServerState::Starting
            | ServerState::ClosingStart(_) => slot.restarts.exited(),
        }
        self.settle_deferred_on_exit(&key, archived);
        if let ServerKey::Thread(thread_id) = &key {
            self.detach(thread_id, &exit.to_string()).await;
            if !archived {
                self.dispatch(thread_id).await;
            }
        }
        self.servers.forget_if_unused(&key);
        self.admit_waiting();
    }

    fn settle_deferred_on_exit(&mut self, key: &ServerKey, archived: bool) {
        let Some(slot) = self.servers.get_mut(key) else {
            return;
        };
        if slot.deferred.is_empty() {
            return;
        }
        if archived {
            for deferred in std::mem::take(&mut slot.deferred) {
                deferred.fail(ProviderError::Conflict("The thread is archived".into()));
            }
            return;
        }
        if let Err(wait) = slot.restarts.may_start() {
            for deferred in std::mem::take(&mut slot.deferred) {
                deferred.fail(backoff_error(wait));
            }
        } else {
            self.servers.wait(key);
        }
    }

    pub(super) async fn stop_server(&mut self, key: &ServerKey, reason: &str) {
        if let Some(codex) = self.servers.begin_close(key, CloseReason::WriteFailed) {
            eprintln!("closing Codex for {key:?}: {reason}");
            tokio::spawn(async move { codex.close().await });
        }
    }

    pub(super) async fn close_all(&mut self) {
        self.servers.clear_waiting();
        let (closes, pending_starts) = self.take_servers_for_shutdown();
        futures_util::future::join_all(closes.into_iter().map(|codex| async move {
            codex.close().await;
        }))
        .await;
        self.drain_pending_starts(pending_starts).await;
    }

    fn take_servers_for_shutdown(&mut self) -> (Vec<Codex>, PendingStarts) {
        let mut closes = Vec::new();
        let mut pending_starts = HashMap::new();
        for key in self.servers.keys() {
            let Some(slot) = self.servers.get_mut(&key) else {
                continue;
            };
            let archived = slot.is_closing_archived();
            for deferred in std::mem::take(&mut slot.deferred) {
                let error = if archived {
                    ProviderError::Conflict("The thread is archived".into())
                } else {
                    ProviderError::Stopped
                };
                deferred.fail(error);
            }
            let generation = slot.generation;
            match std::mem::replace(&mut slot.server, ServerState::Down) {
                ServerState::Up(running) => closes.push(running.codex),
                ServerState::Closing { codex, .. } => closes.push(codex),
                ServerState::Starting => {
                    pending_starts.insert((key, generation), Vec::new());
                }
                ServerState::ClosingStart(waiters) => {
                    pending_starts.insert((key, generation), waiters);
                }
                ServerState::Down => {}
            }
        }
        (closes, pending_starts)
    }

    async fn drain_pending_starts(&mut self, mut pending_starts: PendingStarts) {
        while !pending_starts.is_empty() {
            let Some(completion) = self.completions.recv().await else {
                break;
            };
            if matches!(completion.done, Done::Connected { .. })
                && let Some(waiters) =
                    pending_starts.remove(&(completion.key, completion.generation))
            {
                if let Done::Connected {
                    result: Ok((codex, _)),
                } = completion.done
                {
                    codex.close().await;
                }
                for reply in waiters {
                    let _ = reply.send(Ok(()));
                }
            } else {
                completion.done.discard_stale().await;
            }
        }
    }

    /// The thread's state, read from the store the first time the actor sees the thread.
    pub(super) async fn load(&mut self, thread_id: &ThreadId) -> Result<(), ProviderError> {
        if self.threads.contains_key(thread_id) {
            return Ok(());
        }
        let stored = self
            .store
            .call({
                let thread_id = thread_id.clone();
                move |store| store.provider_thread(&thread_id)
            })
            .await
            .map_err(|error| match error {
                kratos_store::StoreError::UnknownThread(id) => ProviderError::UnknownThread(id),
                other => ProviderError::Store(other),
            })?;
        if stored.thread.provider != Provider::Codex {
            return Err(ProviderError::Conflict(format!(
                "Thread {thread_id} is not a Codex thread"
            )));
        }
        self.threads.insert(
            thread_id.clone(),
            ThreadState::new(stored.folder, stored.settings),
        );
        Ok(())
    }
}

pub(super) async fn connect_ready(
    launch: Launch,
    capabilities: types::InitializeCapabilities,
) -> Result<(Codex, mpsc::Receiver<Incoming>), StartError> {
    #[cfg(windows)]
    let cwd = launch.cwd.clone();
    let (codex, incoming) = connect(launch, capabilities).await?;
    #[cfg(windows)]
    {
        let mut incoming = incoming;
        if let Err(error) = super::sandbox::prepare(&codex, &mut incoming, cwd).await {
            codex.close().await;
            return Err(StartError::Sandbox(error));
        }
        Ok((codex, incoming))
    }
    #[cfg(not(windows))]
    Ok((codex, incoming))
}

enum AttachAction {
    Ready(String),
    Wait,
    Open {
        reload: Option<String>,
        access: kratos_protocol::AccessLimit,
    },
}

fn needs_access_fork(
    thread: &ThreadState,
    effective: &kratos_protocol::ThreadSettings,
    session_access: kratos_protocol::AccessLimit,
) -> bool {
    thread.turn_settings.is_some() && !effective.access().covers(session_access)
}

/// Codex applies a context limit and `shell_environment_policy` only when it loads the thread, so
/// a thread whose limit or npm cache scope changed is unloaded and loaded again unless a pending
/// access-reduction fork is about to replace the session.
fn attach_action(
    thread: &ThreadState,
    effective: &kratos_protocol::ThreadSettings,
    desired_npm_cache: NpmCache,
) -> AttachAction {
    match &thread.link {
        Link::Attached {
            native_id,
            context_limit,
            access,
            npm_cache,
            ..
        } => {
            let matches =
                *context_limit == effective.context_limit_tokens && *npm_cache == desired_npm_cache;
            if needs_access_fork(thread, effective, *access) || matches {
                AttachAction::Ready(native_id.clone())
            } else {
                AttachAction::Open {
                    reload: Some(native_id.clone()),
                    access: *access,
                }
            }
        }
        Link::Attaching => AttachAction::Wait,
        Link::Detached => AttachAction::Open {
            reload: None,
            access: thread.turn_settings().access(),
        },
    }
}

fn fail_discards(thread: &mut ThreadState, error: &str) {
    for (_, reply) in std::mem::take(&mut thread.discards) {
        let _ = reply.send(Err(ProviderError::Unavailable(error.to_owned())));
    }
}

/// Resumes the Codex thread `native_id`, or starts one in `folder`, with every turn's approvals
/// routed to Kratos.
async fn open_thread(
    codex: &Codex,
    native_id: Option<String>,
    folder: String,
    model: Option<String>,
    profile: String,
    config: serde_json::Map<String, serde_json::Value>,
) -> Result<Opened, RequestError> {
    let config = Some(config);
    match native_id {
        Some(native_id) => {
            let mut params: types::ThreadResumeParams =
                wire::required(json!({ "threadId": native_id }));
            params.cwd = Some(folder);
            params.model = model;
            params.approval_policy = Some(policy::APPROVAL_POLICY);
            params.approvals_reviewer = Some(policy::APPROVALS_REVIEWER);
            params.permissions = Some(profile);
            params.config = config;
            let resumed = codex.request::<methods::ThreadResume>(&params).await?;
            Ok(Opened {
                native_id: resumed.thread.id,
                model: resumed.model,
                turns: resumed.thread.turns,
                is_new: false,
            })
        }
        None => {
            let params = types::ThreadStartParams {
                cwd: Some(folder),
                model,
                approval_policy: Some(policy::APPROVAL_POLICY),
                approvals_reviewer: Some(policy::APPROVALS_REVIEWER),
                permissions: Some(profile),
                config,
                ephemeral: Some(false),
                ..types::ThreadStartParams::default()
            };
            let started = codex.request::<methods::ThreadStart>(&params).await?;
            Ok(Opened {
                native_id: started.thread.id,
                model: started.model,
                turns: started.thread.turns,
                is_new: true,
            })
        }
    }
}

async fn forward(
    key: ServerKey,
    generation: u64,
    mut incoming: mpsc::Receiver<Incoming>,
    frames: mpsc::Sender<Frame>,
) {
    while let Some(incoming) = incoming.recv().await {
        let frame = Frame {
            key: key.clone(),
            generation,
            incoming,
        };
        if frames.send(frame).await.is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kratos_variables_are_found_in_any_case() {
        for name in ["KRATOS_HOME", "kratos_token", "Kratos_Port"] {
            assert!(is_kratos_variable(std::ffi::OsStr::new(name)), "{name}");
        }
        for name in ["PATH", "KRATOSX", "MY_KRATOS_HOME"] {
            assert!(!is_kratos_variable(std::ffi::OsStr::new(name)), "{name}");
        }
    }

    #[test]
    fn app_server_launch_does_not_override_npm_config_cache() {
        // Catches setting `npm_config_cache` process-wide on the Codex app-server, which leaks the
        // sandbox-writable temp cache into Full access threads and account/MCP processes.
        let settings = CodexSettings {
            program: "codex".into(),
            extra_args: Vec::new(),
            env_set: Vec::new(),
            server_folder: std::path::PathBuf::from("."),
            protected: super::super::profiles::ProtectedFolders::new(
                std::path::PathBuf::from(".kratos"),
                None,
                None,
            ),
            stop_timeout: Duration::from_secs(5),
            request_timeout: Duration::from_secs(5),
            platform: kratos_command_safety::DangerousCommandPlatform::Posix,
            mcp: None,
        };
        let launched = launch(&settings);
        assert!(
            launched
                .env_set
                .iter()
                .all(|(name, _)| !name.eq_ignore_ascii_case("npm_config_cache")),
            "launch must not set npm_config_cache: {:?}",
            launched.env_set
        );
    }

    #[test]
    fn restarts_clears_started_at_after_exit_and_failure() {
        let mut restarts = Restarts::default();
        restarts.started();
        assert!(restarts.started_at.is_some());
        restarts.exited();
        assert!(restarts.started_at.is_none());
        assert!(restarts.in_backoff());

        restarts.started();
        assert!(restarts.started_at.is_some());
        restarts.failed();
        assert!(restarts.started_at.is_none());
    }
}
