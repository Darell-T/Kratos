use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::time::Instant;

use kratos_claude_client::{
    DeliveredMessages, Exit, SessionId, delivered_message_ids, transcript_path,
};
use kratos_protocol::{
    MessageId, MessageStatus, PauseReason, Provider, ThreadId, TurnId, TurnOutcome,
};
use kratos_store::{Store, StoreError, ThreadWrite};
use tokio::sync::mpsc;

use super::actor::{Actor, Done, TranscriptWork};
use super::ends::{TurnEnd, end_turn};
use super::session::answer_stops;
use super::threads::{EndedWork, OpenSession, ProcessProgress};
use super::{ClaudeSettings, wire};
use crate::hub::Hub;
use crate::providers::changes::ChangesRecorder;
use crate::providers::queue::{mark_refused, mark_uncertain, pause_if_waiting};
use crate::store_thread::StoreThread;
use crate::usage::{LimitStop, UsageTracker};

const RESTARTED: &str = "Kratos restarted before Claude confirmed it had the message";

pub(super) struct Settling {
    pub sent: Vec<MessageId>,
    pub run: Option<TurnId>,
    pub began_turn: bool,
    pub reason: String,
}

enum Verdict {
    Delivered,
    NeverTaken,
    Uncertain,
}

fn verdict(native: &str, delivered: &DeliveredMessages, began_turn: bool) -> Verdict {
    if delivered.ids.contains(native) {
        Verdict::Delivered
    } else if !delivered.incomplete && !began_turn {
        Verdict::NeverTaken
    } else {
        Verdict::Uncertain
    }
}

pub(super) fn settle_messages(
    write: &mut ThreadWrite<'_>,
    settling: &Settling,
    delivered: &DeliveredMessages,
) -> Result<(), StoreError> {
    let submitting: HashSet<MessageId> = write
        .pending_messages()?
        .into_iter()
        .filter(|message| message.status == MessageStatus::Submitting)
        .map(|message| message.id)
        .collect();
    for message_id in &settling.sent {
        if !submitting.contains(message_id) {
            continue;
        }
        let message_id = message_id.clone();
        let native = wire::native_id(&message_id).to_string();
        match verdict(&native, delivered, settling.began_turn) {
            Verdict::Delivered => {
                let turn_id = settling
                    .run
                    .clone()
                    .unwrap_or_else(|| wire::turn_of(&message_id));
                write.set_message_status(&message_id, MessageStatus::Accepted { turn_id })?;
            }
            Verdict::NeverTaken => mark_refused(write, message_id, settling.reason.clone())?,
            Verdict::Uncertain => mark_uncertain(write, message_id, settling.reason.clone())?,
        }
    }
    Ok(())
}

impl Actor {
    pub(super) async fn recover(
        settings: ClaudeSettings,
        hub: Hub,
        store: StoreThread,
        usage: UsageTracker,
        limit_stops: mpsc::UnboundedSender<LimitStop>,
    ) -> Result<Actor, StoreError> {
        let unfinished = store.call(unfinished_claude_work).await?;
        for (thread_id, work) in unfinished {
            let delivered = read_transcript(&settings.claude_home, &thread_id, &work).await;
            let settling = Settling {
                sent: work.sending,
                run: work.running,
                began_turn: true,
                reason: RESTARTED.to_owned(),
            };
            hub.write(thread_id, move |write| {
                for id in work.approvals {
                    write.settle_approval(
                        &id,
                        kratos_store::Settle::Close("Kratos restarted".into()),
                    )?;
                }
                for id in work.questions {
                    write.settle_question(
                        &id,
                        kratos_store::Settle::Close("Kratos restarted".into()),
                    )?;
                }
                if let Some(turn_id) = settling.run.clone() {
                    write.complete_turn(
                        turn_id,
                        TurnOutcome::Interrupted,
                        ChangesRecorder::default().finish(),
                        None,
                    )?;
                    pause_if_waiting(write, PauseReason::Interrupted)?;
                }
                settle_messages(write, &settling, &delivered)
            })
            .await?;
        }
        Ok(Actor::new(settings, hub, store, usage, limit_stops))
    }

    pub(super) async fn on_exit(&mut self, thread_id: &ThreadId, exit: Exit) {
        let _ = self.close_requests(thread_id, None, "Claude exited").await;
        let Some(thread) = self.threads.get_mut(thread_id) else {
            return;
        };
        let Some((open, close_reason)) = thread.take_open_session() else {
            return;
        };
        let closed_by_kratos = close_reason.is_some();
        let OpenSession { progress, work, .. } = *open;
        let EndedWork {
            in_flight,
            turn_id: run,
            changes,
            stopped,
            stop_waiters,
        } = work.end();
        answer_stops(stop_waiters);
        let reason = close_reason.unwrap_or_else(|| exit.to_string());
        if progress != ProcessProgress::FinishedTurn {
            thread
                .restarts
                .failed(Instant::now(), self.settings.restart_wait, reason.clone());
        }
        if in_flight.is_empty() && run.is_none() {
            if closed_by_kratos {
                self.dispatch(thread_id).await;
            }
            return;
        }
        let settling = Settling {
            sent: in_flight
                .into_iter()
                .map(|flight| flight.message_id)
                .collect(),
            run: run.clone(),
            began_turn: progress != ProcessProgress::Fresh,
            reason: reason.clone(),
        };
        let ended = self
            .write(thread_id, move |write| match run {
                Some(turn_id) => {
                    let end = if stopped {
                        TurnEnd::interrupted()
                    } else {
                        TurnEnd::failed(reason)
                    };
                    end_turn(write, turn_id, end, changes)
                }
                None => write
                    .pause(PauseReason::Unavailable { error: reason })
                    .map(|_| ()),
            })
            .await;
        if ended.is_err() {
            return;
        }
        self.settle_from_transcript(thread_id, settling);
    }

    fn settle_from_transcript(&mut self, thread_id: &ThreadId, settling: Settling) {
        if settling.sent.is_empty() {
            return;
        }
        let path = self.transcript_of(thread_id);
        let thread_id = thread_id.clone();
        self.spawn(async move {
            let result = match path {
                Some(path) => delivered_message_ids(&path).await,
                None => Ok(DeliveredMessages::default()),
            };
            Done::Transcript {
                thread_id,
                work: TranscriptWork::Settle(settling),
                result,
            }
        });
    }

    pub(super) async fn on_transcript(
        &mut self,
        thread_id: ThreadId,
        work: TranscriptWork,
        result: Result<DeliveredMessages, kratos_claude_client::TranscriptError>,
    ) {
        match work {
            TranscriptWork::Discard { message_id, reply } => {
                self.finish_discard(thread_id, message_id, reply, result)
                    .await;
            }
            TranscriptWork::Settle(settling) => {
                if self.refuse_if_parked().is_err() {
                    return;
                }
                let delivered = result.unwrap_or_else(|error| {
                    eprintln!("claude: cannot read the transcript: {error}");
                    DeliveredMessages {
                        ids: HashSet::new(),
                        incomplete: true,
                    }
                });
                let _ = self
                    .write(&thread_id, move |write| {
                        settle_messages(write, &settling, &delivered)
                    })
                    .await;
                self.dispatch(&thread_id).await;
            }
        }
    }
}

struct Unfinished {
    approvals: Vec<kratos_protocol::ApprovalId>,
    questions: Vec<kratos_protocol::QuestionId>,
    running: Option<TurnId>,
    sending: Vec<MessageId>,
    folder: String,
    session: Option<String>,
    ended_sessions: u32,
}

fn unfinished_claude_work(store: &mut Store) -> Result<BTreeMap<ThreadId, Unfinished>, StoreError> {
    let mut found: BTreeMap<ThreadId, (Option<TurnId>, Vec<MessageId>)> = BTreeMap::new();
    for (thread_id, turn_id) in store.threads_with_running_turns()? {
        found.entry(thread_id).or_default().0 = Some(turn_id);
    }
    for (thread_id, message_id) in store.submitting_messages()? {
        found.entry(thread_id).or_default().1.push(message_id);
    }
    let mut unfinished = BTreeMap::new();
    for (thread_id, (running, sending)) in found {
        let thread = store.provider_thread(&thread_id)?;
        if thread.thread.provider == Provider::Claude {
            let approvals = store
                .waiting_approvals(&thread_id)?
                .into_iter()
                .map(|approval| approval.id)
                .collect();
            let questions = store
                .waiting_questions(&thread_id)?
                .into_iter()
                .map(|question| question.id)
                .collect();
            unfinished.insert(
                thread_id,
                Unfinished {
                    approvals,
                    questions,
                    running,
                    sending,
                    folder: thread.folder,
                    session: thread.native_id,
                    ended_sessions: thread.ended_sessions,
                },
            );
        }
    }
    Ok(unfinished)
}

async fn read_transcript(
    claude_home: &Path,
    thread_id: &ThreadId,
    work: &Unfinished,
) -> DeliveredMessages {
    let cut_off = DeliveredMessages {
        ids: HashSet::new(),
        incomplete: true,
    };
    let session = match work.session.as_deref().map(str::parse::<SessionId>) {
        Some(Ok(stored)) => stored,
        Some(Err(_)) => return cut_off,
        None => wire::new_session(thread_id, work.ended_sessions),
    };
    let path = transcript_path(claude_home, Path::new(&work.folder), session);
    delivered_message_ids(&path).await.unwrap_or(cut_off)
}
