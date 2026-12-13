use std::ffi::OsString;
use std::io;
use std::path::PathBuf;

use kratos_protocol::{DEFAULT_PORT, HOME_VAR, ThreadId, engine_home};

pub(crate) const PORT_VAR: &str = "KRATOS_PORT";
pub(crate) const THREAD_ID_VAR: &str = "KRATOS_THREAD_ID";

pub fn home_from_env() -> Result<(PathBuf, Option<PathBuf>), ConfigError> {
    let user_home = std::env::home_dir();
    let requested = engine_home(std::env::var_os(HOME_VAR), user_home.as_deref())
        .ok_or(ConfigError::NoHomeFolder)?;
    let home = std::path::absolute(&requested).map_err(|source| ConfigError::Home {
        path: requested,
        source,
    })?;
    Ok((home, user_home))
}

pub fn port_from_env() -> Result<u16, ConfigError> {
    match non_empty_var(PORT_VAR) {
        Some(raw) => {
            let text = raw.to_string_lossy().into_owned();
            text.parse().map_err(|_| ConfigError::Port(text))
        }
        None => Ok(DEFAULT_PORT),
    }
}

pub fn codex_home_from_env(user_home: Option<&std::path::Path>) -> Option<PathBuf> {
    non_empty_var("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| user_home.map(|home| home.join(".codex")))
        .and_then(|codex_home| std::path::absolute(codex_home).ok())
}

pub fn mcp_thread_from_env() -> Option<ThreadId> {
    std::env::var(THREAD_ID_VAR)
        .ok()
        .filter(|id| !id.is_empty())
        .map(ThreadId::new)
}

pub fn non_empty_var(name: &str) -> Option<OsString> {
    std::env::var_os(name).filter(|value| !value.is_empty())
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("KRATOS_PORT must be an integer between 0 and 65535, got \"{0}\"")]
    Port(String),
    #[error("cannot find the user's home folder; set KRATOS_HOME")]
    NoHomeFolder,
    #[error("cannot make KRATOS_HOME {} absolute: {source}", path.display())]
    Home {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
}
