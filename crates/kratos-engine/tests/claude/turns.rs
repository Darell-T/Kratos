//! The TypeScript engine's Claude turn scenarios against the Rust provider: when a
//! message is written to Claude, what accepts it, what ends a turn, and how a stop settles.

use std::time::Duration;

use kratos_engine::providers::Sent;
use kratos_protocol::{
    AccessLimit, MessageOrigin, MessageStatus, PauseReason, Permission, Provider, ThreadEventBody,
    TurnId, TurnOutcome,
};
use serde_json::json;

use crate::harness::{A, B, C, D, E, Harness, Options, interrupted, message_id, text_input};

fn accepted_by(status: &MessageStatus, turn: &str) -> bool {
    matches!(status, MessageStatus::Accepted { turn_id } if turn_id.as_str() == turn)
}

/// The turns the log shows started and ended, in order, as `started A` and `ended A interrupted`.
fn turn_trail(log: &[ThreadEventBody]) -> Vec<String> {
    log.iter()
        .filter_map(|event| match event {
            ThreadEventBody::TurnStarted { turn_id, origin } => Some(if origin.is_messages() {
                format!("started {turn_id}")
            } else {
                format!("started {turn_id} on its own")
            }),
            ThreadEventBody::TurnCompleted {
                turn_id, outcome, ..
            } => Some(match outcome {
                TurnOutcome::Completed => format!("ended {turn_id} completed"),
                TurnOutcome::Interrupted => format!("ended {turn_id} interrupted"),
                TurnOutcome::Failed { error } => format!("ended {turn_id} failed {error}"),
            }),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn launches_claude_lazily_and_delivers_queued_messages_one_turn_at_a_time_in_order() {
    // Catches a CLI started before a message needs one, a launch missing the flags that
    // isolate settings and remove Claude's command tools, a second message written before the
    // turn ahead of it has a result, and a turn that does not end on its result.
    let mut harness = Harness::start(Options::default()).await;
    assert!(
        harness.launches().is_empty(),
        "nothing starts before a message"
    );

    let Sent::Queued(_) = harness.send(A, "Fix the test").await else {
        panic!("the message is queued");
    };
    let launch = harness.launch(1).await;
    assert_eq!(
        std::fs::canonicalize(&launch.cwd).unwrap(),
        std::fs::canonicalize(harness.folder()).unwrap()
    );
    assert!(launch.has("--replay-user-messages") && launch.has("--include-partial-messages"));
    assert_eq!(launch.value("--permission-mode"), Some("default"));
    assert_eq!(launch.value("--setting-sources"), Some("user"));
    assert!(launch.value("--resume").is_none() && launch.value("--model").is_none());
    assert!(!launch.has("--allow-dangerously-skip-permissions"));
    let at = launch
        .arguments
        .iter()
        .position(|a| a == "--disallowedTools");
    assert_eq!(
        at.map(|at| launch.arguments[at + 1].as_str()),
        Some("Monitor")
    );

    harness.wait_written(&launch, &[A]).await;
    let received = harness.received(&launch).await;
    assert_eq!(received[0]["request"]["subtype"], "initialize");
    let user = received
        .iter()
        .find(|frame| frame["type"] == "user")
        .unwrap();
    assert_eq!(
        user["message"]["content"],
        json!([{ "type": "text", "text": "Fix the test" }])
    );
    assert_eq!(harness.message(A).await.status, MessageStatus::Submitting);
    assert_eq!(harness.details().await.running_turn, None);

    harness.init(&launch).await;
    harness.accept(&launch, A).await;
    harness.message_becomes(A, |s| accepted_by(s, A)).await;
    assert_eq!(
        harness.details().await.running_turn,
        Some(TurnId::new(A.to_owned()))
    );

    harness.send(B, "Update the docs").await;
    harness.send(C, "Open a PR").await;
    harness.assert_written(&launch, &[A]).await;

    harness.finish(&launch, &[A], json!({})).await;
    harness.wait_written(&launch, &[A, B]).await;
    harness.accept(&launch, B).await;
    harness.finish(&launch, &[B], interrupted()).await;
    harness.wait_written(&launch, &[A, B, C]).await;
    harness.accept(&launch, C).await;
    harness.finish(&launch, &[C], json!({})).await;
    harness.message_becomes(C, |s| accepted_by(s, C)).await;
    // C is accepted before its result arrives, so the thread is read once C's turn has ended.
    harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { turn_id, .. } if turn_id.as_str() == C))
        .await;
    let ended = harness.details().await;

    assert_eq!(harness.launches().len(), 1, "one process serves the thread");
    assert_eq!(ended.running_turn, None);
    assert_eq!(
        ended.paused, None,
        "an interrupted turn does not pause the queue"
    );
    assert_eq!(
        turn_trail(&harness.log().await),
        [
            format!("started {A}"),
            format!("ended {A} completed"),
            format!("started {B}"),
            format!("ended {B} interrupted"),
            format!("started {C}"),
            format!("ended {C} completed"),
        ]
    );
}

#[tokio::test]
async fn records_the_plan_that_pays_for_the_session_and_never_the_account() {
    // Catches the account's email or organization reaching the records, and a session
    // that is not recorded under the plan Claude reported.
    let harness = Harness::start(Options::default()).await;
    let launch = {
        harness.send(A, "hello").await;
        harness.launch(1).await
    };
    harness.wait_written(&launch, &[A]).await;
    harness.init(&launch).await;
    harness.accept(&launch, A).await;
    harness.message_becomes(A, |s| accepted_by(s, A)).await;

    let log = harness.log().await;
    let sessions: Vec<_> = log
        .iter()
        .filter_map(|event| match event {
            ThreadEventBody::ProviderSession { provider, plan } => Some((*provider, plan.clone())),
            _ => None,
        })
        .collect();

    assert_eq!(
        sessions,
        [(Provider::Claude, Some("Claude Pro".to_owned()))]
    );
    let text = serde_json::to_string(&log).unwrap();
    assert!(
        !text.contains("synthetic-account") && !text.contains('@'),
        "{text}"
    );
}

#[tokio::test]
async fn keeps_queued_messages_until_the_stopped_turn_reports_its_result_and_settles_stop_on_that_result()
 {
    let mut harness = Harness::start(Options::default()).await;
    let launch = harness.begin(A, 1).await;

    harness.interrupts(&launch, "hang").await;
    let (first, second, ()) = tokio::join!(
        harness.provider.stop(harness.thread_id.clone()),
        harness.provider.stop(harness.thread_id.clone()),
        async {
            while harness.controls(&launch, "interrupt").await == 0 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            harness.send(B, "B").await;
            harness.assert_written(&launch, &[A]).await;
            harness.finish(&launch, &[A], json!({})).await;
        },
    );
    first.unwrap();
    second.unwrap();
    assert_eq!(
        harness.controls(&launch, "interrupt").await,
        1,
        "one interrupt for two stops"
    );
    let ended = harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .await;
    assert!(
        matches!(ended, ThreadEventBody::TurnCompleted { outcome: TurnOutcome::Interrupted, ref turn_id, .. } if turn_id.as_str() == A)
    );
    harness.wait_written(&launch, &[A, B]).await;
    harness.accept(&launch, B).await;
    harness.message_becomes(B, |s| accepted_by(s, B)).await;
}

#[tokio::test]
async fn a_stop_takes_back_the_queued_messages_as_drafts_and_a_message_sent_after_it_runs() {
    let harness = Harness::start(Options::default()).await;
    let launch = harness.begin(A, 1).await;
    harness.send(B, "B").await;
    harness.send(C, "C").await;

    harness
        .provider
        .stop(harness.thread_id.clone())
        .await
        .unwrap();
    for kept in [B, C] {
        assert_eq!(harness.message(kept).await.status, MessageStatus::Draft);
    }
    harness.send(D, "D").await;
    harness.finish(&launch, &[A], interrupted()).await;

    harness.wait_written(&launch, &[A, D]).await;
    let details = harness.details().await;
    assert_eq!(details.paused, None);
    let drafts: Vec<_> = details.drafts.iter().map(|m| m.id.to_string()).collect();
    assert_eq!(drafts, [B, C]);
    let removed = harness
        .provider
        .remove(harness.thread_id.clone(), message_id(B))
        .await
        .unwrap();
    assert_eq!(removed.status, MessageStatus::Cancelled);
    let sent = harness
        .provider
        .retry(harness.thread_id.clone(), message_id(C))
        .await
        .unwrap();
    assert_eq!(sent.status, MessageStatus::Queued);
    harness.accept(&launch, D).await;
    harness.finish(&launch, &[D], json!({})).await;
    harness.wait_written(&launch, &[A, D, C]).await;
}

#[tokio::test]
async fn a_stop_goes_on_to_the_steered_message_claude_runs_after_the_stopped_result() {
    let harness = Harness::start(Options::default()).await;
    let launch = harness.begin(A, 1).await;
    harness.send(B, "B").await;
    harness
        .provider
        .steer(harness.thread_id.clone(), message_id(B))
        .await
        .unwrap();
    harness.wait_written(&launch, &[A, B]).await;
    harness.accept(&launch, B).await;
    harness.message_becomes(B, |s| accepted_by(s, A)).await;

    harness
        .provider
        .stop(harness.thread_id.clone())
        .await
        .unwrap();
    assert_eq!(harness.controls(&launch, "interrupt").await, 1);
    harness.finish(&launch, &[A], interrupted()).await;

    let deadline = tokio::time::Instant::now() + crate::harness::WAIT;
    while harness.controls(&launch, "interrupt").await < 2 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "Kratos never stopped the steered message Claude runs after the stopped result"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    harness.finish(&launch, &[B], interrupted()).await;
    let deadline = tokio::time::Instant::now() + crate::harness::WAIT;
    while turn_trail(&harness.log().await).len() < 4 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "B's run never ended"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        turn_trail(&harness.log().await),
        [
            format!("started {A}"),
            format!("ended {A} interrupted"),
            format!("started {B}"),
            format!("ended {B} interrupted"),
        ]
    );
    assert!(accepted_by(&harness.message(B).await.status, A));
}

#[tokio::test]
async fn a_stop_the_cli_rejects_still_ends_the_turn_interrupted() {
    let mut harness = Harness::start(Options {
        stop_timeout: Duration::from_millis(400),
        ..Options::default()
    })
    .await;
    let launch = harness.begin(A, 1).await;

    harness.interrupts(&launch, "reject").await;
    harness
        .provider
        .stop(harness.thread_id.clone())
        .await
        .unwrap();
    harness.wait_ended(&launch).await;

    let ended = harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .await;
    assert!(
        matches!(
            ended,
            ThreadEventBody::TurnCompleted {
                outcome: TurnOutcome::Interrupted,
                ..
            }
        ),
        "{ended:?}"
    );
    assert_eq!(harness.details().await.paused, None);
}

#[tokio::test]
async fn closes_a_session_that_never_acknowledges_a_stop_and_resumes_it_for_the_next_message() {
    let mut harness = Harness::start(Options {
        stop_timeout: Duration::from_millis(400),
        ..Options::default()
    })
    .await;
    let first = harness.begin(A, 1).await;

    harness.interrupts(&first, "hang").await;
    let stop = tokio::spawn({
        let (provider, thread_id) = (harness.provider.clone(), harness.thread_id.clone());
        async move { provider.stop(thread_id).await }
    });
    while harness.controls(&first, "interrupt").await == 0 {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    harness.send(B, "B").await;
    stop.await.unwrap().unwrap();
    harness.wait_ended(&first).await;
    let ended = harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .await;

    assert!(
        matches!(
            ended,
            ThreadEventBody::TurnCompleted {
                outcome: TurnOutcome::Interrupted,
                ..
            }
        ),
        "{ended:?}"
    );
    assert_eq!(harness.details().await.paused, None);
    let second = harness.launch(2).await;
    assert_eq!(
        second.value("--resume"),
        Some(first.session().to_string().as_str())
    );
    assert!(second.value("--session-id").is_none());
    harness.wait_written(&second, &[B]).await;
    harness.init(&second).await;
    harness.accept(&second, B).await;
    harness.message_becomes(B, |s| accepted_by(s, B)).await;
}

#[tokio::test]
async fn a_failed_turn_pauses_follow_up_messages_until_the_queue_is_resumed() {
    let harness = Harness::start(Options::default()).await;
    let launch = harness.begin(A, 1).await;
    harness.send(B, "B").await;
    harness.send(C, "C").await;

    harness
        .finish(
            &launch,
            &[A],
            json!({ "is_error": true, "result": "API Error: 529 overloaded", "terminal_reason": "api_error" }),
        )
        .await;
    let paused = harness
        .paused_for(|r| matches!(r, PauseReason::TurnFailed { .. }))
        .await;

    assert!(
        matches!(&paused, PauseReason::TurnFailed { error, .. } if error == "API Error: 529 overloaded")
    );
    harness.assert_written(&launch, &[A]).await;

    harness
        .provider
        .resume(harness.thread_id.clone())
        .await
        .unwrap();
    harness.wait_written(&launch, &[A, B]).await;
    harness.accept(&launch, B).await;
    harness
        .finish(&launch, &[B], json!({ "subtype": "error_max_turns", "errors": ["Reached max turns", "Stopped early"] }))
        .await;
    let paused = harness
        .paused_for(
            |r| matches!(r, PauseReason::TurnFailed { turn_id, .. } if turn_id.as_str() == B),
        )
        .await;

    assert!(
        matches!(&paused, PauseReason::TurnFailed { error, .. } if error == "Reached max turns\nStopped early")
    );
    harness.assert_written(&launch, &[A, B]).await;
    assert_eq!(harness.message(C).await.status, MessageStatus::Queued);
}

#[tokio::test]
async fn keeps_the_thread_busy_until_every_steered_message_has_a_result_folded_into_the_turn_or_run_on_its_own()
 {
    // Catches a queued message started while a steered one still has no result, a folded message
    // that is accepted by a turn of its own, and a steered message that runs after the turn
    // that is not accepted by its own turn.
    let harness = Harness::start(Options::default()).await;
    let launch = harness.begin(A, 1).await;
    for (id, text) in [(B, "B"), (C, "C"), (D, "D"), (E, "E")] {
        harness.send(id, text).await;
    }

    let steered = harness
        .provider
        .steer(harness.thread_id.clone(), message_id(B))
        .await
        .unwrap();
    assert_eq!(steered.status, MessageStatus::Submitting);
    let again = harness
        .provider
        .steer(harness.thread_id.clone(), message_id(B))
        .await;
    assert!(
        again.is_err(),
        "a message already steered cannot be steered again"
    );
    harness.wait_written(&launch, &[A, B]).await;
    harness.accept(&launch, B).await;
    harness.message_becomes(B, |s| accepted_by(s, A)).await;
    harness.finish(&launch, &[A, B], json!({})).await;
    harness.wait_written(&launch, &[A, B, C]).await;

    harness.accept(&launch, C).await;
    harness
        .provider
        .steer(harness.thread_id.clone(), message_id(D))
        .await
        .unwrap();
    harness.wait_written(&launch, &[A, B, C, D]).await;
    harness.finish(&launch, &[C], json!({})).await;
    harness.assert_written(&launch, &[A, B, C, D]).await;

    harness.accept(&launch, D).await;
    harness.finish(&launch, &[D], json!({})).await;
    harness.wait_written(&launch, &[A, B, C, D, E]).await;
    harness.accept(&launch, E).await;
    harness.finish(&launch, &[E], json!({})).await;
    harness.message_becomes(E, |s| accepted_by(s, E)).await;

    for (id, turn) in [(A, A), (B, A), (C, C), (D, D), (E, E)] {
        let message = harness.message(id).await;
        assert!(
            accepted_by(&message.status, turn),
            "{id}: {:?}",
            message.status
        );
    }
}

#[tokio::test]
async fn stops_steered_input_that_outlives_a_stopped_run_with_a_new_interrupt_that_a_late_failure_of_the_first_cannot_undo()
 {
    // Catches steered work the CLI goes on with after the stopped run's result, which Stop rules
    // out, and an earlier interrupt's timeout that undoes the later one, so nothing closes a CLI
    // that ignores both.
    let harness = Harness::start(Options {
        stop_timeout: Duration::from_millis(2500),
        control_timeout: Duration::from_millis(1000),
        ..Options::default()
    })
    .await;
    let launch = harness.begin(A, 1).await;
    harness.send(B, "B").await;
    harness
        .provider
        .steer(harness.thread_id.clone(), message_id(B))
        .await
        .unwrap();
    harness.wait_written(&launch, &[A, B]).await;
    harness.accept(&launch, B).await;

    harness.interrupts(&launch, "hang").await;
    let stopped_a = tokio::spawn({
        let (provider, thread_id) = (harness.provider.clone(), harness.thread_id.clone());
        async move { provider.stop(thread_id).await }
    });
    while harness.controls(&launch, "interrupt").await == 0 {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    harness.finish(&launch, &[A], interrupted()).await;
    let deadline = tokio::time::Instant::now() + crate::harness::WAIT;
    while harness.controls(&launch, "interrupt").await < 2 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "Kratos never interrupted the steered work"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert!(
        harness.is_running(&launch),
        "nothing closes the CLI before the second interrupt's deadline"
    );
    harness.wait_ended(&launch).await;
    stopped_a.await.unwrap().unwrap();

    let completed: Vec<_> = harness
        .log()
        .await
        .into_iter()
        .filter_map(|event| match event {
            ThreadEventBody::TurnCompleted {
                turn_id, outcome, ..
            } => Some((turn_id, outcome)),
            _ => None,
        })
        .collect();
    assert_eq!(
        completed,
        [(TurnId::new(A.to_owned()), TurnOutcome::Interrupted)]
    );
    let paused = harness.paused_for(|_| true).await;
    assert!(
        matches!(&paused, PauseReason::Unavailable { error } if error.contains("process was closed")),
        "{paused:?}"
    );
}

#[tokio::test]
async fn an_idle_session_closes_after_the_idle_window_and_the_next_message_resumes_it() {
    // Catches an unused CLI kept running forever, and a closed idle session whose next message
    // starts a new conversation instead of resuming the thread's own.
    let mut harness = Harness::start(Options {
        idle_close: Duration::from_millis(300),
        ..Options::default()
    })
    .await;
    let first = harness.begin(A, 1).await;
    harness.finish(&first, &[A], json!({})).await;
    harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .await;

    harness.wait_ended(&first).await;
    assert_eq!(harness.details().await.paused, None);
    harness.send(B, "B").await;
    let second = harness.launch(2).await;

    assert_eq!(
        second.value("--resume"),
        Some(first.session().to_string().as_str())
    );
    assert!(second.value("--session-id").is_none());
    harness.wait_written(&second, &[B]).await;
    harness.init(&second).await;
    harness.accept(&second, B).await;
    harness.message_becomes(B, |s| accepted_by(s, B)).await;
}

#[tokio::test]
async fn a_session_with_a_background_task_running_is_not_closed_as_idle() {
    let mut harness = Harness::start(Options {
        idle_close: Duration::from_millis(300),
        ..Options::default()
    })
    .await;
    let launch = harness.begin(A, 1).await;
    let tasks = |tasks: serde_json::Value| json!({ "type": "system", "subtype": "background_tasks_changed", "tasks": tasks });
    harness
        .emit(
            &launch,
            tasks(json!([{ "task_id": "t1", "task_type": "local_bash" }])),
        )
        .await;
    harness.finish(&launch, &[A], json!({})).await;
    harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .await;

    tokio::time::sleep(Duration::from_millis(1_000)).await;
    assert!(
        harness.is_running(&launch),
        "a CLI with a background task runs on"
    );

    harness.emit(&launch, tasks(json!([]))).await;
    harness.wait_ended(&launch).await;
}

#[tokio::test]
async fn a_turn_that_runs_past_the_idle_window_keeps_its_process() {
    // Catches the idle check closing a CLI that is working on a turn.
    let mut harness = Harness::start(Options {
        idle_close: Duration::from_millis(300),
        ..Options::default()
    })
    .await;
    let launch = harness.begin(A, 1).await;

    tokio::time::sleep(Duration::from_millis(1_000)).await;

    assert!(harness.is_running(&launch), "the working CLI still runs");
    harness.finish(&launch, &[A], json!({})).await;
    let ended = harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .await;
    assert!(
        matches!(
            ended,
            ThreadEventBody::TurnCompleted {
                outcome: TurnOutcome::Completed,
                ..
            }
        ),
        "{ended:?}"
    );
}

#[tokio::test]
async fn cross_thread_message_prepends_sender_label_and_permission_limit_for_claude() {
    // Catches `claude::wire::user_content` ignoring `message.origin`, omitting the sender thread
    // label and lowered permission notice that Codex delivers on cross-thread messages.
    let harness = Harness::start(Options::default()).await;
    let sender = harness.another_thread("sender").await;
    let origin = MessageOrigin::Thread {
        thread_id: sender.clone(),
        limit: AccessLimit {
            permission: Permission::AskMe,
            plan_mode: false,
        },
    };
    harness
        .provider
        .send(
            harness.thread_id.clone(),
            message_id(A),
            text_input("Please review the helper"),
            origin,
        )
        .await
        .unwrap();
    let launch = harness.launch(1).await;
    harness.wait_written(&launch, &[A]).await;

    let received = harness.received(&launch).await;
    let user = received
        .iter()
        .find(|frame| frame["type"] == "user")
        .unwrap();
    let blocks = user["message"]["content"].as_array().unwrap();
    assert_eq!(blocks.len(), 2, "{blocks:?}");
    assert_eq!(blocks[0]["type"], "text");
    let label = blocks[0]["text"].as_str().unwrap();
    assert!(label.starts_with("[Message from Kratos thread "), "{label}");
    assert!(label.contains(sender.as_str()), "{label}");
    assert!(label.contains("Ask me"), "{label}");
    assert_eq!(
        blocks[1],
        json!({ "type": "text", "text": "Please review the helper" })
    );
}
