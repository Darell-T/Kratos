//! Codex requests that wait on the user, approvals and questions, from their arrival to the answer
//! Codex gets. Kratos keeps them by its own ids.
//!
//! Codex's request ids last only as long as its process, so they never leave the actor. Dropping an
//! entry drops its `IncomingRequest`, which answers Codex if it still waits.

use std::collections::{BTreeMap, HashMap};

use kratos_codex_client::{IncomingRequest, RequestId, ServerRequest, ServerResponse, types};
use kratos_protocol::{
    AccessLimit, Approval, ApprovalDecision, ApprovalId, ApprovalOutcome, ApprovalRequest,
    QuestionId, QuestionOutcome, ThreadId, TurnId,
};
use kratos_store::{Settle, StoreError, ThreadWrite};
use uuid::Uuid;

use super::actor::Actor;
use super::policy::{self, CommandRequest, Verdict};
use super::servers::ServerKey;
use super::{ProviderError, wire};

/// An approval Codex waits on, with what its answer is built from.
pub(super) struct WaitingApproval {
    request: IncomingRequest,
    answer: ApprovalAnswer,
}

pub(super) enum ApprovalAnswer {
    Command,
    FileChange,
    /// The permissions granted, from what was asked.
    Permissions(types::RequestPermissionProfile),
}

impl ApprovalAnswer {
    pub(super) fn response(&self, decision: ApprovalDecision) -> ServerResponse {
        match self {
            ApprovalAnswer::Command => {
                ServerResponse::CommandApproval(wire::command_decision(decision))
            }
            ApprovalAnswer::FileChange => {
                ServerResponse::FileChangeApproval(wire::file_change_decision(decision))
            }
            ApprovalAnswer::Permissions(requested) => {
                ServerResponse::Permissions(wire::permissions_decision(decision, requested))
            }
        }
    }
}

/// Requests that wait on the user, by Kratos's ids. The store holds each one unsettled for as long
/// as it is here.
#[derive(Default)]
pub(super) struct WaitingRequests {
    approvals: HashMap<ApprovalId, WaitingApproval>,
    questions: HashMap<QuestionId, IncomingRequest>,
}

/// The requests a closing step settles in the records.
#[derive(Default)]
pub(super) struct Closed {
    pub approvals: Vec<ApprovalId>,
    pub questions: Vec<QuestionId>,
}

impl WaitingRequests {
    pub(super) fn is_empty(&self) -> bool {
        self.approvals.is_empty() && self.questions.is_empty()
    }

    /// The ids of every request here, for the write that closes them.
    pub(super) fn ids(&self) -> Closed {
        Closed {
            approvals: self.approvals.keys().cloned().collect(),
            questions: self.questions.keys().cloned().collect(),
        }
    }

    pub(super) fn append(&mut self, other: WaitingRequests) {
        self.approvals.extend(other.approvals);
        self.questions.extend(other.questions);
    }

    /// Removes the request Codex numbered `codex_id`, adding its id to `closed`.
    fn withdraw(&mut self, codex_id: &RequestId, closed: &mut Closed) {
        self.approvals.retain(|id, waiting| {
            let withdrawn = &waiting.request.id == codex_id;
            if withdrawn {
                closed.approvals.push(id.clone());
            }
            !withdrawn
        });
        self.questions.retain(|id, request| {
            let withdrawn = &request.id == codex_id;
            if withdrawn {
                closed.questions.push(id.clone());
            }
            !withdrawn
        });
    }
}

impl Actor {
    /// Codex no longer needs an answer: the request closes, and an answer sent later is dropped.
    /// Each server numbers its own requests, so the thread of the server that withdrew it picks the
    /// request among those of the same number.
    pub(super) async fn withdraw(&mut self, key: &ServerKey, codex_id: &RequestId) {
        let ServerKey::Thread(thread_id) = key else {
            return;
        };
        let Some(thread) = self.threads.get_mut(thread_id) else {
            return;
        };
        let mut closed = Closed::default();
        for requests in thread.waiting_requests_mut() {
            requests.withdraw(codex_id, &mut closed);
        }
        if closed.approvals.is_empty() && closed.questions.is_empty() {
            return;
        }
        let _ = self
            .write(thread_id, move |write| {
                settle_closed(write, &closed, "Codex no longer needs an answer")
            })
            .await;
    }

    pub(super) async fn on_request(&mut self, key: &ServerKey, request: IncomingRequest) {
        let Some(thread_id) = self.thread_of(key, request.request.thread_id()) else {
            // A thread Kratos does not run cannot be granted anything.
            refuse(request);
            return;
        };
        match &request.request {
            ServerRequest::CommandApproval(params) => {
                let access = wire::command_access(params);
                let verdict = {
                    let thread = &self.threads[&thread_id];
                    let ask = CommandRequest {
                        command: params.command.as_deref(),
                        reason: params.reason.as_deref(),
                        wants_more_permissions: !access.paths.is_empty(),
                        wants_network: access.network.is_some(),
                    };
                    policy::decide_command(thread.turn_settings(), &ask, self.settings.platform)
                };
                let shown = ApprovalRequest::Command {
                    command: params.command.clone().unwrap_or_default(),
                    cwd: params.cwd.as_ref().map(|cwd| cwd.0.clone()),
                    reason: params.reason.clone(),
                    access,
                };
                let turn_id = TurnId::new(params.turn_id.clone());
                self.settle_or_ask(
                    thread_id,
                    turn_id,
                    request,
                    verdict,
                    shown,
                    ApprovalAnswer::Command,
                )
                .await;
            }
            ServerRequest::FileChangeApproval(params) => {
                let thread = &self.threads[&thread_id];
                let changes = thread
                    .attached()
                    .and_then(|attached| attached.file_items.get(&params.item_id))
                    .cloned();
                let verdict = policy::decide_patch(
                    thread.turn_settings(),
                    changes.as_deref(),
                    params.grant_root.is_some(),
                    std::path::Path::new(&thread.folder),
                    &self.settings.protected,
                );
                let shown = ApprovalRequest::FileChanges {
                    changes: changes.unwrap_or_default(),
                    reason: params.reason.clone(),
                };
                let turn_id = TurnId::new(params.turn_id.clone());
                self.settle_or_ask(
                    thread_id,
                    turn_id,
                    request,
                    verdict,
                    shown,
                    ApprovalAnswer::FileChange,
                )
                .await;
            }
            ServerRequest::Permissions(params) => {
                let access = wire::permissions_access(&params.permissions);
                let verdict =
                    policy::decide_permissions(self.threads[&thread_id].turn_settings(), &access);
                let shown = ApprovalRequest::Permissions {
                    reason: params.reason.clone(),
                    access,
                };
                let (turn_id, requested) = (
                    TurnId::new(params.turn_id.clone()),
                    params.permissions.clone(),
                );
                self.settle_or_ask(
                    thread_id,
                    turn_id,
                    request,
                    verdict,
                    shown,
                    ApprovalAnswer::Permissions(requested),
                )
                .await;
            }
            ServerRequest::UserInput(params) => {
                let question = wire::question(QuestionId::new(Uuid::new_v4().to_string()), params);
                self.ask_question(thread_id, request, question).await;
            }
            // Kratos shows no MCP forms yet, so the tool call that asked is declined.
            ServerRequest::McpElicitation(_) => refuse(request),
        }
    }

    async fn settle_or_ask(
        &mut self,
        thread_id: ThreadId,
        turn_id: TurnId,
        request: IncomingRequest,
        verdict: Verdict,
        shown: ApprovalRequest,
        answer: ApprovalAnswer,
    ) {
        let why = match verdict {
            Verdict::Accept => {
                request.answer(answer.response(ApprovalDecision::Accept));
                return;
            }
            Verdict::Decline => {
                request.answer(answer.response(ApprovalDecision::Decline));
                return;
            }
            Verdict::Ask(why) => why,
        };
        let approval = Approval {
            id: ApprovalId::new(Uuid::new_v4().to_string()),
            turn_id: turn_id.clone(),
            request: shown,
            why,
        };
        let id = approval.id.clone();
        if self
            .write(&thread_id, move |write| write.request_approval(approval))
            .await
            .is_err()
        {
            refuse(request);
            return;
        }
        match self.threads.get_mut(&thread_id) {
            Some(thread) => {
                let waiting = WaitingApproval { request, answer };
                thread
                    .where_request_waits(&turn_id)
                    .approvals
                    .insert(id, waiting);
            }
            None => refuse(request),
        }
    }

    async fn ask_question(
        &mut self,
        thread_id: ThreadId,
        request: IncomingRequest,
        question: kratos_protocol::Question,
    ) {
        let (id, turn_id) = (question.id.clone(), question.turn_id.clone());
        if self
            .write(&thread_id, move |write| write.ask_question(question))
            .await
            .is_err()
        {
            refuse(request);
            return;
        }
        match self.threads.get_mut(&thread_id) {
            Some(thread) => {
                thread
                    .where_request_waits(&turn_id)
                    .questions
                    .insert(id, request);
            }
            None => refuse(request),
        }
    }

    pub(super) async fn decide(
        &mut self,
        approval_id: ApprovalId,
        decision: ApprovalDecision,
    ) -> Result<ApprovalOutcome, ProviderError> {
        let Some((thread_id, waiting)) =
            self.take_waiting(|requests| requests.approvals.remove(&approval_id))
        else {
            return self.recorded_approval(&approval_id).await;
        };
        let outcome = {
            let approval_id = approval_id.clone();
            self.write(&thread_id, move |write| {
                write.settle_approval(&approval_id, Settle::Decide(decision))
            })
            .await
        };
        match &outcome {
            Ok(ApprovalOutcome::Decided { decision: recorded }) if *recorded == decision => {
                waiting.request.answer(waiting.answer.response(decision));
            }
            // Recorded otherwise, or not recorded: dropping the request answers Codex.
            _ => {}
        }
        outcome
    }

    async fn recorded_approval(
        &self,
        approval_id: &ApprovalId,
    ) -> Result<ApprovalOutcome, ProviderError> {
        let lookup = approval_id.clone();
        self.store
            .call(move |store| store.approval(&lookup))
            .await?
            .map(|stored| stored.outcome)
            .ok_or_else(|| ProviderError::UnknownApproval(approval_id.clone()))
    }

    pub(super) async fn answer(
        &mut self,
        question_id: QuestionId,
        answers: BTreeMap<String, Vec<String>>,
        limit: Option<AccessLimit>,
    ) -> Result<QuestionOutcome, ProviderError> {
        let asking_thread = self.threads.values().find(|thread| {
            thread
                .waiting_requests()
                .any(|requests| requests.questions.contains_key(&question_id))
        });
        if let (Some(limit), Some(thread)) = (limit, asking_thread)
            && !limit.covers(thread.turn_settings().access())
        {
            return Err(ProviderError::Forbidden(
                "A thread cannot answer a question running with more permission than its own."
                    .to_owned(),
            ));
        }
        let Some((thread_id, request)) =
            self.take_waiting(|requests| requests.questions.remove(&question_id))
        else {
            let lookup = question_id.clone();
            return self
                .store
                .call(move |store| store.question(&lookup))
                .await?
                .map(|stored| stored.outcome)
                .ok_or(ProviderError::UnknownQuestion(question_id));
        };
        let outcome = self
            .write(&thread_id, move |write| {
                write.settle_question(&question_id, Settle::Decide(()))
            })
            .await;
        if matches!(outcome, Ok(QuestionOutcome::Answered)) {
            request.answer(ServerResponse::UserInput(wire::answers(answers)));
        }
        outcome
    }

    /// Takes the waiting request `take` finds out of whichever thread holds it, with that thread.
    fn take_waiting<T>(
        &mut self,
        mut take: impl FnMut(&mut WaitingRequests) -> Option<T>,
    ) -> Option<(ThreadId, T)> {
        self.threads.iter_mut().find_map(|(thread_id, thread)| {
            let taken = thread.waiting_requests_mut().find_map(&mut take)?;
            Some((thread_id.clone(), taken))
        })
    }
}

/// Answers a request Kratos will not put to the user with the refusal of its kind.
fn refuse(request: IncomingRequest) {
    let refusal = wire::refusal(&request.request);
    request.answer(refusal);
}

/// Settles requests a step closed, in the same write as the step.
pub(super) fn settle_closed(
    write: &mut ThreadWrite<'_>,
    closed: &Closed,
    reason: &str,
) -> Result<(), StoreError> {
    for approval in &closed.approvals {
        write.settle_approval(approval, Settle::Close(reason.to_owned()))?;
    }
    for question in &closed.questions {
        write.settle_question(question, Settle::Close(reason.to_owned()))?;
    }
    Ok(())
}
