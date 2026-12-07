//! What handles ask of the actor. `on_command` hands each command to the method that serves it,
//! and the two commands that only pass a request through to Codex, listing skills and running a
//! command, are served here.

use std::collections::HashMap;
use std::time::Duration;

use kratos_codex_client::{Codex, methods, types};
use kratos_protocol::{CommandResult, Skill, ThreadId};
use serde_json::json;

use super::actor::{Actor, Command, DeferrableCommand, Reply};
use super::profiles::{NpmCache, Profile};
use super::servers::ServerKey;
use super::{ProviderError, wire};

impl Actor {
    // #lizard forgives: one arm per command, each a call.
    pub(super) async fn on_command(&mut self, command: Command) {
        match command {
            Command::Send {
                thread_id,
                message_id,
                input,
                origin,
                reply,
            } => {
                let sent = self.send(&thread_id, message_id, input, origin).await;
                let _ = reply.send(sent);
                self.dispatch(&thread_id).await;
            }
            Command::Steer {
                thread_id,
                message_id,
                reply,
            } => {
                let steered = self.steer(&thread_id, message_id).await;
                let _ = reply.send(steered);
            }
            Command::Remove {
                thread_id,
                message_id,
                reply,
            } => {
                let removed = self.remove(&thread_id, message_id).await;
                let _ = reply.send(removed);
                self.dispatch(&thread_id).await;
            }
            Command::Retry {
                thread_id,
                message_id,
                reply,
            } => {
                let retried = self.retry(&thread_id, message_id).await;
                let _ = reply.send(retried);
                self.dispatch(&thread_id).await;
            }
            Command::Stop { thread_id, reply } => self.stop(&thread_id, reply).await,
            Command::Resume { thread_id, reply } => {
                let resumed = self.resume(&thread_id).await;
                let _ = reply.send(resumed);
                self.dispatch(&thread_id).await;
            }
            Command::SetSettings {
                thread_id,
                settings,
                reply,
            } => {
                let set = self.set_settings(&thread_id, settings).await;
                let _ = reply.send(set);
            }
            Command::CheckSettings { settings, reply } => {
                let _ = reply.send(self.check_settings(&settings, None));
            }
            Command::Access { thread_id, reply } => {
                let access = self
                    .load(&thread_id)
                    .await
                    .map(|()| self.threads[&thread_id].turn_settings().access());
                let _ = reply.send(access);
            }
            Command::Decide {
                approval_id,
                decision,
                reply,
            } => {
                let decided = self.decide(approval_id, decision).await;
                let _ = reply.send(decided);
            }
            Command::Answer {
                question_id,
                answers,
                limit,
                reply,
            } => {
                let answered = self.answer(question_id, answers, limit).await;
                let _ = reply.send(answered);
            }
            Command::Deferrable(command) => self.on_deferrable(command).await,
            Command::Continue {
                thread_id,
                continuation_id,
                reply,
            } => {
                let continued = self.continue_thread(&thread_id, continuation_id).await;
                let _ = reply.send(continued);
                self.dispatch(&thread_id).await;
            }
            Command::RunsBackgroundWork { thread_id, reply } => {
                self.runs_background_work(&thread_id, reply);
            }
            Command::Close { thread_id, reply } => self.close_archived(&thread_id, reply),
            Command::Shutdown { reply } => drop(reply.send(())),
        }
    }

    pub(super) async fn on_deferrable(&mut self, command: DeferrableCommand) {
        match command {
            DeferrableCommand::Discard {
                thread_id,
                message_id,
                reply,
            } => self.discard(thread_id, message_id, reply).await,
            DeferrableCommand::Skills { thread_id, reply } => self.skills(thread_id, reply).await,
            DeferrableCommand::Run {
                thread_id,
                command,
                timeout,
                reply,
            } => self.run_command(thread_id, command, timeout, reply).await,
            DeferrableCommand::RefreshUsage { reply } => self.refresh_usage(reply),
        }
    }

    async fn skills(&mut self, thread_id: ThreadId, reply: Reply<Vec<Skill>>) {
        if let Err(error) = self.load(&thread_id).await {
            let _ = reply.send(Err(error));
            return;
        }
        let key = ServerKey::Thread(thread_id.clone());
        let (codex, pending_request) = match self.connection(&key) {
            Ok(Some(connected)) => connected,
            Ok(None) => {
                let command = DeferrableCommand::Skills { thread_id, reply };
                self.servers.defer(&key, command);
                return;
            }
            Err(error) => {
                let _ = reply.send(Err(error));
                return;
            }
        };
        let folder = self.threads[&thread_id].folder.clone();
        tokio::spawn(async move {
            let _guard = pending_request;
            let _ = reply.send(list_skills(&codex, folder).await);
        });
    }

    async fn run_command(
        &mut self,
        thread_id: ThreadId,
        command: Vec<String>,
        timeout: Duration,
        reply: Reply<CommandResult>,
    ) {
        if let Err(error) = self.load(&thread_id).await {
            let _ = reply.send(Err(error));
            return;
        }
        if reply.is_closed() {
            return;
        }
        let key = ServerKey::Thread(thread_id.clone());
        let (codex, pending_request) = match self.connection(&key) {
            Ok(Some(connected)) => connected,
            Ok(None) => {
                let command = DeferrableCommand::Run {
                    thread_id,
                    command,
                    timeout,
                    reply,
                };
                self.servers.defer(&key, command);
                return;
            }
            Err(error) => {
                let _ = reply.send(Err(error));
                return;
            }
        };
        let thread = &self.threads[&thread_id];
        let profile = Profile::for_settings(&thread.settings);
        let folder = thread.folder.clone();
        tokio::spawn(async move {
            let _guard = pending_request;
            let mut reply = reply;
            let process_id = uuid::Uuid::new_v4().to_string();
            tokio::select! {
                result = exec(&codex, command, folder, profile, timeout, &process_id) => {
                    let _ = reply.send(Ok(result));
                }
                () = reply.closed() => {
                    let params = types::CommandExecTerminateParams { process_id };
                    if let Err(error) = codex.request_within::<Terminate>(&params, Duration::from_secs(5)).await {
                        eprintln!("Codex could not stop an abandoned command: {error}");
                    }
                }
            }
        });
    }
}

async fn list_skills(codex: &Codex, folder: String) -> Result<Vec<Skill>, ProviderError> {
    let params = types::SkillsListParams {
        cwds: vec![folder],
        force_reload: Some(false),
    };
    let listed = codex
        .request::<methods::SkillsList>(&params)
        .await
        .map_err(|error| {
            ProviderError::Unavailable(format!("Codex did not list skills: {error}"))
        })?;
    Ok(listed
        .data
        .into_iter()
        .flat_map(|entry| entry.skills)
        .map(|skill| Skill {
            name: skill.name,
            description: skill.description,
            path: skill.path.0,
            enabled: skill.enabled,
        })
        .collect())
}

async fn exec(
    codex: &Codex,
    command: Vec<String>,
    folder: String,
    profile: Profile,
    timeout: Duration,
    process_id: &str,
) -> CommandResult {
    let mut params: types::CommandExecParams = wire::required(json!({ "command": command }));
    params.cwd = Some(folder);
    params.permission_profile = Some(profile.id().to_owned());
    if let Some(cache) = NpmCache::for_profile(profile).path() {
        params.env = Some(HashMap::from([(
            "npm_config_cache".to_owned(),
            Some(cache.to_string_lossy().into_owned()),
        )]));
    }
    params.process_id = Some(process_id.to_owned());
    params.timeout_ms = Some(i64::try_from(timeout.as_millis()).unwrap_or(i64::MAX));
    // The runner's own deadline answers first; this one only bounds a Codex that never answers.
    let deadline = timeout + Duration::from_secs(10);
    let result = codex
        .request_within::<methods::CommandExec>(&params, deadline)
        .await;
    wire::command_outcome(result)
}

// The pinned schema exposes this operation; the shared client does not name it yet.
struct Terminate;

impl kratos_codex_client::Method for Terminate {
    const NAME: &'static str = "command/exec/terminate";
    type Params = types::CommandExecTerminateParams;
    type Response = types::CommandExecTerminateResponse;
}
