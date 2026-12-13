use std::path::Path;
use std::time::Duration;

use kratos_engine::scheduler::SchedulerHandle;
use kratos_protocol::{
    AccountUsage, Allowance, Continuation, ContinuationId, ContinuationState, MessageOrigin,
    PauseReason, Provider, ThreadEventBody, Timestamp, TurnId, UsageWindow,
};
use serde_json::{Value, json};

use crate::clock::{HOUR, MINUTE, ManualClock, RESET, at};
use crate::harness::{A, B, C, Harness, Launch, Options, message_id, text_input};

fn measured(seconds: u64) -> String {
    let stamp = Timestamp::at(at(seconds)).unwrap();
    format!("{}.000000+00:00", &stamp.as_str()[..19])
}

pub(crate) fn options(clock: &std::sync::Arc<ManualClock>) -> Options {
    Options {
        clock: Some(clock.clone()),
        ..Options::default()
    }
}

pub(crate) fn rate_limit_event(status: &str, kind: &str, resets_at: u64) -> Value {
    json!({ "type": "rate_limit_event", "uuid": "00000000-0000-4000-8000-0000000000e1",
            "session_id": "00000000-0000-4000-8000-0000000000e2",
            "rate_limit_info": { "status": status, "rateLimitType": kind, "resetsAt": resets_at } })
}

pub(crate) fn limit_failure() -> Value {
    json!({ "subtype": "error_during_execution", "is_error": true,
            "errors": ["Claude usage limit reached"] })
}

fn recorded_rows() -> Vec<Value> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../kratos-claude-client/tests/transcripts/s1-launch-and-stream/wire.jsonl");
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap()["msg"].clone())
        .collect()
}

pub(crate) fn recorded(kind: &str) -> Value {
    recorded_rows()
        .into_iter()
        .find(|message| message["type"] == kind)
        .unwrap_or_else(|| panic!("the recording holds a {kind}"))
}

fn unified_percents(usage: &AccountUsage) -> (Option<i32>, Option<i32>) {
    let unified = usage.buckets.iter().find(|b| b.limit_id == "unified");
    let percent = |window: Option<&UsageWindow>| window.map(|w| w.used_percent);
    (
        percent(unified.and_then(|b| b.primary.as_ref())),
        percent(unified.and_then(|b| b.secondary.as_ref())),
    )
}

async fn wait_for_usage(harness: &Harness, wanted: impl Fn(&AccountUsage) -> bool) -> AccountUsage {
    let deadline = tokio::time::Instant::now() + crate::harness::WAIT;
    loop {
        if let Some(usage) = harness.usage.account(Provider::Claude)
            && wanted(&usage)
        {
            return usage;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "Claude's usage is {:?}",
            harness.usage.account(Provider::Claude)
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn read_says(harness: &Harness, launch: &Launch, five: u64, resets_at: u64) {
    harness
        .call(
            launch,
            "test/usage",
            json!({ "fiveHour": { "utilization": five, "resetsAt": measured(resets_at) },
                    "sevenDay": { "utilization": 7, "resetsAt": measured(RESET + 100 * HOUR) } }),
        )
        .await;
}

pub(crate) async fn next_continuation(harness: &mut Harness) -> Continuation {
    let changed = harness
        .wait_for(|event| matches!(event, ThreadEventBody::ContinuationChanged { .. }))
        .await;
    let ThreadEventBody::ContinuationChanged { continuation } = changed else {
        unreachable!("wait_for picked a continuation change");
    };
    continuation
}

pub(crate) async fn open_continuations(harness: &Harness) -> Vec<Continuation> {
    harness
        .store
        .call(|store| store.open_continuations())
        .await
        .unwrap()
        .into_iter()
        .map(|(_, continuation)| continuation)
        .collect()
}

async fn continuation(harness: &Harness, id: &ContinuationId) -> Continuation {
    let id = id.clone();
    harness
        .store
        .call(move |store| store.continuation(&id))
        .await
        .unwrap()
        .expect("the continuation is stored")
        .1
}

async fn written_texts(harness: &Harness, launch: &Launch) -> Vec<String> {
    harness
        .received(launch)
        .await
        .iter()
        .filter(|frame| frame["type"] == "user")
        .map(|frame| {
            frame["message"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect()
}

async fn wait_for_written(harness: &Harness, launch: &Launch, count: usize) -> Vec<String> {
    let deadline = tokio::time::Instant::now() + crate::harness::WAIT;
    loop {
        let texts = written_texts(harness, launch).await;
        if texts.len() >= count {
            return texts;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the process was written only {texts:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn is_continuation(text: &str) -> bool {
    text.starts_with("Continue the task")
}

pub(crate) async fn stop_at_the_limit(harness: &mut Harness, kind: &str) -> Launch {
    let launch = harness.begin(A, 1).await;
    wait_for_usage(harness, |usage| usage.allowance == Allowance::Allowed).await;
    read_says(harness, &launch, 5, RESET + 5 * HOUR).await;
    harness
        .emit(&launch, rate_limit_event("rejected", kind, RESET))
        .await;
    harness.finish(&launch, &[A], limit_failure()).await;
    launch
}

fn usage_limit_pause(reason: &PauseReason) -> bool {
    matches!(reason, PauseReason::UsageLimit { .. })
}

#[tokio::test]
async fn the_recorded_rate_limit_event_stores_both_windows_and_allows_the_account() {
    let harness = Harness::start(Options::default()).await;
    let launch = harness.begin(A, 1).await;
    wait_for_usage(&harness, |usage| {
        unified_percents(usage) == (Some(19), Some(7))
    })
    .await;

    harness.emit(&launch, recorded("rate_limit_event")).await;

    let usage = wait_for_usage(&harness, |usage| {
        unified_percents(usage) == (Some(53), Some(17))
    })
    .await;
    assert_eq!(usage.allowance, Allowance::Allowed);
    assert_eq!(usage.account, None);
    assert_eq!(usage.plan.as_deref(), Some("Claude Pro"));
    let unified = &usage.buckets[0];
    let reset = |window: &Option<UsageWindow>| {
        window.as_ref().and_then(|window| {
            window
                .resets_at
                .as_ref()
                .map(|reset| reset.as_str().to_owned())
        })
    };
    assert_eq!(
        reset(&unified.primary).as_deref(),
        Some("2026-10-20T21:30:00.000Z")
    );
    assert_eq!(
        reset(&unified.secondary).as_deref(),
        Some("2026-10-22T03:00:00.000Z")
    );
    assert_eq!(unified.primary.as_ref().unwrap().window_minutes, Some(300));
    assert_eq!(
        unified.secondary.as_ref().unwrap().window_minutes,
        Some(10_080)
    );
}

#[tokio::test]
async fn a_rejected_turn_pauses_at_the_limit_and_continues_once_after_a_read_that_says_it_may() {
    let clock = ManualClock::starting_at(at(RESET - 2 * MINUTE));
    let mut harness = Harness::start(options(&clock)).await;
    harness.start_scheduler().await;

    let launch = stop_at_the_limit(&mut harness, "five_hour").await;

    let pause = harness.paused_for(usage_limit_pause).await;
    assert_eq!(
        pause,
        PauseReason::UsageLimit {
            turn_id: TurnId::new(A.to_owned()),
            resets_at: Some(Timestamp::at(at(RESET)).unwrap()),
        }
    );
    let scheduled = next_continuation(&mut harness).await;
    assert_eq!(scheduled.state, ContinuationState::Scheduled);
    assert_eq!(scheduled.waits_on.limit_ids, ["unified"]);
    assert_eq!(scheduled.waits_on.provider, Provider::Claude);
    clock.wait_for_wake_up_at(at(RESET)).await;
    harness.assert_written(&launch, &[A]).await;

    read_says(&harness, &launch, 100, RESET + 5 * HOUR).await;
    clock.advance_to(at(RESET));
    let waiting = next_continuation(&mut harness).await;
    assert_eq!(waiting.state, ContinuationState::Scheduled);
    assert_eq!(
        waiting.resets_at.as_ref().map(Timestamp::instant),
        Some(at(RESET + 5 * HOUR)),
        "a read that still says the window is spent waits for its next reset"
    );
    harness.assert_written(&launch, &[A]).await;

    clock.wait_for_wake_up_at(at(RESET + 5 * HOUR)).await;
    read_says(&harness, &launch, 5, RESET + 10 * HOUR).await;
    clock.advance_to(at(RESET + 5 * HOUR));
    let sent = next_continuation(&mut harness).await;
    assert!(
        matches!(sent.state, ContinuationState::Sent { .. }),
        "{sent:?}"
    );
    let texts = wait_for_written(&harness, &launch, 2).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let texts_later = written_texts(&harness, &launch).await;
    assert_eq!(texts_later, texts, "one continuation message, not two");
    assert!(is_continuation(&texts[1]), "{texts:?}");
    assert_eq!(harness.details().await.paused, None);
}

fn api_retry(attempt: u32) -> Value {
    json!({ "type": "system", "subtype": "api_retry", "attempt": attempt, "max_retries": 10,
            "retry_delay_ms": 1000, "error_status": 429, "error": "rate_limit",
            "uuid": "00000000-0000-4000-8000-0000000000e3",
            "session_id": "00000000-0000-4000-8000-0000000000e2" })
}

async fn wait_out_the_rejection(harness: &Harness, launch: &Launch) {
    wait_for_usage(harness, |usage| usage.allowance == Allowance::Allowed).await;
    harness
        .emit(launch, rate_limit_event("rejected", "five_hour", RESET))
        .await;
    harness.emit(launch, api_retry(1)).await;
    harness.emit(launch, api_retry(2)).await;
}

#[tokio::test]
async fn a_turn_the_cli_waits_out_and_finishes_sends_nothing_at_the_reset_or_after() {
    let clock = ManualClock::starting_at(at(RESET - 2 * MINUTE));
    let mut harness = Harness::start(options(&clock)).await;
    harness.start_scheduler().await;
    let launch = harness.begin(A, 1).await;

    wait_out_the_rejection(&harness, &launch).await;
    harness.finish(&launch, &[A], json!({})).await;

    let ended = harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .await;
    assert!(matches!(
        ended,
        ThreadEventBody::TurnCompleted {
            outcome: kratos_protocol::TurnOutcome::Completed,
            ..
        }
    ));
    assert_eq!(harness.details().await.paused, None);
    assert!(open_continuations(&harness).await.is_empty());
    for now in [RESET, RESET + HOUR] {
        clock.advance_to(at(now));
        harness.assert_written(&launch, &[A]).await;
    }
    assert!(open_continuations(&harness).await.is_empty());
}

#[tokio::test]
async fn an_engine_that_restarts_after_a_stop_continues_once_and_after_a_wait_sends_nothing() {
    let clock = ManualClock::starting_at(at(RESET - 2 * MINUTE));
    let mut stopped = Harness::start(options(&clock)).await;
    stopped.start_scheduler().await;
    stop_at_the_limit(&mut stopped, "five_hour").await;
    let scheduled = next_continuation(&mut stopped).await;
    assert_eq!(scheduled.state, ContinuationState::Scheduled);
    let (root, thread_id) = stopped.stop().await;

    let mut restarted = Harness::start_in(root, options(&clock), Some(thread_id)).await;
    restarted.start_scheduler().await;
    clock.advance_to(at(RESET));

    let launch = restarted.launch(2).await;
    let texts = wait_for_written(&restarted, &launch, 1).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(written_texts(&restarted, &launch).await, texts);
    assert!(is_continuation(&texts[0]), "{texts:?}");
    assert!(matches!(
        continuation(&restarted, &scheduled.id).await.state,
        ContinuationState::Sent { .. }
    ));

    let (root, thread_id) = restarted.stop().await;
    let clock = ManualClock::starting_at(at(RESET - 2 * MINUTE));
    let mut waiting = Harness::start_in(root, options(&clock), Some(thread_id)).await;
    waiting.start_scheduler().await;
    let launches = waiting.launches().len();
    clock.advance_to(at(RESET + HOUR));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        waiting.launches().len(),
        launches,
        "a sent continuation is not sent again after another restart"
    );
}

#[tokio::test]
async fn a_restart_while_the_cli_waits_out_a_rejection_leaves_no_continuation_to_send() {
    let clock = ManualClock::starting_at(at(RESET - 2 * MINUTE));
    let mut running = Harness::start(options(&clock)).await;
    running.start_scheduler().await;
    let launch = running.begin(A, 1).await;
    wait_out_the_rejection(&running, &launch).await;
    let (root, thread_id) = running.stop().await;

    let mut restarted = Harness::start_in(root, options(&clock), Some(thread_id)).await;
    restarted.start_scheduler().await;
    clock.advance_to(at(RESET + HOUR));
    tokio::time::sleep(Duration::from_millis(300)).await;

    assert!(open_continuations(&restarted).await.is_empty());
    assert_eq!(
        restarted.launches().len(),
        1,
        "nothing starts a CLI on its own"
    );
    assert!(!matches!(
        restarted.details().await.paused,
        Some(PauseReason::UsageLimit { .. })
    ));
}

#[tokio::test]
async fn a_weekly_rejection_waits_for_the_user_and_the_users_go_sends_at_the_reset() {
    let clock = ManualClock::starting_at(at(RESET - 2 * MINUTE));
    let mut harness = Harness::start(options(&clock)).await;
    let scheduler: SchedulerHandle = harness.start_scheduler().await;

    let launch = stop_at_the_limit(&mut harness, "seven_day").await;

    let waiting = next_continuation(&mut harness).await;
    assert!(
        matches!(waiting.state, ContinuationState::AwaitingUser { .. }),
        "{waiting:?}"
    );
    assert_eq!(
        waiting.resets_at.as_ref().map(Timestamp::instant),
        Some(at(RESET))
    );
    clock.advance_to(at(RESET - MINUTE));
    harness.assert_written(&launch, &[A]).await;

    let scheduled = scheduler.schedule(waiting.id.clone()).await.unwrap();
    assert_eq!(scheduled.state, ContinuationState::Scheduled);
    clock.wait_for_wake_up_at(at(RESET)).await;
    harness.assert_written(&launch, &[A]).await;
    read_says(&harness, &launch, 5, RESET + 5 * HOUR).await;
    clock.advance_to(at(RESET));

    let texts = wait_for_written(&harness, &launch, 2).await;
    assert!(is_continuation(&texts[1]), "{texts:?}");
}

#[tokio::test]
async fn a_turn_claude_runs_at_the_reset_holds_the_box_checked_until_it_ends() {
    let clock = ManualClock::starting_at(at(RESET - 2 * MINUTE));
    let mut harness = Harness::start(options(&clock)).await;
    harness.start_scheduler().await;
    let launch = stop_at_the_limit(&mut harness, "five_hour").await;
    let scheduled = next_continuation(&mut harness).await;
    clock.wait_for_wake_up_at(at(RESET)).await;
    crate::own_turns::background_task_ends(&harness, &launch).await;
    harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnStarted { .. }))
        .await;

    read_says(&harness, &launch, 5, RESET + 5 * HOUR).await;
    clock.advance_to(at(RESET));
    clock.wait_for_wake_up_at(at(RESET + 5 * MINUTE)).await;
    assert_eq!(
        continuation(&harness, &scheduled.id).await.state,
        ContinuationState::Scheduled
    );
    harness.assert_written(&launch, &[A]).await;

    harness.finish(&launch, &[], json!({})).await;
    harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .await;
    clock.advance_to(at(RESET + 5 * MINUTE));
    let texts = wait_for_written(&harness, &launch, 2).await;
    assert!(is_continuation(&texts[1]), "{texts:?}");
}

#[tokio::test]
async fn a_failure_without_a_rejection_is_an_ordinary_failure_and_not_a_limit_stop() {
    let mut harness = Harness::start(Options::default()).await;
    let launch = harness.begin(A, 1).await;
    harness.send(B, "next").await;

    harness
        .finish(
            &launch,
            &[A],
            json!({ "subtype": "error_during_execution", "is_error": true,
                    "errors": ["authentication_failed"] }),
        )
        .await;

    let paused = harness
        .paused_for(|reason| matches!(reason, PauseReason::TurnFailed { .. }))
        .await;
    assert!(
        matches!(paused, PauseReason::TurnFailed { ref error, .. } if error == "authentication_failed")
    );
    assert!(harness.scheduler.stops_mut().unwrap().try_recv().is_err());
    assert!(open_continuations(&harness).await.is_empty());
}

#[tokio::test]
async fn a_rejection_the_server_later_allowed_is_not_a_stop() {
    let mut harness = Harness::start(Options::default()).await;
    let launch = harness.begin(A, 1).await;
    wait_for_usage(&harness, |usage| usage.allowance == Allowance::Allowed).await;

    harness
        .emit(&launch, rate_limit_event("rejected", "five_hour", RESET))
        .await;
    harness
        .emit(
            &launch,
            rate_limit_event("allowed", "five_hour", RESET + 5 * HOUR),
        )
        .await;
    harness.finish(&launch, &[A], limit_failure()).await;

    harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .await;
    assert_eq!(harness.details().await.paused, None);
    assert!(harness.scheduler.stops_mut().unwrap().try_recv().is_err());
}

#[tokio::test]
async fn a_cli_without_get_usage_leaves_the_allowance_unavailable_and_keeps_checking() {
    let clock = ManualClock::starting_at(at(RESET - 2 * MINUTE));
    let mut harness = Harness::start(options(&clock)).await;
    harness.start_scheduler().await;
    let launch = harness.begin(A, 1).await;
    wait_for_usage(&harness, |usage| usage.allowance == Allowance::Allowed).await;
    harness
        .call(&launch, "test/usageUnsupported", json!({}))
        .await;
    harness
        .emit(&launch, rate_limit_event("rejected", "five_hour", RESET))
        .await;
    harness.finish(&launch, &[A], limit_failure()).await;

    let scheduled = next_continuation(&mut harness).await;
    assert_eq!(scheduled.state, ContinuationState::Scheduled);
    let usage = wait_for_usage(&harness, |usage| {
        matches!(usage.allowance, Allowance::Unavailable { .. })
    })
    .await;
    assert!(
        matches!(&usage.allowance, Allowance::Unavailable { reason } if reason.contains("get_usage")),
        "{usage:?}"
    );
    clock.wait_for_wake_up_at(at(RESET)).await;
    clock.advance_to(at(RESET));
    for check in 1..=3 {
        let next = RESET + 300 * check;
        clock.wait_for_wake_up_at(at(next)).await;
        clock.advance_to(at(next));
    }

    clock.wait_for_wake_up_at(at(RESET + 1_200)).await;
    assert_eq!(
        continuation(&harness, &scheduled.id).await.state,
        ContinuationState::Scheduled
    );
    harness.assert_written(&launch, &[A]).await;
}

#[tokio::test]
async fn a_session_that_ends_after_a_limit_stop_keeps_the_pause_and_the_continuation() {
    let clock = ManualClock::starting_at(at(RESET - 2 * MINUTE));
    let mut harness = Harness::start(options(&clock)).await;
    harness.start_scheduler().await;
    let first = stop_at_the_limit(&mut harness, "five_hour").await;
    let scheduled = next_continuation(&mut harness).await;
    harness.paused_for(usage_limit_pause).await;

    harness.exit(&first, 1).await;
    tokio::time::sleep(Duration::from_millis(300)).await;

    assert!(usage_limit_pause(&harness.details().await.paused.unwrap()));
    let open = open_continuations(&harness).await;
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].id, scheduled.id);
    assert_eq!(open[0].state, ContinuationState::Scheduled);
    clock.wait_for_wake_up_at(at(RESET)).await;
    clock.advance_to(at(RESET));
    let second = harness.launch(2).await;
    let texts = wait_for_written(&harness, &second, 1).await;
    assert!(is_continuation(&texts[0]), "{texts:?}");
}

#[tokio::test]
async fn a_different_plan_at_initialize_drops_a_usage_read_still_in_flight() {
    let harness = Harness::start(Options::default()).await;
    let first = harness.begin(A, 1).await;
    wait_for_usage(&harness, |usage| {
        usage.plan.as_deref() == Some("Claude Pro") && usage.allowance == Allowance::Allowed
    })
    .await;
    read_says(&harness, &first, 100, RESET).await;
    harness.call(&first, "test/usageHold", json!({})).await;
    let refresh = tokio::spawn({
        let (provider, thread_id) = (harness.provider.clone(), harness.thread_id.clone());
        async move { provider.refresh_usage(thread_id).await }
    });
    let deadline = tokio::time::Instant::now() + crate::harness::WAIT;
    while harness.controls(&first, "get_usage").await < 2 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the CLI never got the read"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    harness.set_plan("Claude Max");
    let second = harness.another_thread("second").await;
    harness
        .provider
        .send(
            second,
            message_id(B),
            text_input("hello"),
            MessageOrigin::User,
        )
        .await
        .unwrap();
    harness.launch(2).await;
    wait_for_usage(&harness, |usage| {
        usage.plan.as_deref() == Some("Claude Max")
    })
    .await;
    harness.call(&first, "test/usageRelease", json!({})).await;

    assert!(
        refresh.await.unwrap().is_err(),
        "a read of the old account is not a fresh read"
    );
    let usage = harness.usage.account(Provider::Claude).unwrap();
    assert_eq!(usage.plan.as_deref(), Some("Claude Max"));
    assert_eq!(
        usage.allowance,
        Allowance::Allowed,
        "the stale read was dropped"
    );
}

#[tokio::test]
async fn a_rejection_an_earlier_process_saw_does_not_decide_a_later_turn() {
    let mut harness = Harness::start(Options::default()).await;
    let first = harness.begin(A, 1).await;
    wait_for_usage(&harness, |usage| usage.allowance == Allowance::Allowed).await;
    harness
        .emit(&first, rate_limit_event("rejected", "five_hour", RESET))
        .await;
    harness.exit(&first, 1).await;
    harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .await;

    let second = harness.begin(B, 2).await;
    harness.finish(&second, &[B], limit_failure()).await;

    harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .await;
    assert!(!usage_limit_pause(
        &harness
            .details()
            .await
            .paused
            .unwrap_or(PauseReason::Interrupted)
    ));
    assert!(harness.scheduler.stops_mut().unwrap().try_recv().is_err());
}

#[tokio::test]
async fn a_rejection_while_extra_usage_pays_is_not_a_limit_stop() {
    let mut harness = Harness::start(Options::default()).await;
    let launch = harness.begin(A, 1).await;
    wait_for_usage(&harness, |usage| usage.allowance == Allowance::Allowed).await;
    let mut event = rate_limit_event("rejected", "five_hour", RESET);
    event["rate_limit_info"]["isUsingOverage"] = json!(true);

    harness.emit(&launch, event).await;
    harness.finish(&launch, &[A], limit_failure()).await;

    harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .await;
    assert_eq!(harness.details().await.paused, None);
    assert!(harness.scheduler.stops_mut().unwrap().try_recv().is_err());
    assert!(open_continuations(&harness).await.is_empty());
    assert_eq!(
        harness.usage.account(Provider::Claude).unwrap().allowance,
        Allowance::Blocked,
        "the included quota is what the server refused"
    );
}

#[tokio::test]
async fn an_event_with_a_reset_that_cannot_be_a_time_leaves_the_provider_serving() {
    let harness = Harness::start(Options::default()).await;
    let launch = harness.begin(A, 1).await;
    wait_for_usage(&harness, |usage| usage.allowance == Allowance::Allowed).await;

    let mut event = rate_limit_event("rejected", "five_hour", 1_792_531_800_000);
    event["rate_limit_info"]["unifiedWindows"] = json!({
        "five_hour": { "utilization": 0.5, "resetsAt": u64::MAX },
        "seven_day": { "utilization": 0.1, "resetsAt": 1_792_531_800_000_u64 },
    });
    harness.emit(&launch, event).await;
    harness.finish(&launch, &[A], json!({})).await;

    harness
        .message_becomes(A, |status| {
            matches!(status, kratos_protocol::MessageStatus::Accepted { .. })
        })
        .await;
    harness.send(B, "still served").await;
    harness.wait_written(&launch, &[A, B]).await;
}

#[tokio::test]
async fn a_turn_the_user_stopped_is_never_a_limit_stop_whatever_its_result_says() {
    let mut harness = Harness::start(Options::default()).await;
    let launch = harness.begin(A, 1).await;
    wait_for_usage(&harness, |usage| usage.allowance == Allowance::Allowed).await;
    harness
        .emit(&launch, rate_limit_event("rejected", "five_hour", RESET))
        .await;

    harness
        .provider
        .stop(harness.thread_id.clone())
        .await
        .unwrap();
    harness.finish(&launch, &[A], limit_failure()).await;

    harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .await;
    assert!(
        !matches!(
            harness.details().await.paused,
            Some(PauseReason::UsageLimit { .. })
        ),
        "{:?}",
        harness.details().await.paused
    );
    assert!(harness.scheduler.stops_mut().unwrap().try_recv().is_err());
    assert!(open_continuations(&harness).await.is_empty());
}

#[tokio::test]
async fn a_provider_that_is_not_running_keeps_the_box_checked_and_checking() {
    let clock = ManualClock::starting_at(at(RESET - 2 * MINUTE));
    let mut stopped = Harness::start(options(&clock)).await;
    stopped.start_scheduler().await;
    stop_at_the_limit(&mut stopped, "five_hour").await;
    let scheduled = next_continuation(&mut stopped).await;
    let (root, thread_id) = stopped.stop().await;

    let mut restarted = Harness::start_in(root, options(&clock), Some(thread_id)).await;
    let providers = kratos_engine::providers::Providers {
        codex: Err("Codex is not installed".to_owned()),
        claude: Err("Claude Code is not installed".to_owned()),
    };
    restarted.start_scheduler_with(providers).await;
    clock.advance_to(at(RESET));
    for check in 1..=3 {
        let next = RESET + 300 * check;
        clock.wait_for_wake_up_at(at(next)).await;
        clock.advance_to(at(next));
    }

    clock.wait_for_wake_up_at(at(RESET + 1_200)).await;
    assert_eq!(
        continuation(&restarted, &scheduled.id).await.state,
        ContinuationState::Scheduled
    );
}

#[tokio::test]
async fn a_session_of_an_account_that_was_signed_out_no_longer_writes_usage() {
    let harness = Harness::start(Options::default()).await;
    let old = harness.begin(A, 1).await;
    wait_for_usage(&harness, |usage| {
        usage.plan.as_deref() == Some("Claude Pro") && usage.allowance == Allowance::Allowed
    })
    .await;
    harness.set_plan("Claude Max");
    let second = harness.another_thread("second").await;
    harness
        .provider
        .send(
            second,
            message_id(B),
            text_input("hello"),
            MessageOrigin::User,
        )
        .await
        .unwrap();
    harness.launch(2).await;
    wait_for_usage(&harness, |usage| {
        usage.plan.as_deref() == Some("Claude Max") && usage.allowance == Allowance::Allowed
    })
    .await;

    harness
        .emit(&old, rate_limit_event("rejected", "five_hour", RESET))
        .await;
    read_says(&harness, &old, 100, RESET).await;
    let read = harness
        .provider
        .refresh_usage(harness.thread_id.clone())
        .await;

    assert!(
        read.is_err(),
        "a read of the old account is not a fresh read: {read:?}"
    );
    let usage = harness.usage.account(Provider::Claude).unwrap();
    assert_eq!(usage.plan.as_deref(), Some("Claude Max"));
    assert_eq!(usage.allowance, Allowance::Allowed);
    assert_eq!(unified_percents(&usage), (Some(19), Some(7)));
}

pub(crate) async fn second_turn(harness: &Harness, launch: &Launch) {
    harness.send(B, B).await;
    harness.wait_written(launch, &[A, B]).await;
    harness.accept(launch, B).await;
}

#[tokio::test]
async fn a_rejection_seen_before_a_turn_is_accepted_does_not_decide_that_turn() {
    let mut harness = Harness::start(Options::default()).await;
    let launch = harness.begin(A, 1).await;
    harness.finish(&launch, &[A], json!({})).await;
    harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .await;
    harness
        .emit(&launch, rate_limit_event("rejected", "five_hour", RESET))
        .await;
    second_turn(&harness, &launch).await;
    harness.finish(&launch, &[B], limit_failure()).await;
    harness
        .wait_for(|event| {
            matches!(event, ThreadEventBody::TurnCompleted { turn_id, .. } if turn_id.as_str() == B)
        })
        .await;

    harness.send(C, C).await;
    harness.wait_written(&launch, &[A, B, C]).await;
    harness
        .emit(&launch, rate_limit_event("rejected", "five_hour", RESET))
        .await;
    harness.accept(&launch, C).await;
    harness.finish(&launch, &[C], limit_failure()).await;

    harness
        .wait_for(|event| {
            matches!(event, ThreadEventBody::TurnCompleted { turn_id, .. } if turn_id.as_str() == C)
        })
        .await;
    assert!(
        !matches!(
            harness.details().await.paused,
            Some(PauseReason::UsageLimit { .. })
        ),
        "{:?}",
        harness.details().await.paused
    );
    assert!(harness.scheduler.stops_mut().unwrap().try_recv().is_err());
}

#[tokio::test]
async fn a_rejection_seen_while_idle_does_not_decide_a_turn_that_claudes_reply_starts() {
    let mut harness = Harness::start(Options::default()).await;
    let launch = harness.begin(A, 1).await;
    harness.finish(&launch, &[A], json!({})).await;
    harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .await;
    harness
        .emit(&launch, rate_limit_event("rejected", "five_hour", RESET))
        .await;

    harness.send(B, B).await;
    harness.wait_written(&launch, &[A, B]).await;
    harness
        .emit(
            &launch,
            json!({ "type": "assistant", "uuid": "u-b", "session_id": "s",
                    "user_message_uuids": [B],
                    "message": { "id": "msg_b", "model": "claude-test",
                                 "content": [{ "type": "text", "text": "working" }] } }),
        )
        .await;
    harness.finish(&launch, &[B], limit_failure()).await;

    harness
        .wait_for(|event| {
            matches!(event, ThreadEventBody::TurnCompleted { turn_id, .. } if turn_id.as_str() == B)
        })
        .await;
    assert!(
        !matches!(
            harness.details().await.paused,
            Some(PauseReason::UsageLimit { .. })
        ),
        "{:?}",
        harness.details().await.paused
    );
    assert!(harness.scheduler.stops_mut().unwrap().try_recv().is_err());
}

#[tokio::test]
async fn a_stop_lost_in_a_restart_waits_for_the_user_with_the_pauses_reset() {
    let clock = ManualClock::starting_at(at(RESET - 2 * MINUTE));
    let mut stopped = Harness::start(options(&clock)).await;
    stop_at_the_limit(&mut stopped, "five_hour").await;
    stopped.paused_for(usage_limit_pause).await;
    let (root, thread_id) = stopped.stop().await;

    let mut restarted = Harness::start_in(root, options(&clock), Some(thread_id)).await;
    let scheduler = restarted.start_scheduler().await;
    let deadline = tokio::time::Instant::now() + crate::harness::WAIT;
    let waiting = loop {
        if let Some(found) = open_continuations(&restarted).await.pop() {
            break found;
        }
        assert!(tokio::time::Instant::now() < deadline, "no continuation");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };

    assert!(
        matches!(waiting.state, ContinuationState::AwaitingUser { .. }),
        "{waiting:?}"
    );
    assert_eq!(
        waiting.resets_at.as_ref().map(Timestamp::instant),
        Some(at(RESET))
    );
    let launch = restarted.launch(2).await;
    let scheduled = scheduler.schedule(waiting.id.clone()).await.unwrap();
    assert_eq!(scheduled.state, ContinuationState::Scheduled);
    clock.wait_for_wake_up_at(at(RESET)).await;
    restarted.assert_written(&launch, &[]).await;
    clock.advance_to(at(RESET));
    let texts = wait_for_written(&restarted, &launch, 1).await;
    assert!(is_continuation(&texts[0]), "{texts:?}");
}

#[tokio::test]
async fn a_retry_frame_the_crate_cannot_read_leaves_no_error_on_the_running_turn() {
    let mut harness = Harness::start(Options::default()).await;
    let launch = harness.begin(A, 1).await;

    harness
        .emit(
            &launch,
            json!({ "type": "system", "subtype": "api_retry", "attempt": 1, "error": "rate_limit" }),
        )
        .await;
    harness.finish(&launch, &[A], json!({})).await;
    harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .await;

    let errors = harness
        .log()
        .await
        .into_iter()
        .filter(|event| matches!(event, ThreadEventBody::ProviderError { .. }))
        .count();
    assert_eq!(errors, 0);
}

#[tokio::test]
async fn a_report_reuses_an_open_session_and_probes_when_none_is_open() {
    let harness = Harness::start(Options {
        idle_close: Duration::from_millis(300),
        ..Options::default()
    })
    .await;
    harness.set_plan("Claude Max");
    harness.provider.refresh_account_usage().await.unwrap();
    let probe = harness.launch(1).await;
    harness.wait_ended(&probe).await;
    let usage = harness.usage.account(Provider::Claude).unwrap();
    assert_eq!(usage.plan.as_deref(), Some("Claude Max"));
    assert_eq!(unified_percents(&usage), (Some(19), Some(7)));

    let launch = harness.begin(A, 2).await;
    harness.finish(&launch, &[A], json!({})).await;
    read_says(&harness, &launch, 42, RESET).await;
    harness.provider.refresh_account_usage().await.unwrap();
    let usage = harness.usage.account(Provider::Claude).unwrap();
    assert_eq!(unified_percents(&usage).0, Some(42));
    assert_eq!(
        harness.launches().len(),
        2,
        "an open session handled the refresh without starting another CLI"
    );
}
