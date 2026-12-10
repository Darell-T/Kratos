use kratos_protocol::{CreateWorkspace, Workspace, WorkspaceId};
use rusqlite::{OptionalExtension, Row, params};
use uuid::Uuid;

use crate::columns::{timestamp_column, timestamp_now};
use crate::{Store, StoreError};

impl Store {
    pub fn create_workspace(&self, request: &CreateWorkspace) -> Result<Workspace, StoreError> {
        let workspace = Workspace {
            id: WorkspaceId::new(Uuid::new_v4().to_string()),
            name: request.name.as_str().to_owned(),
            path: request.path.as_str().to_owned(),
            created_at: timestamp_now()?,
        };
        self.connection.execute(
            "INSERT INTO workspaces (id, name, path, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![
                workspace.id.as_str(),
                workspace.name,
                workspace.path,
                workspace.created_at.as_str()
            ],
        )?;
        Ok(workspace)
    }

    pub fn list_workspaces(&self) -> Result<Vec<Workspace>, StoreError> {
        let mut statement = self.connection.prepare_cached(
            "SELECT id, name, path, created_at FROM workspaces ORDER BY created_at, rowid",
        )?;
        let workspaces = statement.query_map([], workspace_from_row)?;
        Ok(workspaces.collect::<Result<_, _>>()?)
    }
}

impl Store {
    pub fn workspace(&self, id: &WorkspaceId) -> Result<Workspace, StoreError> {
        self.connection
            .query_row(
                "SELECT id, name, path, created_at FROM workspaces WHERE id = ?1",
                [id.as_str()],
                workspace_from_row,
            )
            .optional()?
            .ok_or_else(|| StoreError::UnknownWorkspace(id.clone()))
    }
}

fn workspace_from_row(row: &Row<'_>) -> rusqlite::Result<Workspace> {
    Ok(Workspace {
        id: WorkspaceId::new(row.get(0)?),
        name: row.get(1)?,
        path: row.get(2)?,
        created_at: timestamp_column(row, 3, "created_at")?,
    })
}
