use kratos_protocol::{Seq, ThreadEvent, ThreadEventBody, ThreadId, Timestamp};
use rusqlite::{Transaction, TransactionBehavior, params};

use crate::columns::{timestamp_now, to_column};
use crate::events::last_seq_of;
use crate::{Store, StoreError};

pub struct ThreadWrite<'a> {
    pub(crate) transaction: Transaction<'a>,
    thread_id: ThreadId,
    at: Timestamp,
    last_seq: u64,
    appended: Vec<ThreadEvent>,
}

impl Store {
    pub fn write_thread(&mut self, thread_id: &ThreadId) -> Result<ThreadWrite<'_>, StoreError> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let at = timestamp_now()?;
        let Some(last_seq) = last_seq_of(&transaction, thread_id)? else {
            return Err(StoreError::UnknownThread(thread_id.clone()));
        };
        Ok(ThreadWrite {
            transaction,
            thread_id: thread_id.clone(),
            at,
            last_seq,
            appended: Vec::new(),
        })
    }
}

impl ThreadWrite<'_> {
    pub fn thread_id(&self) -> &ThreadId {
        &self.thread_id
    }

    pub(crate) fn at(&self) -> &Timestamp {
        &self.at
    }

    pub fn append(&mut self, body: ThreadEventBody) -> Result<&ThreadEvent, StoreError> {
        let seq = self.last_seq + 1;
        self.transaction.execute(
            "INSERT INTO thread_events (thread_id, seq, at, event) VALUES (?1, ?2, ?3, ?4)",
            params![
                self.thread_id.as_str(),
                seq,
                self.at.as_str(),
                to_column(&body)
            ],
        )?;
        self.last_seq = seq;
        self.appended.push(ThreadEvent {
            thread_id: self.thread_id.clone(),
            seq: Seq::new(seq),
            at: self.at.clone(),
            event: body,
        });
        Ok(self.appended.last().expect("an event was just appended"))
    }

    pub fn commit(self) -> Result<Vec<ThreadEvent>, StoreError> {
        if !self.appended.is_empty() {
            self.transaction.execute(
                "UPDATE threads SET updated_at = ?1 WHERE id = ?2",
                params![self.at.as_str(), self.thread_id.as_str()],
            )?;
        }
        self.transaction.commit()?;
        Ok(self.appended)
    }
}
