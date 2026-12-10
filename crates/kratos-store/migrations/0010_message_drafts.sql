-- Never edit this file: databases in the field have already run it.
-- Version 10 adds the message status `draft`: a queued message the user took back by stopping the
-- turn it waited behind. SQLite cannot change a CHECK in place, so the table is rebuilt with every
-- row copied.
  CREATE TABLE thread_messages_v10 (
    thread_id TEXT NOT NULL REFERENCES threads (id),
    id TEXT NOT NULL,
    position INTEGER NOT NULL,
    input TEXT NOT NULL,
    origin TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('queued', 'draft', 'submitting', 'accepted', 'failed', 'unknown', 'cancelled')),
    turn_id TEXT,
    error TEXT,
    queued_at TEXT NOT NULL,
    PRIMARY KEY (thread_id, id),
    UNIQUE (thread_id, position),
    CHECK (status != 'accepted' OR turn_id IS NOT NULL),
    CHECK ((status IN ('failed', 'unknown')) = (error IS NOT NULL))
  ) WITHOUT ROWID;
  INSERT INTO thread_messages_v10 (thread_id, id, position, input, origin, status, turn_id, error, queued_at)
    SELECT thread_id, id, position, input, origin, status, turn_id, error, queued_at FROM thread_messages;
  DROP TABLE thread_messages;
  ALTER TABLE thread_messages_v10 RENAME TO thread_messages;
