use std::path::PathBuf;

use kratos_engine::mcp::McpServer;
use kratos_protocol::{
    AccessLimit, MessageOrigin, Permission, RequiredText, ThreadId, ThreadSettings,
};
use serde_json::json;

use crate::harness::{Harness, Options};

fn settings(permission: Permission, plan_mode: bool) -> Options {
    Options {
        settings: ThreadSettings {
            permission,
            plan_mode,
            ..ThreadSettings::default()
        },
        ..Options::default()
    }
}

fn from_thread(sender: ThreadId, permission: Permission, plan_mode: bool) -> MessageOrigin {
    MessageOrigin::Thread {
        thread_id: sender,
        limit: AccessLimit {
            permission,
            plan_mode,
        },
    }
}

#[tokio::test]
async fn every_turn_runs_untrusted_with_the_permission_s_own_profile() {
    let mut harness = Harness::start(settings(Permission::ApproveForMe, false)).await;

    harness.send("a", "first").await;

    let start = &harness.held("turn/start", 1).await[0]["params"];
    assert_eq!(start["approvalPolicy"], "untrusted");
    assert_eq!(start["approvalsReviewer"], "user");
    assert_eq!(start["permissions"], "kratos-approve");
    assert_eq!(start["collaborationMode"]["mode"], "default");
    assert_eq!(
        start["collaborationMode"]["settings"]["model"],
        "fake-model"
    );
}

#[tokio::test]
async fn the_thread_s_effort_rides_on_every_turn_and_none_leaves_the_model_default() {
    let mut harness = Harness::start(Options {
        settings: ThreadSettings {
            effort: Some(kratos_protocol::Effort::Xhigh),
            ..ThreadSettings::default()
        },
        ..Options::default()
    })
    .await;
    harness.send("a", "first").await;
    let start = &harness.held("turn/start", 1).await[0]["params"];
    assert_eq!(start["effort"], "xhigh");
    assert_eq!(
        start["collaborationMode"]["settings"]["reasoning_effort"],
        "xhigh"
    );

    let mut plain = Harness::start(Options::default()).await;
    plain.send("a", "first").await;
    let start = &plain.held("turn/start", 1).await[0]["params"];
    assert!(start["effort"].is_null(), "{start}");
}

#[tokio::test]
async fn plan_mode_runs_the_read_only_profile_whatever_the_permission() {
    let mut harness = Harness::start(settings(Permission::FullAccess, true)).await;

    harness.send("a", "first").await;

    let start = &harness.held("turn/start", 1).await[0]["params"];
    assert_eq!(start["permissions"], "kratos-plan");
    assert_eq!(start["collaborationMode"]["mode"], "plan");
}

#[tokio::test]
async fn another_thread_s_message_runs_with_the_narrower_of_the_two_threads_settings() {
    for (receiver, (permission, plan_mode), profile, mode) in [
        (
            Permission::FullAccess,
            (Permission::ApproveForMe, false),
            "kratos-approve",
            "default",
        ),
        (
            Permission::AskMe,
            (Permission::FullAccess, false),
            "kratos-ask",
            "default",
        ),
        (
            Permission::FullAccess,
            (Permission::FullAccess, true),
            "kratos-plan",
            "plan",
        ),
    ] {
        let mut harness = Harness::start(settings(receiver, false)).await;
        let sender = harness.another_thread("sender").await;

        harness
            .send_as("a", "work", from_thread(sender, permission, plan_mode))
            .await;

        let start = &harness.held("turn/start", 1).await[0]["params"];
        assert_eq!(
            (&start["permissions"], &start["collaborationMode"]["mode"]),
            (&json!(profile), &json!(mode)),
            "{receiver:?} receiving from {permission:?}, planning {plan_mode}"
        );
        let label = start["input"][0]["text"].as_str().unwrap();
        assert!(label.starts_with("[Message from Kratos thread "), "{label}");
        assert_eq!(start["input"][1]["text"], "work");
    }
}

#[tokio::test]
async fn the_thread_keeps_the_sender_s_permission_until_the_user_raises_it() {
    let mut harness = Harness::start(settings(Permission::FullAccess, false)).await;
    let sender = harness.another_thread("sender").await;
    let origin = from_thread(sender, Permission::AskMe, false);
    harness.running_turn_as("a", "turn-1", origin).await;
    assert_eq!(
        harness.details().await.settings.permission,
        Permission::AskMe
    );
    harness.complete("thread-A", "turn-1", "completed").await;

    harness.send("b", "mine").await;
    let started = harness.held("turn/start", 2).await;
    assert_eq!(started[1]["params"]["permissions"], "kratos-ask");

    let full_access = settings(Permission::FullAccess, false).settings;
    harness
        .provider
        .set_settings(harness.thread_id.clone(), full_access)
        .await
        .unwrap();
    harness.settle_start("turn-2", "inProgress").await;
    harness.complete("thread-A", "turn-2", "completed").await;
    harness.send("c", "raised").await;
    let started = harness.held("turn/start", 3).await;
    assert_eq!(started[2]["params"]["permissions"], ":danger-full-access");
}

#[tokio::test]
async fn the_thread_opens_untrusted_and_the_launch_defines_every_profile() {
    let mut harness = Harness::start(settings(Permission::AskMe, false)).await;
    harness.send("a", "first").await;
    harness.held("turn/start", 1).await;

    let opened = harness.control("test/threadRequests", json!({})).await;
    let started = &opened[0]["params"];
    assert_eq!(opened[0]["method"], "thread/start");
    assert_eq!(started["approvalPolicy"], "untrusted");
    assert_eq!(started["permissions"], "kratos-ask");
    assert_eq!(started["cwd"], json!(harness.folder()));

    let environment = harness.control("test/environment", json!({})).await;
    let arguments: Vec<String> = serde_json::from_value(environment["arguments"].clone()).unwrap();
    let reported = PathBuf::from(environment["cwd"].as_str().unwrap());
    assert_eq!(
        reported.canonicalize().unwrap(),
        harness.root.path().join("server").canonicalize().unwrap(),
        "Codex runs in the server folder"
    );
    let kratos_home = serde_json::to_string(&harness.root.path().join("kratos")).unwrap();
    for profile in ["kratos-plan", "kratos-ask", "kratos-approve"] {
        let table = arguments
            .iter()
            .find(|argument| argument.starts_with(&format!("permissions.{profile}.filesystem=")))
            .unwrap_or_else(|| panic!("{profile} is defined: {arguments:?}"));
        assert!(
            table.contains(&format!("{kratos_home}=\"deny\"")),
            "{profile} denies Kratos's data folder: {table}"
        );
    }
    assert!(arguments.contains(&"default_permissions=\"kratos-plan\"".to_owned()));
    assert!(
        arguments
            .iter()
            .all(|argument| !argument.contains("claude")),
        "a Claude command runs in the profile Codex uses, so no Claude-only profile exists: {arguments:?}"
    );
}

#[tokio::test]
async fn each_thread_starts_the_kratos_mcp_server_for_its_own_id() {
    let server = McpServer {
        program: PathBuf::from("kratos-engine"),
        home: PathBuf::from("kratos-home"),
        port: 4321,
    };
    let mut harness = Harness::start(Options {
        mcp: Some(server),
        ..settings(Permission::AskMe, false)
    })
    .await;
    harness.send("a", "first").await;
    harness.held("turn/start", 1).await;

    let opened = harness.control("test/threadRequests", json!({})).await;
    let kratos = &opened[0]["params"]["config"]["mcp_servers"]["kratos"];
    assert_eq!(kratos["command"], "kratos-engine");
    assert_eq!(kratos["args"], json!(["mcp"]));
    assert_eq!(
        kratos["env"],
        json!({ "KRATOS_HOME": "kratos-home", "KRATOS_PORT": "4321",
                "KRATOS_THREAD_ID": harness.thread_id })
    );
    assert_eq!(kratos["default_tools_approval_mode"], "approve");
    assert!(
        kratos["tool_timeout_sec"].as_u64().unwrap() > kratos_engine::mcp::MAX_WAIT_SECONDS,
        "Codex must not end a wait the tool would still answer: {kratos}"
    );
}

#[tokio::test]
async fn a_thread_with_a_model_starts_codex_on_that_model() {
    let mut options = settings(Permission::AskMe, false);
    options.settings.model = RequiredText::new("other-model");
    let mut harness = Harness::start(options).await;

    harness.send("a", "first").await;

    let start = &harness.held("turn/start", 1).await[0]["params"];
    assert_eq!(start["model"], "other-model");
    let opened = harness.control("test/threadRequests", json!({})).await;
    assert_eq!(opened[0]["params"]["model"], "other-model");
}

#[tokio::test]
async fn only_writable_sandbox_threads_receive_the_temp_npm_cache() {
    let sandbox_cache = std::env::temp_dir()
        .join("kratos-npm-cache")
        .to_string_lossy()
        .into_owned();
    let host_cache = std::env::var("npm_config_cache").ok();

    for (permission, plan_mode, expects_sandbox_cache) in [
        (Permission::FullAccess, false, false),
        (Permission::FullAccess, true, false),
        (Permission::AskMe, false, true),
        (Permission::ApproveForMe, false, true),
    ] {
        let mut harness = Harness::start(settings(permission, plan_mode)).await;
        harness.send("a", "first").await;
        harness.held("turn/start", 1).await;

        let environment = harness.control("test/environment", json!({})).await;
        assert_eq!(
            environment["npmConfigCache"],
            json!(host_cache),
            "app-server process must not override npm_config_cache ({permission:?}, plan {plan_mode})"
        );

        let opened = harness.control("test/threadRequests", json!({})).await;
        let policy_set = &opened[0]["params"]["config"]["shell_environment_policy"]["set"];
        if expects_sandbox_cache {
            assert_eq!(
                policy_set["npm_config_cache"],
                json!(sandbox_cache),
                "writable sandbox must redirect npm_config_cache into temp ({permission:?})"
            );
        } else {
            assert!(
                policy_set["npm_config_cache"].is_null(),
                "unsandboxed or read-only thread must not use temp npm cache: {opened}"
            );
        }
        harness.stop().await;
    }
}

#[tokio::test]
async fn switching_between_sandboxed_and_full_access_updates_the_thread_npm_cache() {
    let sandbox_cache = std::env::temp_dir()
        .join("kratos-npm-cache")
        .to_string_lossy()
        .into_owned();
    let mut harness = Harness::start(settings(Permission::ApproveForMe, false)).await;
    harness.running_turn("a", "turn-1").await;
    harness.complete("thread-A", "turn-1", "completed").await;
    harness
        .wait_for(|event| {
            matches!(
                event,
                kratos_protocol::ThreadEventBody::TurnCompleted { .. }
            )
        })
        .await;

    harness
        .provider
        .set_settings(
            harness.thread_id.clone(),
            settings(Permission::FullAccess, false).settings,
        )
        .await
        .unwrap();
    harness.running_turn("b", "turn-2").await;
    let opened = harness.control("test/threadRequests", json!({})).await;
    let methods: Vec<&str> = opened
        .as_array()
        .unwrap()
        .iter()
        .map(|req| req["method"].as_str().unwrap())
        .collect();
    assert_eq!(
        methods,
        ["thread/start", "thread/unsubscribe", "thread/resume"]
    );
    assert_eq!(
        opened[0]["params"]["config"]["shell_environment_policy"]["set"]["npm_config_cache"],
        json!(sandbox_cache)
    );
    assert_eq!(
        opened[2]["params"]["config"]["shell_environment_policy"]["set"],
        json!({})
    );

    harness.complete("thread-A", "turn-2", "completed").await;
    harness
        .wait_for(|event| {
            matches!(
                event,
                kratos_protocol::ThreadEventBody::TurnCompleted { .. }
            )
        })
        .await;
    harness
        .provider
        .set_settings(
            harness.thread_id.clone(),
            settings(Permission::AskMe, false).settings,
        )
        .await
        .unwrap();
    harness.send("c", "downgraded").await;
    harness.held("turn/start", 3).await;
    let opened = harness.control("test/threadRequests", json!({})).await;
    let fork = opened
        .as_array()
        .unwrap()
        .iter()
        .find(|req| req["method"] == "thread/fork")
        .expect("downgrade forks the native session");
    assert_eq!(
        fork["params"]["config"]["shell_environment_policy"]["set"]["npm_config_cache"],
        json!(sandbox_cache)
    );
    harness.stop().await;
}
