use std::time::Duration;

use kratos_protocol::{
    AgentItem, ApprovalDecision, AskReason, LiveUpdate, RequiredText, ThreadEventBody,
    ThreadSettings, TurnOrigin, TurnOutcome,
};
use serde_json::json;

use crate::harness::{A, B, Harness, Launch, Options};
use crate::requests::{approval, response, send};

const SUMMARY: &str = "Background command \"cargo build\" completed (exit code 0)";

pub(crate) async fn background_task_ends(harness: &Harness, launch: &Launch) {
    harness
        .emit(
            launch,
            json!({ "type": "system", "subtype": "task_notification", "task_id": "t1",
                    "status": "completed", "summary": SUMMARY }),
        )
        .await;
    harness
        .emit(
            launch,
            json!({ "type": "system", "subtype": "background_tasks_changed", "tasks": [] }),
        )
        .await;
    harness.init(launch).await;
}

async fn after_a_finished_turn(harness: &mut Harness) -> Launch {
    let launch = harness.begin(A, 1).await;
    harness.finish(&launch, &[A], json!({})).await;
    harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .await;
    launch
}

#[tokio::test]
async fn a_same_settings_message_waits_for_the_background_reply() {
    let mut harness = Harness::start(Options::default()).await;
    let launch = after_a_finished_turn(&mut harness).await;
    let (_, mut live) = harness.hub.watch_live(&harness.thread_id);
    harness
        .emit(
            &launch,
            json!({"type":"system","subtype":"task_notification",
        "task_id":"t1","status":"completed","summary":SUMMARY}),
        )
        .await;
    // The next control response fences earlier frames on the same stdout pipe.
    crate::requests::send(
        &harness,
        &launch,
        "barrier",
        "Read",
        json!({"file_path":"notes.txt"}),
    )
    .await;
    crate::requests::response(&harness, &launch, "barrier").await;
    harness.send(B, "B").await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while !matches!(live.recv().await.unwrap(), LiveUpdate::Waiting { .. }) {}
    })
    .await
    .unwrap();
    assert_eq!(harness.written(&launch).await, [A]);
    harness.init(&launch).await;
    let started = harness
        .wait_for(|e| matches!(e, ThreadEventBody::TurnStarted { .. }))
        .await;
    assert!(matches!(
        started,
        ThreadEventBody::TurnStarted {
            origin: TurnOrigin::BackgroundTask { .. },
            ..
        }
    ));
    harness.finish(&launch, &[], json!({})).await;
    harness.wait_written(&launch, &[A, B]).await;
}

#[tokio::test]
async fn a_background_report_inside_the_wait_is_recorded_once_in_its_own_turn() {
    report_is_recorded_once(Duration::from_secs(10)).await;
}

#[tokio::test]
async fn a_background_report_after_the_wait_is_recorded_once_in_its_own_turn() {
    report_is_recorded_once(Duration::from_millis(300)).await;
}

/// Claude reports a finished background command while message B waits for that report. When
/// `report_turn_wait` passes first, B is written before the report arrives.
async fn report_is_recorded_once(report_turn_wait: Duration) {
    const REPORT: &str = "The build finished cleanly.";
    let mut harness = Harness::start(Options {
        report_turn_wait,
        ..Options::default()
    })
    .await;
    let launch = after_a_finished_turn(&mut harness).await;
    harness
        .emit(
            &launch,
            json!({ "type": "system", "subtype": "task_notification", "task_id": "t1",
                    "status": "completed", "summary": SUMMARY }),
        )
        .await;
    // The next control response fences earlier frames on the same stdout pipe.
    send(
        &harness,
        &launch,
        "barrier",
        "Read",
        json!({"file_path":"notes.txt"}),
    )
    .await;
    response(&harness, &launch, "barrier").await;
    harness.send(B, "B").await;
    if report_turn_wait < Duration::from_secs(1) {
        harness.wait_written(&launch, &[A, B]).await;
    } else {
        harness.assert_written(&launch, &[A]).await;
    }

    harness.init(&launch).await;
    harness
        .emit(
            &launch,
            json!({ "type": "assistant", "uuid": "u-bg", "session_id": "s",
                    "message": { "id": "m-bg", "content": [{ "type": "text", "text": REPORT }] } }),
        )
        .await;
    harness.finish(&launch, &[], json!({})).await;
    harness.wait_written(&launch, &[A, B]).await;
    harness.accept(&launch, B).await;
    harness.finish(&launch, &[B], json!({})).await;
    harness
        .wait_for(|event| {
            matches!(event, ThreadEventBody::TurnCompleted { turn_id, .. } if turn_id.as_str() == B)
        })
        .await;

    let log = harness.log().await;
    let report_turn = log.iter().find_map(|event| match event {
        ThreadEventBody::TurnStarted {
            turn_id,
            origin: TurnOrigin::BackgroundTask { .. },
        } => Some(turn_id),
        _ => None,
    });
    let reports: Vec<_> = log
        .iter()
        .filter_map(|event| match event {
            ThreadEventBody::ItemCompleted {
                turn_id,
                item: AgentItem::Message { text, .. },
            } if text == REPORT => Some(turn_id),
            _ => None,
        })
        .collect();
    assert!(
        report_turn.is_some(),
        "no turn reports the command: {log:?}"
    );
    assert_eq!(reports, [report_turn.unwrap()], "{log:?}");
}

#[tokio::test]
async fn a_turn_claude_starts_after_a_background_command_is_recorded_with_its_replies() {
    let mut harness = Harness::start(Options::default()).await;
    let launch = after_a_finished_turn(&mut harness).await;

    background_task_ends(&harness, &launch).await;
    let started = harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnStarted { .. }))
        .await;
    let ThreadEventBody::TurnStarted { turn_id, origin } = started else {
        unreachable!()
    };
    assert_eq!(
        origin,
        TurnOrigin::BackgroundTask {
            summary: Some(SUMMARY.to_owned())
        }
    );
    assert_ne!(turn_id.as_str(), A, "no message of the user's started it");

    harness
        .emit(
            &launch,
            json!({ "type": "assistant", "uuid": "u-own", "session_id": "s",
                    "message": { "id": "msg_own", "content": [
                        { "type": "text", "text": "The build finished cleanly." } ] } }),
        )
        .await;
    let replied = harness
        .wait_for(|event| matches!(event, ThreadEventBody::ItemCompleted { .. }))
        .await;
    assert!(
        matches!(&replied, ThreadEventBody::ItemCompleted { turn_id: replied_in, item: AgentItem::Message { text, .. } }
            if *replied_in == turn_id && text == "The build finished cleanly."),
        "{replied:?}"
    );

    harness.finish(&launch, &[], json!({})).await;
    let ended = harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .await;
    assert!(
        matches!(&ended, ThreadEventBody::TurnCompleted { turn_id: ended_id, outcome: TurnOutcome::Completed, .. } if *ended_id == turn_id),
        "{ended:?}"
    );

    harness.send(B, "B").await;
    harness.wait_written(&launch, &[A, B]).await;
}

#[tokio::test]
async fn a_background_reply_does_not_accept_a_message_already_in_the_pipe() {
    let mut harness = Harness::start(Options::default()).await;
    let launch = after_a_finished_turn(&mut harness).await;
    harness.send(B, "B").await;
    harness.wait_written(&launch, &[A, B]).await;
    background_task_ends(&harness, &launch).await;
    harness
        .emit(
            &launch,
            json!({
                "type": "assistant", "uuid": "u-bg", "session_id": "s",
                "message": {"id": "m-bg", "content": [{"type": "text", "text": "Build finished."}]}
            }),
        )
        .await;
    harness.finish(&launch, &[], json!({})).await;
    let started = harness
        .wait_for(|e| matches!(e, ThreadEventBody::TurnStarted { .. }))
        .await;
    assert!(matches!(
        started,
        ThreadEventBody::TurnStarted {
            origin: TurnOrigin::BackgroundTask { .. },
            ..
        }
    ));
    harness
        .wait_for(|e| matches!(e, ThreadEventBody::TurnCompleted { .. }))
        .await;
    harness
        .message_becomes(B, |status| {
            matches!(status, kratos_protocol::MessageStatus::Submitting)
        })
        .await;
    harness.accept(&launch, B).await;
    let started = harness
        .wait_for(|e| matches!(e, ThreadEventBody::TurnStarted { .. }))
        .await;
    assert!(
        matches!(started, ThreadEventBody::TurnStarted { turn_id, origin: TurnOrigin::Messages } if turn_id.as_str() == B)
    );
}

#[tokio::test]
async fn an_approval_in_a_turn_claude_started_reaches_the_user_and_the_answer_is_honored() {
    let mut harness = Harness::start(Options::default()).await;
    let launch = after_a_finished_turn(&mut harness).await;
    background_task_ends(&harness, &launch).await;
    harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnStarted { .. }))
        .await;

    send(
        &harness,
        &launch,
        "write",
        "Write",
        json!({ "file_path": "notes.txt" }),
    )
    .await;
    let asked = approval(&mut harness).await;
    assert_eq!(asked.why, AskReason::AskEveryAction);
    harness
        .provider
        .decide(asked.id, ApprovalDecision::Accept)
        .await
        .unwrap();

    assert_eq!(
        response(&harness, &launch, "write").await["behavior"],
        "allow"
    );
}

#[tokio::test]
async fn a_turn_claude_starts_itself_runs_under_the_thread_s_current_permission() {
    let mut harness = Harness::start(Options {
        settings: kratos_protocol::ThreadSettings {
            permission: kratos_protocol::Permission::FullAccess,
            ..kratos_protocol::ThreadSettings::default()
        },
        ..Options::default()
    })
    .await;
    let launch = after_a_finished_turn(&mut harness).await;
    harness
        .provider
        .set_settings(
            harness.thread_id.clone(),
            kratos_protocol::ThreadSettings::default(),
        )
        .await
        .unwrap();
    assert!(
        harness.is_running(&launch),
        "a permission change keeps the CLI"
    );

    background_task_ends(&harness, &launch).await;
    harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnStarted { .. }))
        .await;
    send(
        &harness,
        &launch,
        "command",
        "Bash",
        json!({ "command": "ls" }),
    )
    .await;

    let asked = approval(&mut harness).await;
    assert_eq!(asked.why, AskReason::AskEveryAction);
    harness
        .provider
        .decide(asked.id, ApprovalDecision::Decline)
        .await
        .unwrap();
    assert_eq!(
        response(&harness, &launch, "command").await["behavior"],
        "deny"
    );
}

async fn a_command_runs_on_after_the_turn(harness: &mut Harness) -> Launch {
    let launch = harness.begin(A, 1).await;
    harness
        .emit(
            &launch,
            json!({ "type": "system", "subtype": "background_tasks_changed",
                    "tasks": [{ "task_id": "t1", "task_type": "local_bash" }] }),
        )
        .await;
    harness.finish(&launch, &[A], json!({})).await;
    harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .await;
    launch
}

async fn change_model(harness: &Harness, model: &str) {
    let settings = ThreadSettings {
        model: RequiredText::new(model),
        ..ThreadSettings::default()
    };
    harness
        .provider
        .set_settings(harness.thread_id.clone(), settings)
        .await
        .unwrap();
}

#[tokio::test]
async fn a_model_change_waits_for_a_background_command_and_the_turn_that_reports_it() {
    let mut harness = Harness::start(Options::default()).await;
    let launch = a_command_runs_on_after_the_turn(&mut harness).await;

    change_model(&harness, "claude-opus-test").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        harness.is_running(&launch),
        "the CLI and its command run on"
    );

    let (_, mut live) = harness.hub.watch_live(&harness.thread_id);
    harness.send(B, "B").await;
    let note = tokio::time::timeout(crate::harness::WAIT, async {
        loop {
            if let LiveUpdate::Waiting { reason } = live.recv().await.unwrap() {
                return reason;
            }
        }
    })
    .await
    .expect("the thread is told why its message waits");
    assert!(note.contains("background command"), "{note}");
    assert_eq!(harness.launches().len(), 1, "no new launch yet");

    background_task_ends(&harness, &launch).await;
    harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnStarted { .. }))
        .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        harness.is_running(&launch),
        "the turn that reports the command runs to its end"
    );
    harness.finish(&launch, &[], json!({})).await;
    let ended = harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .await;
    assert!(
        matches!(
            &ended,
            ThreadEventBody::TurnCompleted {
                outcome: TurnOutcome::Completed,
                ..
            }
        ),
        "{ended:?}"
    );

    let second = harness.launch(2).await;
    harness.wait_ended(&launch).await;
    assert_eq!(second.value("--model"), Some("claude-opus-test"));
    harness.wait_written(&second, &[B]).await;
}

#[tokio::test]
async fn a_background_command_counts_as_running_until_the_cli_reports_it_gone() {
    // Catches an archive check that sees an idle thread while the command the agent left running
    // after its turn, such as a dev server, still runs.
    let mut harness = Harness::start(Options::default()).await;
    let launch = a_command_runs_on_after_the_turn(&mut harness).await;
    let runs = || {
        harness
            .provider
            .runs_background_work(harness.thread_id.clone())
    };

    assert!(runs().await.unwrap(), "the command runs after the turn");

    harness
        .emit(
            &launch,
            json!({ "type": "system", "subtype": "background_tasks_changed", "tasks": [] }),
        )
        .await;
    let deadline = tokio::time::Instant::now() + crate::harness::WAIT;
    while runs().await.unwrap() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the ended command still counts"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn a_message_waiting_for_a_background_command_goes_ahead_when_no_report_turn_follows() {
    let mut harness = Harness::start(Options {
        report_turn_wait: Duration::from_millis(300),
        ..Options::default()
    })
    .await;
    let launch = a_command_runs_on_after_the_turn(&mut harness).await;
    change_model(&harness, "claude-opus-test").await;
    harness.send(B, "B").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        harness.is_running(&launch),
        "the CLI and its command run on"
    );
    assert_eq!(harness.launches().len(), 1, "no new launch yet");

    harness
        .emit(
            &launch,
            json!({ "type": "system", "subtype": "task_notification", "task_id": "t1",
                    "status": "completed", "summary": SUMMARY }),
        )
        .await;
    harness
        .emit(
            &launch,
            json!({ "type": "system", "subtype": "background_tasks_changed", "tasks": [] }),
        )
        .await;

    let second = harness.launch(2).await;
    harness.wait_ended(&launch).await;
    assert_eq!(second.value("--model"), Some("claude-opus-test"));
    harness.wait_written(&second, &[B]).await;
}

#[tokio::test]
async fn a_command_that_ends_without_a_summary_still_holds_a_waiting_message_for_its_report() {
    let mut harness = Harness::start(Options::default()).await;
    let launch = a_command_runs_on_after_the_turn(&mut harness).await;
    change_model(&harness, "claude-opus-test").await;
    harness.send(B, "B").await;

    harness
        .emit(
            &launch,
            json!({ "type": "system", "subtype": "task_notification", "task_id": "t1",
                    "status": "completed" }),
        )
        .await;
    harness
        .emit(
            &launch,
            json!({ "type": "system", "subtype": "background_tasks_changed", "tasks": [] }),
        )
        .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        harness.is_running(&launch),
        "the CLI waits for the turn that reports the command"
    );
    assert_eq!(harness.launches().len(), 1, "no new launch yet");

    harness.init(&launch).await;
    harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnStarted { .. }))
        .await;
    harness.finish(&launch, &[], json!({})).await;
    let second = harness.launch(2).await;
    harness.wait_ended(&launch).await;
    assert_eq!(second.value("--model"), Some("claude-opus-test"));
    harness.wait_written(&second, &[B]).await;
}
