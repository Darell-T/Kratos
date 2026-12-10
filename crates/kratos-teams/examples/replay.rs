use std::fs;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::ExitCode;

use kratos_teams::decisions::allowed_decisions;
use kratos_teams::facts::StoredFact;
use kratos_teams::fold::fold;
use kratos_teams::next_step::{Step, next_step};
use kratos_teams::prompts::{Platform, PromptContext, Session, message};
use kratos_teams::view::TaskView;
use serde_json::{Value, json};

#[path = "../tests/teams/observe.rs"]
mod observe;
#[path = "../tests/teams/typescript.rs"]
mod typescript;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let short = args.iter().any(|arg| arg == "--short");
    let rest: Vec<&str> = args
        .iter()
        .map(String::as_str)
        .filter(|arg| *arg != "--short")
        .collect();
    let outcome = match rest.as_slice() {
        [] => replay_every_reference(),
        ["--typescript", path] => replay_typescript(Path::new(path), short).map(|diffs| diffs == 0),
        [path] if !path.starts_with("--") => replay_facts(Path::new(path), short).map(|()| true),
        _ => Err(
            "usage: replay [--short] [--typescript <reference.json> | <facts.jsonl>]".to_owned(),
        ),
    };
    match outcome {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::from(2)
        }
    }
}

fn next_and_message(view: &TaskView) -> (Value, Value) {
    let step = next_step(view);
    let text = match &step {
        Step::Run { run } => {
            let context = PromptContext {
                session: Session::Fresh,
                diff_stat: "",
                platform: Platform::Unix,
            };
            json!(message(view, run, &context))
        }
        _ => Value::Null,
    };
    (serde_json::to_value(&step).unwrap_or(Value::Null), text)
}

fn print(line: &Value) {
    println!("{line}");
}

fn replay_facts(path: &Path, short: bool) -> Result<(), String> {
    let file = fs::File::open(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let mut view: Option<TaskView> = None;
    for (index, line) in BufReader::new(file).lines().enumerate() {
        let line = line.map_err(|error| error.to_string())?;
        if line.trim().is_empty() {
            continue;
        }
        let at = index + 1;
        let stored: StoredFact =
            serde_json::from_str(&line).map_err(|error| format!("line {at}: {error}"))?;
        let kind =
            serde_json::to_value(&stored.fact).map_or(Value::Null, |fact| fact["kind"].clone());
        let seq = stored.seq;
        let result = match view.take() {
            None => fold(&[stored]),
            Some(earlier) => earlier.apply(stored),
        };
        let current = result.map_err(|error| format!("line {at}: {error}"))?;
        let (step, text) = next_and_message(&current);
        let mut printed = json!({
            "seq": seq,
            "kind": kind,
            "observed": observe::observe(&current),
            "next_step": step,
            "message": text,
            "allowed": allowed_decisions(&current),
            "outside_scope": current.outside_scope(),
        });
        if !short {
            printed["view"] = serde_json::to_value(&current).map_err(|error| error.to_string())?;
        }
        print(&printed);
        view = Some(current);
    }
    Ok(())
}

fn differing_facts(log: &typescript::Reference) -> Result<(usize, usize), String> {
    let (folded, _) = typescript::fold_reference(log)?;
    let differing = log.differing_facts(&folded).len();
    let unexpected = folded
        .iter()
        .filter(|ours| ours.observed != log.expected_rust(ours.fact))
        .count();
    Ok((differing, unexpected))
}

fn replay_typescript(path: &Path, short: bool) -> Result<usize, String> {
    let log = typescript::read_reference(path)?;
    let (folded, _) = typescript::fold_reference(&log)?;
    let mut differing = 0;
    for (ours, theirs) in folded.iter().zip(&log.expected) {
        let equal = &ours.observed == theirs;
        let expected_rust = log.expected_rust(ours.fact);
        let expected = ours.observed == expected_rust;
        differing += usize::from(!expected);
        let (step, text) = next_and_message(&ours.view);
        let mut printed = json!({
            "log": log.name,
            "fact": ours.fact,
            "kind": ours.kind,
            "equal": equal,
            "rust": ours.observed,
            "typescript": theirs,
            "expected_rust": expected_rust,
            "intentional_difference": !equal && expected,
            "next_step": step,
            "message": text,
        });
        if !short {
            printed["view"] =
                serde_json::to_value(&ours.view).map_err(|error| error.to_string())?;
        }
        print(&printed);
    }
    Ok(differing)
}

fn replay_every_reference() -> Result<bool, String> {
    let logs = typescript::read_every_reference()?;
    let (mut facts, mut differing, mut unexpected) = (0, 0, 0);
    for log in &logs {
        let (diff, unplanned) = differing_facts(log)?;
        print(
            &json!({"log": log.name, "facts": log.facts.len(), "differing": diff, "unexpected": unplanned}),
        );
        facts += log.facts.len();
        differing += diff;
        unexpected += unplanned;
    }
    print(
        &json!({"summary": true, "logs": logs.len(), "facts": facts, "differing": differing, "unexpected": unexpected}),
    );
    Ok(unexpected == 0)
}
