//! The thread records: the message queue, approvals, questions, continuations, and thread state.

use std::path::Path;

use kratos_protocol::{
    Approval, ApprovalDecision, ApprovalId, ApprovalOutcome, ApprovalRequest, AskReason,
    ContextLimit, Continuation, ContinuationId, ContinuationState, CreateThread, CreateWorkspace,
    ExtraAccess, MessageId, MessageInput, MessageOrigin, MessageStatus, PauseReason, Permission,
    Provider, Question, QuestionId, QuestionOutcome, ReportFormat, RequiredText, Seq, ThreadId,
    ThreadSettings, TurnChanges, TurnId, TurnOutcome, UsageWait,
};
use kratos_store::{
    ContinuationNotSendable, ContinueCheckbox, Enqueued, NewPlace, QueuePlace, Settle, Store,
    StoreError,
};
use rusqlite::Connection;
use serde_json::json;
use tempfile::TempDir;

const MAX_PENDING: usize = 10;

fn home() -> TempDir {
    tempfile::tempdir().unwrap()
}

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

fn text(value: &str) -> Vec<MessageInput> {
    vec![MessageInput::Text {
        text: RequiredText::new(value).unwrap(),
    }]
}

fn id(value: &str) -> MessageId {
    MessageId::new(value.into())
}

fn enqueue(store: &mut Store, thread: &ThreadId, message: &str, place: QueuePlace) -> Enqueued {
    let mut write = store.write_thread(thread).unwrap();
    let enqueued = write
        .enqueue_message(
            &id(message),
            text(message),
            MessageOrigin::User,
            place,
            MAX_PENDING,
        )
        .unwrap();
    write.commit().unwrap();
    enqueued
}

fn set_status(
    store: &mut Store,
    thread: &ThreadId,
    message: &str,
    status: MessageStatus,
) -> Result<(), StoreError> {
    let mut write = store.write_thread(thread).unwrap();
    write.set_message_status(&id(message), status)?;
    write.commit().unwrap();
    Ok(())
}

fn queue(store: &Store, thread: &ThreadId) -> Vec<String> {
    store
        .pending_messages(thread)
        .unwrap()
        .into_iter()
        .map(|message| message.id.to_string())
        .collect()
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

fn approval(name: &str) -> Approval {
    Approval {
        id: ApprovalId::new(name.into()),
        turn_id: TurnId::new("turn-1".into()),
        request: ApprovalRequest::Command {
            command: "rm -rf build".into(),
            cwd: None,
            reason: None,
            access: ExtraAccess::default(),
        },
        why: AskReason::Dangerous,
    }
}

#[test]
fn a_full_queue_refuses_a_new_message_and_a_resent_id_stores_nothing_new() {
    // Catches a limit checked outside the write that stores the message, which lets an eleventh
    // message in, and a client retry that queues the same message twice.
    let home = home();
    let (mut store, thread) = store_with_thread(home.path());
    for n in 0..MAX_PENDING {
        assert!(matches!(
            enqueue(&mut store, &thread, &format!("m{n}"), QueuePlace::Back),
            Enqueued::Added(_)
        ));
    }
    let events_before = kinds(&store, &thread).len();

    let full = enqueue(&mut store, &thread, "m10", QueuePlace::Back);
    let again = enqueue(&mut store, &thread, "m3", QueuePlace::Back);

    assert_eq!(
        full,
        Enqueued::Full {
            pending: MAX_PENDING
        }
    );
    assert!(matches!(again, Enqueued::Existing(ref message) if message.id == id("m3")));
    assert_eq!(
        kinds(&store, &thread).len(),
        events_before,
        "nothing was recorded"
    );
    assert_eq!(queue(&store, &thread).len(), MAX_PENDING);
    assert!(store.message(&thread, &id("m10")).unwrap().is_none());
}

#[test]
fn a_delivered_message_leaves_room_and_a_continuation_goes_ahead_of_the_waiting_ones() {
    // Catches a limit that counts delivered messages, which would refuse work forever, and a
    // continuation queued behind the messages written after the turn it carries on.
    let home = home();
    let (mut store, thread) = store_with_thread(home.path());
    for message in ["a", "b", "c"] {
        enqueue(&mut store, &thread, message, QueuePlace::Back);
    }
    set_status(&mut store, &thread, "a", MessageStatus::Submitting).unwrap();
    let accepted = MessageStatus::Accepted {
        turn_id: TurnId::new("turn-1".into()),
    };
    set_status(&mut store, &thread, "a", accepted).unwrap();

    enqueue(&mut store, &thread, "first", QueuePlace::Front);

    assert_eq!(queue(&store, &thread), ["first", "b", "c"]);
}

#[test]
fn a_message_whose_delivery_is_uncertain_is_never_queued_again() {
    // Catches a store that lets a caller resend a message the provider may already have acted on.
    // Only the provider's history or the user may settle it.
    let home = home();
    let (mut store, thread) = store_with_thread(home.path());
    enqueue(&mut store, &thread, "m", QueuePlace::Back);
    set_status(&mut store, &thread, "m", MessageStatus::Submitting).unwrap();
    let unknown = MessageStatus::Unknown {
        error: "Codex exited".into(),
    };
    set_status(&mut store, &thread, "m", unknown).unwrap();
    let events_before = kinds(&store, &thread);

    let resend = set_status(&mut store, &thread, "m", MessageStatus::Queued);
    let send_again = set_status(&mut store, &thread, "m", MessageStatus::Submitting);

    for refused in [resend, send_again] {
        assert!(
            matches!(
                refused,
                Err(StoreError::MessageTransition {
                    from: MessageStatus::Unknown { .. },
                    ..
                })
            ),
            "{refused:?}"
        );
    }
    assert_eq!(kinds(&store, &thread), events_before);
    set_status(&mut store, &thread, "m", MessageStatus::Cancelled).unwrap();
    assert!(queue(&store, &thread).is_empty());
}

#[test]
fn a_stop_takes_the_queue_back_as_drafts_that_leave_room_and_go_to_the_back_when_sent() {
    let home = home();
    let (mut store, thread) = store_with_thread(home.path());
    for message in ["sending", "b", "c"] {
        enqueue(&mut store, &thread, message, QueuePlace::Back);
    }
    set_status(&mut store, &thread, "sending", MessageStatus::Submitting).unwrap();

    let mut write = store.write_thread(&thread).unwrap();
    let drafted = write.draft_queued_messages().unwrap();
    write.commit().unwrap();

    let drafted: Vec<_> = drafted
        .iter()
        .map(|m| (m.id.to_string(), m.status.clone()))
        .collect();
    assert_eq!(
        drafted,
        [
            ("b".to_owned(), MessageStatus::Draft),
            ("c".to_owned(), MessageStatus::Draft)
        ]
    );
    assert_eq!(queue(&store, &thread), ["sending"]);
    let drafts: Vec<_> = store
        .thread_details(&thread)
        .unwrap()
        .drafts
        .into_iter()
        .map(|m| m.id.to_string())
        .collect();
    assert_eq!(drafts, ["b", "c"]);
    for n in 0..MAX_PENDING - 2 {
        enqueue(&mut store, &thread, &format!("m{n}"), QueuePlace::Back);
    }

    let mut write = store.write_thread(&thread).unwrap();
    let sent = write.send_draft(&id("c"), MAX_PENDING).unwrap();
    write.commit().unwrap();
    assert_eq!(sent.map(|m| m.status), Some(MessageStatus::Queued));
    assert_eq!(queue(&store, &thread).last().map(String::as_str), Some("c"));
    let mut write = store.write_thread(&thread).unwrap();
    let full = write.send_draft(&id("b"), MAX_PENDING).unwrap();
    let not_a_draft = write.send_draft(&id("c"), MAX_PENDING);
    drop(write);

    assert_eq!(full, None);
    assert!(
        matches!(
            not_a_draft,
            Err(StoreError::MessageTransition {
                from: MessageStatus::Queued,
                ..
            })
        ),
        "{not_a_draft:?}"
    );
    set_status(&mut store, &thread, "b", MessageStatus::Cancelled).unwrap();
    assert!(store.thread_details(&thread).unwrap().drafts.is_empty());
}

#[test]
fn a_write_that_fails_halfway_leaves_neither_its_change_nor_its_event() {
    // Catches a compound write that commits its first step before a later one fails, which would
    // leave an event that reports a change the records do not hold, or the reverse.
    let home = home();
    let (mut store, thread) = store_with_thread(home.path());

    let mut write = store.write_thread(&thread).unwrap();
    write
        .enqueue_message(
            &id("m"),
            text("m"),
            MessageOrigin::User,
            QueuePlace::Back,
            MAX_PENDING,
        )
        .unwrap();
    let failed = write.set_message_status(&id("missing"), MessageStatus::Submitting);
    drop(write);

    assert!(matches!(failed, Err(StoreError::UnknownMessage { .. })));
    assert!(kinds(&store, &thread).is_empty());
    assert!(store.message(&thread, &id("m")).unwrap().is_none());
}

#[test]
fn the_first_decision_on_an_approval_counts_and_a_later_one_gets_it_back() {
    // Catches a second device overwriting the first decision, or getting an error instead of the
    // recorded outcome, and a close that reopens a decided request.
    let home = home();
    let (mut store, thread) = store_with_thread(home.path());
    let mut write = store.write_thread(&thread).unwrap();
    write.request_approval(approval("a-1")).unwrap();
    write.commit().unwrap();
    let approval_id = ApprovalId::new("a-1".into());

    let mut settle = |settle| {
        let mut write = store.write_thread(&thread).unwrap();
        let outcome = write.settle_approval(&approval_id, settle).unwrap();
        write.commit().unwrap();
        outcome
    };
    let first = settle(Settle::Decide(ApprovalDecision::Decline));
    let second = settle(Settle::Decide(ApprovalDecision::Accept));
    let close = settle(Settle::Close("The turn ended".into()));

    let declined = ApprovalOutcome::Decided {
        decision: ApprovalDecision::Decline,
    };
    assert_eq!(
        [first, second, close],
        [declined.clone(), declined.clone(), declined.clone()]
    );
    assert_eq!(
        kinds(&store, &thread),
        ["approval.requested", "approval.decided"]
    );
    let stored = store.approval(&approval_id).unwrap().unwrap();
    assert_eq!(
        (stored.thread_id, stored.outcome),
        (thread.clone(), declined)
    );
    assert!(store.waiting_approvals(&thread).unwrap().is_empty());
}

#[test]
fn an_approval_of_another_thread_is_unknown_to_this_one() {
    // Catches a decision routed through the wrong thread, which would record it in that thread's
    // log.
    let home = home();
    let (mut store, thread) = store_with_thread(home.path());
    let workspace = store.list_workspaces().unwrap().remove(0);
    let other: CreateThread = serde_json::from_value(
        json!({ "workspaceId": workspace.id, "title": "other", "provider": "codex" }),
    )
    .unwrap();
    let other = store
        .create_thread(
            &other,
            &NewPlace::ProjectFolder {
                folder: workspace.path.clone(),
            },
        )
        .unwrap()
        .id;
    let mut write = store.write_thread(&thread).unwrap();
    write.request_approval(approval("a-1")).unwrap();
    write.commit().unwrap();

    let mut write = store.write_thread(&other).unwrap();
    let wrong = write.settle_approval(
        &ApprovalId::new("a-1".into()),
        Settle::Decide(ApprovalDecision::Accept),
    );

    assert!(matches!(wrong, Err(StoreError::UnknownApproval(_))));
}

#[test]
fn a_damaged_stored_time_fails_the_read_naming_its_column_and_value() {
    // Catches a time that is not a timestamp being read as if it were one, to be replaced by a
    // default later.
    for (table, column) in [("threads", "created_at"), ("thread_events", "at")] {
        let home = home();
        let (mut store, thread) = store_with_thread(home.path());
        enqueue(&mut store, &thread, "hello", QueuePlace::Back);
        Connection::open(home.path().join("kratos.db"))
            .unwrap()
            .execute(&format!("UPDATE {table} SET {column} = 'last tuesday'"), [])
            .unwrap();

        let error = store
            .thread_details(&thread)
            .map(drop)
            .and_then(|()| {
                store
                    .events_after(&thread, Seq::BEFORE_FIRST, usize::MAX)
                    .map(drop)
            })
            .unwrap_err()
            .to_string();

        assert!(
            error.contains(column) && error.contains("last tuesday"),
            "{table}: {error}"
        );
    }
}

#[test]
fn a_damaged_time_in_a_stored_pause_fails_the_read() {
    // Catches an invalid reset time in JSON entering the scheduler as a valid pause reason.
    let home = home();
    let (store, thread) = store_with_thread(home.path());
    let pause = json!({"reason": "usageLimit", "turnId": "turn-1", "resetsAt": "last tuesday"});
    Connection::open(home.path().join("kratos.db"))
        .unwrap()
        .execute("UPDATE threads SET paused = ?1", [pause.to_string()])
        .unwrap();

    let error = store.thread_details(&thread).unwrap_err().to_string();

    assert!(error.contains("last tuesday"), "{error}");
}

#[test]
fn a_damaged_time_in_a_stored_event_fails_the_read() {
    // Catches invalid nested timestamps in event bodies being replayed as valid protocol values.
    let home = home();
    let (mut store, thread) = store_with_thread(home.path());
    enqueue(&mut store, &thread, "hello", QueuePlace::Back);
    let event = json!({"kind": "thread.paused", "reason": "usageLimit", "turnId": "turn-1",
                       "resetsAt": "last tuesday"});
    Connection::open(home.path().join("kratos.db"))
        .unwrap()
        .execute("UPDATE thread_events SET event = ?1", [event.to_string()])
        .unwrap();

    let result = store.events_after(&thread, Seq::BEFORE_FIRST, usize::MAX);

    assert!(
        matches!(&result, Err(StoreError::UnreadableEvent { .. })),
        "{result:?}"
    );
    assert!(result.unwrap_err().to_string().contains("last tuesday"));
}

#[test]
fn an_answered_question_keeps_no_answer_text() {
    // Catches answers written to the records, where a secret answer (a password) would stay.
    let home = home();
    let (mut store, thread) = store_with_thread(home.path());
    let question = Question {
        id: QuestionId::new("q-1".into()),
        turn_id: TurnId::new("turn-1".into()),
        items: Vec::new(),
        blocking: true,
    };
    let mut write = store.write_thread(&thread).unwrap();
    write.ask_question(question).unwrap();
    let outcome = write
        .settle_question(&QuestionId::new("q-1".into()), Settle::Decide(()))
        .unwrap();
    write.commit().unwrap();

    assert_eq!(outcome, QuestionOutcome::Answered);
    let database = Connection::open(home.path().join("kratos.db")).unwrap();
    let columns: Vec<String> = database
        .prepare("SELECT name FROM pragma_table_info('questions')")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(|name| name.unwrap())
        .collect();
    assert!(
        !columns
            .iter()
            .any(|name| name.contains("answer") && name != "answered")
    );
}

fn continuation(name: &str, state: ContinuationState) -> Continuation {
    Continuation {
        id: ContinuationId::new(name.into()),
        turn_id: TurnId::new("turn-1".into()),
        waits_on: UsageWait {
            provider: Provider::Codex,
            account: Some("acct".into()),
            limit_ids: vec!["codex".into()],
        },
        resets_at: None,
        state,
    }
}

#[test]
fn a_thread_has_one_open_continuation_and_sending_it_queues_its_message_once() {
    // Catches two schedulers' timers each planning a continuation for one stop, and a send that
    // queues the message but leaves the continuation open, so a restart would send it again.
    let home = home();
    let (mut store, thread) = store_with_thread(home.path());
    enqueue(&mut store, &thread, "later", QueuePlace::Back);
    let mut write = store.write_thread(&thread).unwrap();
    write
        .pause(PauseReason::UsageLimit {
            turn_id: TurnId::new("turn-1".into()),
            resets_at: None,
        })
        .unwrap();
    write
        .add_continuation(continuation("c-1", ContinuationState::Scheduled))
        .unwrap();
    write.commit().unwrap();

    let mut write = store.write_thread(&thread).unwrap();
    let mut another = continuation("c-2", ContinuationState::Scheduled);
    another.turn_id = TurnId::new("turn-2".into());
    let second = write.add_continuation(another);
    drop(write);
    let send = |store: &mut Store| {
        let mut write = store.write_thread(&thread).unwrap();
        let sent = write
            .send_continuation(
                &ContinuationId::new("c-1".into()),
                &id("continue"),
                text("continue"),
                MAX_PENDING,
            )
            .unwrap();
        write.commit().unwrap();
        sent
    };
    let first_send = send(&mut store);
    let second_send = send(&mut store);

    assert!(matches!(second, Err(StoreError::Sqlite(_))), "{second:?}");
    assert!(matches!(first_send, Ok(Enqueued::Added(_))));
    assert_eq!(
        second_send,
        Err(ContinuationNotSendable::NotScheduled),
        "a sent continuation sends nothing more"
    );
    assert_eq!(queue(&store, &thread), ["continue", "later"]);
    let message = store.message(&thread, &id("continue")).unwrap().unwrap();
    assert_eq!(
        message.origin,
        MessageOrigin::Continuation {
            continuation_id: ContinuationId::new("c-1".into())
        }
    );
    assert!(store.open_continuations().unwrap().is_empty());
}

#[test]
fn a_sent_or_cancelled_source_turn_cannot_get_another_continuation() {
    for terminal in [
        ContinuationState::Sent {
            message_id: id("already-sent"),
        },
        ContinuationState::Cancelled {
            reason: "user resumed".into(),
        },
    ] {
        let home = home();
        let (mut store, thread) = store_with_thread(home.path());
        let mut write = store.write_thread(&thread).unwrap();
        write
            .pause(PauseReason::UsageLimit {
                turn_id: TurnId::new("turn-1".into()),
                resets_at: None,
            })
            .unwrap();
        assert!(
            write
                .add_continuation(continuation("old", terminal.clone()))
                .unwrap()
        );
        write.commit().unwrap();
        drop(store);

        let mut store = Store::open(home.path()).unwrap();
        assert!(
            store
                .unplanned_usage_stops(Provider::Codex)
                .unwrap()
                .is_empty()
        );
        let mut write = store.write_thread(&thread).unwrap();
        assert!(
            !write
                .add_continuation(continuation("late-duplicate", ContinuationState::Scheduled))
                .unwrap(),
            "{terminal:?}"
        );
        assert!(write.commit().unwrap().is_empty());
        assert!(
            store
                .continuation(&ContinuationId::new("late-duplicate".into()))
                .unwrap()
                .is_none()
        );
    }
}

#[test]
fn a_continuation_cannot_send_after_its_source_pause_changes() {
    for pause in [
        None,
        Some(PauseReason::Interrupted),
        Some(PauseReason::UsageLimit {
            turn_id: TurnId::new("another-turn".into()),
            resets_at: None,
        }),
    ] {
        let home = home();
        let (mut store, thread) = store_with_thread(home.path());
        let mut write = store.write_thread(&thread).unwrap();
        write
            .pause(PauseReason::UsageLimit {
                turn_id: TurnId::new("turn-1".into()),
                resets_at: None,
            })
            .unwrap();
        write
            .add_continuation(continuation("c-1", ContinuationState::Scheduled))
            .unwrap();
        match pause {
            Some(pause) => {
                write.pause(pause.clone()).unwrap();
            }
            None => {
                write.resume().unwrap();
            }
        }
        write.commit().unwrap();
        let before = store.thread_details(&thread).unwrap().paused;

        let mut write = store.write_thread(&thread).unwrap();
        assert_eq!(
            write
                .send_continuation(
                    &ContinuationId::new("c-1".into()),
                    &id("stale"),
                    text("continue"),
                    MAX_PENDING
                )
                .unwrap(),
            Err(ContinuationNotSendable::NotScheduled)
        );
        assert!(write.commit().unwrap().is_empty());
        assert!(queue(&store, &thread).is_empty());
        assert_eq!(store.thread_details(&thread).unwrap().paused, before);
    }
}

#[test]
fn a_pause_change_moves_the_open_continuation_off_its_stop_in_the_same_write() {
    // Catches a scheduled continuation left beside a pause it can never lift, which the scheduler
    // noticed only when its timer fired, hours later.
    let paused_elsewhere = ContinuationState::AwaitingUser {
        why: "The thread is paused for another reason; resume it yourself".into(),
    };
    let replaced = ContinuationState::Cancelled {
        reason: "A later usage-limit stop replaced it".into(),
    };
    let resumed = ContinuationState::AwaitingUser {
        why: "The thread is no longer paused at the usage limit".into(),
    };
    for (new_pause, expected) in [
        (Some(PauseReason::Interrupted), paused_elsewhere),
        (
            Some(PauseReason::UsageLimit {
                turn_id: TurnId::new("turn-2".into()),
                resets_at: None,
            }),
            replaced,
        ),
        (None, resumed),
    ] {
        let home = home();
        let (mut store, thread) = store_with_thread(home.path());
        let mut write = store.write_thread(&thread).unwrap();
        write
            .pause(PauseReason::UsageLimit {
                turn_id: TurnId::new("turn-1".into()),
                resets_at: None,
            })
            .unwrap();
        write
            .add_continuation(continuation("c-1", ContinuationState::Scheduled))
            .unwrap();
        write.commit().unwrap();

        let mut write = store.write_thread(&thread).unwrap();
        match new_pause.clone() {
            Some(pause) => assert!(write.pause(pause).unwrap()),
            None => assert!(write.resume().unwrap()),
        }
        write.commit().unwrap();

        let (_, saved) = store
            .continuation(&ContinuationId::new("c-1".into()))
            .unwrap()
            .unwrap();
        assert_eq!(saved.state, expected, "{new_pause:?}");
    }
}

#[test]
fn the_user_s_go_cannot_schedule_a_continuation_whose_thread_left_its_stop() {
    // Catches a go that schedules a continuation nothing can send, so its timer hands it straight
    // back to the user, as often as the user says go.
    let home = home();
    let (mut store, thread) = store_with_thread(home.path());
    let mut write = store.write_thread(&thread).unwrap();
    write
        .pause(PauseReason::UsageLimit {
            turn_id: TurnId::new("turn-1".into()),
            resets_at: None,
        })
        .unwrap();
    let waiting = ContinuationState::AwaitingUser {
        why: "The wait is longer than the five-hour window".into(),
    };
    write
        .add_continuation(continuation("c-1", waiting))
        .unwrap();
    write.pause(PauseReason::Interrupted).unwrap();
    write.commit().unwrap();

    let mut write = store.write_thread(&thread).unwrap();
    let go = write.update_continuation(
        &ContinuationId::new("c-1".into()),
        None,
        ContinuationState::Scheduled,
    );

    assert!(
        matches!(&go, Err(StoreError::ContinuationNotAtItsStop(refused)) if refused.as_str() == "c-1"),
        "{go:?}"
    );
    drop(write);
    let (_, saved) = store
        .continuation(&ContinuationId::new("c-1".into()))
        .unwrap()
        .unwrap();
    assert!(
        matches!(saved.state, ContinuationState::AwaitingUser { .. }),
        "{saved:?}"
    );
}

#[test]
fn the_continue_checkbox_toggles_at_the_stop_and_is_refused_both_ways_after_it() {
    let home = home();
    let (mut store, thread) = store_with_thread(home.path());
    let id = ContinuationId::new("c-1".into());
    let mut write = store.write_thread(&thread).unwrap();
    write
        .pause(PauseReason::UsageLimit {
            turn_id: TurnId::new("turn-1".into()),
            resets_at: None,
        })
        .unwrap();
    write
        .add_continuation(continuation("c-1", ContinuationState::Scheduled))
        .unwrap();

    let unchecked = write
        .set_continue_checkbox(&id, ContinueCheckbox::Unchecked)
        .unwrap()
        .unwrap();
    let again = write
        .set_continue_checkbox(&id, ContinueCheckbox::Unchecked)
        .unwrap();
    let checked = write
        .set_continue_checkbox(&id, ContinueCheckbox::Checked)
        .unwrap()
        .unwrap();
    write.commit().unwrap();

    assert!(
        matches!(unchecked.state, ContinuationState::AwaitingUser { .. }),
        "{unchecked:?}"
    );
    assert_eq!(again, Some(unchecked));
    assert_eq!(checked.state, ContinuationState::Scheduled);
    let changes = kinds(&store, &thread)
        .into_iter()
        .filter(|kind| kind == "continuation.changed")
        .count();
    assert_eq!(
        changes, 3,
        "added, unchecked, checked: nothing for the repeat"
    );

    let mut write = store.write_thread(&thread).unwrap();
    write.pause(PauseReason::Interrupted).unwrap();
    for checkbox in [ContinueCheckbox::Checked, ContinueCheckbox::Unchecked] {
        let refused = write.set_continue_checkbox(&id, checkbox);
        assert!(
            matches!(&refused, Err(StoreError::ContinuationNotAtItsStop(_))),
            "{checkbox:?}: {refused:?}"
        );
    }
}

#[test]
fn an_open_continuation_cannot_be_recorded_away_from_its_stop() {
    // Catches a scheduled continuation written to a thread that is not paused at the stop it
    // carries on, which nothing could ever send.
    for pause in [
        None,
        Some(PauseReason::Interrupted),
        Some(PauseReason::UsageLimit {
            turn_id: TurnId::new("turn-2".into()),
            resets_at: None,
        }),
    ] {
        let home = home();
        let (mut store, thread) = store_with_thread(home.path());
        let mut write = store.write_thread(&thread).unwrap();
        if let Some(pause) = pause.clone() {
            write.pause(pause).unwrap();
        }

        let added = write.add_continuation(continuation("c-1", ContinuationState::Scheduled));

        assert!(
            matches!(&added, Err(StoreError::ContinuationNotAtItsStop(refused)) if refused.as_str() == "c-1"),
            "{pause:?}: {added:?}"
        );
        drop(write);
        assert!(
            store
                .continuation(&ContinuationId::new("c-1".into()))
                .unwrap()
                .is_none()
        );
    }
}

#[test]
fn a_pause_change_records_the_pause_before_the_continuation_change_it_causes_once() {
    // Catches the log naming the effect before its cause, and a second pause change that writes
    // the same continuation event again.
    let home = home();
    let (mut store, thread) = store_with_thread(home.path());
    let mut write = store.write_thread(&thread).unwrap();
    write
        .pause(PauseReason::UsageLimit {
            turn_id: TurnId::new("turn-1".into()),
            resets_at: None,
        })
        .unwrap();
    write
        .add_continuation(continuation("c-1", ContinuationState::Scheduled))
        .unwrap();
    write.commit().unwrap();
    let kinds = |events: Vec<kratos_protocol::ThreadEvent>| -> Vec<String> {
        events
            .into_iter()
            .map(|event| {
                serde_json::to_value(event.event).unwrap()["kind"]
                    .as_str()
                    .unwrap()
                    .to_owned()
            })
            .collect()
    };

    let mut write = store.write_thread(&thread).unwrap();
    write.pause(PauseReason::Interrupted).unwrap();
    let first = kinds(write.commit().unwrap());
    let mut write = store.write_thread(&thread).unwrap();
    write
        .pause(PauseReason::Unavailable {
            error: "codex keeps exiting".into(),
        })
        .unwrap();
    let second = kinds(write.commit().unwrap());

    assert_eq!(first, ["thread.paused", "continuation.changed"]);
    assert_eq!(second, ["thread.paused"]);
}

#[test]
fn a_thread_cannot_send_another_threads_continuation() {
    // Catches a continuation planned for one thread queueing its message on a thread that is
    // paused at the same turn id, which a timer or a stale request could name.
    let home = home();
    let (mut store, owner) = store_with_thread(home.path());
    let workspace_id = store.provider_thread(&owner).unwrap().thread.workspace_id;
    let other = store
        .create_thread(
            &serde_json::from_value(
                json!({ "workspaceId": workspace_id, "title": "other", "provider": "codex" }),
            )
            .unwrap(),
            &NewPlace::ProjectFolder {
                folder: "/work/repo".into(),
            },
        )
        .unwrap()
        .id;
    for thread in [&owner, &other] {
        let mut write = store.write_thread(thread).unwrap();
        write
            .pause(PauseReason::UsageLimit {
                turn_id: TurnId::new("turn-1".into()),
                resets_at: None,
            })
            .unwrap();
        write.commit().unwrap();
    }
    let mut write = store.write_thread(&owner).unwrap();
    write
        .add_continuation(continuation("c-1", ContinuationState::Scheduled))
        .unwrap();
    write.commit().unwrap();

    let mut write = store.write_thread(&other).unwrap();
    let sent = write.send_continuation(
        &ContinuationId::new("c-1".into()),
        &id("stray"),
        text("continue"),
        MAX_PENDING,
    );

    assert!(
        matches!(&sent, Err(StoreError::UnknownContinuation(unknown)) if unknown.as_str() == "c-1"),
        "{sent:?}"
    );
    drop(write);
    assert!(queue(&store, &other).is_empty());
    assert_eq!(store.open_continuations().unwrap().len(), 1);
}

#[test]
fn a_thread_stored_with_a_blank_model_still_loads_with_the_default_model() {
    // Catches a thread written before the engine checked every provider's settings becoming
    // unreadable, which would take its details and its events out of reach.
    let home = home();
    let (store, thread) = store_with_thread(home.path());
    drop(store);
    Connection::open(home.path().join("kratos.db"))
        .unwrap()
        .execute(
            "UPDATE threads SET model = '  ', context_limit_tokens = 5000 WHERE id = ?1",
            [thread.as_str()],
        )
        .unwrap();

    let store = Store::open(home.path()).unwrap();
    let settings = store.provider_thread(&thread).unwrap().settings;

    assert_eq!(settings.model, None);
    assert_eq!(settings.context_limit_tokens, ContextLimit::new(5000));
}

#[test]
fn the_largest_context_limit_is_stored_and_read_back_unchanged() {
    // Catches a limit above what the column holds answering 500 on insert, and a stored limit
    // that reads back changed or not at all. The API refuses this limit for every provider now,
    // so only the store can prove the round trip of the largest legal value.
    let home = home();
    let mut store = Store::open(home.path()).unwrap();
    let workspace: CreateWorkspace =
        serde_json::from_value(json!({ "name": "repo", "path": "/work/repo" })).unwrap();
    let workspace = store.create_workspace(&workspace).unwrap();
    let mut request: CreateThread = serde_json::from_value(
        json!({ "workspaceId": workspace.id, "title": "chat", "provider": "codex" }),
    )
    .unwrap();
    let largest = ContextLimit::new(i64::MAX as u64);
    request.settings = Some(ThreadSettings {
        context_limit_tokens: largest,
        ..ThreadSettings::default()
    });

    let created = store
        .create_thread(
            &request,
            &NewPlace::ProjectFolder {
                folder: workspace.path.clone(),
            },
        )
        .unwrap();
    drop(store);
    let store = Store::open(home.path()).unwrap();
    let read = store.provider_thread(&created.id).unwrap().settings;

    assert!(largest.is_some());
    assert_eq!(read.context_limit_tokens, largest);
}

#[test]
fn settings_pauses_and_running_turns_survive_reopening() {
    // Catches state kept only in memory: after a restart the engine must know a turn was running,
    // why the queue waits, and what the next turn runs with.
    let home = home();
    let (mut store, thread) = store_with_thread(home.path());
    let settings = ThreadSettings {
        model: RequiredText::new("gpt-test"),
        permission: Permission::FullAccess,
        plan_mode: true,
        context_limit_tokens: ContextLimit::new(100_000),
        report_format: Some(
            ReportFormat::new(
                json!({ "type": "object", "required": ["verdict"] })
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .unwrap(),
        ),
    };
    let reason = PauseReason::TimedOut {
        turn_id: TurnId::new("turn-0".into()),
    };
    let mut write = store.write_thread(&thread).unwrap();
    write.set_settings(settings.clone()).unwrap();
    assert!(write.pause(reason.clone()).unwrap());
    assert!(
        !write.pause(reason.clone()).unwrap(),
        "the same pause again records nothing"
    );
    write
        .start_turn(
            TurnId::new("turn-1".into()),
            kratos_protocol::TurnOrigin::Messages,
        )
        .unwrap();
    write.commit().unwrap();
    drop(store);

    let mut store = Store::open(home.path()).unwrap();
    let saved = store.provider_thread(&thread).unwrap();
    assert_eq!(saved.settings, settings);
    assert_eq!(saved.lifecycle.pause_reason(), Some(&reason));
    assert_eq!(
        store.threads_with_running_turns().unwrap(),
        [(thread.clone(), TurnId::new("turn-1".into()))]
    );

    let mut write = store.write_thread(&thread).unwrap();
    let changes = TurnChanges {
        files: Vec::new(),
        edited_since_command: false,
        ran_command: false,
    };
    write
        .complete_turn(
            TurnId::new("turn-1".into()),
            TurnOutcome::Interrupted,
            changes,
            None,
        )
        .unwrap();
    assert!(write.resume().unwrap());
    assert!(
        !write.resume().unwrap(),
        "resuming a running queue records nothing"
    );
    write.commit().unwrap();

    assert!(store.threads_with_running_turns().unwrap().is_empty());
    assert_eq!(store.thread_details(&thread).unwrap().paused, None);
    assert_eq!(
        kinds(&store, &thread),
        [
            "settings.changed",
            "thread.paused",
            "turn.started",
            "turn.completed",
            "thread.resumed"
        ]
    );
}
