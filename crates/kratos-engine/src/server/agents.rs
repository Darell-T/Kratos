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

const USAGE_REFRESH_WAIT: Duration = Duration::from_secs(10);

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

pub(super) async fn skills(
    State(state): State<ServerState>,
    id: ThreadPath,
) -> Result<Response, ApiError> {
    let thread_id = path(id)?;
    let skills = state.agent(&thread_id).await?.skills(thread_id).await?;
    Ok(json_reply(StatusCode::OK, &skills))
}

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

pub(super) async fn usage(State(state): State<ServerState>) -> Response {
    let codex = async {
        if let Ok(codex) = state.codex() {
            let _ = tokio::time::timeout(USAGE_REFRESH_WAIT, codex.refresh_usage()).await;
        }
    };
    let claude = async {
        if let Ok(claude) = &state.providers.claude {
            let _ = tokio::time::timeout(USAGE_REFRESH_WAIT, claude.refresh_account_usage()).await;
        }
    };
    tokio::join!(codex, claude);
    json_reply(StatusCode::OK, &state.usage.report())
}

pub(super) async fn claude_cli(State(state): State<ServerState>) -> Result<Response, ApiError> {
    let claude = claude(&state)?;
    Ok(json_reply(StatusCode::OK, &claude.cli_release().await))
}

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
