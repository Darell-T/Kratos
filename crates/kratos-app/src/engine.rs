use std::{
    cmp::Reverse,
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use gpui::SharedString;
use kratos_api_client::{Client, ClientError, EventSocket, Followed, Incoming};
use kratos_protocol::{
    ApprovalDecision, ApprovalId, ArchiveThread, ClientMessage, CreateThread, CreateWorkspace,
    DEFAULT_PORT, DecideApproval, Effort as EngineEffort, HOME_VAR, MessageInput, Permission,
    Place, PlaceRequest, Provider as EngineProvider, RequiredText, SendMessage, Seq, ServerMessage,
    Thread as EngineThread, ThreadDetails, ThreadId, ThreadSettings, UsageReport, Workspace,
    engine_home, routes,
};

use crate::{
    access::Access,
    effort::Effort,
    provider::{Model, Provider},
    threads::{self, ProjectPlace, Thread, ThreadDefaults, WorkspaceTarget},
    ui,
};

const QUIET: Duration = Duration::from_secs(1);
const LAUNCH_WAIT: Duration = Duration::from_secs(15);
const LAUNCH_POLL: Duration = Duration::from_millis(200);

pub(crate) enum UsageStep {
    Report(UsageReport),
    Quiet,
    Closed,
}

const NO_PROJECT_FOLDER: &str = "no-project";

#[derive(Clone)]
pub(crate) struct Engine {
    client: Client,
    home: PathBuf,
}

pub(crate) struct Saved {
    pub(crate) project: String,
    pub(crate) folder: String,
    pub(crate) details: ThreadDetails,
}

pub(crate) struct Order {
    pub(crate) provider: EngineProvider,
    pub(crate) settings: ThreadSettings,
    pub(crate) place: PlaceRequest,
}

impl Engine {
    pub(crate) fn local_or_launched() -> Option<Self> {
        Self::local().or_else(Self::launch)
    }

    fn launch() -> Option<Self> {
        let mut command = Command::new(engine_program());
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            use windows_sys::Win32::System::Threading::{
                CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, DETACHED_PROCESS,
            };
            command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
        }
        if let Err(error) = command.spawn() {
            eprintln!("kratos: the engine did not start: {error}");
            return None;
        }
        let deadline = Instant::now() + LAUNCH_WAIT;
        while Instant::now() < deadline {
            if let Some(engine) = Self::local() {
                return Some(engine);
            }
            thread::sleep(LAUNCH_POLL);
        }
        None
    }

    fn local() -> Option<Self> {
        let home = engine_home(env::var_os(HOME_VAR), env::home_dir().as_deref())?;
        let client = Client::new(&format!("http://127.0.0.1:{DEFAULT_PORT}"))
            .ok()?
            .with_token_from(&home);
        let alive = client
            .get(routes::HEALTH)
            .is_ok_and(|reply| reply.status == 200);
        alive.then_some(Self { client, home })
    }

    pub(crate) fn saved_threads(&self) -> Result<Vec<Saved>, ClientError> {
        let workspaces: Vec<Workspace> = self.client.get(routes::WORKSPACES)?.parse()?;
        let mut saved = Vec::new();
        for workspace in workspaces {
            self.workspace_threads(&workspace, &mut saved)?;
        }
        saved.sort_by_key(|saved| Reverse(saved.details.thread.updated_at.instant()));
        Ok(saved)
    }

    fn workspace_threads(
        &self,
        workspace: &Workspace,
        saved: &mut Vec<Saved>,
    ) -> Result<(), ClientError> {
        let threads: Vec<EngineThread> = self
            .client
            .get(&routes::threads_in(&workspace.id))?
            .parse()?;
        for thread in threads {
            let details: ThreadDetails = self.client.get(&routes::thread(&thread.id))?.parse()?;
            if details.archived_at.is_none() {
                let in_no_project = Path::new(&workspace.path) == self.no_project_folder();
                saved.push(Saved {
                    project: if in_no_project {
                        String::new()
                    } else {
                        workspace.name.clone()
                    },
                    folder: workspace.path.clone(),
                    details,
                });
            }
        }
        Ok(())
    }

    pub(crate) fn start(
        &self,
        folder: &Path,
        title: &str,
        order: Order,
        text: &str,
    ) -> Result<ThreadId, ClientError> {
        if folder == self.no_project_folder() {
            let _ = fs::create_dir_all(folder);
        }
        let workspace = self.workspace(folder)?;
        let thread = self.client.create_thread(&CreateThread {
            workspace_id: workspace.id,
            title: required(title, "New thread"),
            provider: order.provider,
            settings: Some(order.settings),
            place: Some(order.place),
        })?;
        self.send(&thread.id, text)?;
        Ok(thread.id)
    }

    pub(crate) fn send(&self, thread: &ThreadId, text: &str) -> Result<(), ClientError> {
        let message = SendMessage {
            message_id: None,
            input: vec![MessageInput::Text {
                text: required(text, "Continue"),
            }],
        };
        self.client
            .post(&routes::thread_messages(thread), &message)?
            .parse::<serde_json::Value>()
            .map(drop)
    }

    pub(crate) fn usage(&self) -> Result<UsageReport, ClientError> {
        self.client.get(routes::USAGE)?.parse()
    }

    pub(crate) fn no_project_folder(&self) -> PathBuf {
        self.home.join(NO_PROJECT_FOLDER)
    }

    pub(crate) fn send_with(
        &self,
        thread: &ThreadId,
        settings: &ThreadSettings,
        text: &str,
    ) -> Result<(), ClientError> {
        let details: ThreadDetails = self.client.get(&routes::thread(thread))?.parse()?;
        if details.settings != *settings {
            self.client
                .put(&routes::thread_settings(thread), settings)?
                .parse::<serde_json::Value>()?;
        }
        self.send(thread, text)?;
        if details.paused.is_some() {
            self.client
                .post(&routes::thread_resume(thread), &serde_json::json!({}))?
                .parse::<serde_json::Value>()?;
        }
        Ok(())
    }

    pub(crate) fn stop(&self, thread: &ThreadId) -> Result<(), ClientError> {
        self.client
            .post(&routes::thread_stop(thread), &serde_json::json!({}))
            .map(drop)
    }

    pub(crate) fn archive(&self, thread: &ThreadId) -> Result<(), ClientError> {
        self.client
            .post(&routes::thread_archive(thread), &ArchiveThread::default())?
            .parse::<serde_json::Value>()
            .map(drop)
    }

    pub(crate) fn decide(
        &self,
        approval: &ApprovalId,
        decision: ApprovalDecision,
    ) -> Result<(), ClientError> {
        self.client
            .post(&routes::approval(approval), &DecideApproval { decision })
            .map(drop)
    }

    pub(crate) fn open_usage_watch(&self) -> Option<EventSocket> {
        let mut socket = self.client.connect_events(&[]).ok()?;
        let watch = serde_json::to_string(&ClientMessage::WatchUsage).ok()?;
        socket.send_text(watch).ok()?;
        Some(socket)
    }

    pub(crate) fn next_usage(socket: &mut EventSocket) -> UsageStep {
        match socket.next_incoming(QUIET) {
            Ok(Some(Incoming::Text(text))) => match serde_json::from_str(&text) {
                Ok(ServerMessage::Usage { report }) => UsageStep::Report(report),
                _ => UsageStep::Quiet,
            },
            Ok(None) => UsageStep::Quiet,
            Ok(Some(Incoming::Closed(_))) | Err(_) => UsageStep::Closed,
        }
    }

    pub(crate) fn follow(&self, thread: ThreadId) -> async_channel::Receiver<Followed> {
        let (sender, receiver) = async_channel::unbounded();
        let mut follower = self.client.follow(thread, Seq::BEFORE_FIRST);
        thread::spawn(move || {
            while !sender.is_closed() {
                match follower.next(QUIET) {
                    Ok(followed) => {
                        if sender.send_blocking(followed).is_err() {
                            return;
                        }
                    }
                    Err(ClientError::TimedOut(_)) => {}
                    Err(_) => return,
                }
            }
        });
        receiver
    }

    fn workspace(&self, folder: &Path) -> Result<Workspace, ClientError> {
        let path = folder.to_string_lossy().into_owned();
        let known: Vec<Workspace> = self.client.get(routes::WORKSPACES)?.parse()?;
        if let Some(workspace) = known.into_iter().find(|workspace| workspace.path == path) {
            return Ok(workspace);
        }
        let name = folder
            .file_name()
            .map_or_else(|| path.clone(), |name| name.to_string_lossy().into_owned());
        self.client.create_workspace(&CreateWorkspace {
            name: required(&name, "Project"),
            path: required(&path, "."),
        })
    }
}

impl TryFrom<Provider> for EngineProvider {
    type Error = ();

    fn try_from(provider: Provider) -> Result<Self, Self::Error> {
        match provider {
            Provider::Claude => Ok(Self::Claude),
            Provider::OpenAi => Ok(Self::Codex),
            Provider::GrokBuild => Err(()),
        }
    }
}

impl From<EngineProvider> for Provider {
    fn from(provider: EngineProvider) -> Self {
        match provider {
            EngineProvider::Claude => Self::Claude,
            EngineProvider::Codex => Self::OpenAi,
        }
    }
}

impl From<Access> for Permission {
    fn from(access: Access) -> Self {
        match access {
            Access::Ask => Self::AskMe,
            Access::Approve => Self::ApproveForMe,
            Access::Full => Self::FullAccess,
        }
    }
}

impl From<Permission> for Access {
    fn from(permission: Permission) -> Self {
        match permission {
            Permission::AskMe => Self::Ask,
            Permission::ApproveForMe => Self::Approve,
            Permission::FullAccess => Self::Full,
        }
    }
}

impl From<Effort> for EngineEffort {
    fn from(effort: Effort) -> Self {
        match effort {
            Effort::Low => Self::Low,
            Effort::Medium => Self::Medium,
            Effort::High => Self::High,
            Effort::ExtraHigh => Self::Xhigh,
            Effort::Max => Self::Max,
            Effort::Ultra | Effort::Ultrathink | Effort::Ultracode => Self::Ultra,
        }
    }
}

impl From<EngineEffort> for Effort {
    fn from(effort: EngineEffort) -> Self {
        match effort {
            EngineEffort::Low => Self::Low,
            EngineEffort::Medium => Self::Medium,
            EngineEffort::High => Self::High,
            EngineEffort::Xhigh => Self::ExtraHigh,
            EngineEffort::Max => Self::Max,
            EngineEffort::Ultra => Self::Ultra,
        }
    }
}

impl From<&WorkspaceTarget> for PlaceRequest {
    fn from(workspace: &WorkspaceTarget) -> Self {
        match workspace {
            WorkspaceTarget::Project {
                place: ProjectPlace::NewWorktree,
                ..
            } => Self::NewWorktree,
            WorkspaceTarget::Project {
                place: ProjectPlace::ExistingWorktree { path, .. },
                ..
            } => RequiredText::new(&path.to_string_lossy())
                .map_or(Self::ProjectFolder, |path| Self::ExistingWorktree { path }),
            WorkspaceTarget::NoProject
            | WorkspaceTarget::Project {
                place: ProjectPlace::LocalCheckout,
                ..
            } => Self::ProjectFolder,
        }
    }
}

pub(crate) fn order(thread: &Thread) -> Option<Order> {
    let model = thread.defaults.model;
    let provider = EngineProvider::try_from(model.subscription).ok()?;
    Some(Order {
        provider,
        settings: ThreadSettings {
            model: model_alias(provider, model.name).and_then(|name| RequiredText::new(&name)),
            permission: thread.defaults.access.into(),
            plan_mode: thread.defaults.plan,
            effort: Some(thread.defaults.effort().into()),
            ..ThreadSettings::default()
        },
        place: (&thread.workspace).into(),
    })
}

fn engine_program() -> PathBuf {
    let name = format!("kratos-engine{}", env::consts::EXE_SUFFIX);
    env::current_exe()
        .ok()
        .and_then(|own| own.parent().map(|folder| folder.join(&name)))
        .filter(|beside| beside.is_file())
        .unwrap_or_else(|| PathBuf::from(name))
}

pub(crate) fn saved_thread(id: threads::ThreadId, saved: Saved) -> Thread {
    let details = &saved.details;
    let subscription = details.thread.provider.into();
    let model = saved_model(subscription, details);
    let mut thread = Thread::new(id, details.thread.title.clone().into(), model);
    thread.defaults = ThreadDefaults::new(
        model,
        details
            .settings
            .effort
            .map(Effort::from)
            .unwrap_or_default(),
        details.settings.permission.into(),
        details.settings.plan_mode,
    );
    thread.workspace = workspace_from_saved(&saved);
    thread.when = "earlier";
    thread.set_remote(details.thread.id.clone());
    thread
}

fn saved_model(subscription: Provider, details: &ThreadDetails) -> Model {
    let chosen = details.settings.model.as_ref().and_then(|model| {
        subscription.models().iter().copied().find(|known| {
            model_alias(details.thread.provider, known.name).as_deref() == Some(model.as_str())
        })
    });
    chosen.unwrap_or_else(|| subscription.default_model())
}

fn workspace_from_saved(saved: &Saved) -> WorkspaceTarget {
    if saved.project.is_empty() || saved.folder.is_empty() {
        return WorkspaceTarget::NoProject;
    }
    let place = match &saved.details.place {
        Place::ProjectFolder => ProjectPlace::LocalCheckout,
        Place::Worktree(worktree) => {
            let path = PathBuf::from(&worktree.path);
            let label = worktree
                .branch
                .as_deref()
                .map(SharedString::from)
                .unwrap_or_else(|| ui::file_name(&path));
            ProjectPlace::ExistingWorktree { path, label }
        }
    };
    WorkspaceTarget::Project {
        name: saved.project.clone().into(),
        folder: PathBuf::from(&saved.folder),
        place,
    }
}

fn model_alias(provider: EngineProvider, name: &str) -> Option<String> {
    let name = name.to_lowercase();
    match provider {
        EngineProvider::Claude => ["opus", "fable", "sonnet", "haiku"]
            .into_iter()
            .find(|alias| name.contains(alias))
            .map(str::to_owned),
        EngineProvider::Codex => Some(name),
    }
}

fn required(text: &str, fallback: &str) -> RequiredText {
    RequiredText::new(text.trim())
        .or_else(|| RequiredText::new(fallback))
        .expect("the fallback is not blank")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::threads::ThreadBackend;
    use kratos_api_client::Followed;

    #[test]
    fn a_model_runs_by_the_name_its_cli_knows() {
        let alias = |provider, name| model_alias(provider, name);
        assert_eq!(
            alias(EngineProvider::Claude, "Opus 5.5").as_deref(),
            Some("opus")
        );
        assert_eq!(
            alias(EngineProvider::Claude, "Fable 5.2").as_deref(),
            Some("fable")
        );
        assert_eq!(
            alias(EngineProvider::Claude, "Haiku 5.5").as_deref(),
            Some("haiku")
        );
        assert_eq!(alias(EngineProvider::Claude, "Mythos"), None);
        assert_eq!(
            alias(EngineProvider::Codex, "GPT-6-Luna").as_deref(),
            Some("gpt-6-luna")
        );
    }

    #[test]
    fn ultra_efforts_and_existing_worktree_map_cleanly_to_protocol() {
        let opus = Provider::Claude.models()[0];
        let mut thread = Thread::new(0, "Check".into(), opus);
        thread.defaults.set_effort(Effort::Ultrathink);
        thread.workspace = WorkspaceTarget::Project {
            name: "repo".into(),
            folder: PathBuf::from("/repo"),
            place: ProjectPlace::ExistingWorktree {
                path: PathBuf::from("/repo/.worktrees/fix"),
                label: "fix".into(),
            },
        };
        let mapped = order(&thread).expect("claude maps to engine");
        assert_eq!(mapped.settings.effort, Some(EngineEffort::Ultra));
        assert_eq!(
            mapped.place,
            PlaceRequest::ExistingWorktree {
                path: RequiredText::new("/repo/.worktrees/fix").unwrap(),
            }
        );

        thread.defaults.set_effort(Effort::Ultracode);
        assert_eq!(
            order(&thread).unwrap().settings.effort,
            Some(EngineEffort::Ultra)
        );
    }

    #[test]
    fn no_project_saved_thread_reopens_without_a_project() {
        use kratos_protocol::{Timestamp, WorkspaceId};
        let now = Timestamp::now().unwrap();
        let saved = Saved {
            project: String::new(),
            folder: "/tmp/kratos/no-project".into(),
            details: ThreadDetails {
                thread: EngineThread {
                    id: ThreadId::new("t1".into()),
                    workspace_id: WorkspaceId::new("w1".into()),
                    title: "No project".into(),
                    provider: EngineProvider::Claude,
                    created_at: now.clone(),
                    updated_at: now,
                },
                place: Place::ProjectFolder,
                archived_at: None,
                settings: ThreadSettings::default(),
                paused: None,
                running_turn: None,
                queue: Vec::new(),
                drafts: Vec::new(),
                approvals: Vec::new(),
                questions: Vec::new(),
                last_seq: Seq::BEFORE_FIRST,
            },
        };
        assert_eq!(workspace_from_saved(&saved), WorkspaceTarget::NoProject);
        assert_eq!(saved_thread(1, saved).workspace, WorkspaceTarget::NoProject);
    }

    fn settle(
        thread: &mut Thread,
        followed: &async_channel::Receiver<Followed>,
        until: fn(&Thread) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(180);
        while !until(thread) {
            assert!(Instant::now() < deadline, "the thread did not settle");
            match followed.try_recv() {
                Ok(event) => {
                    thread.follow(event);
                }
                Err(_) => thread::sleep(Duration::from_millis(50)),
            }
        }
    }

    fn said(thread: &mut Thread) -> String {
        thread
            .last_turn()
            .map(|turn| turn.text())
            .unwrap_or_default()
    }

    #[test]
    #[ignore = "runs the real engine and a real CLI; set KRATOS_HOME, KRATOS_LIVE_FOLDER and KRATOS_LIVE_MODEL"]
    fn a_real_thread_asks_streams_stops_and_reopens() {
        use crate::{agent::Turn, threads::Entry};
        let folder = PathBuf::from(env::var_os("KRATOS_LIVE_FOLDER").expect("a test folder"));
        let engine = Engine::local_or_launched().expect("the engine runs");
        let wanted = env::var("KRATOS_LIVE_MODEL").expect("a model name such as Haiku 5.5");
        let chosen = [Provider::Claude, Provider::OpenAi]
            .iter()
            .flat_map(|provider| provider.models().iter().copied())
            .find(|model| model.name == wanted)
            .expect("a Claude or OpenAI model");
        let mut thread = Thread::new(0, "Live check".into(), chosen);
        thread.defaults.access = Access::Ask;
        let ask = "Create the file kratos-live.txt in the current folder containing exactly: hello. Then reply with only the word done.";
        thread.entries.push(Entry::You {
            text: ask.into(),
            files: Vec::new(),
        });
        thread.entries.push(Entry::Agent(Turn::live()));
        thread.sent_to_engine();
        let order = order(&thread).expect("the model runs in the engine");
        let id = engine
            .start(&folder, "Live check", order, ask)
            .expect("the thread starts");
        let followed = engine.follow(id.clone());
        settle(&mut thread, &followed, |thread| {
            thread.needs_you() || !thread.is_busy()
        });
        let approval = thread
            .last_turn()
            .and_then(|turn| turn.live_request())
            .expect("the command waits for approval");
        engine
            .decide(&approval, ApprovalDecision::Accept)
            .expect("the approval is sent");
        settle(&mut thread, &followed, |thread| !thread.is_busy());
        assert!(
            said(&mut thread).to_lowercase().contains("done"),
            "{}",
            said(&mut thread)
        );

        let slow = "Use your shell tool to run `ping -n 60 127.0.0.1`, then say finished.";
        thread.entries.push(Entry::You {
            text: slow.into(),
            files: Vec::new(),
        });
        thread.entries.push(Entry::Agent(Turn::live()));
        thread.sent_to_engine();
        engine.send(&id, slow).expect("the second message is sent");
        settle(&mut thread, &followed, |thread| {
            matches!(
                thread.backend,
                ThreadBackend::Live { unechoed, .. } if unechoed.turns == 0
            )
        });
        engine.stop(&id).expect("the stop is sent");
        settle(&mut thread, &followed, |thread| !thread.is_busy());
        assert_eq!(thread.entries.len(), 4, "no echo was shown twice");

        let saved = engine
            .saved_threads()
            .expect("the threads load")
            .into_iter()
            .find(|saved| saved.details.thread.id == id)
            .expect("the new thread is saved");
        let mut reopened = saved_thread(1, saved);
        assert_eq!(reopened.defaults.model.name, chosen.name);
        let replay = engine.follow(id.clone());
        settle(&mut reopened, &replay, |thread| {
            thread.entries.len() == 4 && !thread.is_busy()
        });
        assert!(said_first(&reopened).to_lowercase().contains("done"));

        engine.archive(&id).expect("the thread is archived");
        let left = engine.saved_threads().expect("the threads load");
        assert!(left.iter().all(|saved| saved.details.thread.id != id));
    }

    #[test]
    #[ignore = "drives a real CLI through a running engine"]
    fn a_thread_with_no_project_runs_in_its_own_folder_and_reopens_outside_any_project() {
        use crate::{agent::Turn, threads::Entry};
        let engine = Engine::local_or_launched().expect("the engine runs");
        let wanted = env::var("KRATOS_LIVE_MODEL").expect("a model name such as Haiku 5.5");
        let chosen = [Provider::Claude, Provider::OpenAi]
            .iter()
            .flat_map(|provider| provider.models().iter().copied())
            .find(|model| model.name == wanted)
            .expect("a Claude or OpenAI model");
        let mut thread = Thread::new(0, "No project check".into(), chosen);
        let ask = "Reply with only the word ready.";
        thread.entries.push(Entry::You {
            text: ask.into(),
            files: Vec::new(),
        });
        thread.entries.push(Entry::Agent(Turn::live()));
        thread.sent_to_engine();
        let folder = engine.no_project_folder();
        let id = engine
            .start(
                &folder,
                "No project check",
                order(&thread).expect("runs"),
                ask,
            )
            .expect("the thread starts");
        let followed = engine.follow(id.clone());
        settle(&mut thread, &followed, |thread| !thread.is_busy());
        assert!(
            said(&mut thread).to_lowercase().contains("ready"),
            "{}",
            said(&mut thread)
        );
        let saved = engine
            .saved_threads()
            .expect("the threads load")
            .into_iter()
            .find(|saved| saved.details.thread.id == id)
            .expect("the new thread is saved");
        assert_eq!(Path::new(&saved.folder), folder);
        assert_eq!(saved_thread(1, saved).workspace, WorkspaceTarget::NoProject);
        engine.archive(&id).expect("the thread is archived");
    }

    fn said_first(thread: &Thread) -> String {
        thread
            .entries
            .iter()
            .find_map(|entry| match entry {
                crate::threads::Entry::Agent(turn) => Some(turn.text()),
                crate::threads::Entry::You { .. } => None,
            })
            .unwrap_or_default()
    }
}
