use std::path::Path;

use serde::Deserialize;

use crate::{
    cli::{CommandError, run},
    provider::Provider,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Review {
    Approved,
    ChangesRequested,
    Required,
    #[default]
    None,
}

impl<'de> Deserialize<'de> for Review {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(
            match Option::<String>::deserialize(deserializer)?.as_deref() {
                Some("APPROVED") => Self::Approved,
                Some("CHANGES_REQUESTED") => Self::ChangesRequested,
                Some("REVIEW_REQUIRED") => Self::Required,
                _ => Self::None,
            },
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum State {
    Open,
    Merged,
    Closed,
}

impl<'de> Deserialize<'de> for State {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(
            match Option::<String>::deserialize(deserializer)?.as_deref() {
                Some("MERGED") => Self::Merged,
                Some("CLOSED") => Self::Closed,
                _ => Self::Open,
            },
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Passed,
    Failed,
    Running,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Check {
    pub(crate) name: String,
    pub(crate) outcome: Outcome,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PullRequest {
    pub(crate) number: u32,
    pub(crate) title: String,
    #[serde(deserialize_with = "de_login")]
    pub(crate) author: String,
    #[serde(rename = "headRefName")]
    pub(crate) branch: String,
    #[serde(rename = "baseRefName")]
    pub(crate) base: String,
    pub(crate) state: State,
    #[serde(rename = "isDraft")]
    pub(crate) draft: bool,
    #[serde(default, rename = "reviewDecision")]
    pub(crate) review: Review,
    #[serde(default, rename = "statusCheckRollup")]
    pub(crate) checks: Vec<Check>,
    #[serde(rename = "additions")]
    pub(crate) added: u32,
    #[serde(rename = "deletions")]
    pub(crate) removed: u32,
    #[serde(rename = "updatedAt")]
    pub(crate) updated: String,
    pub(crate) url: String,
    #[serde(default, rename = "reviewRequests", deserialize_with = "de_reviewers")]
    pub(crate) reviewers: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Group {
    NeedsYou,
    Yours,
    Others,
    Drafts,
}

impl PullRequest {
    pub(crate) fn count(&self, outcome: Outcome) -> usize {
        self.checks
            .iter()
            .filter(|check| check.outcome == outcome)
            .count()
    }

    pub(crate) fn group(&self, me: &str) -> Group {
        let theirs = self.author == me;
        let stuck = self.count(Outcome::Failed) > 0 || self.review == Review::ChangesRequested;
        if self.draft {
            Group::Drafts
        } else if self.reviewers.iter().any(|reviewer| reviewer == me) || (theirs && stuck) {
            Group::NeedsYou
        } else if theirs {
            Group::Yours
        } else {
            Group::Others
        }
    }
}

const FIELDS: &str = "number,title,author,headRefName,baseRefName,state,isDraft,reviewDecision,\
                      statusCheckRollup,additions,deletions,updatedAt,url,reviewRequests";

const FINISHED_SHOWN: &str = "50";

pub(crate) fn all(folder: &Path) -> Result<Vec<PullRequest>, CommandError> {
    let list = |state, limit| {
        let json = run(
            "gh",
            folder,
            &[
                "pr", "list", "--state", state, "--limit", limit, "--json", FIELDS,
            ],
        )?;
        parse(&json)
    };
    let (open, finished) = std::thread::scope(|scope| {
        let open = scope.spawn(|| list("open", "500"));
        let finished = list("closed", FINISHED_SHOWN);
        (
            open.join().expect("reading gh's answer does not panic"),
            finished,
        )
    });
    Ok([open?, finished?].concat())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Details {
    pub(crate) pull: PullRequest,
    pub(crate) description: String,
    pub(crate) opened: String,
    pub(crate) conflicts: Conflicts,
    pub(crate) commits: Vec<Commit>,
    pub(crate) files: Vec<ChangedFile>,
    pub(crate) said: Vec<Said>,
    pub(crate) finished: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Conflicts {
    None,
    Some,
    #[default]
    Unknown,
}

impl<'de> Deserialize<'de> for Conflicts {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(
            match Option::<String>::deserialize(deserializer)?.as_deref() {
                Some("MERGEABLE") => Self::None,
                Some("CONFLICTING") => Self::Some,
                _ => Self::Unknown,
            },
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Commit {
    pub(crate) sha: String,
    pub(crate) headline: String,
    pub(crate) author: String,
    pub(crate) agents: Vec<Provider>,
    pub(crate) when: String,
}

fn agent_of(email: &str) -> Option<Provider> {
    match email.rsplit_once('@')?.1.to_lowercase().as_str() {
        "anthropic.com" => Some(Provider::Claude),
        "cursor.com" => Some(Provider::GrokBuild),
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct ChangedFile {
    pub(crate) path: String,
    #[serde(rename = "additions")]
    pub(crate) added: u32,
    #[serde(rename = "deletions")]
    pub(crate) removed: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SaidKind {
    Comment { delete_id: Option<String> },
    Review(Verdict),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Said {
    pub(crate) author: String,
    pub(crate) body: String,
    pub(crate) when: String,
    pub(crate) kind: SaidKind,
}

impl Said {
    pub(crate) fn verdict(&self) -> Option<Verdict> {
        match self.kind {
            SaidKind::Review(verdict) => Some(verdict),
            SaidKind::Comment { .. } => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn delete_id(&self) -> Option<&str> {
        match &self.kind {
            SaidKind::Comment { delete_id } => delete_id.as_deref(),
            SaidKind::Review(_) => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    Approved,
    ChangesRequested,
    Commented,
    Dismissed,
}

pub(crate) fn viewer(folder: &Path) -> Option<String> {
    let login = run("gh", folder, &["api", "user", "--jq", ".login"]).ok()?;
    let login = login.trim();
    (!login.is_empty()).then(|| login.to_owned())
}

pub(crate) fn details(folder: &Path, number: u32) -> Result<Details, CommandError> {
    let fields = format!(
        "{FIELDS},body,createdAt,mergeable,commits,files,comments,reviews,mergedAt,closedAt"
    );
    let json = run(
        "gh",
        folder,
        &["pr", "view", &number.to_string(), "--json", &fields],
    )?;
    parse_details(&json)
}

pub(crate) fn diff(folder: &Path, number: u32, sha: Option<&str>) -> Result<String, CommandError> {
    match sha {
        None => run("gh", folder, &["pr", "diff", &number.to_string()]),
        Some(sha) => run(
            "gh",
            folder,
            &[
                "api",
                "-H",
                "Accept: application/vnd.github.diff",
                &format!("repos/{{owner}}/{{repo}}/commits/{sha}"),
            ],
        ),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reply {
    Comment,
    Approve,
    RequestChanges,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MergeMethod {
    Squash,
    Merge,
    Rebase,
}

impl MergeMethod {
    pub(crate) const ALL: [Self; 3] = [Self::Squash, Self::Merge, Self::Rebase];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Squash => "Squash and merge",
            Self::Merge => "Create a merge commit",
            Self::Rebase => "Rebase and merge",
        }
    }
}

fn reply_args(number: u32, reply: Reply, body: &str) -> Vec<String> {
    let number = number.to_string();
    let mut args: Vec<String> = match reply {
        Reply::Comment => vec!["pr".into(), "comment".into(), number],
        Reply::Approve => vec!["pr".into(), "review".into(), number, "--approve".into()],
        Reply::RequestChanges => vec![
            "pr".into(),
            "review".into(),
            number,
            "--request-changes".into(),
        ],
    };
    if reply != Reply::Approve || !body.trim().is_empty() {
        args.extend(["--body".into(), body.to_owned()]);
    }
    args
}

fn merge_args(number: u32, method: MergeMethod) -> [String; 4] {
    let flag = match method {
        MergeMethod::Squash => "--squash",
        MergeMethod::Merge => "--merge",
        MergeMethod::Rebase => "--rebase",
    };
    ["pr".into(), "merge".into(), number.to_string(), flag.into()]
}

pub(crate) fn reply(
    folder: &Path,
    number: u32,
    reply: Reply,
    body: &str,
) -> Result<(), CommandError> {
    let args = reply_args(number, reply, body);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    run("gh", folder, &args).map(drop)
}

pub(crate) fn merge(folder: &Path, number: u32, method: MergeMethod) -> Result<(), CommandError> {
    let args = merge_args(number, method);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    run("gh", folder, &args).map(drop)
}

pub(crate) fn create(folder: &Path) -> Result<String, CommandError> {
    let said = run("gh", folder, &["pr", "create", "--fill"])?;
    let address = said
        .lines()
        .rev()
        .find(|line| line.starts_with("https://"))
        .unwrap_or_else(|| said.trim());
    Ok(address.to_owned())
}

pub(crate) fn delete_comment(folder: &Path, delete_id: &str) -> Result<(), CommandError> {
    const DELETE: &str =
        "query=mutation($id: ID!) { deleteIssueComment(input: {id: $id}) { clientMutationId } }";
    run(
        "gh",
        folder,
        &[
            "api",
            "graphql",
            "-f",
            DELETE,
            "-f",
            &format!("id={delete_id}"),
        ],
    )
    .map(drop)
}

pub(crate) fn explain(error: &CommandError) -> String {
    const KNOWN: [(&str, &str); 10] = [
        (
            "your own pull request",
            "GitHub doesn't let you approve or request changes on your own pull request.",
        ),
        (
            "not mergeable",
            "GitHub can't merge this yet. It may have conflicts, or need passing checks or a review first.",
        ),
        (
            "base branch was modified",
            "The base branch just changed. Try merging again.",
        ),
        (
            "merges are not allowed",
            "This repository doesn't allow that kind of merge. Pick another one.",
        ),
        (
            "merge commits are not allowed",
            "This repository doesn't allow merge commits. Pick another way to merge.",
        ),
        (
            "gh auth login",
            "gh isn't signed in to GitHub. Run `gh auth login` in a terminal, then try again.",
        ),
        (
            "resource not accessible",
            "Your GitHub account can't do that on this repository.",
        ),
        (
            "rate limit",
            "GitHub's rate limit was reached. Try again in a few minutes.",
        ),
        ("body cannot be blank", "Write something first."),
        (
            "could not resolve host",
            "Couldn't reach GitHub. Check your internet connection.",
        ),
    ];
    let said = error.to_string();
    let lower = said.to_lowercase();
    if let Some((_, sentence)) = KNOWN.iter().find(|(needle, _)| lower.contains(needle)) {
        return (*sentence).to_owned();
    }
    let line = said
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("gh failed without saying why.");
    let line = line.strip_prefix("GraphQL: ").unwrap_or(line);
    match line.rfind(" (") {
        Some(at) if line.ends_with(')') && !line[at + 2..].contains(' ') => line[..at].to_owned(),
        _ => line.to_owned(),
    }
}

fn parse_details(json: &str) -> Result<Details, CommandError> {
    serde_json::from_str(json)
        .map_err(|error| CommandError::Failed(format!("gh's pull request didn't read: {error}")))
}

fn parse(json: &str) -> Result<Vec<PullRequest>, CommandError> {
    serde_json::from_str(json).map_err(|error| {
        CommandError::Failed(format!("gh's pull request list didn't read: {error}"))
    })
}

fn de_login<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    #[derive(Deserialize)]
    struct Login {
        #[serde(default)]
        login: String,
    }
    Ok(Login::deserialize(deserializer)?.login)
}

fn de_reviewers<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<String>, D::Error> {
    #[derive(Deserialize)]
    struct Requested {
        login: Option<String>,
    }
    Ok(Vec::<Requested>::deserialize(deserializer)?
        .into_iter()
        .filter_map(|requested| requested.login)
        .collect())
}

impl<'de> Deserialize<'de> for Check {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(tag = "__typename")]
        enum RawCheck {
            CheckRun {
                #[serde(default)]
                name: String,
                #[serde(default)]
                status: String,
                #[serde(default)]
                conclusion: String,
            },
            StatusContext {
                #[serde(default)]
                context: String,
                #[serde(default)]
                state: String,
            },
        }
        let (name, outcome) = match RawCheck::deserialize(deserializer)? {
            RawCheck::CheckRun {
                name,
                status,
                conclusion,
            } => {
                let outcome = if status != "COMPLETED" {
                    Outcome::Running
                } else if matches!(conclusion.as_str(), "SUCCESS" | "NEUTRAL" | "SKIPPED") {
                    Outcome::Passed
                } else {
                    Outcome::Failed
                };
                (name, outcome)
            }
            RawCheck::StatusContext { context, state } => {
                let outcome = if state == "SUCCESS" {
                    Outcome::Passed
                } else if matches!(state.as_str(), "PENDING" | "EXPECTED") {
                    Outcome::Running
                } else {
                    Outcome::Failed
                };
                (context, outcome)
            }
        };
        Ok(Self { name, outcome })
    }
}

impl<'de> Deserialize<'de> for Commit {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct RawCommit {
            oid: String,
            message_headline: String,
            committed_date: String,
            #[serde(default)]
            authors: Vec<CommitAuthor>,
        }
        #[derive(Deserialize)]
        struct CommitAuthor {
            #[serde(default)]
            login: String,
            #[serde(default)]
            name: String,
            #[serde(default)]
            email: String,
        }
        let commit = RawCommit::deserialize(deserializer)?;
        let mut agents: Vec<Provider> = Vec::new();
        for agent in commit
            .authors
            .iter()
            .filter_map(|author| agent_of(&author.email))
        {
            if !agents.contains(&agent) {
                agents.push(agent);
            }
        }
        let author = commit
            .authors
            .into_iter()
            .next()
            .map(|author| {
                if author.login.is_empty() {
                    author.name
                } else {
                    author.login
                }
            })
            .unwrap_or_default();
        Ok(Self {
            sha: commit.oid,
            headline: commit.message_headline,
            author,
            agents,
            when: commit.committed_date,
        })
    }
}

impl<'de> Deserialize<'de> for Details {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct RawDetails {
            #[serde(flatten)]
            pull: PullRequest,
            #[serde(default)]
            body: String,
            created_at: String,
            #[serde(default)]
            mergeable: Conflicts,
            #[serde(default)]
            commits: Vec<Commit>,
            #[serde(default)]
            files: Vec<ChangedFile>,
            #[serde(default)]
            comments: Vec<RawComment>,
            #[serde(default)]
            reviews: Vec<RawReview>,
            #[serde(default)]
            merged_at: Option<String>,
            #[serde(default)]
            closed_at: Option<String>,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct RawComment {
            #[serde(default)]
            id: String,
            #[serde(deserialize_with = "de_login")]
            author: String,
            #[serde(default)]
            body: String,
            created_at: String,
            #[serde(default)]
            viewer_did_author: bool,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct RawReview {
            #[serde(deserialize_with = "de_login")]
            author: String,
            #[serde(default)]
            body: String,
            state: String,
            #[serde(default)]
            submitted_at: String,
        }
        let raw = RawDetails::deserialize(deserializer)?;
        let comments = raw.comments.into_iter().map(|comment| Said {
            author: comment.author,
            body: comment.body,
            when: comment.created_at,
            kind: SaidKind::Comment {
                delete_id: (comment.viewer_did_author && !comment.id.is_empty())
                    .then_some(comment.id),
            },
        });
        let reviews = raw.reviews.into_iter().filter_map(|review| {
            let verdict = if review.state == "COMMENTED" {
                (!review.body.trim().is_empty()).then_some(Verdict::Commented)
            } else {
                [
                    ("APPROVED", Verdict::Approved),
                    ("CHANGES_REQUESTED", Verdict::ChangesRequested),
                    ("DISMISSED", Verdict::Dismissed),
                ]
                .into_iter()
                .find_map(|(tag, verdict)| (tag == review.state).then_some(verdict))
            };
            verdict.map(|verdict| Said {
                author: review.author,
                body: review.body,
                when: review.submitted_at,
                kind: SaidKind::Review(verdict),
            })
        });
        let mut said: Vec<Said> = comments.chain(reviews).collect();
        said.sort_by(|one, other| one.when.cmp(&other.when));
        let finished = match raw.pull.state {
            State::Merged => raw.merged_at,
            State::Closed => raw.closed_at,
            State::Open => None,
        };
        Ok(Self {
            pull: raw.pull,
            description: raw.body,
            opened: raw.created_at,
            conflicts: raw.mergeable,
            commits: raw.commits,
            files: raw.files,
            said,
            finished: finished.filter(|when| !when.is_empty()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LISTED: &str = r#"[{
        "number": 32, "title": "Fix audit bugs", "author": {"login": "darell", "is_bot": false},
        "headRefName": "fix-audit-bugs", "baseRefName": "main", "state": "OPEN", "isDraft": false,
        "reviewDecision": "CHANGES_REQUESTED",
        "statusCheckRollup": [
            {"__typename": "CheckRun", "name": "Rust", "status": "COMPLETED", "conclusion": "SUCCESS"},
            {"__typename": "CheckRun", "name": "Lint", "status": "COMPLETED", "conclusion": "FAILURE"},
            {"__typename": "CheckRun", "name": "macOS", "status": "IN_PROGRESS", "conclusion": ""},
            {"__typename": "CheckRun", "name": "Docs", "status": "COMPLETED", "conclusion": "SKIPPED"},
            {"__typename": "StatusContext", "context": "ci/legacy", "state": "PENDING"}
        ],
        "additions": 731, "deletions": 92, "updatedAt": "2026-11-28T16:17:30Z",
        "url": "https://github.com/example/kratos/pull/32",
        "reviewRequests": [{"__typename": "User", "login": "sam"}, {"__typename": "Team", "name": "core"}]
    }]"#;

    fn check(name: &str, outcome: Outcome) -> Check {
        Check {
            name: name.into(),
            outcome,
        }
    }

    #[test]
    fn gh_output_reads_into_pull_requests_with_their_checks() {
        let pulls = parse(LISTED).expect("reads");
        assert_eq!(
            pulls,
            [PullRequest {
                number: 32,
                title: "Fix audit bugs".into(),
                author: "darell".into(),
                branch: "fix-audit-bugs".into(),
                base: "main".into(),
                state: State::Open,
                draft: false,
                review: Review::ChangesRequested,
                checks: vec![
                    check("Rust", Outcome::Passed),
                    check("Lint", Outcome::Failed),
                    check("macOS", Outcome::Running),
                    check("Docs", Outcome::Passed),
                    check("ci/legacy", Outcome::Running),
                ],
                added: 731,
                removed: 92,
                updated: "2026-11-28T16:17:30Z".into(),
                url: "https://github.com/example/kratos/pull/32".into(),
                reviewers: vec!["sam".into()],
            }]
        );
    }

    #[test]
    fn what_needs_the_user_comes_first() {
        let mut pull = parse(LISTED).unwrap().remove(0);
        assert_eq!(
            pull.group("darell"),
            Group::NeedsYou,
            "theirs, with a failed check"
        );
        assert_eq!(pull.group("sam"), Group::NeedsYou, "asked to review");
        assert_eq!(pull.group("kim"), Group::Others);
        pull.checks.retain(|check| check.outcome != Outcome::Failed);
        pull.review = Review::Approved;
        assert_eq!(pull.group("darell"), Group::Yours);
        pull.draft = true;
        assert_eq!(
            pull.group("sam"),
            Group::Drafts,
            "a draft waits even with a request"
        );
        assert!(Group::NeedsYou < Group::Yours && Group::Others < Group::Drafts);
    }

    #[test]
    fn one_pull_request_reads_with_its_commits_files_and_conversation_in_time_order() {
        let listed = LISTED.trim().trim_start_matches('[').trim_end_matches(']');
        let viewed = listed.trim_end().trim_end_matches('}').to_owned()
            + r#", "body": "Fixes the audit.", "createdAt": "2026-11-27T09:00:00Z", "mergeable": "CONFLICTING",
            "commits": [
                {"oid": "a1b2", "messageHeadline": "Guard the queue", "committedDate": "2026-11-27T10:00:00Z",
                 "authors": [{"login": "darell", "name": "Darell", "email": "darell@example.com"},
                             {"login": "claude", "name": "Claude", "email": "noreply@anthropic.com"},
                             {"login": "cursoragent", "name": "Cursor", "email": "cursoragent@Cursor.com"},
                             {"login": "claude", "name": "Claude Opus", "email": "noreply@anthropic.com"}]},
                {"oid": "c3d4", "messageHeadline": "Bot fix", "committedDate": "2026-11-28T10:00:00Z",
                 "authors": [{"login": "", "name": "Kratos bot"}]}
            ],
            "files": [{"path": "src/queue.rs", "additions": 12, "deletions": 3, "changeType": "MODIFIED"}],
            "comments": [{"author": {"login": "sam"}, "body": "Why the lock?", "createdAt": "2026-11-28T12:00:00Z"}],
            "reviews": [
                {"author": {"login": "kim"}, "body": "", "state": "COMMENTED", "submittedAt": "2026-11-28T11:00:00Z"},
                {"author": {"login": "kim"}, "body": "Needs a test.", "state": "CHANGES_REQUESTED",
                 "submittedAt": "2026-11-28T11:30:00Z"},
                {"author": {"login": "kim"}, "body": "draft", "state": "PENDING", "submittedAt": ""}
            ]
        }"#;
        let details = parse_details(&viewed).expect("reads");
        assert_eq!(details.pull.number, 32);
        assert_eq!(details.description, "Fixes the audit.");
        assert_eq!(details.conflicts, Conflicts::Some);
        let authors: Vec<&str> = details.commits.iter().map(|c| c.author.as_str()).collect();
        assert_eq!(
            authors,
            ["darell", "Kratos bot"],
            "a name stands in for a missing login"
        );
        let agents: Vec<&[Provider]> = details
            .commits
            .iter()
            .map(|c| c.agents.as_slice())
            .collect();
        assert_eq!(
            agents,
            [&[Provider::Claude, Provider::GrokBuild][..], &[]],
            "each agent once, by its address; a person is no agent"
        );
        assert_eq!(
            details.files,
            [ChangedFile {
                path: "src/queue.rs".into(),
                added: 12,
                removed: 3
            }]
        );
        let said: Vec<(&str, Option<Verdict>)> = details
            .said
            .iter()
            .map(|said| (said.body.as_str(), said.verdict()))
            .collect();
        assert_eq!(
            said,
            [
                ("Needs a test.", Some(Verdict::ChangesRequested)),
                ("Why the lock?", None),
            ],
            "empty and unsent reviews are left out"
        );
    }

    #[test]
    fn a_finished_pull_request_keeps_when_it_merged_or_closed() {
        let listed = LISTED.trim().trim_start_matches('[').trim_end_matches(']');
        let finished = |state: &str| {
            let viewed = listed
                .replace(r#""state": "OPEN""#, &format!(r#""state": "{state}""#))
                .trim_end()
                .trim_end_matches('}')
                .to_owned()
                + r#", "createdAt": "2026-11-27T09:00:00Z", "mergedAt": "2026-11-29T08:00:00Z",
                "closedAt": "2026-11-29T09:00:00Z"}"#;
            parse_details(&viewed).expect("reads").finished
        };
        assert_eq!(finished("MERGED").as_deref(), Some("2026-11-29T08:00:00Z"));
        assert_eq!(finished("CLOSED").as_deref(), Some("2026-11-29T09:00:00Z"));
        assert_eq!(finished("OPEN"), None, "an open one has not finished");
    }

    #[test]
    fn a_commit_email_names_the_agent_only_for_a_known_address() {
        assert_eq!(agent_of("noreply@anthropic.com"), Some(Provider::Claude));
        assert_eq!(
            agent_of("cursoragent@Cursor.com"),
            Some(Provider::GrokBuild)
        );
        assert_eq!(agent_of("someone@example.com"), None);
        assert_eq!(agent_of("no address"), None);
    }

    #[test]
    fn each_reply_becomes_the_gh_command_that_sends_it() {
        let args = |reply, body| reply_args(32, reply, body).join(" ");
        assert_eq!(
            args(Reply::Comment, "Looks good"),
            "pr comment 32 --body Looks good"
        );
        assert_eq!(
            args(Reply::Approve, " "),
            "pr review 32 --approve",
            "an approval may say nothing"
        );
        assert_eq!(
            args(Reply::Approve, "Ship it"),
            "pr review 32 --approve --body Ship it"
        );
        assert_eq!(
            args(Reply::RequestChanges, "Needs a test"),
            "pr review 32 --request-changes --body Needs a test"
        );
        let merges: Vec<String> = MergeMethod::ALL
            .map(|method| merge_args(5, method).join(" "))
            .into();
        assert_eq!(
            merges,
            [
                "pr merge 5 --squash",
                "pr merge 5 --merge",
                "pr merge 5 --rebase"
            ]
        );
    }

    #[test]
    fn only_comments_the_user_wrote_can_be_deleted() {
        let json = r#"{
            "number": 7, "title": "T", "author": {"login": "darell"}, "headRefName": "t", "baseRefName": "main",
            "state": "OPEN", "isDraft": false, "reviewDecision": "", "statusCheckRollup": [],
            "additions": 0, "deletions": 0, "updatedAt": "2026-12-01T00:00:00Z", "url": "", "reviewRequests": [],
            "createdAt": "2026-12-01T00:00:00Z",
            "comments": [
                {"id": "IC_mine", "author": {"login": "darell"}, "body": "a", "createdAt": "2026-12-01T01:00:00Z", "viewerDidAuthor": true},
                {"id": "IC_theirs", "author": {"login": "kim"}, "body": "b", "createdAt": "2026-12-01T02:00:00Z", "viewerDidAuthor": false}
            ],
            "reviews": [
                {"author": {"login": "darell"}, "body": "c", "state": "COMMENTED", "submittedAt": "2026-12-01T03:00:00Z"}
            ]
        }"#;
        let details = parse_details(json).expect("the pull request reads");
        let ids: Vec<Option<&str>> = details.said.iter().map(Said::delete_id).collect();
        assert_eq!(
            ids,
            [Some("IC_mine"), None, None],
            "a review can't be deleted once sent"
        );
    }

    #[test]
    fn gh_refusals_read_as_plain_sentences() {
        let failed = |said: &str| explain(&CommandError::Failed(said.into()));
        assert_eq!(
            failed(
                "failed to create review: GraphQL: Review Can not approve your own pull request (addPullRequestReview)"
            ),
            "GitHub doesn't let you approve or request changes on your own pull request."
        );
        assert_eq!(
            failed("GraphQL: Pull Request is not mergeable (mergePullRequest)"),
            "GitHub can't merge this yet. It may have conflicts, or need passing checks or a review first."
        );
        assert_eq!(
            failed(
                "
GraphQL: Something new broke (someMutation)
more detail"
            ),
            "Something new broke",
            "an unknown refusal keeps gh's first line without the API's wrapping"
        );
        assert_eq!(
            failed("HTTP 500 (oops, try later)"),
            "HTTP 500 (oops, try later)"
        );
        assert_eq!(
            explain(&CommandError::Missing("gh")),
            "gh isn't installed or isn't on your PATH"
        );
    }

    #[test]
    fn a_list_gh_cannot_read_says_why() {
        assert!(matches!(parse("not json"), Err(CommandError::Failed(_))));
    }
}
