use std::collections::HashSet;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, BufReader};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(transparent)]
pub struct SessionId(Uuid);

impl From<Uuid> for SessionId {
    fn from(id: Uuid) -> Self {
        Self(id)
    }
}

impl FromStr for SessionId {
    type Err = TranscriptError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Uuid::parse_str(text)
            .map(Self)
            .map_err(TranscriptError::InvalidId)
    }
}

impl fmt::Display for SessionId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionStart {
    New(SessionId),
    Resume(SessionId),
}

impl SessionStart {
    pub fn for_session(
        claude_home: &Path,
        cwd: &Path,
        id: SessionId,
    ) -> Result<Self, TranscriptError> {
        let path = transcript_path(claude_home, cwd, id);
        match std::fs::metadata(&path) {
            Ok(metadata) if metadata.is_file() => Ok(Self::Resume(id)),
            Ok(_) => Err(TranscriptError::NotAFile(path)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::New(id)),
            Err(source) => Err(TranscriptError::Read { path, source }),
        }
    }

    pub(crate) fn flag(self) -> String {
        match self {
            Self::New(id) => format!("--session-id={id}"),
            Self::Resume(id) => format!("--resume={id}"),
        }
    }
}

#[must_use]
pub fn transcript_path(claude_home: &Path, cwd: &Path, id: SessionId) -> PathBuf {
    let physical = if cfg!(windows) {
        None
    } else {
        std::fs::canonicalize(cwd).ok()
    };
    let project: String = physical
        .as_deref()
        .unwrap_or(cwd)
        .to_string_lossy()
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character
            } else {
                '-'
            }
        })
        .collect();
    claude_home
        .join(".claude")
        .join("projects")
        .join(project)
        .join(format!("{id}.jsonl"))
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeliveredMessages {
    pub ids: HashSet<String>,
    pub incomplete: bool,
}

pub async fn delivered_message_ids(path: &Path) -> Result<DeliveredMessages, TranscriptError> {
    let read_error = |source| TranscriptError::Read {
        path: path.to_owned(),
        source,
    };
    let file = match tokio::fs::File::open(path).await {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(DeliveredMessages::default());
        }
        Err(source) => return Err(read_error(source)),
    };
    let mut reader = BufReader::new(file);
    let mut delivered = DeliveredMessages::default();
    let mut line = Vec::new();
    loop {
        line.clear();
        if reader
            .read_until(b'\n', &mut line)
            .await
            .map_err(read_error)?
            == 0
        {
            return Ok(delivered);
        }
        let id = serde_json::from_slice::<Value>(&line)
            .map_err(drop)
            .and_then(|row| delivery_id(&row).map(|id| id.map(str::to_owned)));
        match id {
            Ok(Some(id)) => {
                delivered.ids.insert(id);
            }
            Ok(None) => {}
            Err(()) => delivered.incomplete = true,
        }
    }
}

fn delivery_id(row: &Value) -> Result<Option<&str>, ()> {
    let marker = match row["type"].as_str() {
        Some("user") => &row["uuid"],
        Some("attachment") if row["attachment"]["type"] == "queued_command" => {
            &row["attachment"]["source_uuid"]
        }
        _ => return Ok(None),
    };
    marker
        .as_str()
        .filter(|id| !id.trim().is_empty())
        .map(Some)
        .ok_or(())
}

#[derive(Debug, thiserror::Error)]
pub enum TranscriptError {
    #[error("invalid Claude session id: {0}")]
    InvalidId(#[source] uuid::Error),
    #[error("Claude transcript is not a file: {}", .0.display())]
    NotAFile(PathBuf),
    #[error("cannot read Claude transcript {}: {source}", .path.display())]
    Read {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
}
