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

/// A request that waits on the user. `A` is what an approval's answer is built from; a question
/// needs nothing.
pub(super) struct Waiting<A = ()> {
    pub thread_id: ThreadId,
    pub turn_id: TurnId,
    pub request: IncomingRequest,
    pub answer: A,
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

#[derive(Default)]
pub(super) struct Requests {
    pub approvals: HashMap<ApprovalId, Waiting<ApprovalAnswer>>,
    pub questions: HashMap<QuestionId, Waiting>,
}

/// The requests a closing step settles in the records.
#[derive(Default)]
pub(super) struct Closed {
    pub approvals: Vec<ApprovalId>,
    pub questions: Vec<QuestionId>,
}

impl Requests {
    /// Removes `thread_id`'s requests whose turn `in_turn` picks, answering Codex if it still
    /// waits.
    pub(super) fn close(
        &mut self,
        thread_id: &ThreadId,
        in_turn: impl Fn(&TurnId) -> bool,
    ) -> Closed {
        let closed = self.select(thread_id, in_turn);
        self.remove(&closed);
        closed
    }

    /// `thread_id`'s requests whose turn `in_turn` picks. They wait until removed.
    pub(super) fn select(&self, thread_id: &ThreadId, in_turn: impl Fn(&TurnId) -> bool) -> Closed {
        let selected = |waiting_thread: &ThreadId, waiting_turn: &TurnId| {
            waiting_thread == thread_id && in_turn(waiting_turn)
        };
        Closed {
            approvals: ids_where(&self.approvals, selected),
            questions: ids_where(&self.questions, selected),
        }
    }

    pub(super) fn remove(&mut self, closed: &Closed) {
        for id in &closed.approvals {
            self.approvals.remove(id);
        }
        for id in &closed.questions {
            self.questions.remove(id);
        }
    }

    pub(super) fn awaits_user(&self, thread_id: &ThreadId) -> bool {
        self.approvals
            .values()
            .any(|waiting| &waiting.thread_id == thread_id)
            || self
                .questions
                .values()
                .any(|waiting| &waiting.thread_id == thread_id)
    }

    /// The ids of the request Codex withdrew, or `None` when none of `thread_id`'s waits. Each
    /// server numbers its own requests, so `thread_id`, the thread of the server that withdrew
    /// it, picks the request among those of the same number.
    pub(super) fn withdraw(
        &mut self,
        thread_id: &ThreadId,
        codex_id: &RequestId,
    ) -> Option<Closed> {
        let approval = find_id(&self.approvals, thread_id, codex_id);
        let question = find_id(&self.questions, thread_id, codex_id);
        if approval.is_none() && question.is_none() {
            return None;
        }
        if let Some(id) = &approval {
            self.approvals.remove(id);
        }
        if let Some(id) = &question {
            self.questions.remove(id);
        }
        Some(Closed {
            approvals: approval.into_iter().collect(),
            questions: question.into_iter().collect(),
        })
    }
}

fn ids_where<K: Clone, A>(
    map: &HashMap<K, Waiting<A>>,
    selected: impl Fn(&ThreadId, &TurnId) -> bool,
) -> Vec<K> {
    map.iter()
        .filter(|(_, waiting)| selected(&waiting.thread_id, &waiting.turn_id))
        .map(|(id, _)| id.clone())
        .collect()
}

fn find_id<K: Clone, A>(
    map: &HashMap<K, Waiting<A>>,
    thread_id: &ThreadId,
    codex_id: &RequestId,
) -> Option<K> {
    map.iter()
        .find(|(_, waiting)| &waiting.thread_id == thread_id && &waiting.request.id == codex_id)
        .map(|(id, _)| id.clone())
}

impl Actor {
    /// Codex no longer needs an answer: the request closes, and an answer sent later is dropped.
    pub(super) async fn withdraw(&mut self, key: &ServerKey, codex_id: &RequestId) {
        let ServerKey::Thread(thread_id) = key else {
            return;
        };
        if let Some(closed) = self.requests.withdraw(thread_id, codex_id) {
            let _ = self
                .write(thread_id, move |write| {
                    settle_closed(write, &closed, "Codex no longer needs an answer")
                })
                .await;
        }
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
        self.requests.approvals.insert(
            id,
            Waiting {
                thread_id,
                turn_id,
                request,
                answer,
            },
        );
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
        self.requests.questions.insert(
            id,
            Waiting {
                thread_id,
                turn_id,
                request,
                answer: (),
            },
        );
    }

    pub(super) async fn decide(
        &mut self,
        approval_id: ApprovalId,
        decision: ApprovalDecision,
    ) -> Result<ApprovalOutcome, ProviderError> {
        let Some(waiting) = self.requests.approvals.remove(&approval_id) else {
            return self.recorded_approval(&approval_id).await;
        };
        let outcome = {
            let approval_id = approval_id.clone();
            self.write(&waiting.thread_id, move |write| {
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
        if let (Some(limit), Some(waiting)) = (limit, self.requests.questions.get(&question_id))
            && !limit.covers(self.threads[&waiting.thread_id].turn_settings().access())
        {
            return Err(ProviderError::Forbidden(
                "A thread cannot answer a question running with more permission than its own."
                    .to_owned(),
            ));
        }
        let Some(waiting) = self.requests.questions.remove(&question_id) else {
            let lookup = question_id.clone();
            return self
                .store
                .call(move |store| store.question(&lookup))
                .await?
                .map(|stored| stored.outcome)
                .ok_or(ProviderError::UnknownQuestion(question_id));
        };
        let outcome = self
            .write(&waiting.thread_id, move |write| {
                write.settle_question(&question_id, Settle::Decide(()))
            })
            .await;
        if matches!(outcome, Ok(QuestionOutcome::Answered)) {
            waiting
                .request
                .answer(ServerResponse::UserInput(wire::answers(answers)));
        }
        outcome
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
