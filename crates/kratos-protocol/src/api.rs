use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const HOME_VAR: &str = "KRATOS_HOME";
pub const DEFAULT_PORT: u16 = 4200;
pub const CLIENT_TOKEN_FILE: &str = "client-token";
pub const ACTING_THREAD_HEADER: &str = "Kratos-Thread";

pub fn engine_home(home_var: Option<OsString>, user_home: Option<&Path>) -> Option<PathBuf> {
    home_var
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
        .or_else(|| user_home.map(|home| home.join(".kratos")))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub error: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Health {
    pub ok: bool,
}
