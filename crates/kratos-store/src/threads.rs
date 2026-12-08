use kratos_protocol::{
    ContextLimit, ContextUsage, ContinuationState, CreateThread, PauseReason, Permission, Place,
    Provider, RequiredText, Thread, ThreadDetails, ThreadEventBody, ThreadId, ThreadSettings,
    Timestamp, TurnChanges, TurnId, TurnOrigin, TurnOutcome, WorkspaceId, WorktreeId,
};
use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};
use uuid::Uuid;

use crate::columns::{
    from_column, from_stored_name, optional_timestamp_column, permission_name, provider_name,
    timestamp_column, to_column, unreadable,
};
use crate::worktrees::{NewPlace, attach, place_from_row};
use crate::{Store, StoreError, ThreadWrite};

/// What a provider needs to run a thread's turns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderThread {
    pub thread: Thread,
    /// The folder the agent works in: its worktree's, or else its project folder.
    pub folder: String,
    pub place: Place,
    pub lifecycle: ThreadLifecycle,
    pub settings: ThreadSettings,
    /// The provider's id for the thread, once a provider session has started one.
    pub native_id: Option<String>,
}

/// Whether a thread still takes work. An archived thread never runs a turn or holds a pause.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ThreadLifecycle {
    Active(ActiveThreadState),
    Archived { archived_at: Timestamp },
}

/// What an active thread's queue waits on. A turn may run while the queue is paused, for example
/// when Codex may not have taken a steer into it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ActiveThreadState {
    /// The turn the log shows running, which no process may be running any more.
    pub running_turn: Option<TurnId>,
    pub pause_reason: Option<PauseReason>,
}

impl ThreadLifecycle {
    pub fn is_archived(&self) -> bool {
        matches!(self, ThreadLifecycle::Archived { .. })
    }

    pub fn archived_at(&self) -> Option<&Timestamp> {
        match self {
            ThreadLifecycle::Active(_) => None,
            ThreadLifecycle::Archived { archived_at } => Some(archived_at),
        }
    }

    pub fn running_turn(&self) -> Option<&TurnId> {
        match self {
            ThreadLifecycle::Active(state) => state.running_turn.as_ref(),
            ThreadLifecycle::Archived { .. } => None,
        }
    }

    pub fn pause_reason(&self) -> Option<&PauseReason> {
        match self {
            ThreadLifecycle::Active(state) => state.pause_reason.as_ref(),
            ThreadLifecycle::Archived { .. } => None,
        }
    }
}

impl Store {
    /// Records a thread in `place` with a new UUID, `created_at = updated_at = now`, and the
    /// request's settings or the defaults. The engine resolved `request.place` into `place`.
    /// `Err(UnknownWorkspace)` when the workspace does not exist; nothing is written then.
    pub fn create_thread(
        &mut self,
        request: &CreateThread,
        place: &NewPlace,
    ) -> Result<Thread, StoreError> {
        let now = crate::columns::timestamp_now()?;
        let thread = Thread {
            id: ThreadId::new(Uuid::new_v4().to_string()),
            workspace_id: request.workspace_id.clone(),
            title: request.title.as_str().to_owned(),
            provider: request.provider,
            created_at: now.clone(),
            updated_at: now,
        };
        let settings = request.settings_or_default();
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let worktree_id = attach(&transaction, place)?;
        // One statement, so the workspace cannot go missing between the check and the insert.
        let inserted = transaction.execute(
            "INSERT INTO threads (id, workspace_id, title, provider, created_at, updated_at, model,
               permission, plan_mode, context_limit_tokens, report_format, worktree_id)
             SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12
             WHERE EXISTS (SELECT 1 FROM workspaces WHERE id = ?2)",
            params![
                thread.id.as_str(),
                thread.workspace_id.as_str(),
                thread.title,
                provider_name(thread.provider),
                thread.created_at.as_str(),
                thread.updated_at.as_str(),
                settings.model.as_ref().map(RequiredText::as_str),
                permission_name(settings.permission),
                settings.plan_mode,
                settings.context_limit_tokens.map(i64::from),
                report_format_text(&settings),
                worktree_id.as_ref().map(WorktreeId::as_str),
            ],
        )?;
        if inserted == 0 {
            return Err(StoreError::UnknownWorkspace(thread.workspace_id));
        }
        transaction.commit()?;
        Ok(thread)
    }

    /// The workspace's threads, oldest first (by `created_at`, then insertion order).
    /// `Err(UnknownWorkspace)` when the workspace does not exist.
    pub fn list_threads(&self, workspace_id: &WorkspaceId) -> Result<Vec<Thread>, StoreError> {
        let workspace_exists: bool = self.connection.query_row(
            "SELECT EXISTS (SELECT 1 FROM workspaces WHERE id = ?1)",
            [workspace_id.as_str()],
            |row| row.get(0),
        )?;
        if !workspace_exists {
            return Err(StoreError::UnknownWorkspace(workspace_id.clone()));
        }
        let mut statement = self.connection.prepare_cached(
            "SELECT id, workspace_id, title, provider, created_at, updated_at FROM threads
             WHERE workspace_id = ?1 ORDER BY created_at, rowid",
        )?;
        let threads = statement.query_map([workspace_id.as_str()], thread_from_row)?;
        Ok(threads.collect::<Result<_, _>>()?)
    }

    /// The thread, its settings, and what its provider needs. `Err(UnknownThread)` when no thread
    /// has this id.
    pub fn provider_thread(&self, thread_id: &ThreadId) -> Result<ProviderThread, StoreError> {
        provider_thread(&self.connection, thread_id)
    }

    /// The thread, its settings, and what its next turn waits on.
    pub fn thread_details(&self, thread_id: &ThreadId) -> Result<ThreadDetails, StoreError> {
        let thread = self.provider_thread(thread_id)?;
        Ok(ThreadDetails {
            archived_at: thread.lifecycle.archived_at().cloned(),
            paused: thread.lifecycle.pause_reason().cloned(),
            running_turn: thread.lifecycle.running_turn().cloned(),
            thread: thread.thread,
            place: thread.place,
            settings: thread.settings,
            queue: self.pending_messages(thread_id)?,
            drafts: self.drafts(thread_id)?,
            approvals: self.waiting_approvals(thread_id)?,
            questions: self.waiting_questions(thread_id)?,
            last_seq: self.last_seq(thread_id)?,
        })
    }

    /// Every thread whose log shows a turn running, with that turn. After a restart no process
    /// runs any of them.
    pub fn threads_with_running_turns(&self) -> Result<Vec<(ThreadId, TurnId)>, StoreError> {
        let mut statement = self.connection.prepare_cached(
            "SELECT id, running_turn FROM threads WHERE running_turn IS NOT NULL ORDER BY rowid",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((ThreadId::new(row.get(0)?), TurnId::new(row.get(1)?)))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The folders threads that are not archived work in: a worktree's path, or the project
    /// folder as the user gave it.
    pub fn folders_in_use(&self) -> Result<Vec<String>, StoreError> {
        let mut statement = self.connection.prepare_cached(
            "SELECT DISTINCT COALESCE(worktrees.path, workspaces.path)
             FROM threads JOIN workspaces ON workspaces.id = threads.workspace_id
               LEFT JOIN worktrees ON worktrees.id = threads.worktree_id
             WHERE threads.archived_at IS NULL",
        )?;
        let folders = statement.query_map([], |row| row.get(0))?;
        Ok(folders.collect::<Result<_, _>>()?)
    }

    /// The folders of threads currently running a turn or submitting a message, archived or not.
    /// Codex records a turn only once it took the message, and its agent may act on it before then.
    pub fn busy_folders(&self) -> Result<Vec<String>, StoreError> {
        let mut statement = self.connection.prepare_cached(
            "SELECT DISTINCT COALESCE(worktrees.path, workspaces.path)
             FROM threads JOIN workspaces ON workspaces.id = threads.workspace_id
               LEFT JOIN worktrees ON worktrees.id = threads.worktree_id
             WHERE threads.running_turn IS NOT NULL
                OR EXISTS (SELECT 1 FROM thread_messages
                           WHERE thread_messages.thread_id = threads.id
                             AND thread_messages.status = 'submitting')",
        )?;
        let folders = statement.query_map([], |row| row.get(0))?;
        Ok(folders.collect::<Result<_, _>>()?)
    }
}

impl ThreadWrite<'_> {
    /// The thread as this write sees it.
    pub fn provider_thread(&self) -> Result<ProviderThread, StoreError> {
        provider_thread(&self.transaction, self.thread_id())
    }

    /// The thread's running turn and pause. `Err(ThreadArchived)` for an archived thread, which
    /// takes no more work.
    pub(crate) fn require_active_thread(&self) -> Result<ActiveThreadState, StoreError> {
        let lifecycle = self.transaction.query_row(
            "SELECT archived_at, paused, running_turn FROM threads WHERE id = ?1",
            [self.thread_id().as_str()],
            |row| lifecycle_from_row(row, 0, 1, 2),
        )?;
        match lifecycle {
            ThreadLifecycle::Active(state) => Ok(state),
            ThreadLifecycle::Archived { .. } => {
                Err(StoreError::ThreadArchived(self.thread_id().clone()))
            }
        }
    }

    /// Replaces the thread's settings, which apply from its next turn.
    pub fn set_settings(&mut self, settings: ThreadSettings) -> Result<(), StoreError> {
        self.require_active_thread()?;
        self.transaction.execute(
            "UPDATE threads SET model = ?1, permission = ?2, plan_mode = ?3, context_limit_tokens = ?4,
               report_format = ?5
             WHERE id = ?6",
            params![
                settings.model.as_ref().map(RequiredText::as_str),
                permission_name(settings.permission),
                settings.plan_mode,
                settings.context_limit_tokens.map(i64::from),
                report_format_text(&settings),
                self.thread_id().as_str(),
            ],
        )?;
        self.append(ThreadEventBody::SettingsChanged { settings })?;
        Ok(())
    }

    /// Pauses the thread's queue for `reason`. Returns false, and records nothing, when it is
    /// already paused for the same reason. An open continuation of another stop is cancelled or
    /// handed to the user in this write (see [`ThreadWrite::move_open_continuation_for_new_pause`]).
    pub fn pause(&mut self, reason: PauseReason) -> Result<bool, StoreError> {
        if self.require_active_thread()?.pause_reason.as_ref() == Some(&reason) {
            return Ok(false);
        }
        self.transaction.execute(
            "UPDATE threads SET paused = ?1 WHERE id = ?2",
            params![to_column(&reason), self.thread_id().as_str()],
        )?;
        self.append(ThreadEventBody::ThreadPaused {
            reason: reason.clone(),
        })?;
        self.move_open_continuation_for_new_pause(Some(&reason))?;
        Ok(true)
    }

    /// Lets the thread's queue run again. Returns false, and records nothing, when it was not
    /// paused. An open continuation goes to the user in this write, because nothing pauses the
    /// thread at its stop any more.
    pub fn resume(&mut self) -> Result<bool, StoreError> {
        if self.require_active_thread()?.pause_reason.is_none() {
            return Ok(false);
        }
        self.transaction.execute(
            "UPDATE threads SET paused = NULL WHERE id = ?1",
            [self.thread_id().as_str()],
        )?;
        self.append(ThreadEventBody::ThreadResumed)?;
        self.move_open_continuation_for_new_pause(None)?;
        Ok(true)
    }

    /// Archives the thread, clears its pause, and cancels its open continuation, so nothing starts
    /// in it again, and returns it as archived. Refused while a turn runs or anything waits: a
    /// message, an approval, or a question. Archiving an archived thread changes nothing.
    pub fn archive(&mut self) -> Result<ProviderThread, StoreError> {
        let thread = self.provider_thread()?;
        let ThreadLifecycle::Active(active) = &thread.lifecycle else {
            return Ok(thread);
        };
        let refusals = [
            (active.running_turn.is_some(), "a turn runs; stop it first"),
            (
                !self.pending_messages()?.is_empty(),
                "messages wait in its queue; remove or discard them first",
            ),
            (
                self.waits_on_user()?,
                "an approval or a question waits on you",
            ),
        ];
        if let Some(&(_, why)) = refusals.iter().find(|(refused, _)| *refused) {
            return Err(StoreError::ArchiveRefused {
                thread_id: self.thread_id().clone(),
                why,
            });
        }
        if let Some(open) = self.open_continuation()? {
            let reason = "The thread was archived".to_owned();
            self.update_continuation(
                &open.id,
                open.resets_at,
                ContinuationState::Cancelled { reason },
            )?;
        }
        self.transaction.execute(
            "UPDATE threads SET archived_at = ?1, paused = NULL WHERE id = ?2",
            params![self.at().as_str(), self.thread_id().as_str()],
        )?;
        self.append(ThreadEventBody::ThreadArchived)?;
        self.provider_thread()
    }

    fn waits_on_user(&self) -> Result<bool, StoreError> {
        Ok(self.transaction.query_row(
            "SELECT EXISTS (SELECT 1 FROM approvals WHERE thread_id = ?1 AND settled_at IS NULL)
               OR EXISTS (SELECT 1 FROM questions WHERE thread_id = ?1 AND settled_at IS NULL)",
            [self.thread_id().as_str()],
            |row| row.get(0),
        )?)
    }

    /// Records that `turn_id` started. It stays the thread's running turn until
    /// [`ThreadWrite::complete_turn`]. `Err(TurnAlreadyRunning)`, writing nothing, while another
    /// turn runs.
    pub fn start_turn(&mut self, turn_id: TurnId, origin: TurnOrigin) -> Result<(), StoreError> {
        if let Some(running_turn) = self.require_active_thread()?.running_turn {
            return Err(StoreError::TurnAlreadyRunning {
                thread_id: self.thread_id().clone(),
                running_turn,
            });
        }
        self.transaction.execute(
            "UPDATE threads SET running_turn = ?1 WHERE id = ?2",
            params![turn_id.as_str(), self.thread_id().as_str()],
        )?;
        self.append(ThreadEventBody::TurnStarted { turn_id, origin })?;
        Ok(())
    }

    /// Records how `turn_id` ended and clears the running turn. `Err(TurnNotRunning)`, writing
    /// nothing, when `turn_id` is not the thread's running turn.
    pub fn complete_turn(
        &mut self,
        turn_id: TurnId,
        outcome: TurnOutcome,
        changes: TurnChanges,
        context: Option<ContextUsage>,
    ) -> Result<(), StoreError> {
        self.require_active_thread()?;
        let cleared = self.transaction.execute(
            "UPDATE threads SET running_turn = NULL WHERE id = ?1 AND running_turn = ?2",
            params![self.thread_id().as_str(), turn_id.as_str()],
        )?;
        if cleared == 0 {
            return Err(StoreError::TurnNotRunning {
                thread_id: self.thread_id().clone(),
                turn_id,
            });
        }
        self.append(ThreadEventBody::TurnCompleted {
            turn_id,
            outcome,
            changes,
            context,
        })?;
        Ok(())
    }

    /// Records that a provider session now serves the thread under the provider's own id, and the
    /// plan that pays for it.
    pub fn begin_provider_session(
        &mut self,
        provider: Provider,
        native_id: &str,
        plan: Option<String>,
    ) -> Result<(), StoreError> {
        self.require_active_thread()?;
        let now = self.at().as_str().to_owned();
        self.transaction.execute(
            "UPDATE provider_sessions SET ended_at = ?1 WHERE thread_id = ?2 AND ended_at IS NULL",
            params![now, self.thread_id().as_str()],
        )?;
        self.transaction.execute(
            "INSERT INTO provider_sessions (id, thread_id, provider, native_id, started_at, plan)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                Uuid::new_v4().to_string(),
                self.thread_id().as_str(),
                provider_name(provider),
                native_id,
                now,
                plan,
            ],
        )?;
        self.append(ThreadEventBody::ProviderSession { provider, plan })?;
        Ok(())
    }
}

fn provider_thread(
    connection: &Connection,
    thread_id: &ThreadId,
) -> Result<ProviderThread, StoreError> {
    let thread = connection
        .query_row(
            "SELECT threads.id, threads.workspace_id, threads.title, threads.provider,
               threads.created_at, threads.updated_at,
               COALESCE(worktrees.path, workspaces.path), threads.model,
               threads.permission, threads.plan_mode, threads.context_limit_tokens,
               threads.paused, threads.running_turn,
               (SELECT native_id FROM provider_sessions
                WHERE thread_id = threads.id AND ended_at IS NULL
                ORDER BY started_at DESC LIMIT 1),
               threads.report_format,
               worktrees.id, worktrees.path, worktrees.branch, worktrees.ownership, worktrees.base,
               threads.archived_at
             FROM threads JOIN workspaces ON workspaces.id = threads.workspace_id
               LEFT JOIN worktrees ON worktrees.id = threads.worktree_id
             WHERE threads.id = ?1",
            [thread_id.as_str()],
            provider_thread_from_row,
        )
        .optional()?;
    thread.ok_or_else(|| StoreError::UnknownThread(thread_id.clone()))
}

fn provider_thread_from_row(row: &Row<'_>) -> rusqlite::Result<ProviderThread> {
    Ok(ProviderThread {
        thread: thread_from_row(row)?,
        folder: row.get(6)?,
        place: place_from_row(row, 15)?,
        lifecycle: lifecycle_from_row(row, 20, 11, 12)?,
        settings: settings_from_row(row)?,
        native_id: row.get(13)?,
    })
}

/// A row that breaks the archived-thread invariant, which migration 9's triggers keep out, fails
/// the read rather than load as an archived thread with work in it.
fn lifecycle_from_row(
    row: &Row<'_>,
    archived_at_index: usize,
    paused_index: usize,
    running_turn_index: usize,
) -> rusqlite::Result<ThreadLifecycle> {
    let state = ActiveThreadState {
        running_turn: row
            .get::<_, Option<String>>(running_turn_index)?
            .map(TurnId::new),
        pause_reason: from_column(row, paused_index)?,
    };
    match optional_timestamp_column(row, archived_at_index, "archived_at")? {
        None => Ok(ThreadLifecycle::Active(state)),
        Some(archived_at) if state == ActiveThreadState::default() => {
            Ok(ThreadLifecycle::Archived { archived_at })
        }
        Some(_) => Err(unreadable(
            archived_at_index,
            "an archived thread still records a running turn or a pause".to_owned(),
        )),
    }
}

/// Columns 7 to 10, `model, permission, plan_mode, context_limit_tokens`, and 14, `report_format`.
///
/// A stored blank model loads as unset, which runs the provider's default, so a thread written
/// before every provider's settings were checked stays readable. A stored limit that
/// `ContextLimit` refuses is a row this build cannot read, and reading fails. The column's `CHECK`
/// and its integer type keep every stored limit inside the range, so this is a guard for a
/// database written by something else.
fn settings_from_row(row: &Row<'_>) -> rusqlite::Result<ThreadSettings> {
    let permission: String = row.get(8)?;
    Ok(ThreadSettings {
        model: row
            .get::<_, Option<String>>(7)?
            .and_then(|model| RequiredText::new(&model)),
        permission: from_stored_name(
            Permission::ALL,
            permission_name,
            &permission,
            8,
            "permission",
        )?,
        plan_mode: row.get(9)?,
        context_limit_tokens: row
            .get::<_, Option<i64>>(10)?
            .map(|tokens| {
                ContextLimit::from_stored(tokens)
                    .ok_or_else(|| unreadable(10, format!("context limit {tokens} out of range")))
            })
            .transpose()?,
        report_format: row
            .get::<_, Option<String>>(14)?
            .map(|text| {
                serde_json::from_str(&text)
                    .map_err(|error| unreadable(14, format!("report format: {error}")))
            })
            .transpose()?,
    })
}

/// The stored text of the settings' report format.
fn report_format_text(settings: &ThreadSettings) -> Option<String> {
    settings
        .report_format
        .as_ref()
        .map(|format| serde_json::to_string(format).expect("a JSON object always serializes"))
}

/// A row whose first six columns are `id, workspace_id, title, provider, created_at, updated_at`.
fn thread_from_row(row: &Row<'_>) -> rusqlite::Result<Thread> {
    let provider: String = row.get(3)?;
    Ok(Thread {
        id: ThreadId::new(row.get(0)?),
        workspace_id: WorkspaceId::new(row.get(1)?),
        title: row.get(2)?,
        provider: from_stored_name(Provider::ALL, provider_name, &provider, 3, "provider")?,
        created_at: timestamp_column(row, 4, "created_at")?,
        updated_at: timestamp_column(row, 5, "updated_at")?,
    })
}
