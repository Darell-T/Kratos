use std::fmt;

use globset::GlobMatcher;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::paths::{PatternError, RepoPath, compile, repo_path};

#[derive(Clone)]
pub struct ScopePattern {
    text: RepoPath,
    matcher: GlobMatcher,
}

impl ScopePattern {
    pub fn new(glob: &str) -> Result<ScopePattern, PatternError> {
        let text = RepoPath::new(glob.trim())?;
        let matcher = compile(text.as_str())?.compile_matcher();
        Ok(ScopePattern { text, matcher })
    }

    pub fn as_str(&self) -> &str {
        self.text.as_str()
    }

    pub fn covers(&self, path: &str) -> bool {
        self.matcher.is_match(repo_path(path))
    }
}

impl fmt::Debug for ScopePattern {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "ScopePattern({:?})", self.text.as_str())
    }
}

impl PartialEq for ScopePattern {
    fn eq(&self, other: &ScopePattern) -> bool {
        self.text == other.text
    }
}

impl Eq for ScopePattern {}

impl Serialize for ScopePattern {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.text.as_str())
    }
}

impl<'de> Deserialize<'de> for ScopePattern {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<ScopePattern, D::Error> {
        let text = String::deserialize(deserializer)?;
        ScopePattern::new(&text).map_err(serde::de::Error::custom)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskPlan {
    pub build: String,
    pub done_means: Vec<String>,
    pub scope: Vec<ScopePattern>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PlanProblem {
    #[error("build: must say what to build")]
    NothingToBuild,
    #[error("done_means: must hold at least one checkable statement")]
    NoDoneMeans,
    #[error("done_means: a statement is blank")]
    BlankDoneMeans,
    #[error("files_in_scope: must name the files in scope, or `**` when every file is")]
    NoScope,
}

impl TaskPlan {
    pub fn new(
        build: String,
        done_means: Vec<String>,
        scope: Vec<ScopePattern>,
    ) -> Result<TaskPlan, PlanProblem> {
        if crate::is_blank(&build) {
            return Err(PlanProblem::NothingToBuild);
        }
        if done_means.is_empty() {
            return Err(PlanProblem::NoDoneMeans);
        }
        if done_means
            .iter()
            .any(|statement| crate::is_blank(statement))
        {
            return Err(PlanProblem::BlankDoneMeans);
        }
        if scope.is_empty() {
            return Err(PlanProblem::NoScope);
        }
        Ok(TaskPlan {
            build,
            done_means,
            scope,
        })
    }

    pub(crate) fn quotable(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.build.as_str()).chain(self.done_means.iter().map(String::as_str))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanChangeRequest {
    pub reason: String,
    pub extra_scope: Vec<ScopePattern>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Amendment {
    pub reason: String,
    pub extra_scope: Vec<ScopePattern>,
    pub instructions: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeConstraints {
    pub test_paths: Vec<ScopePattern>,
    pub note: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ScopeSource {
    ApprovedPlan,
    TaskRequest,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Scope {
    pub source: ScopeSource,
    pub patterns: Vec<ScopePattern>,
}

impl Scope {
    pub fn covers(&self, path: &str) -> bool {
        self.patterns.is_empty() || self.patterns.iter().any(|pattern| pattern.covers(path))
    }

    pub fn outside<'a>(&self, files: impl IntoIterator<Item = &'a str>) -> Vec<String> {
        let mut outside: Vec<String> = Vec::new();
        for file in files {
            let path = repo_path(file);
            if !self.covers(&path) && !outside.contains(&path) {
                outside.push(path);
            }
        }
        outside
    }
}
