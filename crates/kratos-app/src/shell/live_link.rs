use gpui::{AppContext as _, Context};
use kratos_api_client::Followed;
use kratos_protocol::{ApprovalDecision, ApprovalId};

use super::{EngineState, Shell};
use crate::{
    agent::Answer,
    attached,
    engine::{self, Engine},
    sample_data,
    threads::{Entry, Thread, ThreadId},
};

impl Shell {
    pub(super) fn find_engine(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |shell, cx| {
            let found = cx
                .background_spawn(async {
                    let engine = Engine::local()?;
                    let saved = engine.saved_threads();
                    Some((engine, saved))
                })
                .await;
            shell
                .update(cx, |shell, cx| {
                    match found {
                        Some((engine, saved)) => {
                            shell.engine = EngineState::Connected(engine);
                            match saved {
                                Ok(saved) if sample_data::uses_engine() => {
                                    shell.show_saved_threads(saved, cx);
                                }
                                Ok(_) => {}
                                Err(error) => {
                                    eprintln!(
                                        "kratos: the engine's threads were not loaded: {error}"
                                    );
                                }
                            }
                        }
                        None => shell.engine = EngineState::Unavailable,
                    }
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }

    fn show_saved_threads(&mut self, saved: Vec<engine::Saved>, cx: &mut Context<Self>) {
        let Some(engine) = self.engine.connected().cloned() else {
            return;
        };
        let samples: Vec<ThreadId> = self
            .threads
            .iter()
            .filter(|thread| thread.engine.is_none())
            .map(|thread| thread.id)
            .collect();
        self.threads.retain(|thread| thread.engine.is_some());
        for tab in &mut self.tabs {
            for &id in &samples {
                tab.forget(id);
            }
        }
        for saved in saved {
            let id = self.next_id;
            self.next_id += 1;
            let thread = engine::saved_thread(id, saved);
            let followed = thread.engine.clone().map(|remote| engine.follow(remote));
            self.threads.push(thread);
            if let Some(followed) = followed {
                self.follow_live(id, followed, cx);
            }
        }
    }

    pub(super) fn runs_live(&self, thread: &Thread) -> bool {
        self.engine.is_connected() && engine::order(thread).is_some()
    }

    pub(super) fn send_live(&mut self, id: ThreadId, cx: &mut Context<Self>) {
        let (Some(engine), Some(thread)) = (self.engine.connected().cloned(), self.thread(id))
        else {
            return;
        };
        let Some(text) = thread.entries.iter().rev().find_map(|entry| match entry {
            Entry::You { text, files } => Some(attached::prompt(text, files)),
            Entry::Agent(_) => None,
        }) else {
            return;
        };
        let Some(order) = engine::order(thread) else {
            return;
        };
        if let Some(thread) = self.thread_mut(id) {
            thread.sent_to_engine();
        }
        let Some(thread) = self.thread(id) else {
            return;
        };
        let existing = thread.engine.clone();
        let title = thread.title.to_string();
        let folder = self.project.clone();
        cx.spawn(async move |shell, cx| {
            let sent = cx
                .background_spawn({
                    let engine = engine.clone();
                    async move {
                        match existing {
                            Some(thread) => engine.send(&thread, &text).map(|()| None),
                            None => engine.start(&folder, &title, order, &text).map(Some),
                        }
                    }
                })
                .await;
            shell
                .update(cx, |shell, cx| {
                    match sent {
                        Ok(Some(started)) => {
                            if let Some(thread) = shell.thread_mut(id) {
                                thread.engine = Some(started.clone());
                            }
                            let followed = engine.follow(started);
                            shell.follow_live(id, followed, cx);
                        }
                        Ok(None) => {}
                        Err(error) => {
                            if let Some(thread) = shell.thread_mut(id) {
                                thread.send_failed(error.to_string().into());
                            }
                        }
                    }
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }

    fn follow_live(
        &mut self,
        id: ThreadId,
        followed: async_channel::Receiver<Followed>,
        cx: &mut Context<Self>,
    ) {
        let task = cx.spawn(async move |shell, cx| {
            while let Ok(first) = followed.recv().await {
                let mut batch = vec![first];
                while let Ok(more) = followed.try_recv() {
                    batch.push(more);
                }
                let updated = shell.update(cx, |shell, cx| {
                    shell.apply_live_events(id, batch);
                    cx.notify();
                });
                if updated.is_err() {
                    return;
                }
            }
        });
        self.following.insert(id, task);
    }

    fn apply_live_events(&mut self, id: ThreadId, batch: Vec<Followed>) {
        let on_screen = self.current().is_some_and(|thread| thread.id == id);
        let Some(thread) = self.thread_mut(id) else {
            return;
        };
        let changed = batch
            .into_iter()
            .fold(false, |changed, event| thread.follow(event) | changed);
        if changed && on_screen {
            self.transcript.scroll_to_bottom();
        }
    }

    pub(super) fn stop_live(&self, id: ThreadId, cx: &mut Context<Self>) {
        let (Some(engine), Some(thread)) = (
            self.engine.connected().cloned(),
            self.thread(id).and_then(|thread| thread.engine.clone()),
        ) else {
            return;
        };
        cx.background_spawn(async move {
            engine.stop(&thread).ok();
        })
        .detach();
    }

    pub(super) fn answer_live(
        &self,
        request: Option<ApprovalId>,
        answer: Answer,
        cx: &mut Context<Self>,
    ) {
        let (Some(engine), Some(approval)) = (self.engine.connected().cloned(), request) else {
            return;
        };
        let decision = match answer {
            Answer::Allow => ApprovalDecision::Accept,
            Answer::AlwaysAllow => ApprovalDecision::AcceptForSession,
            Answer::Deny => ApprovalDecision::Decline,
        };
        cx.background_spawn(async move {
            engine.decide(&approval, decision).ok();
        })
        .detach();
    }
}
