use std::path::Path;

use kratos_protocol::{Ownership, Place, Worktree, WorktreeId};
use rusqlite::{OptionalExtension, Row, Transaction, TransactionBehavior, params};
use uuid::Uuid;

use crate::columns::{from_stored_name, timestamp_now};
use crate::{Store, StoreError};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorktreeState {
    Creating,
    Ready,
    Removing,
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checkout {
    pub path: String,
    pub repository: String,
    pub branch: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeReservation {
    pub path: String,
    pub repository: String,
    pub branch: String,
}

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorktreeClaim {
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Removal {
    Started {
        repository: String,
        claim: WorktreeClaim,
    },
    InUse,
    Done,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemovalEnd {
    Removed,
    Kept,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NewPlace {
    ProjectFolder { folder: String },
    Created(WorktreeId),
    Borrowed(Checkout),
}

impl Store {
    pub fn reserve_worktree(
        &self,
        reservation: &WorktreeReservation,
        base: &str,
    ) -> Result<WorktreeId, StoreError> {
        let id = WorktreeId::new(Uuid::new_v4().to_string());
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

    pub fn release_reservation(&self, id: &WorktreeId) -> Result<(), StoreError> {
        self.connection.execute(
            "DELETE FROM worktrees WHERE id = ?1 AND state = ?2",
            [id.as_str(), WorktreeState::Creating.as_sql_str()],
        )?;
        Ok(())
    }
}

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
