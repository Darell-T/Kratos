mod cleanup;
mod git;
mod index_lock;
mod list;
mod work;

use std::collections::HashMap;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};

use kratos_protocol::{Ownership, Place, PlaceRequest, WorktreeId};
use kratos_store::{Checkout, KratosWorktree, NewPlace, StoreError, WorktreeReservation};

use crate::store_thread::StoreThread;
use git::{CHECKOUT, Git};

pub(crate) use git::GitError;

pub const WORKTREES_FOLDER: &str = ".kratos-worktrees";

pub const TRASH_FOLDER: &str = ".kratos-trash";

const LOCK_REASON: &str =
    "Kratos works in this worktree. Archive its thread in Kratos to remove it.";

pub fn lock_reason(id: &WorktreeId) -> String {
    format!("{LOCK_REASON} (id: {id})")
}

const MAX_NAME_TRIES: u32 = 100;

const MAX_NAME_CHARS: usize = 40;

pub struct Worktrees {
    git: Git,
    gh: OsString,
    scratch: PathBuf,
    repositories: Mutex<HashMap<PathBuf, Weak<tokio::sync::Mutex<()>>>>,
    removals: Mutex<HashMap<WorktreeId, Weak<tokio::sync::Mutex<()>>>>,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum PlaceError {
    #[error("{0} is not an existing folder.")]
    NotAFolder(String),
    #[error(
        "{0} is not in a git repository, so it has no worktrees. Start the thread in the project \
         folder instead."
    )]
    NotARepository(String),
    #[error(
        "Worktrees need the project folder to be the top folder of its git repository, {top}, \
         but the project is {project}."
    )]
    ProjectNotAtTop { project: String, top: String },
    #[error(
        "The repository has no commits yet, so a new worktree has nothing to start from. Make a \
         first commit, then try again."
    )]
    NoCommits,
    #[error("{0} is not a git worktree.")]
    NotAWorktree(String),
    #[error("{path} is inside the worktree {top}. Name the worktree's top folder.")]
    InsideWorktree { path: String, top: String },
    #[error("{0} is a worktree of a different repository than the project.")]
    OtherRepository(String),
    #[error("{0} is the project folder. Start the thread in the project folder instead.")]
    IsProjectFolder(String),
    #[error("Every branch name from {0} to {0}-{MAX_NAME_TRIES} is taken. Rename the thread.")]
    NoFreeName(String),
    #[error(
        "{0} is a link to another folder, so Kratos will not make worktrees through it. Remove the \
         link, or start the thread in the project folder."
    )]
    LinkedFolder(String),
    #[error("Kratos cannot read what git answered to `git {command}`: {output}")]
    UnreadableGit { command: String, output: String },
    #[error("Nothing changed since the last commit, so there is nothing to commit.")]
    NothingToCommit,
    #[error(
        "A thread that works in this folder is running a turn. Commit once the turn ends, or stop \
         it first."
    )]
    BeingEdited,
    #[error(
        "A {0} in this repository waits to be committed, and a commit of only this folder would \
         end it without the rest of its changes. Finish the {0} in git, or commit from a thread \
         in the repository's top folder."
    )]
    PartialCommitDuring(work::Underway),
    #[error(
        "This folder has unresolved merge conflicts. Resolve them in git and mark them resolved, \
         then commit again."
    )]
    UnresolvedConflicts,
    #[error("Another git command or program is using the index at {0}. Commit again once it ends.")]
    IndexInUse(String),
    #[error(
        "Kratos made commit {commit}, but could not update the index at {path}: {source}. Close \
         any program holding the index, remove {lock} if it remains, then run \
         `git -C \"{folder}\" reset --mixed HEAD -- .` to sync this folder's index without \
         dropping staged changes elsewhere."
    )]
    IndexNotUpdatedAfterCommit {
        commit: String,
        path: String,
        lock: String,
        folder: String,
        #[source]
        source: io::Error,
    },
    #[error("{0} has no branch checked out. Check out a branch to open a pull request from it.")]
    NoBranch(String),
    #[error(
        "{0} is the repository's default branch, so a pull request from it would push the work \
         straight onto the branch it is meant to be reviewed against. Start the thread in a new \
         worktree, then open the pull request from there."
    )]
    OnDefaultBranch(String),
    #[error(
        "origin has no default branch yet, so a pull request has no branch to be reviewed \
         against. Push the repository's main branch to origin, then open the pull request."
    )]
    NoDefaultBranch,
    #[error(
        "Kratos could not run gh. Install the GitHub CLI and sign in with `gh auth login`. ({0})"
    )]
    NoGh(#[source] io::Error),
    #[error("gh could not open the pull request: {0}")]
    Gh(String),
    #[error(
        "{0} is no longer the worktree this thread worked in. Kratos removed it, it was unlocked \
         in git, or another checkout took its place. Start a new thread to work there."
    )]
    NotItsWorktree(String),
    #[error(
        "The worktree at {path} holds a git submodule, which removing it would delete. Archive \
         again discarding files to remove it."
    )]
    SubmodulesPresent { path: String },
    #[error("Kratos cannot use the path {0}, because it is not valid Unicode.")]
    NotUnicode(String),
    #[error(transparent)]
    Git(#[from] GitError),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(
        "Kratos could not remove {path}: {source}. Close any program working in it, then archive \
         the thread again."
    )]
    CannotRemove {
        path: String,
        #[source]
        source: io::Error,
    },
    #[error("Kratos could not prepare {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: io::Error,
    },
}

impl PlaceError {
    pub(super) fn io(path: impl AsRef<Path>, source: io::Error) -> PlaceError {
        PlaceError::Io {
            path: path.as_ref().display().to_string(),
            source,
        }
    }
}

struct Repository {
    top: PathBuf,
    shared: PathBuf,
}

impl Worktrees {
    pub fn open(kratos_home: &Path, gh: OsString) -> io::Result<Worktrees> {
        let hooks_off = kratos_home.join("git-hooks-off");
        let scratch = kratos_home.join("git-scratch");
        std::fs::create_dir_all(&hooks_off)?;
        std::fs::create_dir_all(&scratch)?;
        Ok(Worktrees {
            git: Git::new(hooks_off),
            gh,
            scratch,
            repositories: Mutex::default(),
            removals: Mutex::default(),
        })
    }

    pub(crate) async fn prepare(
        &self,
        store: &StoreThread,
        project: &Path,
        request: &PlaceRequest,
        title: &str,
    ) -> Result<NewPlace, PlaceError> {
        match request {
            PlaceRequest::ProjectFolder => {
                let folder = resolved(project)
                    .await
                    .map_err(|_| PlaceError::NotAFolder(project.display().to_string()))?;
                Ok(NewPlace::ProjectFolder {
                    folder: text(&folder)?,
                })
            }
            PlaceRequest::ExistingWorktree { path } => self
                .borrow(store, project, Path::new(path.as_str()))
                .await
                .map(NewPlace::Borrowed),
            PlaceRequest::NewWorktree => self.create(store, project, title).await,
        }
    }

    async fn borrow(
        &self,
        store: &StoreThread,
        project: &Path,
        path: &Path,
    ) -> Result<Checkout, PlaceError> {
        let repository = self.repository_of(project).await?;
        let worktree = self.worktree_at(path).await?;
        if worktree.shared != repository.shared {
            return Err(PlaceError::OtherRepository(
                worktree.top.display().to_string(),
            ));
        }
        if worktree.top == repository.top {
            return Err(PlaceError::IsProjectFolder(
                worktree.top.display().to_string(),
            ));
        }
        let path = text(&worktree.top)?;
        close_if_replaced(store, &path).await?;
        Ok(Checkout {
            branch: self.branch_of(&worktree.top).await?,
            path,
            repository: text(&repository.shared)?,
        })
    }

    async fn worktree_at(&self, path: &Path) -> Result<Repository, PlaceError> {
        self.top_at(path, PlaceError::NotAWorktree, |path, top| {
            PlaceError::InsideWorktree { path, top }
        })
        .await
    }

    async fn create(
        &self,
        store: &StoreThread,
        project: &Path,
        title: &str,
    ) -> Result<NewPlace, PlaceError> {
        let repository = self.repository_of(project).await?;
        let _one_at_a_time = self.lock_repo(&repository.shared).await;
        let base = self.head_commit(&repository.top).await?;
        let folder = repository.top.join(WORKTREES_FOLDER);
        ignore_everything_in(&folder).await?;
        let stem = branch_stem(title);
        for name in candidate_names(&stem) {
            let path = folder.join(&name);
            if let Some(id) = self.make(store, &repository, &path, &name, &base).await? {
                return Ok(NewPlace::Created(id));
            }
        }
        Err(PlaceError::NoFreeName(stem))
    }

    async fn head_commit(&self, top: &Path) -> Result<String, PlaceError> {
        let args = ["rev-parse", "--verify", "--quiet", "HEAD^{commit}"];
        self.git.run(top, &args, git::QUICK).await.map_err(|error| {
            if error.exited_with(1) {
                PlaceError::NoCommits
            } else {
                PlaceError::Git(error)
            }
        })
    }

    async fn make(
        &self,
        store: &StoreThread,
        repository: &Repository,
        path: &Path,
        name: &str,
        base: &str,
    ) -> Result<Option<WorktreeId>, PlaceError> {
        if tokio::fs::symlink_metadata(path).await.is_ok() {
            return Ok(None);
        }
        let reservation = WorktreeReservation {
            path: text(path)?,
            repository: text(&repository.shared)?,
            branch: name.to_owned(),
        };
        let recorded = base.to_owned();
        let id = match store
            .call(move |store| store.reserve_worktree(&reservation, &recorded))
            .await
        {
            Err(StoreError::WorktreeTaken(_)) => return Ok(None),
            reserved => reserved?,
        };
        let made = self.finish_make(repository, path, name, base, &id).await;
        if matches!(made, Ok(None)) || tokio::fs::symlink_metadata(path).await.is_err() {
            store
                .call(move |store| store.release_reservation(&id))
                .await?;
        }
        made
    }

    async fn finish_make(
        &self,
        repository: &Repository,
        path: &Path,
        name: &str,
        base: &str,
        id: &WorktreeId,
    ) -> Result<Option<WorktreeId>, PlaceError> {
        if !self.check_out(&repository.top, path, name, base).await? {
            return Ok(None);
        }
        if let Err(error) = lock_as_kratos_worktree(path, id).await {
            self.undo_check_out(repository, path, name).await;
            return Err(error);
        }
        Ok(Some(id.clone()))
    }

    async fn undo_check_out(&self, repository: &Repository, path: &Path, name: &str) {
        if self
            .remove_reservation_leftover(&repository.shared, path)
            .await
            .is_ok()
        {
            let delete = ["branch", "-D", "--", name];
            let _ = self.git.run(&repository.top, &delete, git::QUICK).await;
        }
    }

    async fn check_out(
        &self,
        top: &Path,
        path: &Path,
        name: &str,
        base: &str,
    ) -> Result<bool, PlaceError> {
        if let Err(error) = self
            .git
            .run(top, &["branch", "--", name, base], git::QUICK)
            .await
        {
            let reference = format!("refs/heads/{name}");
            let args = [
                "for-each-ref",
                "--count=1",
                "--format=%(refname)",
                &reference,
            ];
            let found = self.git.run(top, &args, git::QUICK).await?;
            return if found.is_empty() {
                Err(error.into())
            } else {
                Ok(false)
            };
        }
        let path_text = text(path)?;
        let added = self
            .git
            .run(top, &["worktree", "add", "--", &path_text, name], CHECKOUT)
            .await;
        if let Err(error) = added {
            let _ = self
                .git
                .run(top, &["branch", "-D", "--", name], git::QUICK)
                .await;
            return Err(error.into());
        }
        Ok(true)
    }

    async fn repository_of(&self, project: &Path) -> Result<Repository, PlaceError> {
        self.top_at(project, PlaceError::NotARepository, |project, top| {
            PlaceError::ProjectNotAtTop { project, top }
        })
        .await
    }

    async fn top_at(
        &self,
        path: &Path,
        not_found: fn(String) -> PlaceError,
        not_top: fn(String, String) -> PlaceError,
    ) -> Result<Repository, PlaceError> {
        let shown = path.display().to_string();
        let path = resolved(path)
            .await
            .map_err(|_| PlaceError::NotAFolder(shown.clone()))?;
        let found = self
            .locate(&path)
            .await?
            .ok_or_else(|| not_found(shown.clone()))?;
        if found.top != path {
            return Err(not_top(shown, found.top.display().to_string()));
        }
        Ok(found)
    }

    pub(super) async fn rev_parse_lines(
        &self,
        folder: &Path,
        extra_args: &[&str],
    ) -> Result<Option<Vec<String>>, PlaceError> {
        let mut args = Vec::with_capacity(2 + extra_args.len());
        args.extend(["rev-parse", "--path-format=absolute"]);
        args.extend_from_slice(extra_args);
        let shown = match self.git.run(folder, &args, git::QUICK).await {
            Ok(shown) => shown,
            Err(error) if error.exited_with(128) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        Ok(Some(shown.lines().map(str::to_owned).collect()))
    }

    async fn locate(&self, folder: &Path) -> Result<Option<Repository>, PlaceError> {
        let args = ["--show-toplevel", "--git-common-dir"];
        let Some(lines) = self.rev_parse_lines(folder, &args).await? else {
            return Ok(None);
        };
        let [top, shared] = lines.as_slice() else {
            return Err(PlaceError::UnreadableGit {
                command: ["rev-parse", "--path-format=absolute", args[0], args[1]].join(" "),
                output: lines.join("\n"),
            });
        };
        Ok(Some(Repository {
            top: resolved_from_git(top).await?,
            shared: resolved_from_git(shared).await?,
        }))
    }

    async fn branch_of(&self, worktree: &Path) -> Result<Option<String>, PlaceError> {
        let args = ["symbolic-ref", "--short", "--quiet", "HEAD"];
        match self.git.run(worktree, &args, git::QUICK).await {
            Ok(branch) => Ok(Some(branch)),
            Err(error) if error.exited_with(1) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    pub(super) async fn lock_repo(&self, repository: &Path) -> LockGuard<'_, PathBuf> {
        lock_weak_entry(&self.repositories, repository.to_owned()).await
    }

    pub(super) async fn lock_removal(&self, id: &WorktreeId) -> LockGuard<'_, WorktreeId> {
        lock_weak_entry(&self.removals, id.clone()).await
    }
}

async fn lock_weak_entry<K: Eq + std::hash::Hash + Clone>(
    map: &Mutex<HashMap<K, Weak<tokio::sync::Mutex<()>>>>,
    key: K,
) -> LockGuard<'_, K> {
    let lock = {
        let mut entries = map.lock().expect("lock poisoned");
        match entries.get(&key).and_then(Weak::upgrade) {
            Some(lock) => lock,
            None => {
                let lock = Arc::new(tokio::sync::Mutex::new(()));
                entries.insert(key.clone(), Arc::downgrade(&lock));
                lock
            }
        }
    };
    let guard = lock.lock_owned().await;
    LockGuard {
        _guard: guard,
        map,
        key,
    }
}

pub(super) struct LockGuard<'a, K: Eq + std::hash::Hash> {
    _guard: tokio::sync::OwnedMutexGuard<()>,
    map: &'a Mutex<HashMap<K, Weak<tokio::sync::Mutex<()>>>>,
    key: K,
}

impl<K: Eq + std::hash::Hash> Drop for LockGuard<'_, K> {
    fn drop(&mut self) {
        let mut entries = self.map.lock().expect("lock poisoned");
        if entries
            .get(&self.key)
            .is_some_and(|weak| weak.strong_count() == 0)
        {
            entries.remove(&self.key);
        }
    }
}

pub(super) async fn git_dir_of(folder: &Path) -> Option<PathBuf> {
    let named = tokio::fs::read_to_string(folder.join(".git")).await.ok()?;
    let git_dir = named.trim().strip_prefix("gitdir:")?.trim();
    Some(folder.join(git_dir))
}

async fn lock_as_kratos_worktree(path: &Path, id: &WorktreeId) -> Result<(), PlaceError> {
    let git_dir = git_dir_of(path)
        .await
        .ok_or_else(|| PlaceError::NotAWorktree(path.display().to_string()))?;
    tokio::fs::write(git_dir.join("locked"), lock_reason(id))
        .await
        .map_err(|source| PlaceError::io(path, source))
}

pub(crate) async fn check_still_there(
    store: &StoreThread,
    place: &Place,
) -> Result<(), PlaceError> {
    let Place::Worktree(worktree) = place else {
        return Ok(());
    };
    if worktree.ownership == Ownership::Borrowed {
        return Ok(());
    }
    let id = worktree.id.clone();
    match store.call(move |store| store.kratos_worktree(&id)).await? {
        Some(recorded) if is_same_checkout(&recorded).await => Ok(()),
        _ => Err(PlaceError::NotItsWorktree(worktree.path.clone())),
    }
}

async fn close_if_replaced(store: &StoreThread, path: &str) -> Result<(), StoreError> {
    let ours = store.call(|store| store.kratos_worktrees()).await?;
    let Some(recorded) = ours.into_iter().find(|ours| ours.path == path) else {
        return Ok(());
    };
    if !is_same_checkout(&recorded).await {
        store
            .call(move |store| store.close_replaced_worktree(&recorded.id))
            .await?;
    }
    Ok(())
}

pub(super) async fn is_same_checkout(worktree: &KratosWorktree) -> bool {
    is_same_checkout_at(Path::new(&worktree.path), worktree).await
}

pub(super) async fn is_same_checkout_at(folder: &Path, worktree: &KratosWorktree) -> bool {
    let Some(git_dir) = git_dir_of(folder).await else {
        return false;
    };
    is_same_checkout_dir(&git_dir, worktree).await
}

pub(super) async fn is_same_checkout_dir(git_dir: &Path, worktree: &KratosWorktree) -> bool {
    tokio::fs::read_to_string(git_dir.join("locked"))
        .await
        .is_ok_and(|reason| reason.trim_end() == lock_reason(&worktree.id))
}

pub(super) async fn ignore_everything_in(folder: &Path) -> Result<(), PlaceError> {
    let io_error = |source| PlaceError::io(folder, source);
    if tokio::fs::symlink_metadata(folder).await.is_ok() {
        if resolved(folder).await.ok().as_deref() != Some(folder) {
            return Err(PlaceError::LinkedFolder(folder.display().to_string()));
        }
    } else {
        tokio::fs::create_dir(folder).await.map_err(io_error)?;
    }
    let ignore = folder.join(".gitignore");
    if tokio::fs::symlink_metadata(&ignore).await.is_err() {
        tokio::fs::write(&ignore, "*\n").await.map_err(io_error)?;
    }
    Ok(())
}

fn branch_stem(title: &str) -> String {
    let mut stem = String::new();
    for character in title.chars() {
        if character.is_ascii_alphanumeric() {
            stem.push(character.to_ascii_lowercase());
        } else if !stem.is_empty() && !stem.ends_with('-') {
            stem.push('-');
        }
        if stem.len() == MAX_NAME_CHARS {
            break;
        }
    }
    let stem = stem.trim_end_matches('-');
    if stem.is_empty() {
        "thread".to_owned()
    } else {
        stem.to_owned()
    }
}

fn candidate_names(stem: &str) -> impl Iterator<Item = String> {
    std::iter::once(stem.to_owned())
        .chain((2..=MAX_NAME_TRIES).map(move |suffix| format!("{stem}-{suffix}")))
}

async fn resolved(path: &Path) -> io::Result<PathBuf> {
    let path = tokio::fs::canonicalize(path).await?;
    if !tokio::fs::metadata(&path).await?.is_dir() {
        return Err(io::Error::new(io::ErrorKind::NotADirectory, "not a folder"));
    }
    Ok(without_verbatim_prefix(path))
}

pub(super) async fn resolved_from_git(path: &str) -> Result<PathBuf, PlaceError> {
    resolved(Path::new(path))
        .await
        .map_err(|source| PlaceError::io(path, source))
}

fn without_verbatim_prefix(path: PathBuf) -> PathBuf {
    const DRIVE_COLON: u8 = 0x3a;
    let Some(text) = path.to_str() else {
        return path;
    };
    match text.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&DRIVE_COLON) => PathBuf::from(rest),
        _ => path,
    }
}

fn text(path: &Path) -> Result<String, PlaceError> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| PlaceError::NotUnicode(path.display().to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_becomes_a_short_lowercase_branch_name() {
        assert_eq!(branch_stem("Fix the login bug!"), "fix-the-login-bug");
        assert_eq!(branch_stem("  --Ünïcode only--  "), "n-code-only");
        assert_eq!(branch_stem("日本語"), "thread");
        let long = branch_stem(&"word ".repeat(20));
        assert!(
            long.len() <= MAX_NAME_CHARS && !long.ends_with('-'),
            "{long}"
        );
    }
}
