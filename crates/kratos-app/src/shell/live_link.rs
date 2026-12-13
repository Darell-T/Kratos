use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use gpui::{AppContext as _, AsyncApp, Context, SharedString, WeakEntity};
use kratos_api_client::{ClientError, EventSocket, Followed};
use kratos_protocol::{ApprovalDecision, ApprovalId, UsageReport};

use super::{EngineState, Shell, conversation::append_message};
use crate::{
    agent::{Answer, Status},
    engine::{self, Engine},
    threads::{Thread, ThreadId},
    usage,
};

const USAGE_EVERY: Duration = Duration::from_secs(60);

impl Shell {
    pub(super) fn find_engine(&mut self, cx: &mut Context<Self>) {
        if cfg!(test) {
            return;
        }
        cx.spawn(async move |shell, cx| {
            let found = cx
                .background_spawn(async {
                    let engine = Engine::local_or_launched()?;
                    let saved = engine.saved_threads();
                    Some((engine, saved))
                })
                .await;
            shell
                .update(cx, |shell, cx| {
                    match found {
                        Some((engine, saved)) => {
                            shell.watch_usage(engine.clone(), cx);
                            shell.engine = EngineState::Connected(engine);
                            match saved {
                                Ok(saved) => {
                                    shell.show_saved_threads(saved, cx);
                                }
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

    fn watch_usage(&mut self, engine: Engine, cx: &mut Context<Self>) {
        let cache = self
            .persistence
            .as_ref()
            .map(|persistence| usage::cache_path(&persistence.path));
        cx.spawn(async move |shell, cx| {
            if !fetch_usage_once(&shell, &engine, cache.as_ref(), cx).await {
                return;
            }
            loop {
                let ws_engine = engine.clone();
                if let Some(socket) = cx
                    .background_spawn(async move { ws_engine.open_usage_watch() })
                    .await
                    && !drain_usage_socket(&shell, socket, cache.as_ref(), cx).await
                {
                    return;
                }
                cx.background_executor().timer(USAGE_EVERY).await;
                if !fetch_usage_once(&shell, &engine, cache.as_ref(), cx).await {
                    return;
                }
            }
        })
        .detach();
    }

    fn show_saved_threads(&mut self, saved: Vec<engine::Saved>, cx: &mut Context<Self>) {
        let Some(engine) = self.engine.connected().cloned() else {
            return;
        };
        for saved in saved {
            if self
                .threads
                .iter()
                .any(|existing| existing.remote() == Some(&saved.details.thread.id))
            {
                continue;
            }
            let id = self.next_id;
            self.next_id += 1;
            let mut thread = engine::saved_thread(id, saved);
            if let Some(look) = thread
                .remote()
                .and_then(|remote| self.looks.get(remote.as_str()))
            {
                thread.pinned = look.pinned;
                if let Some(title) = &look.title {
                    thread.title = title.clone().into();
                }
            }
            let followed = thread.remote().cloned().map(|remote| engine.follow(remote));
            self.threads.push(thread);
            if let Some(followed) = followed {
                self.follow_live(id, followed, cx);
            }
        }
        let folders: Vec<_> = self
            .threads
            .iter()
            .map(|thread| thread.workspace.folder().to_path_buf())
            .collect();
        self.environment
            .update(cx, |environment, _| environment.remember_projects(folders));
    }

    pub(super) fn runner(&self, thread: &Thread) -> Runner {
        runner(&self.engine, thread)
    }

    pub(super) fn send_live(&mut self, id: ThreadId, cx: &mut Context<Self>) {
        let Some(engine) = self.engine.connected().cloned() else {
            return;
        };
        let project = self.project.clone();
        let Some(thread) = self.thread_mut(id) else {
            return;
        };
        let (Some(text), Some(order)) = (thread.last_prompt(), engine::order(thread)) else {
            return;
        };
        thread.sent_to_engine();
        let existing = thread.remote().cloned();
        let title = thread.title.to_string();
        let folder = target_folder(thread.workspace.folder(), &project, &engine);
        cx.spawn(async move |shell, cx| {
            let sent = cx
                .background_spawn({
                    let engine = engine.clone();
                    async move {
                        match existing {
                            Some(thread) => engine
                                .send_with(&thread, &order.settings, &text)
                                .map(|()| None),
                            None => engine.start(&folder, &title, order, &text).map(Some),
                        }
                    }
                })
                .await;
            shell
                .update(cx, |shell, cx| shell.sent_live(id, &engine, sent, cx))
                .ok();
        })
        .detach();
    }

    fn sent_live(
        &mut self,
        id: ThreadId,
        engine: &Engine,
        sent: Result<Option<kratos_protocol::ThreadId>, ClientError>,
        cx: &mut Context<Self>,
    ) {
        match sent {
            Ok(Some(started)) => {
                if let Some(thread) = self.thread_mut(id) {
                    thread.set_remote(started.clone());
                }
                let followed = engine.follow(started);
                self.follow_live(id, followed, cx);
            }
            Ok(None) => {}
            Err(error) => {
                if let Some(thread) = self.thread_mut(id) {
                    thread.send_failed(error.to_string().into());
                }
            }
        }
        cx.notify();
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
                    shell.apply_live_events(id, batch, cx);
                    cx.notify();
                });
                if updated.is_err() {
                    return;
                }
            }
        });
        self.following.insert(id, task);
    }

    fn apply_live_events(&mut self, id: ThreadId, batch: Vec<Followed>, cx: &mut Context<Self>) {
        let on_screen = self.current().is_some_and(|thread| thread.id == id);
        let Some(thread) = self.thread_mut(id) else {
            return;
        };
        let changed = batch
            .into_iter()
            .fold(false, |changed, event| thread.follow(event) | changed);
        let done = thread.status() == Status::Done;
        if changed && on_screen {
            self.transcript.scroll_to_bottom();
        }
        if done {
            self.drain_queued(id, cx);
        }
    }

    fn drain_queued(&mut self, id: ThreadId, cx: &mut Context<Self>) {
        let Some(runner) = self.thread(id).map(|thread| self.runner(thread)) else {
            return;
        };
        let Some((text, files)) = self
            .thread_mut(id)
            .and_then(|thread| thread.reply_mode.pop_queued(0))
        else {
            return;
        };
        let should_send = self
            .thread_mut(id)
            .is_some_and(|thread| append_message(thread, text, files, runner));
        if should_send {
            self.send_live(id, cx);
        }
    }

    pub(super) fn stop_live(&self, id: ThreadId, cx: &mut Context<Self>) {
        let (Some(engine), Some(thread)) = (
            self.engine.connected().cloned(),
            self.thread(id).and_then(|thread| thread.remote().cloned()),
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

pub(super) enum Runner {
    Engine,
    Missing(SharedString),
}

async fn fetch_usage_once(
    shell: &WeakEntity<Shell>,
    engine: &Engine,
    cache: Option<&PathBuf>,
    cx: &mut AsyncApp,
) -> bool {
    let engine = engine.clone();
    match cx.background_spawn(async move { engine.usage() }).await {
        Ok(report) => apply_usage_report(shell, report, cache, cx),
        Err(error) => {
            eprintln!("kratos: the engine's usage was not read: {error}");
            shell.upgrade().is_some()
        }
    }
}

async fn drain_usage_socket(
    shell: &WeakEntity<Shell>,
    mut socket: EventSocket,
    cache: Option<&PathBuf>,
    cx: &mut AsyncApp,
) -> bool {
    loop {
        let (next_socket, next) = cx
            .background_spawn(async move {
                let next = Engine::next_usage(&mut socket);
                (socket, next)
            })
            .await;
        socket = next_socket;
        match next {
            engine::UsageStep::Report(report) => {
                if !apply_usage_report(shell, report, cache, cx) {
                    return false;
                }
            }
            engine::UsageStep::Quiet => {
                if shell.upgrade().is_none() {
                    return false;
                }
            }
            engine::UsageStep::Closed => return true,
        }
    }
}

fn target_folder(thread_folder: &Path, project: &Path, engine: &Engine) -> PathBuf {
    if !thread_folder.as_os_str().is_empty() {
        return thread_folder.to_path_buf();
    }
    if !project.as_os_str().is_empty() {
        return project.to_path_buf();
    }
    engine.no_project_folder()
}

fn apply_usage_report(
    shell: &WeakEntity<Shell>,
    report: UsageReport,
    cache: Option<&PathBuf>,
    cx: &mut AsyncApp,
) -> bool {
    let found = usage::subscriptions(&report);
    if !found.is_empty()
        && let Some(path) = cache.cloned()
    {
        cx.background_spawn(async move { usage::save_cached(&path, &report) })
            .detach();
    }
    shell
        .update(cx, |_, cx| {
            let unchanged = cx
                .try_global::<usage::Subscriptions>()
                .is_some_and(|existing| {
                    existing.0 == found || (found.is_empty() && !existing.0.is_empty())
                });
            if !unchanged {
                cx.set_global(usage::Subscriptions(found));
                cx.refresh_windows();
            }
        })
        .is_ok()
}

pub(super) fn runner(engine: &EngineState, thread: &Thread) -> Runner {
    if engine::order(thread).is_none() {
        let provider = thread.defaults.model.subscription.name();
        return Runner::Missing(
            format!("Kratos cannot run {provider} threads yet. Pick a Claude or OpenAI model.")
                .into(),
        );
    }
    match engine {
        EngineState::Connected(_) => Runner::Engine,
        EngineState::Checking => Runner::Missing(
            "Kratos is still starting the engine. Send again in a moment.".into(),
        ),
        EngineState::Unavailable => Runner::Missing(
            "The engine is off, so nothing ran. Kratos could not start it. Run kratos-engine, then reopen Kratos.".into(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::{Model, Provider};

    fn missing(engine: &EngineState, model: Model) -> Option<String> {
        let thread = Thread::new(0, "t".into(), model);
        match runner(engine, &thread) {
            Runner::Missing(reason) => Some(reason.to_string()),
            Runner::Engine => None,
        }
    }

    #[test]
    fn queued_message_drains_when_live_turn_finishes() {
        let mut thread = Thread::new(0, "t".into(), Provider::Claude.default_model());
        thread
            .entries
            .push(crate::threads::Entry::Agent(crate::agent::Turn::live()));
        thread.reply_mode.enqueue(("follow-up".into(), Vec::new()));
        let finished = Followed::Event(kratos_protocol::ThreadEvent {
            thread_id: kratos_protocol::ThreadId::new("r1".into()),
            seq: kratos_protocol::Seq::new(1),
            at: kratos_protocol::Timestamp::now().unwrap(),
            event: kratos_protocol::ThreadEventBody::TurnCompleted {
                turn_id: kratos_protocol::TurnId::new("u1".into()),
                outcome: kratos_protocol::TurnOutcome::Completed,
                changes: kratos_protocol::TurnChanges::default(),
                context: None,
            },
        });
        thread.follow(finished);
        assert_eq!(thread.status(), Status::Done);
        let (text, files) = thread
            .reply_mode
            .pop_queued(0)
            .expect("queued item present");
        assert!(append_message(&mut thread, text, files, Runner::Engine));
        assert!(thread.reply_mode.queued().is_empty());
        assert_eq!(thread.entries.len(), 3);
    }

    #[test]
    fn a_message_that_cannot_run_says_why_instead_of_playing_a_sample() {
        let claude = Provider::Claude.default_model();
        let off = missing(&EngineState::Unavailable, claude).expect("nothing runs");
        assert!(off.contains("engine is off"), "{off}");
        let grok = missing(
            &EngineState::Unavailable,
            Provider::GrokBuild.default_model(),
        )
        .expect("nothing runs");
        assert!(grok.contains("cannot run Grok"), "{grok}");
        assert!(missing(&EngineState::Checking, claude).is_some());
    }
}
