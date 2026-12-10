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
    Expired(String),
}

pub(crate) fn account() -> Result<Account, CommandError> {
    let json = run(
        "gh",
        Path::new("."),
        &["auth", "status", "--hostname", HOST, "--json", "hosts"],
    )?;
    Ok(parse_account(&json))
}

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

pub(crate) struct SignIn {
    pub(crate) code: String,
    pub(crate) url: String,
    gh: Gh,
    said: BufReader<ChildStderr>,
}

#[derive(Clone)]
pub(crate) struct Gh(Arc<Mutex<Child>>);

impl Gh {
    pub(crate) fn cancel(&self) {
        self.0.lock().expect("lock poisoned").kill().ok();
    }
}

impl SignIn {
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

    pub(crate) fn gh(&self) -> Gh {
        self.gh.clone()
    }

    pub(crate) fn finish(mut self) -> Result<(), CommandError> {
        let mut rest = String::new();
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

fn after(line: &str, marker: &str) -> Option<String> {
    let (_, rest) = line.split_once(marker)?;
    Some(rest.trim().to_owned()).filter(|rest| !rest.is_empty())
}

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
    let pixels_for_a_sharp_picture_on_a_high_density_screen = (size * 2.).ceil();
    let source = format!(
        "https://github.com/{login}.png?size={pixels_for_a_sharp_picture_on_a_high_density_screen}"
    );
    img(source)
        .size(px(size))
        .flex_none()
        .rounded_full()
        .with_loading(letter.clone())
        .with_fallback(letter)
        .into_any_element()
}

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
