use std::collections::HashMap;
use std::path::{Path, PathBuf};

use kratos_protocol::{Ownership, ProjectWorktree};
use kratos_store::{KratosWorktree, WorktreeState};

use super::{PlaceError, Worktrees, git, is_same_checkout, resolved, text};
use crate::store_thread::StoreThread;

impl Worktrees {
    pub(crate) async fn list(
        &self,
        store: &StoreThread,
        project: &Path,
    ) -> Result<Vec<ProjectWorktree>, PlaceError> {
        let repository = self.repository_of(project).await?;
        let args = ["worktree", "list", "--porcelain", "-z"];
        let listed = self.git.run(&repository.top, &args, git::QUICK).await?;
        let ours: HashMap<String, KratosWorktree> = store
            .call(|store| store.kratos_worktrees())
            .await?
            .into_iter()
            .map(|worktree| (worktree.path.clone(), worktree))
            .collect();
        let mut worktrees = Vec::new();
        for (path, branch) in entries(&listed) {
            let Some(path) = external_worktree_path(&path, &repository.top).await? else {
                continue;
            };
            let ownership = match ours.get(&path) {
                Some(recorded) => listed_ownership(recorded).await,
                None => Some(Ownership::Borrowed),
            };
            if let Some(ownership) = ownership {
                worktrees.push(ProjectWorktree {
                    ownership,
                    path,
                    branch,
                });
            }
        }
        Ok(worktrees)
    }
}

async fn external_worktree_path(
    path: &Path,
    repo_top: &Path,
) -> Result<Option<String>, PlaceError> {
    let Ok(resolved_path) = resolved(path).await else {
        return Ok(None);
    };
    if resolved_path == repo_top {
        return Ok(None);
    }
    text(&resolved_path).map(Some)
}

async fn listed_ownership(recorded: &KratosWorktree) -> Option<Ownership> {
    match recorded.state {
        WorktreeState::Creating => None,
        WorktreeState::Ready | WorktreeState::Removing if !is_same_checkout(recorded).await => {
            Some(Ownership::Borrowed)
        }
        WorktreeState::Ready => Some(Ownership::CreatedByKratos),
        WorktreeState::Removing | WorktreeState::Removed => None,
    }
}

fn entries(listed: &str) -> Vec<(PathBuf, Option<String>)> {
    let mut entries = Vec::new();
    let mut current: Option<(PathBuf, Option<String>)> = None;
    for field in listed.split('\0') {
        if let Some(path) = field.strip_prefix("worktree ") {
            current = Some((PathBuf::from(path), None));
        } else if let Some(branch) = field.strip_prefix("branch refs/heads/") {
            if let Some((_, current_branch)) = &mut current {
                *current_branch = Some(branch.to_owned());
            }
        } else if field == "bare" || field.starts_with("prunable") {
            current = None;
        } else if field.is_empty() {
            entries.extend(current.take());
        }
    }
    entries.extend(current);
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_worktree_git_lists_gives_its_folder_and_branch() {
        let listed = "worktree C:/repo\0HEAD 1111\0branch refs/heads/main\0\0\
                      worktree C:/repo/feature\0HEAD 2222\0branch refs/heads/feature/login\0\0\
                      worktree C:/detached\0HEAD 3333\0detached\0\0\
                      worktree C:/gone\0HEAD 4444\0branch refs/heads/gone\0prunable gitdir file points to non-existent location\0\0";

        assert_eq!(
            entries(listed),
            [
                (PathBuf::from("C:/repo"), Some("main".to_owned())),
                (
                    PathBuf::from("C:/repo/feature"),
                    Some("feature/login".to_owned())
                ),
                (PathBuf::from("C:/detached"), None),
            ]
        );
    }

    #[test]
    fn a_bare_repository_is_not_a_worktree() {
        let listed = "worktree C:/repo.git\0bare\0\0worktree C:/work\0HEAD 1111\0detached\0\0";

        assert_eq!(entries(listed), [(PathBuf::from("C:/work"), None)]);
    }
}
