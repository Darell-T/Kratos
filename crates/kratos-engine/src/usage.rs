use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

use kratos_protocol::{
    AccountUsage, Allowance, Provider, ThreadId, Timestamp, TurnId, UsageBucket, UsageReport,
};
use tokio::sync::watch;

use crate::clock::{Clock, SystemClock};

pub(crate) fn timestamp_of_unix(seconds: u64) -> Option<Timestamp> {
    let time = SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(seconds))?;
    Timestamp::at(time).ok()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LimitStop {
    pub thread_id: ThreadId,
    pub turn_id: TurnId,
    pub provider: Provider,
}

#[derive(Clone)]
pub struct UsageTracker {
    accounts: Arc<Mutex<[Tracked; 2]>>,
    changes: watch::Sender<u64>,
    clock: Arc<dyn Clock>,
}

#[derive(Default)]
struct Tracked {
    usage: Option<AccountUsage>,
    generation: u64,
}

fn provider_index(provider: Provider) -> usize {
    match provider {
        Provider::Codex => 0,
        Provider::Claude => 1,
    }
}

impl Default for UsageTracker {
    fn default() -> UsageTracker {
        UsageTracker::with_clock(Arc::new(SystemClock))
    }
}

impl UsageTracker {
    pub fn with_clock(clock: Arc<dyn Clock>) -> UsageTracker {
        UsageTracker {
            accounts: Arc::default(),
            changes: watch::channel(0).0,
            clock,
        }
    }

    pub(crate) fn now(&self) -> SystemTime {
        self.clock.now()
    }

    pub(crate) fn clock(&self) -> Arc<dyn Clock> {
        self.clock.clone()
    }

    pub(crate) fn generation(&self, provider: Provider) -> u64 {
        self.accounts()[provider_index(provider)].generation
    }

    pub(crate) fn record_read(&self, generation: u64, usage: AccountUsage) -> bool {
        let recorded = {
            let mut accounts = self.accounts();
            let tracked = &mut accounts[provider_index(usage.provider)];
            let is_current = tracked.generation == generation;
            if is_current {
                tracked.usage = Some(usage);
            }
            is_current
        };
        if recorded {
            self.changed();
        }
        recorded
    }

    pub(crate) fn record_update(&self, update: AccountUsage) {
        {
            let mut accounts = self.accounts();
            let tracked = &mut accounts[provider_index(update.provider)];
            match tracked.usage.as_mut() {
                None => tracked.usage = Some(update),
                Some(usage) => apply_account_update(usage, update),
            }
        }
        self.changed();
    }

    pub(crate) fn record_unavailable(&self, provider: Provider, reason: String) {
        let read_at = Timestamp::at(self.clock.now());
        {
            let mut accounts = self.accounts();
            let tracked = &mut accounts[provider_index(provider)];
            match tracked.usage.as_mut() {
                Some(usage) => usage.allowance = Allowance::Unavailable { reason },
                None => {
                    let Ok(read_at) = read_at else {
                        return;
                    };
                    tracked.usage = Some(AccountUsage {
                        provider,
                        account: None,
                        plan: None,
                        allowance: Allowance::Unavailable { reason },
                        buckets: Vec::new(),
                        read_at,
                    });
                }
            }
        }
        self.changed();
    }

    pub(crate) fn merge_bucket(&self, provider: Provider, update: UsageBucket) {
        let read_at = match Timestamp::at(self.clock.now()) {
            Ok(read_at) => read_at,
            Err(error) => {
                self.record_unavailable(provider, error.to_string());
                return;
            }
        };
        {
            let mut accounts = self.accounts();
            let Some(usage) = accounts[provider_index(provider)].usage.as_mut() else {
                return;
            };
            upsert_bucket(&mut usage.buckets, update, true);
            usage.read_at = read_at;
        }
        self.changed();
    }

    pub(crate) fn account_changed(&self, provider: Provider) {
        {
            let mut accounts = self.accounts();
            let tracked = &mut accounts[provider_index(provider)];
            tracked.generation += 1;
            tracked.usage = None;
        }
        self.changed();
    }

    pub fn account(&self, provider: Provider) -> Option<AccountUsage> {
        self.accounts()[provider_index(provider)].usage.clone()
    }

    pub fn report(&self) -> UsageReport {
        let accounts = self.accounts();
        let mut report: Vec<AccountUsage> = accounts
            .iter()
            .filter_map(|tracked| tracked.usage.clone())
            .collect();
        report.sort_by_key(|usage| usage.provider.as_str());
        UsageReport { accounts: report }
    }

    pub fn watch(&self) -> watch::Receiver<u64> {
        self.changes.subscribe()
    }

    fn changed(&self) {
        self.changes.send_modify(|count| *count += 1);
    }

    fn accounts(&self) -> MutexGuard<'_, [Tracked; 2]> {
        self.accounts.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn apply_account_update(usage: &mut AccountUsage, update: AccountUsage) {
    usage.allowance = update.allowance;
    usage.read_at = update.read_at;
    usage.plan = update.plan.or(usage.plan.take());
    for bucket in update.buckets {
        upsert_bucket(&mut usage.buckets, bucket, false);
    }
}

fn upsert_bucket(buckets: &mut Vec<UsageBucket>, update: UsageBucket, keep_existing_reached: bool) {
    let Some(bucket) = buckets
        .iter_mut()
        .find(|known| known.limit_id == update.limit_id)
    else {
        buckets.push(update);
        return;
    };
    if update.name.is_some() {
        bucket.name = update.name;
    }
    if update.primary.is_some() {
        bucket.primary = update.primary;
    }
    if update.secondary.is_some() {
        bucket.secondary = update.secondary;
    }
    if !keep_existing_reached || update.reached.is_some() {
        bucket.reached = update.reached;
    }
}

#[cfg(test)]
mod tests {
    use kratos_protocol::UsageWindow;

    use super::*;

    fn bucket(limit_id: &str, used_percent: i32) -> UsageBucket {
        UsageBucket {
            limit_id: limit_id.to_owned(),
            name: Some(limit_id.to_owned()),
            primary: Some(UsageWindow {
                used_percent,
                window_minutes: Some(300),
                resets_at: None,
            }),
            secondary: None,
            reached: None,
        }
    }

    fn read(allowance: Allowance, buckets: Vec<UsageBucket>) -> AccountUsage {
        AccountUsage {
            provider: Provider::Codex,
            account: Some("acct".into()),
            plan: Some("plus".into()),
            allowance,
            buckets,
            read_at: Timestamp::now().unwrap(),
        }
    }

    #[test]
    fn a_rolling_update_fills_in_one_bucket_and_never_grants_permission() {
        let tracker = UsageTracker::default();
        let mut weekly = bucket("weekly", 100);
        weekly.reached = Some("rate_limit_reached".into());
        tracker.record_read(
            0,
            read(Allowance::Blocked, vec![bucket("codex", 90), weekly]),
        );

        let mut update = bucket("weekly", 10);
        update.name = None;
        tracker.merge_bucket(Provider::Codex, update);

        let usage = tracker.account(Provider::Codex).unwrap();
        assert_eq!(usage.allowance, Allowance::Blocked);
        assert_eq!(usage.buckets.len(), 2);
        let weekly = &usage.buckets[1];
        assert_eq!(weekly.primary.as_ref().unwrap().used_percent, 10);
        assert_eq!(weekly.name.as_deref(), Some("weekly"));
        assert_eq!(weekly.reached.as_deref(), Some("rate_limit_reached"));
    }

    #[test]
    fn a_read_that_started_before_an_account_change_is_dropped() {
        let tracker = UsageTracker::default();
        let before = tracker.generation(Provider::Codex);
        tracker.account_changed(Provider::Codex);

        let recorded = tracker.record_read(before, read(Allowance::Allowed, Vec::new()));

        assert!(!recorded);
        assert_eq!(tracker.account(Provider::Codex), None);
        assert!(tracker.record_read(
            tracker.generation(Provider::Codex),
            read(Allowance::Allowed, Vec::new())
        ));
    }

    #[test]
    fn an_update_that_states_the_allowance_creates_the_snapshot_and_a_later_one_clears_the_rejection()
     {
        let tracker = UsageTracker::default();
        let mut rejected = bucket("unified", 100);
        rejected.reached = Some("five_hour".into());
        let mut other = read(Allowance::Blocked, vec![rejected, bucket("overage", 100)]);
        other.provider = Provider::Claude;
        tracker.record_update(other);
        assert_eq!(
            tracker.account(Provider::Claude).unwrap().allowance,
            Allowance::Blocked
        );

        let mut allowed = read(Allowance::Allowed, vec![bucket("unified", 20)]);
        allowed.provider = Provider::Claude;
        tracker.record_update(allowed);

        let usage = tracker.account(Provider::Claude).unwrap();
        assert_eq!(usage.allowance, Allowance::Allowed);
        assert_eq!(
            usage.buckets.len(),
            2,
            "the bucket the update left out stays"
        );
        assert_eq!(usage.buckets[0].primary.as_ref().unwrap().used_percent, 20);
        assert_eq!(usage.buckets[0].reached, None);
    }

    #[test]
    fn record_unavailable_without_prior_read_persists_reason_and_merge_uses_clock() {
        struct FixedClock(SystemTime);
        impl Clock for FixedClock {
            fn now(&self) -> SystemTime {
                self.0
            }

            fn sleep_until(
                &self,
                _: SystemTime,
            ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
                Box::pin(std::future::ready(()))
            }
        }

        let fixed = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let tracker = UsageTracker::with_clock(Arc::new(FixedClock(fixed)));
        tracker.record_unavailable(Provider::Claude, "rate read refused".into());

        let unavailable = tracker.account(Provider::Claude).unwrap();
        assert_eq!(
            unavailable.allowance,
            Allowance::Unavailable {
                reason: "rate read refused".into(),
            }
        );
        assert_eq!(unavailable.read_at, Timestamp::at(fixed).unwrap());

        let mut initial = read(Allowance::Blocked, vec![bucket("codex", 100)]);
        initial.read_at = Timestamp::at(SystemTime::UNIX_EPOCH).unwrap();
        tracker.record_read(0, initial);
        tracker.merge_bucket(Provider::Codex, bucket("codex", 50));
        assert_eq!(
            tracker.account(Provider::Codex).unwrap().read_at,
            Timestamp::at(fixed).unwrap()
        );
    }
}
