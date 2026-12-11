use kratos_protocol::{AgentItem, ApprovalDecision, Permission, ThreadEventBody, ThreadSettings};
use serde_json::{Value, json};

use crate::harness::{A, B, C, D, E, Harness, Launch, Options};
use crate::requests::{approval, response, send};

#[tokio::test]
async fn launches_in_native_plan_mode_denies_exit_plan_mode_asks_before_tools_and_keeps_the_setting_across_changes_and_restarts()
 {
    let mut harness = Harness::start(Options {
        settings: ThreadSettings {
            permission: Permission::FullAccess,
            plan_mode: true,
            ..ThreadSettings::default()
        },
        ..Options::default()
    })
    .await;
    let first = harness.begin(A, 1).await;
    assert_eq!(first.value("--permission-mode"), Some("plan"));
    assert!(!first.has("--allow-dangerously-skip-permissions"));
    send(&harness, &first, "exit-plan", "ExitPlanMode", json!({})).await;
    assert_eq!(
        response(&harness, &first, "exit-plan").await["behavior"],
        "deny"
    );
    send(
        &harness,
        &first,
        "write-plan",
        "Write",
        json!({ "file_path": "notes.rs" }),
    )
    .await;
    let write = approval(&mut harness).await;
    harness
        .provider
        .decide(write.id, ApprovalDecision::Decline)
        .await
        .unwrap();
    assert_eq!(
        response(&harness, &first, "write-plan").await["behavior"],
        "deny"
    );
    harness
        .provider
        .set_settings(harness.thread_id.clone(), ThreadSettings::default())
        .await
        .unwrap();
    send(&harness, &first, "still-plan", "ExitPlanMode", json!({})).await;
    assert_eq!(
        response(&harness, &first, "still-plan").await["behavior"],
        "deny"
    );
    send(&harness, &first, "planning-question", "AskUserQuestion", json!({ "questions": [{ "question": "Which folder?", "header": "Folder", "options": [], "multiSelect": false }] })).await;
    let ThreadEventBody::QuestionAsked { question } = harness
        .wait_for(|event| matches!(event, ThreadEventBody::QuestionAsked { .. }))
        .await
    else {
        unreachable!()
    };
    harness
        .provider
        .answer(
            question.id,
            std::collections::BTreeMap::from([("Which folder?".into(), vec!["build".into()])]),
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        response(&harness, &first, "planning-question").await["behavior"],
        "allow"
    );
    harness.finish(&first, &[A], json!({})).await;
    harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .await;
    let next = harness.begin(B, 2).await;
    assert_eq!(next.value("--permission-mode"), Some("default"));
    send(&harness, &next, "exit-default", "ExitPlanMode", json!({})).await;
    let exit = approval(&mut harness).await;
    harness
        .provider
        .decide(exit.id, ApprovalDecision::Accept)
        .await
        .unwrap();
    assert_eq!(
        response(&harness, &next, "exit-default").await["behavior"],
        "allow"
    );
    harness.finish(&next, &[B], json!({})).await;
    harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .await;
    harness
        .provider
        .set_settings(
            harness.thread_id.clone(),
            ThreadSettings {
                plan_mode: true,
                ..ThreadSettings::default()
            },
        )
        .await
        .unwrap();
    let (root, id) = harness.stop().await;
    let restored = Harness::start_in(
        root,
        Options {
            ..Options::default()
        },
        Some(id),
    )
    .await;
    let resumed = restored.begin(C, 3).await;
    assert_eq!(resumed.value("--permission-mode"), Some("plan"));
    assert!(resumed.value("--resume").is_some());
    send(
        &restored,
        &resumed,
        "exit-restored",
        "ExitPlanMode",
        json!({}),
    )
    .await;
    assert_eq!(
        response(&restored, &resumed, "exit-restored").await["behavior"],
        "deny"
    );
}

async fn hook(
    harness: &Harness,
    launch: &Launch,
    id: &str,
    event: &str,
    name: &str,
    input: Value,
) -> Value {
    harness.call(launch, "test/ask", json!({ "requestId": id, "request": {
        "subtype": "hook_callback", "callback_id": match event { "PreToolUse" => "kratos-pre", "PostToolUse" => "kratos-post", _ => "kratos-failed" },
        "input": { "hook_event_name": event, "tool_name": name, "tool_input": input }
    }})).await;
    response(harness, launch, id).await
}

#[tokio::test]
async fn reports_the_files_each_turn_edited_and_whether_one_changed_after_the_last_command() {
    let mut harness = Harness::start(Options {
        ..Options::default()
    })
    .await;
    let launch = harness.begin(A, 1).await;
    assert_eq!(
        hook(
            &harness,
            &launch,
            "edit-a",
            "PostToolUse",
            "Edit",
            json!({ "file_path": "a.ts" })
        )
        .await,
        json!({ "continue": true })
    );
    hook(
        &harness,
        &launch,
        "command",
        "PostToolUse",
        "Bash",
        json!({ "command": "npm test" }),
    )
    .await;
    hook(
        &harness,
        &launch,
        "write-b",
        "PostToolUse",
        "Write",
        json!({ "file_path": "b.ts" }),
    )
    .await;
    hook(
        &harness,
        &launch,
        "again-a",
        "PostToolUse",
        "Edit",
        json!({ "file_path": "a.ts" }),
    )
    .await;
    hook(
        &harness,
        &launch,
        "failed-c",
        "PostToolUseFailure",
        "Edit",
        json!({ "file_path": "c.ts" }),
    )
    .await;
    hook(
        &harness,
        &launch,
        "read-d",
        "PostToolUse",
        "Read",
        json!({ "file_path": "d.ts" }),
    )
    .await;
    harness.finish(&launch, &[A], json!({})).await;
    let ThreadEventBody::TurnCompleted { changes, .. } = harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .await
    else {
        unreachable!()
    };
    assert_eq!(changes.files, ["a.ts", "b.ts"]);
    assert!(changes.edited_since_command && changes.ran_command);
    harness.send(B, B).await;
    harness.wait_written(&launch, &[A, B]).await;
    harness.accept(&launch, B).await;
    hook(
        &harness,
        &launch,
        "notebook",
        "PostToolUse",
        "NotebookEdit",
        json!({ "notebook_path": "n.ipynb" }),
    )
    .await;
    hook(
        &harness,
        &launch,
        "multi",
        "PostToolUse",
        "MultiEdit",
        json!({ "file_path": "m.ts" }),
    )
    .await;
    hook(
        &harness,
        &launch,
        "failed-command",
        "PostToolUseFailure",
        "PowerShell",
        json!({ "command": "npm test" }),
    )
    .await;
    harness.finish(&launch, &[B], json!({})).await;
    let ThreadEventBody::TurnCompleted { changes, .. } = harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .await
    else {
        unreachable!()
    };
    assert_eq!(changes.files, ["n.ipynb", "m.ts"]);
    assert!(!changes.edited_since_command);
    harness.send(C, C).await;
    harness.wait_written(&launch, &[A, B, C]).await;
    harness.accept(&launch, C).await;
    hook(
        &harness,
        &launch,
        "malformed",
        "PostToolUse",
        "Edit",
        json!({ "file_path": 42 }),
    )
    .await;
    harness.finish(&launch, &[C], json!({})).await;
    let ThreadEventBody::TurnCompleted { changes, .. } = harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .await
    else {
        unreachable!()
    };
    assert!(changes.files.is_empty());
    assert!(!changes.edited_since_command && !changes.ran_command);
    harness.send(D, D).await;
    harness.wait_written(&launch, &[A, B, C, D]).await;
    harness.accept(&launch, D).await;
    hook(
        &harness,
        &launch,
        "edit-e",
        "PostToolUse",
        "Edit",
        json!({ "file_path": "e.ts" }),
    )
    .await;
    harness.finish(&launch, &[D], json!({})).await;
    let ThreadEventBody::TurnCompleted { changes, .. } = harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .await
    else {
        unreachable!()
    };
    assert_eq!(changes.files, ["e.ts"]);
    assert!(changes.edited_since_command && !changes.ran_command);
    harness.send(E, E).await;
    harness.wait_written(&launch, &[A, B, C, D, E]).await;
    harness.accept(&launch, E).await;
    hook(
        &harness,
        &launch,
        "edit-f",
        "PostToolUse",
        "Edit",
        json!({ "file_path": "f.ts" }),
    )
    .await;
    harness.exit(&launch, 3).await;
    let ThreadEventBody::TurnCompleted {
        changes, outcome, ..
    } = harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .await
    else {
        unreachable!()
    };
    assert!(matches!(
        outcome,
        kratos_protocol::TurnOutcome::Failed { .. }
    ));
    assert_eq!(changes.files, ["f.ts"]);
    assert!(changes.edited_since_command);
    harness
        .provider
        .resume(harness.thread_id.clone())
        .await
        .unwrap();
    let last = harness
        .begin("00000000-0000-4000-8000-00000000000f", 2)
        .await;
    hook(
        &harness,
        &last,
        "monitor",
        "PostToolUse",
        "Monitor",
        json!({ "command": "npm run dev" }),
    )
    .await;
    harness
        .finish(&last, &["00000000-0000-4000-8000-00000000000f"], json!({}))
        .await;
    let ThreadEventBody::TurnCompleted { changes, .. } = harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .await
    else {
        unreachable!()
    };
    assert!(changes.files.is_empty());
    assert!(!changes.edited_since_command && !changes.ran_command);
}

#[tokio::test]
async fn the_pre_tool_hook_sends_every_tool_to_the_permission_callback() {
    let harness = Harness::start(Options::default()).await;
    let launch = harness.begin(A, 1).await;
    for (index, (name, input)) in [
        ("Bash", json!({ "command": "ls" })),
        ("PowerShell", json!({ "command": "Get-ChildItem" })),
        ("Read", json!({ "file_path": "notes.txt" })),
        ("Glob", json!({ "pattern": "*.txt" })),
        ("Write", json!({ "file_path": "new.txt" })),
        ("mcp__other__tool", json!({})),
        ("Agent", json!({ "prompt": "go" })),
        ("EnterWorktree", json!({})),
        ("ToolSearch", json!({ "query": "select:ExitPlanMode" })),
    ]
    .into_iter()
    .enumerate()
    {
        let answer = hook(
            &harness,
            &launch,
            &format!("pre-{index}"),
            "PreToolUse",
            name,
            input,
        )
        .await;
        assert_eq!(
            answer["hookSpecificOutput"]["permissionDecision"], "ask",
            "{name}: {answer}"
        );
        assert_eq!(answer["continue"], true, "{name}: {answer}");
    }
}

#[tokio::test]
async fn in_plan_mode_the_cli_writes_its_own_plan_file_without_asking_the_user() {
    for plan_mode in [true, false] {
        let harness = Harness::start(Options {
            settings: ThreadSettings {
                plan_mode,
                ..ThreadSettings::default()
            },
            ..Options::default()
        })
        .await;
        let launch = harness.begin(A, 1).await;
        let plans = harness.claude_home().join(".claude").join("plans");
        for (index, path, exempt) in [
            (0, plans.join("plan.md"), plan_mode),
            (1, plans.join("..").join("settings.json"), false),
            (2, plans.join("deeper").join("plan.md"), false),
            (
                3,
                harness.claude_home().join(".claude").join("settings.json"),
                false,
            ),
        ] {
            let answer = hook(
                &harness,
                &launch,
                &format!("plan-{index}"),
                "PreToolUse",
                "Write",
                json!({ "file_path": path, "content": "plan" }),
            )
            .await;
            let asked = answer["hookSpecificOutput"]["permissionDecision"] == "ask";
            assert_eq!(asked, !exempt, "plan mode {plan_mode}, {path:?}: {answer}");
        }
    }
}

fn link_dir(target: &std::path::Path, link: &std::path::Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    {
        let output = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "mklink /J failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

fn try_link_file(target: &std::path::Path, link: &std::path::Path) -> bool {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).unwrap();
        true
    }
    #[cfg(windows)]
    {
        std::os::windows::fs::symlink_file(target, link).is_ok()
    }
}

#[tokio::test]
async fn plan_mode_pre_tool_hook_refuses_to_exempt_linked_plans_dir_or_plan_file_symlink() {
    let plan_options = || Options {
        settings: ThreadSettings {
            plan_mode: true,
            ..ThreadSettings::default()
        },
        ..Options::default()
    };

    let harness = Harness::start(plan_options()).await;
    let launch = harness.begin(A, 1).await;
    let outside = harness.root.path().join("outside");
    let claude_dir = harness.claude_home().join(".claude");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::create_dir_all(&claude_dir).unwrap();
    let plans = claude_dir.join("plans");
    link_dir(&outside, &plans);
    let answer = hook(
        &harness,
        &launch,
        "linked-dir",
        "PreToolUse",
        "Write",
        json!({ "file_path": plans.join("plan.md"), "content": "escape" }),
    )
    .await;
    assert_eq!(
        answer["hookSpecificOutput"]["permissionDecision"], "ask",
        "linked plans dir must not be exempt: {answer}"
    );

    let harness = Harness::start(plan_options()).await;
    let launch = harness.begin(A, 1).await;
    let outside = harness.root.path().join("outside");
    let plans = harness.claude_home().join(".claude").join("plans");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::create_dir_all(&plans).unwrap();
    let target = outside.join("target.txt");
    std::fs::write(&target, "original").unwrap();
    let escape = plans.join("escape.md");
    if try_link_file(&target, &escape) {
        let answer = hook(
            &harness,
            &launch,
            "linked-file",
            "PreToolUse",
            "Write",
            json!({ "file_path": escape, "content": "escape" }),
        )
        .await;
        assert_eq!(
            answer["hookSpecificOutput"]["permissionDecision"], "ask",
            "symlinked plan file must not be exempt: {answer}"
        );
    }
}

async fn shell_hook(harness: &Harness, launch: &Launch, command: &str, event: &str, ended: Value) {
    let mut input = json!({ "hook_event_name": event, "tool_name": "Bash",
                            "tool_input": { "command": command } });
    input
        .as_object_mut()
        .unwrap()
        .extend(ended.as_object().unwrap().clone());
    let callback = if event == "PostToolUse" {
        "kratos-post"
    } else {
        "kratos-failed"
    };
    harness
        .call(
            launch,
            "test/ask",
            json!({ "requestId": command, "request": {
                "subtype": "hook_callback", "callback_id": callback, "tool_use_id": command,
                "input": input
            }}),
        )
        .await;
    response(harness, launch, command).await;
}

#[tokio::test]
async fn a_shell_command_records_the_exit_code_claude_reports_and_none_for_one_still_running() {
    let mut harness = Harness::start(Options::default()).await;
    let launch = harness.begin(A, 1).await;
    let finished = json!({ "tool_response": { "stdout": "ok", "interrupted": false } });
    shell_hook(&harness, &launch, "git --version", "PostToolUse", finished).await;
    let failed = json!({ "error": "Exit code 128\nfatal: Needed a single revision" });
    shell_hook(
        &harness,
        &launch,
        "git rev-parse nope",
        "PostToolUseFailure",
        failed,
    )
    .await;
    let background = json!({ "tool_response": { "interrupted": false, "backgroundTaskId": "b1" } });
    shell_hook(&harness, &launch, "cargo build", "PostToolUse", background).await;
    let stopped = json!({ "tool_response": { "interrupted": true } });
    shell_hook(&harness, &launch, "sleep 60", "PostToolUse", stopped).await;
    let refused = json!({ "error": "The user doesn't want to proceed with this tool use." });
    shell_hook(
        &harness,
        &launch,
        "rm -rf build",
        "PostToolUseFailure",
        refused,
    )
    .await;
    harness.finish(&launch, &[A], json!({})).await;
    harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .await;

    let exit_codes: Vec<(String, Option<i32>)> = harness
        .log()
        .await
        .into_iter()
        .filter_map(|event| match event {
            ThreadEventBody::ItemCompleted {
                item:
                    AgentItem::Command {
                        command, exit_code, ..
                    },
                ..
            } => Some((command, exit_code)),
            _ => None,
        })
        .collect();
    assert_eq!(
        exit_codes,
        [
            ("git --version".to_owned(), Some(0)),
            ("git rev-parse nope".to_owned(), Some(128)),
            ("cargo build".to_owned(), None),
            ("sleep 60".to_owned(), None),
            ("rm -rf build".to_owned(), None),
        ]
    );
}
