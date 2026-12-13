use std::{
    env, fs,
    path::{Path, PathBuf},
    process,
    sync::atomic::{AtomicU64, Ordering},
};

use crate::{
    cli::{CommandError, run},
    diff::{self, Diff},
};

const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

fn git(folder: &Path, args: &[&str]) -> Result<String, CommandError> {
    run("git", folder, args)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Head {
    Branch(String),
    Detached,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Branch {
    pub(crate) head: Head,
    pub(crate) upstream: Option<String>,
    pub(crate) ahead: u32,
    pub(crate) behind: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Change {
    Added,
    Untracked,
    Modified,
    Deleted,
    Renamed { from: String },
    Conflicted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ChangedFile {
    pub(crate) path: String,
    pub(crate) change: Change,
    pub(crate) added: u32,
    pub(crate) removed: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Status {
    pub(crate) branch: Branch,
    pub(crate) files: Vec<ChangedFile>,
}

pub(crate) fn status(folder: &Path) -> Result<Status, CommandError> {
    let porcelain = git(
        folder,
        &[
            "status",
            "--porcelain=v2",
            "--branch",
            "--untracked-files=all",
            "-z",
        ],
    )?;
    let (branch, mut files) = parse_status(&porcelain);
    let numstat = if has_commits(folder) {
        git(folder, &["diff", "HEAD", "--numstat", "-z"])?
    } else {
        String::new()
    };
    let counts = parse_numstat(&numstat);
    for file in &mut files {
        let counted = counts.iter().find(|(path, _, _)| *path == file.path);
        (file.added, file.removed) = match (counted, &file.change) {
            (Some(&(_, added, removed)), _) => (added, removed),
            (None, Change::Added | Change::Untracked) => (lines_in(&folder.join(&file.path)), 0),
            (None, _) => (0, 0),
        };
    }
    Ok(Status { branch, files })
}

fn has_commits(folder: &Path) -> bool {
    git(folder, &["rev-parse", "--verify", "--quiet", "HEAD"]).is_ok()
}

fn lines_in(path: &Path) -> u32 {
    fs::read_to_string(path).map_or(0, |text| text.lines().count() as u32)
}

fn parse_status(porcelain: &str) -> (Branch, Vec<ChangedFile>) {
    let mut branch = Branch {
        head: Head::Detached,
        upstream: None,
        ahead: 0,
        behind: 0,
    };
    let mut files = Vec::new();
    let mut entries = porcelain.split('\0').filter(|entry| !entry.is_empty());
    while let Some(entry) = entries.next() {
        let (tag, rest) = entry.split_at(entry.find(' ').unwrap_or(entry.len()));
        let rest = rest.trim_start();
        match tag {
            "#" => read_header(&mut branch, rest),
            "?" => files.push(changed_file(Change::Untracked, rest)),
            "u" => files.extend(
                rest.splitn(10, ' ')
                    .nth(9)
                    .map(|path| changed_file(Change::Conflicted, path)),
            ),
            "1" | "2" => files.extend(parse_tracked(tag, rest, &mut entries)),
            _ => {}
        }
    }
    (branch, files)
}

fn changed_file(change: Change, path: &str) -> ChangedFile {
    ChangedFile {
        path: path.to_owned(),
        change,
        added: 0,
        removed: 0,
    }
}

fn parse_tracked<'a>(
    tag: &str,
    fields: &'a str,
    entries: &mut impl Iterator<Item = &'a str>,
) -> Option<ChangedFile> {
    let (n, skip) = if tag == "1" { (8, 6) } else { (9, 7) };
    let mut parts = fields.splitn(n, ' ');
    let (xy, path) = parts.next().zip(parts.nth(skip))?;
    let change = if tag == "2" {
        let from = entries.next().unwrap_or_default().to_owned();
        if xy.contains('R') {
            Change::Renamed { from }
        } else {
            change_of(xy)
        }
    } else {
        change_of(xy)
    };
    Some(changed_file(change, path))
}

fn read_header(branch: &mut Branch, header: &str) {
    let Some((key, value)) = header.split_once(' ') else {
        return;
    };
    match key {
        "branch.head" if value != "(detached)" => branch.head = Head::Branch(value.to_owned()),
        "branch.upstream" => branch.upstream = Some(value.to_owned()),
        "branch.ab" => {
            let mut counts = value
                .split(' ')
                .map(|count| count.trim_start_matches(['+', '-']).parse().unwrap_or(0));
            branch.ahead = counts.next().unwrap_or(0);
            branch.behind = counts.next().unwrap_or(0);
        }
        _ => {}
    }
}

fn change_of(xy: &str) -> Change {
    let mut sides = xy.chars();
    let staged = sides.next().unwrap_or('.');
    let unstaged = sides.next().unwrap_or('.');
    match if unstaged == '.' { staged } else { unstaged } {
        'A' | 'C' => Change::Added,
        'D' => Change::Deleted,
        _ => Change::Modified,
    }
}

fn parse_numstat(numstat: &str) -> Vec<(&str, u32, u32)> {
    let mut counts = Vec::new();
    let mut entries = numstat.split('\0');
    while let Some(entry) = entries.next() {
        let mut fields = entry.splitn(3, '\t');
        let (Some(added), Some(removed), Some(path)) =
            (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        let path = if path.is_empty() {
            entries.next();
            entries.next().unwrap_or_default()
        } else {
            path
        };
        counts.push((
            path,
            added.parse().unwrap_or(0),
            removed.parse().unwrap_or(0),
        ));
    }
    counts
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Scope {
    #[default]
    Uncommitted,
    Branch,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum History {
    Unborn,
    Committed { base: Option<String> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Snapshot {
    pub(crate) status: Status,
    pub(crate) diffs: Vec<Diff>,
    pub(crate) history: History,
}

impl Snapshot {
    pub(crate) fn base(&self) -> Option<&str> {
        match &self.history {
            History::Unborn => None,
            History::Committed { base } => base.as_deref(),
        }
    }

    pub(crate) fn is_committed(&self) -> bool {
        matches!(self.history, History::Committed { .. })
    }
}

pub(crate) fn snapshot(folder: &Path, scope: Scope) -> Result<Snapshot, CommandError> {
    let status = status(folder)?;
    let history = if has_commits(folder) {
        History::Committed { base: base(folder) }
    } else {
        History::Unborn
    };
    let diffs = match (scope, &history) {
        (Scope::Uncommitted, _) => uncommitted(folder, &status.files, history != History::Unborn)?,
        (Scope::Branch, History::Committed { base: Some(base) }) => {
            let fork = git(folder, &["merge-base", "HEAD", base])?;
            diff_against(folder, fork.trim())?
        }
        (Scope::Branch, _) => Vec::new(),
    };
    Ok(Snapshot {
        status,
        diffs,
        history,
    })
}

fn diff_against(folder: &Path, commit: &str) -> Result<Vec<Diff>, CommandError> {
    let text = git(
        folder,
        &[
            "-c",
            "core.quotePath=false",
            "diff",
            commit,
            "--no-color",
            "--no-ext-diff",
            "--find-renames",
        ],
    )?;
    Ok(diff::parse(&text))
}

fn uncommitted(
    folder: &Path,
    files: &[ChangedFile],
    committed: bool,
) -> Result<Vec<Diff>, CommandError> {
    let against = if committed { "HEAD" } else { EMPTY_TREE };
    let mut diffs = diff_against(folder, against)?;
    for file in files {
        let new = matches!(file.change, Change::Added | Change::Untracked);
        if new && !diffs.iter().any(|diff| diff.path == file.path) {
            let text = fs::read_to_string(folder.join(&file.path)).unwrap_or_default();
            diffs.push(Diff::added_file(&file.path, &text));
        }
    }
    Ok(diffs)
}

fn base(folder: &Path) -> Option<String> {
    if let Ok(remote) = git(
        folder,
        &[
            "symbolic-ref",
            "--quiet",
            "--short",
            "refs/remotes/origin/HEAD",
        ],
    ) {
        return Some(remote.trim().to_owned());
    }
    ["main", "master"]
        .into_iter()
        .find(|name| git(folder, &["rev-parse", "--verify", "--quiet", name]).is_ok())
        .map(str::to_owned)
}

pub(crate) fn undo(folder: &Path, diff: &Diff, index: usize) -> Result<(), CommandError> {
    static NEXT_PATCH: AtomicU64 = AtomicU64::new(0);
    let Some(hunk) = diff.hunks.get(index) else {
        return Err(CommandError::Failed(
            "That change is no longer there.".into(),
        ));
    };
    let seq = NEXT_PATCH.fetch_add(1, Ordering::Relaxed);
    let patch = env::temp_dir().join(format!("kratos-undo-{}-{seq}.patch", process::id()));
    fs::write(&patch, hunk.patch(&diff.path))
        .map_err(|error| CommandError::Failed(format!("Couldn't write the undo: {error}")))?;
    let undone = git(folder, &["apply", "--reverse", &patch.to_string_lossy()]);
    fs::remove_file(&patch).ok();
    undone.map(drop)
}

pub(crate) fn commit(folder: &Path, paths: &[&str], message: &str) -> Result<(), CommandError> {
    if paths.is_empty() {
        return Err(CommandError::Failed(
            "Choose at least one file to commit.".into(),
        ));
    }
    git(folder, &[&["add", "--all", "--"], paths].concat())?;
    git(
        folder,
        &[&["commit", "--message", message, "--only", "--"], paths].concat(),
    )?;
    Ok(())
}

pub(crate) fn push(folder: &Path, branch: &Branch) -> Result<(), CommandError> {
    match branch.upstream {
        Some(_) => git(folder, &["push"]),
        None => git(folder, &["push", "--set-upstream", "origin", "HEAD"]),
    }
    .map(drop)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WorktreeEntry {
    pub(crate) path: PathBuf,
    pub(crate) label: String,
    pub(crate) is_main: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum RepoState {
    #[default]
    NoRepo,
    Git {
        branch: String,
        worktrees: Vec<WorktreeEntry>,
    },
}

pub(crate) fn worktrees(folder: &Path) -> RepoState {
    if folder.as_os_str().is_empty() {
        return RepoState::NoRepo;
    }
    match git(folder, &["worktree", "list", "--porcelain"]) {
        Ok(output) => parse_worktrees(&output),
        Err(_) => RepoState::NoRepo,
    }
}

fn parse_worktrees(porcelain: &str) -> RepoState {
    let mut entries = Vec::new();
    let mut path: Option<PathBuf> = None;
    let mut branch: Option<String> = None;
    for line in porcelain.lines().chain(std::iter::once("")) {
        let line = line.trim();
        if line.is_empty() {
            if let Some(worktree_path) = path.take() {
                let is_main = entries.is_empty();
                let label = branch.take().unwrap_or_else(|| {
                    worktree_path
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "HEAD".to_owned())
                });
                entries.push(WorktreeEntry {
                    path: worktree_path,
                    label,
                    is_main,
                });
            }
            branch = None;
        } else if let Some(rest) = line.strip_prefix("worktree ") {
            path = Some(PathBuf::from(rest));
        } else if let Some(rest) = line.strip_prefix("branch ") {
            branch = Some(rest.strip_prefix("refs/heads/").unwrap_or(rest).to_owned());
        }
    }
    let Some(main) = entries.first() else {
        return RepoState::NoRepo;
    };
    RepoState::Git {
        branch: main.label.clone(),
        worktrees: entries,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, change: Change, added: u32, removed: u32) -> ChangedFile {
        ChangedFile {
            path: path.to_owned(),
            change,
            added,
            removed,
        }
    }

    #[test]
    fn status_reads_the_branch_and_each_kind_of_change() {
        let porcelain = [
            "# branch.oid 0123abc",
            "# branch.head theme-dots",
            "# branch.upstream origin/theme-dots",
            "# branch.ab +2 -1",
            "1 .M N... 100644 100644 100644 aaa bbb src/theme.rs",
            "1 A. N... 000000 100644 100644 000 ccc src/new file.rs",
            "1 D. N... 100644 000000 000000 ddd 000 src/old.rs",
            "2 R. N... 100644 100644 100644 eee eee R100 src/glass.rs",
            "src/frost.rs",
            "u UU N... 100644 100644 100644 100644 f1 f2 f3 Cargo.lock",
            "? notes.md",
            "",
        ]
        .join("\0");
        let (branch, files) = parse_status(&porcelain);
        assert_eq!(
            branch,
            Branch {
                head: Head::Branch("theme-dots".into()),
                upstream: Some("origin/theme-dots".into()),
                ahead: 2,
                behind: 1,
            }
        );
        assert_eq!(
            files,
            [
                file("src/theme.rs", Change::Modified, 0, 0),
                file("src/new file.rs", Change::Added, 0, 0),
                file("src/old.rs", Change::Deleted, 0, 0),
                file(
                    "src/glass.rs",
                    Change::Renamed {
                        from: "src/frost.rs".into()
                    },
                    0,
                    0
                ),
                file("Cargo.lock", Change::Conflicted, 0, 0),
                file("notes.md", Change::Untracked, 0, 0),
            ]
        );
    }

    #[test]
    fn a_detached_head_has_no_branch() {
        let (branch, _) = parse_status("# branch.oid abc\0# branch.head (detached)\0");
        assert_eq!(branch.head, Head::Detached);
        assert_eq!(branch.upstream, None);
    }

    #[test]
    fn parse_worktrees_lists_main_branch_and_linked_worktrees() {
        let porcelain = [
            "worktree /repo/dev-tool",
            "HEAD 1111111",
            "branch refs/heads/main",
            "",
            "worktree /repo/.worktrees/feature-a",
            "HEAD 2222222",
            "branch refs/heads/feature-a",
            "",
            "worktree /repo/.worktrees/detached-wt",
            "HEAD 3333333",
            "detached",
            "",
        ]
        .join("\n");
        assert_eq!(
            parse_worktrees(&porcelain),
            RepoState::Git {
                branch: "main".to_owned(),
                worktrees: vec![
                    WorktreeEntry {
                        path: PathBuf::from("/repo/dev-tool"),
                        label: "main".to_owned(),
                        is_main: true,
                    },
                    WorktreeEntry {
                        path: PathBuf::from("/repo/.worktrees/feature-a"),
                        label: "feature-a".to_owned(),
                        is_main: false,
                    },
                    WorktreeEntry {
                        path: PathBuf::from("/repo/.worktrees/detached-wt"),
                        label: "detached-wt".to_owned(),
                        is_main: false,
                    },
                ],
            }
        );
        assert_eq!(parse_worktrees(""), RepoState::NoRepo);
    }

    #[test]
    fn numstat_counts_lines_and_keeps_renames_under_their_new_path() {
        let numstat = [
            "12\t3\tsrc/theme.rs",
            "-\t-\tlogo.png",
            "5\t0\t",
            "src/frost.rs",
            "src/glass.rs",
            "",
        ]
        .join("\0");
        assert_eq!(
            parse_numstat(&numstat),
            [
                ("src/theme.rs", 12, 3),
                ("logo.png", 0, 0),
                ("src/glass.rs", 5, 0)
            ]
        );
    }

    fn repo() -> tempfile::TempDir {
        let folder = tempfile::tempdir().expect("temp folder");
        let path = folder.path();
        for args in [
            &["init", "--quiet", "--initial-branch=main"][..],
            &["config", "user.name", "Test"],
            &["config", "user.email", "test@example.com"],
            &["config", "commit.gpgsign", "false"],
        ] {
            git(path, args).expect("git set up");
        }
        fs::write(path.join("kept.txt"), "one\ntwo\n").unwrap();
        git(path, &["add", "kept.txt"]).unwrap();
        git(path, &["commit", "--quiet", "--message", "first"]).unwrap();
        folder
    }

    #[test]
    fn a_real_repository_lists_its_changes_with_line_counts() {
        let folder = repo();
        let path = folder.path();
        fs::write(path.join("kept.txt"), "one\nTWO\nthree\n").unwrap();
        fs::write(path.join("new.txt"), "a\nb\nc\n").unwrap();
        let status = status(path).expect("status");
        assert_eq!(status.branch.head, Head::Branch("main".into()));
        assert_eq!(
            status.files,
            [
                file("kept.txt", Change::Modified, 2, 1),
                file("new.txt", Change::Untracked, 3, 0),
            ]
        );
    }

    #[test]
    fn a_new_file_that_is_not_text_counts_no_lines() {
        let folder = repo();
        let path = folder.path();
        fs::write(
            path.join("logo.png"),
            [0x89, b'P', b'N', b'G', 0xff, 0xfe, 0x00],
        )
        .unwrap();
        assert_eq!(
            status(path).expect("status").files,
            [file("logo.png", Change::Untracked, 0, 0)]
        );
    }

    #[test]
    fn a_commit_leaves_other_staged_files_staged_and_uncommitted() {
        let folder = repo();
        let path = folder.path();
        fs::write(path.join("staged.txt"), "staged\n").unwrap();
        git(path, &["add", "staged.txt"]).unwrap();
        fs::write(path.join("chosen.txt"), "chosen\n").unwrap();
        commit(path, &["chosen.txt"], "Add chosen").expect("commit");
        assert_eq!(
            git(path, &["show", "--name-only", "--format=", "HEAD"])
                .unwrap()
                .trim(),
            "chosen.txt"
        );
        assert_eq!(
            git(path, &["diff", "--cached", "--name-only"])
                .unwrap()
                .trim(),
            "staged.txt"
        );
    }

    #[test]
    fn commit_takes_only_the_chosen_files() {
        let folder = repo();
        let path = folder.path();
        fs::write(path.join("kept.txt"), "changed\n").unwrap();
        fs::write(path.join("new.txt"), "new\n").unwrap();
        commit(path, &["new.txt"], "Add new").expect("commit");
        let left: Vec<String> = status(path)
            .unwrap()
            .files
            .into_iter()
            .map(|file| file.path)
            .collect();
        assert_eq!(
            left,
            ["kept.txt"],
            "the file not chosen is still uncommitted"
        );
        assert_eq!(
            git(path, &["log", "-1", "--format=%s"]).unwrap().trim(),
            "Add new"
        );
    }

    #[test]
    fn a_snapshot_has_each_change_as_a_diff() {
        let folder = repo();
        let path = folder.path();
        fs::write(path.join("kept.txt"), "one\nTWO\n").unwrap();
        fs::create_dir(path.join("notes")).unwrap();
        fs::write(path.join("notes/new.txt"), "a\nb\n").unwrap();
        let snapshot = snapshot(path, Scope::Uncommitted).expect("snapshot");
        let paths: Vec<&str> = snapshot
            .diffs
            .iter()
            .map(|diff| diff.path.as_ref())
            .collect();
        assert_eq!(
            paths,
            ["kept.txt", "notes/new.txt"],
            "a new file inside a new folder is listed by itself"
        );
        assert_eq!(snapshot.diffs[0].counts(), (1, 1));
        assert_eq!(snapshot.diffs[1].counts(), (2, 0));
        assert_eq!(snapshot.base(), Some("main"));
        assert!(snapshot.is_committed());
    }

    #[test]
    fn the_branch_scope_shows_everything_since_the_branch_left_main() {
        let folder = repo();
        let path = folder.path();
        git(path, &["switch", "--quiet", "--create", "feature"]).unwrap();
        fs::write(path.join("done.txt"), "committed\n").unwrap();
        commit(path, &["done.txt"], "Add done").unwrap();
        fs::write(path.join("kept.txt"), "one\ntwo\nthree\n").unwrap();
        let branch = snapshot(path, Scope::Branch).expect("snapshot");
        let paths: Vec<&str> = branch.diffs.iter().map(|diff| diff.path.as_ref()).collect();
        assert_eq!(paths, ["done.txt", "kept.txt"]);
        let uncommitted = snapshot(path, Scope::Uncommitted).expect("snapshot");
        assert_eq!(uncommitted.diffs.len(), 1, "only kept.txt is uncommitted");
    }

    #[test]
    fn undo_puts_back_one_stretch_and_keeps_the_rest() {
        let folder = repo();
        let path = folder.path();
        let lines: Vec<String> = (1..=30).map(|n| format!("line {n}")).collect();
        fs::write(path.join("long.txt"), lines.join("\n") + "\n").unwrap();
        commit(path, &["long.txt"], "Add long").unwrap();
        let mut edited = lines.clone();
        edited[1] = "line two".into();
        edited[27] = "line twenty-eight".into();
        fs::write(path.join("long.txt"), edited.join("\n") + "\n").unwrap();
        let diffs = snapshot(path, Scope::Uncommitted).unwrap().diffs;
        let long = diffs
            .iter()
            .find(|diff| diff.path == "long.txt")
            .expect("changed");
        assert_eq!(long.hunks.len(), 2);
        undo(path, long, 0).expect("undo");
        let now = fs::read_to_string(path.join("long.txt")).unwrap();
        let now: Vec<&str> = now.lines().collect();
        assert_eq!(now[1], "line 2", "the first change is undone");
        assert_eq!(now[27], "line twenty-eight", "the second change stays");
    }

    #[test]
    fn a_commit_with_no_files_chosen_commits_nothing() {
        let folder = repo();
        let path = folder.path();
        fs::write(
            path.join("kept.txt"),
            "changed
",
        )
        .unwrap();
        assert!(commit(path, &[], "Nothing").is_err());
        assert_eq!(
            git(path, &["log", "-1", "--format=%s"]).unwrap().trim(),
            "first"
        );
    }
}
