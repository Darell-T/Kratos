use std::cmp::Ordering;

use serde::Deserialize;

use crate::{
    cli::{self, CommandError},
    provider::Provider,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AgentCli {
    ClaudeCode,
    Codex,
    Grok,
}

impl AgentCli {
    const ALL: [Self; 3] = [Self::ClaudeCode, Self::Codex, Self::Grok];

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::Codex => "Codex",
            Self::Grok => "Grok",
        }
    }

    pub(super) fn provider(self) -> Provider {
        match self {
            Self::ClaudeCode => Provider::Claude,
            Self::Codex => Provider::OpenAi,
            Self::Grok => Provider::GrokBuild,
        }
    }

    fn check_versions(self) -> Option<VersionPair> {
        let from_npm = |package| {
            Some(VersionPair {
                installed: extract_version(&self.run(&["--version"]).ok()?)?,
                latest: extract_version(
                    &cli::run_first("npm", &["npm.cmd"], &["view", package, "version"]).ok()?,
                )?,
            })
        };
        match self {
            Self::ClaudeCode => from_npm("@anthropic-ai/claude-code"),
            Self::Codex => from_npm("@openai/codex"),
            Self::Grok => parse_grok_check(&self.run(&["update", "--check", "--json"]).ok()?),
        }
    }

    pub(super) fn install_update(self) -> Result<(), CommandError> {
        self.run(&["update"]).map(drop)
    }

    fn run(self, args: &[&str]) -> Result<String, CommandError> {
        let (primary, fallbacks): (&str, &[&str]) = match self {
            Self::ClaudeCode => ("claude", &["claude.cmd"]),
            Self::Codex => ("codex", &["codex.cmd"]),
            Self::Grok => ("grok", &["grok.cmd"]),
        };
        cli::run_first(primary, fallbacks, args)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct VersionPair {
    pub(super) installed: String,
    pub(super) latest: String,
}

impl VersionPair {
    fn has_update(&self) -> bool {
        let (Some(latest), Some(installed)) = (
            ParsedVersion::parse(&self.latest),
            ParsedVersion::parse(&self.installed),
        ) else {
            return false;
        };
        latest > installed
    }
}

#[derive(Debug, PartialEq, Eq)]
enum PreId {
    Numeric(u64),
    Text(String),
}

impl Ord for PreId {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Numeric(a), Self::Numeric(b)) => a.cmp(b),
            (Self::Numeric(_), Self::Text(_)) => Ordering::Less,
            (Self::Text(_), Self::Numeric(_)) => Ordering::Greater,
            (Self::Text(a), Self::Text(b)) => a.cmp(b),
        }
    }
}

impl PartialOrd for PreId {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Debug, PartialEq, Eq)]
struct ParsedVersion {
    core: Vec<u64>,
    prerelease: Option<Vec<PreId>>,
}

impl ParsedVersion {
    fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw
            .trim()
            .strip_prefix(['v', 'V'])
            .unwrap_or_else(|| raw.trim());
        let without_build = trimmed.split_once('+').map_or(trimmed, |(head, _)| head);
        let (core_str, pre_str) = match without_build.split_once('-') {
            Some((core, pre)) => (core, Some(pre)),
            None => (without_build, None),
        };
        let mut core: Vec<u64> = core_str
            .split('.')
            .map(|part| part.parse::<u64>().ok())
            .collect::<Option<Vec<_>>>()?;
        if core.is_empty() {
            return None;
        }
        while core.len() > 1 && core.last() == Some(&0) {
            core.pop();
        }
        let prerelease = match pre_str {
            Some(pre) => {
                let ids: Vec<PreId> = pre
                    .split('.')
                    .map(|part| {
                        if part.is_empty() {
                            return None;
                        }
                        Some(
                            part.parse::<u64>()
                                .map_or_else(|_| PreId::Text(part.to_owned()), PreId::Numeric),
                        )
                    })
                    .collect::<Option<Vec<_>>>()?;
                Some(ids)
            }
            None => None,
        };
        Some(Self { core, prerelease })
    }
}

impl Ord for ParsedVersion {
    fn cmp(&self, other: &Self) -> Ordering {
        self.core
            .cmp(&other.core)
            .then_with(|| match (&self.prerelease, &other.prerelease) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => a.cmp(b),
            })
    }
}

impl PartialOrd for ParsedVersion {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn extract_version(output: &str) -> Option<String> {
    output
        .split_whitespace()
        .find(|word| word.starts_with(|c: char| c.is_ascii_digit()) && word.contains('.'))
        .map(str::to_owned)
}

fn parse_grok_check(json: &str) -> Option<VersionPair> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct GrokCheckOutput {
        current_version: String,
        latest_version: String,
    }
    let parsed: GrokCheckOutput = serde_json::from_str(json.trim()).ok()?;
    Some(VersionPair {
        installed: parsed.current_version,
        latest: parsed.latest_version,
    })
}

pub(super) fn check_all_agents() -> Vec<(AgentCli, VersionPair)> {
    std::thread::scope(|scope| {
        let handles =
            AgentCli::ALL.map(|agent| scope.spawn(move || (agent, agent.check_versions())));
        handles
            .into_iter()
            .filter_map(|handle| handle.join().ok())
            .filter_map(|(agent, versions)| {
                Some((agent, versions.filter(VersionPair::has_update)?))
            })
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_version_handles_each_cli_format() {
        assert_eq!(
            extract_version("2.1.329 (Claude Code)").as_deref(),
            Some("2.1.329")
        );
        assert_eq!(
            extract_version("codex-cli 0.170.0\n").as_deref(),
            Some("0.170.0")
        );
        assert_eq!(extract_version("2.1.337\n").as_deref(), Some("2.1.337"));
        assert_eq!(extract_version("command not found"), None);
    }

    #[test]
    fn parse_grok_check_reads_both_versions() {
        let json =
            r#"{"currentVersion":"1.0.92","latestVersion":"1.0.104","updateAvailable":true}"#;
        assert_eq!(
            parse_grok_check(json),
            Some(VersionPair {
                installed: "1.0.92".into(),
                latest: "1.0.104".into(),
            })
        );
        assert_eq!(parse_grok_check("not json"), None);
    }

    #[test]
    fn versions_compare_numerically() {
        let pair = |installed: &str, latest: &str| VersionPair {
            installed: installed.into(),
            latest: latest.into(),
        };
        assert!(pair("1.0.92", "1.0.104").has_update());
        assert!(pair("0.170.0", "0.174.0").has_update());
        assert!(!pair("2.1.337", "2.1.337").has_update());
        assert!(!pair("2.1.400", "2.1.337").has_update());
    }

    #[test]
    fn prerelease_and_trailing_zero_versions_follow_semver() {
        let pair = |installed: &str, latest: &str| VersionPair {
            installed: installed.into(),
            latest: latest.into(),
        };
        assert!(!pair("1.0.0", "1.0.0-beta.1").has_update());
        assert!(pair("1.0.0-beta.1", "1.0.0").has_update());
        assert!(pair("1.0.0-beta.2", "1.0.0-beta.10").has_update());
        assert!(!pair("1.0", "1.0.0").has_update());
        assert!(!pair("1.0.0+build.1", "1.0.0+build.2").has_update());
    }
}
