//! The usage scheduler's durable plans to carry on turns that stopped at a usage limit (D39).
//!
//! A thread has at most one open continuation, `scheduled` or `awaitingUser`, which a unique index
//! enforces. Sending one queues its message and marks it `sent` in the same write, so a crash
//! between the two cannot send the continuation twice.

use kratos_protocol::{
    Continuation, ContinuationId, ContinuationState, MessageId, MessageInput, MessageOrigin,
    PauseReason, Provider, ThreadEventBody, ThreadId, Timestamp, TurnId,
};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::columns::{
    from_column, optional_timestamp_column, provider_name, required_column, to_column, unreadable,
};
use crate::{Enqueued, QueuePlace, Store, StoreError, ThreadWrite};

impl ThreadWrite<'_> {
    /// Records a new continuation. A previously planned source turn returns false, including one
    /// already sent or cancelled. `Err(Sqlite)` when another source turn still has an open plan.
    pub fn add_continuation(&mut self, continuation: Continuation) -> Result<bool, StoreError> {
        self.require_active_thread()?;
        if has_continuation(&self.transaction, self.thread_id(), &continuation.turn_id)? {
            return Ok(false);
        }
        let (state, detail, message_id) = state_columns(&continuation.state);
        self.transaction.execute(
            "INSERT INTO continuations (id, thread_id, turn_id, waits_on, resets_at, state, detail,
               message_id, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)",
            params![
                continuation.id.as_str(),
                self.thread_id().as_str(),
                continuation.turn_id.as_str(),
                to_column(&continuation.waits_on),
                continuation.resets_at.as_ref().map(Timestamp::as_str),
                state,
                detail,
                message_id,
                self.at().as_str(),
            ],
        )?;
        self.append(ThreadEventBody::ContinuationChanged { continuation })?;
        Ok(true)
    }

    /// Replaces an open continuation's reset time and state and records the change. Returns
    /// `None`, writing nothing, when the continuation is no longer open: a stale timer or a late
    /// request then changes nothing.
    pub fn update_continuation(
        &mut self,
        id: &ContinuationId,
        resets_at: Option<Timestamp>,
        state: ContinuationState,
    ) -> Result<Option<Continuation>, StoreError> {
        self.require_active_thread()?;
        let (name, detail, message_id) = state_columns(&state);
        let updated = self.transaction.execute(
            &format!(
                "UPDATE continuations SET resets_at = ?1, state = ?2, detail = ?3, message_id = ?4,
                   updated_at = ?5
                 WHERE id = ?6 AND thread_id = ?7 AND state IN ({OPEN})"
            ),
            params![
                resets_at.as_ref().map(Timestamp::as_str),
                name,
                detail,
                message_id,
                self.at().as_str(),
                id.as_str(),
                self.thread_id().as_str(),
            ],
        )?;
        if updated == 0 {
            return Ok(None);
        }
        let continuation = continuation(&self.transaction, id)?
            .map(|(_, continuation)| continuation)
            .expect("the continuation was just updated");
        self.append(ThreadEventBody::ContinuationChanged {
            continuation: continuation.clone(),
        })?;
        Ok(Some(continuation))
    }

    /// Queues the continuation's message ahead of every waiting message and marks it sent, in this
    /// one write. Returns `None`, writing nothing, when the continuation is no longer open.
    /// `Err(UnknownContinuation)` when this thread has no such continuation.
    pub fn send_continuation(
        &mut self,
        id: &ContinuationId,
        message_id: &MessageId,
        input: Vec<MessageInput>,
        max_pending: usize,
    ) -> Result<Option<Enqueued>, StoreError> {
        let Some((_, open)) =
            continuation(&self.transaction, id)?.filter(|(owner, _)| owner == self.thread_id())
        else {
            return Err(StoreError::UnknownContinuation(id.clone()));
        };
        if !is_open(&open.state) {
            return Ok(None);
        }
        let lifecycle = self.provider_thread()?.lifecycle;
        let is_source_pause = matches!(lifecycle.pause_reason(), Some(PauseReason::UsageLimit { turn_id, .. }) if *turn_id == open.turn_id);
        if lifecycle.running_turn().is_some() || !is_source_pause {
            return Ok(None);
        }
        let origin = MessageOrigin::Continuation {
            continuation_id: id.clone(),
        };
        let enqueued =
            self.enqueue_message(message_id, input, origin, QueuePlace::Front, max_pending)?;
        if let Enqueued::Added(message) = &enqueued {
            let state = ContinuationState::Sent {
                message_id: message.id.clone(),
            };
            self.update_continuation(id, open.resets_at, state)?;
        }
        Ok(Some(enqueued))
    }

    /// The thread's open continuation, as this write sees it.
    pub fn open_continuation(&self) -> Result<Option<Continuation>, StoreError> {
        open_continuation(&self.transaction, self.thread_id())
    }
}

impl Store {
    /// Durable quota stops whose report was lost before the scheduler recorded a plan. Terminal
    /// plans also count, so recovery cannot recreate a sent or cancelled continuation.
    pub fn unplanned_usage_stops(
        &self,
        provider: Provider,
    ) -> Result<Vec<(ThreadId, TurnId)>, StoreError> {
        let mut statement = self.connection.prepare_cached(
            "SELECT id, paused FROM threads
             WHERE provider = ?1 AND paused IS NOT NULL AND running_turn IS NULL
               AND archived_at IS NULL
             ORDER BY rowid",
        )?;
        let rows = statement.query_map([provider_name(provider)], |row| {
            let pause: Option<PauseReason> = from_column(row, 1)?;
            Ok(match pause {
                Some(PauseReason::UsageLimit { turn_id, .. }) => {
                    Some((ThreadId::new(row.get(0)?), turn_id))
                }
                _ => None,
            })
        })?;
        let mut stops = Vec::new();
        for row in rows {
            if let Some((thread_id, turn_id)) = row?
                && !has_continuation(&self.connection, &thread_id, &turn_id)?
            {
                stops.push((thread_id, turn_id));
            }
        }
        Ok(stops)
    }

    pub fn continuation(
        &self,
        id: &ContinuationId,
    ) -> Result<Option<(ThreadId, Continuation)>, StoreError> {
        continuation(&self.connection, id)
    }

    /// Every open continuation, for re-arming the scheduler's timers after a restart (L6).
    pub fn open_continuations(&self) -> Result<Vec<(ThreadId, Continuation)>, StoreError> {
        let mut statement = self.connection.prepare_cached(&format!(
            "SELECT {COLUMNS} FROM continuations WHERE state IN ({OPEN})
             ORDER BY created_at, rowid"
        ))?;
        let rows = statement.query_map([], continuation_from_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

const COLUMNS: &str = "thread_id, id, turn_id, waits_on, resets_at, state, detail, message_id";

/// The states of an open continuation. [`is_open`] and the `open_continuation_per_thread` index in
/// migration 5, which has shipped and cannot change, name the same states.
const OPEN: &str = "'scheduled', 'awaitingUser'";

fn has_continuation(
    connection: &Connection,
    thread_id: &ThreadId,
    turn_id: &TurnId,
) -> Result<bool, StoreError> {
    Ok(connection.query_row(
        "SELECT EXISTS (SELECT 1 FROM continuations WHERE thread_id = ?1 AND turn_id = ?2)",
        params![thread_id.as_str(), turn_id.as_str()],
        |row| row.get(0),
    )?)
}

fn continuation(
    connection: &Connection,
    id: &ContinuationId,
) -> Result<Option<(ThreadId, Continuation)>, StoreError> {
    let row = connection
        .query_row(
            &format!("SELECT {COLUMNS} FROM continuations WHERE id = ?1"),
            [id.as_str()],
            continuation_from_row,
        )
        .optional()?;
    Ok(row)
}

fn open_continuation(
    connection: &Connection,
    thread_id: &ThreadId,
) -> Result<Option<Continuation>, StoreError> {
    let row = connection
        .query_row(
            &format!(
                "SELECT {COLUMNS} FROM continuations
                 WHERE thread_id = ?1 AND state IN ({OPEN})"
            ),
            [thread_id.as_str()],
            continuation_from_row,
        )
        .optional()?;
    Ok(row.map(|(_, continuation)| continuation))
}

fn continuation_from_row(row: &Row<'_>) -> rusqlite::Result<(ThreadId, Continuation)> {
    let state: String = row.get(5)?;
    let detail: Option<String> = row.get(6)?;
    let message_id: Option<String> = row.get(7)?;
    let state = state_from_columns(&state, detail, message_id)
        .ok_or_else(|| unreadable(5, format!("continuation state {state} without its details")))?;
    Ok((
        ThreadId::new(row.get(0)?),
        Continuation {
            id: ContinuationId::new(row.get(1)?),
            turn_id: TurnId::new(row.get(2)?),
            waits_on: required_column(row, 3)?,
            resets_at: optional_timestamp_column(row, 4, "resets_at")?,
            state,
        },
    ))
}

fn is_open(state: &ContinuationState) -> bool {
    matches!(
        state,
        ContinuationState::Scheduled | ContinuationState::AwaitingUser { .. }
    )
}

fn state_columns(state: &ContinuationState) -> (&'static str, Option<&str>, Option<&str>) {
    match state {
        ContinuationState::Scheduled => ("scheduled", None, None),
        ContinuationState::AwaitingUser { why } => ("awaitingUser", Some(why), None),
        ContinuationState::Sent { message_id } => ("sent", None, Some(message_id.as_str())),
        ContinuationState::Cancelled { reason } => ("cancelled", Some(reason), None),
    }
}

fn state_from_columns(
    state: &str,
    detail: Option<String>,
    message_id: Option<String>,
) -> Option<ContinuationState> {
    Some(match state {
        "scheduled" => ContinuationState::Scheduled,
        "awaitingUser" => ContinuationState::AwaitingUser { why: detail? },
        "sent" => ContinuationState::Sent {
            message_id: MessageId::new(message_id?),
        },
        "cancelled" => ContinuationState::Cancelled { reason: detail? },
        _ => return None,
    })
}
