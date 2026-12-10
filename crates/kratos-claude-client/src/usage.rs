use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RateLimitStatus {
    Allowed,
    AllowedWarning,
    Rejected,
    Unrecognized(String),
}

impl From<String> for RateLimitStatus {
    fn from(text: String) -> Self {
        match text.as_str() {
            "allowed" => Self::Allowed,
            "allowed_warning" => Self::AllowedWarning,
            "rejected" => Self::Rejected,
            _ => Self::Unrecognized(text),
        }
    }
}

impl<'de> Deserialize<'de> for RateLimitStatus {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer).map(Self::from)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RateLimitType {
    FiveHour,
    SevenDay,
    SevenDayOpus,
    SevenDaySonnet,
    SevenDayOverageIncluded,
    Overage,
    Unrecognized(String),
}

impl RateLimitType {
    pub fn as_str(&self) -> &str {
        match self {
            Self::FiveHour => "five_hour",
            Self::SevenDay => "seven_day",
            Self::SevenDayOpus => "seven_day_opus",
            Self::SevenDaySonnet => "seven_day_sonnet",
            Self::SevenDayOverageIncluded => "seven_day_overage_included",
            Self::Overage => "overage",
            Self::Unrecognized(text) => text,
        }
    }
}

impl From<String> for RateLimitType {
    fn from(text: String) -> Self {
        match text.as_str() {
            "five_hour" => Self::FiveHour,
            "seven_day" => Self::SevenDay,
            "seven_day_opus" => Self::SevenDayOpus,
            "seven_day_sonnet" => Self::SevenDaySonnet,
            "seven_day_overage_included" => Self::SevenDayOverageIncluded,
            "overage" => Self::Overage,
            _ => Self::Unrecognized(text),
        }
    }
}

impl<'de> Deserialize<'de> for RateLimitType {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer).map(Self::from)
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct UsageRead {
    pub subscription_type: Option<String>,
    pub rate_limits_available: bool,
    pub rate_limits: Option<RateLimits>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct RateLimits {
    pub five_hour: Option<LimitWindow>,
    pub seven_day: Option<LimitWindow>,
    pub seven_day_opus: Option<LimitWindow>,
    pub seven_day_sonnet: Option<LimitWindow>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct LimitWindow {
    pub utilization: Option<f64>,
    pub resets_at: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct ApiRetry {
    pub attempt: u32,
    pub max_retries: u32,
    pub retry_delay_ms: u64,
    pub error_status: Option<u16>,
    pub error: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IterationTokens {
    pub input_tokens: i64,
    pub cache_creation_input_tokens: i64,
    pub cache_read_input_tokens: i64,
    pub output_tokens: i64,
}

impl IterationTokens {
    #[must_use]
    pub fn of_stream_event(event: &Value) -> Option<IterationTokens> {
        let usage = match event["type"].as_str()? {
            "message_start" => &event["message"]["usage"],
            "message_delta" => &event["usage"],
            _ => return None,
        };
        IterationTokens::of_usage(usage)
    }

    fn of_usage(usage: &Value) -> Option<IterationTokens> {
        let count = |key: &str| usage[key].as_i64();
        Some(IterationTokens {
            input_tokens: count("input_tokens")?,
            cache_creation_input_tokens: count("cache_creation_input_tokens").unwrap_or(0),
            cache_read_input_tokens: count("cache_read_input_tokens").unwrap_or(0),
            output_tokens: count("output_tokens")?,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnContext {
    pub last: Option<IterationTokens>,
    pub windows: BTreeMap<String, i64>,
}

impl TurnContext {
    pub(crate) fn of(result: &Value) -> TurnContext {
        let last = result["usage"]["iterations"]
            .as_array()
            .and_then(|iterations| iterations.last())
            .and_then(IterationTokens::of_usage);
        let windows = result["modelUsage"]
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(model, usage)| Some((model.clone(), usage["contextWindow"].as_i64()?)))
            .collect();
        TurnContext { last, windows }
    }

    pub fn window_of(&self, answering: Option<&str>) -> Option<i64> {
        match (answering, self.windows.len()) {
            (_, 1) => self.windows.values().next().copied(),
            (Some(model), _) => self.windows.get(model).copied(),
            (None, _) => None,
        }
    }
}
