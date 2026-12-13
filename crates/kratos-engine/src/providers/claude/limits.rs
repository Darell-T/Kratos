use std::time::SystemTime;

use kratos_claude_client::{
    LimitWindow, RateLimitInfo, RateLimitStatus, RateLimitType, UsageRead,
    UsageWindow as EventWindow,
};
use kratos_protocol::{AccountUsage, Allowance, Provider, Timestamp, UsageBucket, UsageWindow};

use crate::usage::timestamp_of_unix;

pub(super) const UNIFIED: &str = "unified";
const FIVE_HOUR_MINUTES: i64 = 300;
const SEVEN_DAY_MINUTES: i64 = 10_080;
const ROUNDING_SLACK: f64 = 1e-6;

fn whole_percent(percent: f64) -> Option<i32> {
    if !percent.is_finite() || percent < 0.0 {
        return None;
    }
    Some((percent + ROUNDING_SLACK).floor().min(100.0) as i32)
}

pub(super) fn percent_of_fraction(fraction: f64) -> Option<i32> {
    whole_percent(fraction * 100.0)
}

pub(super) fn percent_of_percent(percent: f64) -> Option<i32> {
    whole_percent(percent)
}

pub(super) fn timestamp_of_iso(text: &str) -> Option<Timestamp> {
    let instant: SystemTime = chrono::DateTime::parse_from_rfc3339(text).ok()?.into();
    Timestamp::at(instant).ok()
}

fn window_of_read(window: &LimitWindow, minutes: i64) -> Option<UsageWindow> {
    Some(UsageWindow {
        used_percent: percent_of_percent(window.utilization?)?,
        window_minutes: Some(minutes),
        resets_at: window.resets_at.as_deref().and_then(timestamp_of_iso),
    })
}

pub(super) fn account_from_read(
    read: &UsageRead,
    plan: Option<String>,
    previous: Option<&AccountUsage>,
    now: SystemTime,
    read_at: Timestamp,
) -> AccountUsage {
    let limits = read
        .rate_limits
        .as_ref()
        .filter(|_| read.rate_limits_available);
    let windows = |minutes, pick: fn(&kratos_claude_client::RateLimits) -> &Option<LimitWindow>| {
        limits
            .and_then(|limits| pick(limits).as_ref())
            .and_then(|window| window_of_read(window, minutes))
    };
    let mut buckets = Vec::new();
    let (five, seven) = (
        windows(FIVE_HOUR_MINUTES, |limits| &limits.five_hour),
        windows(SEVEN_DAY_MINUTES, |limits| &limits.seven_day),
    );
    if five.is_some() || seven.is_some() {
        buckets.push(bucket(UNIFIED, five, seven));
    }
    for (name, window) in [
        (
            "seven_day_opus",
            windows(SEVEN_DAY_MINUTES, |limits| &limits.seven_day_opus),
        ),
        (
            "seven_day_sonnet",
            windows(SEVEN_DAY_MINUTES, |limits| &limits.seven_day_sonnet),
        ),
    ] {
        if window.is_some() {
            buckets.push(bucket(name, None, window));
        }
    }
    if let Some(previous) = previous {
        keep_rejections(&mut buckets, previous, now);
    }
    let allowance = read_allowance(read, &buckets);
    AccountUsage {
        provider: Provider::Claude,
        account: None,
        plan,
        allowance,
        buckets,
        read_at,
    }
}

fn bucket(
    limit_id: &str,
    primary: Option<UsageWindow>,
    secondary: Option<UsageWindow>,
) -> UsageBucket {
    UsageBucket {
        limit_id: limit_id.to_owned(),
        name: None,
        primary,
        secondary,
        reached: None,
    }
}

fn is_blocked(buckets: &[UsageBucket]) -> bool {
    buckets.iter().any(|bucket| {
        bucket.reached.is_some()
            || (bucket.limit_id == UNIFIED
                && [&bucket.primary, &bucket.secondary]
                    .into_iter()
                    .flatten()
                    .any(|window| window.used_percent >= 100))
    })
}

fn read_allowance(read: &UsageRead, buckets: &[UsageBucket]) -> Allowance {
    if is_blocked(buckets) {
        return Allowance::Blocked;
    }
    let unified = buckets.iter().find(|bucket| bucket.limit_id == UNIFIED);
    let reason = if !read.rate_limits_available {
        "Claude's plan limits do not apply to this session"
    } else if read.rate_limits.is_none() {
        "Claude did not report the plan's limits"
    } else if !unified.is_some_and(|bucket| bucket.primary.is_some() && bucket.secondary.is_some())
    {
        "Claude did not report both the five-hour and the weekly window"
    } else {
        return Allowance::Allowed;
    };
    Allowance::Unavailable {
        reason: reason.to_owned(),
    }
}

fn kept_window(window: Option<&UsageWindow>, now: SystemTime) -> Option<&UsageWindow> {
    window.filter(|window| {
        window.used_percent >= 100
            && window
                .resets_at
                .as_ref()
                .is_some_and(|reset| reset.instant() > now)
    })
}

fn keep_rejections(buckets: &mut Vec<UsageBucket>, previous: &AccountUsage, now: SystemTime) {
    for earlier in previous.buckets.iter().filter(|b| b.reached.is_some()) {
        let primary = kept_window(earlier.primary.as_ref(), now).cloned();
        let secondary = kept_window(earlier.secondary.as_ref(), now).cloned();
        if primary.is_none() && secondary.is_none() {
            continue;
        }
        if let Some(current) = buckets.iter_mut().find(|b| b.limit_id == earlier.limit_id) {
            current.reached = earlier.reached.clone();
            current.primary = primary.or(current.primary.take());
            current.secondary = secondary.or(current.secondary.take());
        } else {
            let mut kept = bucket(&earlier.limit_id, primary, secondary);
            kept.reached = earlier.reached.clone();
            buckets.push(kept);
        }
    }
}

pub(super) fn account_from_event(
    info: &RateLimitInfo,
    plan: Option<String>,
    read_at: Timestamp,
) -> AccountUsage {
    let allowance = match &info.status {
        RateLimitStatus::Allowed | RateLimitStatus::AllowedWarning => Allowance::Allowed,
        RateLimitStatus::Rejected => Allowance::Blocked,
        RateLimitStatus::Unrecognized(status) => Allowance::Unavailable {
            reason: format!("Claude reported the unrecognized rate limit status {status:?}"),
        },
    };
    AccountUsage {
        provider: Provider::Claude,
        account: None,
        plan,
        allowance,
        buckets: event_buckets(info),
        read_at,
    }
}

fn reported_window(info: &RateLimitInfo, minutes: Option<i64>) -> Option<UsageWindow> {
    let used_percent = if info.status == RateLimitStatus::Rejected {
        100
    } else {
        percent_of_fraction(info.utilization?)?
    };
    Some(UsageWindow {
        used_percent,
        window_minutes: minutes,
        resets_at: info.resets_at.and_then(timestamp_of_unix),
    })
}

fn overlay(unified: Option<UsageWindow>, reported: Option<UsageWindow>) -> Option<UsageWindow> {
    match reported {
        None => unified,
        Some(mut window) => {
            if window.resets_at.is_none() {
                window.resets_at = unified.and_then(|unified| unified.resets_at);
            }
            Some(window)
        }
    }
}

fn unified_window(window: Option<&EventWindow>, minutes: i64) -> Option<UsageWindow> {
    let window = window?;
    Some(UsageWindow {
        used_percent: percent_of_fraction(window.utilization?)?,
        window_minutes: Some(minutes),
        resets_at: window.resets_at.and_then(timestamp_of_unix),
    })
}

fn event_buckets(info: &RateLimitInfo) -> Vec<UsageBucket> {
    let windows = info.unified_windows.as_ref();
    let mut five = unified_window(
        windows.and_then(|w| w.five_hour.as_ref()),
        FIVE_HOUR_MINUTES,
    );
    let mut seven = unified_window(
        windows.and_then(|w| w.seven_day.as_ref()),
        SEVEN_DAY_MINUTES,
    );
    let kind = info.rate_limit_type.as_ref();
    match kind {
        Some(RateLimitType::FiveHour) => {
            five = overlay(five, reported_window(info, Some(FIVE_HOUR_MINUTES)));
        }
        Some(RateLimitType::SevenDay) => {
            seven = overlay(seven, reported_window(info, Some(SEVEN_DAY_MINUTES)));
        }
        _ => {}
    }
    let mut buckets = Vec::new();
    if five.is_some() || seven.is_some() {
        let mut unified = bucket(UNIFIED, five, seven);
        if info.status == RateLimitStatus::Rejected {
            unified.reached = match kind {
                Some(kind @ (RateLimitType::FiveHour | RateLimitType::SevenDay)) => {
                    Some(kind.as_str().to_owned())
                }
                _ => None,
            };
        }
        buckets.push(unified);
    }
    buckets.extend(own_bucket(info, kind));
    buckets
}

fn own_bucket(info: &RateLimitInfo, kind: Option<&RateLimitType>) -> Option<UsageBucket> {
    let is_rejected = info.status == RateLimitStatus::Rejected;
    let (name, minutes) = match kind {
        Some(
            weekly @ (RateLimitType::SevenDayOpus
            | RateLimitType::SevenDaySonnet
            | RateLimitType::SevenDayOverageIncluded),
        ) => (weekly.as_str(), Some(SEVEN_DAY_MINUTES)),
        Some(other @ (RateLimitType::Overage | RateLimitType::Unrecognized(_))) => {
            (other.as_str(), None)
        }
        None if is_rejected => ("unknown", None),
        _ => return None,
    };
    let window = reported_window(info, minutes)?;
    let mut own = if minutes.is_some() {
        bucket(name, None, Some(window))
    } else {
        bucket(name, Some(window), None)
    };
    if is_rejected {
        own.reached = Some(name.to_owned());
    }
    Some(own)
}

#[cfg(test)]
mod tests {
    use kratos_claude_client::{LimitWindow, RateLimits};

    use super::*;

    fn stamp(text: &str) -> Timestamp {
        Timestamp::try_from(text.to_owned()).unwrap()
    }

    fn at(text: &str) -> SystemTime {
        stamp(text).instant()
    }

    #[test]
    fn an_events_fraction_is_floored_to_a_whole_percent_with_float_slack() {
        assert_eq!(percent_of_fraction(0.29), Some(29));
        assert_eq!(percent_of_fraction(0.53), Some(53));
        assert_eq!(percent_of_fraction(0.996), Some(99));
        assert_eq!(percent_of_fraction(1.0), Some(100));
        assert_eq!(percent_of_fraction(0.0), Some(0));
        assert_eq!(percent_of_fraction(1.4), Some(100));
    }

    #[test]
    fn a_reads_percent_is_clamped_and_a_value_that_is_no_usage_is_missing_not_zero() {
        assert_eq!(percent_of_percent(19.0), Some(19));
        assert_eq!(percent_of_percent(99.9), Some(99));
        assert_eq!(percent_of_percent(100.0), Some(100));
        assert_eq!(percent_of_percent(250.0), Some(100));
        assert_eq!(percent_of_percent(f64::NAN), None);
        assert_eq!(percent_of_percent(-1.0), None);
        assert_eq!(percent_of_percent(f64::INFINITY), None);
        assert_eq!(percent_of_fraction(f64::NEG_INFINITY), None);
    }

    #[test]
    fn the_measured_reset_text_with_microseconds_and_an_offset_is_read() {
        let measured = timestamp_of_iso("2030-01-01T05:00:00.123456+00:00").unwrap();
        assert_eq!(measured.as_str(), "2030-01-01T05:00:00.123Z");
        let ahead = timestamp_of_iso("2030-01-01T07:00:00+02:00").unwrap();
        assert_eq!(ahead.as_str(), "2030-01-01T05:00:00.000Z");
        let behind = timestamp_of_iso("2029-12-31T23:30:00-05:30").unwrap();
        assert_eq!(behind.as_str(), "2030-01-01T05:00:00.000Z");
        let zulu = timestamp_of_iso("2030-01-01T05:00:00.000Z").unwrap();
        assert_eq!(zulu.as_str(), "2030-01-01T05:00:00.000Z");
        assert_eq!(timestamp_of_iso("tomorrow"), None);
        assert_eq!(timestamp_of_iso("2030-01-01"), None);
    }

    #[test]
    fn a_time_that_cannot_be_represented_is_missing_and_never_a_panic() {
        assert_eq!(timestamp_of_unix(u64::MAX), None);
        assert_eq!(timestamp_of_unix(1_792_531_800_000), None);
        assert_eq!(
            timestamp_of_iso("2030-01-01T05:00:00+18446744073709551615:00"),
            None
        );
        assert_eq!(
            timestamp_of_iso("2030-01-01T05:00:00-00:18446744073709551615"),
            None
        );
    }

    #[test]
    fn an_events_unix_seconds_are_seconds_not_milliseconds() {
        assert_eq!(
            timestamp_of_unix(1_792_531_800).unwrap().as_str(),
            "2026-10-20T21:30:00.000Z"
        );
    }

    const SOON: &str = "2030-01-01T05:00:00Z";
    const LATER: &str = "2030-01-06T12:00:00Z";
    const BEFORE: &str = "2030-01-01T04:58:00Z";

    fn read(five: Option<(f64, &str)>, seven: Option<(f64, &str)>) -> UsageRead {
        let window = |given: Option<(f64, &str)>| {
            given.map(|(utilization, resets_at)| LimitWindow {
                utilization: Some(utilization),
                resets_at: Some(resets_at.to_owned()),
            })
        };
        UsageRead {
            subscription_type: Some("pro".into()),
            rate_limits_available: true,
            rate_limits: Some(RateLimits {
                five_hour: window(five),
                seven_day: window(seven),
                ..RateLimits::default()
            }),
        }
    }

    fn account_at(read: &UsageRead, previous: Option<&AccountUsage>, now: &str) -> AccountUsage {
        account_from_read(read, Some("pro".into()), previous, at(now), stamp(now))
    }

    fn windows(account: &AccountUsage) -> (Option<i32>, Option<i32>) {
        let unified = account.buckets.iter().find(|b| b.limit_id == UNIFIED);
        let percent = |window: Option<&UsageWindow>| window.map(|w| w.used_percent);
        (
            percent(unified.and_then(|b| b.primary.as_ref())),
            percent(unified.and_then(|b| b.secondary.as_ref())),
        )
    }

    #[test]
    fn a_read_is_blocked_at_100_allowed_below_and_unavailable_without_both_windows() {
        let spent = account_at(&read(Some((100.0, SOON)), Some((7.0, LATER))), None, BEFORE);
        let weekly_spent = account_at(
            &read(Some((19.0, SOON)), Some((100.0, LATER))),
            None,
            BEFORE,
        );
        let free = account_at(&read(Some((99.9, SOON)), Some((7.0, LATER))), None, BEFORE);
        let no_week = account_at(&read(Some((19.0, SOON)), None), None, BEFORE);
        let mut no_limits = read(None, None);
        no_limits.rate_limits = None;
        let mut api_key = read(Some((19.0, SOON)), Some((7.0, LATER)));
        api_key.rate_limits_available = false;

        assert_eq!(spent.allowance, Allowance::Blocked);
        assert_eq!(weekly_spent.allowance, Allowance::Blocked);
        assert_eq!(free.allowance, Allowance::Allowed);
        assert_eq!(windows(&free), (Some(99), Some(7)));
        for unavailable in [
            &no_week,
            &account_at(&no_limits, None, BEFORE),
            &account_at(&api_key, None, BEFORE),
        ] {
            assert!(
                matches!(unavailable.allowance, Allowance::Unavailable { .. }),
                "{unavailable:?}"
            );
        }
    }

    #[test]
    fn the_five_hour_window_is_primary_300_minutes_and_the_week_secondary_10080() {
        let account = account_at(&read(Some((19.0, SOON)), Some((7.0, LATER))), None, BEFORE);

        let unified = &account.buckets[0];
        assert_eq!(unified.primary.as_ref().unwrap().window_minutes, Some(300));
        assert_eq!(
            unified.secondary.as_ref().unwrap().window_minutes,
            Some(10_080)
        );
        assert_eq!(
            unified
                .primary
                .as_ref()
                .and_then(|window| window.resets_at.as_ref())
                .map(Timestamp::instant),
            Some(at(SOON))
        );
        assert_eq!(account.account, None);
    }

    fn rejected_five_hour_event() -> AccountUsage {
        let info: RateLimitInfo = serde_json::from_value(serde_json::json!({
            "status": "rejected", "rateLimitType": "five_hour", "resetsAt": 1_893_474_000_u64,
        }))
        .unwrap();
        account_from_event(&info, Some("pro".into()), stamp(BEFORE))
    }

    #[test]
    fn a_window_an_event_rejected_stays_spent_in_a_read_until_its_reset_passes() {
        let rejected = rejected_five_hour_event();
        assert_eq!(rejected.buckets[0].reached.as_deref(), Some("five_hour"));
        let lagging = read(Some((19.0, SOON)), Some((7.0, LATER)));

        let before_the_reset = account_at(&lagging, Some(&rejected), "2030-01-01T04:59:59Z");
        let after_the_reset = account_at(&lagging, Some(&rejected), "2030-01-01T05:00:00Z");

        assert_eq!(before_the_reset.allowance, Allowance::Blocked);
        assert_eq!(windows(&before_the_reset), (Some(100), Some(7)));
        assert_eq!(
            before_the_reset.buckets[0].reached.as_deref(),
            Some("five_hour")
        );
        assert_eq!(after_the_reset.allowance, Allowance::Allowed);
        assert_eq!(windows(&after_the_reset), (Some(19), Some(7)));
        assert_eq!(after_the_reset.buckets[0].reached, None);
    }

    #[test]
    fn a_kept_rejection_survives_a_read_that_reports_nothing() {
        let rejected = rejected_five_hour_event();
        let mut empty = read(None, None);
        empty.rate_limits = None;

        let account = account_at(&empty, Some(&rejected), "2030-01-01T04:59:00Z");

        assert_eq!(account.allowance, Allowance::Blocked);
        assert_eq!(windows(&account), (Some(100), None));
    }

    #[test]
    fn an_event_states_the_allowance_and_the_unified_windows_with_the_recorded_values() {
        let info: RateLimitInfo = serde_json::from_value(serde_json::json!({
            "status": "allowed_warning", "rateLimitType": "five_hour", "resetsAt": 1_792_531_800_u64,
            "unifiedWindows": {
                "five_hour": { "utilization": 0.53, "resetsAt": 1_792_531_800_u64 },
                "seven_day": { "utilization": 0.17, "resetsAt": 1_792_638_000_u64 },
            },
        }))
        .unwrap();

        let account = account_from_event(&info, None, stamp(BEFORE));

        assert_eq!(account.allowance, Allowance::Allowed);
        assert_eq!(windows(&account), (Some(53), Some(17)));
        assert_eq!(account.buckets[0].reached, None);
    }

    #[test]
    fn a_weekly_rejection_marks_the_week_and_an_overage_or_new_limit_has_no_window_length() {
        let event = |kind: &str| -> AccountUsage {
            let info: RateLimitInfo = serde_json::from_value(serde_json::json!({
                "status": "rejected", "rateLimitType": kind, "resetsAt": 1_893_474_000_u64,
            }))
            .unwrap();
            account_from_event(&info, None, stamp(BEFORE))
        };

        let weekly = event("seven_day");
        let overage = event("overage");
        let opus = event("seven_day_opus");
        let new_kind = event("monthly");

        assert_eq!(windows(&weekly), (None, Some(100)));
        assert_eq!(
            weekly.buckets[0].secondary.as_ref().unwrap().window_minutes,
            Some(10_080)
        );
        assert_eq!(weekly.buckets[0].reached.as_deref(), Some("seven_day"));
        assert_eq!(overage.buckets[0].limit_id, "overage");
        assert_eq!(
            overage.buckets[0].primary.as_ref().unwrap().window_minutes,
            None
        );
        assert_eq!(overage.buckets[0].reached.as_deref(), Some("overage"));
        assert_eq!(opus.buckets[0].limit_id, "seven_day_opus");
        assert_eq!(
            opus.buckets[0].secondary.as_ref().unwrap().window_minutes,
            Some(10_080)
        );
        assert_eq!(new_kind.buckets[0].limit_id, "monthly");
        assert_eq!(new_kind.allowance, Allowance::Blocked);
    }

    #[test]
    fn a_status_the_crate_does_not_know_is_unavailable_with_the_value_in_the_reason() {
        let info: RateLimitInfo = serde_json::from_value(serde_json::json!({
            "status": "throttled", "rateLimitType": "five_hour",
        }))
        .unwrap();

        let account = account_from_event(&info, None, stamp(BEFORE));

        assert!(
            matches!(&account.allowance, Allowance::Unavailable { reason } if reason.contains("throttled")),
            "{:?}",
            account.allowance
        );
    }

    #[test]
    fn a_kept_model_rejection_keeps_allowance_blocked() {
        let info: RateLimitInfo = serde_json::from_value(serde_json::json!({
            "status": "rejected",
            "rateLimitType": "seven_day_opus",
            "resetsAt": 1_893_474_000_u64,
        }))
        .unwrap();
        let rejected = account_from_event(&info, None, stamp(BEFORE));
        let account = account_at(
            &read(Some((10.0, SOON)), Some((15.0, LATER))),
            Some(&rejected),
            BEFORE,
        );

        assert_eq!(account.allowance, Allowance::Blocked);
        assert!(
            account
                .buckets
                .iter()
                .any(|bucket| bucket.limit_id == "seven_day_opus"
                    && bucket.reached.as_deref() == Some("seven_day_opus")),
            "{:?}",
            account.buckets
        );
    }

    #[test]
    fn timestamp_of_iso_parses_numeric_offsets() {
        let with_offset = timestamp_of_iso("2030-01-01T00:00:00-05:00").unwrap();
        assert_eq!(
            with_offset.instant(),
            stamp("2030-01-01T05:00:00Z").instant()
        );
    }
}
