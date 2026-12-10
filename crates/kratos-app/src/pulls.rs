//! The project's pull requests, read through GitHub's `gh` program with the user's own sign-in: each one's state,
//! branch, size, review and checks, and which of them need the user. Every call blocks until gh finishes, so callers
//! run them off the window's thread.

use std::{path::Path, sync::OnceLock};

use serde::Deserialize;

use crate::{
    cli::{CommandError, run},
    provider::Provider,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Review {
    Approved,
    ChangesRequested,
    /// The repository needs a review before merging, and none has decided yet.
    Required,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum State {
    Open,
    Merged,
    /// Closed without merging.
    Closed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Passed,
    Failed,
    Running,
}

/// One CI check on a pull request's latest commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Check {
    pub(crate) name: String,
    pub(crate) outcome: Outcome,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PullRequest {
    pub(crate) number: u32,
    pub(crate) title: String,
    pub(crate) author: String,
    pub(crate) branch: String,
    pub(crate) base: String,
    pub(crate) state: State,
    pub(crate) draft: bool,
    pub(crate) review: Review,
    pub(crate) checks: Vec<Check>,
    pub(crate) added: u32,
    pub(crate) removed: u32,
    /// When it last changed, as GitHub writes it, such as `2026-11-28T16:17:30Z`.
    pub(crate) updated: String,
    pub(crate) url: String,
    /// The people asked to review it.
    pub(crate) reviewers: Vec<String>,
}

/// Where a pull request belongs on the page, the ones that need the user first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Group {
    NeedsYou,
    Yours,
    Others,
    Drafts,
}

impl PullRequest {
    /// How many of its checks came out as `outcome`.
    pub(crate) fn count(&self, outcome: Outcome) -> usize {
        self.checks
            .iter()
            .filter(|check| check.outcome == outcome)
            .count()
    }

    /// Its group for the user signed in as `me`. A pull request needs them when they are asked to review it, or when
    /// it is theirs and a check failed or a reviewer asked for changes.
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

/// How many of the latest merged and closed pull requests are read beside every open one.
const FINISHED_SHOWN: &str = "50";

/// The pull requests of the GitHub repository `folder` is in: every open one, and the latest merged and closed ones.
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
    // gh counts merged pull requests as closed, so these two cover every state.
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

/// Everything one pull request's page shows besides its diff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Details {
    pub(crate) pull: PullRequest,
    pub(crate) description: String,
    pub(crate) opened: String,
    pub(crate) conflicts: Conflicts,
    pub(crate) commits: Vec<Commit>,
    pub(crate) files: Vec<ChangedFile>,
    /// Comments and reviews, oldest first.
    pub(crate) said: Vec<Said>,
    /// When it was merged or closed, if it was.
    pub(crate) finished: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Conflicts {
    None,
    Some,
    /// GitHub has not worked it out yet.
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Commit {
    pub(crate) sha: String,
    pub(crate) headline: String,
    pub(crate) author: String,
    /// The agents that signed it, from GitHub's list of its authors, which takes in `Co-authored-by` lines.
    pub(crate) agents: Vec<Provider>,
    pub(crate) when: String,
}

/// The agent whose commits carry `email`, for the agents whose address is known: Claude Code signs as
/// `noreply@anthropic.com` and Cursor's agent as `cursoragent@cursor.com`.
fn agent_of(email: &str) -> Option<Provider> {
    match email.rsplit_once('@')?.1.to_lowercase().as_str() {
        "anthropic.com" => Some(Provider::Claude),
        "cursor.com" => Some(Provider::Cursor),
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ChangedFile {
    pub(crate) path: String,
    pub(crate) added: u32,
    pub(crate) removed: u32,
}

/// A comment on the pull request, or a review of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Said {
    pub(crate) author: String,
    pub(crate) body: String,
    pub(crate) when: String,
    pub(crate) verdict: Option<Verdict>,
    /// What deletes it, for a comment the user wrote. GitHub doesn't let a sent review be deleted, so reviews have none.
    pub(crate) delete_id: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    Approved,
    ChangesRequested,
    Commented,
    Dismissed,
}

/// The login gh is signed in as, read once: the same account answers for every repository.
pub(crate) fn viewer(folder: &Path) -> Option<String> {
    static VIEWER: OnceLock<String> = OnceLock::new();
    if let Some(login) = VIEWER.get() {
        return Some(login.clone());
    }
    let login = run("gh", folder, &["api", "user", "--jq", ".login"]).ok()?;
    let login = login.trim();
    (!login.is_empty()).then(|| VIEWER.get_or_init(|| login.to_owned()).clone())
}

/// Pull request `number` of the GitHub repository `folder` is in.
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

/// The unified diff of pull request `number`, or of only its commit `sha`.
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

/// What the user sends from a pull request's page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reply {
    Comment,
    Approve,
    RequestChanges,
}

/// How a merge puts the pull request's commits onto its base, as GitHub's merge button offers.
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

/// gh's arguments to send `reply` with `body` on pull request `number`. Approving may say nothing; the rest say `body`.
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

/// Sends `reply` on pull request `number` as the user gh is signed in as.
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

/// Merges pull request `number` into its base the way `method` says.
pub(crate) fn merge(folder: &Path, number: u32, method: MergeMethod) -> Result<(), CommandError> {
    let args = merge_args(number, method);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    run("gh", folder, &args).map(drop)
}

/// Opens a pull request for the pushed branch `folder` is on, titled and described from its commits, and returns its
/// address.
pub(crate) fn create(folder: &Path) -> Result<String, CommandError> {
    let said = run("gh", folder, &["pr", "create", "--fill"])?;
    let address = said
        .lines()
        .rev()
        .find(|line| line.starts_with("https://"))
        .unwrap_or_else(|| said.trim());
    Ok(address.to_owned())
}

/// Deletes the comment `delete_id` names, which the user wrote.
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

/// What went wrong, in a sentence the user can act on, for the refusals gh gives most. Anything else reads as gh's own
/// first line, without the API's prefix.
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
    let viewed: Viewed = serde_json::from_str(json)
        .map_err(|error| CommandError::Failed(format!("gh's pull request didn't read: {error}")))?;
    Ok(Details::from(viewed))
}

fn parse(json: &str) -> Result<Vec<PullRequest>, CommandError> {
    let listed: Vec<Listed> = serde_json::from_str(json).map_err(|error| {
        CommandError::Failed(format!("gh's pull request list didn't read: {error}"))
    })?;
    Ok(listed.into_iter().map(PullRequest::from).collect())
}

/// One pull request as `gh pr list --json` writes it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Listed {
    number: u32,
    title: String,
    author: Login,
    head_ref_name: String,
    base_ref_name: String,
    state: String,
    is_draft: bool,
    #[serde(default)]
    review_decision: String,
    #[serde(default)]
    status_check_rollup: Vec<ListedCheck>,
    additions: u32,
    deletions: u32,
    updated_at: String,
    url: String,
    #[serde(default)]
    review_requests: Vec<Requested>,
}

#[derive(Deserialize)]
struct Login {
    #[serde(default)]
    login: String,
}

/// A person or a team asked to review. Teams have a name and no login.
#[derive(Deserialize)]
struct Requested {
    login: Option<String>,
}

/// A check run from GitHub Actions and similar, or an older commit status.
#[derive(Deserialize)]
#[serde(tag = "__typename")]
enum ListedCheck {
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

impl From<ListedCheck> for Check {
    fn from(check: ListedCheck) -> Self {
        let (name, outcome) = match check {
            ListedCheck::CheckRun { name, status, .. } if status != "COMPLETED" => {
                (name, Outcome::Running)
            }
            ListedCheck::CheckRun {
                name, conclusion, ..
            } => match conclusion.as_str() {
                "SUCCESS" | "NEUTRAL" | "SKIPPED" => (name, Outcome::Passed),
                _ => (name, Outcome::Failed),
            },
            ListedCheck::StatusContext { context, state } => match state.as_str() {
                "SUCCESS" => (context, Outcome::Passed),
                "PENDING" | "EXPECTED" => (context, Outcome::Running),
                _ => (context, Outcome::Failed),
            },
        };
        Self { name, outcome }
    }
}

impl From<Listed> for PullRequest {
    fn from(listed: Listed) -> Self {
        Self {
            number: listed.number,
            title: listed.title,
            author: listed.author.login,
            branch: listed.head_ref_name,
            base: listed.base_ref_name,
            state: match listed.state.as_str() {
                "MERGED" => State::Merged,
                "CLOSED" => State::Closed,
                _ => State::Open,
            },
            draft: listed.is_draft,
            review: match listed.review_decision.as_str() {
                "APPROVED" => Review::Approved,
                "CHANGES_REQUESTED" => Review::ChangesRequested,
                "REVIEW_REQUIRED" => Review::Required,
                _ => Review::None,
            },
            checks: listed
                .status_check_rollup
                .into_iter()
                .map(Check::from)
                .collect(),
            added: listed.additions,
            removed: listed.deletions,
            updated: listed.updated_at,
            url: listed.url,
            reviewers: listed
                .review_requests
                .into_iter()
                .filter_map(|requested| requested.login)
                .collect(),
        }
    }
}

/// One pull request as `gh pr view --json` writes it: what the list reads, and the rest of the page.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Viewed {
    #[serde(flatten)]
    listed: Listed,
    #[serde(default)]
    body: String,
    created_at: String,
    #[serde(default)]
    mergeable: String,
    #[serde(default)]
    commits: Vec<ViewedCommit>,
    #[serde(default)]
    files: Vec<ViewedFile>,
    #[serde(default)]
    comments: Vec<ViewedComment>,
    #[serde(default)]
    reviews: Vec<ViewedReview>,
    #[serde(default)]
    merged_at: Option<String>,
    #[serde(default)]
    closed_at: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ViewedCommit {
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

#[derive(Deserialize)]
struct ViewedFile {
    path: String,
    additions: u32,
    deletions: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ViewedComment {
    #[serde(default)]
    id: String,
    author: Login,
    #[serde(default)]
    body: String,
    created_at: String,
    #[serde(default)]
    viewer_did_author: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ViewedReview {
    author: Login,
    #[serde(default)]
    body: String,
    state: String,
    #[serde(default)]
    submitted_at: String,
}

impl ViewedReview {
    /// A review the user has not sent yet is not shown, nor an empty comment-only one, which is just the wrapper GitHub
    /// puts around line comments.
    fn said(self) -> Option<Said> {
        let verdict = match self.state.as_str() {
            "APPROVED" => Verdict::Approved,
            "CHANGES_REQUESTED" => Verdict::ChangesRequested,
            "DISMISSED" => Verdict::Dismissed,
            "COMMENTED" if !self.body.trim().is_empty() => Verdict::Commented,
            _ => return None,
        };
        Some(Said {
            author: self.author.login,
            body: self.body,
            when: self.submitted_at,
            verdict: Some(verdict),
            delete_id: None,
        })
    }
}

impl From<Viewed> for Details {
    fn from(viewed: Viewed) -> Self {
        let comments = viewed.comments.into_iter().map(|comment| Said {
            author: comment.author.login,
            body: comment.body,
            when: comment.created_at,
            verdict: None,
            delete_id: (comment.viewer_did_author && !comment.id.is_empty()).then_some(comment.id),
        });
        let reviews = viewed.reviews.into_iter().filter_map(ViewedReview::said);
        let mut said: Vec<Said> = comments.chain(reviews).collect();
        said.sort_by(|one, other| one.when.cmp(&other.when));
        let pull = PullRequest::from(viewed.listed);
        let finished = match pull.state {
            State::Merged => viewed.merged_at,
            State::Closed => viewed.closed_at,
            State::Open => None,
        };
        Self {
            pull,
            description: viewed.body,
            opened: viewed.created_at,
            conflicts: match viewed.mergeable.as_str() {
                "MERGEABLE" => Conflicts::None,
                "CONFLICTING" => Conflicts::Some,
                _ => Conflicts::Unknown,
            },
            commits: viewed.commits.into_iter().map(Commit::from).collect(),
            files: viewed
                .files
                .into_iter()
                .map(|file| ChangedFile {
                    path: file.path,
                    added: file.additions,
                    removed: file.deletions,
                })
                .collect(),
            said,
            finished: finished.filter(|when| !when.is_empty()),
        }
    }
}

impl From<ViewedCommit> for Commit {
    fn from(commit: ViewedCommit) -> Self {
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
        Self {
            sha: commit.oid,
            headline: commit.message_headline,
            author,
            agents,
            when: commit.committed_date,
        }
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
            [&[Provider::Claude, Provider::Cursor][..], &[]],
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
            .map(|said| (said.body.as_str(), said.verdict))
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
        let ids: Vec<Option<&str>> = details
            .said
            .iter()
            .map(|said| said.delete_id.as_deref())
            .collect();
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
