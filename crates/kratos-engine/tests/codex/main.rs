#![expect(
    clippy::unreachable,
    reason = "test code may stop with unreachable! on a variant it already ruled out"
)]

mod approvals;
mod commands;
#[path = "../common/mod.rs"]
mod common;
mod events;
mod guards;
mod harness;
mod queue;
mod recovery;
#[cfg(windows)]
mod sandbox;
mod settings;
mod usage;
mod work;
