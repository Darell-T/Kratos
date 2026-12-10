#![expect(
    clippy::unreachable,
    reason = "test code may stop with unreachable! on a variant it already ruled out"
)]

mod observe;
mod replay;
mod support;
mod typescript;

mod cancellation;
mod disputes;
mod evidence_rules;
mod handoff;
mod lane_logs;
mod permissions;
mod plan_changes;
mod planning;
mod probes;
mod prompts;
mod questions;
mod reference_logs;
mod report_formats;
mod review_depth;
mod review_loop;
mod role_changes;
mod security_triggers;
mod usage_limits;
mod user_messages;
