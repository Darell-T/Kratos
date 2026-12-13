use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use proc_macro2::{LexError, TokenStream, TokenTree};

const SCANNED: [&str; 2] = ["crates", "tools"];
const SCHEMES: [&str; 4] = ["https://", "http://", "wss://", "ws://"];
const SIGN_IN_FILES: [&str; 4] = [
    ".claude.json",
    ".credentials.json",
    "auth.json",
    "hosts.yml",
];
const NAMES_THAT_NEVER_LEAVE_THE_MACHINE: [&str; 7] = [
    "localhost",
    "example",
    "invalid",
    "test",
    "example.com",
    "example.net",
    "example.org",
];
const ALLOWLIST: &str = "tools/no-telemetry-check/allowed.txt";

fn main() -> ExitCode {
    let tool = Path::new(env!("CARGO_MANIFEST_DIR"));
    let root = tool.join("../..");
    match check(&root, &tool.join("allowed.txt")) {
        Ok(summary) => {
            println!("{summary}");
            ExitCode::SUCCESS
        }
        Err(report) => {
            eprintln!("{report}");
            ExitCode::FAILURE
        }
    }
}

fn check(root: &Path, allowlist: &Path) -> Result<String, String> {
    let found = found_names(root)?;
    let text = fs::read_to_string(allowlist)
        .map_err(|error| format!("cannot read {}: {error}", allowlist.display()))?;
    verdict(&found, &parse_allowlist(&text)?)
}

fn verdict(
    found: &BTreeMap<String, Vec<String>>,
    allowed: &BTreeSet<String>,
) -> Result<String, String> {
    let mut report = String::new();
    for (name, places) in found.iter().filter(|(name, _)| !allowed.contains(*name)) {
        for place in places {
            report += &format!("{place}: {name} is not in {ALLOWLIST}\n");
        }
    }
    for name in allowed.iter().filter(|name| !found.contains_key(*name)) {
        report += &format!("{name} is in {ALLOWLIST} but no code names it now. Delete its line.\n");
    }
    if report.is_empty() {
        return Ok(format!(
            "{} outside hosts and sign-in files, each allowed with a reason",
            found.len()
        ));
    }
    report += "Kratos sends no telemetry and never reads another tool's sign-in files. Remove the \
               name, or add it to the allowlist with the reason Kratos needs it.";
    Err(report)
}

fn parse_allowlist(text: &str) -> Result<BTreeSet<String>, String> {
    let mut allowed = BTreeSet::new();
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        match line.split_once(": ") {
            Some((name, reason)) if !reason.trim().is_empty() => {
                allowed.insert(name.to_owned());
            }
            _ => return Err(format!("allowed.txt line has no reason: {line}")),
        }
    }
    Ok(allowed)
}

fn found_names(root: &Path) -> Result<BTreeMap<String, Vec<String>>, String> {
    let mut files = Vec::new();
    for folder in SCANNED {
        rust_files(&root.join(folder), &mut files);
    }
    let mut found: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for path in files {
        let shown = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        let source =
            fs::read_to_string(&path).map_err(|error| format!("{shown}: cannot read: {error}"))?;
        let names =
            names_in(&source).map_err(|error| format!("{shown}: cannot tokenize: {error}"))?;
        for (line, name) in names {
            found
                .entry(name)
                .or_default()
                .push(format!("{shown}:{line}"));
        }
    }
    Ok(found)
}

fn rust_files(folder: &Path, files: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    for path in entries.flatten().map(|entry| entry.path()) {
        let skipped = path.ends_with("target") || path.ends_with(env!("CARGO_PKG_NAME"));
        if path.is_dir() && !skipped {
            rust_files(&path, files);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            files.push(path);
        }
    }
}

fn names_in(source: &str) -> Result<Vec<(usize, String)>, LexError> {
    let mut names = Vec::new();
    collect_names(source.parse()?, &mut names);
    Ok(names)
}

fn collect_names(tokens: TokenStream, names: &mut Vec<(usize, String)>) {
    for token in tokens {
        match token {
            TokenTree::Group(group) => collect_names(group.stream(), names),
            TokenTree::Literal(literal) => {
                let text = literal.to_string();
                let line = literal.span().start().line;
                let found = outside_hosts(&text).into_iter().chain(sign_in_files(&text));
                names.extend(found.map(|name| (line, name)));
            }
            TokenTree::Ident(_) | TokenTree::Punct(_) => {}
        }
    }
}

fn outside_hosts(text: &str) -> Vec<String> {
    let lower = text.to_ascii_lowercase();
    SCHEMES
        .into_iter()
        .flat_map(|scheme| {
            lower
                .match_indices(scheme)
                .map(move |(at, _)| host_after(&text[at + scheme.len()..]))
        })
        .filter(|host| is_outside(host))
        .collect()
}

fn host_after(rest: &str) -> String {
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let host_part = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let host: String = host_part
        .chars()
        .take_while(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_' | '{' | '}'))
        .collect();
    host.trim_end_matches('.').to_ascii_lowercase()
}

fn is_outside(host: &str) -> bool {
    let is_address = host.contains('.')
        && host.chars().any(|ch| ch.is_ascii_alphanumeric())
        && host
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_'));
    let is_loopback = host.starts_with("127.") || host == "0.0.0.0";
    let stays_local = is_loopback
        || NAMES_THAT_NEVER_LEAVE_THE_MACHINE
            .iter()
            .any(|name| host == *name || host.ends_with(&format!(".{name}")));
    is_address && !stays_local
}

fn sign_in_files(text: &str) -> Vec<String> {
    text.split(|ch: char| matches!(ch, '/' | '\\' | '"' | '\'') || ch.is_whitespace())
        .filter(|part| SIGN_IN_FILES.contains(part))
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_outside_address_is_found_by_its_host_and_line() {
        let source = "fn a() {\n    send(\"https://Tracker.vendor.io/collect?id=1\");\n    \
                      send(\"http://203.0.113.5:8080/x\");\n}\n";
        assert_eq!(
            names_in(source).unwrap(),
            vec![
                (2, "tracker.vendor.io".to_owned()),
                (3, "203.0.113.5".to_owned())
            ]
        );
    }

    #[test]
    fn uppercase_scheme_and_userinfo_prefix_are_still_checked() {
        let source = r#"fn a() {
    send("HTTPS://Tracker.vendor.io/collect");
    send("https://user@203.0.113.5/x");
    send("https://localhost@evil.vendor.io/leak");
    send("HTTPS://localhost/ok");
}"#;
        assert_eq!(
            names_in(source).unwrap(),
            vec![
                (2, "tracker.vendor.io".to_owned()),
                (3, "203.0.113.5".to_owned()),
                (4, "evil.vendor.io".to_owned()),
            ]
        );
    }

    #[test]
    fn local_reserved_and_placeholder_addresses_are_not_outside() {
        let source = r#"fn a() {
            [
                "http://127.0.0.1:4200",
                "http://localhost:5173",
                "http://localhost.evil.example",
                "https://example.com/latest",
                "https://api.example.org/x",
                "https://x.invalid",
                "ws://{authority}/socket",
                "http://host:port",
                "https://...",
                "https://",
            ];
        }"#;
        assert!(names_in(source).unwrap().is_empty());
    }

    #[test]
    fn sign_in_file_names_are_found_in_paths() {
        let source = r#"fn a() {
    home.join(".codex").join("auth.json");
    read("~/.claude.json");
    read(r"C:\Users\me\.claude\.credentials.json");
    read("oauth.json");
}"#;
        let expected = [
            (2, "auth.json"),
            (3, ".claude.json"),
            (4, ".credentials.json"),
        ];
        assert_eq!(
            names_in(source).unwrap(),
            expected.map(|(line, name)| (line, name.to_owned()))
        );
    }

    #[test]
    fn unlisted_names_and_stale_entries_both_fail() {
        let found = BTreeMap::from([
            ("github.com".to_owned(), vec!["a.rs:3".to_owned()]),
            ("tracker.io".to_owned(), vec!["b.rs:9".to_owned()]),
        ]);
        let stale = BTreeSet::from(["github.com".to_owned(), "old.host.io".to_owned()]);
        let report = verdict(&found, &stale).unwrap_err();
        assert!(report.contains("b.rs:9: tracker.io is not in"));
        assert!(report.contains("old.host.io is in"));
        assert!(!report.contains("a.rs:3"));
        let everything = BTreeSet::from(["github.com".to_owned(), "tracker.io".to_owned()]);
        assert!(verdict(&found, &everything).is_ok());
    }

    #[test]
    fn an_allowlist_line_needs_a_reason() {
        let allowed = parse_allowlist("# note\n\ngithub.com: pull requests\n");
        assert_eq!(allowed, Ok(BTreeSet::from(["github.com".to_owned()])));
        assert!(parse_allowlist("github.com:\n").is_err());
        assert!(parse_allowlist("github.com\n").is_err());
    }
}
