use std::collections::BTreeMap;

use kratos_protocol::{
    ApprovalId, ContextUsage, MessageId, PauseReason, Provider, QuestionId, ThreadEventBody,
    ThreadId, TurnChanges, TurnId, TurnOutcome,
};
use kratos_store::{ProviderThread, Settle, Store, StoreError, ThreadWrite};

use super::queue::pause_if_waiting;
use super::report_item;

#[derive(Clone)]
pub(crate) enum TurnPause {
    Continue,
    PauseIfWaiting(PauseReason),
    Pause(PauseReason),
}

impl TurnPause {
    pub(crate) fn record(self, write: &mut ThreadWrite<'_>) -> Result<(), StoreError> {
        match self {
            Self::Continue => Ok(()),
            Self::PauseIfWaiting(reason) => pause_if_waiting(write, reason),
            Self::Pause(reason) => write.pause(reason).map(drop),
        }
    }
}

pub(crate) fn write_completed_turn(
    write: &mut ThreadWrite<'_>,
    turn_id: TurnId,
    outcome: TurnOutcome,
    report: Option<serde_json::Value>,
    changes: TurnChanges,
    context: Option<ContextUsage>,
    after: TurnPause,
) -> Result<(), StoreError> {
    if let Some(report) = report {
        write.append(ThreadEventBody::ItemCompleted {
            item: report_item(&turn_id, report),
            turn_id: turn_id.clone(),
        })?;
    }
    write.complete_turn(turn_id, outcome, changes, context)?;
    after.record(write)
}

#[derive(Default)]
pub(crate) struct Closed {
    pub approvals: Vec<ApprovalId>,
    pub questions: Vec<QuestionId>,
}

impl Closed {
    pub(crate) fn is_empty(&self) -> bool {
        self.approvals.is_empty() && self.questions.is_empty()
    }
}

pub(crate) struct ThreadRecovery {
    pub thread: ProviderThread,
    pub running_turn: Option<TurnId>,
    pub sending: Vec<MessageId>,
    pub requests: Closed,
}

#[derive(Default)]
struct UnfinishedEntry {
    running_turn: Option<TurnId>,
    sending: Vec<MessageId>,
    requests: Closed,
}

pub(crate) fn settle_closed(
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

fn collect_entries(store: &Store) -> Result<BTreeMap<ThreadId, UnfinishedEntry>, StoreError> {
    let mut entries: BTreeMap<ThreadId, UnfinishedEntry> = BTreeMap::new();
    for (thread_id, turn_id) in store.threads_with_running_turns()? {
        entries.entry(thread_id).or_default().running_turn = Some(turn_id);
    }
    for (thread_id, message_id) in store.submitting_messages()? {
        entries
            .entry(thread_id)
            .or_default()
            .sending
            .push(message_id);
    }
    add_waiting_requests(store, &mut entries)?;
    Ok(entries)
}

fn add_waiting_requests(
    store: &Store,
    entries: &mut BTreeMap<ThreadId, UnfinishedEntry>,
) -> Result<(), StoreError> {
    for thread_id in store.threads_with_waiting_requests()? {
        let requests = &mut entries.entry(thread_id.clone()).or_default().requests;
        requests.approvals.extend(
            store
                .waiting_approvals(&thread_id)?
                .into_iter()
                .map(|approval| approval.id),
        );
        requests.questions.extend(
            store
                .waiting_questions(&thread_id)?
                .into_iter()
                .map(|question| question.id),
        );
    }
    Ok(())
}

pub(crate) fn unfinished_threads(
    store: &Store,
    provider: Provider,
) -> Result<BTreeMap<ThreadId, ThreadRecovery>, StoreError> {
    let mut matching = BTreeMap::new();
    for (thread_id, entry) in collect_entries(store)? {
        let thread = store.provider_thread(&thread_id)?;
        if thread.thread.provider == provider {
            matching.insert(
                thread_id,
                ThreadRecovery {
                    thread,
                    running_turn: entry.running_turn,
                    sending: entry.sending,
                    requests: entry.requests,
                },
            );
        }
    }
    Ok(matching)
}
