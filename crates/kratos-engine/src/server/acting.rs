//! Only Full access permits thread tools to act across workspaces. All threads may read across workspaces.

use std::io;

use axum::extract::Request;
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use kratos_protocol::{
    ACTING_THREAD_HEADER, AccessLimit, ApprovalId, MessageOrigin, Place, PlaceRequest, Provider,
    QuestionId, RequiredText, ThreadId, ThreadSettings, WorkspaceId,
};
use kratos_store::{ProviderThread, StoreError};

use super::{ApiError, ServerState};

/// Answers 403 to a request that names a thread, whatever the header holds, before the route runs.
pub(super) async fn refuse_agents(request: Request, next: Next) -> Response {
    if request.headers().contains_key(ACTING_THREAD_HEADER) {
        return forbidden("Kratos's tools cannot call this route. Only the user can.")
            .into_response();
    }
    next.run(request).await
}

#[derive(Debug)]
pub(super) enum RequestActor {
    User,
    Thread(ActingThread),
}

#[derive(Debug)]
pub(super) struct ActingThread {
    thread_id: ThreadId,
    workspace_id: WorkspaceId,
    place: Place,
    access: AccessLimit,
}

/// A new thread in a workspace its creator may act in, with no more permission than its creator.
/// Where it works is checked when the place is read.
#[derive(Debug)]
pub(super) struct AuthorizedThreadCreation {
    creator: RequestActor,
    workspace_id: WorkspaceId,
    requested_place: Option<PlaceRequest>,
}

impl AuthorizedThreadCreation {
    pub(super) fn into_place(self) -> Result<PlaceRequest, ApiError> {
        match self.creator {
            RequestActor::User => Ok(self.requested_place.unwrap_or_default()),
            RequestActor::Thread(acting) => {
                acting.resolve_creation_place(&self.workspace_id, self.requested_place)
            }
        }
    }
}

#[derive(Debug)]
pub(super) struct AuthorizedTargetThread {
    thread_id: ThreadId,
    provider: Provider,
    origin: MessageOrigin,
}

impl AuthorizedTargetThread {
    pub(super) fn provider(&self) -> Provider {
        self.provider
    }

    pub(super) fn into_thread_id(self) -> ThreadId {
        self.thread_id
    }

    pub(super) fn into_message_target(self) -> (ThreadId, MessageOrigin) {
        (self.thread_id, self.origin)
    }
}

#[derive(Debug)]
pub(super) struct AuthorizedApprovalDecision {
    approval_id: ApprovalId,
    provider: Provider,
}

impl AuthorizedApprovalDecision {
    pub(super) fn provider(&self) -> Provider {
        self.provider
    }

    pub(super) fn into_approval_id(self) -> ApprovalId {
        self.approval_id
    }
}

#[derive(Debug)]
pub(super) struct AuthorizedQuestionAnswer {
    question_id: QuestionId,
    provider: Provider,
    access_limit: Option<AccessLimit>,
}

impl AuthorizedQuestionAnswer {
    pub(super) fn provider(&self) -> Provider {
        self.provider
    }

    pub(super) fn into_question_and_access_limit(self) -> (QuestionId, Option<AccessLimit>) {
        (self.question_id, self.access_limit)
    }
}

impl RequestActor {
    pub(super) async fn from_headers(
        state: &ServerState,
        headers: &HeaderMap,
    ) -> Result<RequestActor, ApiError> {
        let Some(thread_id) = parse_acting_thread_header(headers)? else {
            return Ok(RequestActor::User);
        };
        let thread = state
            .store
            .call(move |store| store.provider_thread(&thread_id))
            .await
            .map_err(|error| match error {
                StoreError::UnknownThread(_) => {
                    ApiError::bad_request("Kratos-Thread: no such thread")
                }
                error => error.into(),
            })?;
        // Refuse archived threads before querying the provider so they are never reloaded into
        // the provider's in-memory thread cache.
        if thread.lifecycle.is_archived() {
            return Err(StoreError::ThreadArchived(thread.thread.id).into());
        }
        let access = state
            .agent_of(thread.thread.provider)?
            .access(thread.thread.id.clone())
            .await?;
        Ok(RequestActor::Thread(ActingThread {
            thread_id: thread.thread.id,
            workspace_id: thread.thread.workspace_id,
            place: thread.place,
            access,
        }))
    }

    pub(super) fn access_when_reading_itself(&self, thread_id: &ThreadId) -> Option<AccessLimit> {
        match self {
            RequestActor::User => None,
            RequestActor::Thread(acting) if acting.thread_id == *thread_id => Some(acting.access),
            RequestActor::Thread(_) => None,
        }
    }

    pub(super) fn authorize_thread_creation(
        self,
        workspace_id: &WorkspaceId,
        settings: &ThreadSettings,
        requested_place: Option<PlaceRequest>,
    ) -> Result<AuthorizedThreadCreation, ApiError> {
        if let RequestActor::Thread(acting) = &self {
            acting.require_workspace_access(workspace_id)?;
            acting.require_creation_access(settings)?;
        }
        Ok(AuthorizedThreadCreation {
            creator: self,
            workspace_id: workspace_id.clone(),
            requested_place,
        })
    }

    pub(super) fn authorize_target_thread(
        self,
        target_thread: ProviderThread,
    ) -> Result<AuthorizedTargetThread, ApiError> {
        let origin = match self {
            RequestActor::User => MessageOrigin::User,
            RequestActor::Thread(acting) => {
                acting.require_other_thread(&target_thread.thread.id)?;
                acting.require_workspace_access(&target_thread.thread.workspace_id)?;
                acting.message_origin()
            }
        };
        if target_thread.lifecycle.is_archived() {
            return Err(StoreError::ThreadArchived(target_thread.thread.id).into());
        }
        Ok(AuthorizedTargetThread {
            thread_id: target_thread.thread.id,
            provider: target_thread.thread.provider,
            origin,
        })
    }

    pub(super) async fn authorize_approval_decision(
        self,
        state: &ServerState,
        approval_id: ApprovalId,
    ) -> Result<AuthorizedApprovalDecision, ApiError> {
        if let RequestActor::Thread(acting) = &self {
            acting.require_full_access_for_approval()?;
        }
        let lookup = approval_id.clone();
        let stored = state
            .store
            .call(move |store| store.approval(&lookup))
            .await?
            .ok_or_else(|| StoreError::UnknownApproval(approval_id.clone()))?;
        if let RequestActor::Thread(acting) = &self {
            acting.require_other_thread(&stored.thread_id)?;
        }
        let target_thread = state.active_provider_thread(&stored.thread_id).await?;
        Ok(AuthorizedApprovalDecision {
            approval_id,
            provider: target_thread.thread.provider,
        })
    }

    pub(super) async fn authorize_question_answer(
        self,
        state: &ServerState,
        question_id: QuestionId,
    ) -> Result<AuthorizedQuestionAnswer, ApiError> {
        let lookup = question_id.clone();
        let stored = state
            .store
            .call(move |store| store.question(&lookup))
            .await?
            .ok_or_else(|| StoreError::UnknownQuestion(question_id.clone()))?;
        let access_limit = match &self {
            RequestActor::User => None,
            RequestActor::Thread(acting) => Some(acting.access),
        };
        let target_thread = state.provider_thread(&stored.thread_id).await?;
        let target = self.authorize_target_thread(target_thread)?;
        Ok(AuthorizedQuestionAnswer {
            question_id,
            provider: target.provider(),
            access_limit,
        })
    }
}

impl ActingThread {
    fn require_other_thread(&self, target_thread_id: &ThreadId) -> Result<(), ApiError> {
        if self.thread_id == *target_thread_id {
            return Err(forbidden(
                "That is your own thread. Kratos's tools act on other threads.",
            ));
        }
        Ok(())
    }

    fn require_workspace_access(&self, workspace_id: &WorkspaceId) -> Result<(), ApiError> {
        if self.access != AccessLimit::FULL && self.workspace_id != *workspace_id {
            return Err(forbidden(
                "Below Full access, Kratos's tools act only on threads in your own workspace. Ask the user to act in another one.",
            ));
        }
        Ok(())
    }

    fn require_creation_access(&self, settings: &ThreadSettings) -> Result<(), ApiError> {
        if !self.access.covers(settings.access()) {
            return Err(forbidden(
                "A thread cannot create a thread with more permission than its own.",
            ));
        }
        Ok(())
    }

    /// Below Full access, a thread created in the same workspace must run in the caller's own
    /// place so a worktree agent cannot reach the main checkout or have Kratos create branches.
    fn resolve_creation_place(
        &self,
        workspace_id: &WorkspaceId,
        requested_place: Option<PlaceRequest>,
    ) -> Result<PlaceRequest, ApiError> {
        if self.workspace_id != *workspace_id {
            return Ok(requested_place.unwrap_or_default());
        }
        let own_place = self.own_place()?;
        match requested_place {
            None => Ok(own_place),
            Some(requested) if requested == own_place || self.access == AccessLimit::FULL => {
                Ok(requested)
            }
            Some(_) => Err(forbidden(
                "Below Full access, a thread Kratos's tools start works where your own thread works. Ask the user to start it elsewhere.",
            )),
        }
    }

    fn own_place(&self) -> Result<PlaceRequest, ApiError> {
        match &self.place {
            Place::ProjectFolder => Ok(PlaceRequest::ProjectFolder),
            Place::Worktree(worktree) => {
                let path = RequiredText::new(&worktree.path).ok_or_else(|| {
                    ApiError::internal(&io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!(
                            "stored worktree path for thread {} is blank",
                            self.thread_id
                        ),
                    ))
                })?;
                Ok(PlaceRequest::ExistingWorktree { path })
            }
        }
    }

    /// Below Full access, approving another thread's request would let a restricted thread grant
    /// what its own permission has to ask the user about.
    fn require_full_access_for_approval(&self) -> Result<(), ApiError> {
        if self.access != AccessLimit::FULL {
            return Err(forbidden(
                "Only a Full access thread may decide another thread's approval. Ask the user instead.",
            ));
        }
        Ok(())
    }

    fn message_origin(&self) -> MessageOrigin {
        MessageOrigin::Thread {
            thread_id: self.thread_id.clone(),
            limit: self.access,
        }
    }
}

fn parse_acting_thread_header(headers: &HeaderMap) -> Result<Option<ThreadId>, ApiError> {
    let Some(value) = headers.get(ACTING_THREAD_HEADER) else {
        return Ok(None);
    };
    let thread_id = value
        .to_str()
        .ok()
        .filter(|id| !id.is_empty())
        .map(|id| ThreadId::new(id.to_owned()))
        .ok_or_else(|| ApiError::bad_request("Kratos-Thread: not a thread id"))?;
    Ok(Some(thread_id))
}

fn forbidden(message: &str) -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, message)
}

#[cfg(test)]
mod tests {
    use kratos_protocol::{
        Ownership, Permission, Place, PlaceRequest, Thread, ThreadId, ThreadSettings, Timestamp,
        WorkspaceId, Worktree, WorktreeId,
    };
    use kratos_store::{ActiveThreadState, ThreadLifecycle};

    use super::*;

    fn acting_thread(
        workspace: &str,
        place: Place,
        permission: Permission,
        plan_mode: bool,
    ) -> ActingThread {
        ActingThread {
            thread_id: ThreadId::new("thread-a".to_owned()),
            workspace_id: WorkspaceId::new(workspace.to_owned()),
            place,
            access: AccessLimit {
                permission,
                plan_mode,
            },
        }
    }

    fn provider_thread(id: &str, workspace: &str, lifecycle: ThreadLifecycle) -> ProviderThread {
        let now = Timestamp::now().unwrap();
        ProviderThread {
            thread: Thread {
                id: ThreadId::new(id.to_owned()),
                workspace_id: WorkspaceId::new(workspace.to_owned()),
                title: "test".to_owned(),
                provider: Provider::Codex,
                created_at: now.clone(),
                updated_at: now,
            },
            folder: "/tmp/repo".to_owned(),
            place: Place::ProjectFolder,
            lifecycle,
            settings: ThreadSettings::default(),
            native_id: None,
        }
    }

    #[test]
    fn thread_creation_refuses_another_workspace_below_full_access() {
        let acting = acting_thread(
            "workspace-a",
            Place::ProjectFolder,
            Permission::AskMe,
            false,
        );
        let other = WorkspaceId::new("workspace-b".to_owned());

        let authorized = RequestActor::Thread(acting).authorize_thread_creation(
            &other,
            &ThreadSettings::default(),
            Some(PlaceRequest::NewWorktree),
        );
        assert_eq!(
            authorized
                .expect_err(
                    "authorize_thread_creation must refuse cross-workspace below Full access"
                )
                .status,
            StatusCode::FORBIDDEN
        );
    }

    #[test]
    fn blank_stored_worktree_path_returns_internal_error_instead_of_panicking() {
        let acting = acting_thread(
            "workspace-a",
            Place::Worktree(Worktree {
                id: WorktreeId::new("wt-1".to_owned()),
                path: "   ".to_owned(),
                branch: None,
                base: None,
                ownership: Ownership::CreatedByKratos,
            }),
            Permission::AskMe,
            false,
        );

        let result = RequestActor::Thread(acting)
            .authorize_thread_creation(
                &WorkspaceId::new("workspace-a".to_owned()),
                &ThreadSettings::default(),
                None,
            )
            .and_then(AuthorizedThreadCreation::into_place);
        assert_eq!(
            result
                .expect_err("blank stored worktree path must return 500, not panic")
                .status,
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }

    #[test]
    fn authorize_target_thread_checks_self_workspace_and_archived() {
        let active = || ThreadLifecycle::Active(ActiveThreadState::default());

        let self_refused = RequestActor::Thread(acting_thread(
            "workspace-a",
            Place::ProjectFolder,
            Permission::FullAccess,
            false,
        ))
        .authorize_target_thread(provider_thread("thread-a", "workspace-a", active()));
        assert_eq!(
            self_refused.expect_err("self target").status,
            StatusCode::FORBIDDEN
        );

        let cross_workspace = RequestActor::Thread(acting_thread(
            "workspace-a",
            Place::ProjectFolder,
            Permission::ApproveForMe,
            false,
        ))
        .authorize_target_thread(provider_thread("thread-b", "workspace-b", active()));
        assert_eq!(
            cross_workspace.expect_err("cross workspace").status,
            StatusCode::FORBIDDEN
        );

        let archived_target = RequestActor::User.authorize_target_thread(provider_thread(
            "thread-b",
            "workspace-a",
            ThreadLifecycle::Archived {
                archived_at: Timestamp::now().unwrap(),
            },
        ));
        assert_eq!(
            archived_target.expect_err("archived target").status,
            StatusCode::CONFLICT
        );

        let allowed = RequestActor::Thread(acting_thread(
            "workspace-a",
            Place::ProjectFolder,
            Permission::ApproveForMe,
            false,
        ))
        .authorize_target_thread(provider_thread("thread-b", "workspace-a", active()))
        .expect("same-workspace peer is authorized");
        assert_eq!(
            allowed.into_message_target(),
            (
                ThreadId::new("thread-b".to_owned()),
                MessageOrigin::Thread {
                    thread_id: ThreadId::new("thread-a".to_owned()),
                    limit: AccessLimit {
                        permission: Permission::ApproveForMe,
                        plan_mode: false,
                    },
                },
            )
        );
    }
}
