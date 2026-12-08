use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::Duration;

use kratos_protocol::{
    CreateThread, CreateWorkspace, Seq, Thread, ThreadEvent, ThreadEventBody, ThreadId, WorkspaceId,
};
use kratos_store::{
    BackupId, Checkout, DirectoryError, NewPlace, OpenError, Removal, RemovalEnd, RestoreError,
    SCHEMA_VERSION, Store, StoreError, WorktreeClaim, WorktreeReservation, WorktreeState, restore,
};
use rusqlite::Connection;
use rusqlite::types::Value;
use serde_json::json;
use tempfile::TempDir;

const STEPS: [&str; 10] = [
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
];

fn home() -> TempDir {
    tempfile::tempdir().unwrap()
}

fn live_database(home: &Path) -> PathBuf {
    home.join("kratos.db")
}

fn backup_files(home: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(home.join("backups")) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn workspace_request(name: &str, path: &str) -> CreateWorkspace {
    serde_json::from_value(json!({ "name": name, "path": path })).unwrap()
}

fn thread_request(workspace_id: &WorkspaceId, title: &str, provider: &str) -> CreateThread {
    let body =
        json!({ "workspaceId": workspace_id.as_str(), "title": title, "provider": provider });
    serde_json::from_value(body).unwrap()
}

fn message(text: &str) -> ThreadEventBody {
    ThreadEventBody::UserMessage {
        text: text.to_owned(),
    }
}

fn append(
    store: &mut Store,
    thread_id: &ThreadId,
    body: ThreadEventBody,
) -> Result<ThreadEvent, StoreError> {
    let mut write = store.write_thread(thread_id)?;
    write.append(body)?;
    Ok(write.commit()?.pop().expect("the write appended one event"))
}

fn seed_thread(store: &mut Store, title: &str) -> Thread {
    let workspace = store
        .create_workspace(&workspace_request("repo", "/tmp/repo"))
        .unwrap();
    store
        .create_thread(
            &thread_request(&workspace.id, title, "codex"),
            &NewPlace::ProjectFolder {
                folder: workspace.path.clone(),
            },
        )
        .unwrap()
}

/// A thread's place in the checkout standing at `reservation`'s path, as a borrowed worktree.
fn borrowed_at(reservation: &WorktreeReservation) -> NewPlace {
    NewPlace::Borrowed(Checkout {
        path: reservation.path.clone(),
        repository: reservation.repository.clone(),
        branch: Some(reservation.branch.clone()),
    })
}

fn seqs(store: &Store, thread_id: &ThreadId, after: u64, max_bytes: usize) -> Vec<u64> {
    let events = store
        .events_after(thread_id, Seq::new(after), max_bytes)
        .unwrap();
    events.iter().map(|event| event.seq.get()).collect()
}

/// Writes `home/kratos.db` at schema `version`, with one workspace, thread, and event, plus a Codex
/// thread at version 2 and up and a Claude thread at version 3 and up.
fn database_at_version(home: &Path, version: u32) {
    fs::create_dir_all(home).unwrap();
    let connection = Connection::open(live_database(home)).unwrap();
    connection
        .pragma_update(None, "journal_mode", "WAL")
        .unwrap();
    for (index, step) in STEPS.iter().take(version as usize).enumerate() {
        connection.execute_batch(step).unwrap();
        connection
            .pragma_update(None, "user_version", index as u32 + 1)
            .unwrap();
    }
    connection
        .execute_batch(
            "INSERT INTO workspaces (id, name, path, created_at)
               VALUES ('workspace-1', 'repo', '/work/repo', '2030-01-01T00:00:00.000Z');
             INSERT INTO threads (id, workspace_id, title, provider, created_at, updated_at)
               VALUES ('thread-1', 'workspace-1', 'chat', 'codex', '2030-01-01T00:00:01.000Z', '2030-01-01T00:00:02.000Z');
             INSERT INTO thread_events (thread_id, seq, at, event)
               VALUES ('thread-1', 1, '2030-01-01T00:00:02.000Z', '{\"kind\":\"user.message\",\"text\":\"old\"}');",
        )
        .unwrap();
    if version >= 2 {
        connection
            .execute_batch(
                "INSERT INTO codex_threads (id, folder, model, permissions, paused_error)
                 VALUES ('thread-1', '/work/repo', 'gpt-test', 'askMe', NULL);",
            )
            .unwrap();
    }
    if version >= 3 {
        connection
            .execute_batch(
                "INSERT INTO claude_threads (id, folder, model, permissions, paused_error, running_turn)
                 VALUES ('thread-1', '/work/repo', NULL, 'askMe', NULL, NULL);",
            )
            .unwrap();
    }
}

fn user_version(database: &Path) -> u32 {
    let connection = Connection::open(database).unwrap();
    connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap()
}

fn contents(database: &Path) -> Vec<String> {
    let connection = Connection::open(database).unwrap();
    let mut lines = vec![format!("user_version = {}", user_version(database))];
    let mut tables = connection
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name")
        .unwrap();
    let names: Vec<String> = tables
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(|name| name.unwrap())
        .collect();
    for table in names {
        let mut statement = connection
            .prepare(&format!("SELECT * FROM {table}"))
            .unwrap();
        let width = statement.column_count();
        let rows = statement
            .query_map([], |row| {
                (0..width)
                    .map(|index| row.get::<_, Value>(index))
                    .collect::<Result<Vec<_>, _>>()
            })
            .unwrap();
        lines.extend(rows.map(|values| format!("{table}: {:?}", values.unwrap())));
    }
    lines
}

fn rows_of(contents: &[String], table: &str) -> Vec<String> {
    let prefix = format!("{table}: ");
    contents
        .iter()
        .filter(|line| line.starts_with(&prefix))
        .cloned()
        .collect()
}

fn rows(database: &Path, table: &str) -> Vec<Vec<Value>> {
    let connection = Connection::open(database).unwrap();
    let mut statement = connection
        .prepare(&format!("SELECT * FROM {table} ORDER BY rowid"))
        .or_else(|_| connection.prepare(&format!("SELECT * FROM {table}")))
        .unwrap();
    let width = statement.column_count();
    let rows = statement
        .query_map([], |row| {
            (0..width)
                .map(|index| row.get::<_, Value>(index))
                .collect::<Result<Vec<_>, _>>()
        })
        .unwrap();
    rows.map(|row| row.unwrap()).collect()
}

fn open_error(home: &Path) -> OpenError {
    Store::open(home).err().expect("the open should fail")
}

#[test]
fn numbers_events_per_thread_from_one() {
    // Catches a seq shared across threads or starting at 0, and a last_seq that disagrees with the
    // log.
    let home = home();
    let mut store = Store::open(home.path()).unwrap();
    let first = seed_thread(&mut store, "first");
    let second = seed_thread(&mut store, "second");
    let quiet = seed_thread(&mut store, "quiet");

    let appended = [
        append(&mut store, &first.id, message("a")).unwrap().seq,
        append(&mut store, &first.id, message("b")).unwrap().seq,
        append(&mut store, &second.id, message("c")).unwrap().seq,
    ];

    assert_eq!(appended, [Seq::new(1), Seq::new(2), Seq::new(1)]);
    let all = store
        .events_after(&first.id, Seq::BEFORE_FIRST, usize::MAX)
        .unwrap();
    assert_eq!(
        all.iter()
            .map(|event| event.event.clone())
            .collect::<Vec<_>>(),
        [message("a"), message("b")]
    );
    assert_eq!(seqs(&store, &first.id, 1, usize::MAX), [2]);
    assert!(seqs(&store, &first.id, 2, usize::MAX).is_empty());
    assert_eq!(store.last_seq(&first.id).unwrap(), Seq::new(2));
    assert_eq!(store.last_seq(&second.id).unwrap(), Seq::new(1));
    assert_eq!(store.last_seq(&quiet.id).unwrap(), Seq::BEFORE_FIRST);
}

#[test]
fn keeps_events_across_reopening() {
    // Catches commits lost on close, numbering that restarts, and a backup taken of a current
    // database, which would add one to the disk on every start.
    let home = home();
    let thread = {
        let mut store = Store::open(home.path()).unwrap();
        assert!(
            store.backup_taken().is_none(),
            "a new database has nothing to back up"
        );
        let thread = seed_thread(&mut store, "persisted");
        append(&mut store, &thread.id, message("before restart")).unwrap();
        thread
    };

    let mut reopened = Store::open(home.path()).unwrap();
    assert!(
        reopened.backup_taken().is_none(),
        "a current database is not backed up"
    );
    let listed = reopened.list_threads(&thread.workspace_id).unwrap();
    assert_eq!(
        (listed[0].id.clone(), listed[0].title.as_str()),
        (thread.id.clone(), "persisted")
    );
    assert_eq!(seqs(&reopened, &thread.id, 0, usize::MAX), [1]);
    assert_eq!(
        append(&mut reopened, &thread.id, message("after"))
            .unwrap()
            .seq,
        Seq::new(2)
    );
    drop(reopened);
    drop(Store::open(home.path()).unwrap());
    assert!(backup_files(home.path()).is_empty());
}

#[test]
fn appending_sets_the_thread_updated_at_to_the_event_time() {
    // Catches an append that forgets the thread, which would sort the thread list wrongly.
    let home = home();
    let mut store = Store::open(home.path()).unwrap();
    let thread = seed_thread(&mut store, "clock");

    thread::sleep(Duration::from_millis(10));
    let event = append(&mut store, &thread.id, message("tick")).unwrap();

    let listed = &store.list_threads(&thread.workspace_id).unwrap()[0];
    assert_eq!(listed.created_at, thread.created_at);
    assert_eq!(listed.updated_at, event.at);
    assert_ne!(listed.updated_at, listed.created_at);
}

#[test]
fn refuses_events_for_an_unknown_thread_without_writing() {
    // Catches orphan event rows, and a missing thread reported as success.
    let home = home();
    let mut store = Store::open(home.path()).unwrap();
    let missing = ThreadId::new("missing".into());

    let error = append(&mut store, &missing, message("x")).unwrap_err();
    assert!(matches!(&error, StoreError::UnknownThread(id) if *id == missing));
    assert_eq!(error.to_string(), "Unknown thread missing");
    assert!(matches!(
        store.last_seq(&missing),
        Err(StoreError::UnknownThread(_))
    ));
    assert!(seqs(&store, &missing, 0, usize::MAX).is_empty());
    assert!(rows_of(&contents(&live_database(home.path())), "thread_events").is_empty());
}

#[test]
fn lists_only_a_workspace_own_threads_oldest_first() {
    // Catches a missing WHERE (another workspace's threads leak in) or a descending order.
    let home = home();
    let mut store = Store::open(home.path()).unwrap();
    let mine = store
        .create_workspace(&workspace_request("mine", "/tmp/mine"))
        .unwrap();
    let other = store
        .create_workspace(&workspace_request("other", "/tmp/other"))
        .unwrap();
    let a = store
        .create_thread(
            &thread_request(&mine.id, "a", "claude"),
            &NewPlace::ProjectFolder {
                folder: mine.path.clone(),
            },
        )
        .unwrap();
    let b = store
        .create_thread(
            &thread_request(&mine.id, "b", "codex"),
            &NewPlace::ProjectFolder {
                folder: mine.path.clone(),
            },
        )
        .unwrap();
    let elsewhere = store
        .create_thread(
            &thread_request(&other.id, "elsewhere", "codex"),
            &NewPlace::ProjectFolder {
                folder: other.path.clone(),
            },
        )
        .unwrap();
    let c = store
        .create_thread(
            &thread_request(&mine.id, "c", "claude"),
            &NewPlace::ProjectFolder {
                folder: mine.path.clone(),
            },
        )
        .unwrap();

    assert_eq!(store.list_threads(&mine.id).unwrap(), [a, b, c]);
    assert_eq!(store.list_threads(&other.id).unwrap(), [elsewhere]);
    assert_eq!(store.list_workspaces().unwrap(), [mine, other]);
}

#[test]
fn refuses_a_thread_whose_stored_provider_it_does_not_know() {
    // Catches a provider name this build does not know read back as some provider it does.
    let home = home();
    let mut store = Store::open(home.path()).unwrap();
    let thread = seed_thread(&mut store, "from a later build");
    let connection = Connection::open(live_database(home.path())).unwrap();
    connection
        .execute_batch("PRAGMA ignore_check_constraints = ON;")
        .unwrap();
    connection
        .execute(
            "UPDATE threads SET provider = 'gemini' WHERE id = ?1",
            [thread.id.as_str()],
        )
        .unwrap();

    let error = store.list_threads(&thread.workspace_id).unwrap_err();
    assert!(matches!(error, StoreError::Sqlite(_)), "{error:?}");
    assert!(
        error.to_string().ends_with("unknown provider gemini"),
        "{error}"
    );
}

#[test]
fn reports_an_unknown_workspace_when_listing_or_creating_threads() {
    // Catches an empty list where the API must answer 404, and a thread created in a missing
    // workspace.
    let home = home();
    let mut store = Store::open(home.path()).unwrap();
    let unknown = WorkspaceId::new("nope".into());

    let listing = store.list_threads(&unknown).unwrap_err();
    assert!(matches!(&listing, StoreError::UnknownWorkspace(id) if *id == unknown));
    assert_eq!(listing.to_string(), "Unknown workspace nope");
    let creating = store
        .create_thread(
            &thread_request(&unknown, "t", "codex"),
            &NewPlace::ProjectFolder {
                folder: "/work/repo".into(),
            },
        )
        .unwrap_err();
    assert!(matches!(&creating, StoreError::UnknownWorkspace(id) if *id == unknown));
    assert!(rows_of(&contents(&live_database(home.path())), "threads").is_empty());
}

#[test]
fn pages_events_by_size_and_always_moves_forward() {
    // Catches a follower stuck forever behind one large event, and a page that overshoots its
    // budget.
    let home = home();
    let mut store = Store::open(home.path()).unwrap();
    let thread = seed_thread(&mut store, "paged");
    // Each of these events is stored as `{"kind":"user.message","text":"xxxx…"}`: 133 bytes.
    let text = "x".repeat(100);
    for _ in 0..3 {
        append(&mut store, &thread.id, message(&text)).unwrap();
    }

    assert_eq!(
        seqs(&store, &thread.id, 0, 266),
        [1, 2],
        "two events fit exactly"
    );
    assert_eq!(
        seqs(&store, &thread.id, 0, 265),
        [1],
        "one byte short of two"
    );
    assert_eq!(
        seqs(&store, &thread.id, 0, 1),
        [1],
        "an event over the budget still comes, alone"
    );
    assert_eq!(seqs(&store, &thread.id, 1, 1), [2]);
    assert_eq!(seqs(&store, &thread.id, 2, 1), [3]);
    assert!(seqs(&store, &thread.id, 3, 1).is_empty());
    assert_eq!(seqs(&store, &thread.id, 0, usize::MAX), [1, 2, 3]);
}

#[test]
fn backs_up_each_older_version_before_migrating_it() {
    // Catches a missing, partial, or post-migration backup: the backup must be the database as the
    // older build left it, and the migrated database must keep every row.
    for version in 1..SCHEMA_VERSION {
        let home = home();
        database_at_version(home.path(), version);
        let live = live_database(home.path());
        let before = contents(&live);

        let store = Store::open(home.path()).unwrap();
        let backup = store
            .backup_taken()
            .expect("an older database is backed up")
            .clone();
        drop(store);

        assert_eq!(backup.source_version, version);
        let name = format!("kratos-v{version}-{}.db", backup.id);
        assert_eq!(
            backup_files(home.path()),
            [name],
            "only the finished backup is left in the folder"
        );
        assert_eq!(
            contents(&backup.path),
            before,
            "the backup is the database before the migration"
        );
        assert_eq!(user_version(&live), SCHEMA_VERSION);
        for table in ["workspaces", "threads", "thread_events"] {
            let (old, new) = (rows(&backup.path, table), rows(&live, table));
            assert_eq!(
                new.len(),
                old.len(),
                "{table} after migrating from {version}"
            );
            for (old, new) in old.iter().zip(&new) {
                assert_eq!(
                    &new[..old.len()],
                    &old[..],
                    "{table} keeps its values after migrating from {version}"
                );
            }
        }
        let added = &rows(&live, "threads")[0][6..];
        assert_eq!(
            added,
            [
                Value::Null,
                Value::Text("askMe".into()),
                Value::Integer(0),
                Value::Null,
                Value::Null,
                Value::Null,
                Value::Null,
                Value::Null,
                Value::Null,
                Value::Null,
            ],
            "a thread from before migration 5 gets the default settings, unpaused and idle, with              no report format, in its project folder, and not archived"
        );
    }
}

#[test]
fn restores_a_backup_and_keeps_the_replaced_database_as_a_backup() {
    // Catches a restore that overwrites a backup, loses the database it replaced, or leaves a log
    // behind.
    for version in 1..SCHEMA_VERSION {
        let home = home();
        database_at_version(home.path(), version);
        let live = live_database(home.path());
        let at_version = contents(&live);
        let mut store = Store::open(home.path()).unwrap();
        let backup = store.backup_taken().unwrap().clone();
        append(
            &mut store,
            &ThreadId::new("thread-1".into()),
            message("after the migration"),
        )
        .unwrap();
        drop(store);
        let migrated = contents(&live);
        assert_ne!(migrated, at_version);

        let restored = restore(home.path(), &backup.id).unwrap();

        assert_eq!(restored.restored, backup);
        assert!(
            !home.path().join("kratos.db-wal").exists()
                && !home.path().join("kratos.db-shm").exists()
        );
        assert_eq!(
            contents(&live),
            at_version,
            "the live database is the backup again"
        );
        let replaced = restored.replaced.expect("the migrated database was saved");
        assert_eq!(replaced.source_version, SCHEMA_VERSION);
        assert_eq!(contents(&replaced.path), migrated);

        let store = Store::open(home.path()).unwrap();
        let again = store
            .backup_taken()
            .expect("the restored database is older again");
        assert_eq!(again.source_version, version);
        assert_eq!(
            backup_files(home.path()).len(),
            3,
            "the backup, the replaced database, and the new backup"
        );
    }
}

#[test]
fn restores_into_a_home_that_lost_its_database() {
    // Catches a restore that needs a live database to replace, when the case it exists for is a
    // database that was moved aside after it broke.
    let home = home();
    database_at_version(home.path(), 2);
    let at_version = contents(&live_database(home.path()));
    let backup = Store::open(home.path())
        .unwrap()
        .backup_taken()
        .unwrap()
        .clone();
    fs::remove_file(live_database(home.path())).unwrap();

    let restored = restore(home.path(), &backup.id).unwrap();

    assert!(restored.replaced.is_none());
    assert_eq!(contents(&live_database(home.path())), at_version);
}

/// The write-ahead log is left behind, as a crash would leave it.
fn crash_while_writing(home: &Path) {
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["crashed_writer", "--exact", "--ignored", "--nocapture"])
        .env("KRATOS_CRASH_HOME", home)
        .status()
        .unwrap();
    assert_eq!(
        status.code(),
        Some(3),
        "the writer should stop at its simulated crash"
    );
}

#[test]
#[ignore = "runs only as the child process of crash_while_writing"]
fn crashed_writer() {
    let home = PathBuf::from(std::env::var_os("KRATOS_CRASH_HOME").unwrap());
    let connection = Connection::open(live_database(&home)).unwrap();
    connection
        .pragma_update(None, "journal_mode", "WAL")
        .unwrap();
    connection
        .pragma_update(None, "wal_autocheckpoint", 0)
        .unwrap();
    connection
        .execute(
            "INSERT INTO workspaces (id, name, path, created_at) VALUES ('crashed', 'crashed', '/x', '2030-01-01T00:00:09.000Z')",
            [],
        )
        .unwrap();
    std::process::exit(3);
}

#[test]
fn restore_discards_the_log_a_crash_left_behind_and_saves_what_it_held() {
    // Catches a stale write-ahead log replayed into the restored file, which would mix two
    // databases.
    let home = home();
    database_at_version(home.path(), 2);
    let backup = Store::open(home.path())
        .unwrap()
        .backup_taken()
        .unwrap()
        .clone();
    crash_while_writing(home.path());
    assert!(
        home.path().join("kratos.db-wal").exists(),
        "the crash leaves a log, or this test proves nothing"
    );

    let restored = restore(home.path(), &backup.id).unwrap();

    assert!(!home.path().join("kratos.db-wal").exists());
    assert_eq!(
        contents(&live_database(home.path())),
        contents(&backup.path)
    );
    let saved = contents(&restored.replaced.unwrap().path);
    assert!(
        rows_of(&saved, "workspaces")
            .iter()
            .any(|row| row.contains("crashed")),
        "the replaced database keeps the log's commit"
    );
}

#[test]
fn refuses_orphaned_sidecars_without_installing_a_backup_or_losing_bytes() {
    // A missing main file does not prove that an external SQLite writer has closed its sidecars.
    for sidecars in [vec!["wal", "shm"], vec!["wal"], vec!["shm"]] {
        let home = home();
        database_at_version(home.path(), 2);
        let backup = Store::open(home.path())
            .unwrap()
            .backup_taken()
            .unwrap()
            .clone();
        crash_while_writing(home.path());
        fs::remove_file(live_database(home.path())).unwrap();
        for sidecar in ["wal", "shm"] {
            if !sidecars.contains(&sidecar) {
                fs::remove_file(home.path().join(format!("kratos.db-{sidecar}"))).unwrap();
            }
        }
        let before: Vec<_> = sidecars
            .iter()
            .map(|sidecar| {
                let path = home.path().join(format!("kratos.db-{sidecar}"));
                let bytes = fs::read(&path).unwrap();
                (path, bytes)
            })
            .collect();
        let backup_before = fs::read(&backup.path).unwrap();
        let files_before = backup_files(home.path());

        let result = restore(home.path(), &backup.id);

        assert!(result.is_err(), "orphaned {sidecars:?} must refuse restore");
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("orphaned SQLite sidecar"),
            "the refusal must identify the recovery problem"
        );
        assert!(!live_database(home.path()).exists());
        assert_eq!(backup_files(home.path()), files_before);
        assert_eq!(fs::read(&backup.path).unwrap(), backup_before);
        for (path, bytes) in before {
            assert_eq!(fs::read(&path).unwrap(), bytes, "{}", path.display());
        }
    }
}

#[test]
fn refuses_a_damaged_backup_and_changes_nothing() {
    // Catches a restore that installs a cut-short or mislabeled backup over a working database.
    let home = home();
    database_at_version(home.path(), 2);
    let backup = Store::open(home.path())
        .unwrap()
        .backup_taken()
        .unwrap()
        .clone();
    let live = live_database(home.path());
    let live_before = fs::read(&live).unwrap();

    let file = File::options().write(true).open(&backup.path).unwrap();
    file.set_len(fs::metadata(&backup.path).unwrap().len() / 2)
        .unwrap();
    drop(file);
    let cut_short = restore(home.path(), &backup.id).unwrap_err();
    assert!(
        matches!(cut_short, RestoreError::DamagedBackup { .. }),
        "{cut_short}"
    );

    let renamed = backup
        .path
        .with_file_name(format!("kratos-v1-{}.db", backup.id));
    fs::write(&renamed, fs::read(&backup.path).unwrap()).unwrap();
    fs::remove_file(&backup.path).unwrap();
    let mislabeled = restore(home.path(), &backup.id).unwrap_err();
    assert!(
        matches!(mislabeled, RestoreError::DamagedBackup { .. }),
        "{mislabeled}"
    );

    assert_eq!(fs::read(&live).unwrap(), live_before);
    assert_eq!(
        backup_files(home.path()).len(),
        1,
        "no database was saved, because nothing was replaced"
    );
}

#[test]
fn refuses_a_database_newer_than_this_build_and_leaves_it_untouched() {
    // Catches a build that downgrades or damages a database a newer build wrote.
    let home = home();
    database_at_version(home.path(), SCHEMA_VERSION);
    Connection::open(live_database(home.path()))
        .unwrap()
        .pragma_update(None, "user_version", SCHEMA_VERSION + 1)
        .unwrap();
    let before = fs::read(live_database(home.path())).unwrap();

    let error = open_error(home.path());

    assert!(
        matches!(
            error,
            OpenError::NewerSchema { found, supported }
                if found == SCHEMA_VERSION + 1 && supported == SCHEMA_VERSION
        ),
        "{error}"
    );
    assert_eq!(
        error.to_string(),
        format!(
            "Database schema version {} is newer than this build supports ({SCHEMA_VERSION})",
            SCHEMA_VERSION + 1
        )
    );
    assert_eq!(fs::read(live_database(home.path())).unwrap(), before);
    assert!(backup_files(home.path()).is_empty());
}

#[test]
fn a_failed_migration_keeps_the_previous_version_and_its_backup() {
    // Catches migrations run outside their own transaction: migration 4's first statement succeeds
    // and its second fails, and a half-applied step would make every later start fail on a
    // duplicate column.
    let home = home();
    database_at_version(home.path(), 3);
    let live = live_database(home.path());
    Connection::open(&live)
        .unwrap()
        .execute_batch("ALTER TABLE claude_threads ADD COLUMN plan INTEGER NOT NULL DEFAULT 0;")
        .unwrap();
    let before = contents(&live);

    let error = open_error(home.path());

    assert!(
        matches!(error, OpenError::Migration { version: 4, .. }),
        "{error}"
    );
    assert_eq!(user_version(&live), 3);
    let connection = Connection::open(&live).unwrap();
    let added: u32 = connection
        .query_row(
            "SELECT COUNT(*) FROM pragma_table_info('codex_threads') WHERE name = 'plan'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        added, 0,
        "the step that succeeded was rolled back with the one that failed"
    );
    let backups = backup_files(home.path());
    assert_eq!(backups.len(), 1);
    assert!(backups[0].starts_with("kratos-v3-"));
    assert_eq!(
        contents(&home.path().join("backups").join(&backups[0])),
        before
    );
}

#[test]
fn refuses_a_second_open_and_a_restore_while_the_directory_is_held() {
    // Catches a missing lock, which would let two engines migrate and write one database, and a
    // lock that is never released.
    let home = home();
    let store = Store::open(home.path()).unwrap();
    let id: BackupId = "018f0000-0000-7000-8000-000000000000".parse().unwrap();

    let second = open_error(home.path());
    assert!(
        matches!(second, OpenError::Directory(DirectoryError::InUse(_))),
        "{second}"
    );
    assert_eq!(
        second.to_string(),
        format!(
            "another Kratos engine is using the data directory {}",
            home.path().display()
        )
    );
    let during = restore(home.path(), &id).unwrap_err();
    assert!(
        matches!(during, RestoreError::Directory(DirectoryError::InUse(_))),
        "{during}"
    );

    drop(store);
    drop(Store::open(home.path()).unwrap());
    let after = restore(home.path(), &id).unwrap_err();
    assert!(
        matches!(after, RestoreError::UnknownBackup { .. }),
        "the lock was free, so restore got as far as the lookup: {after}"
    );
}

#[test]
fn a_reserved_worktree_stays_reserved_until_a_thread_uses_it_or_git_never_made_it() {
    // Catches a failed thread insert that drops the reservation, which would leave a worktree git
    // made with no record of being Kratos's, or a released path that stays blocked.
    let home = home();
    let mut store = Store::open(home.path()).unwrap();
    let workspace = store
        .create_workspace(&workspace_request("repo", "/work/repo"))
        .unwrap();
    let reservation = WorktreeReservation {
        path: "/work/repo/.kratos-worktrees/chat".into(),
        repository: "/work/repo/.git".into(),
        branch: "chat".into(),
    };
    let reserved = store.reserve_worktree(&reservation, "0000000").unwrap();
    let unknown = WorkspaceId::new("gone".into());

    let failed = store.create_thread(
        &thread_request(&unknown, "chat", "codex"),
        &NewPlace::Created(reserved.clone()),
    );
    assert!(matches!(failed, Err(StoreError::UnknownWorkspace(_))));
    assert!(matches!(
        store.reserve_worktree(&reservation, "0000000"),
        Err(StoreError::WorktreeTaken(_))
    ));

    store
        .create_thread(
            &thread_request(&workspace.id, "chat", "codex"),
            &NewPlace::Created(reserved.clone()),
        )
        .unwrap();
    store.release_reservation(&reserved).unwrap();
    assert!(
        matches!(
            store.reserve_worktree(&reservation, "0000000"),
            Err(StoreError::WorktreeTaken(_))
        ),
        "a worktree a thread uses is no longer a reservation to release"
    );

    let other = WorktreeReservation {
        path: "/work/repo/.kratos-worktrees/never-made".into(),
        ..reservation
    };
    let never_made = store.reserve_worktree(&other, "0000000").unwrap();
    store.release_reservation(&never_made).unwrap();
    store.reserve_worktree(&other, "0000000").unwrap();
}

#[test]
fn a_version_8_database_an_earlier_build_made_still_records_worktrees() {
    // Catches a column added to step 8 after builds had run it: a database already at version 8
    // never runs the step again, so every query of the new column fails there.
    let home = home();
    drop(Store::open(home.path()).unwrap());
    let connection = Connection::open(live_database(home.path())).unwrap();
    connection
        .execute_batch(
            "DROP TABLE worktrees;
             CREATE TABLE worktrees (
               id TEXT PRIMARY KEY,
               path TEXT NOT NULL,
               repository TEXT NOT NULL,
               branch TEXT,
               base TEXT,
               ownership TEXT NOT NULL CHECK (ownership IN ('createdByKratos', 'borrowed')),
               state TEXT NOT NULL CHECK (state IN ('creating', 'ready', 'removing', 'removed')),
               created_at TEXT NOT NULL,
               CHECK (ownership = 'createdByKratos' OR state = 'ready'),
               CHECK (ownership = 'borrowed' OR (branch IS NOT NULL AND base IS NOT NULL))
             );
             CREATE UNIQUE INDEX worktrees_by_path ON worktrees (path) WHERE state != 'removed';",
        )
        .unwrap();
    drop(connection);
    let mut store = Store::open(home.path()).unwrap();
    let workspace = store
        .create_workspace(&workspace_request("repo", "/work/repo"))
        .unwrap();
    let reservation = WorktreeReservation {
        path: "/work/repo/.kratos-worktrees/chat".into(),
        repository: "/work/repo/.git".into(),
        branch: "chat".into(),
    };

    let id = store.reserve_worktree(&reservation, "0000000").unwrap();
    store
        .create_thread(
            &thread_request(&workspace.id, "chat", "codex"),
            &NewPlace::Created(id.clone()),
        )
        .unwrap();

    let ours = store.kratos_worktrees().unwrap();
    assert_eq!(ours.len(), 1);
    assert_eq!(ours[0].id, id);
    assert!(store.unfinished_worktrees().unwrap().is_empty());
}

#[test]
fn a_version_9_database_keeps_every_message_and_takes_drafts_after_migrating() {
    let home = home();
    database_at_version(home.path(), 9);
    let live = live_database(home.path());
    Connection::open(&live)
        .unwrap()
        .execute_batch(
            "INSERT INTO thread_messages (thread_id, id, position, input, origin, status, turn_id, error, queued_at)
             VALUES ('thread-1', 'sent', 1, '[]', '{}', 'accepted', 'turn-1', NULL, '2030-01-01T00:00:03.000Z'),
                    ('thread-1', 'refused', 2, '[]', '{}', 'failed', NULL, 'no', '2030-01-01T00:00:04.000Z'),
                    ('thread-1', 'waiting', 3, '[]', '{}', 'queued', NULL, NULL, '2030-01-01T00:00:05.000Z');",
        )
        .unwrap();
    let before = rows(&live, "thread_messages");

    drop(Store::open(home.path()).unwrap());

    assert_eq!(user_version(&live), SCHEMA_VERSION);
    assert_eq!(rows(&live, "thread_messages"), before);
    let connection = Connection::open(&live).unwrap();
    let to = |status: &str| {
        connection.execute(
            "UPDATE thread_messages SET status = ?1 WHERE id = 'waiting'",
            [status],
        )
    };
    to("draft").unwrap();
    assert!(to("parked").is_err());
}

#[test]
fn a_worktree_is_removed_only_once_every_thread_in_it_is_archived_and_no_thread_joins_meanwhile() {
    // Catches a removal that starts while a thread still works in the worktree, a thread that
    // joins a worktree being removed, or a removed worktree whose path stays blocked.
    let home = home();
    let mut store = Store::open(home.path()).unwrap();
    let workspace = store
        .create_workspace(&workspace_request("repo", "/work/repo"))
        .unwrap();
    let reservation = WorktreeReservation {
        path: "/work/repo/.kratos-worktrees/chat".into(),
        repository: "/work/repo/.git".into(),
        branch: "chat".into(),
    };
    let id = store.reserve_worktree(&reservation, "0000000").unwrap();
    let thread = store
        .create_thread(
            &thread_request(&workspace.id, "chat", "codex"),
            &NewPlace::Created(id.clone()),
        )
        .unwrap();

    assert_eq!(store.begin_removal(&id).unwrap(), Removal::InUse);
    let mut write = store.write_thread(&thread.id).unwrap();
    write.archive().unwrap();
    write.commit().unwrap();
    let started = Removal::Started {
        repository: reservation.repository.clone(),
        claim: WorktreeClaim::ClaimedByThread,
    };
    assert_eq!(store.begin_removal(&id).unwrap(), started);
    let joining = store.create_thread(
        &thread_request(&workspace.id, "late", "codex"),
        &borrowed_at(&reservation),
    );
    assert!(
        matches!(joining, Err(StoreError::WorktreeTaken(_))),
        "{joining:?}"
    );
    let inside = store.create_thread(
        &thread_request(&workspace.id, "inside", "codex"),
        &NewPlace::ProjectFolder {
            folder: "/work/repo/.kratos-worktrees/chat/src".into(),
        },
    );
    assert!(
        matches!(inside, Err(StoreError::InsideRemoval(_))),
        "{inside:?}"
    );
    assert_eq!(
        store.begin_removal(&id).unwrap(),
        started,
        "a removal git refused starts again"
    );

    store.end_removal(&id, RemovalEnd::Removed).unwrap();
    assert_eq!(store.begin_removal(&id).unwrap(), Removal::Done);
    store.reserve_worktree(&reservation, "0000000").unwrap();
}

#[test]
fn a_reservation_a_removal_keeps_stays_a_reservation_no_thread_can_join() {
    // Catches a kept removal that marks a reservation no thread took as ready, which lets a
    // borrowing thread attach to Kratos's half-made leftover.
    let home = home();
    let mut store = Store::open(home.path()).unwrap();
    let workspace = store
        .create_workspace(&workspace_request("repo", "/work/repo"))
        .unwrap();
    let reservation = WorktreeReservation {
        path: "/work/repo/.kratos-worktrees/leftover".into(),
        repository: "/work/repo/.git".into(),
        branch: "leftover".into(),
    };
    let id = store.reserve_worktree(&reservation, "0000000").unwrap();
    assert_eq!(
        store.begin_removal(&id).unwrap(),
        Removal::Started {
            repository: reservation.repository.clone(),
            claim: WorktreeClaim::Unclaimed,
        }
    );

    store.end_removal(&id, RemovalEnd::Kept).unwrap();

    let joining = store.create_thread(
        &thread_request(&workspace.id, "late", "codex"),
        &borrowed_at(&reservation),
    );
    assert!(
        matches!(joining, Err(StoreError::WorktreeTaken(_))),
        "{joining:?}"
    );
    assert_eq!(store.unfinished_worktrees().unwrap()[0].id, id);
}

#[test]
fn a_worktree_another_checkout_replaced_while_its_removal_was_blocked_can_be_closed() {
    // Catches a close that only sees ready worktrees, so a checkout standing where a blocked
    // removal left Kratos's record can never be borrowed.
    let home = home();
    let mut store = Store::open(home.path()).unwrap();
    let workspace = store
        .create_workspace(&workspace_request("repo", "/work/repo"))
        .unwrap();
    let reservation = WorktreeReservation {
        path: "/work/repo/.kratos-worktrees/chat".into(),
        repository: "/work/repo/.git".into(),
        branch: "chat".into(),
    };
    let id = store.reserve_worktree(&reservation, "0000000").unwrap();
    let thread = store
        .create_thread(
            &thread_request(&workspace.id, "chat", "codex"),
            &NewPlace::Created(id.clone()),
        )
        .unwrap();
    let mut write = store.write_thread(&thread.id).unwrap();
    write.archive().unwrap();
    write.commit().unwrap();
    assert!(matches!(
        store.begin_removal(&id).unwrap(),
        Removal::Started { .. }
    ));

    store.close_replaced_worktree(&id).unwrap();

    let borrowed = store.create_thread(
        &thread_request(&workspace.id, "users", "codex"),
        &borrowed_at(&reservation),
    );
    assert!(borrowed.is_ok(), "{borrowed:?}");
}

#[test]
fn a_transition_from_the_wrong_state_changes_nothing_and_a_refused_take_names_the_state() {
    // Catches a transition that moves a worktree out of a state it does not start from, and a
    // take of a worktree that exists but is no reservation reported as an unknown worktree.
    let home = home();
    let mut store = Store::open(home.path()).unwrap();
    let workspace = store
        .create_workspace(&workspace_request("repo", "/work/repo"))
        .unwrap();
    let reservation = WorktreeReservation {
        path: "/work/repo/.kratos-worktrees/chat".into(),
        repository: "/work/repo/.git".into(),
        branch: "chat".into(),
    };
    let id = store.reserve_worktree(&reservation, "0000000").unwrap();

    store.end_removal(&id, RemovalEnd::Removed).unwrap();
    store.close_replaced_worktree(&id).unwrap();
    assert_eq!(
        store.kratos_worktree(&id).unwrap().unwrap().state,
        WorktreeState::Creating,
        "a reservation Kratos may still be making is never closed"
    );
    let thread = store
        .create_thread(
            &thread_request(&workspace.id, "chat", "codex"),
            &NewPlace::Created(id.clone()),
        )
        .unwrap();
    store.release_reservation(&id).unwrap();
    assert_eq!(
        store.kratos_worktree(&id).unwrap().unwrap().state,
        WorktreeState::Ready,
        "a reservation a thread took is no longer released"
    );
    let taken_twice = store.create_thread(
        &thread_request(&workspace.id, "again", "codex"),
        &NewPlace::Created(id.clone()),
    );
    assert!(
        matches!(
            taken_twice,
            Err(StoreError::NotAReservation {
                state: WorktreeState::Ready,
                ..
            })
        ),
        "{taken_twice:?}"
    );
    let unknown = kratos_protocol::WorktreeId::new("gone".into());
    let never_reserved = store.create_thread(
        &thread_request(&workspace.id, "never", "codex"),
        &NewPlace::Created(unknown),
    );
    assert!(
        matches!(never_reserved, Err(StoreError::UnknownWorktree(_))),
        "{never_reserved:?}"
    );

    let mut write = store.write_thread(&thread.id).unwrap();
    write.archive().unwrap();
    write.commit().unwrap();
    assert_eq!(
        store.begin_removal(&id).unwrap(),
        Removal::Started {
            repository: reservation.repository.clone(),
            claim: WorktreeClaim::ClaimedByThread,
        }
    );
    store.end_removal(&id, RemovalEnd::Kept).unwrap();
    store.end_removal(&id, RemovalEnd::Removed).unwrap();
    assert_eq!(
        store.kratos_worktree(&id).unwrap().unwrap().state,
        WorktreeState::Ready,
        "a kept worktree a thread took is ready again"
    );
}
