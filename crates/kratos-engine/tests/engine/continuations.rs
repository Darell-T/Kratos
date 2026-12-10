use fake_agents::codex_control;
use kratos_api_client::Client;
use kratos_protocol::{Continuation, ContinuationState, Provider, Thread, ThreadEventBody, routes};
use serde_json::{Value, json};

use crate::running_engine::{RunningEngine, next_event, post, subscribed};

const FIVE_HOURS_WITH_A_RESET: &str =
    r#"{ "usedPercent": 100, "windowDurationMins": 300, "resetsAt": 4102444800 }"#;

fn stop_at_the_limit(engine: &RunningEngine, window: &str) -> (Thread, Continuation) {
    let window: Value = serde_json::from_str(window).unwrap();
    let thread = engine.create_thread_of(Provider::Codex);
    let mut socket = subscribed(engine, &thread.id, 0);
    post(&engine.client(), &thread, "work");
    engine.start_turn();
    engine.fake_codex(
        "test/rateLimits",
        json!({ "accountId": "account-1", "ordinaryUsageAllowed": false,
                "rateLimits": { "limitId": "codex", "planType": "plus", "primary": window } }),
    );
    engine.fake_codex_request(codex_control::emit(
        "turn/completed",
        json!({ "threadId": "thread-A", "turn": { "id": "turn-1", "items": [], "status": "failed",
                "error": { "message": "You've hit your usage limit.", "codexErrorInfo": "usageLimitExceeded" } } }),
    ));
    loop {
        if let ThreadEventBody::ContinuationChanged { continuation } = next_event(&mut socket).event
        {
            return (thread, continuation);
        }
    }
}

fn check(client: &Client, continuation: &Continuation) -> (u16, Value) {
    let reply = client
        .post(&routes::continuation_schedule(&continuation.id), &json!({}))
        .unwrap();
    (reply.status, reply.body)
}

fn uncheck(client: &Client, continuation: &Continuation) -> (u16, Value) {
    let reply = client
        .delete(&routes::continuation_schedule(&continuation.id))
        .unwrap();
    (reply.status, reply.body)
}

#[test]
fn the_box_checks_for_a_wait_whose_length_codex_did_not_say() {
    let home = tempfile::tempdir().unwrap();
    let engine = RunningEngine::start(home.path());
    let client = engine.client();
    let (_, waiting) = stop_at_the_limit(
        &engine,
        r#"{ "usedPercent": 100, "windowDurationMins": 300 }"#,
    );
    assert!(
        matches!(waiting.state, ContinuationState::AwaitingUser { .. }),
        "{waiting:?}"
    );
    assert_eq!(waiting.resets_at, None);

    let checked = check(&client, &waiting);

    assert_eq!(checked.0, 200, "{}", checked.1);
    assert_eq!(checked.1["state"], "scheduled");
    assert_eq!(
        check(&client, &waiting),
        checked,
        "checking twice changes nothing"
    );
}

#[test]
fn the_box_unchecks_and_checks_again() {
    let home = tempfile::tempdir().unwrap();
    let engine = RunningEngine::start(home.path());
    let client = engine.client();
    let (_, scheduled) = stop_at_the_limit(&engine, FIVE_HOURS_WITH_A_RESET);
    assert_eq!(scheduled.state, ContinuationState::Scheduled);

    let unchecked = uncheck(&client, &scheduled);

    assert_eq!(unchecked.0, 200, "{}", unchecked.1);
    assert_eq!(unchecked.1["state"], "awaitingUser");
    assert_eq!(
        uncheck(&client, &scheduled),
        unchecked,
        "unchecking twice changes nothing"
    );
    let checked = check(&client, &scheduled);
    assert_eq!(checked.0, 200, "{}", checked.1);
    assert_eq!(checked.1["state"], "scheduled");
    assert_eq!(checked.1["resetsAt"], unchecked.1["resetsAt"]);
}

#[test]
fn the_box_is_refused_once_the_user_resumed_the_thread() {
    let home = tempfile::tempdir().unwrap();
    let engine = RunningEngine::start(home.path());
    let client = engine.client();
    let (thread, scheduled) = stop_at_the_limit(&engine, FIVE_HOURS_WITH_A_RESET);
    let resumed = client
        .post(&routes::thread_resume(&thread.id), &json!({}))
        .unwrap();
    assert_eq!(resumed.status, 200, "{}", resumed.body);

    assert_eq!(check(&client, &scheduled).0, 409);
    assert_eq!(uncheck(&client, &scheduled).0, 409);
}
