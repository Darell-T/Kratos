//! A thread's lifecycle: an archived thread takes no more work, and a turn starts and ends once.

use std::path::Path;

use kratos_protocol::{
    Approval, ApprovalDecision, ApprovalId, ApprovalOutcome, ApprovalRequest, AskReason,
    Continuation, ContinuationId, ContinuationState, CreateThread, CreateWorkspace, ExtraAccess,
    MessageId, MessageInput, MessageOrigin, MessageStatus, PauseReason, Provider, Question,
    QuestionId, RequiredText, Seq, ThreadId, ThreadSettings, TurnChanges, TurnId, TurnOrigin,
    TurnOutcome, UsageWait,
};
use kratos_store::{Enqueued, NewPlace, QueuePlace, Settle, Store, StoreError, ThreadWrite};
use rusqlite::Connection;
use serde_json::json;
use tempfile::TempDir;

const MAX_PENDING: usize = 10;

const VERSION_8_STEPS: [&str; 8] = [
    include_str!("../migrations/0001_workspaces_and_threads.sql"),
    include_str!("../migrations/0002_codex_threads.sql"),
    include_str!("../migrations/0003_claude_threads.sql"),
    include_str!("../migrations/0004_plan_mode.sql"),
    include_str!("../migrations/0005_thread_sandbox_and_usage.sql"),
    include_str!("../migrations/0006_messages_from_threads.sql"),
    include_str!("../migrations/0007_report_format.sql"),
    include_str!("../migrations/0008_thread_places.sql"),
];

fn store_with_thread(home: &Path) -> (Store, ThreadId) {
    let mut store = Store::open(home).unwrap();
    let workspace: CreateWorkspace =
        serde_json::from_value(json!({ "name": "repo", "path": "/work/repo" })).unwrap();
    let workspace = store.create_workspace(&workspace).unwrap();
    let request: CreateThread = serde_json::from_value(
        json!({ "workspaceId": workspace.id, "title": "chat", "provider": "codex" }),
    )
    .unwrap();
    let thread = store
        .create_thread(
            &request,
            &NewPlace::ProjectFolder {
                folder: workspace.path.clone(),
            },
        )
        .unwrap();
    (store, thread.id)
}

fn turn(value: &str) -> TurnId {
    TurnId::new(value.into())
}

fn text(value: &str) -> Vec<MessageInput> {
    vec![MessageInput::Text {
        text: RequiredText::new(value).unwrap(),
    }]
}

fn no_changes() -> TurnChanges {
    TurnChanges {
        files: Vec::new(),
        edited_since_command: false,
        ran_command: false,
    }
}

fn usage_limit(turn_id: &str) -> PauseReason {
    PauseReason::UsageLimit {
        turn_id: turn(turn_id),
        resets_at: None,
    }
}

fn approval(name: &str) -> Approval {
    Approval {
        id: ApprovalId::new(name.into()),
        turn_id: turn("turn-1"),
        request: ApprovalRequest::Command {
            command: "rm -rf build".into(),
            cwd: None,
            reason: None,
            access: ExtraAccess::default(),
        },
        why: AskReason::Dangerous,
    }
}

fn question(name: &str) -> Question {
    Question {
        id: QuestionId::new(name.into()),
        turn_id: turn("turn-1"),
        items: Vec::new(),
        blocking: true,
    }
}

fn continuation(name: &str, turn_id: &str) -> Continuation {
    Continuation {
        id: ContinuationId::new(name.into()),
        turn_id: turn(turn_id),
        waits_on: UsageWait {
            provider: Provider::Codex,
            account: Some("acct".into()),
            limit_ids: vec!["codex".into()],
        },
        resets_at: None,
        state: ContinuationState::Scheduled,
    }
}

fn kinds(store: &Store, thread: &ThreadId) -> Vec<String> {
    store
        .events_after(thread, Seq::BEFORE_FIRST, usize::MAX)
        .unwrap()
        .into_iter()
        .map(|event| {
            serde_json::to_value(event.event).unwrap()["kind"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect()
}

fn write<T>(
    store: &mut Store,
    thread: &ThreadId,
    change: impl FnOnce(&mut ThreadWrite<'_>) -> Result<T, StoreError>,
) -> T {
    let mut write = store.write_thread(thread).unwrap();
    let value = change(&mut write).unwrap();
    write.commit().unwrap();
    value
}

/// Runs `change` and commits the write whatever it returned, so a refused change that still
/// wrote something shows in the thread's log and row.
fn attempt<T>(
    store: &mut Store,
    thread: &ThreadId,
    change: impl FnOnce(&mut ThreadWrite<'_>) -> Result<T, StoreError>,
) -> Result<T, StoreError> {
    let mut write = store.write_thread(thread).unwrap();
    let result = change(&mut write);
    write.commit().unwrap();
    result
}

fn archive(store: &mut Store, thread: &ThreadId) {
    write(store, thread, |write| write.archive().map(drop));
}

type Change = fn(&mut ThreadWrite<'_>) -> Result<(), StoreError>;

#[test]
fn an_archived_thread_refuses_every_change_to_its_state() {
    // Catches a mutator that only enqueue_message guarded: an archived thread that still takes
    // settings, pauses, turns, provider sessions, requests, or continuations.
    let home = TempDir::new().unwrap();
    let (mut store, thread) = store_with_thread(home.path());
    write(&mut store, &thread, |write| {
        write.pause(usage_limit("turn-0"))?;
        write
            .add_continuation(continuation("planned", "turn-0"))
            .map(drop)
    });
    archive(&mut store, &thread);
    let log = kinds(&store, &thread);
    let changes: [(&str, Change); 11] = [
        ("set_settings", |write| {
            write.set_settings(ThreadSettings::default())
        }),
        ("pause", |write| {
            write.pause(PauseReason::Interrupted).map(drop)
        }),
        ("resume", |write| write.resume().map(drop)),
        ("start_turn", |write| {
            write.start_turn(turn("turn-1"), TurnOrigin::Messages)
        }),
        ("complete_turn", |write| {
            write.complete_turn(turn("turn-1"), TurnOutcome::Completed, no_changes(), None)
        }),
        ("begin_provider_session", |write| {
            write.begin_provider_session(Provider::Codex, "native-1", None)
        }),
        ("request_approval", |write| {
            write.request_approval(approval("a-1"))
        }),
        ("ask_question", |write| write.ask_question(question("q-1"))),
        ("add_continuation", |write| {
            write
                .add_continuation(continuation("late", "turn-1"))
                .map(drop)
        }),
        ("update_continuation", |write| {
            write
                .update_continuation(
                    &ContinuationId::new("planned".into()),
                    None,
                    ContinuationState::Scheduled,
                )
                .map(drop)
        }),
        ("enqueue_message", |write| {
            write
                .enqueue_message(
                    &MessageId::new("new".into()),
                    text("new"),
                    MessageOrigin::User,
                    QueuePlace::Back,
                    MAX_PENDING,
                )
                .map(drop)
        }),
    ];

    let allowed: Vec<String> = changes
        .into_iter()
        .filter_map(|(name, change)| {
            let result = attempt(&mut store, &thread, change);
            let refused = matches!(&result, Err(StoreError::ThreadArchived(id)) if *id == thread);
            (!refused).then(|| format!("{name}: {result:?}"))
        })
        .collect();
    assert!(allowed.is_empty(), "not refused: {allowed:#?}");
    assert_eq!(kinds(&store, &thread), log);
}

#[test]
fn an_archived_thread_still_answers_a_repeated_request_with_what_was_recorded() {
    // Catches an archive guard placed ahead of the idempotent replays: a client resending a
    // message, or a second device settling an approval, after the thread was archived.
    let home = TempDir::new().unwrap();
    let (mut store, thread) = store_with_thread(home.path());
    let sent = MessageId::new("sent".into());
    write(&mut store, &thread, |write| {
        write.enqueue_message(
            &sent,
            text("sent"),
            MessageOrigin::User,
            QueuePlace::Back,
            MAX_PENDING,
        )?;
        write.set_message_status(&sent, MessageStatus::Cancelled)?;
        write.request_approval(approval("a-1"))?;
        write.settle_approval(
            &ApprovalId::new("a-1".into()),
            Settle::Decide(ApprovalDecision::Decline),
        )?;
        write.ask_question(question("q-1"))?;
        write.settle_question(&QuestionId::new("q-1".into()), Settle::Decide(()))?;
        Ok(())
    });
    archive(&mut store, &thread);
    let log = kinds(&store, &thread);

    let resent = write(&mut store, &thread, |write| {
        write.enqueue_message(
            &sent,
            text("sent"),
            MessageOrigin::User,
            QueuePlace::Back,
            MAX_PENDING,
        )
    });
    let decided_again = write(&mut store, &thread, |write| {
        write.settle_approval(
            &ApprovalId::new("a-1".into()),
            Settle::Decide(ApprovalDecision::Accept),
        )
    });
    let answered_again = write(&mut store, &thread, |write| {
        write.settle_question(&QuestionId::new("q-1".into()), Settle::Close("late".into()))
    });

    assert!(matches!(resent, Enqueued::Existing(ref message) if message.id == sent));
    assert_eq!(
        decided_again,
        ApprovalOutcome::Decided {
            decision: ApprovalDecision::Decline
        }
    );
    assert_eq!(answered_again, kratos_protocol::QuestionOutcome::Answered);
    assert_eq!(kinds(&store, &thread), log);
}

#[test]
fn archiving_a_paused_thread_clears_the_pause_and_leaves_usage_recovery() {
    // Catches an archive that keeps the pause, so recovery after a restart plans a continuation
    // for a thread that takes no more work.
    let home = TempDir::new().unwrap();
    let (mut store, thread) = store_with_thread(home.path());
    write(&mut store, &thread, |write| {
        write.pause(usage_limit("turn-1")).map(drop)
    });
    assert_eq!(
        store.unplanned_usage_stops(Provider::Codex).unwrap(),
        [(thread.clone(), turn("turn-1"))]
    );

    archive(&mut store, &thread);

    let details = store.thread_details(&thread).unwrap();
    assert!(details.archived_at.is_some());
    assert_eq!(details.paused, None);
    assert!(
        store
            .unplanned_usage_stops(Provider::Codex)
            .unwrap()
            .is_empty()
    );
}

/// Writes a version 8 database whose one thread is archived but still records `pause` and
/// `running_turn`, as an earlier build's archive could leave it.
fn version_8_database_with_an_archived_thread(
    home: &Path,
    pause: Option<&PauseReason>,
    running_turn: Option<&str>,
) {
    std::fs::create_dir_all(home).unwrap();
    let connection = Connection::open(home.join("kratos.db")).unwrap();
    for (index, step) in VERSION_8_STEPS.iter().enumerate() {
        connection.execute_batch(step).unwrap();
        connection
            .pragma_update(None, "user_version", index as u32 + 1)
            .unwrap();
    }
    let pause = pause.map(|pause| serde_json::to_string(pause).unwrap());
    connection
        .execute(
            "INSERT INTO workspaces (id, name, path, created_at)
               VALUES ('workspace-1', 'repo', '/work/repo', '2030-01-01T00:00:00.000Z')",
            [],
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO threads (id, workspace_id, title, provider, created_at, updated_at, paused,
               running_turn, archived_at)
             VALUES ('thread-1', 'workspace-1', 'chat', 'codex', '2030-01-01T00:00:01.000Z',
               '2030-01-01T00:00:02.000Z', ?1, ?2, '2030-01-01T00:00:03.000Z')",
            rusqlite::params![pause, running_turn],
        )
        .unwrap();
}

#[test]
fn migrating_clears_the_pause_an_earlier_build_left_on_an_archived_thread() {
    // Catches a migration that keeps the pause an earlier archive left, which usage recovery would
    // read as work to continue.
    let home = TempDir::new().unwrap();
    version_8_database_with_an_archived_thread(home.path(), Some(&usage_limit("turn-1")), None);
    let thread = ThreadId::new("thread-1".into());

    let store = Store::open(home.path()).unwrap();

    let details = store.thread_details(&thread).unwrap();
    assert!(details.archived_at.is_some());
    assert_eq!(details.paused, None);
    assert!(
        store
            .unplanned_usage_stops(Provider::Codex)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        store.backup_taken().map(|backup| backup.source_version),
        Some(8)
    );
}

#[test]
fn migrating_ends_the_turn_an_earlier_build_left_on_an_archived_thread() {
    // Catches a migration that keeps the running turn a background turn could leave on a thread
    // archived under version 8: the read then fails, and turn recovery stops the engine starting.
    let home = TempDir::new().unwrap();
    version_8_database_with_an_archived_thread(home.path(), None, Some("turn-1"));
    let thread = ThreadId::new("thread-1".into());

    let store = Store::open(home.path()).unwrap();

    let details = store.thread_details(&thread).unwrap();
    assert!(details.archived_at.is_some());
    assert_eq!(details.running_turn, None);
    assert!(store.threads_with_running_turns().unwrap().is_empty());
}

#[test]
fn the_database_refuses_an_archived_thread_that_runs_a_turn_or_holds_a_pause() {
    // Catches the invariant living only in Rust, where a write that skips ThreadWrite could store
    // an archived thread with a running turn or a pause.
    let home = TempDir::new().unwrap();
    let (mut store, thread) = store_with_thread(home.path());
    archive(&mut store, &thread);
    let connection = Connection::open(home.path().join("kratos.db")).unwrap();
    let pause = serde_json::to_string(&PauseReason::Interrupted).unwrap();

    let running = connection.execute(
        "UPDATE threads SET running_turn = 'turn-1' WHERE id = ?1",
        [thread.as_str()],
    );
    let paused = connection.execute(
        "UPDATE threads SET paused = ?1 WHERE id = ?2",
        [pause.as_str(), thread.as_str()],
    );
    let inserted = connection.execute(
        "INSERT INTO threads (id, workspace_id, title, provider, created_at, updated_at,
           running_turn, archived_at)
         SELECT 'thread-2', workspace_id, 'copy', 'codex', created_at, updated_at, 'turn-1',
           archived_at
         FROM threads WHERE id = ?1",
        [thread.as_str()],
    );

    for (what, result) in [
        ("running turn", running),
        ("pause", paused),
        ("insert", inserted),
    ] {
        let error = result.expect_err(what).to_string();
        assert!(error.contains("archived thread"), "{what}: {error}");
    }
    let details = store.thread_details(&thread).unwrap();
    assert_eq!((details.running_turn, details.paused), (None, None));
}

#[test]
fn an_archived_row_that_still_records_a_turn_fails_the_read() {
    // Catches a damaged row read as an archived thread with a running turn, a state the rest of
    // the engine assumes cannot exist.
    let home = TempDir::new().unwrap();
    let (mut store, thread) = store_with_thread(home.path());
    archive(&mut store, &thread);
    let connection = Connection::open(home.path().join("kratos.db")).unwrap();
    connection
        .execute_batch(
            "DROP TRIGGER IF EXISTS archived_thread_insert_stays_idle;
             DROP TRIGGER IF EXISTS archived_thread_update_stays_idle;",
        )
        .unwrap();
    connection
        .execute(
            "UPDATE threads SET running_turn = 'turn-1' WHERE id = ?1",
            [thread.as_str()],
        )
        .unwrap();

    let error = store.thread_details(&thread).unwrap_err();

    assert!(matches!(error, StoreError::Sqlite(_)), "{error:?}");
    assert!(error.to_string().contains("archived thread"), "{error}");
}

#[test]
fn starting_a_turn_while_another_runs_is_refused_and_records_nothing() {
    // Catches a start that overwrites the running turn, which would lose the turn recovery must
    // end after a restart and log a second start with no end for the first.
    let home = TempDir::new().unwrap();
    let (mut store, thread) = store_with_thread(home.path());
    write(&mut store, &thread, |write| {
        write.start_turn(turn("turn-1"), TurnOrigin::Messages)
    });
    let log = kinds(&store, &thread);

    let refused = attempt(&mut store, &thread, |write| {
        write.start_turn(turn("turn-2"), TurnOrigin::Messages)
    });

    assert!(
        matches!(
            &refused,
            Err(StoreError::TurnAlreadyRunning { thread_id, running_turn })
                if *thread_id == thread && *running_turn == turn("turn-1")
        ),
        "{refused:?}"
    );
    assert_eq!(
        store.thread_details(&thread).unwrap().running_turn,
        Some(turn("turn-1"))
    );
    assert_eq!(kinds(&store, &thread), log);
}

#[test]
fn completing_a_turn_that_is_not_running_is_refused_and_records_nothing() {
    // Catches a completion logged for a turn the thread is not running: on an idle thread, or
    // under the wrong turn id while another turn runs, which would also leave that turn running.
    let home = TempDir::new().unwrap();
    let (mut store, thread) = store_with_thread(home.path());
    let complete = |turn_id: &'static str| {
        move |write: &mut ThreadWrite<'_>| {
            write.complete_turn(turn(turn_id), TurnOutcome::Completed, no_changes(), None)
        }
    };

    let idle = attempt(&mut store, &thread, complete("turn-1"));
    write(&mut store, &thread, |write| {
        write.start_turn(turn("turn-1"), TurnOrigin::Messages)
    });
    let log = kinds(&store, &thread);
    let wrong_turn = attempt(&mut store, &thread, complete("turn-2"));

    for (turn_id, refused) in [("turn-1", idle), ("turn-2", wrong_turn)] {
        assert!(
            matches!(
                &refused,
                Err(StoreError::TurnNotRunning { thread_id, turn_id: refused_turn })
                    if *thread_id == thread && *refused_turn == turn(turn_id)
            ),
            "{turn_id}: {refused:?}"
        );
    }
    assert_eq!(kinds(&store, &thread), log);
    assert_eq!(
        store.thread_details(&thread).unwrap().running_turn,
        Some(turn("turn-1"))
    );
    write(&mut store, &thread, complete("turn-1"));
    assert_eq!(kinds(&store, &thread), ["turn.started", "turn.completed"]);
}

#[test]
fn a_running_turn_and_a_pause_can_hold_together_on_an_active_thread() {
    // Catches a lifecycle model that makes a pause and a running turn exclusive: Codex pauses a
    // thread whose steer it may not have taken while the turn still runs.
    let home = TempDir::new().unwrap();
    let (mut store, thread) = store_with_thread(home.path());
    let uncertain = PauseReason::DeliveryUncertain {
        message_id: MessageId::new("steer".into()),
        error: "Codex did not answer".into(),
    };

    write(&mut store, &thread, |write| {
        write.start_turn(turn("turn-1"), TurnOrigin::Messages)?;
        write.pause(uncertain.clone()).map(drop)
    });

    let details = store.thread_details(&thread).unwrap();
    assert_eq!(details.running_turn, Some(turn("turn-1")));
    assert_eq!(details.paused, Some(uncertain));
}
