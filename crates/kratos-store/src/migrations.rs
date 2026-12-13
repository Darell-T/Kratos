use rusqlite::{Connection, TransactionBehavior};

use crate::OpenError;

const STEPS: [&str; 11] = [
    include_str!("../migrations/0001_workspaces_and_threads.sql"),
    include_str!("../migrations/0002_codex_threads.sql"),
    include_str!("../migrations/0003_claude_threads.sql"),
    include_str!("../migrations/0004_plan_mode.sql"),
    include_str!("../migrations/0005_thread_sandbox_and_usage.sql"),
    include_str!("../migrations/0006_messages_from_threads.sql"),
    include_str!("../migrations/0007_report_format.sql"),
    include_str!("../migrations/0008_thread_places.sql"),
    include_str!("../migrations/0009_thread_lifecycle_invariants.sql"),
    include_str!("../migrations/0010_message_drafts.sql"),
    include_str!("../migrations/0011_thread_effort.sql"),
];

pub const SCHEMA_VERSION: u32 = 11;
const _: () = assert!(STEPS.len() == SCHEMA_VERSION as usize);

pub(crate) fn schema_version(connection: &Connection) -> rusqlite::Result<u32> {
    connection.pragma_query_value(None, "user_version", |row| row.get(0))
}

pub(crate) fn migrate(connection: &mut Connection, from: u32) -> Result<(), OpenError> {
    for (index, step) in STEPS.iter().enumerate().skip(from as usize) {
        let version = index as u32 + 1;
        apply(connection, version, step)
            .map_err(|source| OpenError::Migration { version, source })?;
    }
    Ok(())
}

fn apply(connection: &mut Connection, version: u32, step: &str) -> rusqlite::Result<()> {
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    transaction.execute_batch(step)?;
    transaction.pragma_update(None, "user_version", version)?;
    transaction.commit()
}
