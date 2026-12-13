use std::ffi::OsString;
use std::io;
use std::net::{Ipv4Addr, TcpListener};
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc;

use kratos_api_client::{Client, ClientError};
use kratos_claude_client::locate_claude;
use kratos_codex_client::{LocateError, locate_codex};
use kratos_command_safety::DangerousCommandPlatform;
use kratos_store::{
    BackupId, InvalidBackupId, KratosWorktree, OpenError, RestoreError, Store, StoreError,
};

use kratos_engine::config::{
    ConfigError, codex_home_from_env, home_from_env, mcp_thread_from_env, non_empty_var,
    port_from_env,
};
use kratos_engine::hub::Hub;
use kratos_engine::mcp::{self, McpServer};
use kratos_engine::providers::Providers;
use kratos_engine::providers::claude::ClaudeSettings;
use kratos_engine::providers::codex::{CodexSettings, ProtectedFolders};
use kratos_engine::scheduler;
use kratos_engine::server::{self, ClientToken, ServerState};
use kratos_engine::store_thread::{self, StoreThread};
use kratos_engine::usage::UsageTracker;
use kratos_engine::worktrees::Worktrees;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const CLAUDE_STOP_TIMEOUT: Duration = Duration::from_secs(10);
const CODEX_INTERRUPT_GRACE: Duration = Duration::from_secs(4);
const SESSION_IDLE_CLOSE: Duration = Duration::from_secs(30 * 60);
const REPORT_TURN_WAIT: Duration = Duration::from_secs(10);
const CLAUDE_RELEASES: &str = "https://downloads.claude.ai/claude-code-releases";
const RESTART_WAIT: Duration = Duration::from_secs(1);
const MAX_RESTARTS: u32 = 5;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), StartError> {
    let arguments: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|argument| argument.to_string_lossy().into_owned())
        .collect();
    match &arguments[..] {
        [] => serve(),
        [command] if command == mcp::SUBCOMMAND => mcp(),
        [command, id] if command == "restore" => restore(&id.parse()?),
        _ => Err(StartError::Usage),
    }
}

fn mcp() -> Result<(), StartError> {
    let (home, _) = home_from_env()?;
    let port = port_from_env()?;
    let thread_id = mcp_thread_from_env().ok_or(StartError::McpThread)?;
    let client = Client::new(&format!("http://127.0.0.1:{port}"))
        .expect("a loopback address is valid")
        .with_token_from(&home);
    let caller = mcp::Caller::new(client, thread_id)?;
    mcp::serve(&caller, io::stdin().lock(), io::stdout())?;
    Ok(())
}

fn serve() -> Result<(), StartError> {
    #[cfg(windows)]
    kratos_process::contain_current_process().map_err(StartError::Contain)?;
    let (home, user_home) = home_from_env()?;
    let port = port_from_env()?;
    let (store, listener, token, worktrees) = prepare_engine(&home, port)?;
    let unfinished = store.unfinished_worktrees()?;
    println!(
        "Kratos engine listening on http://127.0.0.1:{} (data in {})",
        listener.local_addr()?.port(),
        home.display()
    );
    let (store_thread, store_jobs) = store_thread::channel();
    let store_handle = std::thread::spawn(move || store_jobs.run(store));
    let outcome = run_server(
        listener,
        store_thread,
        &home,
        user_home.as_deref(),
        token,
        worktrees,
        unfinished,
    );
    let _ = store_handle.join();
    outcome
}

fn prepare_engine(
    home: &Path,
    port: u16,
) -> Result<(Store, TcpListener, ClientToken, Worktrees), StartError> {
    let store = Store::open(home)?;
    if let Some(backup) = store.backup_taken() {
        println!(
            "Backed up the version {} database to {} before migrating it",
            backup.source_version,
            backup.path.display()
        );
    }
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))
        .map_err(|source| StartError::Listen { port, source })?;
    listener.set_nonblocking(true)?;
    let token = ClientToken::issue(home).map_err(StartError::Token)?;
    let gh_exe = non_empty_var("GH_EXE").unwrap_or_else(|| "gh".into());
    let worktrees = Worktrees::open(home, gh_exe).map_err(StartError::Hooks)?;
    Ok((store, listener, token, worktrees))
}

fn run_server(
    listener: TcpListener,
    store: StoreThread,
    home: &Path,
    user_home: Option<&Path>,
    token: ClientToken,
    worktrees: Worktrees,
    unfinished: Vec<KratosWorktree>,
) -> Result<(), StartError> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let listener = tokio::net::TcpListener::from_std(listener)?;
        let hub = Hub::new(store.clone());
        let usage = UsageTracker::default();
        let port = listener.local_addr()?.port();
        let (limit_stops, stops) = mpsc::unbounded_channel();
        let protected = protected_folders(home, user_home);
        let providers: Providers = Providers::start_all(
            codex_settings(home, port, protected.clone()).map_err(|error| error.to_string()),
            claude_settings(user_home, protected).map_err(|error| error.to_string()),
            &hub,
            &store,
            &usage,
            limit_stops,
        )
        .await?;
        let scheduler = if providers.none_running() {
            None
        } else {
            Some(
                scheduler::start(
                    hub.clone(),
                    store.clone(),
                    usage.clone(),
                    providers.clone(),
                    stops,
                )
                .await?,
            )
        };
        let state = ServerState {
            hub,
            store,
            providers,
            scheduler,
            usage,
            token,
            worktrees: Arc::new(worktrees),
        };
        let (sweep_worktrees, sweep_store) = (state.worktrees.clone(), state.store.clone());
        tokio::spawn(async move { sweep_worktrees.sweep(&sweep_store, unfinished).await });
        server::serve(listener, state.clone(), shutdown_signal()).await?;
        state.providers.shutdown().await;
        Ok(())
    })
}

fn protected_folders(home: &Path, user_home: Option<&Path>) -> ProtectedFolders {
    ProtectedFolders::new(
        home.to_path_buf(),
        codex_home_from_env(user_home),
        user_home.map(Path::to_path_buf),
    )
}

fn claude_settings(
    user_home: Option<&Path>,
    protected: ProtectedFolders,
) -> Result<ClaudeSettings, ClaudeMissing> {
    let claude_exe = std::env::var_os("CLAUDE_EXE");
    let path = std::env::var_os("PATH");
    let program = locate_claude(claude_exe.as_deref(), path.as_deref())?;
    let claude_home = user_home.ok_or(ClaudeMissing::NoHomeFolder)?.to_path_buf();
    Ok(ClaudeSettings {
        protected,
        program,
        release_feed: CLAUDE_RELEASES.to_owned(),
        claude_home,
        env_set: Vec::new(),
        stop_timeout: CLAUDE_STOP_TIMEOUT,
        idle_close: SESSION_IDLE_CLOSE,
        report_turn_wait: REPORT_TURN_WAIT,
        control_timeout: REQUEST_TIMEOUT,
        max_line_bytes: kratos_claude_client::MAX_LINE_BYTES,
        restart_wait: RESTART_WAIT,
        max_restarts: MAX_RESTARTS,
    })
}

fn codex_settings(
    home: &Path,
    port: u16,
    protected: ProtectedFolders,
) -> Result<CodexSettings, CodexMissing> {
    let codex_exe = std::env::var_os("CODEX_EXE");
    let path = std::env::var_os("PATH");
    let program = locate_codex(codex_exe.as_deref(), path.as_deref())?;
    let server_folder = home.join("codex-server");
    std::fs::create_dir_all(&server_folder).map_err(CodexMissing::ServerFolder)?;
    Ok(CodexSettings {
        program,
        extra_args: Vec::<OsString>::new(),
        env_set: Vec::new(),
        server_folder,
        protected,
        stop_timeout: CODEX_INTERRUPT_GRACE,
        request_timeout: REQUEST_TIMEOUT,
        platform: DangerousCommandPlatform::host(),
        mcp: Some(McpServer {
            program: std::env::current_exe().map_err(CodexMissing::Engine)?,
            home: home.to_path_buf(),
            port,
        }),
    })
}

#[derive(Debug, thiserror::Error)]
enum ClaudeMissing {
    #[error(transparent)]
    Locate(#[from] kratos_claude_client::LocateError),
    #[error("cannot find the user's home folder, where Claude keeps its history")]
    NoHomeFolder,
}

#[derive(Debug, thiserror::Error)]
enum CodexMissing {
    #[error(transparent)]
    Locate(#[from] LocateError),
    #[error("cannot create Codex's working folder: {0}")]
    ServerFolder(#[source] io::Error),
    #[error("cannot find the engine's own binary for the MCP server: {0}")]
    Engine(#[source] io::Error),
}

#[cfg(not(windows))]
async fn shutdown_signal() {
    if let Err(error) = tokio::signal::ctrl_c().await {
        eprintln!("cannot listen for Ctrl+C: {error}");
        std::future::pending::<()>().await;
    }
}

#[cfg(windows)]
async fn shutdown_signal() {
    let signals = (
        tokio::signal::windows::ctrl_c(),
        tokio::signal::windows::ctrl_break(),
    );
    let (mut ctrl_c, mut ctrl_break) = match signals {
        (Ok(ctrl_c), Ok(ctrl_break)) => (ctrl_c, ctrl_break),
        (Err(error), _) | (_, Err(error)) => {
            eprintln!("cannot listen for console shutdown signals: {error}");
            return std::future::pending().await;
        }
    };
    tokio::select! {
        _ = ctrl_c.recv() => {},
        _ = ctrl_break.recv() => {},
    }
}

fn restore(id: &BackupId) -> Result<(), StartError> {
    let (home, _) = home_from_env()?;
    let restored = kratos_store::restore(&home, id)?;
    println!(
        "Restored backup {} (version {}) as the database in {}",
        restored.restored.id,
        restored.restored.source_version,
        home.display()
    );
    if let Some(replaced) = restored.replaced {
        println!(
            "The database it replaced is saved as backup {} (version {})",
            replaced.id, replaced.source_version
        );
    }
    Ok(())
}

#[derive(Debug, thiserror::Error)]
enum StartError {
    #[cfg(windows)]
    #[error(
        "cannot put the engine in a Windows job object; refusing to start because agent processes could outlive it: {0}"
    )]
    Contain(#[source] io::Error),
    #[error(transparent)]
    Client(#[from] ClientError),
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error(transparent)]
    Open(#[from] OpenError),
    #[error(transparent)]
    Restore(#[from] RestoreError),
    #[error(transparent)]
    BackupId(#[from] InvalidBackupId),
    #[error("cannot listen on 127.0.0.1:{port}: {source}")]
    Listen {
        port: u16,
        #[source]
        source: io::Error,
    },
    #[error("cannot run the server: {0}")]
    Server(#[from] io::Error),
    #[error("cannot make the folders Kratos's git commands use: {0}")]
    Hooks(#[source] io::Error),
    #[error("cannot write the client token: {0}")]
    Token(#[source] io::Error),
    #[error("cannot read what the last engine left unfinished: {0}")]
    Records(#[from] StoreError),
    #[error("usage: kratos-engine [restore <backup-id> | mcp]")]
    Usage,
    #[error("kratos-engine mcp needs KRATOS_THREAD_ID, the thread whose agent it serves")]
    McpThread,
}
