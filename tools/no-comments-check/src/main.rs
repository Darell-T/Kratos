use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use proc_macro2::{LineColumn, Span, TokenStream, TokenTree};

const SCANNED: [&str; 2] = ["crates", "tools"];
const VENDORED: &str = "kratos-command-safety";
const COMPLEXITY_GATE_EXEMPTION: &str = "// #lizard forgives";

fn main() -> ExitCode {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = Vec::new();
    for folder in SCANNED {
        rust_files(&root.join(folder), &mut files);
    }
    let found: Vec<String> = files
        .iter()
        .flat_map(|path| comments_in(&root, path))
        .collect();
    if found.is_empty() {
        println!("{} Rust files, no comments", files.len());
        return ExitCode::SUCCESS;
    }
    for line in &found {
        eprintln!("{line}");
    }
    eprintln!(
        "{} comments. Use a clearer name, simpler logic, or a test instead.",
        found.len()
    );
    ExitCode::FAILURE
}

fn rust_files(folder: &Path, files: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    for path in entries.flatten().map(|entry| entry.path()) {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        if path.is_dir() && name != "target" && name != VENDORED {
            rust_files(&path, files);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            files.push(path);
        }
    }
}

fn comments_in(root: &Path, path: &Path) -> Vec<String> {
    let shown = path
        .strip_prefix(root)
        .unwrap_or(path)
        .display()
        .to_string();
    let source = match fs::read_to_string(path) {
        Ok(source) => source,
        Err(error) => return vec![format!("{shown}: cannot read: {error}")],
    };
    let tokens = match source.parse::<TokenStream>() {
        Ok(tokens) => tokens,
        Err(error) => return vec![format!("{shown}: cannot tokenize: {error}")],
    };
    let lines = LineStarts::of(&source);
    let mut covered = Vec::new();
    collect_spans(tokens, &mut covered);
    let mut ranges: Vec<(usize, usize)> = covered.iter().map(|span| lines.range(*span)).collect();
    ranges.sort_unstable();
    comment_starts(&source, &ranges)
        .into_iter()
        .map(|offset| format!("{shown}:{}", lines.line_of(offset)))
        .collect()
}

fn collect_spans(tokens: TokenStream, spans: &mut Vec<Span>) {
    for token in tokens {
        match token {
            TokenTree::Group(group) => {
                spans.push(group.span_open());
                spans.push(group.span_close());
                collect_spans(group.stream(), spans);
            }
            other => spans.push(other.span()),
        }
    }
}

fn comment_starts(source: &str, ranges: &[(usize, usize)]) -> Vec<usize> {
    let mut starts = Vec::new();
    let mut cursor = 0;
    for &(start, end) in ranges {
        if start >= cursor {
            starts.extend(text_lines(source, cursor, start));
            if is_comment(&source[start..]) {
                starts.push(start);
            }
        }
        cursor = cursor.max(end);
    }
    starts.extend(text_lines(source, cursor, source.len()));
    starts.retain(|start| !is_complexity_gate_exemption(&source[*start..]));
    starts.dedup();
    starts
}

fn is_comment(text: &str) -> bool {
    text.starts_with("//") || text.starts_with("/*")
}

fn is_complexity_gate_exemption(text: &str) -> bool {
    text.lines().next().map(str::trim_end) == Some(COMPLEXITY_GATE_EXEMPTION)
}

fn text_lines(source: &str, from: usize, to: usize) -> Vec<usize> {
    let mut starts = Vec::new();
    let mut line_start = from;
    for line in source[from..to].split_inclusive('\n') {
        if let Some(indent) = line.find(|ch: char| !ch.is_whitespace()) {
            starts.push(line_start + indent);
        }
        line_start += line.len();
    }
    starts
}

struct LineStarts<'a> {
    source: &'a str,
    starts: Vec<usize>,
}

impl<'a> LineStarts<'a> {
    fn of(source: &'a str) -> Self {
        let starts = std::iter::once(0)
            .chain(source.match_indices('\n').map(|(index, _)| index + 1))
            .collect();
        Self { source, starts }
    }

    fn offset(&self, at: LineColumn) -> usize {
        let start = self.starts[at.line - 1];
        self.source[start..]
            .char_indices()
            .nth(at.column)
            .map_or(self.source.len(), |(index, _)| start + index)
    }

    fn range(&self, span: Span) -> (usize, usize) {
        (self.offset(span.start()), self.offset(span.end()))
    }

    fn line_of(&self, offset: usize) -> usize {
        self.starts.partition_point(|start| *start <= offset)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn comment_lines(source: &str) -> Vec<usize> {
        let tokens: TokenStream = source.parse().unwrap();
        let lines = LineStarts::of(source);
        let mut covered = Vec::new();
        collect_spans(tokens, &mut covered);
        let mut ranges: Vec<_> = covered.iter().map(|span| lines.range(*span)).collect();
        ranges.sort_unstable();
        comment_starts(source, &ranges)
            .into_iter()
            .map(|offset| lines.line_of(offset))
            .collect()
    }

    #[test]
    fn every_kind_of_comment_is_found_on_its_line() {
        let source = "//! crate doc\n/// item doc\nfn a() {\n    let b = 1; // trailing\n    /* block */\n}\n";
        assert_eq!(comment_lines(source), vec![1, 2, 4, 5]);
    }

    #[test]
    fn slashes_inside_strings_are_not_comments() {
        let source = "fn a() -> &'static str {\n    \"https://example.com // not a comment\"\n}\n";
        assert!(comment_lines(source).is_empty());
    }

    #[test]
    fn an_explanation_under_the_exemption_is_still_a_comment() {
        let source = "// #lizard forgives\n// one arm per variant\nfn a() {}\n";
        assert_eq!(comment_lines(source), vec![2]);
    }

    #[test]
    fn only_the_bare_complexity_gate_exemption_is_allowed() {
        let bare = "// #lizard forgives\nfn a() {}\n";
        let explained = "// #lizard forgives: one arm per variant\nfn a() {}\n";
        assert!(comment_lines(bare).is_empty());
        assert_eq!(comment_lines(explained), vec![1]);
    }
}
