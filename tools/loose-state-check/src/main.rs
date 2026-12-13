use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use syn::visit::Visit;
use syn::{Attribute, Fields, ItemEnum, ItemStruct, Type};

const SKIPPED_CRATES: [&str; 1] = ["crates/kratos-command-safety"];
const SCANNED: [&str; 2] = ["crates", "tools"];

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
            "{} structs or enum variants with two or more bool, AtomicBool, or Option fields, each allowed with a reason",
            found.len()
        );
        return Ok(());
    }
    let mut report = String::new();
    for name in missing {
        report += &format!(
            "{name} has two or more bool, AtomicBool, or Option fields. Model them as one enum whose variants \
             own their data, or add it to tools/loose-state-check/allowed.txt with the reason the \
             fields are independent.\n"
        );
    }
    for name in stale {
        report += &format!(
            "{name} is in tools/loose-state-check/allowed.txt but no longer has two or more bool, \
             AtomicBool, or Option fields. Delete its line.\n"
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
                if reason.to_ascii_lowercase().contains("not independent") {
                    return Err(format!("allowed.txt entry admits coupling: {line}"));
                }
                allowed.insert(name.to_owned());
            }
            _ => return Err(format!("allowed.txt line has no reason: {line}")),
        }
    }
    Ok(allowed)
}

fn loose_structs(root: &Path) -> Result<BTreeSet<String>, String> {
    let mut files = Vec::new();
    for folder in SCANNED {
        rust_files(&root.join(folder), &mut files)?;
    }
    let mut finder = LooseStateFinder::default();
    for file in files {
        let relative = file.strip_prefix(root).unwrap_or(&file);
        let relative = relative.to_string_lossy().replace('\\', "/");
        if SKIPPED_CRATES
            .iter()
            .any(|skipped| relative.starts_with(skipped))
        {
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
struct LooseStateFinder {
    file: String,
    found: BTreeSet<String>,
}

impl<'ast> Visit<'ast> for LooseStateFinder {
    fn visit_item_struct(&mut self, item: &'ast ItemStruct) {
        if loose_field_count(&item.fields) >= 2 && !mirrors_json(&item.attrs) {
            self.found.insert(format!("{}::{}", self.file, item.ident));
        }
    }

    fn visit_item_enum(&mut self, item: &'ast ItemEnum) {
        if mirrors_json(&item.attrs) {
            return;
        }
        for variant in &item.variants {
            if loose_field_count(&variant.fields) >= 2 {
                self.found
                    .insert(format!("{}::{}::{}", self.file, item.ident, variant.ident));
            }
        }
    }
}

fn loose_field_count(fields: &Fields) -> usize {
    fields
        .iter()
        .filter(|field| is_loose_field(&field.ty))
        .count()
}

fn is_loose_field(ty: &Type) -> bool {
    let Type::Path(path) = ty else {
        return false;
    };
    path.qself.is_none()
        && path.path.segments.last().is_some_and(|segment| {
            segment.ident == "bool" || segment.ident == "Option" || segment.ident == "AtomicBool"
        })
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
            serde |= matches!(name.as_deref(), Some("Deserialize"));
            Ok(())
        });
    }
    serde
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loose_names(source: &str) -> Vec<String> {
        let mut finder = LooseStateFinder {
            file: "f.rs".to_owned(),
            ..LooseStateFinder::default()
        };
        finder.visit_file(&syn::parse_file(source).expect("the test source parses"));
        finder.found.into_iter().collect()
    }

    #[test]
    fn lists_structs_and_enums_with_two_loose_fields_unless_deserializing() {
        let source = r"
            struct Running { turn: Option<u32>, stopping: bool }
            struct Tuple(std::option::Option<u8>, bool);
            struct Atomic { a: std::sync::atomic::AtomicBool, b: bool }
            #[derive(serde::Serialize)]
            struct WriteOnly { a: Option<u8>, b: bool }
            enum Mode { One(bool), Coupled { x: bool, y: Option<u8> } }
            struct OneOption { turn: Option<u32>, count: u32 }
            #[derive(Debug, serde::Deserialize)]
            struct Wire { a: Option<u8>, b: bool }
            mod inner { struct Nested { a: bool, b: bool } }
        ";
        assert_eq!(
            loose_names(source),
            [
                "f.rs::Atomic",
                "f.rs::Mode::Coupled",
                "f.rs::Nested",
                "f.rs::Running",
                "f.rs::Tuple",
                "f.rs::WriteOnly",
            ]
        );
    }

    #[test]
    fn an_allowlist_line_needs_an_independent_reason() {
        let allowed = parse_allowlist("# note\n\nf.rs::Running: the two are unrelated\n");
        assert_eq!(allowed, Ok(BTreeSet::from(["f.rs::Running".to_owned()])));
        assert!(parse_allowlist("f.rs::Running:\n").is_err());
        assert!(parse_allowlist("f.rs::Running\n").is_err());
        assert!(parse_allowlist("f.rs::Running: not independent yet\n").is_err());
        assert!(parse_allowlist("f.rs::Running: NOT INDEPENDENT\n").is_err());
    }
}
