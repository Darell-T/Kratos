use kratos_protocol::{Seq, ThreadEvent, ThreadId, Timestamp};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::columns::timestamp_column;
use crate::{Store, StoreError};

impl Store {
    pub fn last_seq(&self, thread_id: &ThreadId) -> Result<Seq, StoreError> {
        last_seq_of(&self.connection, thread_id)?
            .map(Seq::new)
            .ok_or_else(|| StoreError::UnknownThread(thread_id.clone()))
    }

    pub fn events_after(
        &self,
        thread_id: &ThreadId,
        after: Seq,
        max_bytes: usize,
    ) -> Result<Vec<ThreadEvent>, StoreError> {
        let after = i64::try_from(after.get()).unwrap_or(i64::MAX);
        let mut statement = self.connection.prepare_cached(
            "SELECT seq, at, event FROM thread_events WHERE thread_id = ?1 AND seq > ?2 ORDER BY seq",
        )?;
        let mut rows = statement.query(params![thread_id.as_str(), after])?;
        let mut events = Vec::new();
        let mut page_bytes = 0usize;
        while let Some(row) = rows.next()? {
            let stored = StoredEvent::from_row(row)?;
            if !events.is_empty() && page_bytes.saturating_add(stored.json.len()) > max_bytes {
                break;
            }
            page_bytes += stored.json.len();
            events.push(stored.parse(thread_id)?);
        }
        Ok(events)
    }
}

pub(crate) fn last_seq_of(
    connection: &Connection,
    thread_id: &ThreadId,
) -> rusqlite::Result<Option<u64>> {
    connection
        .query_row(
            "SELECT COALESCE((SELECT MAX(seq) FROM thread_events WHERE thread_id = threads.id), 0)
             FROM threads WHERE id = ?1",
            [thread_id.as_str()],
            |row| row.get(0),
        )
        .optional()
}

struct StoredEvent {
    seq: u64,
    at: Timestamp,
    json: String,
}

impl StoredEvent {
    fn from_row(row: &Row<'_>) -> rusqlite::Result<StoredEvent> {
        Ok(StoredEvent {
            seq: row.get(0)?,
            at: timestamp_column(row, 1, "at")?,
            json: row.get(2)?,
        })
    }

    fn parse(self, thread_id: &ThreadId) -> Result<ThreadEvent, StoreError> {
        let seq = Seq::new(self.seq);
        let event =
            serde_json::from_str(&self.json).map_err(|source| StoreError::UnreadableEvent {
                thread_id: thread_id.clone(),
                seq,
                source,
            })?;
        Ok(ThreadEvent {
            thread_id: thread_id.clone(),
            seq,
            at: self.at,
            event,
        })
    }
}
