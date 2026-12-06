//! One unloaded Codex 0.166 app-server on Windows used a 78 MB working set. Loaded threads can use more.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use kratos_codex_client::Codex;
use kratos_protocol::ThreadId;

use super::actor::{DeferredCommand, Reply};
use super::connection::Restarts;

pub(super) const MAX_SERVERS: usize = 8;
pub(super) const THREAD_IDLE_CLOSE: Duration = Duration::from_secs(30 * 60);
pub(super) const ACCOUNT_IDLE_CLOSE: Duration = Duration::from_secs(60);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum ServerKey {
    Thread(ThreadId),
    Account,
}

impl ServerKey {
    pub(super) fn idle_close(&self) -> Duration {
        match self {
            ServerKey::Thread(_) => THREAD_IDLE_CLOSE,
            ServerKey::Account => ACCOUNT_IDLE_CLOSE,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CloseReason {
    Idle,
    Archived,
    StopTimeout,
    WriteFailed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TerminalCheck {
    NotAsked,
    Asking,
    KeepAlive,
}

#[derive(Clone)]
pub(super) struct RequestGuard {
    _token: Arc<()>,
}

pub(super) struct RunningServer {
    pub codex: Codex,
    pub last_used: Instant,
    pub terminals: TerminalCheck,
    outstanding: Arc<()>,
}

impl RunningServer {
    pub(super) fn new(codex: Codex) -> Self {
        Self {
            codex,
            last_used: Instant::now(),
            terminals: TerminalCheck::NotAsked,
            outstanding: Arc::new(()),
        }
    }

    pub(super) fn request_guard(&self) -> RequestGuard {
        RequestGuard {
            _token: self.outstanding.clone(),
        }
    }

    pub(super) fn has_outstanding_requests(&self) -> bool {
        Arc::strong_count(&self.outstanding) > 1
    }
}

pub(super) enum ServerState {
    Down,
    Starting,
    ClosingStart(Vec<Reply<()>>),
    Up(RunningServer),
    Closing { codex: Codex, reason: CloseReason },
}

pub(super) struct Slot {
    pub server: ServerState,
    pub generation: u64,
    pub restarts: Restarts,
    pub deferred: Vec<DeferredCommand>,
}

impl Slot {
    fn new() -> Slot {
        Slot {
            server: ServerState::Down,
            generation: 0,
            restarts: Restarts::default(),
            deferred: Vec::new(),
        }
    }

    pub(super) fn has_pending_requests(&self) -> bool {
        !self.deferred.is_empty()
            || matches!(
                &self.server,
                ServerState::Up(running) if running.has_outstanding_requests()
            )
    }

    pub(super) fn is_live(&self) -> bool {
        !matches!(self.server, ServerState::Down)
    }

    pub(super) fn is_closing_archived(&self) -> bool {
        matches!(
            self.server,
            ServerState::ClosingStart(_)
                | ServerState::Closing {
                    reason: CloseReason::Archived,
                    ..
                }
        )
    }
}

#[derive(Default)]
pub(super) struct Servers {
    slots: HashMap<ServerKey, Slot>,
    last_generation: u64,
    waiting: VecDeque<ServerKey>,
}

impl Servers {
    pub(super) fn wait(&mut self, key: &ServerKey) {
        if !self.waiting.contains(key) {
            self.waiting.push_back(key.clone());
        }
    }

    pub(super) fn next_waiting(&mut self) -> Option<ServerKey> {
        self.waiting.pop_front()
    }

    pub(super) fn anyone_waits(&self) -> bool {
        !self.waiting.is_empty()
    }

    pub(super) fn waits(&self, key: &ServerKey) -> bool {
        self.waiting.contains(key)
    }

    pub(super) fn cancel_wait(&mut self, key: &ServerKey) {
        self.waiting.retain(|queued| queued != key);
    }

    pub(super) fn clear_waiting(&mut self) {
        self.waiting.clear();
    }

    pub(super) fn slot(&mut self, key: &ServerKey) -> &mut Slot {
        self.slots.entry(key.clone()).or_insert_with(Slot::new)
    }

    pub(super) fn get(&self, key: &ServerKey) -> Option<&Slot> {
        self.slots.get(key)
    }

    pub(super) fn get_mut(&mut self, key: &ServerKey) -> Option<&mut Slot> {
        self.slots.get_mut(key)
    }

    pub(super) fn running(&self, key: &ServerKey) -> Option<&RunningServer> {
        match &self.slots.get(key)?.server {
            ServerState::Up(running) => Some(running),
            ServerState::Down
            | ServerState::Starting
            | ServerState::ClosingStart(_)
            | ServerState::Closing { .. } => None,
        }
    }

    pub(super) fn running_mut(&mut self, key: &ServerKey) -> Option<&mut RunningServer> {
        match &mut self.slots.get_mut(key)?.server {
            ServerState::Up(running) => Some(running),
            ServerState::Down
            | ServerState::Starting
            | ServerState::ClosingStart(_)
            | ServerState::Closing { .. } => None,
        }
    }

    pub(super) fn is_closing_archived(&self, key: &ServerKey) -> bool {
        self.slots.get(key).is_some_and(Slot::is_closing_archived)
    }

    pub(super) fn take_closing_start(&mut self, key: &ServerKey) -> Option<Vec<Reply<()>>> {
        let slot = self.slots.get_mut(key)?;
        if !matches!(slot.server, ServerState::ClosingStart(_)) {
            return None;
        }
        match std::mem::replace(&mut slot.server, ServerState::Down) {
            ServerState::ClosingStart(waiters) => Some(waiters),
            _ => None,
        }
    }

    pub(super) fn generation(&self, key: &ServerKey) -> u64 {
        self.slots.get(key).map_or(0, |slot| slot.generation)
    }

    pub(super) fn advance_generation(&mut self, key: &ServerKey) {
        self.last_generation += 1;
        let generation = self.last_generation;
        self.slot(key).generation = generation;
    }

    pub(super) fn codex(&self, key: &ServerKey) -> Option<Codex> {
        self.running(key).map(|running| running.codex.clone())
    }

    pub(super) fn codex_with_guard(&self, key: &ServerKey) -> Option<(Codex, RequestGuard)> {
        self.running(key)
            .map(|running| (running.codex.clone(), running.request_guard()))
    }

    pub(super) fn any_up(&self) -> Option<(ServerKey, Codex, RequestGuard)> {
        let up = |key: &ServerKey| {
            self.codex_with_guard(key)
                .map(|(codex, guard)| (key.clone(), codex, guard))
        };
        up(&ServerKey::Account).or_else(|| self.slots.keys().find_map(up))
    }

    pub(super) fn begin_close(&mut self, key: &ServerKey, reason: CloseReason) -> Option<Codex> {
        let codex = self.codex(key)?;
        self.slot(key).server = ServerState::Closing {
            codex: codex.clone(),
            reason,
        };
        Some(codex)
    }

    pub(super) fn live(&self) -> usize {
        self.slots.values().filter(|slot| slot.is_live()).count()
    }

    pub(super) fn keys(&self) -> Vec<ServerKey> {
        self.slots.keys().cloned().collect()
    }

    pub(super) fn recheck_busy(&mut self) {
        for slot in self.slots.values_mut() {
            if let ServerState::Up(running) = &mut slot.server
                && running.terminals == TerminalCheck::KeepAlive
            {
                running.terminals = TerminalCheck::NotAsked;
            }
        }
    }

    pub(super) fn recheck_busy_unused(&mut self, now: Instant) {
        for (key, slot) in &mut self.slots {
            if let ServerState::Up(running) = &mut slot.server
                && running.terminals == TerminalCheck::KeepAlive
                && now.duration_since(running.last_used) >= key.idle_close()
            {
                running.terminals = TerminalCheck::NotAsked;
            }
        }
    }

    pub(super) fn up_by_age(&self) -> Vec<ServerKey> {
        let mut up: Vec<(&ServerKey, Instant)> = self
            .slots
            .iter()
            .filter_map(|(key, slot)| match &slot.server {
                ServerState::Up(running) if running.terminals == TerminalCheck::NotAsked => {
                    Some((key, running.last_used))
                }
                _ => None,
            })
            .collect();
        up.sort_by_key(|(_, used)| *used);
        up.into_iter().map(|(key, _)| key.clone()).collect()
    }

    pub(super) fn forget_if_unused(&mut self, key: &ServerKey) {
        let unused = self.slots.get(key).is_some_and(|slot| {
            matches!(slot.server, ServerState::Down)
                && slot.deferred.is_empty()
                && !slot.restarts.in_backoff()
        });
        if unused {
            self.slots.remove(key);
        }
    }
}
