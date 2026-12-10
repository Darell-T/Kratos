-- Never edit this file: databases in the field have already run it.
-- Version 9 makes an archived thread idle for good: it never runs a turn or holds a pause. Builds
-- before it archived a paused thread and kept the pause, which usage recovery then read as work to
-- continue, and a background turn that started during an archive could leave running. An active
-- thread may still run a turn and hold a pause at once.
  UPDATE threads SET paused = NULL, running_turn = NULL WHERE archived_at IS NOT NULL;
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
