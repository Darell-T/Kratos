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
            Self::Grok => Provider::Grok,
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
        let segments = |version: &str| -> Vec<u64> {
            version
                .split('.')
                .map(|part| {
                    let digit_len = part.bytes().take_while(u8::is_ascii_digit).count();
                    part[..digit_len].parse().unwrap_or(0)
                })
                .collect()
        };
        segments(&self.latest) > segments(&self.installed)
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
}
