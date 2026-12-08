//! The files are modules of one test binary so that they share `running_engine` without an
//! `allow(dead_code)`: each file uses a different part of it.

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
mod mcp;
mod running_engine;
mod server;
mod startup;
mod thread_places;
