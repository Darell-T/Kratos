//! Lists every struct in `crates/` with two or more fields of type `bool` or `Option<_>`, and fails
//! when one is missing from `allowed.txt`. Such fields often hold a state machine the types do not
//! model, where some combinations of values mean nothing. Clippy counts bools but not `Option`s.
//!
//! A struct that derives `Serialize` or `Deserialize` is skipped, because its fields mirror a JSON
//! shape someone else defined. `crates/kratos-command-safety` is skipped, because it is copied
//! unchanged from Codex.
//!
//! Each line of `allowed.txt` is `path::Struct: why the fields are independent`.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use syn::visit::Visit;
use syn::{Attribute, Fields, ItemStruct, Type};

const SKIPPED_CRATE: &str = "crates/kratos-command-safety";

fn main() -> ExitCode {
    let tool = Path::new(env!("CARGO_MANIFEST_DIR"));
    let root = tool.join("../..");
    match check(&root, &tool.join("allowed.txt")) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

fn check(root: &Path, allowlist: &Path) -> Result<(), String> {
    let found = loose_structs(root)?;
    let text = fs::read_to_string(allowlist)
        .map_err(|error| format!("cannot read {}: {error}", allowlist.display()))?;
    let allowed = parse_allowlist(&text)?;
    let missing: Vec<_> = found
        .iter()
        .filter(|name| !allowed.contains(*name))
        .collect();
    let stale: Vec<_> = allowed
        .iter()
        .filter(|name| !found.contains(*name))
        .collect();
    if missing.is_empty() && stale.is_empty() {
        println!(
            "{} structs with two or more bool or Option fields, each allowed with a reason",
            found.len()
        );
        return Ok(());
    }
    let mut report = String::new();
    for name in missing {
        report += &format!(
            "{name} has two or more bool or Option fields. Model them as one enum whose variants \
             own their data, or add it to tools/loose-state-check/allowed.txt with the reason the \
             fields are independent.\n"
        );
    }
    for name in stale {
        report += &format!(
            "{name} is in tools/loose-state-check/allowed.txt but no longer has two or more bool \
             or Option fields. Delete its line.\n"
        );
    }
    Err(report)
}

fn parse_allowlist(text: &str) -> Result<BTreeSet<String>, String> {
    let mut allowed = BTreeSet::new();
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        match line.split_once(": ") {
            Some((name, reason)) if !reason.trim().is_empty() => {
                allowed.insert(name.to_owned());
            }
            _ => return Err(format!("allowed.txt line has no reason: {line}")),
        }
    }
    Ok(allowed)
}

fn loose_structs(root: &Path) -> Result<BTreeSet<String>, String> {
    let mut files = Vec::new();
    rust_files(&root.join("crates"), &mut files)?;
    let mut finder = LooseStructFinder::default();
    for file in files {
        let relative = file.strip_prefix(root).unwrap_or(&file);
        let relative = relative.to_string_lossy().replace('\\', "/");
        if relative.starts_with(SKIPPED_CRATE) {
            continue;
        }
        let source = fs::read_to_string(&file)
            .map_err(|error| format!("cannot read {relative}: {error}"))?;
        let parsed = syn::parse_file(&source)
            .map_err(|error| format!("cannot parse {relative}: {error}"))?;
        finder.file = relative;
        finder.visit_file(&parsed);
    }
    Ok(finder.found)
}

fn rust_files(dir: &Path, files: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries =
        fs::read_dir(dir).map_err(|error| format!("cannot list {}: {error}", dir.display()))?;
    for entry in entries {
        let path = entry.map_err(|error| error.to_string())?.path();
        if path.is_dir() && path.file_name().is_some_and(|name| name != "target") {
            rust_files(&path, files)?;
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            files.push(path);
        }
    }
    Ok(())
}

#[derive(Default)]
struct LooseStructFinder {
    file: String,
    found: BTreeSet<String>,
}

impl<'ast> Visit<'ast> for LooseStructFinder {
    fn visit_item_struct(&mut self, item: &'ast ItemStruct) {
        if loose_field_count(&item.fields) >= 2 && !mirrors_json(&item.attrs) {
            self.found.insert(format!("{}::{}", self.file, item.ident));
        }
    }
}

fn loose_field_count(fields: &Fields) -> usize {
    fields
        .iter()
        .filter(|field| is_bool_or_option(&field.ty))
        .count()
}

fn is_bool_or_option(ty: &Type) -> bool {
    let Type::Path(path) = ty else {
        return false;
    };
    path.qself.is_none()
        && path
            .path
            .segments
            .last()
            .is_some_and(|segment| segment.ident == "bool" || segment.ident == "Option")
}

fn mirrors_json(attrs: &[Attribute]) -> bool {
    let mut serde = false;
    for attr in attrs.iter().filter(|attr| attr.path().is_ident("derive")) {
        let _ = attr.parse_nested_meta(|derived| {
            let name = derived
                .path
                .segments
                .last()
                .map(|segment| segment.ident.to_string());
            serde |= matches!(name.as_deref(), Some("Serialize" | "Deserialize"));
            Ok(())
        });
    }
    serde
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loose_names(source: &str) -> Vec<String> {
        let mut finder = LooseStructFinder {
            file: "f.rs".to_owned(),
            ..LooseStructFinder::default()
        };
        finder.visit_file(&syn::parse_file(source).expect("the test source parses"));
        finder.found.into_iter().collect()
    }

    #[test]
    fn lists_structs_with_two_bool_or_option_fields_unless_they_mirror_json() {
        let source = r"
            struct Running { turn: Option<u32>, stopping: bool }
            struct Tuple(std::option::Option<u8>, bool);
            struct OneOption { turn: Option<u32>, count: u32 }
            #[derive(Debug, serde::Deserialize)]
            struct Wire { a: Option<u8>, b: bool }
            mod inner { struct Nested { a: bool, b: bool } }
        ";
        assert_eq!(
            loose_names(source),
            ["f.rs::Nested", "f.rs::Running", "f.rs::Tuple"]
        );
    }

    #[test]
    fn an_allowlist_line_needs_a_reason() {
        let allowed = parse_allowlist("# note\n\nf.rs::Running: the two are unrelated\n");
        assert_eq!(allowed, Ok(BTreeSet::from(["f.rs::Running".to_owned()])));
        assert!(parse_allowlist("f.rs::Running:\n").is_err());
        assert!(parse_allowlist("f.rs::Running\n").is_err());
    }
}
