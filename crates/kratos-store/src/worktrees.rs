use std::path::Path;

use kratos_protocol::{Ownership, Place, Worktree, WorktreeId};
use rusqlite::{OptionalExtension, Row, Transaction, TransactionBehavior, params};
use uuid::Uuid;

use crate::columns::{from_stored_name, timestamp_now};
use crate::{Store, StoreError};

/// Where a worktree record is in its life, stored as `worktrees.state`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorktreeState {
    /// Reserved for a worktree Kratos is making, and taken by no thread yet.
    Creating,
    /// Threads may work in it.
    Ready,
    /// Kratos is removing it, so no thread may start in it.
    Removing,
    /// Gone from its path, which another record may now take.
    Removed,
}

impl WorktreeState {
    const ALL: [WorktreeState; 4] = [
        WorktreeState::Creating,
        WorktreeState::Ready,
        WorktreeState::Removing,
        WorktreeState::Removed,
    ];

    pub(crate) fn as_sql_str(self) -> &'static str {
        match self {
            WorktreeState::Creating => "creating",
            WorktreeState::Ready => "ready",
            WorktreeState::Removing => "removing",
            WorktreeState::Removed => "removed",
        }
    }

    fn from_column(row: &Row<'_>, index: usize) -> rusqlite::Result<WorktreeState> {
        let name: String = row.get(index)?;
        from_stored_name(
            WorktreeState::ALL,
            WorktreeState::as_sql_str,
            &name,
            index,
            "worktree state",
        )
    }
}

/// A git worktree as git describes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checkout {
    /// The worktree's top folder, with links resolved.
    pub path: String,
    /// The repository's shared git folder, the same for every worktree of one repository.
    pub repository: String,
    /// `None` when no branch is checked out.
    pub branch: Option<String>,
}

/// The worktree Kratos is about to make for [`Store::reserve_worktree`], always on a new branch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeReservation {
    /// The worktree's top folder, with links resolved.
    pub path: String,
    /// The repository's shared git folder.
    pub repository: String,
    pub branch: String,
}

/// A worktree Kratos made and has not removed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KratosWorktree {
    pub id: WorktreeId,
    pub path: String,
    pub state: WorktreeState,
}

impl KratosWorktree {
    fn from_row(row: &Row<'_>) -> rusqlite::Result<KratosWorktree> {
        Ok(KratosWorktree {
            id: WorktreeId::new(row.get(0)?),
            path: row.get(1)?,
            state: WorktreeState::from_column(row, 2)?,
        })
    }
}

/// Whether a thread ever took a worktree Kratos made. Threads are never deleted, so a worktree
/// some thread row names was claimed, and one no thread row names is still a reservation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorktreeClaim {
    /// No thread took it: an engine stopped, or a thread insert failed, after reserving it.
    Unclaimed,
    ClaimedByThread,
}

impl WorktreeClaim {
    fn from_column(row: &Row<'_>, index: usize) -> rusqlite::Result<WorktreeClaim> {
        Ok(if row.get(index)? {
            WorktreeClaim::ClaimedByThread
        } else {
            WorktreeClaim::Unclaimed
        })
    }
}

/// What [`Store::begin_removal`] found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Removal {
    /// The worktree is marked as being removed, and the caller removes it from `repository`, the
    /// shared git folder, once the checkout at its path is the one Kratos made.
    Started {
        repository: String,
        claim: WorktreeClaim,
    },
    /// A thread that is not archived still works in it.
    InUse,
    /// An earlier archive already removed it.
    Done,
}

/// How a removal ended, for [`Store::end_removal`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemovalEnd {
    /// The worktree is gone from its path: Kratos removed it, or another checkout stands there.
    Removed,
    /// The worktree stays: it held files the user did not choose to discard, or a thread works in
    /// a folder inside it. A reservation stays one, and a worktree a thread took is ready again.
    Kept,
}

/// Where a new thread works, once the engine has checked it with git.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NewPlace {
    /// The project folder, as `folder` with links resolved.
    ProjectFolder { folder: String },
    /// A worktree Kratos made after [`Store::reserve_worktree`] recorded it.
    Created(WorktreeId),
    /// A worktree that already existed. A thread attaches to its record if one exists.
    Borrowed(Checkout),
}

impl Store {
    /// Records a worktree Kratos is about to make from commit `base`, so that if the engine stops
    /// before a thread uses it, the next start knows the folder is Kratos's own leftover.
    /// `Err(WorktreeTaken)` when a worktree is already recorded at the path.
    pub fn reserve_worktree(
        &self,
        reservation: &WorktreeReservation,
        base: &str,
    ) -> Result<WorktreeId, StoreError> {
        let id = WorktreeId::new(Uuid::new_v4().to_string());
        // The conflict target repeats `worktrees_by_path`'s condition as written, which SQLite
        // needs to match it to that partial index.
        let inserted = self.connection.execute(
            "INSERT INTO worktrees (id, path, repository, branch, base, ownership, state, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 'createdByKratos', ?6, ?7)
             ON CONFLICT (path) WHERE state != 'removed' DO NOTHING",
            params![
                id.as_str(),
                reservation.path,
                reservation.repository,
                reservation.branch,
                base,
                WorktreeState::Creating.as_sql_str(),
                timestamp_now()?.as_str()
            ],
        )?;
        if inserted == 0 {
            return Err(StoreError::WorktreeTaken(reservation.path.clone()));
        }
        Ok(id)
    }

    /// Worktrees an earlier engine left unfinished: reserved and never given to a thread, being
    /// removed when git refused, or made by Kratos with every thread archived. The last covers an
    /// archive that stopped before its removal began, and a worktree kept for its files, which
    /// goes once the user has dealt with them. Read before the engine serves, since a worktree
    /// reserved after that may be one a request is making.
    pub fn unfinished_worktrees(&self) -> Result<Vec<KratosWorktree>, StoreError> {
        let mut statement = self.connection.prepare(
            "SELECT id, path, state FROM worktrees
             WHERE state IN (?1, ?2)
                OR (state = ?3 AND ownership = 'createdByKratos'
                    AND NOT EXISTS (SELECT 1 FROM threads
                                    WHERE worktree_id = worktrees.id AND archived_at IS NULL))
             ORDER BY rowid",
        )?;
        let states = [
            WorktreeState::Creating.as_sql_str(),
            WorktreeState::Removing.as_sql_str(),
            WorktreeState::Ready.as_sql_str(),
        ];
        let rows = statement.query_map(states, KratosWorktree::from_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Marks a worktree Kratos made as being removed, once no thread that is not archived works
    /// in it. From then on no thread may join it. A worktree already being removed counts as
    /// started again, so an archive can retry a removal git refused. So does a reservation no
    /// thread took, which only [`Store::unfinished_worktrees`] names.
    pub fn begin_removal(&mut self, id: &WorktreeId) -> Result<Removal, StoreError> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let found: Option<(WorktreeState, String, WorktreeClaim)> = transaction
            .query_row(
                "SELECT state, repository,
                        EXISTS (SELECT 1 FROM threads WHERE worktree_id = ?1)
                 FROM worktrees
                 WHERE id = ?1 AND ownership = 'createdByKratos'",
                [id.as_str()],
                |row| {
                    Ok((
                        WorktreeState::from_column(row, 0)?,
                        row.get(1)?,
                        WorktreeClaim::from_column(row, 2)?,
                    ))
                },
            )
            .optional()?;
        let Some((state, repository, claim)) = found else {
            return Err(StoreError::UnknownWorktree(id.clone()));
        };
        if state == WorktreeState::Removed {
            return Ok(Removal::Done);
        }
        let started = transaction.execute(
            "UPDATE worktrees SET state = ?2
             WHERE id = ?1
               AND NOT EXISTS (SELECT 1 FROM threads
                               WHERE worktree_id = ?1 AND archived_at IS NULL)",
            params![id.as_str(), WorktreeState::Removing.as_sql_str()],
        )?;
        transaction.commit()?;
        if started == 0 {
            Ok(Removal::InUse)
        } else {
            Ok(Removal::Started { repository, claim })
        }
    }

    /// Records how a removal [`Store::begin_removal`] started ended. Nothing changes when the
    /// worktree is not being removed.
    pub fn end_removal(&self, id: &WorktreeId, end: RemovalEnd) -> Result<(), StoreError> {
        match end {
            RemovalEnd::Removed => self.connection.execute(
                "UPDATE worktrees SET state = ?2 WHERE id = ?1 AND state = ?3",
                params![
                    id.as_str(),
                    WorktreeState::Removed.as_sql_str(),
                    WorktreeState::Removing.as_sql_str()
                ],
            )?,
            RemovalEnd::Kept => self.connection.execute(
                "UPDATE worktrees
                 SET state = CASE WHEN EXISTS (SELECT 1 FROM threads WHERE worktree_id = ?1)
                                  THEN ?2 ELSE ?3 END
                 WHERE id = ?1 AND state = ?4",
                params![
                    id.as_str(),
                    WorktreeState::Ready.as_sql_str(),
                    WorktreeState::Creating.as_sql_str(),
                    WorktreeState::Removing.as_sql_str()
                ],
            )?,
        };
        Ok(())
    }

    /// The worktrees Kratos made that it has not removed.
    pub fn kratos_worktrees(&self) -> Result<Vec<KratosWorktree>, StoreError> {
        let mut statement = self.connection.prepare(
            "SELECT id, path, state FROM worktrees
             WHERE ownership = 'createdByKratos' AND state != ?1",
        )?;
        let worktrees = statement.query_map(
            [WorktreeState::Removed.as_sql_str()],
            KratosWorktree::from_row,
        )?;
        Ok(worktrees.collect::<Result<_, _>>()?)
    }

    /// The worktree Kratos made with `id`, if it has not been removed.
    pub fn kratos_worktree(&self, id: &WorktreeId) -> Result<Option<KratosWorktree>, StoreError> {
        Ok(self
            .connection
            .query_row(
                "SELECT id, path, state FROM worktrees
                 WHERE id = ?1 AND ownership = 'createdByKratos' AND state != ?2",
                [id.as_str(), WorktreeState::Removed.as_sql_str()],
                KratosWorktree::from_row,
            )
            .optional()?)
    }

    /// Closes the record of a worktree Kratos made that no longer stands at its path, because
    /// another checkout took its place, so that checkout can be recorded as borrowed. A removal
    /// git refused counts too. A reservation does not, since Kratos may still be making it, and
    /// the next start's sweep removes one it left.
    pub fn close_replaced_worktree(&self, id: &WorktreeId) -> Result<(), StoreError> {
        self.connection.execute(
            "UPDATE worktrees SET state = ?2
             WHERE id = ?1 AND ownership = 'createdByKratos' AND state IN (?3, ?4)",
            params![
                id.as_str(),
                WorktreeState::Removed.as_sql_str(),
                WorktreeState::Ready.as_sql_str(),
                WorktreeState::Removing.as_sql_str()
            ],
        )?;
        Ok(())
    }

    /// Forgets a reservation that git never turned into a worktree. Nothing changes when `id` is
    /// no longer a reservation, such as one a thread took.
    pub fn release_reservation(&self, id: &WorktreeId) -> Result<(), StoreError> {
        self.connection.execute(
            "DELETE FROM worktrees WHERE id = ?1 AND state = ?2",
            [id.as_str(), WorktreeState::Creating.as_sql_str()],
        )?;
        Ok(())
    }
}

/// The worktree id a new thread records, after attaching it to `place` inside `transaction`. A
/// folder inside a worktree being removed is refused, in the transaction that records the thread,
/// so a removal that began before it sees no thread there and one that begins after sees it.
pub(crate) fn attach(
    transaction: &Transaction<'_>,
    place: &NewPlace,
) -> Result<Option<WorktreeId>, StoreError> {
    let (folder, worktree_id) = match place {
        NewPlace::ProjectFolder { folder } => (folder.clone(), None),
        NewPlace::Created(id) => (take_reservation(transaction, id)?, Some(id.clone())),
        NewPlace::Borrowed(checkout) => {
            let id = join_borrowed(transaction, checkout)?;
            (checkout.path.clone(), Some(id))
        }
    };
    refuse_inside_removal(transaction, &folder)?;
    Ok(worktree_id)
}

/// Marks the worktree reserved as `id` ready for the thread it was made for, and returns its path.
fn take_reservation(transaction: &Transaction<'_>, id: &WorktreeId) -> Result<String, StoreError> {
    let path: Option<String> = transaction
        .query_row(
            "UPDATE worktrees SET state = ?2 WHERE id = ?1 AND state = ?3 RETURNING path",
            [
                id.as_str(),
                WorktreeState::Ready.as_sql_str(),
                WorktreeState::Creating.as_sql_str(),
            ],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(path) = path {
        return Ok(path);
    }
    let state = transaction
        .query_row(
            "SELECT state FROM worktrees WHERE id = ?1",
            [id.as_str()],
            |row| WorktreeState::from_column(row, 0),
        )
        .optional()?;
    Err(match state {
        Some(state) => StoreError::NotAReservation {
            id: id.clone(),
            state,
        },
        None => StoreError::UnknownWorktree(id.clone()),
    })
}

/// The record of the borrowed worktree at `checkout`'s path, made when there is none.
fn join_borrowed(
    transaction: &Transaction<'_>,
    checkout: &Checkout,
) -> Result<WorktreeId, StoreError> {
    transaction.execute(
        "INSERT INTO worktrees (id, path, repository, branch, ownership, state, created_at)
         VALUES (?1, ?2, ?3, ?4, 'borrowed', ?5, ?6)
         ON CONFLICT (path) WHERE state != 'removed' DO NOTHING",
        params![
            Uuid::new_v4().to_string(),
            checkout.path,
            checkout.repository,
            checkout.branch,
            WorktreeState::Ready.as_sql_str(),
            timestamp_now()?.as_str()
        ],
    )?;
    let (id, state): (String, WorktreeState) = transaction.query_row(
        "SELECT id, state FROM worktrees WHERE path = ?1 AND state != ?2",
        [checkout.path.as_str(), WorktreeState::Removed.as_sql_str()],
        |row| Ok((row.get(0)?, WorktreeState::from_column(row, 1)?)),
    )?;
    if state != WorktreeState::Ready {
        return Err(StoreError::WorktreeTaken(checkout.path.clone()));
    }
    Ok(WorktreeId::new(id))
}

fn refuse_inside_removal(transaction: &Transaction<'_>, folder: &str) -> Result<(), StoreError> {
    let mut statement = transaction.prepare("SELECT path FROM worktrees WHERE state = ?1")?;
    let removing = statement.query_map([WorktreeState::Removing.as_sql_str()], |row| {
        row.get::<_, String>(0)
    })?;
    for worktree in removing {
        let worktree = worktree?;
        if Path::new(folder).starts_with(&worktree) {
            return Err(StoreError::InsideRemoval(worktree));
        }
    }
    Ok(())
}

/// The place in columns `first..first + 5`, `worktrees.id, path, branch, ownership, base`, of a
/// thread row joined to its worktree. A thread with no worktree has NULL there.
pub(crate) fn place_from_row(row: &Row<'_>, first: usize) -> rusqlite::Result<Place> {
    let Some(id) = row.get::<_, Option<String>>(first)? else {
        return Ok(Place::ProjectFolder);
    };
    let ownership: String = row.get(first + 3)?;
    Ok(Place::Worktree(Worktree {
        id: WorktreeId::new(id),
        path: row.get(first + 1)?,
        branch: row.get(first + 2)?,
        ownership: from_stored_name(
            [Ownership::CreatedByKratos, Ownership::Borrowed],
            ownership_name,
            &ownership,
            first + 3,
            "ownership",
        )?,
        base: row.get(first + 4)?,
    }))
}

fn ownership_name(ownership: Ownership) -> &'static str {
    match ownership {
        Ownership::CreatedByKratos => "createdByKratos",
        Ownership::Borrowed => "borrowed",
    }
}
