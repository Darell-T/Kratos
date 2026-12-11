mod backups;
mod columns;
mod continuations;
mod data_directory;
mod events;
mod messages;
mod migrations;
mod requests;
mod threads;
mod workspaces;
mod worktrees;
mod write;

use std::path::{Path, PathBuf};

use kratos_protocol::{
    ApprovalId, ContinuationId, MessageId, MessageStatus, QuestionId, Seq, ThreadId, TurnId,
    WorkspaceId, WorktreeId,
};
use rusqlite::Connection;

pub use backups::{
    Backup, BackupError, BackupId, InvalidBackupId, RestoreError, Restored, restore,
};
pub use continuations::{ContinuationNotSendable, ContinueCheckbox};
pub use data_directory::DirectoryError;
pub use messages::{Enqueued, QueuePlace};
pub use migrations::SCHEMA_VERSION;
pub use requests::{Settle, StoredApproval, StoredQuestion};
pub use threads::{ActiveThreadState, ProviderThread, ThreadLifecycle};
pub use worktrees::{
    Checkout, KratosWorktree, NewPlace, Removal, RemovalEnd, WorktreeClaim, WorktreeReservation,
    WorktreeState,
};
pub use write::ThreadWrite;

use backups::back_up;
use data_directory::DataDirectory;

pub struct Store {
    connection: Connection,
    backup_taken: Option<Backup>,
    _directory: DataDirectory,
}

impl Store {
    pub fn open(home: &Path) -> Result<Store, OpenError> {
        let directory = DataDirectory::lock(home)?;
        let database = directory.database_path();
        let at_database = |source| OpenError::Database {
            path: database.clone(),
            source,
        };
        let mut connection = Connection::open(&database).map_err(at_database)?;
        let found = migrations::schema_version(&connection).map_err(at_database)?;
        if found > SCHEMA_VERSION {
            return Err(OpenError::NewerSchema {
                found,
                supported: SCHEMA_VERSION,
            });
        }
        for (name, value) in [
            ("journal_mode", "WAL"),
            ("foreign_keys", "ON"),
            ("synchronous", "FULL"),
        ] {
            connection
                .pragma_update(None, name, value)
                .map_err(at_database)?;
        }
        let backup_taken = if (1..SCHEMA_VERSION).contains(&found) {
            Some(back_up(&connection, &directory.backups_path(), found)?)
        } else {
            None
        };
        migrations::migrate(&mut connection, found)?;
        Ok(Store {
            connection,
            backup_taken,
            _directory: directory,
        })
    }

    pub fn backup_taken(&self) -> Option<&Backup> {
        self.backup_taken.as_ref()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum OpenError {
    #[error(transparent)]
    Directory(#[from] DirectoryError),
    #[error("Database schema version {found} is newer than this build supports ({supported})")]
    NewerSchema { found: u32, supported: u32 },
    #[error("could not back up the database before migrating it, so it was not migrated: {0}")]
    Backup(#[from] BackupError),
    #[error("migration {version} failed and was rolled back: {source}")]
    Migration {
        version: u32,
        #[source]
        source: rusqlite::Error,
    },
    #[error("cannot open the database {}: {source}", path.display())]
    Database {
        path: PathBuf,
        #[source]
        source: rusqlite::Error,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("Unknown workspace {0}")]
    UnknownWorkspace(WorkspaceId),
    #[error("Unknown thread {0}")]
    UnknownThread(ThreadId),
    #[error("Unknown message {message_id} in thread {thread_id}")]
    UnknownMessage {
        thread_id: ThreadId,
        message_id: MessageId,
    },
    #[error("Unknown approval {0}")]
    UnknownApproval(ApprovalId),
    #[error("Unknown question {0}")]
    UnknownQuestion(QuestionId),
    #[error("Unknown continuation {0}")]
    UnknownContinuation(ContinuationId),
    #[error("Unknown worktree {0}")]
    UnknownWorktree(WorktreeId),
    #[error("Worktree {id} is {}, not a reservation a new thread can take", .state.as_sql_str())]
    NotAReservation {
        id: WorktreeId,
        state: WorktreeState,
    },
    #[error("Kratos is still setting up or removing the worktree at {0}; try again in a moment")]
    WorktreeTaken(String),
    #[error("Kratos is removing the worktree {0}, so no thread can start in it")]
    InsideRemoval(String),
    #[error("Thread {0} is archived, so it takes no more messages")]
    ThreadArchived(ThreadId),
    #[error("The thread is no longer paused at the usage limit; resume it yourself")]
    ContinuationNotAtItsStop(ContinuationId),
    #[error("Thread {thread_id} already runs turn {running_turn}")]
    TurnAlreadyRunning {
        thread_id: ThreadId,
        running_turn: TurnId,
    },
    #[error("Turn {turn_id} is not running in thread {thread_id}")]
    TurnNotRunning {
        thread_id: ThreadId,
        turn_id: TurnId,
    },
    #[error("Thread {thread_id} cannot be archived while {why}")]
    ArchiveRefused {
        thread_id: ThreadId,
        why: &'static str,
    },
    #[error("Thread {thread_id} cannot move to another provider while {why}")]
    HandoffRefused {
        thread_id: ThreadId,
        why: &'static str,
    },
    #[error("Thread {0} already runs on that provider")]
    AlreadyOnProvider(ThreadId),
    #[error(
        "message {message_id} cannot go from {} to {}",
        messages::status_name(.from),
        messages::status_name(.to)
    )]
    MessageTransition {
        message_id: MessageId,
        from: MessageStatus,
        to: MessageStatus,
    },
    #[error("Message {0} was already sent with different content; send it under a new id")]
    MessageIdTaken(MessageId),
    #[error("event {} of thread {thread_id} is unreadable: {source}", .seq.get())]
    UnreadableEvent {
        thread_id: ThreadId,
        seq: Seq,
        #[source]
        source: serde_json::Error,
    },
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    Unknown,
    Conflict,
}

impl StoreError {
    pub fn is_refusal(&self) -> bool {
        self.refusal().is_some()
    }

    pub fn refusal(&self) -> Option<Refusal> {
        match self {
            StoreError::UnknownWorkspace(_)
            | StoreError::UnknownThread(_)
            | StoreError::UnknownMessage { .. }
            | StoreError::UnknownApproval(_)
            | StoreError::UnknownQuestion(_)
            | StoreError::UnknownContinuation(_)
            | StoreError::UnknownWorktree(_) => Some(Refusal::Unknown),
            StoreError::MessageTransition { .. }
            | StoreError::MessageIdTaken(_)
            | StoreError::NotAReservation { .. }
            | StoreError::WorktreeTaken(_)
            | StoreError::InsideRemoval(_)
            | StoreError::ThreadArchived(_)
            | StoreError::ContinuationNotAtItsStop(_)
            | StoreError::TurnAlreadyRunning { .. }
            | StoreError::TurnNotRunning { .. }
            | StoreError::ArchiveRefused { .. }
            | StoreError::HandoffRefused { .. }
            | StoreError::AlreadyOnProvider(_) => Some(Refusal::Conflict),
            StoreError::UnreadableEvent { .. } | StoreError::Sqlite(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Store;

    #[test]
    fn every_commit_is_synced_so_a_power_cut_cannot_hand_its_seq_to_another_event() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::open(home.path()).unwrap();
        let synchronous: i64 = store
            .connection
            .pragma_query_value(None, "synchronous", |row| row.get(0))
            .unwrap();
        assert_eq!(synchronous, 2, "2 is SQLite's FULL");
    }
}
