pub mod decisions;
pub mod diff;
pub mod evidence;
pub mod facts;
pub mod fold;
pub mod members;
pub mod naming;
pub mod next_step;
pub mod paths;
pub mod permissions;
pub mod prompts;
pub mod reports;
pub mod security_triggers;
pub mod task_plan;
pub mod view;

mod probes;
mod rounds;
mod turns;
mod user_messages;

pub(crate) fn is_blank(text: &str) -> bool {
    text.trim_matches(kratos_protocol::is_javascript_whitespace)
        .is_empty()
}
