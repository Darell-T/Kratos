use std::fmt;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use kratos_protocol::ThreadDiff;
use kratos_store::ProviderThread;
use tokio::process::Command;
use uuid::Uuid;

use super::git::{self, CHECKOUT, Capped};
use super::index_lock::{IndexLock, PreparedReplacement};
use super::{PlaceError, Worktrees, resolved, resolved_from_git};
use crate::store_thread::StoreThread;

const MAX_PATCH_BYTES: usize = 4 * 1024 * 1024;
const PATHSPEC_CHARS: usize = 8_000;
const CACHED_DIFF: [&str; 5] = [
    "diff",
    "--cached",
    "--no-color",
    "--no-ext-diff",
    "--no-textconv",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Underway {
    Merge,
    CherryPick,
    Revert,
}

impl fmt::Display for Underway {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Underway::Merge => "merge",
            Underway::CherryPick => "cherry-pick",
            Underway::Revert => "revert",
        })
    }
}

struct CommitPaths {
    top: PathBuf,
    shared: PathBuf,
    index: PathBuf,
    pending: [(Underway, PathBuf); 3],
}

struct ScratchIndex(PathBuf);

impl Deref for ScratchIndex {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for ScratchIndex {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

impl Worktrees {
    pub(crate) async fn diff(
        &self,
        folder: &Path,
        base: Option<&str>,
    ) -> Result<ThreadDiff, PlaceError> {
        let head = match self.head_commit(folder).await {
            Ok(head) => Some(head),
            Err(PlaceError::NoCommits) => None,
            Err(error) => return Err(error),
        };
        let base = match base {
            Some(base) => base.to_owned(),
            None => head.clone().ok_or(PlaceError::NoCommits)?,
        };
        let index = self.scratch_index();
        let patch = self
            .staged_patch(folder, head.as_deref(), &base, &index)
            .await?;
        Ok(ThreadDiff {
            base,
            patch: patch.text,
            truncated: patch.is_cut,
        })
    }

    pub(crate) async fn diff_of(
        &self,
        folder: &Path,
        mut keep: impl FnMut(&Path) -> bool,
    ) -> Result<ThreadDiff, PlaceError> {
        let head = self.head_commit(folder).await?;
        let index = self.scratch_index();
        self.seed_private_index(folder, &head, &index).await?;
        self.stage_folder(folder, &index).await?;
        let names_args = ["diff", "--cached", "--name-only", "-z", &head, "--", "."];
        let names = self
            .git
            .run_in_index(folder, &names_args, git::QUICK, &index)
            .await?;
        let top_args = ["rev-parse", "--show-toplevel"];
        let top = PathBuf::from(self.git.run(folder, &top_args, git::QUICK).await?.trim());
        let kept: Vec<String> = names
            .split('\0')
            .filter(|name| !name.is_empty() && keep(&top.join(name)))
            .map(|name| format!(":(top,literal){name}"))
            .collect();
        let mut patch = String::new();
        let mut truncated = false;
        for pathspecs in batches(&kept, PATHSPEC_CHARS) {
            let mut args = CACHED_DIFF.to_vec();
            args.extend([head.as_str(), "--"]);
            args.extend(pathspecs.iter().map(String::as_str));
            let room = MAX_PATCH_BYTES - patch.len();
            let part = self
                .git
                .read_in_index(folder, &args, git::QUICK, &index, room)
                .await?;
            patch.push_str(&part.text);
            truncated = part.is_cut;
            if truncated {
                break;
            }
        }
        Ok(ThreadDiff {
            base: head,
            patch,
            truncated,
        })
    }

    async fn staged_patch(
        &self,
        folder: &Path,
        head: Option<&str>,
        base: &str,
        index: &Path,
    ) -> Result<Capped, PlaceError> {
        if let Some(head) = head {
            self.seed_private_index(folder, head, index).await?;
        }
        self.stage_folder(folder, index).await?;
        let mut args = CACHED_DIFF.to_vec();
        args.extend([base, "--", "."]);
        Ok(self
            .git
            .read_in_index(folder, &args, git::QUICK, index, MAX_PATCH_BYTES)
            .await?)
    }

    fn scratch_index(&self) -> ScratchIndex {
        ScratchIndex(self.scratch.join(format!("index-{}", Uuid::new_v4())))
    }

    pub(crate) async fn commit(
        &self,
        store: &StoreThread,
        thread: &ProviderThread,
        message: &str,
    ) -> Result<String, PlaceError> {
        let folder = Path::new(&thread.folder);
        let paths = self.commit_paths(folder).await?;
        let lock = self.lock_of(&paths.shared);
        let _one_at_a_time = lock.lock().await;
        let index_lock = IndexLock::take(&paths.index).await?;
        let resolved_folder = resolved_or_given(folder).await;
        let pending = existing_underway(&paths.pending).await?;
        if let Some(&underway) = pending.first()
            && resolved_folder != paths.top
        {
            return Err(PlaceError::PartialCommitDuring(underway));
        }
        self.refuse_unmerged(folder).await?;
        self.refuse_while_edited(store, &resolved_folder, &paths.top)
            .await?;
        let staged = self.scratch_index();
        let tree = self
            .prepare_commit_tree(
                folder,
                &paths.top,
                pending.contains(&Underway::Merge),
                &staged,
            )
            .await?;
        self.publish_commit(folder, &paths.index, index_lock, &staged, &tree, message)
            .await
    }

    async fn prepare_commit_tree(
        &self,
        folder: &Path,
        top: &Path,
        has_merge: bool,
        staged: &Path,
    ) -> Result<String, PlaceError> {
        let head = match self.head_commit(folder).await {
            Ok(head) => Some(head),
            Err(PlaceError::NoCommits) => None,
            Err(error) => return Err(error),
        };
        if let Some(head) = head.as_deref() {
            self.seed_private_index(top, head, staged).await?;
        }
        self.stage_folder(folder, staged).await?;
        self.refuse_unless_staged(folder, staged, has_merge).await?;
        Ok(self
            .git
            .run_in_index(folder, &["write-tree"], git::QUICK, staged)
            .await?)
    }

    async fn stage_folder(&self, folder: &Path, index: &Path) -> Result<(), PlaceError> {
        self.git
            .run_in_index(folder, &["add", "--all", "--", "."], CHECKOUT, index)
            .await?;
        let args = [
            "ls-files",
            "-v",
            "--cached",
            "--ignored",
            "--exclude-standard",
            "-z",
            "--",
            ".",
        ];
        let listed = self.git.run_bytes(folder, &args, git::QUICK).await?;
        let mut forced = Vec::new();
        for entry in git::ls_files_entries(&listed) {
            if matches!(entry.tag, b'S' | b's') {
                continue;
            }
            let Some(file) = git::file_in(folder, entry.path) else {
                continue;
            };
            if tokio::fs::symlink_metadata(&file)
                .await
                .is_ok_and(|meta| meta.is_file() || meta.file_type().is_symlink())
            {
                forced.extend_from_slice(b":(literal)");
                forced.extend_from_slice(entry.path);
                forced.push(0);
            }
        }
        if !forced.is_empty() {
            let args = [
                "add",
                "--force",
                "--pathspec-from-file=-",
                "--pathspec-file-nul",
            ];
            self.git
                .run_in_index_with_input(folder, &args, forced, CHECKOUT, index)
                .await?;
        }
        Ok(())
    }

    async fn seed_private_index(
        &self,
        cwd: &Path,
        head: &str,
        index: &Path,
    ) -> Result<(), PlaceError> {
        let listed = self
            .git
            .run_bytes(cwd, &["ls-files", "-v", "-z"], git::QUICK)
            .await?;
        self.git
            .run_in_index(cwd, &["read-tree", head], git::QUICK, index)
            .await?;
        let skip_paths = skip_worktree_input(&listed);
        if !skip_paths.is_empty() {
            let args = ["update-index", "--skip-worktree", "-z", "--stdin"];
            self.git
                .run_in_index_with_input(cwd, &args, skip_paths, git::QUICK, index)
                .await?;
        }
        Ok(())
    }

    async fn prepare_locked_index(
        &self,
        folder: &Path,
        index_lock: IndexLock,
        tree: &str,
    ) -> Result<PreparedReplacement, PlaceError> {
        let updated = self.scratch_index();
        index_lock.copy_index_to(&updated).await?;
        self.git
            .run_in_index(
                folder,
                &["reset", "--quiet", tree, "--", "."],
                git::QUICK,
                &updated,
            )
            .await?;
        index_lock.prepare_replacement(&updated).await
    }

    async fn publish_commit(
        &self,
        folder: &Path,
        own: &Path,
        index_lock: IndexLock,
        staged: &Path,
        tree: &str,
        message: &str,
    ) -> Result<String, PlaceError> {
        let replacement = self.prepare_locked_index(folder, index_lock, tree).await?;
        let lock_path = replacement.lock_path().display().to_string();
        self.git
            .run_in_index(
                folder,
                &["commit", "--quiet", "--message", message],
                git::QUICK,
                staged,
            )
            .await?;
        let head = self
            .git
            .run(folder, &["rev-parse", "HEAD"], git::QUICK)
            .await;
        if let Err(source) = replacement.commit().await {
            return Err(PlaceError::IndexNotUpdatedAfterCommit {
                commit: head.unwrap_or_else(|_| "HEAD".to_owned()),
                path: own.display().to_string(),
                lock: lock_path,
                folder: folder.display().to_string(),
                source,
            });
        }
        Ok(head?)
    }

    async fn refuse_unmerged(&self, folder: &Path) -> Result<(), PlaceError> {
        let unmerged = self
            .git
            .run_bytes(
                folder,
                &["ls-files", "--unmerged", "-z", "--", "."],
                git::QUICK,
            )
            .await?;
        if !unmerged.is_empty() {
            return Err(PlaceError::UnresolvedConflicts);
        }
        Ok(())
    }

    async fn refuse_unless_staged(
        &self,
        folder: &Path,
        staged: &Path,
        has_merge: bool,
    ) -> Result<(), PlaceError> {
        let args = ["diff", "--cached", "--quiet"];
        match self
            .git
            .run_in_index(folder, &args, git::QUICK, staged)
            .await
        {
            Ok(_) if has_merge => Ok(()),
            Ok(_) => Err(PlaceError::NothingToCommit),
            Err(error) if error.exited_with(1) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    async fn refuse_while_edited(
        &self,
        store: &StoreThread,
        resolved_folder: &Path,
        top: &Path,
    ) -> Result<(), PlaceError> {
        let folders = store.call(|store| store.busy_folders()).await?;
        for other in &folders {
            if self.shares_files(resolved_folder, top, other).await? {
                return Err(PlaceError::BeingEdited);
            }
        }
        Ok(())
    }

    async fn shares_files(
        &self,
        folder: &Path,
        top: &Path,
        other: &str,
    ) -> Result<bool, PlaceError> {
        let other = resolved_or_given(Path::new(other)).await;
        if !(other.starts_with(folder) || folder.starts_with(&other)) {
            return Ok(false);
        }
        Ok(self
            .locate(&other)
            .await?
            .is_some_and(|found| found.top == top))
    }

    async fn commit_paths(&self, folder: &Path) -> Result<CommitPaths, PlaceError> {
        let args = [
            "rev-parse",
            "--path-format=absolute",
            "--show-toplevel",
            "--git-common-dir",
            "--git-path",
            "index",
            "--git-path",
            "MERGE_HEAD",
            "--git-path",
            "CHERRY_PICK_HEAD",
            "--git-path",
            "REVERT_HEAD",
        ];
        let shown = match self.git.run(folder, &args, git::QUICK).await {
            Ok(shown) => shown,
            Err(error) if error.exited_with(128) => {
                return Err(PlaceError::NotARepository(folder.display().to_string()));
            }
            Err(error) => return Err(error.into()),
        };
        let mut lines = shown.lines();
        let (
            Some(top),
            Some(shared),
            Some(index),
            Some(merge),
            Some(cherry_pick),
            Some(revert),
            None,
        ) = (
            lines.next(),
            lines.next(),
            lines.next(),
            lines.next(),
            lines.next(),
            lines.next(),
            lines.next(),
        )
        else {
            return Err(PlaceError::UnreadableGit {
                command: args.join(" "),
                output: shown,
            });
        };
        Ok(CommitPaths {
            top: resolved_from_git(top).await?,
            shared: resolved_from_git(shared).await?,
            index: PathBuf::from(index),
            pending: [
                (Underway::Merge, PathBuf::from(merge)),
                (Underway::CherryPick, PathBuf::from(cherry_pick)),
                (Underway::Revert, PathBuf::from(revert)),
            ],
        })
    }

    pub(crate) async fn pull_request(
        &self,
        thread: &ProviderThread,
        title: &str,
        body: &str,
    ) -> Result<String, PlaceError> {
        let folder = Path::new(&thread.folder);
        let repository = self
            .locate(folder)
            .await?
            .ok_or_else(|| PlaceError::NotARepository(folder.display().to_string()))?;
        let lock = self.lock_of(&repository.shared);
        let _one_at_a_time = lock.lock().await;
        let branch = self
            .branch_of(folder)
            .await?
            .ok_or_else(|| PlaceError::NoBranch(folder.display().to_string()))?;
        if self.default_branch(folder).await? == branch {
            return Err(PlaceError::OnDefaultBranch(branch));
        }
        let push = ["push", "--set-upstream", "origin", &branch];
        self.git.run(folder, &push, CHECKOUT).await?;
        let args = [
            "pr".to_owned(),
            "create".to_owned(),
            format!("--title={title}"),
            format!("--body={body}"),
            format!("--head={branch}"),
        ];
        let created = self.gh(folder, &args).await?;
        Ok(created.lines().last().unwrap_or_default().trim().to_owned())
    }

    async fn default_branch(&self, folder: &Path) -> Result<String, PlaceError> {
        let args = ["ls-remote", "--symref", "origin", "HEAD"];
        let listed = self.git.run(folder, &args, CHECKOUT).await?;
        listed
            .lines()
            .find_map(|line| {
                let branch = line
                    .strip_prefix("ref: refs/heads/")?
                    .strip_suffix("\tHEAD")?;
                Some(branch.to_owned())
            })
            .ok_or(PlaceError::NoDefaultBranch)
    }

    async fn gh(&self, folder: &Path, args: &[String]) -> Result<String, PlaceError> {
        let mut gh = Command::new(&self.gh);
        gh.current_dir(folder)
            .args(args)
            .env("GH_PROMPT_DISABLED", "1")
            .stdin(Stdio::null())
            .kill_on_drop(true);
        let output = match tokio::time::timeout(CHECKOUT, gh.output()).await {
            Err(_) => return Err(PlaceError::Gh("gh did not finish in time".to_owned())),
            Ok(Err(error)) => return Err(PlaceError::NoGh(error)),
            Ok(Ok(output)) => output,
        };
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
            return Err(PlaceError::Gh(stderr));
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }
}

async fn existing_underway(pending: &[(Underway, PathBuf)]) -> Result<Vec<Underway>, PlaceError> {
    let mut found = Vec::new();
    for (kind, path) in pending {
        if tokio::fs::try_exists(path)
            .await
            .map_err(|source| PlaceError::io(path, source))?
        {
            found.push(*kind);
        }
    }
    Ok(found)
}

async fn resolved_or_given(path: &Path) -> PathBuf {
    resolved(path).await.unwrap_or_else(|_| path.to_owned())
}

fn batches(pathspecs: &[String], max_chars: usize) -> Vec<&[String]> {
    let mut batches = Vec::new();
    let mut start = 0;
    let mut chars = 0;
    for (at, pathspec) in pathspecs.iter().enumerate() {
        if at > start && chars + pathspec.len() > max_chars {
            batches.push(&pathspecs[start..at]);
            start = at;
            chars = 0;
        }
        chars += pathspec.len() + 1;
    }
    if start < pathspecs.len() {
        batches.push(&pathspecs[start..]);
    }
    batches
}

fn skip_worktree_input(listed: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for entry in git::ls_files_entries(listed) {
        if matches!(entry.tag, b'S' | b's') {
            out.extend_from_slice(entry.path);
            out.push(0);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::io;

    use super::*;

    #[test]
    fn partial_commit_error_recommends_scoped_reset_after_lock_cleanup() {
        let error = PlaceError::IndexNotUpdatedAfterCommit {
            commit: "abc123".to_owned(),
            path: "/repo/.git/index".to_owned(),
            lock: "/repo/.git/index.lock".to_owned(),
            folder: "/repo/component".to_owned(),
            source: io::Error::new(io::ErrorKind::PermissionDenied, "busy"),
        };
        let message = error.to_string();

        assert!(message.contains("abc123"), "{message}");
        assert!(message.contains("/repo/.git/index.lock"), "{message}");
        assert!(
            message.contains("git -C \"/repo/component\" reset --mixed HEAD -- ."),
            "{message}"
        );
        assert!(
            !message.contains("`git reset`"),
            "must never advise a repository-wide git reset: {message}"
        );
    }

    #[test]
    fn pathspecs_split_into_batches_under_the_limit_and_keep_their_order() {
        let pathspecs: Vec<String> = (0..10).map(|index| format!("file-{index}")).collect();

        let split = batches(&pathspecs, 20);

        assert_eq!(split.concat(), pathspecs);
        assert!(split.len() > 1);
        assert!(
            split
                .iter()
                .all(|batch| batch.iter().map(|p| p.len() + 1).sum::<usize>() <= 21)
        );
        let long = vec!["x".repeat(50)];
        assert_eq!(batches(&long, 20), [&long[..]]);
        assert!(batches(&[], 20).is_empty());
    }

    #[test]
    fn skip_worktree_input_extracts_sparse_paths_with_or_without_stage_fields() {
        let staged =
            b"H 100644 111 0\ta.txt\0S 100644 222 0\tsparse/b.txt\0s 100644 333 0\tc.txt\0";
        assert_eq!(skip_worktree_input(staged), b"sparse/b.txt\0c.txt\0");
        let short = b"H a.txt\0S sparse/b.txt\0h assumed.txt\0";
        assert_eq!(skip_worktree_input(short), b"sparse/b.txt\0");
    }
}
