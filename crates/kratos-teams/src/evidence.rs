use std::time::Duration;

use kratos_protocol::CommandResult;
use serde::{Deserialize, Serialize};

use crate::diff::Diff;
use crate::paths::{RepoPath, RepoPathError, repo_path};
use crate::reports::{FindingReport, Kind, Location};

pub(crate) const EVIDENCE_TIMEOUT: Duration = Duration::from_secs(120);

pub(crate) const MIN_QUOTE_LEN: usize = 12;

const OUTPUT_TAIL_CHARS: usize = 4000;

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum LocationProblem {
    #[error(transparent)]
    InvalidPath(#[from] RepoPathError),
    #[error("{0} does not exist in the reviewed commit.")]
    NoSuchFile(String),
    #[error("{path} has no line {line}. It has {lines}.")]
    NoSuchLine { path: String, line: u32, lines: u32 },
}

pub fn location_problem(location: &Location, file_text: Option<&str>) -> Option<LocationProblem> {
    let path = match RepoPath::new(&location.path) {
        Ok(path) => path,
        Err(error) => return Some(error.into()),
    };
    let path = String::from(path);
    let Some(text) = file_text else {
        return Some(LocationProblem::NoSuchFile(path));
    };
    let lines = line_count(text);
    (location.line < 1 || location.line > lines).then_some(LocationProblem::NoSuchLine {
        path,
        line: location.line,
        lines,
    })
}

fn line_count(text: &str) -> u32 {
    let breaks = text.matches('\n').count();
    let lines = if text.is_empty() || text.ends_with('\n') {
        breaks
    } else {
        breaks + 1
    };
    u32::try_from(lines).unwrap_or(u32::MAX)
}

pub fn quote_appears(quote: &str, sources: &[&str]) -> bool {
    let wanted = collapse_whitespace(quote);
    wanted.chars().count() >= MIN_QUOTE_LEN
        && sources
            .iter()
            .any(|source| collapse_whitespace(source).contains(&wanted))
}

fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandJudgment {
    Fails { output: String },
    Passes { output: String },
    Inconclusive { why: DropWhy, output: String },
}

pub fn judge_command(result: &CommandResult) -> CommandJudgment {
    match result {
        CommandResult::Exited {
            exit_code,
            stdout,
            stderr,
        } => {
            let both: Vec<&str> = [stdout.as_str(), stderr.as_str()]
                .into_iter()
                .filter(|text| !text.is_empty())
                .collect();
            let output = tail_chars(&both.join("\n"), OUTPUT_TAIL_CHARS);
            if *exit_code == 0 {
                CommandJudgment::Passes { output }
            } else {
                CommandJudgment::Fails { output }
            }
        }
        CommandResult::TimedOut { output } => CommandJudgment::Inconclusive {
            why: DropWhy::CommandTimedOut,
            output: tail_chars(output, OUTPUT_TAIL_CHARS),
        },
        CommandResult::Refused { error } => CommandJudgment::Inconclusive {
            why: DropWhy::CommandRefused,
            output: tail_chars(error, OUTPUT_TAIL_CHARS),
        },
    }
}

pub(crate) fn tail_chars(text: &str, limit: usize) -> String {
    let skipped = text.chars().count().saturating_sub(limit);
    text.chars().skip(skipped).collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DropWhy {
    Location,
    Quote,
    CommandPassed,
    CommandTimedOut,
    CommandRefused,
}

impl DropWhy {
    pub(crate) fn explanation(self) -> &'static str {
        match self {
            DropWhy::Location => "the location does not exist",
            DropWhy::Quote => "the quote is not in the task or the project rules",
            DropWhy::CommandPassed => "the command exited 0",
            DropWhy::CommandTimedOut => "the command timed out",
            DropWhy::CommandRefused => "the sandbox refused the command",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DropReason {
    pub why: DropWhy,
    pub detail: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EvidenceCheck {
    Confirmed {
        inside_new_diff: bool,
        output: Option<String>,
    },
    Dropped {
        reason: DropReason,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rerun {
    pub verdict: RerunVerdict,
    pub output: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RerunVerdict {
    Fails,
    Passes,
    Inconclusive,
}

pub fn rerun(result: &CommandResult) -> Rerun {
    let (verdict, output) = match judge_command(result) {
        CommandJudgment::Fails { output } => (RerunVerdict::Fails, output),
        CommandJudgment::Passes { output } => (RerunVerdict::Passes, output),
        CommandJudgment::Inconclusive { output, .. } => (RerunVerdict::Inconclusive, output),
    };
    Rerun { verdict, output }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapturedText {
    pub text: String,
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "ProbeCaptureWire", into = "ProbeCaptureWire")]
pub struct ProbeCapture {
    pub path: String,
    pub content: Option<CapturedText>,
}

#[derive(Serialize, Deserialize)]
struct ProbeCaptureWire {
    path: String,
    content: Option<String>,
    truncated: bool,
}

impl From<ProbeCaptureWire> for ProbeCapture {
    fn from(wire: ProbeCaptureWire) -> Self {
        Self {
            path: wire.path,
            content: wire.content.map(|text| CapturedText {
                text,
                truncated: wire.truncated,
            }),
        }
    }
}

impl From<ProbeCapture> for ProbeCaptureWire {
    fn from(capture: ProbeCapture) -> Self {
        let (content, truncated) = match capture.content {
            Some(captured) => (Some(captured.text), captured.truncated),
            None => (None, false),
        };
        Self {
            path: capture.path,
            content,
            truncated,
        }
    }
}

pub struct Seen<'a> {
    pub file_text: Option<&'a str>,
    pub sources: &'a [&'a str],
    pub diff: Option<&'a Diff>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Start {
    Done(EvidenceCheck),
    RunCommand(String),
    NothingToCheck,
}

fn dropped(why: DropWhy, detail: impl Into<String>) -> EvidenceCheck {
    EvidenceCheck::Dropped {
        reason: DropReason {
            why,
            detail: detail.into(),
        },
    }
}

fn inside_new_diff(location: &Location, diff: Option<&Diff>) -> bool {
    diff.is_none_or(|diff| diff.touches(&repo_path(&location.path), location.line))
}

pub fn start_check(finding: &FindingReport, seen: &Seen<'_>) -> Start {
    if !finding.can_block() {
        return Start::NothingToCheck;
    }
    if let Some(problem) = location_problem(&finding.location, seen.file_text) {
        return Start::Done(dropped(DropWhy::Location, problem.to_string()));
    }
    if finding.kind == Kind::Bug {
        return Start::RunCommand(finding.evidence.clone());
    }
    Start::Done(if quote_appears(&finding.evidence, seen.sources) {
        EvidenceCheck::Confirmed {
            inside_new_diff: inside_new_diff(&finding.location, seen.diff),
            output: None,
        }
    } else {
        dropped(DropWhy::Quote, finding.evidence.clone())
    })
}

pub fn finish_check(
    finding: &FindingReport,
    result: &CommandResult,
    diff: Option<&Diff>,
) -> EvidenceCheck {
    match judge_command(result) {
        CommandJudgment::Fails { output } => EvidenceCheck::Confirmed {
            inside_new_diff: inside_new_diff(&finding.location, diff),
            output: Some(output),
        },
        CommandJudgment::Passes { .. } => dropped(DropWhy::CommandPassed, finding.evidence.clone()),
        CommandJudgment::Inconclusive { why, .. } => dropped(why, finding.evidence.clone()),
    }
}
