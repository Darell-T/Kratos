use fancy_regex::RegexBuilder;
use globset::GlobMatcher;
use serde::{Deserialize, Serialize};

use crate::diff::DiffFile;
use crate::paths::compile;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(try_from = "TriggerText", into = "TriggerText")]
pub struct Trigger(Compiled);

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum TriggerText {
    Path { glob: String },
    Code { pattern: String },
}

impl Trigger {
    pub fn path(glob: &str) -> Result<Self, TriggerError> {
        TriggerText::Path {
            glob: glob.to_owned(),
        }
        .try_into()
    }

    pub fn code(pattern: &str) -> Result<Self, TriggerError> {
        TriggerText::Code {
            pattern: pattern.to_owned(),
        }
        .try_into()
    }
}

impl PartialEq for Trigger {
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (Compiled::Path { glob: left, .. }, Compiled::Path { glob: right, .. }) => {
                left == right
            }
            (Compiled::Code { pattern: left, .. }, Compiled::Code { pattern: right, .. }) => {
                left == right
            }
            _ => false,
        }
    }
}

impl Eq for Trigger {}

impl From<Trigger> for TriggerText {
    fn from(trigger: Trigger) -> Self {
        match trigger.0 {
            Compiled::Path { glob, .. } => Self::Path { glob },
            Compiled::Code { pattern, .. } => Self::Code { pattern },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TriggerHit {
    Path {
        glob: String,
        path: String,
    },
    Code {
        pattern: String,
        path: String,
        line: String,
    },
}

pub const MAX_HITS: usize = 50;
pub const MAX_HIT_LINE: usize = 200;
pub(crate) const BACKTRACK_LIMIT: usize = 100_000;

pub(crate) const DEFAULT_PATHS: [&str; 6] = [
    "**/*{sandbox,Sandbox,permission,Permission,approval,Approval,credential,Credential}*",
    "**/.env",
    "**/.env.*",
    "**/build.rs",
    "**/.cargo/config",
    "**/.cargo/config.toml",
];

pub const DEFAULT_PATTERNS: [&str; 7] = [
    r"child_process|\bexeca\b|(?<!::)\bspawn(?:Sync)?\(|\bexecFile(?:Sync)?\(|\bexecSync\(|(?<!\.)\bexec\(|\bsubprocess\.|\bos\.system\(",
    r"\bCommand::new\(|\b(?:std|tokio)::process::(?:Command|Child|Stdio)\b|\btokio::process\b",
    r"\bfetch\(|\bhttps?\.(?:request|get)\(|\bnew WebSocket\(|\bnet\.(?:connect|createConnection)\(|\bcreateServer\(|\baxios\b|XMLHttpRequest",
    r"\b(?:reqwest|hyper|ureq|isahc|surf|tungstenite)::|\bTcpStream::connect\b|\bTcpListener::bind\b|\bUdpSocket::bind\b|\btokio::net::|\bstd::net::(?:Tcp|Udp)|\bconnect_async\(|\baxum::serve\b",
    r"\bfs::(?:remove_dir_all|remove_file|remove_dir|write|rename|copy|create_dir_all|hard_link)\b|\btokio::fs::(?:remove|write|rename|copy|create)|\bOpenOptions::new\(|\bFile::create\(|\bsymlink(?:_file|_dir)?\(",
    r"(?i:password|passwd|secret|api[_-]?key|access[_-]?token|auth[_-]?token|private[_-]?key|credential)",
    r"(?i:permission|sandbox|canUseTool|approval|chmod|setuid|\bsudo\b)",
];

pub fn default_triggers() -> Vec<Trigger> {
    let paths = DEFAULT_PATHS
        .iter()
        .map(|glob| Trigger::path(glob).expect("default globs are valid"));
    let patterns = DEFAULT_PATTERNS
        .iter()
        .map(|pattern| Trigger::code(pattern).expect("default regexes are valid"));
    paths.chain(patterns).collect()
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum TriggerError {
    #[error("REVIEW.md line {number}: {problem}: {text}")]
    BadLine {
        number: usize,
        problem: LineProblem,
        text: String,
    },
    #[error("invalid trigger `{trigger}`: {reason}")]
    Invalid { trigger: String, reason: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum LineProblem {
    #[error(r#"expected "path: <glob>" or "code: <regular expression>""#)]
    Unrecognized,
    #[error("the trigger is empty")]
    Empty,
    #[error("not a valid glob")]
    NotAGlob,
    #[error("not a valid regular expression")]
    NotARegex,
}

pub fn parse_triggers(review_md: Option<&str>) -> Result<Vec<Trigger>, TriggerError> {
    let lines: Vec<&str> = review_md.unwrap_or_default().lines().collect();
    let Some(open) = lines.iter().position(|line| fence_opening(line).is_some()) else {
        return Ok(default_triggers());
    };
    let fence = fence_opening(lines[open]).unwrap_or_default();
    let body = lines[open + 1..]
        .iter()
        .take_while(|line| !closes_fence(line, fence));
    let mut triggers = Vec::new();
    for (index, line) in body.enumerate() {
        let text = line.trim();
        if text.is_empty() || text.starts_with('#') {
            continue;
        }
        let number = open + 2 + index;
        let trigger = parse_line(text).map_err(|problem| TriggerError::BadLine {
            number,
            problem,
            text: text.to_owned(),
        })?;
        triggers.push(trigger);
    }
    Ok(triggers)
}

fn fence_opening(line: &str) -> Option<&str> {
    let unindented = line.trim_start_matches(' ');
    if line.len() - unindented.len() > 3 {
        return None;
    }
    let marker_char = unindented
        .chars()
        .next()
        .filter(|c| matches!(c, '`' | '~'))?;
    let marker_len = unindented.chars().take_while(|c| *c == marker_char).count();
    let (marker, info) = unindented.split_at(marker_len);
    (marker_len >= 3 && info.trim() == "kratos-security").then_some(marker)
}

fn closes_fence(line: &str, fence: &str) -> bool {
    let unindented = line.trim_start_matches(' ');
    let Some(marker_char) = fence.chars().next() else {
        return false;
    };
    let run = unindented.chars().take_while(|c| *c == marker_char).count();
    line.len() - unindented.len() <= 3 && run >= fence.len() && unindented[run..].trim().is_empty()
}

fn parse_line(line: &str) -> Result<Trigger, LineProblem> {
    let (kind, value) = line.split_once(':').ok_or(LineProblem::Unrecognized)?;
    let value = value.trim();
    if kind != "path" && kind != "code" {
        return Err(LineProblem::Unrecognized);
    }
    if value.is_empty() {
        return Err(LineProblem::Empty);
    }
    if kind == "path" {
        return Trigger::path(value).map_err(|_| LineProblem::NotAGlob);
    }
    Trigger::code(value).map_err(|_| LineProblem::NotARegex)
}

#[derive(Clone, Debug)]
enum Compiled {
    Path {
        glob: String,
        matcher: GlobMatcher,
    },
    Code {
        pattern: String,
        regex: fancy_regex::Regex,
    },
}

impl TryFrom<TriggerText> for Trigger {
    type Error = TriggerError;

    fn try_from(source: TriggerText) -> Result<Self, Self::Error> {
        let compiled = match source {
            TriggerText::Path { glob } => {
                let matcher = compile(&glob)
                    .map_err(|error| TriggerError::Invalid {
                        trigger: glob.clone(),
                        reason: error.to_string(),
                    })?
                    .compile_matcher();
                Compiled::Path { glob, matcher }
            }
            TriggerText::Code { pattern } => {
                let regex = RegexBuilder::new(&pattern)
                    .backtrack_limit(BACKTRACK_LIMIT)
                    .build()
                    .map_err(|error| TriggerError::Invalid {
                        trigger: pattern.clone(),
                        reason: error.to_string(),
                    })?;
                Compiled::Code { pattern, regex }
            }
        };
        Ok(Self(compiled))
    }
}

pub fn match_triggers(triggers: &[Trigger], files: &[DiffFile]) -> Vec<TriggerHit> {
    files
        .iter()
        .flat_map(|file| {
            triggers
                .iter()
                .filter_map(move |trigger| hit(&trigger.0, file))
        })
        .take(MAX_HITS)
        .collect()
}

fn hit(trigger: &Compiled, file: &DiffFile) -> Option<TriggerHit> {
    match trigger {
        Compiled::Path { glob, matcher } => {
            matcher.is_match(&file.path).then(|| TriggerHit::Path {
                glob: glob.clone(),
                path: file.path.clone(),
            })
        }
        Compiled::Code { pattern, regex } => {
            let line = file
                .added
                .iter()
                .find(|added| regex.is_match(added).unwrap_or(true))?;
            Some(TriggerHit::Code {
                pattern: pattern.clone(),
                path: file.path.clone(),
                line: line.trim().chars().take(MAX_HIT_LINE).collect(),
            })
        }
    }
}
