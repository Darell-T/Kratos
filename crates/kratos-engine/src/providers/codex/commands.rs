use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use kratos_codex_client::{Codex, methods, types};
use kratos_protocol::{
    AccessLimit, ApprovalDecision, ApprovalId, ApprovalOutcome, CommandResult, Message, MessageId,
    QuestionId, QuestionOutcome, Skill, ThreadId, ThreadSettings,
};
use kratos_store::{StoreError, ThreadWrite};
use serde_json::json;

use super::actor::{Actor, Command, DeferrableCommand, Reply};
use super::profiles::{NpmCache, Profile};
use super::servers::ServerKey;
use super::{ProviderError, wire};
use crate::providers::commands::{CommonActor, handle_common};
use crate::providers::queue::QueueHost;
use crate::store_thread::StoreThread;

impl QueueHost for Actor {
    const RETRY_NOT_ALLOWED: &'static str =
        "Only a draft or a message Codex refused before acting on it can be sent again";

    fn store(&self) -> &StoreThread {
        &self.store
    }

    async fn prepare_thread(&mut self, thread_id: &ThreadId) -> Result<(), ProviderError> {
        self.load(thread_id).await
    }

    async fn write<T, F>(&mut self, thread_id: &ThreadId, job: F) -> Result<T, ProviderError>
    where
        F: FnOnce(&mut ThreadWrite<'_>) -> Result<T, StoreError> + Send + 'static,
        T: Send + 'static,
    {
        self.write(thread_id, job).await
    }
}

impl CommonActor for Actor {
    async fn dispatch(&mut self, thread_id: &ThreadId) {
        self.dispatch(thread_id).await;
    }

    async fn steer(
        &mut self,
        thread_id: &ThreadId,
        message_id: MessageId,
    ) -> Result<Message, ProviderError> {
        self.steer(thread_id, message_id).await
    }

    async fn stop(&mut self, thread_id: &ThreadId, reply: Reply<()>) {
        self.stop(thread_id, reply).await;
    }

    async fn set_settings(
        &mut self,
        thread_id: &ThreadId,
        settings: ThreadSettings,
    ) -> Result<(), ProviderError> {
        self.set_settings(thread_id, settings).await
    }

    fn check_settings(&self, settings: &ThreadSettings) -> Result<(), ProviderError> {
        self.check_settings(settings, None)
    }

    async fn access(&mut self, thread_id: &ThreadId) -> Result<AccessLimit, ProviderError> {
        self.load(thread_id)
            .await
            .map(|()| self.threads[thread_id].turn_settings().access())
    }

    fn runs_background_work(&mut self, thread_id: &ThreadId, reply: Reply<bool>) {
        self.runs_background_work(thread_id, reply);
    }

    fn close_archived(&mut self, thread_id: &ThreadId, reply: Reply<()>) {
        self.close_archived(thread_id, reply);
    }

    async fn decide(
        &mut self,
        approval_id: ApprovalId,
        decision: ApprovalDecision,
    ) -> Result<ApprovalOutcome, ProviderError> {
        self.decide(approval_id, decision).await
    }

    async fn answer(
        &mut self,
        question_id: QuestionId,
        answers: BTreeMap<String, Vec<String>>,
        limit: Option<AccessLimit>,
    ) -> Result<QuestionOutcome, ProviderError> {
        self.answer(question_id, answers, limit).await
    }
}

impl Actor {
    pub(super) async fn on_command(&mut self, command: Command) {
        match command {
            Command::Common(common) => handle_common(self, common).await,
            Command::Deferrable(command) => self.on_deferrable(command).await,
            Command::Shutdown { .. } => {}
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
    let deadline = timeout + Duration::from_secs(10);
    let result = codex
        .request_within::<methods::CommandExec>(&params, deadline)
        .await;
    wire::command_outcome(result)
}

struct Terminate;

impl kratos_codex_client::Method for Terminate {
    const NAME: &'static str = "command/exec/terminate";
    type Params = types::CommandExecTerminateParams;
    type Response = types::CommandExecTerminateResponse;
}
