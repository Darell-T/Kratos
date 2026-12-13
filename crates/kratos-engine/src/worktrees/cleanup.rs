use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use kratos_protocol::{Cleanup, LeftFiles, Ownership, Place, Timestamp, WorktreeId};
use kratos_store::{KratosWorktree, Removal, RemovalEnd, StoreError, WorktreeClaim};
use serde::{Deserialize, Serialize};

use super::git;
use super::{
    PlaceError, TRASH_FOLDER, WORKTREES_FOLDER, Worktrees, ignore_everything_in,
    is_same_checkout_at, is_same_checkout_dir, resolved,
};
use crate::store_thread::StoreThread;

const TRASH_RETENTION: Duration = Duration::from_hours(7 * 24);
const TRASH_SLOT_LEN: usize = WORKTREES_FOLDER.len() - TRASH_FOLDER.len() + 1;
const TRASH_GIT_SENTINEL: &str = "gitdir: .kratos-archived-worktree\n";
const GITLINK_MODE: &[u8] = b"160000";

enum KeepCheck {
    Clean,
    Dirty(Vec<String>),
    HasSubmodule,
}

enum OnDiskWorktree {
    OwnedCheckout {
        admin: PathBuf,
    },
    ForeignWorktree {
        our_admin: Option<PathBuf>,
    },
    Orphaned {
        our_admin: Option<PathBuf>,
        admins: Vec<PathBuf>,
    },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TrashedWorktree {
    worktree_id: String,
    original_path: String,
    branch: Option<String>,
    trashed_at: Timestamp,
}

struct TrashSlot {
    dir: PathBuf,
    meta: PathBuf,
}

impl Worktrees {
    pub(crate) async fn clean_up(
        &self,
        store: &StoreThread,
        place: &Place,
        files: LeftFiles,
    ) -> Result<Cleanup, StoreError> {
        match place {
            Place::Worktree(worktree) if worktree.ownership == Ownership::CreatedByKratos => {
                let id = worktree.id.clone();
                match store.call(move |store| store.kratos_worktree(&id)).await? {
                    Some(recorded) => self.remove_worktree(store, &recorded, files).await,
                    None => Ok(Cleanup::Removed),
                }
            }
            Place::Worktree(_) | Place::ProjectFolder => Ok(Cleanup::NotOwned),
        }
    }

    pub(crate) async fn clean_up_unused(&self, store: &StoreThread, id: WorktreeId) {
        let Ok(Some(recorded)) = store.call(move |store| store.kratos_worktree(&id)).await else {
            return;
        };
        let _ = self
            .remove_worktree(store, &recorded, LeftFiles::Discard)
            .await;
    }

    pub async fn sweep(&self, store: &StoreThread, unfinished: Vec<KratosWorktree>) {
        for worktree in unfinished {
            let path = &worktree.path;
            match self
                .remove_worktree(store, &worktree, LeftFiles::Keep)
                .await
            {
                Ok(Cleanup::Removed | Cleanup::InUse | Cleanup::NotOwned) => {}
                Ok(Cleanup::Kept { files }) => {
                    println!(
                        "Kept the worktree {path}, which holds {} files",
                        files.len()
                    );
                }
                Ok(Cleanup::UnsavedCommit { commit }) => {
                    println!("Kept the worktree {path}, whose HEAD {commit} is on no branch");
                }
                Ok(Cleanup::Blocked { error }) => eprintln!("{error}"),
                Err(error) => eprintln!("cannot finish removing the worktree {path}: {error}"),
            }
        }
        self.empty_expired_trash(store).await;
    }

    async fn remove_worktree(
        &self,
        store: &StoreThread,
        recorded: &KratosWorktree,
        files: LeftFiles,
    ) -> Result<Cleanup, StoreError> {
        let _removing = self.lock_removal(&recorded.id).await;
        let begin = recorded.id.clone();
        let (repository, claim) = match store.call(move |store| store.begin_removal(&begin)).await?
        {
            Removal::InUse => return Ok(Cleanup::InUse),
            Removal::Done => return Ok(Cleanup::Removed),
            Removal::Started { repository, claim } => (repository, claim),
        };
        let cleanup = if holds_a_thread(store, Path::new(&recorded.path)).await? {
            Cleanup::InUse
        } else {
            self.remove(Path::new(&repository), recorded, claim, files)
                .await
                .unwrap_or_else(|error| Cleanup::Blocked {
                    error: error.to_string(),
                })
        };
        let Some(end) = removal_end(&cleanup) else {
            return Ok(cleanup);
        };
        let id = recorded.id.clone();
        store.call(move |store| store.end_removal(&id, end)).await?;
        Ok(cleanup)
    }

    async fn remove(
        &self,
        repository: &Path,
        recorded: &KratosWorktree,
        claim: WorktreeClaim,
        files: LeftFiles,
    ) -> Result<Cleanup, PlaceError> {
        let _one_at_a_time = self.lock_repo(repository).await;
        let folder = Path::new(recorded.path.as_str());
        match self
            .inspect_on_disk(repository, folder, recorded, claim)
            .await?
        {
            OnDiskWorktree::OwnedCheckout { admin } => {
                self.remove_owned_checkout(folder, &admin, recorded, files)
                    .await
            }
            OnDiskWorktree::ForeignWorktree { our_admin } => {
                remove_optional_tree(our_admin.as_deref()).await?;
                Ok(Cleanup::NotOwned)
            }
            OnDiskWorktree::Orphaned { our_admin, admins } => match claim {
                WorktreeClaim::Unclaimed => remove_leftover(folder, &admins).await,
                WorktreeClaim::ClaimedByThread => {
                    remove_empty_dir(folder).await?;
                    remove_optional_tree(our_admin.as_deref()).await?;
                    Ok(Cleanup::Removed)
                }
            },
        }
    }

    async fn inspect_on_disk(
        &self,
        repository: &Path,
        folder: &Path,
        recorded: &KratosWorktree,
        claim: WorktreeClaim,
    ) -> Result<OnDiskWorktree, PlaceError> {
        let admins = git_admin_folders_for(repository, folder).await?;
        let our_admin = first_matching_admin(&admins, recorded).await;
        if let Some(admin) = &our_admin
            && is_same_checkout_at(folder, recorded).await
        {
            return Ok(OnDiskWorktree::OwnedCheckout {
                admin: admin.clone(),
            });
        }
        let is_unclaimed_repo_checkout = claim == WorktreeClaim::Unclaimed && !admins.is_empty();
        let is_foreign = !is_unclaimed_repo_checkout
            && self
                .locate(folder)
                .await?
                .is_some_and(|worktree| worktree.top == folder);
        Ok(if is_foreign {
            OnDiskWorktree::ForeignWorktree { our_admin }
        } else {
            OnDiskWorktree::Orphaned { our_admin, admins }
        })
    }

    pub(super) async fn remove_reservation_leftover(
        &self,
        repository: &Path,
        folder: &Path,
    ) -> Result<Cleanup, PlaceError> {
        let admins = git_admin_folders_for(repository, folder).await?;
        if admins.is_empty()
            && self
                .locate(folder)
                .await?
                .is_some_and(|worktree| worktree.top == folder)
        {
            return Ok(Cleanup::NotOwned);
        }
        remove_leftover(folder, &admins).await
    }

    async fn remove_owned_checkout(
        &self,
        folder: &Path,
        admin: &Path,
        recorded: &KratosWorktree,
        files: LeftFiles,
    ) -> Result<Cleanup, PlaceError> {
        let branch = self.branch_of(folder).await?;
        if branch.is_none()
            && let Some(commit) = self.unreachable_head(folder).await?
        {
            return Ok(Cleanup::UnsavedCommit { commit });
        }
        if files == LeftFiles::Keep
            && let Some(blocked_or_kept) = self.keep_guard(folder, recorded).await?
        {
            return Ok(blocked_or_kept);
        }
        move_to_trash(folder, admin, recorded, branch, files).await
    }

    async fn keep_guard(
        &self,
        folder: &Path,
        recorded: &KratosWorktree,
    ) -> Result<Option<Cleanup>, PlaceError> {
        match self.check_clean_for_keep(folder).await? {
            KeepCheck::Clean => Ok(None),
            KeepCheck::Dirty(files) => Ok(Some(Cleanup::Kept { files })),
            KeepCheck::HasSubmodule => Err(PlaceError::SubmodulesPresent {
                path: recorded.path.clone(),
            }),
        }
    }

    async fn check_clean_for_keep(&self, folder: &Path) -> Result<KeepCheck, PlaceError> {
        let status = [
            "status",
            "--porcelain",
            "--ignored",
            "--untracked-files=normal",
            "--ignore-submodules=none",
        ];
        let status = self.git.run(folder, &status, git::QUICK).await?;
        let left: Vec<String> = status.lines().map(str::to_owned).collect();
        if !left.is_empty() {
            return Ok(KeepCheck::Dirty(left));
        }
        let listed = self
            .git
            .run_bytes(folder, &["ls-files", "-v", "-s", "-z"], git::QUICK)
            .await?;
        if has_initialized_submodule(folder, &listed).await {
            return Ok(KeepCheck::HasSubmodule);
        }
        Ok(KeepCheck::Clean)
    }

    async fn unreachable_head(&self, folder: &Path) -> Result<Option<String>, PlaceError> {
        let holders = [
            "for-each-ref",
            "--count=1",
            "--contains=HEAD",
            "--format=%(refname)",
        ];
        if !self.git.run(folder, &holders, git::QUICK).await?.is_empty() {
            return Ok(None);
        }
        let commit = self
            .git
            .run(folder, &["rev-parse", "HEAD"], git::QUICK)
            .await?;
        Ok(Some(commit))
    }

    async fn empty_expired_trash(&self, store: &StoreThread) {
        let Ok(workspaces) = store.call(|store| store.list_workspaces()).await else {
            return;
        };
        let mut seen = HashSet::new();
        for workspace in workspaces {
            let Ok(root) = resolved(Path::new(&workspace.path)).await else {
                continue;
            };
            let trash_dir = root.join(TRASH_FOLDER);
            if resolved(&trash_dir).await.ok().as_deref() != Some(trash_dir.as_path())
                || !seen.insert(trash_dir.clone())
            {
                continue;
            }
            let shared = self
                .locate(&root)
                .await
                .ok()
                .flatten()
                .map(|repo| repo.shared);
            let _one_at_a_time = match &shared {
                Some(path) => Some(self.lock_repo(path).await),
                None => None,
            };
            empty_expired_in(&trash_dir).await;
        }
    }
}

fn removal_end(cleanup: &Cleanup) -> Option<RemovalEnd> {
    match cleanup {
        Cleanup::Removed | Cleanup::NotOwned => Some(RemovalEnd::Removed),
        Cleanup::InUse | Cleanup::Kept { .. } | Cleanup::UnsavedCommit { .. } => {
            Some(RemovalEnd::Kept)
        }
        Cleanup::Blocked { .. } => None,
    }
}

async fn first_matching_admin(admins: &[PathBuf], recorded: &KratosWorktree) -> Option<PathBuf> {
    for admin in admins {
        if is_same_checkout_dir(admin, recorded).await {
            return Some(admin.clone());
        }
    }
    None
}

async fn remove_optional_tree(path: Option<&Path>) -> Result<(), PlaceError> {
    match path {
        Some(path) => remove_tree(path).await,
        None => Ok(()),
    }
}

async fn remove_leftover(folder: &Path, admins: &[PathBuf]) -> Result<Cleanup, PlaceError> {
    remove_tree(folder).await?;
    for admin in admins {
        remove_tree(admin).await?;
    }
    Ok(Cleanup::Removed)
}

async fn remove_empty_dir(folder: &Path) -> Result<(), PlaceError> {
    match tokio::fs::remove_dir(folder).await {
        Err(source) if source.kind() != io::ErrorKind::NotFound => Err(PlaceError::CannotRemove {
            path: folder.display().to_string(),
            source,
        }),
        _ => Ok(()),
    }
}

async fn move_to_trash(
    folder: &Path,
    admin: &Path,
    recorded: &KratosWorktree,
    branch: Option<String>,
    files: LeftFiles,
) -> Result<Cleanup, PlaceError> {
    let trash_dir = trash_root(folder)?;
    ignore_everything_in(&trash_dir).await?;
    let slot = pick_free_trash_slot(&trash_dir, recorded).await?;
    let renamed = rename_into_trash(folder, &slot.dir, recorded).await?;
    if renamed {
        write_trash_meta(&slot.meta, recorded, branch).await?;
    }
    remove_tree(admin).await?;
    if renamed {
        finalize_trash_slot(&slot, files).await?;
    }
    Ok(Cleanup::Removed)
}

async fn finalize_trash_slot(slot: &TrashSlot, files: LeftFiles) -> Result<(), PlaceError> {
    if files == LeftFiles::Discard {
        expire_trash_slot(slot).await;
        return Ok(());
    }
    let git_file = slot.dir.join(".git");
    tokio::fs::write(&git_file, TRASH_GIT_SENTINEL)
        .await
        .map_err(|source| PlaceError::io(&git_file, source))
}

async fn rename_into_trash(
    folder: &Path,
    dest: &Path,
    recorded: &KratosWorktree,
) -> Result<bool, PlaceError> {
    match tokio::fs::rename(folder, dest).await {
        Ok(()) => Ok(true),
        Err(source) if source.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(source) => Err(PlaceError::CannotRemove {
            path: recorded.path.clone(),
            source,
        }),
    }
}

async fn empty_expired_in(trash_dir: &Path) {
    let Some(cutoff) = SystemTime::now().checked_sub(TRASH_RETENTION) else {
        return;
    };
    let Ok(mut entries) = tokio::fs::read_dir(trash_dir).await else {
        return;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        if let Some(slot) = expired_trash_slot(trash_dir, &entry, cutoff).await {
            expire_trash_slot(&slot).await;
        }
    }
}

async fn expired_trash_slot(
    trash_dir: &Path,
    entry: &tokio::fs::DirEntry,
    cutoff: SystemTime,
) -> Option<TrashSlot> {
    if !entry.file_type().await.is_ok_and(|kind| kind.is_file()) {
        return None;
    }
    let meta = entry.path();
    let stem = meta
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_suffix(".json"))?;
    if !is_valid_trash_slot(stem) {
        return None;
    }
    let dir = trash_dir.join(stem);
    let bytes = tokio::fs::read(&meta).await.ok()?;
    let parsed: TrashedWorktree = serde_json::from_slice(&bytes).ok()?;
    (parsed.trashed_at.instant() <= cutoff).then_some(TrashSlot { dir, meta })
}

async fn expire_trash_slot(slot: &TrashSlot) {
    match tokio::fs::symlink_metadata(&slot.dir).await {
        Ok(meta) if !meta.file_type().is_symlink() && meta.is_dir() => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let _ = tokio::fs::remove_file(&slot.meta).await;
            return;
        }
        _ => return,
    }
    if remove_tree(&slot.dir).await.is_ok() {
        let _ = tokio::fs::remove_file(&slot.meta).await;
    }
}

fn is_valid_trash_slot(stem: &str) -> bool {
    stem.len() == TRASH_SLOT_LEN
        && stem
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
}

async fn git_admin_folders_for(
    repository: &Path,
    folder: &Path,
) -> Result<Vec<PathBuf>, PlaceError> {
    let records = repository.join("worktrees");
    let io_err = |source| PlaceError::io(&records, source);
    let mut entries = match tokio::fs::read_dir(&records).await {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries.map_err(io_err)?,
    };
    let expected = folder.join(".git");
    let mut admins = Vec::new();
    while let Some(entry) = entries.next_entry().await.map_err(io_err)? {
        let record = entry.path();
        let Ok(gitdir) = tokio::fs::read_to_string(record.join("gitdir")).await else {
            continue;
        };
        if record.join(gitdir.trim_end_matches(['\r', '\n'])) == expected {
            admins.push(record);
        }
    }
    Ok(admins)
}

fn trash_root(folder: &Path) -> Result<PathBuf, PlaceError> {
    folder
        .parent()
        .filter(|parent| {
            parent.file_name().and_then(|name| name.to_str()) == Some(WORKTREES_FOLDER)
        })
        .and_then(Path::parent)
        .map(|repo_root| repo_root.join(TRASH_FOLDER))
        .ok_or_else(|| PlaceError::CannotRemove {
            path: folder.display().to_string(),
            source: io::Error::new(
                io::ErrorKind::InvalidInput,
                "worktree is outside .kratos-worktrees",
            ),
        })
}

fn slot_candidates(id: &WorktreeId) -> Vec<String> {
    let mut alnum: String = id
        .as_str()
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|ch| ch.to_ascii_lowercase())
        .collect();
    alnum.extend(std::iter::repeat_n(
        '0',
        TRASH_SLOT_LEN.saturating_sub(alnum.len()),
    ));
    alnum
        .as_bytes()
        .as_chunks::<TRASH_SLOT_LEN>()
        .0
        .iter()
        .map(|chunk| String::from_utf8_lossy(chunk).into_owned())
        .collect()
}

async fn is_absent(path: &Path) -> bool {
    matches!(
        tokio::fs::symlink_metadata(path).await,
        Err(error) if error.kind() == io::ErrorKind::NotFound
    )
}

async fn pick_free_trash_slot(
    trash_dir: &Path,
    recorded: &KratosWorktree,
) -> Result<TrashSlot, PlaceError> {
    for slot in slot_candidates(&recorded.id) {
        let dir = trash_dir.join(&slot);
        let meta = trash_dir.join(format!("{slot}.json"));
        if is_absent(&dir).await && is_absent(&meta).await {
            return Ok(TrashSlot { dir, meta });
        }
    }
    Err(PlaceError::CannotRemove {
        path: recorded.path.clone(),
        source: io::Error::new(io::ErrorKind::AlreadyExists, "no free trash slot"),
    })
}

async fn write_trash_meta(
    meta_path: &Path,
    recorded: &KratosWorktree,
    branch: Option<String>,
) -> Result<(), PlaceError> {
    let trashed_at =
        Timestamp::now().map_err(|error| PlaceError::io(meta_path, io::Error::other(error)))?;
    let payload = TrashedWorktree {
        worktree_id: recorded.id.as_str().to_owned(),
        original_path: recorded.path.clone(),
        branch,
        trashed_at,
    };
    let bytes = serde_json::to_vec_pretty(&payload).expect("trash metadata serializes");
    tokio::fs::write(meta_path, bytes)
        .await
        .map_err(|source| PlaceError::io(meta_path, source))
}

async fn remove_tree(path: &Path) -> Result<(), PlaceError> {
    match tokio::fs::remove_dir_all(path).await {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(PlaceError::CannotRemove {
            path: path.display().to_string(),
            source: error,
        }),
        _ => Ok(()),
    }
}

async fn has_initialized_submodule(folder: &Path, listed: &[u8]) -> bool {
    for entry in git::ls_files_entries(listed) {
        if entry.mode != Some(GITLINK_MODE) {
            continue;
        }
        let Some(dir) = git::file_in(folder, entry.path) else {
            return true;
        };
        if let Ok(mut entries) = tokio::fs::read_dir(&dir).await
            && entries.next_entry().await.ok().flatten().is_some()
        {
            return true;
        }
    }
    false
}

async fn holds_a_thread(store: &StoreThread, worktree: &Path) -> Result<bool, StoreError> {
    let folders = store.call(|store| store.folders_in_use()).await?;
    for folder in folders {
        if resolved(Path::new(&folder))
            .await
            .is_ok_and(|folder| folder.starts_with(worktree))
        {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trash_slot_is_never_longer_than_a_one_char_worktree_path() {
        let folder = Path::new("/repo/.kratos-worktrees/w");
        let id = WorktreeId::new("fb5c58e7-bd79-4078-88e7-be4ccff40ceb".to_owned());
        let slot = trash_root(folder).unwrap().join(&slot_candidates(&id)[0]);
        assert!(
            slot.to_string_lossy().len() <= folder.to_string_lossy().len(),
            "{} > {}",
            slot.display(),
            folder.display()
        );
    }

    #[test]
    fn trash_slot_validator_rejects_path_traversal_and_non_slot_names() {
        assert!(is_valid_trash_slot("fb5c5"));
        for bad in [
            "..", ".", "../a", "ab/cd", "ABCDE", "fb5c", "fb5c56", ".....",
        ] {
            assert!(!is_valid_trash_slot(bad), "accepted {bad}");
        }
    }

    #[tokio::test]
    async fn empty_expired_in_ignores_dotdot_json_traversal_payload() {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("repo");
        let trash = repo.join(TRASH_FOLDER);
        std::fs::create_dir_all(&trash).unwrap();
        std::fs::write(repo.join("keep.txt"), "repo file\n").unwrap();
        let payload = serde_json::json!({
            "worktreeId": "00000000-0000-0000-0000-000000000000",
            "originalPath": repo.join(WORKTREES_FOLDER).join("w"),
            "branch": "w",
            "trashedAt": "2020-01-01T00:00:00.000Z"
        })
        .to_string();
        std::fs::write(trash.join("...json"), &payload).unwrap();
        std::fs::write(trash.join("..json"), &payload).unwrap();

        empty_expired_in(&trash).await;

        assert_eq!(
            std::fs::read_to_string(repo.join("keep.txt")).unwrap(),
            "repo file\n"
        );
    }
}
