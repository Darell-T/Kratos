#![expect(
    clippy::unreachable,
    reason = "test code may stop with unreachable! on a variant it already ruled out"
)]

use std::time::Duration;

use kratos_command_safety::DangerousCommandPlatform;
use kratos_protocol::{
    CreateThread, CreateWorkspace, MessageInput, MessageOrigin, MessageStatus, RequiredText, TurnId,
};
use kratos_store::{NewPlace, Store};
use serde_json::json;
use tempfile::TempDir;

use super::*;
use crate::providers::codex::ProtectedFolders;
use crate::providers::queue::{self, QueueHost};
use crate::store_thread;

const WAIT: Duration = Duration::from_secs(20);

struct Harness {
    actor: Actor,
    thread_id: ThreadId,
    root: TempDir,
    store_runner: std::thread::JoinHandle<()>,
}

impl Harness {
    async fn start() -> Self {
        #[cfg(windows)]
        kratos_process::contain_current_process().unwrap();
        let root = tempfile::tempdir().unwrap();
        let mut store = Store::open(&root.path().join("kratos")).unwrap();
        let request: CreateWorkspace = serde_json::from_value(json!({
            "name": "project", "path": root.path(),
        }))
        .unwrap();
        let workspace = store.create_workspace(&request).unwrap();
        let request: CreateThread = serde_json::from_value(json!({
            "workspaceId": workspace.id, "title": "chat", "provider": "codex",
        }))
        .unwrap();
        let thread_id = store
            .create_thread(
                &request,
                &NewPlace::ProjectFolder {
                    folder: workspace.path.clone(),
                },
            )
            .unwrap()
            .id;
        let (store_thread, jobs) = store_thread::channel();
        let store_runner = std::thread::spawn(move || jobs.run(store));
        let hub = Hub::new(store_thread.clone());
        let settings = CodexSettings {
            program: fake_agents::executable("fake-codex"),
            extra_args: Vec::new(),
            env_set: Vec::new(),
            server_folder: root.path().to_owned(),
            protected: ProtectedFolders::new(root.path().join("kratos"), None, None),
            stop_timeout: Duration::from_secs(5),
            request_timeout: WAIT,
            platform: DangerousCommandPlatform::Posix,
            mcp: None,
        };
        let (limit_stops, _) = mpsc::unbounded_channel();
        let (actor, _) = Actor::recover(
            settings,
            hub,
            store_thread,
            UsageTracker::default(),
            limit_stops,
        )
        .await
        .unwrap();
        Self {
            actor,
            thread_id,
            root,
            store_runner,
        }
    }

    async fn attached_reply(&mut self) -> Completion {
        self.attached_reply_for(&self.thread_id.clone()).await
    }

    async fn attached_reply_for(&mut self, thread_id: &ThreadId) -> Completion {
        loop {
            self.actor.attached(thread_id, None).await.unwrap();
            let done = self
                .completion(|done| {
                    matches!(
                        done,
                        Done::Server(ServerDone::Connected { .. }) | Done::Attached { .. }
                    )
                })
                .await;
            if matches!(done.done, Done::Attached { .. }) {
                return done;
            }
            done.apply(&mut self.actor).await;
        }
    }

    async fn send(&mut self, thread_id: &ThreadId, message_id: &MessageId) {
        queue::send(
            &mut self.actor,
            thread_id,
            message_id.clone(),
            vec![MessageInput::Text {
                text: RequiredText::new("work").unwrap(),
            }],
            MessageOrigin::User,
        )
        .await
        .unwrap();
    }

    async fn completion(&mut self, matches: impl Fn(&Done) -> bool) -> Completion {
        loop {
            let completion = tokio::time::timeout(WAIT, self.actor.completions.recv())
                .await
                .unwrap()
                .unwrap();
            if matches(&completion.done) {
                return completion;
            }
            completion.apply(&mut self.actor).await;
        }
    }

    fn key(&self) -> ServerKey {
        ServerKey::Thread(self.thread_id.clone())
    }

    fn codex(&self, key: &ServerKey) -> Codex {
        self.actor
            .servers
            .codex(key)
            .expect("the fake is connected")
    }

    async fn exit(&mut self) {
        let key = self.key();
        self.codex(&key).close().await;
        loop {
            let frame = tokio::time::timeout(WAIT, self.actor.frames.recv())
                .await
                .unwrap()
                .expect("the actor holds a sender");
            let exited = frame.key == key && matches!(frame.incoming, Incoming::Exited(_));
            if frame.generation == self.actor.servers.generation(&frame.key) {
                self.actor.on_incoming(frame.key, frame.incoming).await;
            }
            if exited {
                return;
            }
        }
    }

    async fn apply_incoming_until(&mut self, matches: impl Fn(&Incoming) -> bool) {
        let key = self.key();
        loop {
            let frame = tokio::time::timeout(WAIT, self.actor.frames.recv())
                .await
                .unwrap()
                .expect("the actor holds a sender");
            let matched = frame.key == key && matches(&frame.incoming);
            if frame.generation == self.actor.servers.generation(&frame.key) {
                self.actor.on_incoming(frame.key, frame.incoming).await;
            }
            if matched {
                return;
            }
        }
    }

    fn native_id(&self) -> String {
        self.actor.threads[&self.thread_id]
            .native_id()
            .expect("the thread is attached")
            .to_owned()
    }

    async fn emit(&self, method: &str, params: serde_json::Value) {
        self.control("test/emit", json!({ "method": method, "params": params }))
            .await;
    }

    fn database(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(self.root.path().join("kratos/kratos.db")).unwrap()
    }

    async fn details(&self) -> kratos_protocol::ThreadDetails {
        let thread_id = self.thread_id.clone();
        self.actor
            .store
            .call(move |store| store.thread_details(&thread_id))
            .await
            .unwrap()
    }

    async fn control(&self, method: &str, params: serde_json::Value) -> serde_json::Value {
        self.control_on(&self.key(), method, params).await
    }

    async fn control_on(
        &self,
        key: &ServerKey,
        method: &str,
        params: serde_json::Value,
    ) -> serde_json::Value {
        self.codex(key)
            .request_value(method, params, WAIT)
            .await
            .unwrap()
    }

    async fn held(&self, method: &str) {
        tokio::time::timeout(WAIT, async {
            loop {
                let held = self.control("test/turnRequests", json!({})).await;
                if held
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|request| request["method"] == method)
                {
                    return;
                }
            }
        })
        .await
        .expect("the fake holds the request");
    }

    async fn close(mut self) {
        self.actor.shutdown().await;
        drop(self.actor);
        tokio::task::spawn_blocking(move || {
            self.store_runner.join().unwrap();
            drop(self.root);
        })
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn resume_and_continuation_name_the_action_for_the_blocking_message() {
    for (status, expected) in [
        (
            MessageStatus::Failed {
                error: "refused".into(),
            },
            "Retry or remove message held",
        ),
        (
            MessageStatus::Unknown {
                error: "lost".into(),
            },
            "Discard message held",
        ),
    ] {
        let mut harness = Harness::start().await;
        let message_id = MessageId::new("held".into());
        harness.send(&harness.thread_id.clone(), &message_id).await;
        harness
            .actor
            .write(&harness.thread_id, move |write| {
                write.set_message_status(&message_id, MessageStatus::Submitting)?;
                write.set_message_status(&message_id, status)
            })
            .await
            .unwrap();

        let result = queue::resume(&mut harness.actor, &harness.thread_id).await;
        let continued = queue::continue_thread(
            &mut harness.actor,
            &harness.thread_id,
            kratos_protocol::ContinuationId::new("held-continuation".into()),
        )
        .await
        .unwrap();

        harness.close().await;
        let Err(ProviderError::Conflict(error)) = result else {
            panic!("a held message must refuse resumption")
        };
        assert_eq!(error, format!("{expected} before resuming"));
        assert!(
            matches!(continued, super::super::Continued::NeedsUser(ref why) if why == expected),
            "{continued:?}"
        );
    }
}

#[tokio::test]
async fn an_unavailable_connection_keeps_an_existing_usage_pause() {
    let mut harness = Harness::start().await;
    let thread_id = harness.thread_id.clone();
    harness
        .send(&thread_id, &MessageId::new("waiting".into()))
        .await;
    let pause = kratos_protocol::PauseReason::UsageLimit {
        turn_id: TurnId::new("limited".into()),
        resets_at: None,
    };
    let expected = pause.clone();
    harness
        .actor
        .write(&thread_id, move |write| write.pause(pause))
        .await
        .unwrap();

    harness
        .actor
        .on_connected(
            ServerKey::Thread(thread_id.clone()),
            Err(StartError::Connect(
                kratos_codex_client::ConnectError::NotFound("missing-codex".into()),
            )),
        )
        .await;

    let paused = harness
        .actor
        .store
        .call(move |store| store.thread_details(&thread_id).unwrap().paused)
        .await;
    harness.close().await;
    assert_eq!(paused, Some(expected));
}

#[tokio::test]
async fn an_attach_reply_after_exit_does_not_load_a_dead_process() {
    let mut harness = Harness::start().await;
    let old_reply = harness.attached_reply().await;

    harness.exit().await;
    old_reply.apply(&mut harness.actor).await;

    let thread_id = harness.thread_id.clone();
    let native_id = harness
        .actor
        .store
        .call(move |store| store.provider_thread(&thread_id).unwrap().native_id)
        .await;
    harness.close().await;
    assert_eq!(
        native_id, None,
        "the dead process cannot begin a provider session"
    );
}

#[tokio::test]
async fn an_old_attach_reply_does_not_detach_a_replacement_process() {
    let mut harness = Harness::start().await;
    let old_reply = harness.attached_reply().await;
    harness.exit().await;
    let key = harness.key();
    harness.actor.servers.slot(&key).restarts = Default::default();
    let new_reply = harness.attached_reply().await;
    new_reply.apply(&mut harness.actor).await;
    let native_id = harness.actor.threads[&harness.thread_id]
        .native_id()
        .unwrap()
        .to_owned();

    old_reply.apply(&mut harness.actor).await;

    let loaded = harness.actor.threads[&harness.thread_id]
        .native_id()
        .map(str::to_owned);
    let attached = harness
        .actor
        .attached(&harness.thread_id, None)
        .await
        .unwrap();
    harness.close().await;
    assert_eq!(loaded, Some(native_id.clone()));
    assert_eq!(attached, Some(native_id));
}

#[tokio::test]
async fn a_quick_exit_pauses_waiting_attachment_under_restart_backoff() {
    let mut harness = Harness::start().await;
    let message_id = MessageId::new("waiting".into());
    harness.send(&harness.thread_id.clone(), &message_id).await;
    let old_reply = harness.attached_reply().await;

    harness.exit().await;
    old_reply.apply(&mut harness.actor).await;

    let message = harness
        .actor
        .message(&harness.thread_id, &message_id)
        .await
        .unwrap();
    let thread_id = harness.thread_id.clone();
    let details = harness
        .actor
        .store
        .call(move |store| store.thread_details(&thread_id))
        .await
        .unwrap();
    let thread_id = harness.thread_id.clone();
    let native_id = harness
        .actor
        .store
        .call(move |store| store.provider_thread(&thread_id).unwrap().native_id)
        .await;
    harness.close().await;
    assert_eq!(message.status, MessageStatus::Queued);
    assert!(
        matches!(
            details.paused,
            Some(kratos_protocol::PauseReason::Unavailable { .. })
        ),
        "{:?}",
        details.paused
    );
    assert_eq!(details.running_turn, None);
    assert_eq!(
        native_id, None,
        "the stale attach cannot begin a provider session"
    );
}

#[tokio::test]
async fn exit_settles_a_pending_start_and_its_stop_without_waiting_for_a_reply() {
    let mut harness = Harness::start().await;
    let attached = harness.attached_reply().await;
    attached.apply(&mut harness.actor).await;
    let message_id = MessageId::new("pending".into());
    harness.send(&harness.thread_id.clone(), &message_id).await;
    harness.actor.dispatch(&harness.thread_id).await;
    harness.held("turn/start").await;
    let (reply, mut stopped) = oneshot::channel();
    harness.actor.stop(&harness.thread_id, reply).await;

    harness.exit().await;

    let message = harness
        .actor
        .message(&harness.thread_id, &message_id)
        .await
        .unwrap();
    let stopped = stopped.try_recv();
    harness
        .actor
        .write(&harness.thread_id, move |write| {
            write.set_message_status(&message_id, MessageStatus::Cancelled)?;
            write.resume()
        })
        .await
        .unwrap();
    let key = harness.key();
    harness.actor.servers.slot(&key).restarts = Default::default();
    let replacement = MessageId::new("after-exit".into());
    harness.send(&harness.thread_id.clone(), &replacement).await;
    let attached = harness.attached_reply().await;
    attached.apply(&mut harness.actor).await;
    harness.held("turn/start").await;
    let requests = harness.control("test/turnRequests", json!({})).await;
    harness.close().await;
    assert!(
        matches!(message.status, MessageStatus::Unknown { .. }),
        "{:?}",
        message.status
    );
    assert!(matches!(stopped, Ok(Ok(()))), "{stopped:?}");
    assert!(
        requests
            .as_array()
            .unwrap()
            .iter()
            .any(|request| request["method"] == "turn/start"
                && request["params"]["clientUserMessageId"] == replacement.as_str()),
        "{requests:?}"
    );
}

#[tokio::test]
async fn a_start_reply_after_exit_cannot_accept_a_message_or_start_a_turn() {
    let mut harness = Harness::start().await;
    let attached = harness.attached_reply().await;
    attached.apply(&mut harness.actor).await;
    let message_id = MessageId::new("pending".into());
    harness.send(&harness.thread_id.clone(), &message_id).await;
    harness.actor.dispatch(&harness.thread_id).await;
    harness.held("turn/start").await;
    harness.control("test/settleTurn", json!({
        "method": "turn/start", "result": { "turn": { "id": "old-turn", "items": [], "status": "inProgress" } },
    })).await;
    let old_reply = harness
        .completion(|done| matches!(done, Done::Turn(TurnDone::StartAnswered { .. })))
        .await;

    harness.exit().await;
    old_reply.apply(&mut harness.actor).await;

    let message = harness
        .actor
        .message(&harness.thread_id, &message_id)
        .await
        .unwrap();
    let thread_id = harness.thread_id.clone();
    let details = harness
        .actor
        .store
        .call(move |store| store.thread_details(&thread_id))
        .await
        .unwrap();
    harness.close().await;
    assert!(
        matches!(message.status, MessageStatus::Unknown { .. }),
        "{:?}",
        message.status
    );
    assert_eq!(details.running_turn, None);
}

async fn pending_steer() -> (Harness, MessageId) {
    let mut harness = Harness::start().await;
    let attached = harness.attached_reply().await;
    attached.apply(&mut harness.actor).await;
    let first = MessageId::new("first".into());
    harness.send(&harness.thread_id.clone(), &first).await;
    harness.actor.dispatch(&harness.thread_id).await;
    harness.held("turn/start").await;
    harness.control("test/settleTurn", json!({
        "method": "turn/start", "result": { "turn": { "id": "old-turn", "items": [], "status": "inProgress" } },
    })).await;
    harness
        .completion(|done| matches!(done, Done::Turn(TurnDone::StartAnswered { .. })))
        .await
        .apply(&mut harness.actor)
        .await;
    let message_id = MessageId::new("steer".into());
    harness.send(&harness.thread_id.clone(), &message_id).await;
    harness
        .actor
        .steer(&harness.thread_id, message_id.clone())
        .await
        .unwrap();
    harness.held("turn/steer").await;

    (harness, message_id)
}

#[tokio::test]
async fn exit_settles_a_pending_steer_without_waiting_for_a_reply() {
    let (mut harness, message_id) = pending_steer().await;

    harness.exit().await;

    let message = harness
        .actor
        .message(&harness.thread_id, &message_id)
        .await
        .unwrap();
    let thread_id = harness.thread_id.clone();
    let running = harness
        .actor
        .store
        .call(move |store| store.thread_details(&thread_id).unwrap().running_turn)
        .await;
    harness.close().await;
    assert!(
        matches!(message.status, MessageStatus::Unknown { .. }),
        "{:?}",
        message.status
    );
    assert_eq!(running, None, "process exit ends the steered turn");
}

#[tokio::test]
async fn exit_settlement_rolls_back_the_turn_if_the_steer_cannot_be_settled() {
    let (mut harness, message_id) = pending_steer().await;
    rusqlite::Connection::open(harness.root.path().join("kratos/kratos.db"))
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER refuse_uncertain BEFORE UPDATE OF status ON thread_messages
             WHEN NEW.status = 'unknown' BEGIN SELECT RAISE(ABORT, 'refuse uncertain'); END;",
        )
        .unwrap();

    harness.exit().await;

    let thread_id = harness.thread_id.clone();
    let details = harness
        .actor
        .store
        .call(move |store| store.thread_details(&thread_id))
        .await
        .unwrap();
    let message = harness
        .actor
        .message(&harness.thread_id, &message_id)
        .await
        .unwrap();
    harness.close().await;
    assert_eq!(details.running_turn, Some(TurnId::new("old-turn".into())));
    assert_eq!(details.paused, None);
    assert_eq!(message.status, MessageStatus::Submitting);
}

#[tokio::test]
async fn a_finished_command_answers_without_an_actor_update() {
    let mut harness = Harness::start().await;
    let attached = harness.attached_reply().await;
    attached.apply(&mut harness.actor).await;
    let (reply, ran) = oneshot::channel();
    harness
        .actor
        .on_command(Command::Deferrable(DeferrableCommand::Run {
            thread_id: harness.thread_id.clone(),
            command: vec!["echo".into(), "work".into()],
            timeout: WAIT,
            reply,
        }))
        .await;
    harness.held("command/exec").await;
    harness.control("test/settleTurn", json!({
        "method": "command/exec", "result": { "exitCode": 0, "stdout": "work", "stderr": "" },
    })).await;

    let result = tokio::time::timeout(WAIT, ran).await;
    harness.close().await;

    let result = result
        .expect("a command result does not require an actor update")
        .unwrap()
        .unwrap();
    assert_eq!(
        serde_json::to_value(result).unwrap(),
        json!({"kind": "exited", "exitCode": 0, "stdout": "work", "stderr": ""})
    );
}

#[tokio::test]
async fn a_late_steer_cannot_close_a_replacement_process() {
    let (mut harness, message_id) = pending_steer().await;
    harness
        .control(
            "test/settleTurn",
            json!({ "method": "turn/steer", "result": { "turnId": "old-turn" } }),
        )
        .await;
    let old_reply = harness
        .completion(|done| matches!(done, Done::Turn(TurnDone::Steered { .. })))
        .await;
    harness.exit().await;
    let key = harness.key();
    harness.actor.servers.slot(&key).restarts = Default::default();
    let settled = message_id.clone();
    harness
        .actor
        .write(&harness.thread_id, move |write| {
            write.set_message_status(&settled, MessageStatus::Cancelled)?;
            write.resume()
        })
        .await
        .unwrap();
    let replacement = MessageId::new("replacement".into());
    harness.send(&harness.thread_id.clone(), &replacement).await;
    let attached = harness.attached_reply().await;
    attached.apply(&mut harness.actor).await;
    harness.held("turn/start").await;
    harness
        .control(
            "test/settleTurn",
            json!({ "method": "turn/start", "result": {
        "turn": { "id": "replacement-turn", "items": [], "status": "inProgress" }
    } }),
        )
        .await;
    harness
        .completion(|done| matches!(done, Done::Turn(TurnDone::StartAnswered { .. })))
        .await
        .apply(&mut harness.actor)
        .await;
    let pid = harness
        .control("test/pid", json!({}))
        .await
        .as_u64()
        .unwrap() as u32;
    rusqlite::Connection::open(harness.root.path().join("kratos/kratos.db"))
        .unwrap()
        .execute_batch("DROP TABLE thread_messages")
        .unwrap();

    old_reply.apply(&mut harness.actor).await;

    let running = fake_agents::process_is_running(pid);
    harness.close().await;
    assert!(running, "the old steer closed replacement process {pid}");
}

#[tokio::test]
async fn a_late_stop_answers_its_waiter() {
    let (mut harness, _) = pending_steer().await;
    let (reply, stopped) = oneshot::channel();
    harness.actor.stop(&harness.thread_id, reply).await;
    harness.held("turn/interrupt").await;
    harness
        .control(
            "test/settleTurn",
            json!({ "method": "turn/interrupt", "code": -32000, "error": "old interrupt refused" }),
        )
        .await;
    let old_reply = harness
        .completion(|done| matches!(done, Done::Turn(TurnDone::Interrupted { .. })))
        .await;

    harness.exit().await;
    old_reply.apply(&mut harness.actor).await;

    let result = stopped.await.unwrap();
    harness.close().await;
    assert!(result.is_ok(), "{result:?}");
}

#[tokio::test]
async fn a_late_delivery_check_cannot_accept_an_uncertain_message() {
    let (mut harness, message_id) = pending_steer().await;
    harness
        .control(
            "test/settleTurn",
            json!({ "method": "turn/steer", "result": { "turnId": "old-turn" } }),
        )
        .await;
    let mut steer = harness
        .completion(|done| matches!(done, Done::Turn(TurnDone::Steered { .. })))
        .await;
    let Done::Turn(TurnDone::Steered { result, .. }) = &mut steer.done else {
        unreachable!("the completion predicate selected a steer")
    };
    *result = Err(RequestError::Rpc {
        code: -32000,
        message: "acknowledgement lost".into(),
    });
    steer.apply(&mut harness.actor).await;
    let old_reply = harness
        .completion(|done| matches!(done, Done::Turn(TurnDone::DeliveryChecked { .. })))
        .await;
    assert!(matches!(
        &old_reply.done,
        Done::Turn(TurnDone::DeliveryChecked { found: Some(_), .. })
    ));

    harness.exit().await;
    old_reply.apply(&mut harness.actor).await;

    let message = harness
        .actor
        .message(&harness.thread_id, &message_id)
        .await
        .unwrap();
    harness.close().await;
    assert!(
        matches!(message.status, MessageStatus::Unknown { .. }),
        "{:?}",
        message.status
    );
}

#[tokio::test]
async fn a_late_discard_cannot_cancel_an_uncertain_message() {
    let mut harness = Harness::start().await;
    let attached = harness.attached_reply().await;
    attached.apply(&mut harness.actor).await;
    let message_id = MessageId::new("uncertain".into());
    harness.send(&harness.thread_id.clone(), &message_id).await;
    let uncertain = message_id.clone();
    harness
        .actor
        .write(&harness.thread_id, move |write| {
            write.set_message_status(&uncertain, MessageStatus::Submitting)?;
            queue::mark_uncertain(write, uncertain, "lost acknowledgement".into())
        })
        .await
        .unwrap();
    let (reply, discarded) = oneshot::channel();
    harness
        .actor
        .discard(harness.thread_id.clone(), message_id.clone(), reply)
        .await;
    let old_reply = harness
        .completion(|done| matches!(done, Done::HistoryForDiscard { .. }))
        .await;

    harness.exit().await;
    old_reply.apply(&mut harness.actor).await;

    let result = discarded.await.unwrap();
    let message = harness
        .actor
        .message(&harness.thread_id, &message_id)
        .await
        .unwrap();
    harness.close().await;
    assert!(
        matches!(result, Err(ProviderError::Unavailable(_))),
        "{result:?}"
    );
    assert!(
        matches!(message.status, MessageStatus::Unknown { .. }),
        "{:?}",
        message.status
    );
}

#[tokio::test]
async fn the_idle_check_asks_a_server_found_busy_again_after_another_idle_time() {
    use crate::providers::codex::servers::{THREAD_IDLE_CLOSE, TerminalCheck};

    let mut harness = Harness::start().await;
    harness
        .attached_reply()
        .await
        .apply(&mut harness.actor)
        .await;
    let key = harness.key();
    let terminal = json!({ "command": "npm run dev", "cwd": "/project", "itemId": "item-1",
                           "processId": "process-1" });
    harness
        .control(
            "test/backgroundTerminals",
            json!({ "terminals": [terminal] }),
        )
        .await;
    let past_idle = || Instant::now() + THREAD_IDLE_CLOSE + Duration::from_secs(1);
    let check = |harness: &Harness| {
        harness
            .actor
            .servers
            .running(&key)
            .map(|running| running.terminal_check)
    };

    harness.actor.retire_idle(past_idle());
    harness
        .completion(|done| matches!(done, Done::Server(ServerDone::Quiet { .. })))
        .await
        .apply(&mut harness.actor)
        .await;
    assert_eq!(check(&harness), Some(TerminalCheck::KeepAlive));

    harness
        .actor
        .retire_idle(Instant::now() + Duration::from_secs(60));
    assert_eq!(
        check(&harness),
        Some(TerminalCheck::KeepAlive),
        "asked again before another idle time"
    );

    harness
        .control("test/backgroundTerminals", json!({ "terminals": [] }))
        .await;
    harness.actor.retire_idle(past_idle());
    assert_eq!(
        check(&harness),
        Some(TerminalCheck::Asking),
        "not asked again after another idle time"
    );
    let quiet = harness
        .completion(|done| matches!(done, Done::Server(ServerDone::Quiet { .. })))
        .await;
    assert_eq!(
        harness
            .control("test/backgroundTerminalLists", json!({}))
            .await,
        json!(2)
    );
    quiet.apply(&mut harness.actor).await;
    loop {
        let frame = tokio::time::timeout(WAIT, harness.actor.frames.recv())
            .await
            .expect("the quiet server closes")
            .expect("the actor holds a sender");
        if frame.key == key && matches!(frame.incoming, Incoming::Exited(_)) {
            break;
        }
    }
    harness.close().await;
}

#[tokio::test]
async fn close_archived_cancels_a_starting_server_and_waits_for_it_to_close() {
    let mut harness = Harness::start().await;
    let key = harness.key();
    assert!(harness.actor.connection(&key).unwrap().is_none());

    let (reply_tx, mut reply_rx) = oneshot::channel();
    harness
        .actor
        .close_archived(&harness.thread_id.clone(), reply_tx);
    tokio::task::yield_now().await;
    assert!(
        matches!(
            reply_rx.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ),
        "close_archived must wait until the starting Codex process connects and closes"
    );

    let done = harness
        .completion(|done| matches!(done, Done::Server(ServerDone::Connected { .. })))
        .await;
    done.apply(&mut harness.actor).await;

    let closed = tokio::time::timeout(WAIT, reply_rx)
        .await
        .expect("close_archived replies after closing the connected process")
        .unwrap();
    assert!(closed.is_ok(), "{closed:?}");
    assert!(harness.actor.servers.codex(&key).is_none());
    assert!(harness.actor.servers.get(&key).is_none());
    harness.close().await;
}

#[tokio::test]
async fn close_archived_removes_a_queued_thread_from_the_wait_queue() {
    let mut harness = Harness::start().await;
    let key = harness.key();
    harness.actor.servers.wait(&key);
    assert!(harness.actor.servers.waits(&key));

    let (reply_tx, reply_rx) = oneshot::channel();
    harness
        .actor
        .close_archived(&harness.thread_id.clone(), reply_tx);

    let closed = tokio::time::timeout(WAIT, reply_rx)
        .await
        .expect("close_archived replies for a queued thread")
        .unwrap();
    assert!(closed.is_ok(), "{closed:?}");
    assert!(!harness.actor.servers.waits(&key));
    harness.close().await;
}

#[tokio::test]
async fn stop_server_moves_dying_process_out_of_up_state() {
    let mut harness = Harness::start().await;
    harness
        .attached_reply()
        .await
        .apply(&mut harness.actor)
        .await;
    let key = harness.key();

    harness.actor.stop_server(&key, "write failed").await;

    assert!(
        harness.actor.servers.codex(&key).is_none(),
        "dying server must no longer be returned by codex()"
    );
    assert!(
        harness.actor.servers.any_up().is_none(),
        "dying server must no longer be returned by any_up()"
    );
    harness.close().await;
}

#[tokio::test]
async fn a_stop_timeout_kill_starts_no_restart_backoff() {
    let mut harness = Harness::start().await;
    harness
        .attached_reply()
        .await
        .apply(&mut harness.actor)
        .await;
    let message_id = MessageId::new("hung".into());
    harness.send(&harness.thread_id.clone(), &message_id).await;
    harness.actor.dispatch(&harness.thread_id).await;
    harness.held("turn/start").await;
    harness
        .control(
            "test/settleTurn",
            json!({
                "method": "turn/start",
                "result": { "turn": { "id": "hung-turn", "items": [], "status": "inProgress" } },
            }),
        )
        .await;
    harness
        .completion(|done| matches!(done, Done::Turn(TurnDone::StartAnswered { .. })))
        .await
        .apply(&mut harness.actor)
        .await;
    let (stop_tx, _stop_rx) = oneshot::channel();
    harness.actor.stop(&harness.thread_id, stop_tx).await;
    let stop_id =
        harness.actor.threads[&harness.thread_id]
            .attached()
            .and_then(|attached| match &attached.turn {
                crate::providers::codex::threads::TurnState::Running {
                    work:
                        crate::providers::codex::threads::TurnWork {
                            stop:
                                crate::providers::codex::threads::StopRequest::Requested {
                                    stop_id, ..
                                },
                            ..
                        },
                    ..
                } => Some(*stop_id),
                _ => None,
            })
            .expect("stop armed a stop_id");

    let key = harness.key();
    harness
        .actor
        .on_stop_expired(&harness.thread_id.clone(), stop_id);
    loop {
        let frame = tokio::time::timeout(WAIT, harness.actor.frames.recv())
            .await
            .expect("terminated server exits")
            .expect("actor holds a sender");
        let exited = frame.key == key && matches!(frame.incoming, Incoming::Exited(_));
        if frame.generation == harness.actor.servers.generation(&frame.key) {
            harness.actor.on_incoming(frame.key, frame.incoming).await;
        }
        if exited {
            break;
        }
    }

    let in_backoff = harness
        .actor
        .servers
        .get(&key)
        .is_some_and(|slot| slot.restarts.in_backoff());
    harness.close().await;
    assert!(
        !in_backoff,
        "a kill after a stop timeout is not a failed start, so no restart backoff follows"
    );
}

#[tokio::test]
async fn archived_closing_refuses_deferred_commands_and_never_respawns_on_exit() {
    let mut harness = Harness::start().await;
    harness
        .attached_reply()
        .await
        .apply(&mut harness.actor)
        .await;
    let message_id = MessageId::new("uncertain".into());
    harness.send(&harness.thread_id.clone(), &message_id).await;
    let uncertain = message_id.clone();
    harness
        .actor
        .write(&harness.thread_id, move |write| {
            write.set_message_status(&uncertain, MessageStatus::Submitting)?;
            queue::mark_uncertain(write, uncertain, "lost".into())
        })
        .await
        .unwrap();
    let key = harness.key();

    let (close_tx, close_rx) = oneshot::channel();
    harness
        .actor
        .close_archived(&harness.thread_id.clone(), close_tx);

    let (skills_tx, mut skills_rx) = oneshot::channel();
    harness
        .actor
        .on_command(Command::Deferrable(DeferrableCommand::Skills {
            thread_id: harness.thread_id.clone(),
            reply: skills_tx,
        }))
        .await;
    let (run_tx, mut run_rx) = oneshot::channel();
    harness
        .actor
        .on_command(Command::Deferrable(DeferrableCommand::Run {
            thread_id: harness.thread_id.clone(),
            command: vec!["echo".into()],
            timeout: WAIT,
            reply: run_tx,
        }))
        .await;
    let (discard_tx, mut discard_rx) = oneshot::channel();
    harness
        .actor
        .on_command(Command::Deferrable(DeferrableCommand::Discard {
            thread_id: harness.thread_id.clone(),
            message_id,
            reply: discard_tx,
        }))
        .await;

    let skills_reply = skills_rx.try_recv();
    let run_reply = run_rx.try_recv();
    let discard_reply = discard_rx.try_recv();

    loop {
        let frame = tokio::time::timeout(WAIT, harness.actor.frames.recv())
            .await
            .expect("archived server exits")
            .expect("actor holds a sender");
        let exited = frame.key == key && matches!(frame.incoming, Incoming::Exited(_));
        if frame.generation == harness.actor.servers.generation(&frame.key) {
            harness.actor.on_incoming(frame.key, frame.incoming).await;
        }
        if exited {
            break;
        }
    }
    tokio::time::timeout(WAIT, close_rx)
        .await
        .unwrap()
        .unwrap()
        .unwrap();

    let slot_after_exit = harness.actor.servers.get(&key).is_some();
    let waits_after_exit = harness.actor.servers.waits(&key);
    harness.close().await;

    assert!(
        matches!(skills_reply, Ok(Err(ProviderError::Conflict(_)))),
        "skills must be refused immediately while archived-closing: {skills_reply:?}"
    );
    assert!(
        matches!(run_reply, Ok(Err(ProviderError::Conflict(_)))),
        "run must be refused immediately while archived-closing: {run_reply:?}"
    );
    assert!(
        matches!(discard_reply, Ok(Err(ProviderError::Conflict(_)))),
        "discard must be refused immediately while archived-closing: {discard_reply:?}"
    );
    assert!(!waits_after_exit, "archived slot must not be re-queued");
    assert!(
        !slot_after_exit,
        "archived slot must not respawn after exit"
    );
}

#[tokio::test]
async fn late_quiet_reply_does_not_mark_closing_server_keep_alive() {
    use crate::providers::codex::servers::THREAD_IDLE_CLOSE;

    let mut harness = Harness::start().await;
    harness
        .attached_reply()
        .await
        .apply(&mut harness.actor)
        .await;
    let key = harness.key();
    let terminal = json!({ "command": "npm run dev", "cwd": "/project", "itemId": "item-1",
                           "processId": "process-1" });
    harness
        .control(
            "test/backgroundTerminals",
            json!({ "terminals": [terminal] }),
        )
        .await;

    harness
        .actor
        .retire_idle(Instant::now() + THREAD_IDLE_CLOSE + Duration::from_secs(1));
    let late_quiet = harness
        .completion(|done| matches!(done, Done::Server(ServerDone::Quiet { .. })))
        .await;

    let (close_tx, close_rx) = oneshot::channel();
    harness
        .actor
        .close_archived(&harness.thread_id.clone(), close_tx);
    late_quiet.apply(&mut harness.actor).await;

    let terminal_check = harness
        .actor
        .servers
        .running(&key)
        .map(|running| running.terminal_check);
    tokio::time::timeout(WAIT, close_rx)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    harness.close().await;
    assert_eq!(
        terminal_check, None,
        "a closing server cannot hold a TerminalCheck or be marked KeepAlive by a late Done::Quiet"
    );
}

#[tokio::test]
async fn close_all_answers_starting_then_archived_waiters() {
    let mut harness = Harness::start().await;
    let key = harness.key();
    assert!(harness.actor.connection(&key).unwrap().is_none());

    let (close_tx, mut close_rx) = oneshot::channel();
    harness
        .actor
        .close_archived(&harness.thread_id.clone(), close_tx);

    harness.actor.shutdown().await;

    let answer = close_rx.try_recv();
    harness.close().await;
    assert!(
        matches!(answer, Ok(Ok(()))),
        "close_all must finish pending StartingThenArchived and answer its waiters: {answer:?}"
    );
}

async fn starting_turn() -> (Harness, MessageId) {
    let mut harness = Harness::start().await;
    harness
        .attached_reply()
        .await
        .apply(&mut harness.actor)
        .await;
    let message_id = MessageId::new("first".into());
    harness.send(&harness.thread_id.clone(), &message_id).await;
    harness.actor.dispatch(&harness.thread_id).await;
    harness.held("turn/start").await;
    (harness, message_id)
}

async fn answer_start(harness: &mut Harness, turn_id: &str) {
    harness
        .control(
            "test/settleTurn",
            json!({ "method": "turn/start", "result": {
                "turn": { "id": turn_id, "items": [], "status": "inProgress" }
            } }),
        )
        .await;
    harness
        .completion(|done| matches!(done, Done::Turn(TurnDone::StartAnswered { .. })))
        .await
        .apply(&mut harness.actor)
        .await;
}

fn is_turn_completed(incoming: &Incoming) -> bool {
    matches!(
        incoming,
        Incoming::Notification(kratos_codex_client::Notification::TurnCompleted(_))
    )
}

#[tokio::test]
async fn a_start_whose_acceptance_is_not_recorded_settles_its_message_and_stop_on_exit() {
    let (mut harness, message_id) = starting_turn().await;
    let (reply, mut stopped) = oneshot::channel();
    harness.actor.stop(&harness.thread_id, reply).await;
    let database = harness.database();
    database
        .execute_batch(
            "CREATE TRIGGER refuse_accepted BEFORE UPDATE OF status ON thread_messages
             WHEN NEW.status = 'accepted' BEGIN SELECT RAISE(ABORT, 'refuse accepted'); END;",
        )
        .unwrap();

    answer_start(&mut harness, "unrecorded-turn").await;
    database
        .execute_batch("DROP TRIGGER refuse_accepted")
        .unwrap();
    harness
        .apply_incoming_until(|incoming| matches!(incoming, Incoming::Exited(_)))
        .await;

    let message = harness
        .actor
        .message(&harness.thread_id, &message_id)
        .await
        .unwrap();
    let details = harness.details().await;
    let stopped = stopped.try_recv();
    harness.close().await;
    assert!(
        matches!(message.status, MessageStatus::Unknown { .. })
            && details.running_turn.is_none()
            && matches!(stopped, Ok(Ok(()))),
        "message {:?}, running turn {:?}, stop {stopped:?}",
        message.status,
        details.running_turn
    );
}

#[tokio::test]
async fn a_turn_end_that_is_not_recorded_is_settled_when_codex_exits() {
    let (mut harness, _) = starting_turn().await;
    answer_start(&mut harness, "turn-1").await;
    let native_id = harness.native_id();
    harness
        .control(
            "test/ask",
            json!({ "requestId": "ask-1", "method": "item/commandExecution/requestApproval",
                    "params": { "threadId": native_id, "turnId": "turn-1", "itemId": "item-1",
                                "startedAtMs": 0, "command": "ls", "cwd": "/work" } }),
        )
        .await;
    harness
        .apply_incoming_until(|incoming| matches!(incoming, Incoming::Request(_)))
        .await;
    let waiting_before = harness.details().await.approvals.len();
    let database = harness.database();
    database
        .execute_batch(
            "CREATE TRIGGER refuse_turn_end BEFORE UPDATE OF running_turn ON threads
             WHEN NEW.running_turn IS NULL BEGIN SELECT RAISE(ABORT, 'refuse turn end'); END;",
        )
        .unwrap();

    harness
        .emit(
            "turn/completed",
            json!({ "threadId": native_id,
                    "turn": { "id": "turn-1", "items": [], "status": "completed" } }),
        )
        .await;
    harness.apply_incoming_until(is_turn_completed).await;
    database
        .execute_batch("DROP TRIGGER refuse_turn_end")
        .unwrap();
    harness
        .apply_incoming_until(|incoming| matches!(incoming, Incoming::Exited(_)))
        .await;

    let details = harness.details().await;
    harness.close().await;
    assert_eq!(waiting_before, 1, "the approval waited on the user");
    assert!(
        details.running_turn.is_none() && details.approvals.is_empty(),
        "running turn {:?}, waiting approvals {}",
        details.running_turn,
        details.approvals.len()
    );
}

#[tokio::test]
async fn a_delivery_check_from_before_codex_closed_the_thread_cannot_accept_its_message() {
    let (mut harness, message_id) = pending_steer().await;
    let native_id = harness.native_id();
    harness
        .control(
            "test/settleTurn",
            json!({ "method": "turn/steer", "result": { "turnId": "old-turn" } }),
        )
        .await;
    let mut steer = harness
        .completion(|done| matches!(done, Done::Turn(TurnDone::Steered { .. })))
        .await;
    let Done::Turn(TurnDone::Steered { result, .. }) = &mut steer.done else {
        unreachable!("the completion predicate selected a steer")
    };
    *result = Err(RequestError::Rpc {
        code: -32000,
        message: "acknowledgement lost".into(),
    });
    steer.apply(&mut harness.actor).await;
    let old_check = harness
        .completion(|done| matches!(done, Done::Turn(TurnDone::DeliveryChecked { .. })))
        .await;

    harness
        .emit("thread/closed", json!({ "threadId": native_id }))
        .await;
    harness
        .apply_incoming_until(|incoming| {
            matches!(
                incoming,
                Incoming::Notification(kratos_codex_client::Notification::ThreadClosed(_))
            )
        })
        .await;
    old_check.apply(&mut harness.actor).await;

    let message = harness
        .actor
        .message(&harness.thread_id, &message_id)
        .await
        .unwrap();
    harness.close().await;
    assert!(
        matches!(message.status, MessageStatus::Unknown { .. }),
        "{:?}",
        message.status
    );
}

#[tokio::test]
async fn another_turn_s_completion_cannot_hide_the_starting_turn_s_early_completion() {
    let (mut harness, message_id) = starting_turn().await;
    let native_id = harness.native_id();
    for turn_id in ["new-turn", "other-turn"] {
        harness
            .emit(
                "turn/completed",
                json!({ "threadId": native_id,
                        "turn": { "id": turn_id, "items": [], "status": "completed" } }),
            )
            .await;
        harness.apply_incoming_until(is_turn_completed).await;
    }

    answer_start(&mut harness, "new-turn").await;

    let message = harness
        .actor
        .message(&harness.thread_id, &message_id)
        .await
        .unwrap();
    let details = harness.details().await;
    harness.close().await;
    assert_eq!(
        message.status,
        MessageStatus::Accepted {
            turn_id: TurnId::new("new-turn".into())
        }
    );
    assert_eq!(details.running_turn, None, "the new turn already finished");
}

#[tokio::test]
async fn record_turn_end_failure_preserves_completed_outcome_and_report_across_detach() {
    let (mut harness, _) = starting_turn().await;
    answer_start(&mut harness, "turn-bug2").await;
    let schema = json!({
        "type": "object",
        "properties": { "ok": { "type": "boolean" } },
        "required": ["ok"],
        "additionalProperties": false
    });
    let report_format: kratos_protocol::ReportFormat = serde_json::from_value(schema).unwrap();
    let thread = harness.actor.threads.get_mut(&harness.thread_id).unwrap();
    thread.settings.report_format = Some(report_format.clone());
    if let Some(turn_settings) = &mut thread.turn_settings {
        turn_settings.report_format = Some(report_format);
    }
    harness
        .actor
        .turn_work_mut(&harness.thread_id)
        .unwrap()
        .last_reply = Some(r#"{"ok":true}"#.to_owned());

    let database = harness.database();
    database
        .execute_batch(
            "CREATE TRIGGER refuse_turn_end BEFORE INSERT ON thread_events
             WHEN NEW.event LIKE '%turn_completed%'
             BEGIN SELECT RAISE(ABORT, 'refuse turn end'); END;",
        )
        .unwrap();
    let native_id = harness.native_id();
    harness
        .emit(
            "turn/completed",
            json!({ "threadId": native_id,
                    "turn": { "id": "turn-bug2", "items": [], "status": "completed" } }),
        )
        .await;
    harness.apply_incoming_until(is_turn_completed).await;
    database
        .execute_batch("DROP TRIGGER refuse_turn_end")
        .unwrap();
    assert!(matches!(
        harness.actor.threads[&harness.thread_id]
            .attached()
            .map(|attached| &attached.turn),
        Some(crate::providers::codex::threads::TurnState::EndNotRecorded(
            _
        ))
    ));

    harness
        .actor
        .detach(&harness.thread_id, "process exited")
        .await;

    let details = harness.details().await;
    let thread_id = harness.thread_id.clone();
    let events = harness
        .actor
        .store
        .call(move |store| {
            store.events_after(&thread_id, kratos_protocol::Seq::BEFORE_FIRST, 65_536)
        })
        .await
        .unwrap();
    harness.close().await;
    assert_eq!(details.running_turn, None);
    assert!(
        events.iter().any(|event| matches!(
            &event.event,
            kratos_protocol::ThreadEventBody::TurnCompleted {
                outcome: kratos_protocol::TurnOutcome::Completed,
                ..
            }
        )),
        "expected preserved Completed outcome in {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            &event.event,
            kratos_protocol::ThreadEventBody::ItemCompleted {
                item: kratos_protocol::AgentItem::Report { .. },
                ..
            }
        )),
        "expected preserved Report item in {events:?}"
    );
}

#[tokio::test]
async fn concurrent_stop_on_running_turn_sends_one_interrupt_and_wakes_both_waiters() {
    let (mut harness, _) = starting_turn().await;
    answer_start(&mut harness, "turn-bug6").await;
    let (reply_one, mut stopped_one) = oneshot::channel();
    let (reply_two, mut stopped_two) = oneshot::channel();

    harness.actor.stop(&harness.thread_id, reply_one).await;
    harness.actor.stop(&harness.thread_id, reply_two).await;
    harness.held("turn/interrupt").await;

    let requests = harness.control("test/turnRequests", json!({})).await;
    let interrupt_count = requests
        .as_array()
        .unwrap()
        .iter()
        .filter(|request| request["method"] == "turn/interrupt")
        .count();
    assert_eq!(interrupt_count, 1, "{requests:?}");

    harness
        .control(
            "test/settleTurn",
            json!({ "method": "turn/interrupt", "result": {} }),
        )
        .await;
    harness
        .completion(|done| matches!(done, Done::Turn(TurnDone::Interrupted { .. })))
        .await
        .apply(&mut harness.actor)
        .await;
    harness.close().await;
    assert!(
        matches!(stopped_one.try_recv(), Ok(Ok(()))),
        "{stopped_one:?}"
    );
    assert!(
        matches!(stopped_two.try_recv(), Ok(Ok(()))),
        "{stopped_two:?}"
    );
}
