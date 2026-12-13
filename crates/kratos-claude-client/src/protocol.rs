use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::usage::{ApiRetry, RateLimitStatus, RateLimitType, TurnContext};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Initialize {
    #[serde(
        rename = "sdkMcpServers",
        default,
        skip_serializing_if = "Vec::is_empty"
    )]
    pub sdk_mcp_servers: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub hooks: BTreeMap<String, Vec<HookMatcher>>,
    #[serde(rename = "jsonSchema", skip_serializing_if = "Option::is_none")]
    pub json_schema: Option<Value>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct HookMatcher {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matcher: Option<String>,
    #[serde(rename = "hookCallbackIds")]
    pub hook_callback_ids: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout: Option<f64>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Model {
    pub value: String,
    pub display_name: String,
    pub description: String,
    pub resolved_model: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SlashCommand {
    pub name: String,
    pub description: String,
    pub argument_hint: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub builtin: bool,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub subscription_type: Option<String>,
    pub api_provider: Option<String>,
    pub token_source: Option<String>,
    pub api_key_source: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Initialized {
    pub models: Vec<Model>,
    pub commands: Vec<SlashCommand>,
    pub account: Option<Account>,
    pub raw: Value,
}

impl Initialized {
    pub fn parse(mut raw: Value) -> Result<Self, ParseError> {
        #[derive(Deserialize)]
        struct Wire {
            models: Vec<Model>,
            commands: Vec<SlashCommand>,
            account: Option<Account>,
        }
        let wire: Wire = serde_json::from_value(raw.clone())?;
        if let Some(account) = raw.get_mut("account").and_then(Value::as_object_mut) {
            account.remove("email");
            account.remove("organization");
            account.remove("accountUuid");
            account.remove("organizationUuid");
        }
        Ok(Self {
            models: wire.models,
            commands: wire.commands,
            account: wire.account,
            raw,
        })
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct SessionInit {
    pub model: String,
    pub session_id: String,
    pub claude_code_version: Option<String>,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(flatten)]
    pub metadata: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Assistant {
    pub message: Value,
    pub uuid: String,
    pub session_id: String,
    pub user_message_uuids: Option<Vec<String>>,
    #[serde(flatten)]
    pub metadata: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct StreamEvent {
    pub event: Value,
    pub uuid: Option<String>,
    pub session_id: String,
    pub user_message_uuids: Option<Vec<String>>,
    #[serde(flatten)]
    pub metadata: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TurnOutcome {
    Completed,
    Interrupted,
    Failed { error: String },
}

#[derive(Clone, Debug, PartialEq)]
pub struct TurnResult {
    pub message_ids: Vec<String>,
    pub outcome: TurnOutcome,
    pub structured_output: Option<Value>,
    pub context: TurnContext,
    pub raw: Value,
}

impl TurnResult {
    pub fn parse(raw: Value) -> Result<Self, ParseError> {
        #[derive(Deserialize)]
        struct Wire {
            subtype: String,
            is_error: bool,
            result: Option<String>,
            errors: Option<Vec<String>>,
            user_message_uuid: Option<String>,
            user_message_uuids: Option<Vec<String>>,
            terminal_reason: Option<String>,
            structured_output: Option<Value>,
        }
        let wire: Wire = serde_json::from_value(raw.clone())?;
        let message_ids = wire.user_message_uuids.unwrap_or_else(|| {
            wire.user_message_uuid
                .filter(|id| !id.is_empty())
                .into_iter()
                .collect()
        });
        let outcome = if matches!(
            wire.terminal_reason.as_deref(),
            Some("aborted_streaming" | "aborted_tools")
        ) {
            TurnOutcome::Interrupted
        } else if wire.subtype != "success" || wire.is_error {
            let failure = if wire.subtype == "success" {
                wire.result
            } else {
                wire.errors.map(|errors| errors.join("\n"))
            };
            TurnOutcome::Failed {
                error: failure
                    .filter(|text| !text.is_empty())
                    .unwrap_or_else(|| "Claude turn failed".to_owned()),
            }
        } else {
            TurnOutcome::Completed
        };
        Ok(Self {
            message_ids,
            outcome,
            structured_output: wire.structured_output,
            context: TurnContext::of(&raw),
            raw,
        })
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct UsageWindow {
    pub utilization: Option<f64>,
    pub resets_at: Option<u64>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct UnifiedWindows {
    pub five_hour: Option<UsageWindow>,
    pub seven_day: Option<UsageWindow>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RateLimitInfo {
    pub status: RateLimitStatus,
    pub rate_limit_type: Option<RateLimitType>,
    pub resets_at: Option<u64>,
    pub utilization: Option<f64>,
    pub unified_windows: Option<UnifiedWindows>,
    pub is_using_overage: Option<bool>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct RateLimitEvent {
    pub rate_limit_info: RateLimitInfo,
    #[serde(flatten)]
    pub metadata: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Background {
    Running(usize),
    Ended { summary: Option<String> },
}

impl Background {
    fn of(raw: &Value) -> Option<Background> {
        match raw["subtype"].as_str()? {
            "background_tasks_changed" => Some(Background::Running(raw["tasks"].as_array()?.len())),
            "task_notification" => Some(Background::Ended {
                summary: raw["summary"].as_str().map(str::to_owned),
            }),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum StreamMessage {
    Init(SessionInit),
    Replay { uuid: String },
    Assistant(Assistant),
    StreamEvent(StreamEvent),
    Result(TurnResult),
    RateLimit(RateLimitEvent),
    ApiRetry(ApiRetry),
    Background(Background),
    Unrecognized { kind: String, raw: Value },
}

impl StreamMessage {
    pub fn parse(raw: Value) -> Result<Self, ParseError> {
        let kind = raw
            .get("type")
            .and_then(Value::as_str)
            .ok_or(ParseError::MissingType)?
            .to_owned();
        match kind.as_str() {
            "system" => Self::system(raw),
            "user" => Self::user(raw),
            "result" => TurnResult::parse(raw).map(Self::Result),
            "assistant" => serde_json::from_value(raw)
                .map(Self::Assistant)
                .map_err(Into::into),
            "stream_event" => serde_json::from_value(raw)
                .map(Self::StreamEvent)
                .map_err(Into::into),
            "rate_limit_event" => serde_json::from_value(raw)
                .map(Self::RateLimit)
                .map_err(Into::into),
            _ => Ok(Self::Unrecognized { kind, raw }),
        }
    }

    fn system(raw: Value) -> Result<Self, ParseError> {
        if raw["subtype"] == "api_retry" {
            return Ok(match serde_json::from_value(raw.clone()) {
                Ok(retry) => Self::ApiRetry(retry),
                Err(_) => Self::Unrecognized {
                    kind: "system".to_owned(),
                    raw,
                },
            });
        }
        if let Some(background) = Background::of(&raw) {
            return Ok(Self::Background(background));
        }
        if raw["subtype"] != "init" {
            return Ok(Self::Unrecognized {
                kind: "system".to_owned(),
                raw,
            });
        }
        let init: SessionInit = serde_json::from_value(raw)?;
        if init.model.is_empty() {
            return Err(ParseError::EmptyModel);
        }
        Ok(Self::Init(init))
    }

    fn user(raw: Value) -> Result<Self, ParseError> {
        if raw["isReplay"] != true {
            return Ok(Self::Unrecognized {
                kind: "user".to_owned(),
                raw,
            });
        }
        let uuid = raw
            .get("uuid")
            .and_then(Value::as_str)
            .filter(|uuid| !uuid.is_empty())
            .ok_or(ParseError::MissingReplayUuid)?;
        Ok(Self::Replay {
            uuid: uuid.to_owned(),
        })
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct CanUseTool {
    pub tool_name: String,
    pub input: Value,
    pub tool_use_id: String,
    #[serde(default)]
    pub permission_suggestions: Vec<Value>,
    pub mcp_server: Option<McpServer>,
    #[serde(flatten)]
    pub details: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct McpServer {
    pub name: String,
    pub source: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct HookCallback {
    pub callback_id: String,
    pub input: Value,
    pub tool_use_id: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Elicitation {
    pub mcp_server_name: String,
    pub message: String,
    pub mode: Option<String>,
    pub url: Option<String>,
    pub elicitation_id: Option<String>,
    pub requested_schema: Option<Value>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ControlRequest {
    CanUseTool(CanUseTool),
    McpMessage { server_name: String, message: Value },
    HookCallback(HookCallback),
    Elicitation(Elicitation),
    Unsupported { subtype: String },
}

#[derive(Deserialize)]
struct McpMessageWire {
    server_name: String,
    message: Value,
}

impl ControlRequest {
    pub(crate) fn parse(raw: Value) -> Result<Self, ParseError> {
        let subtype = raw
            .get("subtype")
            .and_then(Value::as_str)
            .ok_or(ParseError::MissingSubtype)?;
        match subtype {
            "can_use_tool" => serde_json::from_value(raw)
                .map(Self::CanUseTool)
                .map_err(Into::into),
            "mcp_message" => serde_json::from_value(raw)
                .map(|wire: McpMessageWire| Self::McpMessage {
                    server_name: wire.server_name,
                    message: wire.message,
                })
                .map_err(Into::into),
            "hook_callback" => serde_json::from_value(raw)
                .map(Self::HookCallback)
                .map_err(Into::into),
            "elicitation" => serde_json::from_value(raw)
                .map(Self::Elicitation)
                .map_err(Into::into),
            _ => Ok(Self::Unsupported {
                subtype: subtype.to_owned(),
            }),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ParseError {
    #[error("Claude control request has no string request_id")]
    MissingRequestId,
    #[error("Claude session init has an empty model")]
    EmptyModel,
    #[error("Claude message has no string type")]
    MissingType,
    #[error("Claude control request has no string subtype")]
    MissingSubtype,
    #[error("Claude replay has no nonempty uuid")]
    MissingReplayUuid,
    #[error("cannot read Claude message: {0}")]
    Json(#[from] serde_json::Error),
}
