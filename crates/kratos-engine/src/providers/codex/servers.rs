//! One unloaded Codex 0.166 app-server on Windows used a 78 MB working set. Loaded threads can use more.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use kratos_codex_client::Codex;
use kratos_protocol::ThreadId;

use super::ProviderError;
use super::actor::{DeferrableCommand, Reply};
use super::connection::Restarts;
use super::room::archived_error;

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

/// Why Kratos closes a server that the thread may still use. An archived thread's server closes
/// in [`ServerState::ClosingArchived`] instead, since nothing may start it again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CloseReason {
    Idle,
    StopTimeout,
    WriteFailed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TerminalCheck {
    NotAsked,
    Asking,
    KeepAlive,
}

/// Counts one request sent to a running server, so the idle sweep does not close it mid-request.
#[derive(Clone)]
pub(super) struct OutstandingRequest {
    _token: Arc<()>,
}

pub(super) struct RunningServer {
    pub codex: Codex,
    /// When the process connected. An exit soon after counts as a failed start.
    pub started_at: Instant,
    pub last_used: Instant,
    pub terminal_check: TerminalCheck,
    outstanding: Arc<()>,
}

impl RunningServer {
    pub(super) fn new(codex: Codex) -> Self {
        Self {
            codex,
            started_at: Instant::now(),
            last_used: Instant::now(),
            terminal_check: TerminalCheck::NotAsked,
            outstanding: Arc::new(()),
        }
    }

    pub(super) fn codex_for_request(&self) -> (Codex, OutstandingRequest) {
        let request = OutstandingRequest {
            _token: self.outstanding.clone(),
        };
        (self.codex.clone(), request)
    }

    pub(super) fn has_outstanding_requests(&self) -> bool {
        Arc::strong_count(&self.outstanding) > 1
    }
}

/// `deferred` holds the commands that wait for the server to be up. Only a state that leads to
/// `Up` holds them; an archived thread's server refuses them.
pub(super) enum ServerState {
    Down,
    /// Down while [`MAX_SERVERS`] run. `place` orders the slots that wait, oldest first.
    WaitingForRoom {
        place: u64,
        deferred: Vec<DeferrableCommand>,
    },
    Starting {
        deferred: Vec<DeferrableCommand>,
    },
    /// The thread was archived while its server started. The server closes once it connects,
    /// and then `waiters` are answered.
    StartingThenArchived {
        waiters: Vec<Reply<()>>,
    },
    Up(RunningServer),
    Closing {
        codex: Codex,
        started_at: Instant,
        reason: CloseReason,
        deferred: Vec<DeferrableCommand>,
    },
    ClosingArchived {
        codex: Codex,
    },
}

pub(super) struct Slot {
    pub server: ServerState,
    pub generation: u64,
    pub restarts: Restarts,
}

impl Slot {
    fn new() -> Slot {
        Slot {
            server: ServerState::Down,
            generation: 0,
            restarts: Restarts::default(),
        }
    }

    pub(super) fn is_live(&self) -> bool {
        !matches!(
            self.server,
            ServerState::Down | ServerState::WaitingForRoom { .. }
        )
    }
}

#[derive(Default)]
pub(super) struct Servers {
    slots: HashMap<ServerKey, Slot>,
    last_generation: u64,
    last_waiting_place: u64,
}

impl Servers {
    pub(super) fn next_waiting_place(&mut self) -> u64 {
        self.last_waiting_place += 1;
        self.last_waiting_place
    }

    /// Puts a down server in line for room to start.
    pub(super) fn wait(&mut self, key: &ServerKey) {
        let place = self.next_waiting_place();
        let slot = self.slot(key);
        if matches!(slot.server, ServerState::Down) {
            slot.server = ServerState::WaitingForRoom {
                place,
                deferred: Vec::new(),
            };
        }
    }

    pub(super) fn next_waiting(&self) -> Option<ServerKey> {
        self.slots
            .iter()
            .filter_map(|(key, slot)| match slot.server {
                ServerState::WaitingForRoom { place, .. } => Some((place, key)),
                _ => None,
            })
            .min_by_key(|(place, _)| *place)
            .map(|(_, key)| key.clone())
    }

    pub(super) fn anyone_waits(&self) -> bool {
        self.slots
            .values()
            .any(|slot| matches!(slot.server, ServerState::WaitingForRoom { .. }))
    }

    pub(super) fn waits(&self, key: &ServerKey) -> bool {
        self.slots
            .get(key)
            .is_some_and(|slot| matches!(slot.server, ServerState::WaitingForRoom { .. }))
    }

    /// Holds `command` until the server is up. An archived thread's server refuses it.
    pub(super) fn defer(&mut self, key: &ServerKey, command: DeferrableCommand) {
        match &mut self.slot(key).server {
            ServerState::WaitingForRoom { deferred, .. }
            | ServerState::Starting { deferred }
            | ServerState::Closing { deferred, .. } => deferred.push(command),
            ServerState::StartingThenArchived { .. } | ServerState::ClosingArchived { .. } => {
                command.fail(archived_error());
            }
            ServerState::Down | ServerState::Up(_) => {
                command.fail(ProviderError::Unavailable("Codex is not running".into()));
            }
        }
    }

    /// Marks the server starting, keeping the commands that waited for room.
    pub(super) fn begin_start(&mut self, key: &ServerKey) {
        self.advance_generation(key);
        let slot = self.slot(key);
        let deferred = match &mut slot.server {
            ServerState::WaitingForRoom { deferred, .. } => std::mem::take(deferred),
            ServerState::Down
            | ServerState::Starting { .. }
            | ServerState::StartingThenArchived { .. }
            | ServerState::Up(_)
            | ServerState::Closing { .. }
            | ServerState::ClosingArchived { .. } => Vec::new(),
        };
        slot.server = ServerState::Starting { deferred };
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
            | ServerState::WaitingForRoom { .. }
            | ServerState::Starting { .. }
            | ServerState::StartingThenArchived { .. }
            | ServerState::Closing { .. }
            | ServerState::ClosingArchived { .. } => None,
        }
    }

    pub(super) fn running_mut(&mut self, key: &ServerKey) -> Option<&mut RunningServer> {
        match &mut self.slots.get_mut(key)?.server {
            ServerState::Up(running) => Some(running),
            ServerState::Down
            | ServerState::WaitingForRoom { .. }
            | ServerState::Starting { .. }
            | ServerState::StartingThenArchived { .. }
            | ServerState::Closing { .. }
            | ServerState::ClosingArchived { .. } => None,
        }
    }

    pub(super) fn take_starting_then_archived(
        &mut self,
        key: &ServerKey,
    ) -> Option<Vec<Reply<()>>> {
        let slot = self.slots.get_mut(key)?;
        let ServerState::StartingThenArchived { waiters } = &mut slot.server else {
            return None;
        };
        let waiters = std::mem::take(waiters);
        slot.server = ServerState::Down;
        Some(waiters)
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

    pub(super) fn codex_for_request(&self, key: &ServerKey) -> Option<(Codex, OutstandingRequest)> {
        self.running(key).map(RunningServer::codex_for_request)
    }

    pub(super) fn any_up(&self) -> Option<(ServerKey, Codex, OutstandingRequest)> {
        let up = |key: &ServerKey| {
            self.codex_for_request(key)
                .map(|(codex, request)| (key.clone(), codex, request))
        };
        up(&ServerKey::Account).or_else(|| self.slots.keys().find_map(up))
    }

    pub(super) fn begin_close(&mut self, key: &ServerKey, reason: CloseReason) -> Option<Codex> {
        let running = self.running(key)?;
        let (codex, started_at) = (running.codex.clone(), running.started_at);
        self.slot(key).server = ServerState::Closing {
            codex: codex.clone(),
            started_at,
            reason,
            deferred: Vec::new(),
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
                && running.terminal_check == TerminalCheck::KeepAlive
            {
                running.terminal_check = TerminalCheck::NotAsked;
            }
        }
    }

    pub(super) fn recheck_busy_unused(&mut self, now: Instant) {
        for (key, slot) in &mut self.slots {
            if let ServerState::Up(running) = &mut slot.server
                && running.terminal_check == TerminalCheck::KeepAlive
                && now.duration_since(running.last_used) >= key.idle_close()
            {
                running.terminal_check = TerminalCheck::NotAsked;
            }
        }
    }

    pub(super) fn up_by_age(&self) -> Vec<ServerKey> {
        let mut up: Vec<(&ServerKey, Instant)> = self
            .slots
            .iter()
            .filter_map(|(key, slot)| match &slot.server {
                ServerState::Up(running) if running.terminal_check == TerminalCheck::NotAsked => {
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
            matches!(slot.server, ServerState::Down) && !slot.restarts.in_backoff()
        });
        if unused {
            self.slots.remove(key);
        }
    }
}
