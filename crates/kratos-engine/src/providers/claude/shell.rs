use kratos_claude_client::CanUseTool;
use kratos_command_safety::{
    DangerousCommandPlatform, has_bash_syntax_error, has_powershell_syntax_error,
    reads_commands_from_input,
};
use kratos_protocol::{ApprovalRequest, ExtraAccess};
use serde_json::Value;

use super::policy::Action;
use crate::providers::danger;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Shell {
    Bash,
    PowerShell,
}

impl Shell {
    pub(super) fn of(tool_name: &str) -> Option<Self> {
        match tool_name {
            "Bash" => Some(Self::Bash),
            "PowerShell" => Some(Self::PowerShell),
            _ => None,
        }
    }

    fn words(self, text: &str) -> (Vec<String>, DangerousCommandPlatform) {
        match self {
            // Git Bash on Windows starts Windows programs too, so the host's rules apply.
            Self::Bash => (
                ["bash", "-lc", text].map(str::to_owned).to_vec(),
                DangerousCommandPlatform::host(),
            ),
            // The check lowers a PowerShell body only under the Windows rules.
            Self::PowerShell => (
                ["powershell.exe", "-NoProfile", "-Command", text]
                    .map(str::to_owned)
                    .to_vec(),
                DangerousCommandPlatform::Windows,
            ),
        }
    }

    fn has_syntax_error(self, text: &str) -> bool {
        match self {
            Self::Bash => has_bash_syntax_error(text),
            Self::PowerShell => has_powershell_syntax_error(text),
        }
    }

    fn flags(self, text: &str) -> bool {
        if !self.has_syntax_error(text) {
            return self.finds_danger(text);
        }
        match self {
            Self::Bash => true,
            Self::PowerShell => {
                let spaced = space_out_commas_before_bare_words(text);
                has_powershell_syntax_error(&spaced) || self.finds_danger(&spaced)
            }
        }
    }

    fn finds_danger(self, text: &str) -> bool {
        let (words, platform) = self.words(text);
        danger::is_dangerous(&words, platform) || reads_commands_from_input(&words)
    }
}

fn space_out_commas_before_bare_words(text: &str) -> String {
    text.char_indices()
        .map(|(index, ch)| {
            let before_bare_word = ch == ','
                && text[index + 1..].strip_prefix(' ').is_some_and(|after| {
                    after.trim_start_matches(' ').starts_with(starts_bare_word)
                });
            if before_bare_word { ' ' } else { ch }
        })
        .collect()
}

fn starts_bare_word(ch: char) -> bool {
    ch.is_alphanumeric() || matches!(ch, '_' | '.' | '*' | '\\' | '/' | '~' | '?')
}

pub(super) fn command_text(input: &Value) -> Option<&str> {
    input["command"]
        .as_str()
        .filter(|text| !text.trim().is_empty() && !text.contains('\0'))
}

pub(super) fn action(shell: Shell, input: &Value) -> Action {
    match command_text(input) {
        Some(text) => Action::Command {
            flagged: shell.flags(text),
        },
        None => Action::Invalid,
    }
}

pub(super) fn approval(tool: &CanUseTool, folder: &str) -> Option<ApprovalRequest> {
    Shell::of(&tool.tool_name)?;
    Some(ApprovalRequest::Command {
        command: command_text(&tool.input)?.to_owned(),
        cwd: Some(folder.to_owned()),
        reason: None,
        access: ExtraAccess::default(),
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn flagged(shell: Shell, text: &str) -> Action {
        action(shell, &json!({ "command": text }))
    }

    #[test]
    fn deletes_and_ordinary_commands_run_and_the_rest_of_the_check_still_asks() {
        for (shell, text, expected) in [
            (Shell::Bash, "rm -rf build", false),
            (Shell::Bash, "rm -rf ~/.claude", false),
            (Shell::Bash, "ls -la && git status", false),
            (Shell::Bash, "bash", true),
            (Shell::Bash, "echo 'unterminated", true),
            (
                Shell::PowerShell,
                "Remove-Item build -Recurse -Force",
                false,
            ),
            (
                Shell::PowerShell,
                r"Remove-Item C:\Users\me -Recurse -Force",
                false,
            ),
            (Shell::PowerShell, "Get-ChildItem", false),
            (Shell::PowerShell, "powershell", true),
            (Shell::PowerShell, "Start-Process https://example.com", true),
        ] {
            assert_eq!(
                flagged(shell, text),
                Action::Command { flagged: expected },
                "{shell:?} {text}"
            );
        }
    }

    #[test]
    fn valid_powershell_and_bash_syntax_is_not_flagged_by_posix_shlex() {
        // Catches POSIX `shlex::split` misparsing valid PowerShell paths, backtick escapes, block
        // comments, and Bash comments with apostrophes as syntax errors while still flagging real
        // unterminated quotes.
        for (shell, text, expected) in [
            (Shell::PowerShell, r"Get-ChildItem C:\", false),
            (Shell::PowerShell, r#"Write-Output "a`"b""#, false),
            (Shell::PowerShell, "<# don't #> Get-ChildItem", false),
            (Shell::PowerShell, "git log --format=oneline", false),
            (
                Shell::PowerShell,
                "$b = 'main'; git log --format=oneline $b",
                false,
            ),
            (Shell::Bash, "echo ok # don't", false),
            (Shell::Bash, "echo 'unterminated", true),
            (Shell::PowerShell, "Write-Output 'unterminated", true),
            (
                Shell::PowerShell,
                r"Write-Output `'; Start-Process https://example.com",
                true,
            ),
            (
                Shell::PowerShell,
                r"<#'#> $x = 1; Start-Process https://example.com",
                true,
            ),
            (Shell::PowerShell, "$x = 1; powershell", true),
            (
                Shell::PowerShell,
                "Write-Output \u{2019}; Start-Process https://example.com",
                true,
            ),
        ] {
            assert_eq!(
                flagged(shell, text),
                Action::Command { flagged: expected },
                "{shell:?} {text}"
            );
        }
    }

    #[test]
    fn read_only_powershell_with_bare_word_lists_is_not_flagged() {
        for text in [
            r#"if (Test-Path lane6-dir) { Get-ChildItem -Force lane6-dir | Select-Object FullName, Length, LastWriteTime | Format-Table -AutoSize | Out-String -Width 200 } else { "lane6-dir does not exist in $(Get-Location)" }"#,
            "Get-ChildItem -Include *.rs, *.toml -Recurse",
            "Get-ChildItem | Sort-Object Name, Length",
            "Get-Process | Format-Table Id, ProcessName -AutoSize",
        ] {
            assert_eq!(
                flagged(Shell::PowerShell, text),
                Action::Command { flagged: false },
                "{text}"
            );
        }
    }

    #[test]
    fn bare_word_lists_do_not_hide_dangerous_or_interactive_commands() {
        for text in [
            "if (Test-Path x) { Start-Process https://example.com }",
            "if (Test-Path x) { Select-Object Name, Length; Start-Process https://example.com }",
            "Get-ChildItem x | Select-Object Name, Length; powershell",
            r"Select-Object a, b; Write-Output `'; Start-Process https://example.com",
            "rundll32 url.dll,FileProtocolHandler https://example.com",
            "rundll32.exe url.dll,FileProtocolHandler https://example.com",
            "Select-Object a, b; rundll32 url.dll,FileProtocolHandler https://example.com",
            "rundll32 url.dll,OpenURL https://example.com",
            "cmd /c del,/f,x",
        ] {
            assert_eq!(
                flagged(Shell::PowerShell, text),
                Action::Command { flagged: true },
                "{text}"
            );
        }
    }

    #[test]
    fn a_request_without_readable_command_text_is_invalid() {
        for input in [
            json!({}),
            json!({ "command": "  " }),
            json!({ "command": 3 }),
            json!({ "command": "ls\0" }),
        ] {
            assert_eq!(action(Shell::Bash, &input), Action::Invalid, "{input}");
        }
    }
}
