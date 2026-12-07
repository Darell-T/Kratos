//! A thread's session lifecycle across parking, archiving, closing, and stopping: what a session
//! owns must end with it.

use std::time::Duration;

use kratos_engine::providers::ProviderError;
use kratos_protocol::{MessageStatus, RequiredText, ThreadEventBody, ThreadSettings};
use serde_json::json;

use crate::harness::{A, B, Harness, Launch, Options, WAIT, message_id};
use crate::requests::{approval, response, send as ask_tool};

async fn finished_turn(harness: &mut Harness) -> Launch {
    let launch = harness.begin(A, 1).await;
    harness.finish(&launch, &[A], json!({})).await;
    harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .await;
    launch
}

async fn claude_starts_a_background_report_turn(harness: &mut Harness, launch: &Launch) {
    harness
        .emit(
            launch,
            json!({ "type": "system", "subtype": "task_notification", "task_id": "t1",
                    "status": "completed", "summary": "Background command finished" }),
        )
        .await;
    harness
        .emit(
            launch,
            json!({ "type": "system", "subtype": "background_tasks_changed", "tasks": [] }),
        )
        .await;
    harness.init(launch).await;
    harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnStarted { .. }))
        .await;
}

/// Asks with `steer` until the provider stops refusing it as having no running turn, and returns
/// what it answered then. A parked provider refuses it as unavailable; a dead actor as stopped.
async fn steer_once_the_turn_is_gone(harness: &Harness) -> Result<(), ProviderError> {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let steered = harness
            .provider
            .steer(harness.thread_id.clone(), message_id(B))
            .await;
        match steered {
            Err(ProviderError::Conflict(_) | ProviderError::UnknownMessage(_)) => {}
            other => return other.map(|_| ()),
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the provider never parked"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn a_failed_write_while_a_background_turn_ends_parks_the_provider_instead_of_killing_it() {
    // Catches `on_result` recording the end of a turn that parking already cleared: with no
    // running turn and no message to name one, the actor indexed an empty list and died.
    let mut harness = Harness::start(Options::default()).await;
    let launch = finished_turn(&mut harness).await;
    claude_starts_a_background_report_turn(&mut harness, &launch).await;
    ask_tool(
        &harness,
        &launch,
        "write",
        "Write",
        json!({ "file_path": "notes.txt" }),
    )
    .await;
    approval(&mut harness).await;
    let database = harness.root.path().join("kratos").join("kratos.db");
    let sabotage = rusqlite::Connection::open(database).unwrap();
    sabotage
        .execute_batch(
            "CREATE TRIGGER no_closed_approvals BEFORE INSERT ON thread_events
             WHEN NEW.event LIKE '%\"approval.closed\"%'
             BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
        )
        .unwrap();

    harness.finish(&launch, &[], json!({})).await;
    let refused = steer_once_the_turn_is_gone(&harness).await;

    assert!(
        matches!(&refused, Err(ProviderError::Unavailable(reason)) if reason.contains("could not record")),
        "the provider must park and keep serving: {refused:?}"
    );
}

#[tokio::test]
async fn archiving_a_thread_whose_cli_is_starting_answers_the_callers_waiting_for_it() {
    // Catches `close_archived` taking a starting session without its waiters, which left a usage
    // read waiting until the engine shut down.
    let harness = Harness::start(Options::default()).await;
    let mut usage_read = Box::pin(harness.provider.refresh_usage(harness.thread_id.clone()));
    assert!(
        tokio::time::timeout(Duration::ZERO, &mut usage_read)
            .await
            .is_err(),
        "the CLI is still starting"
    );

    harness
        .provider
        .close_archived(harness.thread_id.clone())
        .await
        .unwrap();
    let answered = tokio::time::timeout(Duration::from_secs(5), usage_read).await;

    assert!(
        matches!(&answered, Ok(Err(ProviderError::Unavailable(_)))),
        "the waiting caller must hear the session will not open: {answered:?}"
    );
}

#[tokio::test]
async fn a_cli_closed_by_kratos_leaves_no_close_reason_for_the_next_process() {
    // Catches a close reason kept on the thread after its process exited, which the next
    // process's exit reported in place of its own.
    let limit = 128 * 1024;
    let mut harness = Harness::start(Options {
        max_line_bytes: limit,
        exit_delay: Duration::from_secs(3),
        ..Options::default()
    })
    .await;
    let first = finished_turn(&mut harness).await;
    let oversized = json!({ "type": "system", "subtype": "note", "text": "x".repeat(2 * limit) });
    harness.emit(&first, oversized).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    harness
        .provider
        .set_settings(
            harness.thread_id.clone(),
            ThreadSettings {
                model: RequiredText::new("claude-opus-test"),
                ..ThreadSettings::default()
            },
        )
        .await
        .unwrap();

    harness.send(B, "B").await;
    let second = harness.launch(2).await;
    harness.wait_written(&second, &[B]).await;
    harness.exit(&second, 7).await;
    let refused = harness
        .message_becomes(B, |status| matches!(status, MessageStatus::Failed { .. }))
        .await;

    assert!(
        matches!(&refused.status, MessageStatus::Failed { error } if error.contains("code 7")),
        "the second process's own exit explains why B failed: {:?}",
        refused.status
    );
}

#[tokio::test]
async fn an_idle_cli_kratos_is_closing_takes_no_new_message_and_the_next_cli_runs_it() {
    // Catches a message written to a CLI that Kratos is already closing, which failed it as never
    // sent instead of waiting for the CLI to exit and starting it on the next one.
    let limit = 128 * 1024;
    let mut harness = Harness::start(Options {
        max_line_bytes: limit,
        exit_delay: Duration::from_secs(2),
        ..Options::default()
    })
    .await;
    let first = finished_turn(&mut harness).await;
    let oversized = json!({ "type": "system", "subtype": "note", "text": "x".repeat(2 * limit) });
    harness.emit(&first, oversized).await;
    tokio::time::sleep(Duration::from_millis(300)).await;

    harness.send(B, "B").await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let waiting = harness.message(B).await.status;
    assert!(
        matches!(waiting, MessageStatus::Queued),
        "B must wait for the closing CLI to exit: {waiting:?}"
    );

    let second = harness.launch(2).await;
    harness.wait_written(&second, &[B]).await;
}

#[tokio::test]
async fn a_stop_asked_while_kratos_closes_an_idle_cli_leaves_the_next_session_free_to_work() {
    // Catches a stop asked while Kratos closes an idle CLI reaching the next session: that
    // session's turn then denied its tools and was closed by the old stop's timer. A stop left
    // behind by a message that never reached Claude is covered by the SessionWork unit tests in
    // providers/claude/threads.rs.
    let limit = 128 * 1024;
    let mut harness = Harness::start(Options {
        max_line_bytes: limit,
        stop_timeout: Duration::from_millis(1500),
        exit_delay: Duration::from_secs(2),
        ..Options::default()
    })
    .await;
    let first = finished_turn(&mut harness).await;
    let oversized = json!({ "type": "system", "subtype": "note", "text": "x".repeat(2 * limit) });
    harness.emit(&first, oversized).await;
    tokio::time::sleep(Duration::from_millis(300)).await;

    harness.send(B, "B").await;
    harness
        .provider
        .stop(harness.thread_id.clone())
        .await
        .unwrap();

    let second = harness.launch(2).await;
    harness.wait_written(&second, &[B]).await;
    harness.init(&second).await;
    harness.accept(&second, B).await;
    ask_tool(
        &harness,
        &second,
        "write",
        "Write",
        json!({ "file_path": "notes.txt" }),
    )
    .await;
    let asked = tokio::time::timeout(Duration::from_secs(1), approval(&mut harness))
        .await
        .is_ok();
    let denial = if asked {
        serde_json::Value::Null
    } else {
        response(&harness, &second, "write").await
    };
    let closed_by_the_earlier_stop = tokio::time::timeout(
        Duration::from_secs(4),
        harness.wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. })),
    )
    .await
    .is_ok();

    assert!(
        asked,
        "the new turn's tool must reach the user, but Claude was answered {}; the earlier stop's \
         timer also ended the new turn: {closed_by_the_earlier_stop}",
        denial
    );
    assert!(
        !closed_by_the_earlier_stop,
        "the earlier stop's timer must not close the new session"
    );
}
