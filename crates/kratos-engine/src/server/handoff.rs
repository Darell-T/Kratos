use std::path::Path as FilePath;
use std::time::SystemTime;

use axum::body::Body;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use kratos_protocol::{
    HandOffThread, MessageId, Place, RequiredText, Seq, ThreadEventBody, ThreadId, ThreadSettings,
};
use kratos_store::ProviderThread;
use uuid::Uuid;

use super::json::read_json;
use super::threads::details;
use super::{ApiError, ServerState, ThreadPath, path};
use crate::handoff::{AgentWork, Patch, Scope, inside, packet};
use crate::providers::Agent;

pub(super) async fn hand_off(
    State(state): State<ServerState>,
    id: ThreadPath,
    body: Body,
) -> Result<Response, ApiError> {
    let thread_id = path(id)?;
    let HandOffThread { provider, model } = read_json(body).await?;
    let stored = state.active_provider_thread(&thread_id).await?;
    let destination = state.agent_of(provider)?;
    destination
        .check_settings(ThreadSettings {
            model: model.clone(),
            ..stored.settings.clone()
        })
        .await?;
    let source = state.providers.agent(stored.thread.provider).ok();
    refuse_while_running(source.as_ref(), &thread_id).await?;
    let text = handoff_text(&state, &stored).await?;
    let message = state
        .hub
        .write(thread_id.clone(), move |write| {
            let message_id = MessageId::new(Uuid::new_v4().to_string());
            write.hand_off(provider, model, &message_id, text)
        })
        .await?
        .value;
    close(source.as_ref(), &thread_id).await?;
    destination
        .send_as(thread_id.clone(), message.id, message.input, message.origin)
        .await?;
    details(&state, thread_id, None).await
}

async fn refuse_while_running(
    source: Option<&Agent<'_>>,
    thread_id: &ThreadId,
) -> Result<(), ApiError> {
    match source {
        Some(source) => Ok(source.refuse_while_running(thread_id.clone()).await?),
        None => Ok(()),
    }
}

async fn close(source: Option<&Agent<'_>>, thread_id: &ThreadId) -> Result<(), ApiError> {
    match source {
        Some(source) => Ok(source.close_thread(thread_id.clone()).await?),
        None => Ok(()),
    }
}

async fn handoff_text(
    state: &ServerState,
    stored: &ProviderThread,
) -> Result<RequiredText, ApiError> {
    let thread_id = stored.thread.id.clone();
    let events = state
        .store
        .call(move |store| store.events_after(&thread_id, Seq::BEFORE_FIRST, usize::MAX))
        .await?;
    let folder = FilePath::new(&stored.folder);
    let (diff, scope) = match &stored.place {
        Place::Worktree(worktree) => (
            state.worktrees.diff(folder, worktree.base.as_deref()).await,
            Scope::WholeFolder,
        ),
        Place::ProjectFolder => {
            let work = AgentWork::read(&stored.folder, &events);
            let did = |file: &FilePath| {
                inside(&stored.folder, &file.to_string_lossy())
                    .is_some_and(|relative| work.did(&relative, changed_at(file)))
            };
            (
                state.worktrees.diff_of(folder, did).await,
                Scope::AgentEdits,
            )
        }
    };
    let diff = diff.ok();
    let patch = diff.as_ref().map_or(
        Patch {
            text: "",
            truncated: false,
            scope,
        },
        |diff| Patch {
            text: &diff.patch,
            truncated: diff.truncated,
            scope,
        },
    );
    let bodies: Vec<ThreadEventBody> = events.into_iter().map(|event| event.event).collect();
    let text = packet(&bodies, &patch, stored.thread.provider);
    RequiredText::new(&text).ok_or_else(|| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Kratos built an empty handoff message",
        )
    })
}

fn changed_at(file: &FilePath) -> Option<SystemTime> {
    file.ancestors()
        .find_map(|path| std::fs::symlink_metadata(path).ok())
        .and_then(|meta| meta.modified().ok())
}
