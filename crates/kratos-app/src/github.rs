//! The user's GitHub sign-in, through the `gh` program: who is signed in, and signing in by typing a one-time code on
//! github.com. Once signed in, git pushes with the same sign-in. Every call blocks, so callers run them off the
//! window's thread.

use std::{
    io::{BufRead as _, BufReader, Read as _},
    path::Path,
    process::{Child, ChildStderr, Stdio},
    sync::{Arc, Mutex},
};

use gpui::{
    AnyElement, IntoElement, ParentElement, SharedString, Styled, StyledImage as _, div, img, px,
};
use serde_json::Value;

use crate::{
    cli::{CommandError, command, run, start_error},
    theme,
};

const HOST: &str = "github.com";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Account {
    SignedOut,
    SignedIn(String),
    /// Signed in once, but GitHub no longer accepts the sign-in, so it has to be done again.
    Expired(String),
}

/// Who gh is signed in to GitHub as.
pub(crate) fn account() -> Result<Account, CommandError> {
    let json = run(
        "gh",
        Path::new("."),
        &["auth", "status", "--hostname", HOST, "--json", "hosts"],
    )?;
    Ok(parse_account(&json))
}

/// Reads `gh auth status --json hosts`, which lists every account on each host and marks the one in use.
fn parse_account(json: &str) -> Account {
    let active = serde_json::from_str::<Value>(json).ok().and_then(|status| {
        status["hosts"][HOST]
            .as_array()?
            .iter()
            .find(|account| account["active"] == true)
            .cloned()
    });
    let Some(active) = active else {
        return Account::SignedOut;
    };
    let login = active["login"].as_str().unwrap_or_default().to_owned();
    match active["state"].as_str() {
        Some("success") => Account::SignedIn(login),
        _ => Account::Expired(login),
    }
}

/// A sign-in waiting for the user to type `code` at `url`. Dropping it cancels the sign-in.
pub(crate) struct SignIn {
    pub(crate) code: String,
    pub(crate) url: String,
    gh: Gh,
    said: BufReader<ChildStderr>,
}

/// The gh process signing in, shared so the sign-in can be cancelled while another thread waits on it.
#[derive(Clone)]
pub(crate) struct Gh(Arc<Mutex<Child>>);

impl Gh {
    /// Ends the sign-in. Does nothing once gh has finished.
    pub(crate) fn cancel(&self) {
        self.0.lock().expect("lock poisoned").kill().ok();
    }
}

impl SignIn {
    /// Asks GitHub for a one-time code, and returns once gh has it.
    pub(crate) fn start() -> Result<Self, CommandError> {
        let mut gh = command("gh")
            .args(["auth", "login", "--web", "--hostname", HOST])
            .args(["--git-protocol", "https"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| start_error("gh", &error))?;
        let mut said = BufReader::new(gh.stderr.take().expect("gh's stderr is piped"));
        let (mut code, mut url, mut everything) = (None, None, String::new());
        while code.is_none() || url.is_none() {
            let mut line = String::new();
            let read = said
                .read_line(&mut line)
                .map_err(|error| CommandError::Failed(error.to_string()))?;
            if read == 0 {
                gh.wait().ok();
                return Err(CommandError::Failed(everything.trim().to_owned()));
            }
            code = code.or_else(|| after(&line, "one-time code:"));
            url = url.or_else(|| after(&line, "web browser:"));
            everything.push_str(&line);
        }
        Ok(Self {
            code: code.unwrap_or_default(),
            url: url.unwrap_or_default(),
            gh: Gh(Arc::new(Mutex::new(gh))),
            said,
        })
    }

    /// A handle that cancels this sign-in from another thread while `finish` waits.
    pub(crate) fn gh(&self) -> Gh {
        self.gh.clone()
    }

    /// Waits until the user has typed the code on GitHub, then sets git to push with the sign-in.
    pub(crate) fn finish(mut self) -> Result<(), CommandError> {
        let mut rest = String::new();
        // Ends when gh does, so the wait below does not hold the lock that `Gh::cancel` needs.
        self.said.read_to_string(&mut rest).ok();
        let status = self
            .gh
            .0
            .lock()
            .expect("lock poisoned")
            .wait()
            .map_err(|error| CommandError::Failed(error.to_string()))?;
        if !status.success() {
            return Err(CommandError::Failed(rest.trim().to_owned()));
        }
        run(
            "gh",
            Path::new("."),
            &["auth", "setup-git", "--hostname", HOST],
        )
        .map(drop)
    }
}

impl Drop for SignIn {
    fn drop(&mut self) {
        self.gh.cancel();
    }
}

/// What follows `marker` in `line`, if it is there.
fn after(line: &str, marker: &str) -> Option<String> {
    let (_, rest) = line.split_once(marker)?;
    Some(rest.trim().to_owned()).filter(|rest| !rest.is_empty())
}

/// A GitHub user's profile picture, round and `size` across. A name that is no login, such as a commit author with no
/// GitHub account, shows its first letter instead, and so does a picture that fails to load.
pub(crate) fn avatar(login: &str, size: f32) -> AnyElement {
    let initial: SharedString = login
        .chars()
        .next()
        .map(|first| first.to_uppercase().collect::<String>())
        .unwrap_or_default()
        .into();
    let letter = move || {
        div()
            .size(px(size))
            .flex_none()
            .rounded_full()
            .bg(theme::on_glass())
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(size * 0.55))
            .text_color(theme::text_muted())
            .child(initial.clone())
            .into_any_element()
    };
    if !is_login(login) {
        return letter();
    }
    // Twice the size, so the picture stays sharp on a high-density screen.
    let source = format!("https://github.com/{login}.png?size={}", (size * 2.).ceil());
    img(source)
        .size(px(size))
        .flex_none()
        .rounded_full()
        .with_loading(letter.clone())
        .with_fallback(letter)
        .into_any_element()
}

/// Whether `name` can be a GitHub login: 1 to 39 letters, digits, and hyphens, with no hyphen at either end.
fn is_login(name: &str) -> bool {
    (1..=39).contains(&name.len())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        && !name.starts_with('-')
        && !name.ends_with('-')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_github_login_asks_github_for_its_picture() {
        assert!(is_login("Darell-T"));
        assert!(!is_login("Kratos bot"), "a commit author's plain name");
        assert!(!is_login("github-actions[bot]"));
        assert!(!is_login("-dash"));
        assert!(!is_login(""));
    }

    #[test]
    fn the_account_in_use_is_read_from_gh() {
        let signed_in = r#"{"hosts":{"github.com":[
            {"state":"success","active":false,"host":"github.com","login":"work"},
            {"state":"success","active":true,"host":"github.com","login":"darell","scopes":"repo"}
        ]}}"#;
        assert_eq!(parse_account(signed_in), Account::SignedIn("darell".into()));
        let expired =
            r#"{"hosts":{"github.com":[{"state":"error","active":true,"login":"darell"}]}}"#;
        assert_eq!(parse_account(expired), Account::Expired("darell".into()));
        assert_eq!(parse_account(r#"{"hosts":{}}"#), Account::SignedOut);
    }

    #[test]
    fn the_code_and_the_page_are_read_from_what_gh_says() {
        let said = "\n! First copy your one-time code: AB12-CD34\n\
                    Open this URL to continue in your web browser: https://github.com/login/device\n";
        let mut lines = said.lines();
        let code = lines.find_map(|line| after(line, "one-time code:"));
        let url = said.lines().find_map(|line| after(line, "web browser:"));
        assert_eq!(code.as_deref(), Some("AB12-CD34"));
        assert_eq!(url.as_deref(), Some("https://github.com/login/device"));
    }
}
