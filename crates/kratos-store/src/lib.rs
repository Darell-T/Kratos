//! The engine's SQLite records.
//!
//! [`Store::open`] locks the data directory, backs up a database that has an older schema, and runs
//! the migrations. The store is synchronous and owns one connection. Everything that appends to a
//! thread's log goes through a [`ThreadWrite`].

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

/// The engine's records in one data directory, held exclusively while this value lives.
pub struct Store {
    // Fields drop in declaration order: the connection closes, and checkpoints its log, before the
    // directory is released.
    connection: Connection,
    backup_taken: Option<Backup>,
    _directory: DataDirectory,
}

impl Store {
    /// Opens the records in `home`, creating the directory and `kratos.db` when they are missing.
    ///
    /// Refused while another `Store` (in any process) holds `home`, and for a database whose schema
    /// is newer than [`SCHEMA_VERSION`], which is left untouched. A database at versions 1 to
    /// `SCHEMA_VERSION - 1` is backed up before the first migration runs; a new database (version
    /// 0) and a current one are not.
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
        // synchronous = FULL is SQLite's default, written down because a commit lost to a power cut
        // would hand its seq to the next event, and a client that already saw that seq would drop
        // the new event as a duplicate.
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
    /// Each migration commits alone, so the database stays at the version before `version`.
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

/// What went wrong with a store call. [`StoreError::is_refusal`] tells a request the store refused
/// from a store that failed.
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
    /// A new thread named a worktree Kratos made as its reservation, but no thread may take it.
    #[error("Worktree {id} is {}, not a reservation a new thread can take", .state.as_sql_str())]
    NotAReservation {
        id: WorktreeId,
        state: WorktreeState,
    },
    /// Kratos is making or removing a worktree at the path, so no thread may start in it now.
    #[error("Kratos is still setting up or removing the worktree at {0}; try again in a moment")]
    WorktreeTaken(String),
    /// The thread's folder is in a worktree Kratos is removing, which would delete it.
    #[error("Kratos is removing the worktree {0}, so no thread can start in it")]
    InsideRemoval(String),
    /// The thread is archived, so nothing may change its turns, queue, requests, or settings.
    #[error("Thread {0} is archived, so it takes no more messages")]
    ThreadArchived(ThreadId),
    /// The continuation's thread is not paused at the usage-limit stop it carries on, so nothing
    /// could send it there: it can be neither recorded open nor scheduled.
    #[error("The thread is no longer paused at the usage limit; resume it yourself")]
    ContinuationNotAtItsStop(ContinuationId),
    /// The thread already runs a turn, which must end before another starts.
    #[error("Thread {thread_id} already runs turn {running_turn}")]
    TurnAlreadyRunning {
        thread_id: ThreadId,
        running_turn: TurnId,
    },
    /// The turn is not the thread's running turn, so there is no turn to complete.
    #[error("Turn {turn_id} is not running in thread {thread_id}")]
    TurnNotRunning {
        thread_id: ThreadId,
        turn_id: TurnId,
    },
    /// The thread still has work in flight, so archiving it now would strand that work.
    #[error("Thread {thread_id} cannot be archived while {why}")]
    ArchiveRefused {
        thread_id: ThreadId,
        why: &'static str,
    },
    /// A caller asked for a status change the queue's rules forbid, such as resending a message
    /// whose delivery is uncertain. Nothing was written.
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
    /// A client sent an id the thread already holds with another message. Nothing was written.
    #[error("Message {0} was already sent with different content; send it under a new id")]
    MessageIdTaken(MessageId),
    /// A stored event this build cannot read, such as a kind it does not know. Reading stops there
    /// rather than skipping the event, because a follower must never miss one.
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

/// Why a request was refused without changing the records.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    Unknown,
    Conflict,
}

impl StoreError {
    /// Whether the store refused the request for what it asked, such as an unknown id or a move
    /// the queue forbids, and wrote nothing. Otherwise the store itself failed.
    pub fn is_refusal(&self) -> bool {
        self.refusal().is_some()
    }

    /// The request refusal, or None for a store failure. Classify every new error variant here.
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
            | StoreError::ArchiveRefused { .. } => Some(Refusal::Conflict),
            StoreError::UnreadableEvent { .. } | StoreError::Sqlite(_) => None,
        }
    }
}
