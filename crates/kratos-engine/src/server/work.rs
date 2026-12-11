use std::path::Path as FilePath;

use axum::body::Body;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use kratos_protocol::{CommitThread, Committed, CreatePullRequest, Place, PullRequest};
use kratos_store::ProviderThread;

use super::json::read_json;
use super::{ApiError, ServerState, ThreadPath, json_reply, path};
use crate::worktrees::check_still_there;

pub(super) async fn diff(
    State(state): State<ServerState>,
    id: ThreadPath,
) -> Result<Response, ApiError> {
    let thread = thread(&state, id).await?;
    let base = match &thread.place {
        Place::Worktree(worktree) => worktree.base.as_deref(),
        Place::ProjectFolder => None,
    };
    let diff = state
        .worktrees
        .diff(FilePath::new(&thread.folder), base, &[".".to_owned()])
        .await?;
    Ok(json_reply(StatusCode::OK, &diff))
}

pub(super) async fn commit(
    State(state): State<ServerState>,
    id: ThreadPath,
    body: Body,
) -> Result<Response, ApiError> {
    let thread = thread(&state, id).await?;
    let CommitThread { message } = read_json(body).await?;
    let commit = state
        .worktrees
        .commit(&state.store, &thread, message.as_str())
        .await?;
    Ok(json_reply(StatusCode::CREATED, &Committed { commit }))
}

pub(super) async fn pull_request(
    State(state): State<ServerState>,
    id: ThreadPath,
    body: Body,
) -> Result<Response, ApiError> {
    let thread = thread(&state, id).await?;
    let CreatePullRequest { title, body } = read_json(body).await?;
    let url = state
        .worktrees
        .pull_request(&thread, title.as_str(), &body)
        .await?;
    Ok(json_reply(StatusCode::CREATED, &PullRequest { url }))
}

async fn thread(state: &ServerState, id: ThreadPath) -> Result<ProviderThread, ApiError> {
    let thread_id = path(id)?;
    let thread = state
        .store
        .call(move |store| store.provider_thread(&thread_id))
        .await?;
    check_still_there(&state.store, &thread.place).await?;
    Ok(thread)
}
