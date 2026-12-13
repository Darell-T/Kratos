use std::collections::{BTreeMap, HashMap};

use kratos_protocol::{
    ContextUsage, MessageId, PauseReason, Provider, Seq, ThreadEventBody, ThreadId, TurnChanges,
    TurnId, TurnOutcome,
};
use kratos_store::{Store, StoreError, ThreadWrite};
use tokio::sync::mpsc;

use super::CodexSettings;
use super::actor::Actor;
use super::turns::After;
use crate::hub::{Hub, PAGE_BYTES};
use crate::providers::changes::ChangesRecorder;
use crate::providers::recovery::{Closed, settle_closed, unfinished_threads};
use crate::providers::{queue, report_item};
use crate::store_thread::StoreThread;
use crate::usage::{LimitStop, UsageTracker};

const UNCONFIRMED: &str = "Kratos stopped before Codex confirmed it had the message";
const RESTARTED: &str = "Kratos restarted, and the Codex process that asked is gone";

#[derive(Default)]
pub(super) struct Unfinished {
    pub running_turn: Option<SettlingTurn>,
    pub sending: Vec<MessageId>,
    pub requests: Closed,
}

const FRAMES: usize = 256;

pub(super) struct EndingTurn {
    pub id: TurnId,
    pub stopped: bool,
    pub changes: TurnChanges,
    pub context: Option<ContextUsage>,
}

pub(super) struct RecordedTurnEnd {
    pub turn: EndingTurn,
    pub outcome: TurnOutcome,
    pub report: Option<serde_json::Value>,
    pub after: After,
}

pub(super) enum SettlingTurn {
    InProgress(EndingTurn),
    Finished(Box<RecordedTurnEnd>),
}

pub(super) enum EndReason {
    Restarted,
    Exited(String),
}

impl Actor {
    pub(super) async fn recover(
        settings: CodexSettings,
        hub: Hub,
        store: StoreThread,
        usage: UsageTracker,
        limit_stops: mpsc::UnboundedSender<LimitStop>,
    ) -> Result<(Actor, Vec<ThreadId>), StoreError> {
        let unfinished = store.call(unfinished_codex_work).await?;
        let mut uncertain = Vec::new();
        for (thread_id, work) in unfinished {
            if !work.sending.is_empty() {
                uncertain.push(thread_id.clone());
            }
            hub.write(thread_id, move |write| {
                settle(write, work, EndReason::Restarted)
            })
            .await?;
        }
        let (done, completions) = mpsc::unbounded_channel();
        let (frame_sender, frames) = mpsc::channel(FRAMES);
        let actor = Actor {
            settings,
            hub,
            store,
            usage,
            servers: Default::default(),
            frames,
            frame_sender,
            windows: HashMap::new(),
            plan: None,
            threads: HashMap::new(),
            reconcile: Vec::new(),
            done,
            completions,
            limit_stops,
        };
        Ok((actor, uncertain))
    }
}

pub(super) fn settle(
    write: &mut ThreadWrite<'_>,
    work: Unfinished,
    reason: EndReason,
) -> Result<(), StoreError> {
    let (request_reason, uncertain_reason) = match &reason {
        EndReason::Restarted => (RESTARTED, UNCONFIRMED),
        EndReason::Exited(error) => ("Codex exited", error.as_str()),
    };
    settle_closed(write, &work.requests, request_reason)?;
    if let Some(turn) = work.running_turn {
        match turn {
            SettlingTurn::InProgress(turn) => settle_in_progress(write, turn, &reason)?,
            SettlingTurn::Finished(recorded) => settle_recorded_turn(write, *recorded)?,
        }
    }
    work.sending.into_iter().try_for_each(|message_id| {
        queue::mark_uncertain(write, message_id, uncertain_reason.to_owned())
    })
}

fn settle_in_progress(
    write: &mut ThreadWrite<'_>,
    turn: EndingTurn,
    reason: &EndReason,
) -> Result<(), StoreError> {
    let (outcome, pause) = match reason {
        _ if turn.stopped => (TurnOutcome::Interrupted, None),
        EndReason::Restarted => (TurnOutcome::Interrupted, Some(PauseReason::Interrupted)),
        EndReason::Exited(error) => (
            TurnOutcome::Failed {
                error: error.clone(),
            },
            Some(PauseReason::TurnFailed {
                turn_id: turn.id.clone(),
                error: error.clone(),
            }),
        ),
    };
    write.complete_turn(turn.id, outcome, turn.changes, turn.context)?;
    if let Some(pause) = pause {
        queue::pause_if_waiting(write, pause)?;
    }
    Ok(())
}

pub(super) fn settle_recorded_turn(
    write: &mut ThreadWrite<'_>,
    recorded: RecordedTurnEnd,
) -> Result<(), StoreError> {
    let turn_id = recorded.turn.id;
    if let Some(report) = recorded.report {
        write.append(ThreadEventBody::ItemCompleted {
            item: report_item(&turn_id, report),
            turn_id: turn_id.clone(),
        })?;
    }
    write.complete_turn(
        turn_id,
        recorded.outcome,
        recorded.turn.changes,
        recorded.turn.context,
    )?;
    recorded.after.record(write)
}

fn unfinished_codex_work(store: &mut Store) -> Result<BTreeMap<ThreadId, Unfinished>, StoreError> {
    let raw = unfinished_threads(store, Provider::Codex)?;
    let mut unfinished = BTreeMap::new();
    for (thread_id, recovery) in raw {
        let running_turn = match recovery.running_turn {
            Some(turn_id) => {
                let changes = recorded_changes(store, &thread_id, &turn_id)?;
                Some(SettlingTurn::InProgress(EndingTurn {
                    id: turn_id,
                    stopped: false,
                    changes,
                    context: None,
                }))
            }
            None => None,
        };
        unfinished.insert(
            thread_id,
            Unfinished {
                running_turn,
                sending: recovery.sending,
                requests: recovery.requests,
            },
        );
    }
    Ok(unfinished)
}

fn recorded_changes(
    store: &Store,
    thread_id: &ThreadId,
    turn_id: &TurnId,
) -> Result<TurnChanges, StoreError> {
    let mut changes = ChangesRecorder::default();
    let mut after = Seq::BEFORE_FIRST;
    loop {
        let page = store.events_after(thread_id, after, PAGE_BYTES)?;
        let Some(last) = page.last() else {
            return Ok(changes.finish());
        };
        after = last.seq;
        for event in &page {
            if let ThreadEventBody::ItemCompleted {
                turn_id: item_turn,
                item,
            } = &event.event
                && item_turn == turn_id
            {
                changes.record(item);
            }
        }
    }
}
