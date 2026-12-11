use serde::de::{Deserializer, Error};
use serde::{Deserialize, Serialize};

use crate::{AccessLimit, ContinuationId, Provider, RequiredText, ThreadId, Timestamp, TurnId};

string_id! {
    #[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
    MessageId
}

pub const MAX_MESSAGE_ID_CHARS: usize = 128;

impl<'de> Deserialize<'de> for MessageId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let id = String::deserialize(deserializer)?;
        if id.is_empty() || id.chars().count() > MAX_MESSAGE_ID_CHARS {
            return Err(D::Error::custom(format!(
                "must be 1 to {MAX_MESSAGE_ID_CHARS} characters"
            )));
        }
        Ok(MessageId(id))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum MessageInput {
    Text { text: RequiredText },
    Image { path: RequiredText },
    File { path: RequiredText },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "by", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum MessageOrigin {
    User,
    Continuation {
        continuation_id: ContinuationId,
    },
    Thread {
        thread_id: ThreadId,
        limit: AccessLimit,
    },
    Handoff {
        from: Provider,
    },
}

impl MessageOrigin {
    pub fn limit(&self) -> Option<AccessLimit> {
        match self {
            MessageOrigin::User
            | MessageOrigin::Continuation { .. }
            | MessageOrigin::Handoff { .. } => None,
            MessageOrigin::Thread { limit, .. } => Some(*limit),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "status",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum MessageStatus {
    Queued,
    Draft,
    Submitting,
    Accepted { turn_id: TurnId },
    Failed { error: String },
    Unknown { error: String },
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    pub id: MessageId,
    pub input: Vec<MessageInput>,
    #[serde(flatten)]
    pub origin: MessageOrigin,
    #[serde(flatten)]
    pub status: MessageStatus,
    pub queued_at: Timestamp,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct PostMessage {
    pub text: RequiredText,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", try_from = "SendMessageBody")]
pub struct SendMessage {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_id: Option<MessageId>,
    pub input: Vec<MessageInput>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SendMessageBody {
    #[serde(default)]
    message_id: Option<MessageId>,
    #[serde(default)]
    text: Option<RequiredText>,
    #[serde(default)]
    input: Option<Vec<MessageInput>>,
}

impl TryFrom<SendMessageBody> for SendMessage {
    type Error = &'static str;

    fn try_from(body: SendMessageBody) -> Result<SendMessage, &'static str> {
        let input = match (body.text, body.input) {
            (Some(text), None) => vec![MessageInput::Text { text }],
            (None, Some(input)) if !input.is_empty() => input,
            (None, Some(_)) => return Err("input: must not be empty"),
            (Some(_), Some(_)) => return Err("send either text or input, not both"),
            (None, None) => return Err("missing field `text` or `input`"),
        };
        Ok(SendMessage {
            message_id: body.message_id,
            input,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueFull {
    pub error: String,
    pub queued: usize,
    pub limit: usize,
}
