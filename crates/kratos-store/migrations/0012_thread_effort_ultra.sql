-- Never edit this file: databases in the field have already run it.
-- Version 12 expands the effort CHECK constraint on threads to allow `ultra`.
  CREATE TABLE threads_v12 (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces (id),
    title TEXT NOT NULL,
    provider TEXT NOT NULL CHECK (provider IN ('codex', 'claude')),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    model TEXT,
    permission TEXT NOT NULL DEFAULT 'askMe' CHECK (permission IN ('askMe', 'approveForMe', 'fullAccess')),
    plan_mode INTEGER NOT NULL DEFAULT 0 CHECK (plan_mode IN (0, 1)),
    context_limit_tokens INTEGER CHECK (context_limit_tokens > 0),
    sandbox TEXT,
    paused TEXT,
    running_turn TEXT,
    report_format TEXT CHECK (report_format IS NULL OR json_valid(report_format)),
    worktree_id TEXT REFERENCES worktrees (id),
    archived_at TEXT,
    effort TEXT CHECK (effort IS NULL OR effort IN ('low', 'medium', 'high', 'xhigh', 'max', 'ultra'))
  );
  INSERT INTO threads_v12 (
    id, workspace_id, title, provider, created_at, updated_at, model, permission, plan_mode,
    context_limit_tokens, sandbox, paused, running_turn, report_format, worktree_id, archived_at,
    effort
  )
    SELECT
      id, workspace_id, title, provider, created_at, updated_at, model, permission, plan_mode,
      context_limit_tokens, sandbox, paused, running_turn, report_format, worktree_id, archived_at,
      effort
    FROM threads;
  DROP TABLE threads;
  ALTER TABLE threads_v12 RENAME TO threads;
  CREATE INDEX threads_by_workspace ON threads (workspace_id);
  CREATE INDEX threads_by_worktree ON threads (worktree_id) WHERE worktree_id IS NOT NULL;
  CREATE TRIGGER archived_thread_insert_stays_idle
    BEFORE INSERT ON threads
    WHEN NEW.archived_at IS NOT NULL AND (NEW.running_turn IS NOT NULL OR NEW.paused IS NOT NULL)
  BEGIN
    SELECT RAISE(ABORT, 'an archived thread cannot run a turn or hold a pause');
  END;
  CREATE TRIGGER archived_thread_update_stays_idle
    BEFORE UPDATE OF archived_at, running_turn, paused ON threads
    WHEN NEW.archived_at IS NOT NULL AND (NEW.running_turn IS NOT NULL OR NEW.paused IS NOT NULL)
  BEGIN
    SELECT RAISE(ABORT, 'an archived thread cannot run a turn or hold a pause');
  END;
