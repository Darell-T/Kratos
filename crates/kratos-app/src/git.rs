//! A project folder's git state, read and changed through the `git` program: the branch and how far it is from its
//! upstream, the changed files with their line counts and diffs, and committing chosen files,
//! pushing, and undoing one changed stretch of a file. Every call blocks until git finishes, so callers run them off
//! the window's thread.

use std::{env, fs, path::Path, process};

use crate::{
    cli::{CommandError, run},
    diff::{self, Diff},
};

/// The tree of an empty commit, to diff against in a repository with no commits yet.
const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

fn git(folder: &Path, args: &[&str]) -> Result<String, CommandError> {
    run("git", folder, args)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Head {
    Branch(String),
    /// A commit checked out with no branch.
    Detached,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Branch {
    pub(crate) head: Head,
    pub(crate) upstream: Option<String>,
    /// Commits on the branch that its upstream lacks, and the reverse.
    pub(crate) ahead: u32,
    pub(crate) behind: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Change {
    Added,
    /// New, and not yet added to git.
    Untracked,
    Modified,
    Deleted,
    Renamed {
        from: String,
    },
    /// Both sides of a merge changed it, and git is waiting for the user to choose.
    Conflicted,
}

/// A file that differs from the last commit, counting what is staged and what is not.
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

/// The branch and every changed file in `folder`'s repository.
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

/// An untracked file's lines, all of them new. A file that isn't text counts as none.
fn lines_in(path: &Path) -> u32 {
    fs::read_to_string(path).map_or(0, |text| text.lines().count() as u32)
}

/// Reads `git status --porcelain=v2 --branch -z`. Line counts are left at zero.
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
        let file = |change, path: &str| ChangedFile {
            path: path.to_owned(),
            change,
            added: 0,
            removed: 0,
        };
        match entry.split_at(entry.find(' ').unwrap_or(entry.len())) {
            ("#", header) => read_header(&mut branch, header.trim_start()),
            ("1", fields) => {
                let mut fields = fields.trim_start().splitn(8, ' ');
                let (Some(xy), Some(path)) = (fields.next(), fields.nth(6)) else {
                    continue;
                };
                files.push(file(change_of(xy), path));
            }
            ("2", fields) => {
                let mut fields = fields.trim_start().splitn(9, ' ');
                let (Some(xy), Some(path)) = (fields.next(), fields.nth(7)) else {
                    continue;
                };
                let from = entries.next().unwrap_or_default().to_owned();
                let change = if xy.contains('R') {
                    Change::Renamed { from }
                } else {
                    change_of(xy)
                };
                files.push(file(change, path));
            }
            ("u", fields) => {
                if let Some(path) = fields.trim_start().splitn(10, ' ').nth(9) {
                    files.push(file(Change::Conflicted, path));
                }
            }
            ("?", path) => files.push(file(Change::Untracked, path.trim_start())),
            _ => {}
        }
    }
    (branch, files)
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

/// The change an `XY` pair stands for: the unstaged side when it changed, the staged side otherwise.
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

/// Reads `git diff --numstat -z`: each file's added and removed lines, with a renamed file under its new path. A
/// binary file counts as no lines.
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

/// Which changes to show: the ones not yet committed, or everything the branch changed since it left its base.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Scope {
    #[default]
    Uncommitted,
    Branch,
}

/// Everything the Changes tab shows, read together so the files and their diffs agree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Snapshot {
    pub(crate) status: Status,
    /// The branch the Branch scope compares with, such as `origin/main`, if the repository has one.
    pub(crate) base: Option<String>,
    /// The diffs `scope` asks for, one per file.
    pub(crate) diffs: Vec<Diff>,
    /// The repository has at least one commit, so there is something to push.
    pub(crate) committed: bool,
}

pub(crate) fn snapshot(folder: &Path, scope: Scope) -> Result<Snapshot, CommandError> {
    let status = status(folder)?;
    let base = base(folder);
    let diffs = match (scope, &base) {
        (Scope::Uncommitted, _) => uncommitted(folder, &status.files)?,
        (Scope::Branch, Some(base)) => {
            let fork = git(folder, &["merge-base", "HEAD", base])?;
            diff_against(folder, fork.trim())?
        }
        (Scope::Branch, None) => Vec::new(),
    };
    Ok(Snapshot {
        status,
        base,
        diffs,
        committed: has_commits(folder),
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

/// The diffs of every changed file against the last commit, with each new file git doesn't track yet read whole.
fn uncommitted(folder: &Path, files: &[ChangedFile]) -> Result<Vec<Diff>, CommandError> {
    let against = if has_commits(folder) {
        "HEAD"
    } else {
        EMPTY_TREE
    };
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

/// The branch new work is compared with: the remote's default branch, or else a local `main` or `master`.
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

/// Puts the hunk at `index` of `diff` back the way the last commit has it, leaving the file's other changes alone.
pub(crate) fn undo(folder: &Path, diff: &Diff, index: usize) -> Result<(), CommandError> {
    let Some(hunk) = diff.hunks.get(index) else {
        return Err(CommandError::Failed(
            "That change is no longer there.".into(),
        ));
    };
    let patch = env::temp_dir().join(format!("kratos-undo-{}.patch", process::id()));
    fs::write(&patch, hunk.patch(&diff.path))
        .map_err(|error| CommandError::Failed(format!("Couldn't write the undo: {error}")))?;
    let undone = git(folder, &["apply", "--reverse", &patch.to_string_lossy()]);
    fs::remove_file(&patch).ok();
    undone.map(drop)
}

/// Commits exactly `paths`, as they are on disk, with `message`. Other staged files stay staged and uncommitted.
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

/// Pushes the branch, setting `origin` as its upstream the first time.
pub(crate) fn push(folder: &Path, branch: &Branch) -> Result<(), CommandError> {
    match branch.upstream {
        Some(_) => git(folder, &["push"]),
        None => git(folder, &["push", "--set-upstream", "origin", "HEAD"]),
    }
    .map(drop)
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
        assert_eq!(snapshot.base.as_deref(), Some("main"));
        assert!(snapshot.committed);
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
