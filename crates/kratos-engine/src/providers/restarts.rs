use std::time::{Duration, Instant};

pub(crate) fn backoff_wait(
    first_wait: Duration,
    longest_wait: Duration,
    failures: u32,
) -> Duration {
    first_wait
        .saturating_mul(1 << failures.min(6))
        .min(longest_wait)
}

#[derive(Default)]
pub(crate) enum Backoff {
    #[default]
    Idle,
    Failing {
        failures: u32,
        not_before: Instant,
    },
}

impl Backoff {
    pub(crate) fn may_start(&self) -> Result<(), Duration> {
        match self {
            Self::Failing { not_before, .. } if Instant::now() < *not_before => {
                Err(*not_before - Instant::now())
            }
            Self::Idle | Self::Failing { .. } => Ok(()),
        }
    }

    pub(crate) fn record_failure(&mut self, first_wait: Duration, longest_wait: Duration) {
        let failures = match self {
            Self::Idle => 0,
            Self::Failing { failures, .. } => *failures,
        };
        let wait = backoff_wait(first_wait, longest_wait, failures);
        *self = Self::Failing {
            failures: failures + 1,
            not_before: Instant::now() + wait,
        };
    }

    pub(crate) fn reset(&mut self) {
        *self = Self::Idle;
    }
}
