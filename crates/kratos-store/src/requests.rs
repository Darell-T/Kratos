use kratos_protocol::{
    Approval, ApprovalDecision, ApprovalId, ApprovalOutcome, Question, QuestionId, QuestionOutcome,
    ThreadEventBody, ThreadId,
};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::columns::{from_stored_name, required_column, to_column};
use crate::{Store, StoreError, ThreadWrite};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Settle<D> {
    Decide(D),
    Close(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredRequest<O> {
    pub thread_id: ThreadId,
    pub outcome: O,
}

impl ThreadWrite<'_> {
    pub fn request_approval(&mut self, approval: Approval) -> Result<(), StoreError> {
        self.require_active_thread()?;
        self.transaction.execute(
            "INSERT INTO approvals (id, thread_id, approval, requested_at) VALUES (?1, ?2, ?3, ?4)",
            params![
                approval.id.as_str(),
                self.thread_id().as_str(),
                to_column(&approval),
                self.at().as_str(),
            ],
        )?;
        self.append(ThreadEventBody::ApprovalRequested { approval })?;
        Ok(())
    }

    pub fn settle_approval(
        &mut self,
        id: &ApprovalId,
        settle: Settle<ApprovalDecision>,
    ) -> Result<ApprovalOutcome, StoreError> {
        let (decision, closed_reason) = match &settle {
            Settle::Decide(decision) => (Some(decision.as_str()), None),
            Settle::Close(reason) => (None, Some(reason.as_str())),
        };
        let settled = self.transaction.execute(
            "UPDATE approvals SET decision = ?1, closed_reason = ?2, settled_at = ?3
             WHERE id = ?4 AND thread_id = ?5 AND settled_at IS NULL",
            params![
                decision,
                closed_reason,
                self.at().as_str(),
                id.as_str(),
                self.thread_id().as_str(),
            ],
        )?;
        if settled == 0 {
            return match stored_approval(&self.transaction, id)? {
                Some(stored) if &stored.thread_id == self.thread_id() => Ok(stored.outcome),
                _ => Err(StoreError::UnknownApproval(id.clone())),
            };
        }
        let (event, outcome) = match settle {
            Settle::Decide(decision) => (
                ThreadEventBody::ApprovalDecided {
                    approval_id: id.clone(),
                    decision,
                },
                ApprovalOutcome::Decided { decision },
            ),
            Settle::Close(reason) => (
                ThreadEventBody::ApprovalClosed {
                    approval_id: id.clone(),
                    reason: reason.clone(),
                },
                ApprovalOutcome::Closed { reason },
            ),
        };
        self.append(event)?;
        Ok(outcome)
    }

    pub fn ask_question(&mut self, question: Question) -> Result<(), StoreError> {
        self.require_active_thread()?;
        self.transaction.execute(
            "INSERT INTO questions (id, thread_id, question, asked_at) VALUES (?1, ?2, ?3, ?4)",
            params![
                question.id.as_str(),
                self.thread_id().as_str(),
                to_column(&question),
                self.at().as_str(),
            ],
        )?;
        self.append(ThreadEventBody::QuestionAsked { question })?;
        Ok(())
    }

    pub fn settle_question(
        &mut self,
        id: &QuestionId,
        settle: Settle<()>,
    ) -> Result<QuestionOutcome, StoreError> {
        let (answered, closed_reason) = match &settle {
            Settle::Decide(()) => (true, None),
            Settle::Close(reason) => (false, Some(reason.as_str())),
        };
        let settled = self.transaction.execute(
            "UPDATE questions SET answered = ?1, closed_reason = ?2, settled_at = ?3
             WHERE id = ?4 AND thread_id = ?5 AND settled_at IS NULL",
            params![
                answered,
                closed_reason,
                self.at().as_str(),
                id.as_str(),
                self.thread_id().as_str(),
            ],
        )?;
        if settled == 0 {
            return match stored_question(&self.transaction, id)? {
                Some(stored) if &stored.thread_id == self.thread_id() => Ok(stored.outcome),
                _ => Err(StoreError::UnknownQuestion(id.clone())),
            };
        }
        let (event, outcome) = match settle {
            Settle::Decide(()) => (
                ThreadEventBody::QuestionAnswered {
                    question_id: id.clone(),
                },
                QuestionOutcome::Answered,
            ),
            Settle::Close(reason) => (
                ThreadEventBody::QuestionClosed {
                    question_id: id.clone(),
                    reason: reason.clone(),
                },
                QuestionOutcome::Closed { reason },
            ),
        };
        self.append(event)?;
        Ok(outcome)
    }
}

impl Store {
    pub fn approval(
        &self,
        id: &ApprovalId,
    ) -> Result<Option<StoredRequest<ApprovalOutcome>>, StoreError> {
        stored_approval(&self.connection, id)
    }

    pub fn question(
        &self,
        id: &QuestionId,
    ) -> Result<Option<StoredRequest<QuestionOutcome>>, StoreError> {
        stored_question(&self.connection, id)
    }

    pub fn waiting_approvals(&self, thread_id: &ThreadId) -> Result<Vec<Approval>, StoreError> {
        let mut statement = self.connection.prepare_cached(
            "SELECT approval FROM approvals WHERE thread_id = ?1 AND settled_at IS NULL
             ORDER BY requested_at, rowid",
        )?;
        let approvals = statement.query_map([thread_id.as_str()], |row| required_column(row, 0))?;
        Ok(approvals.collect::<Result<_, _>>()?)
    }

    pub fn waiting_questions(&self, thread_id: &ThreadId) -> Result<Vec<Question>, StoreError> {
        let mut statement = self.connection.prepare_cached(
            "SELECT question FROM questions WHERE thread_id = ?1 AND settled_at IS NULL
             ORDER BY asked_at, rowid",
        )?;
        let questions = statement.query_map([thread_id.as_str()], |row| required_column(row, 0))?;
        Ok(questions.collect::<Result<_, _>>()?)
    }

    pub fn threads_with_waiting_requests(&self) -> Result<Vec<ThreadId>, StoreError> {
        let mut statement = self.connection.prepare_cached(
            "SELECT thread_id FROM approvals WHERE settled_at IS NULL
             UNION SELECT thread_id FROM questions WHERE settled_at IS NULL",
        )?;
        let threads = statement.query_map([], |row| Ok(ThreadId::new(row.get(0)?)))?;
        Ok(threads.collect::<Result<_, _>>()?)
    }
}

fn stored_approval(
    connection: &Connection,
    id: &ApprovalId,
) -> Result<Option<StoredRequest<ApprovalOutcome>>, StoreError> {
    let stored = connection
        .query_row(
            "SELECT thread_id, decision, closed_reason FROM approvals WHERE id = ?1",
            [id.as_str()],
            approval_from_row,
        )
        .optional()?;
    Ok(stored)
}

fn approval_from_row(row: &Row<'_>) -> rusqlite::Result<StoredRequest<ApprovalOutcome>> {
    let decision: Option<String> = row.get(1)?;
    let closed_reason: Option<String> = row.get(2)?;
    let outcome = match (decision, closed_reason) {
        (Some(name), _) => ApprovalOutcome::Decided {
            decision: from_stored_name(
                ApprovalDecision::ALL,
                ApprovalDecision::as_str,
                &name,
                1,
                "decision",
            )?,
        },
        (None, Some(reason)) => ApprovalOutcome::Closed { reason },
        (None, None) => ApprovalOutcome::Waiting,
    };
    Ok(StoredRequest {
        thread_id: ThreadId::new(row.get(0)?),
        outcome,
    })
}

fn stored_question(
    connection: &Connection,
    id: &QuestionId,
) -> Result<Option<StoredRequest<QuestionOutcome>>, StoreError> {
    let stored = connection
        .query_row(
            "SELECT thread_id, answered, closed_reason FROM questions WHERE id = ?1",
            [id.as_str()],
            |row| {
                let answered: bool = row.get(1)?;
                let closed_reason: Option<String> = row.get(2)?;
                let outcome = match (answered, closed_reason) {
                    (true, _) => QuestionOutcome::Answered,
                    (false, Some(reason)) => QuestionOutcome::Closed { reason },
                    (false, None) => QuestionOutcome::Waiting,
                };
                Ok(StoredRequest {
                    thread_id: ThreadId::new(row.get(0)?),
                    outcome,
                })
            },
        )
        .optional()?;
    Ok(stored)
}
