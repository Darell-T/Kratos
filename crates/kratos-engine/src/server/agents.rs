//! The routes that drive a thread's agent: its messages, its turn, its settings, and what it waits
//! on the user for. Each reaches the agent of the thread's own provider (see [`Agent`]); approvals
//! and questions reach the provider of their recorded thread.

use std::time::Duration;

use axum::body::Body;
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use kratos_protocol::{
    AnswerQuestion, ApprovalId, ContinuationId, DecideApproval, MessageId, QuestionId, QueueFull,
    SendMessage, ThreadSettings,
};
use uuid::Uuid;

use super::acting::RequestActor;
use super::json::read_json;
use super::threads::details;
use super::{ApiError, MessagePath, ServerState, ThreadPath, json_reply, path};
use crate::providers::claude::ClaudeProvider;
use crate::providers::{MAX_PENDING_MESSAGES, Sent};
use crate::scheduler::SchedulerHandle;

/// How long `GET /api/usage` waits for each provider's fresh read before it answers with what it
/// knows.
const USAGE_REFRESH_WAIT: Duration = Duration::from_secs(10);

/// `POST /api/threads/{id}/messages`: 201 with the queued message, 200 with the message the
/// client sent before under the same `messageId`, 409 when that id holds another message, or
/// 429 when the queue is full, which a client may retry with the same `messageId`.
///
/// The thread is checked before the body is read: a post to an unknown thread answers 404 without
/// reading or size-checking its body.
pub(super) async fn post_message(
    State(state): State<ServerState>,
    headers: HeaderMap,
    id: ThreadPath,
    body: Body,
) -> Result<Response, ApiError> {
    let thread_id = path(id)?;
    let target_thread = state.active_provider_thread(&thread_id).await?;
    let agent = state.agent_of(target_thread.thread.provider)?;
    let target = RequestActor::from_headers(&state, &headers)
        .await?
        .authorize_target_thread(target_thread)?;
    let SendMessage { message_id, input } = read_json(body).await?;
    let message_id = message_id.unwrap_or_else(|| MessageId::new(Uuid::new_v4().to_string()));
    Ok(sent_reply(agent.send(target, message_id, input).await?))
}

fn sent_reply(sent: Sent) -> Response {
    match sent {
        Sent::Queued(message) => json_reply(StatusCode::CREATED, &message),
        Sent::Existing(message) => json_reply(StatusCode::OK, &message),
        Sent::Full { pending } => json_reply(
            StatusCode::TOO_MANY_REQUESTS,
            &QueueFull {
                error: format!(
                    "The thread already holds {pending} messages; send again once one has run"
                ),
                queued: pending,
                limit: MAX_PENDING_MESSAGES,
            },
        ),
    }
}

/// `POST /api/threads/{id}/messages/{messageId}/steer`: 200 with the message, now being added to
/// the running turn.
pub(super) async fn steer(
    State(state): State<ServerState>,
    ids: MessagePath,
) -> Result<Response, ApiError> {
    let (thread_id, message_id) = path(ids)?;
    let message = state
        .agent(&thread_id)
        .await?
        .steer(thread_id, message_id)
        .await?;
    Ok(json_reply(StatusCode::OK, &message))
}

/// `DELETE /api/threads/{id}/messages/{messageId}`: 200 with the removed message.
pub(super) async fn remove_message(
    State(state): State<ServerState>,
    ids: MessagePath,
) -> Result<Response, ApiError> {
    let (thread_id, message_id) = path(ids)?;
    let message = state
        .agent(&thread_id)
        .await?
        .remove(thread_id, message_id)
        .await?;
    Ok(json_reply(StatusCode::OK, &message))
}

/// `POST /api/threads/{id}/messages/{messageId}/retry`: 200 with the message, queued again.
pub(super) async fn retry_message(
    State(state): State<ServerState>,
    ids: MessagePath,
) -> Result<Response, ApiError> {
    let (thread_id, message_id) = path(ids)?;
    let message = state
        .agent(&thread_id)
        .await?
        .retry(thread_id, message_id)
        .await?;
    Ok(json_reply(StatusCode::OK, &message))
}

/// `POST /api/threads/{id}/messages/{messageId}/discard`: 200 with the message, settled from
/// Codex's history and never sent again.
pub(super) async fn discard_message(
    State(state): State<ServerState>,
    ids: MessagePath,
) -> Result<Response, ApiError> {
    let (thread_id, message_id) = path(ids)?;
    let message = state
        .agent(&thread_id)
        .await?
        .discard(thread_id, message_id)
        .await?;
    Ok(json_reply(StatusCode::OK, &message))
}

/// `POST /api/threads/{id}/stop`: 200 with the thread's details once Codex accepted the stop. The
/// turn's end arrives as an event.
pub(super) async fn stop(
    State(state): State<ServerState>,
    headers: HeaderMap,
    id: ThreadPath,
) -> Result<Response, ApiError> {
    let thread_id = path(id)?;
    let actor = RequestActor::from_headers(&state, &headers).await?;
    let target_thread = state.provider_thread(&thread_id).await?;
    let target = actor.authorize_target_thread(target_thread)?;
    let agent = state.agent_of(target.provider())?;
    agent.stop(target).await?;
    details(&state, thread_id, None).await
}

/// `POST /api/threads/{id}/resume`: 200 with the thread's details.
pub(super) async fn resume(
    State(state): State<ServerState>,
    id: ThreadPath,
) -> Result<Response, ApiError> {
    let thread_id = path(id)?;
    state
        .agent(&thread_id)
        .await?
        .resume(thread_id.clone())
        .await?;
    details(&state, thread_id, None).await
}

/// `PUT /api/threads/{id}/settings`: 200 with the thread's details. The settings apply from the
/// next turn.
pub(super) async fn put_settings(
    State(state): State<ServerState>,
    id: ThreadPath,
    body: Body,
) -> Result<Response, ApiError> {
    let thread_id = path(id)?;
    let agent = state.agent(&thread_id).await?;
    let settings: ThreadSettings = read_json(body).await?;
    agent.set_settings(thread_id.clone(), settings).await?;
    details(&state, thread_id, None).await
}

/// `GET /api/threads/{id}/skills`: 200 with what the thread's agent reports for its folder. Codex
/// lists skills and says why slash commands are missing. Claude lists the slash commands its
/// session reports, which include its skills.
pub(super) async fn skills(
    State(state): State<ServerState>,
    id: ThreadPath,
) -> Result<Response, ApiError> {
    let thread_id = path(id)?;
    let skills = state.agent(&thread_id).await?.skills(thread_id).await?;
    Ok(json_reply(StatusCode::OK, &skills))
}

/// `POST /api/approvals/{id}`: 200 with the approval's outcome. The first decision is recorded and
/// reaches Codex; a later one gets that outcome back.
pub(super) async fn decide(
    State(state): State<ServerState>,
    headers: HeaderMap,
    id: Result<Path<ApprovalId>, PathRejection>,
    body: Body,
) -> Result<Response, ApiError> {
    let approval_id = path(id)?;
    let authorized = RequestActor::from_headers(&state, &headers)
        .await?
        .authorize_approval_decision(&state, approval_id)
        .await?;
    let agent = state.agent_of(authorized.provider())?;
    let DecideApproval { decision } = read_json(body).await?;
    let outcome = agent.decide(authorized, decision).await?;
    Ok(json_reply(StatusCode::OK, &outcome))
}

/// `POST /api/questions/{id}`: 200 with the question's outcome. As with approvals, the first answer
/// wins.
pub(super) async fn answer(
    State(state): State<ServerState>,
    headers: HeaderMap,
    id: Result<Path<QuestionId>, PathRejection>,
    body: Body,
) -> Result<Response, ApiError> {
    let question_id = path(id)?;
    let authorized = RequestActor::from_headers(&state, &headers)
        .await?
        .authorize_question_answer(&state, question_id)
        .await?;
    let agent = state.agent_of(authorized.provider())?;
    let AnswerQuestion { answers } = read_json(body).await?;
    let outcome = agent.answer(authorized, answers).await?;
    Ok(json_reply(StatusCode::OK, &outcome))
}

/// `POST /api/continuations/{id}/schedule`: checks the "continue when usage is back" box. 200 with
/// the continuation, now resuming on its own once usage is back.
pub(super) async fn schedule(
    State(state): State<ServerState>,
    id: Result<Path<ContinuationId>, PathRejection>,
) -> Result<Response, ApiError> {
    let continuation_id = path(id)?;
    let continuation = scheduler(&state)?.schedule(continuation_id).await?;
    Ok(json_reply(StatusCode::OK, &continuation))
}

pub(super) async fn unschedule(
    State(state): State<ServerState>,
    id: Result<Path<ContinuationId>, PathRejection>,
) -> Result<Response, ApiError> {
    let continuation_id = path(id)?;
    let continuation = scheduler(&state)?.unschedule(continuation_id).await?;
    Ok(json_reply(StatusCode::OK, &continuation))
}

fn scheduler(state: &ServerState) -> Result<&SchedulerHandle, ApiError> {
    state.scheduler.as_ref().ok_or_else(|| {
        ApiError::unavailable("Kratos cannot schedule continuations without Codex".to_owned())
    })
}

/// `GET /api/usage`: 200 with each account's usage, read fresh from Codex, and from Claude through
/// an open session, when they answer in time. Context use is a thread's, in its turn events,
/// never this report.
pub(super) async fn usage(State(state): State<ServerState>) -> Response {
    // A failed or slow read leaves the last snapshot, which says so in its allowance.
    let codex = async {
        if let Ok(codex) = state.codex() {
            let _ = tokio::time::timeout(USAGE_REFRESH_WAIT, codex.refresh_usage()).await;
        }
    };
    let claude = async {
        if let Ok(claude) = &state.providers.claude {
            let _ = tokio::time::timeout(USAGE_REFRESH_WAIT, claude.refresh_open_usage()).await;
        }
    };
    tokio::join!(codex, claude);
    json_reply(StatusCode::OK, &state.usage.report())
}

/// `GET /api/agents/claude/cli`: 200 with the installed Claude Code release and whether a newer
/// one is out, or 503 when Claude threads are unavailable.
pub(super) async fn claude_cli(State(state): State<ServerState>) -> Result<Response, ApiError> {
    let claude = claude(&state)?;
    Ok(json_reply(StatusCode::OK, &claude.cli_release().await))
}

/// `POST /api/agents/claude/cli/update`: closes every idle Claude session, runs Claude Code's own
/// updater, then 200 with the release now installed. 400 when another manager installed the CLI,
/// 409 while a Claude thread works or another update runs, and 503 when the updater fails. Kratos
/// never updates on its own: only the user calls this, and agents cannot reach a user route.
pub(super) async fn update_claude_cli(
    State(state): State<ServerState>,
) -> Result<Response, ApiError> {
    let claude = claude(&state)?;
    Ok(json_reply(StatusCode::OK, &claude.update_cli().await?))
}

fn claude(state: &ServerState) -> Result<&ClaudeProvider, ApiError> {
    state.providers.claude.as_ref().map_err(|missing| {
        ApiError::unavailable(format!("Claude threads are unavailable: {missing}"))
    })
}
