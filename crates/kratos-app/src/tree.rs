//! The project's files as a tree: folders first, then files, each sorted by name, with build output, dependencies and
//! hidden files left out. Only open folders are read, so a large project costs no more than what is shown.

use std::{collections::BTreeSet, fs, path::PathBuf};

use gpui::SharedString;

/// Folders that hold what tools make, not what people write.
const SKIPPED: &[&str] = &["target", "node_modules"];

pub(crate) struct FileTree {
    root: PathBuf,
    /// The open folders, as paths from the root with `/` between parts.
    open: BTreeSet<String>,
}

/// One line of the tree as it shows.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Row {
    /// The path from the root, with `/` between parts.
    pub(crate) path: SharedString,
    pub(crate) name: SharedString,
    pub(crate) depth: usize,
    pub(crate) folder: bool,
    pub(crate) open: bool,
}

impl FileTree {
    pub(crate) fn new(root: PathBuf) -> Self {
        Self {
            root,
            open: BTreeSet::new(),
        }
    }

    /// Opens a closed folder and closes an open one.
    pub(crate) fn toggle(&mut self, folder: &str) {
        if !self.open.remove(folder) {
            self.open.insert(folder.to_owned());
        }
    }

    /// Opens every folder above `file`, so it shows.
    pub(crate) fn reveal(&mut self, file: &str) {
        let mut parts: Vec<&str> = file.split('/').collect();
        parts.pop();
        for end in 1..=parts.len() {
            self.open.insert(parts[..end].join("/"));
        }
    }

    pub(crate) fn rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        self.walk("", 0, &mut rows);
        rows
    }

    fn walk(&self, folder: &str, depth: usize, rows: &mut Vec<Row>) {
        for (name, is_folder) in entries(&self.root.join(folder)) {
            let path = if folder.is_empty() {
                name.clone()
            } else {
                format!("{folder}/{name}")
            };
            let open = is_folder && self.open.contains(&path);
            rows.push(Row {
                path: path.clone().into(),
                name: name.into(),
                depth,
                folder: is_folder,
                open,
            });
            if open {
                self.walk(&path, depth + 1, rows);
            }
        }
    }
}

/// A folder's entries worth showing, folders first, each group sorted by name without regard to case.
pub(crate) fn entries(dir: &std::path::Path) -> Vec<(String, bool)> {
    let mut entries: Vec<(String, bool)> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let is_folder = entry.file_type().ok()?.is_dir();
            let skip = name.starts_with('.') || (is_folder && SKIPPED.contains(&name.as_str()));
            (!skip).then_some((name, is_folder))
        })
        .collect();
    entries.sort_by_key(|(name, is_folder)| (!is_folder, name.to_lowercase()));
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A small project in a fresh temporary folder.
    fn project(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("kratos-tree-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for file in [
            "src/main.rs",
            "src/ui/panel.rs",
            "Cargo.toml",
            "README.md",
            ".git/HEAD",
            "target/debug/app",
        ] {
            let path = root.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "").unwrap();
        }
        root
    }

    fn shown(tree: &FileTree) -> Vec<String> {
        tree.rows()
            .iter()
            .map(|row| format!("{}{}", "  ".repeat(row.depth), row.name))
            .collect()
    }

    #[test]
    fn folders_come_first_and_tool_output_is_left_out() {
        let root = project("order");
        let tree = FileTree::new(root.clone());
        assert_eq!(shown(&tree), ["src", "Cargo.toml", "README.md"]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn opening_a_folder_shows_what_is_in_it() {
        let root = project("toggle");
        let mut tree = FileTree::new(root.clone());
        tree.toggle("src");
        assert_eq!(
            shown(&tree),
            ["src", "  ui", "  main.rs", "Cargo.toml", "README.md"]
        );
        tree.toggle("src");
        assert_eq!(shown(&tree), ["src", "Cargo.toml", "README.md"]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn revealing_a_file_opens_the_folders_above_it() {
        let root = project("reveal");
        let mut tree = FileTree::new(root.clone());
        tree.reveal("src/ui/panel.rs");
        assert_eq!(
            shown(&tree),
            [
                "src",
                "  ui",
                "    panel.rs",
                "  main.rs",
                "Cargo.toml",
                "README.md"
            ]
        );
        fs::remove_dir_all(root).unwrap();
    }
}
