use std::{fs, ops::Range, path::Path};

use gpui::SharedString;

use crate::tree;

const MOST_FILES: usize = 20_000;
const MOST_NAMES: usize = 50;
const MOST_LINES: usize = 200;
const LARGEST_FILE: u64 = 1024 * 1024;
const LONGEST_LINE: usize = 200;

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Results {
    pub(crate) files: Vec<SharedString>,
    pub(crate) lines: Vec<Hit>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Hit {
    pub(crate) path: SharedString,
    pub(crate) line: u32,
    pub(crate) text: SharedString,
    pub(crate) range: Range<usize>,
}

pub(crate) fn search(root: &Path, query: &str) -> Results {
    let query = query.trim();
    if query.is_empty() {
        return Results::default();
    }
    let needle = query.to_lowercase();
    let mut results = Results::default();
    for path in walk(root).into_iter().take(MOST_FILES) {
        if results.files.len() < MOST_NAMES && path.to_lowercase().contains(&needle) {
            results.files.push(path.clone().into());
        }
        if results.lines.len() < MOST_LINES {
            search_file(root, &path, &needle, &mut results.lines);
        }
    }
    results
}

pub(crate) fn walk(root: &Path) -> Vec<String> {
    let mut files = Vec::new();
    let mut folders = vec![String::new()];
    while let Some(folder) = folders.pop() {
        let mut inner = Vec::new();
        for (name, is_folder) in tree::entries(&root.join(&folder)) {
            let path = if folder.is_empty() {
                name
            } else {
                format!("{folder}/{name}")
            };
            if is_folder {
                inner.push(path);
            } else {
                files.push(path);
            }
        }
        folders.extend(inner.into_iter().rev());
        if files.len() >= MOST_FILES {
            break;
        }
    }
    files
}

fn search_file(root: &Path, path: &str, needle: &str, hits: &mut Vec<Hit>) {
    let full = root.join(path);
    if fs::metadata(&full).map_or(true, |meta| meta.len() > LARGEST_FILE) {
        return;
    }
    let Ok(text) = fs::read_to_string(&full) else {
        return;
    };
    for (index, line) in text.lines().enumerate() {
        if hits.len() >= MOST_LINES {
            return;
        }
        if let Some(found) = find(line, needle) {
            let (text, range) = around(line, found);
            hits.push(Hit {
                path: path.to_owned().into(),
                line: index as u32 + 1,
                text: text.into(),
                range,
            });
        }
    }
}

fn find(line: &str, needle: &str) -> Option<Range<usize>> {
    line.char_indices()
        .find_map(|(start, _)| match_at(line, start, needle).map(|end| start..end))
}

fn match_at(line: &str, start: usize, needle: &str) -> Option<usize> {
    let mut wanted = needle.chars().peekable();
    for (offset, char) in line[start..].char_indices() {
        for lower in char.to_lowercase() {
            if wanted.next() != Some(lower) {
                return None;
            }
        }
        if wanted.peek().is_none() {
            return Some(start + offset + char.len_utf8());
        }
    }
    None
}

fn around(line: &str, found: Range<usize>) -> (String, Range<usize>) {
    let trimmed = line.trim_start();
    let cut = line.len() - trimmed.len();
    let found = found.start.saturating_sub(cut)..found.end.saturating_sub(cut);
    let start = floor(trimmed, found.start.saturating_sub(LONGEST_LINE / 2));
    let end = floor(trimmed, (start + LONGEST_LINE).min(trimmed.len()));
    let end = end.max(floor(trimmed, found.end.min(trimmed.len())));
    let text = trimmed[start..end].to_owned();
    let range = found.start - start..(found.end - start).min(text.len());
    (text, range)
}

fn floor(text: &str, index: usize) -> usize {
    (0..=index.min(text.len()))
        .rev()
        .find(|&at| text.is_char_boundary(at))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn project(name: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("kratos-search-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for (file, text) in [
            (
                "src/sidebar.rs",
                "fn card() -> Div {\n    div().w(px(WIDTH))\n}\n",
            ),
            ("src/shell.rs", "use crate::sidebar;\n"),
            ("README.md", "The Sidebar holds threads.\n"),
            ("target/debug/sidebar.rs", "fn card() {}\n"),
        ] {
            let path = root.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        root
    }

    #[test]
    fn the_walk_lists_a_folders_files_before_the_files_in_its_folders() {
        let root = project("walk");
        fs::create_dir_all(root.join("docs")).unwrap();
        fs::write(root.join("docs/guide.md"), "Read me.\n").unwrap();
        assert_eq!(
            walk(&root),
            [
                "README.md",
                "docs/guide.md",
                "src/shell.rs",
                "src/sidebar.rs"
            ]
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn names_match_without_regard_to_case_and_tool_output_is_skipped() {
        let root = project("names");
        let results = search(&root, "SIDEBAR");
        assert_eq!(results.files, ["src/sidebar.rs"]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn code_lines_are_found_with_where_the_match_is() {
        let root = project("lines");
        let results = search(&root, "sidebar");
        let found: Vec<(&str, u32, &str)> = results
            .lines
            .iter()
            .map(|hit| (hit.path.as_ref(), hit.line, &hit.text[hit.range.clone()]))
            .collect();
        assert_eq!(
            found,
            [("README.md", 1, "Sidebar"), ("src/shell.rs", 1, "sidebar")]
        );
        assert_eq!(results.lines[1].text, "use crate::sidebar;");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn leading_space_is_dropped_and_the_match_follows() {
        let (text, range) = around("    div().w(px(WIDTH))", 15..20);
        assert_eq!(text, "div().w(px(WIDTH))");
        assert_eq!(&text[range], "WIDTH");
    }

    #[test]
    fn an_empty_query_finds_nothing() {
        assert_eq!(search(Path::new("."), "  "), Results::default());
    }
}
