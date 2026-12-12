use std::time::Instant;

use fake_agents::codex_control;
use kratos_api_client::{ApiReply, Client};
use kratos_protocol::{
    PlaceRequest, Provider, Thread, ThreadDetails, ThreadEvent, ThreadEventBody, routes,
};
use serde_json::{Value, json};
use tempfile::TempDir;

use super::claude_threads::{claude_control, first_process_received};
use super::running_engine::{RunningEngine, WAIT, fake_codex_at, post};
use super::thread_places::{create, git, new_repository, workspace_at};

fn hand_off(client: &Client, thread: &Thread, provider: &str) -> ApiReply {
    client
        .post(
            &routes::thread_handoff(&thread.id),
            &json!({ "provider": provider }),
        )
        .unwrap()
}

fn details(client: &Client, thread: &Thread) -> ThreadDetails {
    client
        .get(&routes::thread(&thread.id))
        .unwrap()
        .parse()
        .unwrap()
}

fn events(client: &Client, thread: &Thread) -> Vec<ThreadEventBody> {
    client
        .get(&format!("/api/threads/{}/events", thread.id))
        .unwrap()
        .parse::<Vec<ThreadEvent>>()
        .unwrap()
        .into_iter()
        .map(|event| event.event)
        .collect()
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + WAIT;
    while !done() {
        assert!(Instant::now() < deadline, "never {what}");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

fn turns_completed(client: &Client, thread: &Thread) -> usize {
    events(client, thread)
        .iter()
        .filter(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .count()
}

fn sent_text(frames: &[Value]) -> String {
    let user = frames
        .iter()
        .find(|frame| frame["type"] == "user")
        .expect("the CLI got a message");
    user["message"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[test]
fn a_codex_thread_moves_to_claude_which_gets_the_task_and_the_changes_from_kratos() {
    let root = TempDir::new().unwrap();
    let repository = new_repository(&root);
    std::fs::create_dir(repository.join("src")).unwrap();
    std::fs::write(
        repository.join("src/parse.rs"),
        "#[test]\nfn parses_numbers() {}\n",
    )
    .unwrap();
    git(&repository, &["add", "src/parse.rs"]);
    git(&repository, &["commit", "--quiet", "--message", "tests"]);
    let engine = RunningEngine::start_with_answering_claude(&root.path().join("kratos"));
    let workspace = workspace_at(&engine, &repository);
    let client = engine.client();
    let thread = create(&client, &workspace, "parser", PlaceRequest::default());
    post(&client, &thread, "Fix the parser. Keep the public API.");
    engine.start_turn();
    wait_until("ran the turn", || {
        details(&client, &thread).running_turn.is_some()
    });

    let refused = hand_off(&client, &thread, "claude");
    assert_eq!(refused.status, 409, "{}", refused.body);
    assert!(
        refused.body["error"]
            .as_str()
            .unwrap()
            .contains("a turn runs"),
        "{}",
        refused.body
    );
    std::fs::remove_file(repository.join("src/parse.rs")).unwrap();
    let deleted = json!({ "type": "fileChange", "id": "patch-1", "status": "completed",
        "changes": [{ "path": repository.join("src").join("parse.rs"),
                      "kind": { "type": "delete" }, "diff": "" }] });
    engine.fake_codex_request(codex_control::emit(
        "item/completed",
        json!({ "threadId": "thread-A", "turnId": "turn-1", "completedAtMs": 0, "item": deleted }),
    ));
    std::fs::write(repository.join("src/generated.rs"), "pub fn made() {}\n").unwrap();
    let port = codex_control::read_port(&engine.fake_codex_control_file()).unwrap();
    engine.fake_codex_request(codex_control::complete("thread-A", "turn-1", "completed"));
    wait_until("ended the turn", || {
        details(&client, &thread).running_turn.is_none()
    });
    std::fs::write(repository.join("README.md"), "the user's own edit\n").unwrap();

    let moved = hand_off(&client, &thread, "claude");
    assert_eq!(moved.status, 200, "{}", moved.body);
    let moved: ThreadDetails = moved.parse().unwrap();
    assert_eq!(moved.thread.provider, Provider::Claude);
    assert_eq!(moved.settings.model, None);
    let text = sent_text(&first_process_received(&engine.fake_claude_log()));
    assert!(text.contains("moves to you from codex"), "{text}");
    assert!(
        text.contains("word for word:\nFix the parser. Keep the public API.\n"),
        "{text}"
    );
    assert!(
        text.contains("Tests removed:\n- parses_numbers\n"),
        "{text}"
    );
    assert!(text.contains("- src/parse.rs +0 -2\n"), "{text}");
    assert!(text.contains("- src/generated.rs +1 -0\n"), "{text}");
    assert!(!text.contains("README.md"), "{text}");
    assert!(
        text.contains("git status shows everything uncommitted"),
        "{text}"
    );
    assert!(
        events(&client, &thread).contains(&ThreadEventBody::HandedOff {
            from: Provider::Codex,
            to: Provider::Claude,
        })
    );
    assert!(
        fake_codex_at(port, "test/answers", json!({})).is_none(),
        "the thread's Codex still runs"
    );
    let again = hand_off(&client, &thread, "claude");
    assert_eq!(again.status, 409, "{}", again.body);
    assert!(
        again.body["error"]
            .as_str()
            .unwrap()
            .contains("already runs"),
        "{}",
        again.body
    );
}

fn claude_sessions(engine: &RunningEngine) -> Vec<Vec<String>> {
    std::fs::read_to_string(engine.fake_claude_log())
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter_map(|start| serde_json::from_value(start["arguments"].clone()).ok())
        .collect()
}

fn value_after<'a>(arguments: &'a [String], flag: &str) -> Option<&'a str> {
    arguments
        .iter()
        .find_map(|argument| argument.strip_prefix(flag)?.strip_prefix('='))
}

#[test]
fn a_thread_handed_back_to_claude_starts_a_new_session_instead_of_resuming_the_old_one() {
    let home = tempfile::tempdir().unwrap();
    let engine = RunningEngine::start_with_answering_claude(home.path());
    let client = engine.client();
    let thread = engine.create_thread_of(Provider::Claude);
    let uuid = "00000000-0000-4000-8000-00000000000a";
    let sent = client
        .post(
            &routes::thread_messages(&thread.id),
            &json!({ "text": "Remember the word cobalt.", "messageId": uuid }),
        )
        .unwrap();
    assert_eq!(sent.status, 201, "{}", sent.body);
    let log = engine.fake_claude_log();
    first_process_received(&log);
    claude_control(
        &log,
        "test/emit",
        json!({ "message": { "type": "user", "isReplay": true, "uuid": uuid } }),
    );
    claude_control(
        &log,
        "test/emit",
        json!({ "message": { "type": "result", "subtype": "success", "is_error": false,
                             "result": "Done", "user_message_uuids": [uuid] } }),
    );
    wait_until("finished the Claude turn", || {
        turns_completed(&client, &thread) == 1
    });

    let to_codex = hand_off(&client, &thread, "codex");
    assert_eq!(to_codex.status, 200, "{}", to_codex.body);
    let started = engine.fake_codex_held("turn/start", 1);
    let input = started[0]["params"]["input"].to_string();
    assert!(input.contains("Remember the word cobalt."), "{input}");
    assert!(input.contains("moves to you from claude"), "{input}");
    engine.start_turn();
    engine.fake_codex_request(codex_control::complete("thread-A", "turn-1", "completed"));
    wait_until("finished the Codex turn", || {
        turns_completed(&client, &thread) == 2
    });

    let to_claude = hand_off(&client, &thread, "claude");
    assert_eq!(to_claude.status, 200, "{}", to_claude.body);
    wait_until("started Claude again", || {
        claude_sessions(&engine).len() == 2
    });
    let sessions = claude_sessions(&engine);
    let first = value_after(&sessions[0], "--session-id").expect("a new first session");
    let second = value_after(&sessions[1], "--session-id").expect("a new second session");
    assert_ne!(first, second);
    assert_eq!(value_after(&sessions[1], "--resume"), None);
}

#[test]
fn a_setting_the_new_provider_cannot_use_refuses_the_move_and_leaves_the_thread_alone() {
    let home = tempfile::tempdir().unwrap();
    let engine = RunningEngine::start(home.path());
    let client = engine.client();
    let thread = engine.create_thread_of(Provider::Codex);
    post(&client, &thread, "Look around.");
    engine.start_turn();
    let usage = json!({ "cachedInputTokens": 0, "inputTokens": 10, "outputTokens": 1,
                        "reasoningOutputTokens": 0, "totalTokens": 11 });
    engine.fake_codex_request(codex_control::emit(
        "thread/tokenUsage/updated",
        json!({ "threadId": "thread-A", "turnId": "turn-1",
                "tokenUsage": { "last": usage, "total": usage, "modelContextWindow": 200_000 } }),
    ));
    engine.fake_codex_request(codex_control::complete("thread-A", "turn-1", "completed"));
    wait_until("ended the turn", || turns_completed(&client, &thread) == 1);
    let limited = client
        .put(
            &routes::thread_settings(&thread.id),
            &json!({ "model": null, "permission": "askMe", "planMode": false,
                     "contextLimitTokens": 100_000 }),
        )
        .unwrap();
    assert_eq!(limited.status, 200, "{}", limited.body);

    let refused = hand_off(&client, &thread, "claude");

    assert_eq!(refused.status, 400, "{}", refused.body);
    assert!(
        refused.body["error"]
            .as_str()
            .unwrap()
            .contains("contextLimitTokens"),
        "{}",
        refused.body
    );
    assert_eq!(details(&client, &thread).thread.provider, Provider::Codex);
    assert!(
        !events(&client, &thread)
            .iter()
            .any(|event| matches!(event, ThreadEventBody::HandedOff { .. }))
    );
}

#[test]
fn a_handoff_lists_hundreds_of_files_a_turn_made_without_its_edit_tools() {
    let root = TempDir::new().unwrap();
    let repository = new_repository(&root);
    let engine = RunningEngine::start_with_answering_claude(&root.path().join("kratos"));
    let workspace = workspace_at(&engine, &repository);
    let client = engine.client();
    let thread = create(&client, &workspace, "codegen", PlaceRequest::default());
    post(&client, &thread, "Generate the bindings.");
    engine.start_turn();
    wait_until("ran the turn", || {
        details(&client, &thread).running_turn.is_some()
    });
    let generated = repository.join("generated");
    std::fs::create_dir(&generated).unwrap();
    let long_name = "binding_for_a_type_with_a_long_descriptive_name".repeat(2);
    for index in 0..400 {
        std::fs::write(generated.join(format!("{long_name}_{index}.rs")), "x\n").unwrap();
    }
    engine.fake_codex_request(codex_control::complete("thread-A", "turn-1", "completed"));
    wait_until("ended the turn", || {
        details(&client, &thread).running_turn.is_none()
    });

    let moved = hand_off(&client, &thread, "claude");

    assert_eq!(moved.status, 200, "{}", moved.body);
    let text = sent_text(&first_process_received(&engine.fake_claude_log()));
    assert!(text.contains(&format!("{long_name}_0.rs +1 -0")), "{text}");
    assert!(text.contains("of 400 files the agents changed"), "{text}");
}
