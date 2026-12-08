//! The usage scheduler continuing a turn that stopped at a usage limit, on a clock
//! the test moves by hand.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use kratos_engine::clock::Clock;
use kratos_engine::scheduler::{self, SchedulerError, SchedulerHandle};
use kratos_engine::usage::LimitStop;
use kratos_protocol::{
    AccessLimit, Continuation, ContinuationId, ContinuationState, MessageInput, MessageOrigin,
    MessageStatus, PauseReason, Permission, Provider, ThreadEventBody, ThreadSettings, TurnId,
};
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};

use crate::harness::{Harness, Options, WAIT};

const THREAD: &str = "thread-A";
/// When the spent window resets, in seconds since the epoch: 2100-01-01.
const RESET: u64 = 4_102_444_800;
const HOUR: u64 = 3_600;

fn at(seconds: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(seconds)
}

/// A clock that moves only when the test moves it, and remembers every wake-up asked of it and
/// which of them still wait.
struct ManualClock {
    now: watch::Sender<SystemTime>,
    asked: Mutex<Vec<SystemTime>>,
    waiting: Arc<Mutex<Vec<SystemTime>>>,
}

struct Waiting {
    waiting: Arc<Mutex<Vec<SystemTime>>>,
    wake: SystemTime,
}

impl Drop for Waiting {
    fn drop(&mut self) {
        let mut waiting = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(index) = waiting.iter().position(|wake| *wake == self.wake) {
            waiting.swap_remove(index);
        }
    }
}

impl ManualClock {
    fn starting_at(now: SystemTime) -> Arc<ManualClock> {
        Arc::new(ManualClock {
            now: watch::channel(now).0,
            asked: Mutex::default(),
            waiting: Arc::default(),
        })
    }

    async fn wait_until_nothing_waits_for(&self, wake: SystemTime) {
        let deadline = tokio::time::Instant::now() + WAIT;
        while self
            .waiting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(&wake)
        {
            assert!(
                tokio::time::Instant::now() < deadline,
                "a timer still waits for {wake:?}"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    fn advance_to(&self, now: SystemTime) {
        self.now.send_replace(now);
    }

    async fn wait_for_wake_up_at(&self, wake: SystemTime) {
        let deadline = tokio::time::Instant::now() + WAIT;
        while !self
            .asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(&wake)
        {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the scheduler never asked to wake at {wake:?}"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

impl Clock for ManualClock {
    fn now(&self) -> SystemTime {
        *self.now.borrow()
    }

    fn sleep_until(&self, wake: SystemTime) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        self.asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(wake);
        self.waiting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(wake);
        let waiting = Waiting {
            waiting: self.waiting.clone(),
            wake,
        };
        let mut now = self.now.subscribe();
        Box::pin(async move {
            let _waiting = waiting;
            while *now.borrow_and_update() < wake {
                if now.changed().await.is_err() {
                    std::future::pending::<()>().await;
                }
            }
        })
    }
}

/// A full read of the account: `allowed` is Codex's answer, `bucket` the spent or free bucket.
fn read(account: &str, allowed: bool, bucket: Value) -> Value {
    json!({ "accountId": account, "ordinaryUsageAllowed": allowed, "rateLimits": bucket })
}

fn five_hour_window(used_percent: i64, resets_at: u64) -> Value {
    json!({ "limitId": "codex", "planType": "plus",
            "primary": { "usedPercent": used_percent, "windowDurationMins": 300, "resetsAt": resets_at } })
}

fn spent() -> Value {
    read("account-1", false, five_hour_window(100, RESET))
}

fn free() -> Value {
    read("account-1", true, five_hour_window(0, RESET + 5 * HOUR))
}

/// Runs turn-1 until it stops at the usage limit with `usage` as Codex's account read.
async fn stop_at_the_limit(harness: &mut Harness, usage: Value) {
    stop_at_the_limit_as(harness, usage, MessageOrigin::User).await;
}

async fn stop_at_the_limit_as(harness: &mut Harness, usage: Value, origin: MessageOrigin) {
    harness.running_turn_as("a", "turn-1", origin).await;
    harness.control("test/rateLimits", usage).await;
    harness
        .emit(
            "turn/completed",
            json!({ "threadId": THREAD, "turn": { "id": "turn-1", "items": [], "status": "failed",
                    "error": { "message": "You've hit your usage limit.", "codexErrorInfo": "usageLimitExceeded" } } }),
        )
        .await;
}

async fn next_continuation(harness: &mut Harness) -> Continuation {
    let changed = harness
        .wait_for(|event| matches!(event, ThreadEventBody::ContinuationChanged { .. }))
        .await;
    let ThreadEventBody::ContinuationChanged { continuation } = changed else {
        unreachable!("wait_for picked a continuation change");
    };
    continuation
}

/// Waits for the continuation's message to start as a turn, and checks it is the continuation's.
async fn continuation_starts(harness: &mut Harness) {
    let started = harness.held("turn/start", 2).await;
    let text = started[1]["params"]["input"][0]["text"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(text.starts_with("Continue the task"), "{text}");
}

#[tokio::test]
async fn a_stop_at_the_five_hour_window_continues_at_the_reset_once_codex_allows_it() {
    // Catches a continuation sent before the reset, or sent at the reset on the strength of the
    // reset time alone instead of a fresh read.
    let clock = ManualClock::starting_at(at(RESET - HOUR));
    let mut harness = Harness::start(Options::default()).await;
    harness.start_scheduler(clock.clone()).await;

    stop_at_the_limit(&mut harness, spent()).await;
    let scheduled = next_continuation(&mut harness).await;
    assert_eq!(scheduled.state, ContinuationState::Scheduled);
    assert_eq!(scheduled.waits_on.limit_ids, ["codex"]);
    clock.wait_for_wake_up_at(at(RESET)).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        harness.turn_requests().await.len(),
        1,
        "nothing goes before the reset"
    );

    harness.control("test/rateLimits", free()).await;
    clock.advance_to(at(RESET));

    let queued = harness
        .wait_for(|event| matches!(event, ThreadEventBody::MessageQueued { .. }))
        .await;
    let ThreadEventBody::MessageQueued { origin, input, .. } = queued else {
        unreachable!("wait_for picked a queued message");
    };
    assert_eq!(
        origin,
        MessageOrigin::Continuation {
            continuation_id: scheduled.id.clone(),
        }
    );
    assert!(
        matches!(&input[0], MessageInput::Text { text } if text.as_str().starts_with("Continue"))
    );
    let sent = next_continuation(&mut harness).await;
    assert!(
        matches!(sent.state, ContinuationState::Sent { .. }),
        "{sent:?}"
    );
    continuation_starts(&mut harness).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        harness.turn_requests().await.len(),
        2,
        "one continuation, one turn"
    );
    let continuations = harness
        .details()
        .await
        .queue
        .into_iter()
        .chain([harness.message("a").await])
        .filter(|message| matches!(message.origin, MessageOrigin::Continuation { .. }))
        .count();
    assert!(continuations <= 1);
}

#[tokio::test]
async fn a_continuation_runs_with_no_more_than_the_turn_it_carries_on() {
    // Catches a turn another thread asked for that stops at the usage limit and then carries on
    // with the receiver's own wider permission.
    let clock = ManualClock::starting_at(at(RESET - HOUR));
    let full_access = ThreadSettings {
        permission: Permission::FullAccess,
        ..ThreadSettings::default()
    };
    let mut harness = Harness::start(Options {
        settings: full_access,
        ..Options::default()
    })
    .await;
    harness.start_scheduler(clock.clone()).await;
    let sender = harness.another_thread("sender").await;
    let limit = AccessLimit {
        permission: Permission::ApproveForMe,
        plan_mode: false,
    };
    let origin = MessageOrigin::Thread {
        thread_id: sender,
        limit,
    };

    stop_at_the_limit_as(&mut harness, spent(), origin).await;
    next_continuation(&mut harness).await;
    clock.wait_for_wake_up_at(at(RESET)).await;
    harness.control("test/rateLimits", free()).await;
    clock.advance_to(at(RESET));

    continuation_starts(&mut harness).await;
    let started = harness.held("turn/start", 2).await;
    assert_eq!(started[0]["params"]["permissions"], "kratos-approve");
    assert_eq!(started[1]["params"]["permissions"], "kratos-approve");
}

#[tokio::test]
async fn a_reset_that_finds_the_limit_still_spent_waits_for_the_next_reset() {
    // Catches a continuation sent while Codex still says the account is spent, or sent on the
    // strength of a rolling update, which never says whether the account may run.
    let clock = ManualClock::starting_at(at(RESET - HOUR));
    let mut harness = Harness::start(Options::default()).await;
    harness.start_scheduler(clock.clone()).await;
    stop_at_the_limit(&mut harness, spent()).await;
    next_continuation(&mut harness).await;
    clock.wait_for_wake_up_at(at(RESET)).await;
    harness
        .emit(
            "account/rateLimits/updated",
            json!({ "rateLimits": { "limitId": "codex", "primary": { "usedPercent": 0 } } }),
        )
        .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        harness.turn_requests().await.len(),
        1,
        "an update is no permission"
    );

    harness
        .control(
            "test/rateLimits",
            read("account-1", false, five_hour_window(100, RESET + HOUR)),
        )
        .await;
    clock.advance_to(at(RESET));

    let rescheduled = next_continuation(&mut harness).await;
    assert_eq!(rescheduled.state, ContinuationState::Scheduled);
    assert_eq!(
        rescheduled.resets_at.map(|reset| reset.instant()),
        Some(at(RESET + HOUR))
    );
    assert_eq!(harness.turn_requests().await.len(), 1);
    clock.wait_for_wake_up_at(at(RESET + HOUR)).await;
    harness.control("test/rateLimits", free()).await;
    clock.advance_to(at(RESET + HOUR));
    continuation_starts(&mut harness).await;
}

#[tokio::test]
async fn a_locked_store_keeps_the_continuation_timer_until_the_update_succeeds() {
    // Catches a failed wait-again or hand-to-user write silently consuming the only timer.
    for account in ["account-1", "account-2"] {
        let clock = ManualClock::starting_at(at(RESET - HOUR));
        let mut harness = Harness::start(Options::default()).await;
        harness.start_scheduler(clock.clone()).await;
        stop_at_the_limit(&mut harness, spent()).await;
        let scheduled = next_continuation(&mut harness).await;
        clock.wait_for_wake_up_at(at(RESET)).await;
        harness
            .control(
                "test/rateLimits",
                read(account, false, five_hour_window(100, RESET + HOUR)),
            )
            .await;
        let connection =
            rusqlite::Connection::open(harness.root.path().join("kratos/kratos.db")).unwrap();
        connection.execute_batch("BEGIN IMMEDIATE").unwrap();
        clock.advance_to(at(RESET));

        clock.wait_for_wake_up_at(at(RESET + 1)).await;
        connection.execute_batch("ROLLBACK").unwrap();
        clock.advance_to(at(RESET + 1));
        let updated = next_continuation(&mut harness).await;
        assert_eq!(updated.id, scheduled.id);
        if account == "account-1" {
            assert_eq!(updated.state, ContinuationState::Scheduled);
            clock.wait_for_wake_up_at(at(RESET + HOUR)).await;
            harness.control("test/rateLimits", free()).await;
            clock.advance_to(at(RESET + HOUR));
            continuation_starts(&mut harness).await;
            assert_eq!(harness.turn_requests().await.len(), 2);
        } else {
            assert!(matches!(
                updated.state,
                ContinuationState::AwaitingUser { .. }
            ));
            assert_eq!(harness.turn_requests().await.len(), 1);
        }
        harness.stop().await;
    }
}

#[tokio::test]
async fn a_weekly_limit_waits_for_the_user_s_go() {
    // Catches Kratos resuming on its own after a wait longer than the five-hour window.
    let clock = ManualClock::starting_at(at(RESET - HOUR));
    let mut harness = Harness::start(Options::default()).await;
    let scheduler = harness.start_scheduler(clock.clone()).await;
    let weekly = json!({ "limitId": "codex", "secondary": {
        "usedPercent": 100, "windowDurationMins": 10080, "resetsAt": RESET } });

    stop_at_the_limit(&mut harness, read("account-1", false, weekly)).await;
    let waiting = next_continuation(&mut harness).await;
    assert!(
        matches!(waiting.state, ContinuationState::AwaitingUser { .. }),
        "{waiting:?}"
    );
    clock.advance_to(at(RESET));
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        harness.turn_requests().await.len(),
        1,
        "nothing goes without the user"
    );

    harness.control("test/rateLimits", free()).await;
    let scheduled = scheduler.schedule(waiting.id).await.unwrap();

    assert_eq!(scheduled.state, ContinuationState::Scheduled);
    continuation_starts(&mut harness).await;
}

#[tokio::test]
async fn a_checked_box_stays_checked_through_a_still_spent_reset_and_continues_once_usage_is_back()
{
    // Catches the scheduler unchecking the user's box when the reset finds the weekly limit still
    // spent, so the turn never continues once usage is back. The wait's length decides only
    // whether the box starts checked.
    let clock = ManualClock::starting_at(at(RESET - HOUR));
    let mut harness = Harness::start(Options::default()).await;
    let scheduler = harness.start_scheduler(clock.clone()).await;
    let weekly = |resets_at: u64| {
        read(
            "account-1",
            false,
            json!({ "limitId": "codex", "secondary": {
                "usedPercent": 100, "windowDurationMins": 10080, "resetsAt": resets_at } }),
        )
    };
    stop_at_the_limit(&mut harness, weekly(RESET)).await;
    let waiting = next_continuation(&mut harness).await;
    scheduler.schedule(waiting.id.clone()).await.unwrap();
    assert_eq!(
        next_continuation(&mut harness).await.state,
        ContinuationState::Scheduled
    );
    clock.wait_for_wake_up_at(at(RESET)).await;

    harness
        .control("test/rateLimits", weekly(RESET + HOUR))
        .await;
    clock.advance_to(at(RESET));

    let still_checked = next_continuation(&mut harness).await;
    assert_eq!(still_checked.state, ContinuationState::Scheduled);
    assert_eq!(
        still_checked.resets_at.map(|reset| reset.instant()),
        Some(at(RESET + HOUR))
    );
    assert_eq!(harness.turn_requests().await.len(), 1);
    clock.wait_for_wake_up_at(at(RESET + HOUR)).await;
    harness.control("test/rateLimits", free()).await;
    clock.advance_to(at(RESET + HOUR));
    continuation_starts(&mut harness).await;
}

#[tokio::test]
async fn an_unchecked_box_sends_nothing_at_the_reset_until_it_is_checked_again() {
    // Catches an unchecked box whose timer still waits for the reset or fires and continues the
    // turn, and a box checked again that never wakes.
    let clock = ManualClock::starting_at(at(RESET - HOUR));
    let mut harness = Harness::start(Options::default()).await;
    let scheduler = harness.start_scheduler(clock.clone()).await;
    stop_at_the_limit(&mut harness, spent()).await;
    let scheduled = next_continuation(&mut harness).await;
    clock.wait_for_wake_up_at(at(RESET)).await;

    let unchecked = scheduler.unschedule(scheduled.id.clone()).await.unwrap();
    assert!(
        matches!(unchecked.state, ContinuationState::AwaitingUser { ref why } if why.contains("turned off")),
        "{unchecked:?}"
    );
    assert_eq!(next_continuation(&mut harness).await, unchecked);
    clock.wait_until_nothing_waits_for(at(RESET)).await;
    harness.control("test/rateLimits", free()).await;
    clock.advance_to(at(RESET));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        harness.turn_requests().await.len(),
        1,
        "nothing goes once unchecked"
    );

    let checked = scheduler.schedule(scheduled.id.clone()).await.unwrap();
    assert_eq!(checked.state, ContinuationState::Scheduled);
    continuation_starts(&mut harness).await;
}

#[tokio::test]
async fn checks_without_an_answer_keep_the_box_checked_until_codex_says_the_account_may_run() {
    // Catches a scheduler that unchecks the box when Codex is briefly unreachable or silent, so
    // the turn never continues, or that treats no answer as permission.
    let clock = ManualClock::starting_at(at(RESET - HOUR));
    let mut harness = Harness::start(Options::default()).await;
    harness.start_scheduler(clock.clone()).await;
    stop_at_the_limit(&mut harness, spent()).await;
    next_continuation(&mut harness).await;
    clock.wait_for_wake_up_at(at(RESET)).await;
    let no_answer = json!({ "accountId": "account-1", "ordinaryUsageAllowed": null,
                            "rateLimits": five_hour_window(0, RESET + 5 * HOUR) });
    harness.control("test/rateLimits", no_answer.clone()).await;

    clock.advance_to(at(RESET));
    for (check, read) in [
        json!({ "error": "not signed in", "code": -32600 }),
        no_answer.clone(),
        no_answer,
    ]
    .into_iter()
    .enumerate()
    {
        let next = RESET + 300 * (check as u64 + 1);
        clock.wait_for_wake_up_at(at(next)).await;
        harness.control("test/rateLimits", read).await;
        clock.advance_to(at(next));
    }
    clock.wait_for_wake_up_at(at(RESET + 1_200)).await;
    assert_eq!(harness.turn_requests().await.len(), 1, "no answer is no go");

    harness.control("test/rateLimits", free()).await;
    clock.advance_to(at(RESET + 1_200));
    let sent = next_continuation(&mut harness).await;
    assert!(
        matches!(sent.state, ContinuationState::Sent { .. }),
        "{sent:?}"
    );
    continuation_starts(&mut harness).await;
}

#[tokio::test]
async fn a_spent_read_whose_reset_already_passed_backs_off_and_keeps_the_box_checked() {
    // Catches a reset time that has passed armed again: the timer fires at once, so the scheduler
    // reads Codex and records the same plan in a tight loop. Also catches the box unchecked over a
    // read that a later one corrects.
    let clock = ManualClock::starting_at(at(RESET - HOUR));
    let mut harness = Harness::start(Options::default()).await;
    harness.start_scheduler(clock.clone()).await;
    stop_at_the_limit(&mut harness, spent()).await;
    next_continuation(&mut harness).await;
    clock.wait_for_wake_up_at(at(RESET)).await;
    let stale = read("account-1", false, five_hour_window(100, RESET - HOUR));
    harness.control("test/rateLimits", stale).await;

    clock.advance_to(at(RESET));
    for check in 1..=3 {
        let next = RESET + 300 * check;
        clock.wait_for_wake_up_at(at(next)).await;
        clock.advance_to(at(next));
    }
    clock.wait_for_wake_up_at(at(RESET + 1_200)).await;
    assert_eq!(harness.turn_requests().await.len(), 1);

    harness.control("test/rateLimits", free()).await;
    clock.advance_to(at(RESET + 1_200));
    let sent = next_continuation(&mut harness).await;
    assert!(
        matches!(sent.state, ContinuationState::Sent { .. }),
        "{sent:?}"
    );
}

#[tokio::test]
async fn a_different_account_at_the_reset_hands_the_decision_to_the_user() {
    // Catches a continuation sent on another account's quota after the user signed in as someone
    // else.
    let clock = ManualClock::starting_at(at(RESET - HOUR));
    let mut harness = Harness::start(Options::default()).await;
    harness.start_scheduler(clock.clone()).await;
    stop_at_the_limit(&mut harness, spent()).await;
    next_continuation(&mut harness).await;
    clock.wait_for_wake_up_at(at(RESET)).await;

    harness
        .control(
            "test/rateLimits",
            read("account-2", true, five_hour_window(0, RESET + 5 * HOUR)),
        )
        .await;
    clock.advance_to(at(RESET));

    let handed = next_continuation(&mut harness).await;
    assert!(
        matches!(handed.state, ContinuationState::AwaitingUser { ref why } if why.contains("account")),
        "{handed:?}"
    );
}

#[tokio::test]
async fn the_user_resuming_the_thread_cancels_the_continuation() {
    // Catches a continuation sent after the user took over, which would add a turn they did not
    // ask for.
    let clock = ManualClock::starting_at(at(RESET - HOUR));
    let mut harness = Harness::start(Options::default()).await;
    harness.start_scheduler(clock.clone()).await;
    stop_at_the_limit(&mut harness, spent()).await;
    next_continuation(&mut harness).await;
    clock.wait_for_wake_up_at(at(RESET)).await;

    harness
        .provider
        .resume(harness.thread_id.clone())
        .await
        .unwrap();
    let cancelled = next_continuation(&mut harness).await;
    assert!(
        matches!(cancelled.state, ContinuationState::Cancelled { .. }),
        "{cancelled:?}"
    );
    harness.control("test/rateLimits", free()).await;
    clock.advance_to(at(RESET));
    tokio::time::sleep(Duration::from_millis(300)).await;

    assert_eq!(harness.turn_requests().await.len(), 1);
}

#[tokio::test]
async fn a_scheduled_continuation_survives_a_restart() {
    // Catches a plan kept only in memory, which a restart before the reset would lose.
    let clock = ManualClock::starting_at(at(RESET - HOUR));
    let mut harness = Harness::start(Options::default()).await;
    harness.start_scheduler(clock.clone()).await;
    stop_at_the_limit(&mut harness, spent()).await;
    next_continuation(&mut harness).await;
    let (root, thread_id) = harness.stop().await;
    let state_file = root.path().join("codex-state.json");
    std::fs::write(&state_file, json!({ "rateLimits": free() }).to_string()).unwrap();

    let options = Options {
        fake_args: vec!["--state-file".into(), state_file.into()],
        ..Options::default()
    };
    let mut harness = Harness::start_in(root, options, Some(thread_id)).await;
    let clock = ManualClock::starting_at(at(RESET - HOUR));
    harness.start_scheduler(clock.clone()).await;
    clock.wait_for_wake_up_at(at(RESET)).await;
    clock.advance_to(at(RESET));

    let started = harness.held("turn/start", 1).await;
    let text = started[0]["params"]["input"][0]["text"].as_str().unwrap();
    assert!(text.starts_with("Continue the task"), "{text}");
}

#[tokio::test]
async fn a_durable_limit_pause_recovers_when_the_stop_report_was_lost() {
    let mut harness = Harness::start(Options::default()).await;
    stop_at_the_limit(&mut harness, spent()).await;
    harness
        .wait_for(|event| matches!(event, ThreadEventBody::ThreadPaused { .. }))
        .await;
    assert!(
        harness
            .store
            .call(|store| store.open_continuations())
            .await
            .unwrap()
            .is_empty()
    );
    assert!(matches!(
        harness.message("a").await.status,
        MessageStatus::Accepted { .. }
    ));
    // The durable completion survives; the unconsumed in-memory report does not.
    let (root, thread_id) = harness.stop().await;
    let state = root.path().join("codex-state.json");
    std::fs::write(&state, json!({ "rateLimits": spent() }).to_string()).unwrap();
    let mut harness = Harness::start_in(
        root,
        Options {
            fake_args: vec!["--state-file".into(), state.into()],
            ..Options::default()
        },
        Some(thread_id),
    )
    .await;
    let clock = ManualClock::starting_at(at(RESET - HOUR));
    harness.start_scheduler(clock.clone()).await;

    let recovered = next_continuation(&mut harness).await;
    assert_eq!(recovered.state, ContinuationState::Scheduled);
    clock.wait_for_wake_up_at(at(RESET)).await;
    assert!(harness.turn_requests().await.is_empty());
    harness
        .control(
            "test/rateLimits",
            json!({
                "accountId": "account-1", "ordinaryUsageAllowed": null,
                "rateLimits": five_hour_window(0, RESET + 5 * HOUR),
            }),
        )
        .await;
    clock.advance_to(at(RESET));
    clock.wait_for_wake_up_at(at(RESET + 300)).await;
    assert!(
        harness.turn_requests().await.is_empty(),
        "a reset without authoritative permission cannot send"
    );

    harness.control("test/rateLimits", free()).await;
    clock.advance_to(at(RESET + 300));
    let started = harness.held("turn/start", 1).await;
    assert_ne!(started[0]["params"]["clientUserMessageId"], "a");
    assert!(
        started[0]["params"]["input"][0]["text"]
            .as_str()
            .unwrap()
            .starts_with("Continue the task")
    );
    let sent = next_continuation(&mut harness).await;
    assert_eq!(sent.id, recovered.id);
    assert!(matches!(sent.state, ContinuationState::Sent { .. }));
    assert!(matches!(
        harness.message("a").await.status,
        MessageStatus::Accepted { .. }
    ));
    assert_eq!(
        harness.details().await.queue.len(),
        1,
        "only the new continuation is queued"
    );
    harness.stop().await;
}

async fn start_with_reports(
    harness: &mut Harness,
    clock: Arc<ManualClock>,
) -> (SchedulerHandle, mpsc::UnboundedSender<LimitStop>) {
    drop(harness.stops.take());
    harness.use_clock(clock);
    let (reports, stops) = mpsc::unbounded_channel();
    let scheduler = scheduler::start(
        harness.hub.clone(),
        harness.store.clone(),
        harness.usage.clone(),
        crate::harness::codex_only(harness.provider.clone()),
        stops,
    )
    .await
    .unwrap();
    harness.scheduler = Some(scheduler.clone());
    (scheduler, reports)
}

fn stop_report(harness: &Harness) -> LimitStop {
    LimitStop {
        thread_id: harness.thread_id.clone(),
        turn_id: TurnId::new("turn-1".into()),
        provider: Provider::Codex,
    }
}

/// A distinct read proves the stop handler is running; the following scheduler request waits
/// behind that handler's transaction, so assertions cannot race its write.
async fn settle_late_report(
    harness: &mut Harness,
    scheduler: &SchedulerHandle,
    reports: &mpsc::UnboundedSender<LimitStop>,
) {
    harness
        .control(
            "test/rateLimits",
            read("late-report-account", false, five_hour_window(100, RESET)),
        )
        .await;
    reports.send(stop_report(harness)).unwrap();
    tokio::time::timeout(WAIT, async {
        loop {
            if harness
                .usage
                .account(Provider::Codex)
                .and_then(|account| account.account)
                .as_deref()
                == Some("late-report-account")
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the late stop refreshes usage");
    assert!(matches!(
        scheduler
            .schedule(ContinuationId::new("no-such-continuation".into()))
            .await,
        Err(SchedulerError::UnknownContinuation(_))
    ));
}

#[tokio::test]
async fn late_stop_reports_cannot_recreate_sent_or_cancelled_continuations() {
    for cancel in [false, true] {
        let clock = ManualClock::starting_at(at(RESET - HOUR));
        let mut harness = Harness::start(Options::default()).await;
        let (scheduler, reports) = start_with_reports(&mut harness, clock.clone()).await;
        stop_at_the_limit(&mut harness, spent()).await;
        harness
            .wait_for(|event| matches!(event, ThreadEventBody::ThreadPaused { .. }))
            .await;
        reports.send(stop_report(&harness)).unwrap();
        let planned = next_continuation(&mut harness).await;
        if cancel {
            harness
                .provider
                .resume(harness.thread_id.clone())
                .await
                .unwrap();
        } else {
            clock.wait_for_wake_up_at(at(RESET)).await;
            harness.control("test/rateLimits", free()).await;
            clock.advance_to(at(RESET));
        }
        let terminal = next_continuation(&mut harness).await;
        assert_eq!(terminal.id, planned.id);
        assert!(matches!(
            terminal.state,
            ContinuationState::Sent { .. } | ContinuationState::Cancelled { .. }
        ));

        settle_late_report(&mut harness, &scheduler, &reports).await;
        assert!(
            harness
                .store
                .call(|store| store.open_continuations())
                .await
                .unwrap()
                .is_empty()
        );
        let id = planned.id.clone();
        let saved = harness
            .store
            .call(move |store| store.continuation(&id))
            .await
            .unwrap()
            .unwrap()
            .1;
        assert_eq!(saved.state, terminal.state);
        assert_eq!(harness.details().await.queue.len(), usize::from(!cancel));
        drop((scheduler, reports));
        harness.stop().await;
    }
}

#[tokio::test]
async fn a_stop_report_cannot_plan_after_the_user_changes_the_pause() {
    let clock = ManualClock::starting_at(at(RESET - HOUR));
    let mut harness = Harness::start(Options::default()).await;
    let (scheduler, reports) = start_with_reports(&mut harness, clock).await;
    stop_at_the_limit(&mut harness, spent()).await;
    harness
        .wait_for(|event| matches!(event, ThreadEventBody::ThreadPaused { .. }))
        .await;
    harness
        .provider
        .resume(harness.thread_id.clone())
        .await
        .unwrap();

    settle_late_report(&mut harness, &scheduler, &reports).await;

    assert!(harness.details().await.paused.is_none());
    assert!(
        harness
            .store
            .call(|store| store.open_continuations())
            .await
            .unwrap()
            .is_empty()
    );
    assert!(harness.details().await.queue.is_empty());
    drop((scheduler, reports));
    harness.stop().await;
}

#[tokio::test]
async fn one_bucket_still_spent_holds_the_continuation_though_the_account_may_run() {
    // Catches a continuation sent when Codex allows the account but a bucket the turn waited on
    // is still spent.
    let clock = ManualClock::starting_at(at(RESET - HOUR));
    let mut harness = Harness::start(Options::default()).await;
    harness.start_scheduler(clock.clone()).await;
    let by_limit = |model_used: i64| {
        json!({
            "codex": { "limitId": "codex", "primary": {
                "usedPercent": 100, "windowDurationMins": 300, "resetsAt": RESET } },
            "codex_model": { "limitId": "codex_model", "primary": {
                "usedPercent": model_used, "windowDurationMins": 300, "resetsAt": RESET } },
        })
    };
    let read_with = |allowed: bool, model_used: i64, codex_used: i64| {
        let mut buckets = by_limit(model_used);
        buckets["codex"]["primary"]["usedPercent"] = json!(codex_used);
        json!({ "accountId": "account-1", "ordinaryUsageAllowed": allowed,
                "rateLimits": five_hour_window(codex_used, RESET), "rateLimitsByLimitId": buckets })
    };
    stop_at_the_limit(&mut harness, read_with(false, 100, 100)).await;
    let scheduled = next_continuation(&mut harness).await;
    assert_eq!(scheduled.waits_on.limit_ids, ["codex", "codex_model"]);
    clock.wait_for_wake_up_at(at(RESET)).await;

    harness
        .control("test/rateLimits", read_with(true, 100, 0))
        .await;
    clock.advance_to(at(RESET));

    clock.wait_for_wake_up_at(at(RESET + 300)).await;
    assert_eq!(harness.turn_requests().await.len(), 1);
    let id = scheduled.id.clone();
    let (_, waiting) = harness
        .store
        .call(move |store| store.continuation(&id))
        .await
        .unwrap()
        .expect("the continuation is stored");
    assert_eq!(waiting.state, ContinuationState::Scheduled);
}

#[tokio::test]
async fn a_message_waiting_on_the_user_holds_the_continuation() {
    // Catches a continuation that lifts the pause around a message whose delivery is uncertain,
    // which would leave that message holding a queue that no longer shows why.
    let clock = ManualClock::starting_at(at(RESET - HOUR));
    let mut harness = Harness::start(Options::default()).await;
    harness.start_scheduler(clock.clone()).await;
    harness.running_turn("a", "turn-1").await;
    harness.send("b", "also this").await;
    harness
        .provider
        .steer(harness.thread_id.clone(), crate::harness::message_id("b"))
        .await
        .unwrap();
    harness.held("turn/steer", 1).await;
    harness
        .refuse("turn/steer", -32000, "connection reset")
        .await;
    harness
        .wait_for(|event| matches!(event, ThreadEventBody::ThreadPaused { .. }))
        .await;
    harness.control("test/rateLimits", spent()).await;
    harness
        .emit(
            "turn/completed",
            json!({ "threadId": THREAD, "turn": { "id": "turn-1", "items": [], "status": "failed",
                    "error": { "message": "limit", "codexErrorInfo": "usageLimitExceeded" } } }),
        )
        .await;
    next_continuation(&mut harness).await;
    clock.wait_for_wake_up_at(at(RESET)).await;

    harness.control("test/rateLimits", free()).await;
    clock.advance_to(at(RESET));

    let handed = next_continuation(&mut harness).await;
    assert!(
        matches!(handed.state, ContinuationState::AwaitingUser { ref why } if why == "Discard message b"),
        "{handed:?}"
    );
    assert_eq!(
        harness.turn_requests().await.len(),
        2,
        "turn-1's start and b's steer only"
    );
}

#[tokio::test]
async fn a_message_codex_refused_unchecks_the_box_at_the_reset() {
    let clock = ManualClock::starting_at(at(RESET - HOUR));
    let mut harness = Harness::start(Options::default()).await;
    harness.start_scheduler(clock.clone()).await;
    stop_at_the_limit(&mut harness, spent()).await;
    next_continuation(&mut harness).await;
    harness.send("b", "later").await;
    harness
        .hub
        .write(harness.thread_id.clone(), |write| {
            let b = crate::harness::message_id("b");
            write.set_message_status(&b, MessageStatus::Submitting)?;
            let refused = MessageStatus::Failed {
                error: "refused".into(),
            };
            write.set_message_status(&b, refused)
        })
        .await
        .unwrap();
    clock.wait_for_wake_up_at(at(RESET)).await;

    harness.control("test/rateLimits", free()).await;
    clock.advance_to(at(RESET));

    let handed = next_continuation(&mut harness).await;
    assert!(
        matches!(handed.state, ContinuationState::AwaitingUser { ref why } if why == "Retry or remove message b"),
        "{handed:?}"
    );
    assert_eq!(harness.turn_requests().await.len(), 1);
}

#[tokio::test]
async fn a_full_queue_at_the_reset_hands_the_continuation_to_the_user() {
    // Catches a continuation that goes past the ten-message bound, or one left scheduled
    // with no timer after the queue had no room.
    let clock = ManualClock::starting_at(at(RESET - HOUR));
    let mut harness = Harness::start(Options::default()).await;
    let scheduler = harness.start_scheduler(clock.clone()).await;
    stop_at_the_limit(&mut harness, spent()).await;
    next_continuation(&mut harness).await;
    for n in 0..10 {
        harness.send(&format!("m{n}"), "later").await;
    }
    clock.wait_for_wake_up_at(at(RESET)).await;

    harness.control("test/rateLimits", free()).await;
    clock.advance_to(at(RESET));

    let handed = next_continuation(&mut harness).await;
    assert!(
        matches!(handed.state, ContinuationState::AwaitingUser { ref why } if why.contains("full")),
        "{handed:?}"
    );
    harness
        .provider
        .remove(harness.thread_id.clone(), crate::harness::message_id("m9"))
        .await
        .unwrap();
    scheduler.schedule(handed.id).await.unwrap();
    continuation_starts(&mut harness).await;
}

#[tokio::test]
async fn a_pause_that_changed_before_the_reset_hands_the_continuation_to_the_user() {
    // Catches a continuation the store refuses to send because the thread is no longer paused at
    // its stop, which the scheduler took for closed: the row stayed scheduled with no timer, and
    // every later stop on the thread found it open and planned nothing.
    let clock = ManualClock::starting_at(at(RESET - HOUR));
    let mut harness = Harness::start(Options::default()).await;
    harness.start_scheduler(clock.clone()).await;
    stop_at_the_limit(&mut harness, spent()).await;
    let scheduled = next_continuation(&mut harness).await;
    clock.wait_for_wake_up_at(at(RESET)).await;
    harness
        .hub
        .write(harness.thread_id.clone(), |write| {
            write.pause(PauseReason::Unavailable {
                error: "codex keeps exiting".into(),
            })
        })
        .await
        .unwrap();

    harness.control("test/rateLimits", free()).await;
    clock.advance_to(at(RESET));

    let handed = next_continuation(&mut harness).await;
    assert_eq!(handed.id, scheduled.id);
    assert!(
        matches!(handed.state, ContinuationState::AwaitingUser { ref why } if why.contains("paused for another reason")),
        "{handed:?}"
    );
    assert_eq!(harness.turn_requests().await.len(), 1);
}

#[tokio::test]
async fn a_later_limit_stop_replaces_the_open_continuation_of_an_earlier_one() {
    // Catches a stop at a later turn, while the thread still held the plan for an earlier stop,
    // left with no plan: the old plan could no longer send, and it kept the new stop from planning.
    let clock = ManualClock::starting_at(at(RESET - HOUR));
    let mut harness = Harness::start(Options::default()).await;
    let (scheduler, reports) = start_with_reports(&mut harness, clock.clone()).await;
    stop_at_the_limit(&mut harness, spent()).await;
    harness
        .wait_for(|event| matches!(event, ThreadEventBody::ThreadPaused { .. }))
        .await;
    reports.send(stop_report(&harness)).unwrap();
    let earlier = next_continuation(&mut harness).await;
    assert_eq!(earlier.turn_id, TurnId::new("turn-1".into()));

    let later_turn = TurnId::new("turn-2".into());
    let pause = PauseReason::UsageLimit {
        turn_id: later_turn.clone(),
        resets_at: None,
    };
    harness
        .hub
        .write(harness.thread_id.clone(), move |write| write.pause(pause))
        .await
        .unwrap();
    reports
        .send(LimitStop {
            turn_id: later_turn.clone(),
            ..stop_report(&harness)
        })
        .unwrap();

    let replaced = next_continuation(&mut harness).await;
    assert_eq!(replaced.id, earlier.id);
    assert!(
        matches!(replaced.state, ContinuationState::Cancelled { .. }),
        "{replaced:?}"
    );
    let planned = next_continuation(&mut harness).await;
    assert_eq!(planned.turn_id, later_turn);
    let open = harness
        .store
        .call(|store| store.open_continuations())
        .await
        .unwrap();
    assert_eq!(
        open.into_iter()
            .map(|(_, continuation)| continuation.id)
            .collect::<Vec<_>>(),
        [planned.id]
    );
    drop((scheduler, reports));
    harness.stop().await;
}

#[tokio::test]
async fn a_message_still_sending_at_the_reset_holds_the_continuation_until_it_is_sent() {
    // Catches a continuation queued ahead of a steered message that is still being sent, which
    // lifts the pause before Codex has answered for that message, and a box unchecked over a
    // message that settles on its own.
    let clock = ManualClock::starting_at(at(RESET - HOUR));
    let mut harness = Harness::start(Options::default()).await;
    harness.start_scheduler(clock.clone()).await;
    harness.running_turn("a", "turn-1").await;
    harness.send("b", "also this").await;
    harness
        .provider
        .steer(harness.thread_id.clone(), crate::harness::message_id("b"))
        .await
        .unwrap();
    harness.held("turn/steer", 1).await;
    harness.control("test/rateLimits", spent()).await;
    harness
        .emit(
            "turn/completed",
            json!({ "threadId": THREAD, "turn": { "id": "turn-1", "items": [], "status": "failed",
                    "error": { "message": "limit", "codexErrorInfo": "usageLimitExceeded" } } }),
        )
        .await;
    next_continuation(&mut harness).await;
    clock.wait_for_wake_up_at(at(RESET)).await;
    assert_eq!(harness.message("b").await.status, MessageStatus::Submitting);

    harness.control("test/rateLimits", free()).await;
    clock.advance_to(at(RESET));
    clock.wait_for_wake_up_at(at(RESET + 300)).await;
    assert_eq!(
        harness.held("turn/start", 1).await.len(),
        1,
        "nothing goes ahead of b"
    );

    harness
        .settle("turn/steer", json!({ "turnId": "turn-1" }))
        .await;
    harness
        .wait_for(|event| {
            matches!(event, ThreadEventBody::MessageStatusChanged { status: MessageStatus::Accepted { .. }, message_id } if message_id.as_str() == "b")
        })
        .await;
    clock.advance_to(at(RESET + 300));
    continuation_starts(&mut harness).await;
}

#[tokio::test]
async fn a_reset_that_finds_other_buckets_spent_waits_on_those_buckets() {
    // Catches a re-planned wait that keeps the buckets of the first stop, so a bucket spent since
    // then is never checked and the continuation goes while it is still spent.
    let clock = ManualClock::starting_at(at(RESET - HOUR));
    let mut harness = Harness::start(Options::default()).await;
    harness.start_scheduler(clock.clone()).await;
    stop_at_the_limit(&mut harness, spent()).await;
    let scheduled = next_continuation(&mut harness).await;
    assert_eq!(scheduled.waits_on.limit_ids, ["codex"]);
    clock.wait_for_wake_up_at(at(RESET)).await;
    let later = RESET + HOUR;
    let both_spent = json!({
        "codex": { "limitId": "codex", "primary": {
            "usedPercent": 100, "windowDurationMins": 300, "resetsAt": later } },
        "codex_model": { "limitId": "codex_model", "primary": {
            "usedPercent": 100, "windowDurationMins": 300, "resetsAt": later } },
    });
    harness
        .control(
            "test/rateLimits",
            json!({ "accountId": "account-1", "ordinaryUsageAllowed": false,
                    "rateLimits": five_hour_window(100, later), "rateLimitsByLimitId": both_spent }),
        )
        .await;
    clock.advance_to(at(RESET));

    let rescheduled = next_continuation(&mut harness).await;
    assert_eq!(rescheduled.state, ContinuationState::Scheduled);
    assert_eq!(rescheduled.waits_on.limit_ids, ["codex", "codex_model"]);
}

#[tokio::test]
async fn the_user_s_go_after_an_account_change_keeps_checking_without_an_answer() {
    // Catches a box the user checked again after an account change that stops checking when
    // Codex gives no answer.
    let clock = ManualClock::starting_at(at(RESET - HOUR));
    let mut harness = Harness::start(Options::default()).await;
    let scheduler = harness.start_scheduler(clock.clone()).await;
    stop_at_the_limit(&mut harness, spent()).await;
    let scheduled = next_continuation(&mut harness).await;
    clock.wait_for_wake_up_at(at(RESET)).await;
    let no_answer = json!({ "accountId": "account-1", "ordinaryUsageAllowed": null,
                            "rateLimits": five_hour_window(0, RESET + 5 * HOUR) });
    harness.control("test/rateLimits", no_answer.clone()).await;
    clock.advance_to(at(RESET));
    clock.wait_for_wake_up_at(at(RESET + 300)).await;
    harness
        .control(
            "test/rateLimits",
            read("account-2", true, five_hour_window(0, RESET + 5 * HOUR)),
        )
        .await;
    clock.advance_to(at(RESET + 300));
    let handed = next_continuation(&mut harness).await;
    assert!(
        matches!(handed.state, ContinuationState::AwaitingUser { ref why } if why.contains("account")),
        "{handed:?}"
    );

    harness.control("test/rateLimits", no_answer).await;
    scheduler.schedule(scheduled.id.clone()).await.unwrap();
    clock.wait_for_wake_up_at(at(RESET + 600)).await;
    clock.advance_to(at(RESET + 600));

    clock.wait_for_wake_up_at(at(RESET + 900)).await;
    let id = scheduled.id.clone();
    let (_, waiting) = harness
        .store
        .call(move |store| store.continuation(&id))
        .await
        .unwrap()
        .expect("the continuation is stored");
    assert_eq!(waiting.state, ContinuationState::Scheduled);
}

#[tokio::test]
async fn an_archived_thread_s_continuation_never_fires_again() {
    // Catches a timer armed before the thread was archived that keeps reading usage and trying to
    // send into the archived thread every five minutes.
    let clock = ManualClock::starting_at(at(RESET - HOUR));
    let mut harness = Harness::start(Options::default()).await;
    harness.start_scheduler(clock.clone()).await;
    stop_at_the_limit(&mut harness, spent()).await;
    let scheduled = next_continuation(&mut harness).await;
    clock.wait_for_wake_up_at(at(RESET)).await;
    harness
        .hub
        .write(harness.thread_id.clone(), |write| write.archive().map(drop))
        .await
        .unwrap();
    let cancelled = next_continuation(&mut harness).await;
    assert_eq!(cancelled.id, scheduled.id);
    assert!(matches!(
        cancelled.state,
        ContinuationState::Cancelled { .. }
    ));

    harness.control("test/rateLimits", free()).await;
    clock.advance_to(at(RESET));
    tokio::time::sleep(Duration::from_millis(300)).await;

    let asked = clock
        .asked
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    assert!(
        asked.iter().all(|wake| *wake <= at(RESET)),
        "nothing is armed after the reset: {asked:?}"
    );
    assert_eq!(harness.turn_requests().await.len(), 1);
}
