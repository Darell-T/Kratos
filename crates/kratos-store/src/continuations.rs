use kratos_protocol::{
    Continuation, ContinuationId, ContinuationState, MessageId, MessageInput, MessageOrigin,
    PauseReason, Provider, ThreadEventBody, ThreadId, Timestamp, TurnId, UsageWait,
};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::columns::{
    from_column, optional_timestamp_column, required_column, to_column, unreadable,
};
use crate::{ActiveThreadState, Enqueued, QueuePlace, Store, StoreError, ThreadWrite};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContinuationNotSendable {
    NotScheduled,
    TurnRunning,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContinueCheckbox {
    Checked,
    Unchecked,
}

impl ThreadWrite<'_> {
    pub fn add_continuation(&mut self, continuation: Continuation) -> Result<bool, StoreError> {
        let active = self.require_active_thread()?;
        if has_continuation(&self.transaction, self.thread_id(), &continuation.turn_id)? {
            return Ok(false);
        }
        if is_open(&continuation.state)
            && self.open_continuation()?.is_none()
            && !is_its_stop(active.pause_reason.as_ref(), &continuation.turn_id)
        {
            return Err(StoreError::ContinuationNotAtItsStop(continuation.id));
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

    pub fn update_continuation(
        &mut self,
        id: &ContinuationId,
        resets_at: Option<Timestamp>,
        state: ContinuationState,
    ) -> Result<Option<Continuation>, StoreError> {
        let active = self.require_active_thread()?;
        if state == ContinuationState::Scheduled {
            refuse_scheduling_away_from_its_stop(&self.transaction, id, &active)?;
        }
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
        let (_, continuation) = continuation(&self.transaction, id)?
            .ok_or_else(|| StoreError::UnknownContinuation(id.clone()))?;
        self.append(ThreadEventBody::ContinuationChanged {
            continuation: continuation.clone(),
        })?;
        Ok(Some(continuation))
    }

    pub fn set_continue_checkbox(
        &mut self,
        id: &ContinuationId,
        checkbox: ContinueCheckbox,
    ) -> Result<Option<Continuation>, StoreError> {
        let active = self.require_active_thread()?;
        let Some((_, found)) =
            continuation(&self.transaction, id)?.filter(|(owner, _)| owner == self.thread_id())
        else {
            return Err(StoreError::UnknownContinuation(id.clone()));
        };
        if !is_open(&found.state) {
            return Ok(None);
        }
        if !is_its_stop(active.pause_reason.as_ref(), &found.turn_id) {
            return Err(StoreError::ContinuationNotAtItsStop(id.clone()));
        }
        let shown = matches!(
            (checkbox, &found.state),
            (ContinueCheckbox::Checked, ContinuationState::Scheduled)
                | (
                    ContinueCheckbox::Unchecked,
                    ContinuationState::AwaitingUser { .. }
                )
        );
        if shown {
            return Ok(Some(found));
        }
        let chosen = match checkbox {
            ContinueCheckbox::Checked => ContinuationState::Scheduled,
            ContinueCheckbox::Unchecked => ContinuationState::AwaitingUser {
                why: "You turned off continuing when usage is back".to_owned(),
            },
        };
        self.update_continuation(id, found.resets_at, chosen)
    }

    pub fn replan_continuation(
        &mut self,
        id: &ContinuationId,
        waits_on: &UsageWait,
        resets_at: Option<Timestamp>,
    ) -> Result<Option<Continuation>, StoreError> {
        self.require_active_thread()?;
        self.transaction.execute(
            &format!(
                "UPDATE continuations SET waits_on = ?1
                 WHERE id = ?2 AND thread_id = ?3 AND state IN ({OPEN})"
            ),
            params![to_column(waits_on), id.as_str(), self.thread_id().as_str()],
        )?;
        self.update_continuation(id, resets_at, ContinuationState::Scheduled)
    }

    pub(crate) fn move_open_continuation_for_new_pause(
        &mut self,
        new_pause: Option<&PauseReason>,
    ) -> Result<(), StoreError> {
        let Some(open) = self.open_continuation()? else {
            return Ok(());
        };
        let moved = match new_pause {
            Some(PauseReason::UsageLimit { turn_id, .. }) if *turn_id == open.turn_id => {
                return Ok(());
            }
            Some(PauseReason::UsageLimit { .. }) => ContinuationState::Cancelled {
                reason: "A later usage-limit stop replaced it".to_owned(),
            },
            Some(_) => ContinuationState::AwaitingUser {
                why: "The thread is paused for another reason; resume it yourself".to_owned(),
            },
            None => ContinuationState::AwaitingUser {
                why: "The thread is no longer paused at the usage limit".to_owned(),
            },
        };
        if moved != open.state {
            self.update_continuation(&open.id, open.resets_at, moved)?;
        }
        Ok(())
    }

    pub fn send_continuation(
        &mut self,
        id: &ContinuationId,
        message_id: &MessageId,
        input: Vec<MessageInput>,
        max_pending: usize,
    ) -> Result<Result<Enqueued, ContinuationNotSendable>, StoreError> {
        let open = match self.sendable_continuation(id)? {
            Ok(open) => open,
            Err(reason) => return Ok(Err(reason)),
        };
        let origin = MessageOrigin::Continuation {
            continuation_id: id.clone(),
        };
        let enqueued =
            self.enqueue_message(message_id, input, origin, QueuePlace::Front, max_pending)?;
        if let Enqueued::Added(message) | Enqueued::Existing(message) = &enqueued {
            let state = ContinuationState::Sent {
                message_id: message.id.clone(),
            };
            self.update_continuation(id, open.resets_at, state)?;
        }
        Ok(Ok(enqueued))
    }

    fn sendable_continuation(
        &self,
        id: &ContinuationId,
    ) -> Result<Result<Continuation, ContinuationNotSendable>, StoreError> {
        let Some((_, found)) =
            continuation(&self.transaction, id)?.filter(|(owner, _)| owner == self.thread_id())
        else {
            return Err(StoreError::UnknownContinuation(id.clone()));
        };
        if found.state != ContinuationState::Scheduled {
            return Ok(Err(ContinuationNotSendable::NotScheduled));
        }
        if self.provider_thread()?.lifecycle.running_turn().is_some() {
            return Ok(Err(ContinuationNotSendable::TurnRunning));
        }
        Ok(Ok(found))
    }

    pub fn open_continuation(&self) -> Result<Option<Continuation>, StoreError> {
        open_continuation(&self.transaction, self.thread_id())
    }
}

impl Store {
    pub fn unplanned_usage_stops(
        &self,
        provider: Provider,
    ) -> Result<Vec<(ThreadId, TurnId)>, StoreError> {
        let mut statement = self.connection.prepare_cached(
            "SELECT id, paused FROM threads
             WHERE provider = ?1 AND paused IS NOT NULL AND running_turn IS NULL
               AND archived_at IS NULL
               AND NOT EXISTS (
                 SELECT 1 FROM continuations
                 WHERE thread_id = threads.id AND turn_id = json_extract(threads.paused, '$.turnId')
               )
             ORDER BY rowid",
        )?;
        let rows = statement.query_map([provider.as_str()], |row| {
            let pause: Option<PauseReason> = from_column(row, 1)?;
            Ok(match pause {
                Some(PauseReason::UsageLimit { turn_id, .. }) => {
                    Some((ThreadId::new(row.get(0)?), turn_id))
                }
                _ => None,
            })
        })?;
        Ok(rows
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .flatten()
            .collect())
    }

    pub fn continuation(
        &self,
        id: &ContinuationId,
    ) -> Result<Option<(ThreadId, Continuation)>, StoreError> {
        continuation(&self.connection, id)
    }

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
    Ok((
        ThreadId::new(row.get(0)?),
        Continuation {
            id: ContinuationId::new(row.get(1)?),
            turn_id: TurnId::new(row.get(2)?),
            waits_on: required_column(row, 3)?,
            resets_at: optional_timestamp_column(row, 4, "resets_at")?,
            state: state_from_row(row, 5)?,
        },
    ))
}

fn state_from_row(row: &Row<'_>, first: usize) -> rusqlite::Result<ContinuationState> {
    let state: String = row.get(first)?;
    let detail: Option<String> = row.get(first + 1)?;
    let message_id: Option<String> = row.get(first + 2)?;
    state_from_columns(&state, detail, message_id).ok_or_else(|| {
        unreadable(
            first,
            format!("continuation state {state} without its details"),
        )
    })
}

fn is_open(state: &ContinuationState) -> bool {
    matches!(
        state,
        ContinuationState::Scheduled | ContinuationState::AwaitingUser { .. }
    )
}

fn is_its_stop(pause: Option<&PauseReason>, turn_id: &TurnId) -> bool {
    matches!(pause, Some(PauseReason::UsageLimit { turn_id: paused_turn, .. }) if paused_turn == turn_id)
}

fn refuse_scheduling_away_from_its_stop(
    connection: &Connection,
    id: &ContinuationId,
    active: &ActiveThreadState,
) -> Result<(), StoreError> {
    let Some((_, found)) = continuation(connection, id)? else {
        return Ok(());
    };
    if is_open(&found.state) && !is_its_stop(active.pause_reason.as_ref(), &found.turn_id) {
        return Err(StoreError::ContinuationNotAtItsStop(id.clone()));
    }
    Ok(())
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
