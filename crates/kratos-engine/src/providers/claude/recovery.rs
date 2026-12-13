use std::collections::HashSet;
use std::path::Path;
use std::time::Instant;

use kratos_claude_client::{
    DeliveredMessages, Exit, SessionId, delivered_message_ids, transcript_path,
};
use kratos_protocol::{
    MessageId, MessageStatus, PauseReason, Provider, ThreadId, TurnId, TurnOutcome,
};
use kratos_store::{StoreError, ThreadWrite};
use tokio::sync::mpsc;

use super::actor::{Actor, Done, TranscriptWork};
use super::ends::{TurnEnd, end_turn};
use super::threads::{EndedTurn, EndedWork, OpenSession, ProcessProgress};
use super::{ClaudeSettings, wire};
use crate::hub::Hub;
use crate::providers::changes::ChangesRecorder;
use crate::providers::queue::{mark_refused, mark_uncertain, pause_if_waiting};
use crate::providers::recovery::{ThreadRecovery, settle_closed, unfinished_threads};
use crate::providers::stops::answer_stops;
use crate::store_thread::StoreThread;
use crate::usage::{LimitStop, UsageTracker};

const RESTARTED: &str = "Kratos restarted before Claude confirmed it had the message";

pub(super) enum DeliveryTarget {
    FreshProcess,
    StartedProcess { run: Option<TurnId> },
}

impl DeliveryTarget {
    fn running_turn(&self) -> Option<&TurnId> {
        match self {
            DeliveryTarget::FreshProcess => None,
            DeliveryTarget::StartedProcess { run } => run.as_ref(),
        }
    }

    fn began_turn(&self) -> bool {
        matches!(self, DeliveryTarget::StartedProcess { .. })
    }
}

pub(super) struct Settling {
    pub sent: Vec<MessageId>,
    pub target: DeliveryTarget,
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
        if submitting.contains(message_id) {
            settle_one(write, message_id.clone(), settling, delivered)?;
        }
    }
    Ok(())
}

fn settle_one(
    write: &mut ThreadWrite<'_>,
    message_id: MessageId,
    settling: &Settling,
    delivered: &DeliveredMessages,
) -> Result<(), StoreError> {
    let native = wire::native_id(&message_id).to_string();
    match verdict(&native, delivered, settling.target.began_turn()) {
        Verdict::Delivered => {
            let turn_id = settling
                .target
                .running_turn()
                .cloned()
                .unwrap_or_else(|| wire::turn_of(&message_id));
            write.set_message_status(&message_id, MessageStatus::Accepted { turn_id })?;
        }
        Verdict::NeverTaken => mark_refused(write, message_id, settling.reason.clone())?,
        Verdict::Uncertain => mark_uncertain(write, message_id, settling.reason.clone())?,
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
        let unfinished = store
            .call(|store| unfinished_threads(store, Provider::Claude))
            .await?;
        for (thread_id, work) in unfinished {
            let delivered = read_transcript(&settings.claude_home, &thread_id, &work).await;
            hub.write(thread_id, move |write| {
                settle_recovery(write, work, delivered)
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
            turn,
            stop_waiters,
        } = work.end();
        answer_stops(stop_waiters);
        let reason = close_reason.unwrap_or_else(|| exit.to_string());
        if progress != ProcessProgress::FinishedTurn {
            thread
                .restarts
                .failed(Instant::now(), self.settings.restart_wait, reason.clone());
        }
        self.settle_exit(
            thread_id,
            in_flight,
            turn,
            progress,
            closed_by_kratos,
            reason,
        )
        .await;
    }

    async fn settle_exit(
        &mut self,
        thread_id: &ThreadId,
        in_flight: Vec<super::threads::InFlight>,
        turn: EndedTurn,
        progress: ProcessProgress,
        closed_by_kratos: bool,
        reason: String,
    ) {
        if in_flight.is_empty() && matches!(turn, EndedTurn::None) {
            if closed_by_kratos {
                self.dispatch(thread_id).await;
            }
            return;
        }
        let sent: Vec<MessageId> = in_flight
            .into_iter()
            .map(|flight| flight.message_id)
            .collect();
        let settling = Settling {
            sent,
            target: settling_target(progress, &turn),
            reason: reason.clone(),
        };
        if self.write_ended(thread_id, turn, reason).await.is_ok() {
            self.settle_from_transcript(thread_id, settling);
        }
    }

    async fn write_ended(
        &mut self,
        thread_id: &ThreadId,
        turn: EndedTurn,
        reason: String,
    ) -> Result<(), super::ProviderError> {
        self.write(thread_id, move |write| match turn {
            EndedTurn::Running {
                id,
                changes,
                stopped,
            } => {
                let end = if stopped {
                    TurnEnd::interrupted()
                } else {
                    TurnEnd::failed(reason)
                };
                end_turn(write, id, end, changes)
            }
            EndedTurn::None => write
                .pause(PauseReason::Unavailable { error: reason })
                .map(|_| ()),
        })
        .await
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

fn settling_target(progress: ProcessProgress, turn: &EndedTurn) -> DeliveryTarget {
    if progress == ProcessProgress::Fresh {
        DeliveryTarget::FreshProcess
    } else {
        DeliveryTarget::StartedProcess {
            run: turn.id().cloned(),
        }
    }
}

fn settle_recovery(
    write: &mut ThreadWrite<'_>,
    work: ThreadRecovery,
    delivered: DeliveredMessages,
) -> Result<(), StoreError> {
    settle_closed(write, &work.requests, "Kratos restarted")?;
    let settling = Settling {
        sent: work.sending,
        target: DeliveryTarget::StartedProcess {
            run: work.running_turn.clone(),
        },
        reason: RESTARTED.to_owned(),
    };
    if let Some(turn_id) = work.running_turn {
        write.complete_turn(
            turn_id,
            TurnOutcome::Interrupted,
            ChangesRecorder::default().finish(),
            None,
        )?;
        pause_if_waiting(write, PauseReason::Interrupted)?;
    }
    settle_messages(write, &settling, &delivered)
}

async fn read_transcript(
    claude_home: &Path,
    thread_id: &ThreadId,
    work: &ThreadRecovery,
) -> DeliveredMessages {
    let cut_off = DeliveredMessages {
        ids: HashSet::new(),
        incomplete: true,
    };
    let session = match work
        .thread
        .native_id
        .as_deref()
        .map(str::parse::<SessionId>)
    {
        Some(Ok(stored)) => stored,
        Some(Err(_)) => return cut_off,
        None => wire::first_session(thread_id),
    };
    let path = transcript_path(claude_home, Path::new(&work.thread.folder), session);
    delivered_message_ids(&path).await.unwrap_or(cut_off)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kratos_protocol::{
        Approval, ApprovalId, ApprovalOutcome, ApprovalRequest, AskReason, CreateThread,
        CreateWorkspace, ExtraAccess, ThreadSettings, TurnOrigin,
    };
    use kratos_store::{NewPlace, Store};
    use serde_json::json;

    #[tokio::test]
    async fn recover_settles_orphan_waiting_requests_without_running_turn() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("project");
        std::fs::create_dir_all(&folder).unwrap();
        let mut store = Store::open(&root.path().join("kratos")).unwrap();
        let workspace: CreateWorkspace =
            serde_json::from_value(json!({ "name": "project", "path": folder })).unwrap();
        let workspace = store.create_workspace(&workspace).unwrap();
        let mut request: CreateThread = serde_json::from_value(
            json!({ "workspaceId": workspace.id, "title": "chat", "provider": "claude" }),
        )
        .unwrap();
        request.settings = Some(ThreadSettings::default());
        let thread_id = store
            .create_thread(
                &request,
                &NewPlace::ProjectFolder {
                    folder: workspace.path,
                },
            )
            .unwrap()
            .id;

        let (store_thread, jobs) = crate::store_thread::channel();
        std::thread::spawn(move || jobs.run(store));
        let hub = Hub::new(store_thread.clone());
        let turn_id = TurnId::new("orphan-turn".into());
        let approval_id = ApprovalId::new("orphan-approval".into());
        let expected_id = approval_id.clone();
        hub.write(thread_id.clone(), move |write| {
            write.start_turn(turn_id.clone(), TurnOrigin::Messages)?;
            write.request_approval(Approval {
                id: expected_id,
                turn_id: turn_id.clone(),
                request: ApprovalRequest::Permissions {
                    reason: Some("test".into()),
                    access: ExtraAccess::default(),
                },
                why: AskReason::AskEveryAction,
            })?;
            write.complete_turn(
                turn_id,
                TurnOutcome::Completed,
                ChangesRecorder::default().finish(),
                None,
            )
        })
        .await
        .unwrap();

        let unfinished = store_thread
            .call(|store| unfinished_threads(store, Provider::Claude))
            .await
            .unwrap();
        assert_eq!(
            unfinished[&thread_id].requests.approvals,
            vec![approval_id.clone()]
        );

        let (limit_stops, _stops) = mpsc::unbounded_channel();
        let settings = ClaudeSettings {
            protected: crate::providers::ProtectedFolders::new(
                root.path().join("kratos"),
                None,
                None,
            ),
            program: fake_agents::executable("fake-claude"),
            release_feed: "file:///unused".into(),
            claude_home: root.path().join("home"),
            env_set: Vec::new(),
            stop_timeout: std::time::Duration::from_secs(5),
            idle_close: std::time::Duration::from_secs(60),
            report_turn_wait: std::time::Duration::from_secs(5),
            control_timeout: std::time::Duration::from_secs(5),
            max_line_bytes: kratos_claude_client::MAX_LINE_BYTES,
            restart_wait: std::time::Duration::from_millis(1),
            max_restarts: 5,
        };

        let _actor = Actor::recover(
            settings,
            hub,
            store_thread.clone(),
            UsageTracker::default(),
            limit_stops,
        )
        .await
        .unwrap();

        let stored = store_thread
            .call(move |store| store.approval(&approval_id))
            .await
            .unwrap()
            .unwrap();
        assert!(
            matches!(stored.outcome, ApprovalOutcome::Closed { .. }),
            "{stored:?}"
        );
    }
}
