use kratos_claude_client::{Assistant, Initialized, SessionId, StreamEvent};
use kratos_protocol::{
    AgentItem, Message, MessageId, MessageInput, SlashCommand, ThreadId, TurnId,
};
use serde_json::{Value, json};
use uuid::Uuid;

const MESSAGE_NAMESPACE: Uuid = Uuid::from_u128(0x6b72_6174_6f73_4d73_6749_6400_0000_0001);

const SESSION_NAMESPACE: Uuid = Uuid::from_u128(0x6b72_6174_6f73_5365_7373_696f_6e00_0001);

pub(super) fn new_session(thread_id: &ThreadId, ended_sessions: u32) -> SessionId {
    let name = match ended_sessions {
        0 => thread_id.as_str().to_owned(),
        ended => format!("{}#{ended}", thread_id.as_str()),
    };
    SessionId::from(Uuid::new_v5(&SESSION_NAMESPACE, name.as_bytes()))
}

pub fn native_id(message_id: &MessageId) -> Uuid {
    Uuid::parse_str(message_id.as_str())
        .unwrap_or_else(|_| Uuid::new_v5(&MESSAGE_NAMESPACE, message_id.as_str().as_bytes()))
}

pub(super) fn turn_of(message_id: &MessageId) -> TurnId {
    TurnId::new(message_id.as_str().to_owned())
}

pub(super) fn user_content(message: &Message) -> Value {
    let label = crate::providers::sender_label(&message.origin)
        .map(|text| json!({ "type": "text", "text": text }));
    let parts = message.input.iter().map(|part| {
        let text = match part {
            MessageInput::Text { text } => text.as_str().to_owned(),
            MessageInput::Image { path } => format!("Attached image: {}", path.as_str()),
            MessageInput::File { path } => format!("Attached file: {}", path.as_str()),
        };
        json!({ "type": "text", "text": text })
    });
    Value::Array(label.into_iter().chain(parts).collect())
}

pub(super) fn assistant_items(assistant: &Assistant) -> Vec<AgentItem> {
    let message = &assistant.message;
    let message_id = message["id"].as_str().unwrap_or(&assistant.uuid);
    let Some(blocks) = message["content"].as_array() else {
        return Vec::new();
    };
    let mut replies = 0;
    let mut items = Vec::new();
    for (index, block) in blocks.iter().enumerate() {
        match block["type"].as_str() {
            Some("text") => {
                let id = reply_id(message_id, replies);
                replies += 1;
                let text = block["text"].as_str().unwrap_or_default().to_owned();
                items.push(AgentItem::Message { id, text });
            }
            Some("tool_use") => items.push(AgentItem::Other {
                id: block["id"]
                    .as_str()
                    .map_or_else(|| format!("{message_id}:{index}"), str::to_owned),
                provider_type: format!("tool_use:{}", block["name"].as_str().unwrap_or("unknown")),
            }),
            _ => {}
        }
    }
    items
}

fn reply_id(message_id: &str, nth: usize) -> String {
    if nth == 0 {
        message_id.to_owned()
    } else {
        format!("{message_id}:{nth}")
    }
}

pub(super) fn reply_delta(stream: &StreamEvent) -> Option<(String, String)> {
    let event = &stream.event;
    if event["type"] != "content_block_delta" || event["delta"]["type"] != "text_delta" {
        return None;
    }
    let message_id = stream.metadata.get("api_message_id")?.as_str()?;
    Some((
        reply_id(message_id, 0),
        event["delta"]["text"].as_str()?.to_owned(),
    ))
}

pub(super) fn slash_commands(commands: &[kratos_claude_client::SlashCommand]) -> Vec<SlashCommand> {
    commands
        .iter()
        .map(|command| SlashCommand {
            name: command.name.clone(),
            description: command.description.clone(),
            argument_hint: command.argument_hint.clone(),
            aliases: command.aliases.clone(),
            builtin: command.builtin,
        })
        .collect()
}

pub(super) fn plan(initialized: &Initialized) -> Option<String> {
    initialized
        .account
        .as_ref()
        .and_then(|account| account.subscription_type.clone())
}

#[cfg(test)]
mod tests {
    use kratos_protocol::{MessageOrigin, MessageStatus, RequiredText, Timestamp};

    use super::*;

    fn id(text: &str) -> MessageId {
        MessageId::new(text.to_owned())
    }

    #[test]
    fn a_message_id_maps_to_one_uuid_each_time_and_a_uuid_id_maps_to_itself() {
        let uuid = "00000000-0000-4000-8000-00000000000a";
        assert_eq!(native_id(&id(uuid)).to_string(), uuid);
        assert_eq!(native_id(&id("not a uuid")), native_id(&id("not a uuid")));
        assert_ne!(native_id(&id("one")), native_id(&id("two")));
    }

    #[test]
    fn attachments_reach_claude_as_text_naming_their_path() {
        let text = |text: &str| RequiredText::new(text).unwrap();
        let message = Message {
            id: id("m-1"),
            input: vec![
                MessageInput::Text { text: text("look") },
                MessageInput::Image {
                    path: text("/p/a.png"),
                },
                MessageInput::File {
                    path: text("/p/b.rs"),
                },
            ],
            origin: MessageOrigin::User,
            status: MessageStatus::Queued,
            queued_at: Timestamp::now().unwrap(),
        };
        let content = user_content(&message);
        assert_eq!(
            content,
            json!([
                { "type": "text", "text": "look" },
                { "type": "text", "text": "Attached image: /p/a.png" },
                { "type": "text", "text": "Attached file: /p/b.rs" },
            ])
        );
    }
}
