//! The one owner of automatic continuation.
//!
//! When a turn stops at a usage limit, the scheduler plans its continuation and keeps the plan in
//! the store, so a restart picks it up. The user's "continue when usage is back" checkbox decides
//! whether Kratos resumes on its own. The wait's length only decides whether it starts checked:
//! checked for a stop at a five-hour window, unchecked for any longer or unknown wait. At the reset
//! the scheduler asks the provider for the account's usage again, and sends the continuation only
//! when that fresh read says the account may run and no bucket it waited on is still spent. A reset
//! time is when to ask, never permission to send. A checked box stays checked through what passes
//! on its own: a check with no answer, a turn running in the thread, or a message still being sent
//! only moves the next check five minutes on.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use kratos_protocol::{
    AccountUsage, Allowance, Continuation, ContinuationId, ContinuationState, PauseReason,
    Provider, ThreadId, Timestamp, TurnId, UsageBucket, UsageWait, UsageWindow,
};
use kratos_store::{ContinueCheckbox, StoreError, ThreadWrite};
use tokio::sync::{mpsc, oneshot};
use tokio::task::AbortHandle;
use uuid::Uuid;

use crate::clock::Clock;
use crate::hub::Hub;
use crate::providers::{Agent, Continued, ProviderError, Providers};
use crate::store_thread::StoreThread;
use crate::usage::{LimitStop, UsageTracker};

/// Only a stop at a window this long resumes on its own at the reset. Others wait for the user.
const AUTOMATIC_WINDOW_MINUTES: i64 = 300;
/// When a check finds no usable answer, or the thread cannot take the continuation yet, the next
/// check waits this long.
const RECHECK_AFTER: Duration = Duration::from_secs(5 * 60);
/// The first wait before trying again after the store failed. Each further failure doubles it.
const STORE_RETRY_BASE: Duration = Duration::from_secs(1);

#[derive(Debug, thiserror::Error)]
pub enum SchedulerError {
    #[error("Unknown continuation {0}")]
    UnknownContinuation(ContinuationId),
    #[error("{0}")]
    Conflict(String),
    /// The scheduler has stopped, as it does when the engine shuts down. The text is the one the
    /// API answered when the scheduler reported its failures as the provider's.
    #[error("The Codex provider has stopped")]
    Stopped,
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// The provider's name as the plan texts spell it.
fn provider_display_name(provider: Provider) -> &'static str {
    match provider {
        Provider::Codex => "Codex",
        Provider::Claude => "Claude",
    }
}

/// What the scheduler plans for a stop, from the account's latest usage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub waits_on: UsageWait,
    pub resets_at: Option<Timestamp>,
    pub state: ContinuationState,
}

/// Plans a continuation from the usage known at the stop. Automatic only when every spent
/// window is a five-hour window whose reset is known and still ahead of `now`; anything else waits
/// for the user, who may let Kratos resume at the reset.
pub fn plan(provider: Provider, account: Option<&AccountUsage>, now: SystemTime) -> Plan {
    let spent = account.map(spent_windows).unwrap_or_default();
    let waits_on = UsageWait {
        provider,
        account: account.and_then(|account| account.account.clone()),
        limit_ids: spent.iter().map(|(bucket, _)| bucket.clone()).collect(),
    };
    let resets_at = spent
        .iter()
        .map(|(_, window)| window.resets_at.clone())
        .collect::<Option<Vec<Timestamp>>>()
        .and_then(|resets| resets.into_iter().max_by_key(Timestamp::instant));
    let why = why_the_user_decides(
        provider_display_name(provider),
        &spent,
        resets_at.as_ref(),
        now,
    );
    let state = match why {
        Some(why) => ContinuationState::AwaitingUser { why },
        None => ContinuationState::Scheduled,
    };
    Plan {
        waits_on,
        resets_at,
        state,
    }
}

/// Why a stop waits for the user instead of resuming at its reset, or `None` when Kratos may
/// resume on its own.
fn why_the_user_decides(
    name: &str,
    spent: &[(String, UsageWindow)],
    resets_at: Option<&Timestamp>,
    now: SystemTime,
) -> Option<String> {
    let Some(resets_at) = resets_at else {
        return Some(if spent.is_empty() {
            format!("{name} did not say which limit stopped the turn")
        } else {
            format!("{name} did not say when the limit resets")
        });
    };
    if let Some((limit, _)) = spent
        .iter()
        .find(|(_, window)| window.window_minutes.is_none())
    {
        return Some(format!(
            "{name} reported the limit {limit}, whose window Kratos does not know"
        ));
    }
    if spent
        .iter()
        .any(|(_, window)| window.window_minutes != Some(AUTOMATIC_WINDOW_MINUTES))
    {
        return Some("The wait is longer than the five-hour window".to_owned());
    }
    // The provider refused the turn for a window it says already reset. A continuation now would
    // meet the same refusal, and its stop would plan the same again, without end.
    (resets_at.instant() <= now)
        .then(|| format!("{name} refused the turn for a limit it says already reset"))
}

/// The reset to record on a continuation: the plan's own. A stop recovered without evidence of its
/// window, when the plan found no spent window, waits for the user, who may let Kratos resume at
/// the reset the pause itself recorded. A spent window that has no reset keeps none, so the
/// user is not shown "did not say when the limit resets" beside a reset time.
fn continuation_reset(
    planned: Option<Timestamp>,
    found_spent_window: bool,
    paused: Option<Timestamp>,
) -> Option<Timestamp> {
    if found_spent_window {
        planned
    } else {
        planned.or(paused)
    }
}

/// The reset the thread's pause recorded, when the pause is the usage-limit stop of `turn_id`.
fn source_pause_reset(paused: Option<PauseReason>, turn_id: &TurnId) -> Option<Option<Timestamp>> {
    match paused {
        Some(PauseReason::UsageLimit {
            turn_id: paused_turn,
            resets_at,
        }) if paused_turn == *turn_id => Some(resets_at),
        _ => None,
    }
}

/// Each bucket the account has spent, with the window that ran out: a reached bucket, or a window
/// at 100 percent.
fn spent_windows(account: &AccountUsage) -> Vec<(String, UsageWindow)> {
    account
        .buckets
        .iter()
        .filter_map(|bucket| spent_window(bucket).map(|window| (bucket.limit_id.clone(), window)))
        .collect()
}

fn spent_window(bucket: &UsageBucket) -> Option<UsageWindow> {
    let full = |window: &&UsageWindow| window.used_percent >= 100;
    let windows = [bucket.secondary.as_ref(), bucket.primary.as_ref()];
    let full_window = windows.into_iter().flatten().find(full);
    match (full_window, &bucket.reached) {
        (Some(window), _) => Some(window.clone()),
        // Spent, though no window says which: the longer one is the safe guess for when to ask.
        (None, Some(_)) => bucket
            .secondary
            .clone()
            .or_else(|| bucket.primary.clone())
            .or(Some(UsageWindow {
                used_percent: 100,
                window_minutes: None,
                resets_at: None,
            })),
        (None, None) => None,
    }
}

/// Whether a fresh read lets the continuation go: the account may use its included quota, it is
/// the account the continuation waited on, and none of the buckets it waited on is still spent.
pub(crate) fn may_continue(waits_on: &UsageWait, account: Option<&AccountUsage>) -> Readiness {
    let Some(account) = account else {
        return Readiness::Unanswered;
    };
    if waits_on.account.is_some() && account.account != waits_on.account {
        return Readiness::AccountChanged;
    }
    match &account.allowance {
        Allowance::Unavailable { .. } => return Readiness::Unanswered,
        Allowance::Blocked => return Readiness::StillSpent,
        Allowance::Allowed => {}
    }
    let still_spent = spent_windows(account)
        .iter()
        .any(|(limit_id, _)| waits_on.limit_ids.contains(limit_id));
    if still_spent {
        Readiness::StillSpent
    } else {
        Readiness::Ready
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Readiness {
    Ready,
    StillSpent,
    /// No answer, or an answer that says nothing about permission.
    Unanswered,
    AccountChanged,
}

enum Request {
    SetContinueCheckbox {
        continuation_id: ContinuationId,
        checkbox: ContinueCheckbox,
        reply: oneshot::Sender<Result<Continuation, SchedulerError>>,
    },
}

#[derive(Clone)]
pub struct SchedulerHandle {
    requests: mpsc::Sender<Request>,
}

impl SchedulerHandle {
    /// Checks the continuation's "continue when usage is back" box: Kratos resumes on its own once
    /// a fresh read says usage is back, however long the wait.
    pub async fn schedule(
        &self,
        continuation_id: ContinuationId,
    ) -> Result<Continuation, SchedulerError> {
        self.set_continue_checkbox(continuation_id, ContinueCheckbox::Checked)
            .await
    }

    pub async fn unschedule(
        &self,
        continuation_id: ContinuationId,
    ) -> Result<Continuation, SchedulerError> {
        self.set_continue_checkbox(continuation_id, ContinueCheckbox::Unchecked)
            .await
    }

    async fn set_continue_checkbox(
        &self,
        continuation_id: ContinuationId,
        checkbox: ContinueCheckbox,
    ) -> Result<Continuation, SchedulerError> {
        let (reply, answer) = oneshot::channel();
        self.requests
            .send(Request::SetContinueCheckbox {
                continuation_id,
                checkbox,
                reply,
            })
            .await
            .map_err(|_| SchedulerError::Stopped)?;
        answer.await.map_err(|_| SchedulerError::Stopped)?
    }
}

struct Scheduler {
    hub: Hub,
    store: StoreThread,
    usage: UsageTracker,
    providers: Providers,
    clock: Arc<dyn Clock>,
    /// The pending timer of each scheduled continuation the scheduler wakes. A continuation has at
    /// most one, and its count of store failures lives and dies with it.
    armed_timers: HashMap<ContinuationId, ArmedTimer>,
    due: mpsc::UnboundedSender<ContinuationId>,
}

struct ArmedTimer {
    timer: AbortHandle,
    /// Store failures in a row, which set how long the next retry waits.
    store_failures: u32,
}

/// Re-arms open continuations and recovers durable quota pauses missing their plans, then
/// plans each stop its provider reports. Runs until every [`SchedulerHandle`] is dropped.
pub async fn start(
    hub: Hub,
    store: StoreThread,
    usage: UsageTracker,
    providers: Providers,
    mut stops: mpsc::UnboundedReceiver<LimitStop>,
) -> Result<SchedulerHandle, StoreError> {
    let (due, mut due_ids) = mpsc::unbounded_channel();
    let mut scheduler = Scheduler {
        hub,
        store: store.clone(),
        clock: usage.clock(),
        usage,
        providers,
        armed_timers: HashMap::new(),
        due,
    };
    for (_, continuation) in store.call(|store| store.open_continuations()).await? {
        scheduler.arm_if_scheduled(&continuation);
    }
    let mut unplanned_stops = Vec::new();
    for provider in [Provider::Codex, Provider::Claude] {
        let stops = store
            .call(move |store| store.unplanned_usage_stops(provider))
            .await?;
        unplanned_stops.extend(stops.into_iter().map(|(thread_id, turn_id)| LimitStop {
            thread_id,
            turn_id,
            provider,
        }));
    }
    let (requests, mut incoming) = mpsc::channel(16);
    tokio::spawn(async move {
        // Provider refreshes must not delay the HTTP listener becoming usable.
        for stop in unplanned_stops {
            if let Err(error) = scheduler.on_stop(stop).await {
                eprintln!("cannot recover a usage continuation: {error}");
            }
        }
        loop {
            tokio::select! {
                Some(stop) = stops.recv() => {
                    if let Err(error) = scheduler.on_stop(stop).await {
                        eprintln!("cannot plan a usage continuation: {error}");
                    }
                },
                Some(id) = due_ids.recv() => scheduler.on_due(id).await,
                request = incoming.recv() => match request {
                    Some(request) => scheduler.on_request(request).await,
                    // The engine dropped every handle: it is shutting down.
                    None => return,
                },
            }
        }
    });
    Ok(SchedulerHandle { requests })
}

/// The write that records a stop's plan, in the thread's records as they are now, and returns the
/// continuation it added. Records nothing when the stop no longer pauses the thread, a turn runs,
/// or the stop already has a plan.
fn record_stop_plan(
    write: &mut ThreadWrite<'_>,
    stop: &LimitStop,
    mut continuation: Continuation,
) -> Result<Option<Continuation>, StoreError> {
    let thread = write.provider_thread()?;
    let source_reset = source_pause_reset(thread.lifecycle.pause_reason().cloned(), &stop.turn_id);
    let Some(source_reset) = source_reset else {
        // The refresh may finish after the user changed the pause or turn.
        return Ok(None);
    };
    if thread.thread.provider != stop.provider || thread.lifecycle.running_turn().is_some() {
        return Ok(None);
    }
    continuation.resets_at = continuation_reset(
        continuation.resets_at.take(),
        !continuation.waits_on.limit_ids.is_empty(),
        source_reset,
    );
    let added = write.add_continuation(continuation.clone())?;
    Ok(added.then_some(continuation))
}

impl Scheduler {
    fn arm(&mut self, id: &ContinuationId, at: Option<&Timestamp>) {
        let at = at
            .map(Timestamp::instant)
            .unwrap_or_else(|| self.clock.now() + RECHECK_AFTER);
        self.arm_at(id, at, 0);
    }

    fn arm_at(&mut self, id: &ContinuationId, at: SystemTime, store_failures: u32) {
        let (sleep, due, due_id) = (self.clock.sleep_until(at), self.due.clone(), id.clone());
        let timer = tokio::spawn(async move {
            sleep.await;
            let _ = due.send(due_id);
        })
        .abort_handle();
        let armed = ArmedTimer {
            timer,
            store_failures,
        };
        if let Some(replaced) = self.armed_timers.insert(id.clone(), armed) {
            replaced.timer.abort();
        }
    }

    /// Arms a fresh timer for a continuation just written, if it is scheduled, at its reset.
    fn arm_if_scheduled(&mut self, continuation: &Continuation) {
        if continuation.state == ContinuationState::Scheduled {
            self.arm(&continuation.id, continuation.resets_at.as_ref());
        }
    }

    /// Stops the continuation's timer, if it has one, and returns the store failures it counted.
    fn disarm(&mut self, id: &ContinuationId) -> u32 {
        self.armed_timers
            .remove(id)
            .map(|armed| {
                armed.timer.abort();
                armed.store_failures
            })
            .unwrap_or_default()
    }

    async fn on_stop(&mut self, stop: LimitStop) -> Result<(), StoreError> {
        // A fresh read, so the plan rests on what the provider says now. A failed read leaves the
        // last known usage, which the plan treats as no evidence where it lacks any.
        let _ = self.refresh_usage(stop.provider, &stop.thread_id).await;
        let planned = plan(
            stop.provider,
            self.usage.account(stop.provider).as_ref(),
            self.clock.now(),
        );
        let continuation = Continuation {
            id: ContinuationId::new(Uuid::new_v4().to_string()),
            turn_id: stop.turn_id.clone(),
            waits_on: planned.waits_on,
            resets_at: planned.resets_at,
            state: planned.state,
        };
        let thread_id = stop.thread_id.clone();
        let added = self
            .hub
            .write(thread_id, move |write| {
                record_stop_plan(write, &stop, continuation)
            })
            .await?;
        if let Some(added) = added.value {
            self.arm_if_scheduled(&added);
        }
        Ok(())
    }

    /// A scheduled continuation's time came: ask the provider, then send, wait again, or hand the
    /// decision to the user.
    async fn on_due(&mut self, id: ContinuationId) {
        let store_failures = self.disarm(&id);
        let lookup = id.clone();
        let found = match self
            .store
            .call(move |store| store.continuation(&lookup))
            .await
        {
            Ok(found) => found,
            Err(error) => {
                return self.retry_after_store_failure(&id, None, store_failures, &error);
            }
        };
        let Some((thread_id, continuation)) = found else {
            return;
        };
        if continuation.state != ContinuationState::Scheduled {
            // Cancelled, sent, or back with the user since it was armed: the timer is obsolete.
            return;
        }
        if let Err(error) = self.resume_or_wait(&thread_id, &continuation).await {
            self.retry_after_store_failure(&id, Some(&thread_id), store_failures, &error);
        }
    }

    /// The timer is the only thing that wakes a scheduled continuation, so a failed store call
    /// must arm it again or the thread never resumes. The wait doubles with each failure in a row,
    /// up to the recheck wait.
    fn retry_after_store_failure(
        &mut self,
        id: &ContinuationId,
        thread_id: Option<&ThreadId>,
        store_failures: u32,
        error: &StoreError,
    ) {
        let wait = STORE_RETRY_BASE
            .saturating_mul(2u32.saturating_pow(store_failures))
            .min(RECHECK_AFTER);
        eprintln!(
            "cannot update continuation {id} of thread {}, trying again in {wait:?}: {error}",
            thread_id.map_or_else(|| "(not read yet)".to_owned(), ToString::to_string),
        );
        self.arm_at(
            id,
            self.clock.now() + wait,
            store_failures.saturating_add(1),
        );
    }

    /// Asks the provider for the account's usage, through a session of `thread_id` where the
    /// provider needs one.
    async fn refresh_usage(
        &self,
        provider: Provider,
        thread_id: &ThreadId,
    ) -> Result<(), ProviderError> {
        self.agent(provider)?.refresh_usage(thread_id).await
    }

    /// The agent of `provider`. A provider that is not running says why, and that text goes to the
    /// engine log with the check that found it missing.
    fn agent(&self, provider: Provider) -> Result<Agent<'_>, ProviderError> {
        self.providers
            .agent(provider)
            .map_err(ProviderError::Unavailable)
    }

    async fn resume_or_wait(
        &mut self,
        thread_id: &ThreadId,
        continuation: &Continuation,
    ) -> Result<(), StoreError> {
        let provider = continuation.waits_on.provider;
        let refreshed = self.refresh_usage(provider, thread_id).await;
        let account = self.usage.account(provider);
        let readiness = match refreshed {
            Ok(()) => may_continue(&continuation.waits_on, account.as_ref()),
            Err(_) => Readiness::Unanswered,
        };
        match readiness {
            Readiness::Ready => self.send(thread_id, continuation).await,
            Readiness::StillSpent => {
                self.wait_again(thread_id, continuation, account.as_ref())
                    .await
            }
            Readiness::Unanswered => {
                // A provider that is not running says why itself; one that is says nothing.
                let why = match self.providers.agent(provider) {
                    Err(missing) => missing,
                    Ok(_) => format!(
                        "{} did not say whether the account may run",
                        provider_display_name(provider)
                    ),
                };
                self.check_again_later(thread_id, continuation, &why);
                Ok(())
            }
            Readiness::AccountChanged => {
                self.hand_to_user(thread_id, continuation, "The signed-in account changed")
                    .await
            }
        }
    }

    async fn send(
        &mut self,
        thread_id: &ThreadId,
        continuation: &Continuation,
    ) -> Result<(), StoreError> {
        let sent = match self.agent(continuation.waits_on.provider) {
            Ok(agent) => {
                agent
                    .continue_thread(thread_id.clone(), continuation.id.clone())
                    .await
            }
            Err(error) => Err(error),
        };
        match sent {
            Ok(Continued::Queued | Continued::NotOpen) => Ok(()),
            Ok(Continued::NeedsUser(why)) => self.hand_to_user(thread_id, continuation, &why).await,
            // Nothing was queued, so trying again later reuses this continuation's id.
            Ok(Continued::NotYet(why)) => {
                self.check_again_later(thread_id, continuation, &why);
                Ok(())
            }
            Err(error) => {
                self.check_again_later(thread_id, continuation, &error.to_string());
                Ok(())
            }
        }
    }

    async fn wait_again(
        &mut self,
        thread_id: &ThreadId,
        continuation: &Continuation,
        account: Option<&AccountUsage>,
    ) -> Result<(), StoreError> {
        let planned = plan(continuation.waits_on.provider, account, self.clock.now());
        let has_reset_passed = planned
            .resets_at
            .as_ref()
            .map(Timestamp::instant)
            .is_some_and(|reset| reset <= self.clock.now());
        if has_reset_passed {
            // A timer armed at this reset would fire at once, so the read says nothing about when
            // to ask again.
            let why = format!(
                "{} still reports the limit spent after its reset time",
                provider_display_name(continuation.waits_on.provider)
            );
            self.check_again_later(thread_id, continuation, &why);
            return Ok(());
        }
        let id = continuation.id.clone();
        let replanned = self
            .hub
            .write(thread_id.clone(), move |write| {
                write.replan_continuation(&id, &planned.waits_on, planned.resets_at)
            })
            .await?
            .value;
        if let Some(replanned) = replanned {
            self.arm_if_scheduled(&replanned);
        }
        Ok(())
    }

    fn check_again_later(&mut self, thread_id: &ThreadId, continuation: &Continuation, why: &str) {
        eprintln!(
            "continuation {} of thread {thread_id} checks again in {RECHECK_AFTER:?}: {why}",
            continuation.id
        );
        self.arm(&continuation.id, None);
    }

    async fn hand_to_user(
        &self,
        thread_id: &ThreadId,
        continuation: &Continuation,
        why: &str,
    ) -> Result<(), StoreError> {
        let state = ContinuationState::AwaitingUser {
            why: why.to_owned(),
        };
        let (id, resets_at) = (continuation.id.clone(), continuation.resets_at.clone());
        self.hub
            .write(thread_id.clone(), move |write| {
                write.update_continuation(&id, resets_at, state)
            })
            .await?;
        Ok(())
    }

    async fn on_request(&mut self, request: Request) {
        match request {
            Request::SetContinueCheckbox {
                continuation_id,
                checkbox,
                reply,
            } => {
                let _ = reply.send(self.set_continue_checkbox(continuation_id, checkbox).await);
            }
        }
    }

    async fn set_continue_checkbox(
        &mut self,
        id: ContinuationId,
        checkbox: ContinueCheckbox,
    ) -> Result<Continuation, SchedulerError> {
        let lookup = id.clone();
        let (thread_id, _) = self
            .store
            .call(move |store| store.continuation(&lookup))
            .await?
            .ok_or_else(|| SchedulerError::UnknownContinuation(id.clone()))?;
        let write_id = id.clone();
        let updated = self
            .hub
            .write(thread_id, move |write| {
                write.set_continue_checkbox(&write_id, checkbox)
            })
            .await?
            .value
            .ok_or_else(|| {
                SchedulerError::Conflict("The continuation was already sent or cancelled".into())
            })?;
        match checkbox {
            ContinueCheckbox::Checked if !self.armed_timers.contains_key(&id) => {
                self.arm_if_scheduled(&updated);
            }
            ContinueCheckbox::Checked => {}
            ContinueCheckbox::Unchecked => {
                self.disarm(&id);
            }
        }
        Ok(updated)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(minutes: i64, used_percent: i32, resets_at: &str) -> UsageWindow {
        UsageWindow {
            used_percent,
            window_minutes: Some(minutes),
            resets_at: Some(Timestamp::try_from(resets_at.to_owned()).unwrap()),
        }
    }

    fn account(allowance: Allowance, buckets: Vec<UsageBucket>) -> AccountUsage {
        AccountUsage {
            provider: Provider::Codex,
            account: Some("acct".into()),
            plan: Some("plus".into()),
            allowance,
            buckets,
            read_at: Timestamp::now().unwrap(),
        }
    }

    fn bucket(
        limit_id: &str,
        primary: Option<UsageWindow>,
        secondary: Option<UsageWindow>,
    ) -> UsageBucket {
        UsageBucket {
            limit_id: limit_id.into(),
            name: None,
            primary,
            secondary,
            reached: None,
        }
    }

    const SOON: &str = "2030-01-01T05:00:00.000Z";
    const LATER: &str = "2030-01-07T00:00:00.000Z";

    #[test]
    fn the_pauses_reset_stands_in_only_when_the_plan_found_no_spent_window() {
        // Catches the pause's reset copied next to a spent window that has none, where the user
        // would read "did not say when the limit resets" beside a reset time.
        let planned = Some(Timestamp::try_from(SOON.to_owned()).unwrap());
        let pause = Some(Timestamp::try_from(LATER.to_owned()).unwrap());

        assert_eq!(continuation_reset(None, false, pause.clone()), pause);
        assert_eq!(continuation_reset(None, true, pause.clone()), None);
        assert_eq!(
            continuation_reset(planned.clone(), true, pause.clone()),
            planned
        );
        assert_eq!(continuation_reset(None, false, None), None);
    }

    #[test]
    fn only_a_spent_five_hour_window_with_a_reset_resumes_on_its_own() {
        // Catches the rule broken either way: a weekly stop resumed without the user, or a five-hour
        // stop left waiting on them.
        let five_hours = account(
            Allowance::Blocked,
            vec![bucket(
                "codex",
                Some(window(300, 100, SOON)),
                Some(window(10080, 40, LATER)),
            )],
        );
        let weekly = account(
            Allowance::Blocked,
            vec![bucket(
                "codex",
                Some(window(300, 20, SOON)),
                Some(window(10080, 100, LATER)),
            )],
        );
        let unknown_reset = account(
            Allowance::Blocked,
            vec![bucket(
                "codex",
                Some(UsageWindow {
                    resets_at: None,
                    ..window(300, 100, SOON)
                }),
                None,
            )],
        );

        let automatic = plan(Provider::Codex, Some(&five_hours), SystemTime::UNIX_EPOCH);
        assert_eq!(automatic.state, ContinuationState::Scheduled);
        assert_eq!(
            automatic.resets_at.as_ref().map(Timestamp::as_str),
            Some(SOON)
        );
        assert_eq!(automatic.waits_on.limit_ids, ["codex"]);
        for (asks, usage) in [
            ("weekly", Some(&weekly)),
            ("unknown reset", Some(&unknown_reset)),
            ("no read", None),
        ] {
            let planned = plan(Provider::Codex, usage, SystemTime::UNIX_EPOCH);
            assert!(
                matches!(planned.state, ContinuationState::AwaitingUser { .. }),
                "{asks}: {planned:?}"
            );
        }
        assert_eq!(
            plan(Provider::Codex, Some(&weekly), SystemTime::UNIX_EPOCH)
                .resets_at
                .as_ref()
                .map(Timestamp::as_str),
            Some(LATER)
        );
    }

    #[test]
    fn a_five_hour_stop_whose_reset_already_passed_waits_for_the_user() {
        // Catches a continuation sent at once for a limit the provider says already reset: it
        // meets the same refusal, and each stop plans another, without end.
        let five_hours = account(
            Allowance::Blocked,
            vec![bucket("codex", Some(window(300, 100, SOON)), None)],
        );
        let reset = plan(Provider::Codex, Some(&five_hours), SystemTime::UNIX_EPOCH)
            .resets_at
            .expect("the window says when it resets")
            .instant();

        let before = plan(
            Provider::Codex,
            Some(&five_hours),
            reset - Duration::from_secs(1),
        );
        let at_reset = plan(Provider::Codex, Some(&five_hours), reset);

        assert_eq!(before.state, ContinuationState::Scheduled);
        assert!(
            matches!(&at_reset.state, ContinuationState::AwaitingUser { why } if why.contains("already reset")),
            "{at_reset:?}"
        );
    }

    #[test]
    fn the_latest_reset_of_the_spent_windows_wins_by_time_not_by_text() {
        // Catches resets compared as text, where the shorter form without milliseconds sorts after
        // a later instant written with them.
        let earlier = "2030-01-01T05:00:00Z";
        let later = "2030-01-01T05:00:00.500Z";
        let two_spent = account(
            Allowance::Blocked,
            vec![
                bucket("codex", Some(window(300, 100, earlier)), None),
                bucket("codex_other", Some(window(300, 100, later)), None),
            ],
        );

        let planned = plan(Provider::Codex, Some(&two_spent), SystemTime::UNIX_EPOCH);
        assert_eq!(
            planned.resets_at.as_ref().map(Timestamp::as_str),
            Some(later)
        );
    }

    #[test]
    fn a_continuation_goes_only_on_an_allowed_read_with_every_waited_bucket_back() {
        // Catches permission read from a reset time or a percentage, a second bucket still spent
        // being ignored, and a read of another account counting.
        let waits_on = UsageWait {
            provider: Provider::Codex,
            account: Some("acct".into()),
            limit_ids: vec!["codex".into(), "codex_other".into()],
        };
        let back = || {
            vec![
                bucket("codex", Some(window(300, 0, LATER)), None),
                bucket("codex_other", Some(window(300, 0, LATER)), None),
            ]
        };
        let one_spent = vec![
            bucket("codex", Some(window(300, 0, LATER)), None),
            bucket("codex_other", Some(window(300, 100, LATER)), None),
        ];
        let mut other_account = account(Allowance::Allowed, back());
        other_account.account = Some("someone else".into());
        let unavailable = Allowance::Unavailable {
            reason: "no answer".into(),
        };

        assert_eq!(
            may_continue(&waits_on, Some(&account(Allowance::Allowed, back()))),
            Readiness::Ready
        );
        assert_eq!(
            may_continue(&waits_on, Some(&account(Allowance::Allowed, one_spent))),
            Readiness::StillSpent
        );
        assert_eq!(
            may_continue(&waits_on, Some(&account(Allowance::Blocked, back()))),
            Readiness::StillSpent
        );
        assert_eq!(
            may_continue(&waits_on, Some(&account(unavailable, back()))),
            Readiness::Unanswered
        );
        assert_eq!(may_continue(&waits_on, None), Readiness::Unanswered);
        assert_eq!(
            may_continue(&waits_on, Some(&other_account)),
            Readiness::AccountChanged
        );
    }
}
