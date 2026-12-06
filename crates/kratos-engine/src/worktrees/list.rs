//! The worktrees of a project's repository, which a new thread may work in.

use std::path::{Path, PathBuf};

use kratos_protocol::{Ownership, ProjectWorktree};
use kratos_store::{KratosWorktree, WorktreeState};

use super::{PlaceError, Worktrees, git, is_same_checkout, resolved, text};
use crate::store_thread::StoreThread;

impl Worktrees {
    /// Every worktree of the repository whose top folder is `project`, other than the project
    /// folder itself. A worktree whose folder is gone is left out, since no thread can work there,
    /// and so is one Kratos is making or removing.
    pub(crate) async fn list(
        &self,
        store: &StoreThread,
        project: &Path,
    ) -> Result<Vec<ProjectWorktree>, PlaceError> {
        let repository = self.repository_of(project).await?;
        let args = ["worktree", "list", "--porcelain", "-z"];
        let listed = self.git.run(&repository.top, &args, git::QUICK).await?;
        let ours = store.call(|store| store.kratos_worktrees()).await?;
        let mut worktrees = Vec::new();
        for (path, branch) in entries(&listed) {
            let Ok(path) = resolved(&path).await else {
                continue;
            };
            if path == repository.top {
                continue;
            }
            let path = text(&path)?;
            let ownership = match ours.iter().find(|ours| ours.path == path) {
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

/// Whose the checkout at `recorded`'s path is, or `None` while no thread may start in it because
/// Kratos is making or removing its own worktree there. Another checkout standing at the path of a
/// worktree Kratos made is borrowed.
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

/// The folder and branch of each worktree in `git worktree list --porcelain -z` output, leaving
/// out a bare repository and a worktree git marks prunable, whose folder is gone. Each field ends
/// with a NUL, and an empty field ends a worktree.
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
