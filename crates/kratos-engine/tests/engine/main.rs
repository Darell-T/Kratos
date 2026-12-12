#![expect(
    clippy::unreachable,
    reason = "test code may stop with unreachable! on a variant it already ruled out"
)]

mod agents;
mod archive;
mod caller_errors;
mod claude_threads;
mod codex_process;
mod continuations;
mod data_directory;
mod event_stream;
mod finished_work;
mod handoff;
mod mcp;
mod running_engine;
mod server;
mod startup;
mod thread_places;
