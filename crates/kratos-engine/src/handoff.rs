use std::collections::BTreeSet;
use std::time::SystemTime;

use kratos_protocol::{
    AgentItem, ItemStatus, MessageInput, MessageOrigin, Provider, ThreadEvent, ThreadEventBody,
};

pub const BUDGET_CHARS: usize = 8_000;
const RECENT_COMMANDS: usize = 5;
const RECENT_REPLIES: usize = 2;
const REPLY_CHARS: usize = 1_200;
const LISTED_TESTS: usize = 20;

pub struct Patch<'a> {
    pub text: &'a str,
    pub truncated: bool,
    pub scope: Scope,
}

#[derive(Clone, Copy)]
pub enum Scope {
    WholeFolder,
    AgentEdits,
}

const AGENT_EDITS_NOTE: &str = "\nThe list holds files the agents edited and files that changed \
    while one of their turns ran, so it can include an edit you made during a turn. git status \
    shows everything uncommitted in the folder.\n";

pub struct AgentWork {
    edited: BTreeSet<String>,
    turns: Vec<(SystemTime, SystemTime)>,
}

impl AgentWork {
    pub fn read(folder: &str, events: &[ThreadEvent]) -> AgentWork {
        let mut work = AgentWork {
            edited: BTreeSet::new(),
            turns: Vec::new(),
        };
        let mut started = None;
        for event in events {
            match &event.event {
                ThreadEventBody::TurnStarted { .. } => started = Some(event.at.instant()),
                ThreadEventBody::TurnCompleted { changes, .. } => {
                    let edited = changes.files.iter().filter_map(|file| inside(folder, file));
                    work.edited.extend(edited);
                    if let Some(start) = started.take() {
                        work.turns.push((start, event.at.instant()));
                    }
                }
                _ => {}
            }
        }
        work
    }

    pub fn did(&self, relative: &str, changed_at: Option<SystemTime>) -> bool {
        self.edited.contains(relative)
            || changed_at.is_some_and(|at| {
                self.turns
                    .iter()
                    .any(|&(start, end)| (start..=end).contains(&at))
            })
    }
}

pub fn inside(folder: &str, file: &str) -> Option<String> {
    let file = slashed(file);
    let relative = if !absolute(&file) {
        file.trim_start_matches("./").to_owned()
    } else {
        let folder = format!("{}/", slashed(folder).trim_end_matches('/'));
        let head = file.get(..folder.len())?;
        head.eq_ignore_ascii_case(&folder)
            .then(|| file[folder.len()..].to_owned())?
    };
    let escapes = relative.split('/').any(|part| part == "..");
    (!relative.is_empty() && !escapes).then_some(relative)
}

fn absolute(slashed: &str) -> bool {
    let drive = slashed.as_bytes();
    slashed.starts_with('/')
        || (drive.len() > 2 && drive[0].is_ascii_alphabetic() && &drive[1..3] == b":/")
}

fn slashed(path: &str) -> String {
    path.strip_prefix(r"\\?\")
        .unwrap_or(path)
        .replace('\\', "/")
}

pub fn packet(events: &[ThreadEventBody], patch: &Patch<'_>, from: Provider) -> String {
    let record = Record::from_events(events);
    let facts = PatchFacts::read(patch.text);
    let (task, later) = match record.requests.split_first() {
        Some((task, later)) => (task.as_str(), later),
        None => ("(The thread has no message from the user.)", &[][..]),
    };
    let head = format!(
        "[Kratos handoff. This thread moves to you from {}. Its folder, id, and history in Kratos \
         stay the same.]\n\nThe user's task, word for word:\n{task}\n",
        from.as_str()
    );
    let tail = "\nBefore you change anything, reply in two lines: the goal, and your next step.";
    let (files_title, scope_note) = match patch.scope {
        Scope::WholeFolder => ("Files changed, lines added and removed", ""),
        Scope::AgentEdits => (
            "Files the agents changed, lines added and removed",
            AGENT_EDITS_NOTE,
        ),
    };
    let mut room =
        BUDGET_CHARS.saturating_sub(head.len() + tail.len() + scope_note.len() + OMITTED_ROOM);
    let sections = [
        Section::new(
            "Later messages from the user, oldest first",
            later.to_vec(),
            Keep::Newest,
        ),
        Section::new("Tests removed", facts.removed_tests(), Keep::First),
        Section::new("Tests newly skipped", facts.skipped_tests(), Keep::First),
        Section::new(files_title, facts.file_lines(), Keep::First),
        Section::new(
            "The last commands the agent ran, oldest first",
            record.recent_commands(),
            Keep::Newest,
        ),
        Section::new(
            "The previous agent's last replies, oldest first",
            record.recent_replies(),
            Keep::Newest,
        ),
    ];
    let mut body = String::new();
    let mut omitted = Vec::new();
    for section in &sections {
        section.render(&mut room, &mut body, &mut omitted);
    }
    if patch.truncated {
        omitted.push("the end of the diff, which was too long to read".to_owned());
    }
    format!("{head}{body}{scope_note}{}{tail}", omitted_note(&omitted))
}

const OMITTED_ROOM: usize = 400;

fn omitted_note(omitted: &[String]) -> String {
    let what = if omitted.is_empty() {
        String::new()
    } else {
        format!("Left out to keep this short: {}. ", omitted.join("; "))
    };
    format!(
        "\n{what}Read the full history with the read_thread tool, using the thread id that whoami \
         gives you.\n"
    )
}

#[derive(Clone, Copy)]
enum Keep {
    First,
    Newest,
}

struct Section {
    title: &'static str,
    items: Vec<String>,
    keep: Keep,
}

impl Section {
    fn new(title: &'static str, items: Vec<String>, keep: Keep) -> Section {
        Section { title, items, keep }
    }

    fn render(&self, room: &mut usize, body: &mut String, omitted: &mut Vec<String>) {
        if self.items.is_empty() {
            return;
        }
        let header = format!("\n{}:\n", self.title);
        let kept = self.fitting(room.saturating_sub(header.len()));
        let left_out = self.items.len() - kept.len();
        if left_out > 0 {
            omitted.push(format!(
                "{left_out} of {} {}",
                self.items.len(),
                self.title.to_lowercase()
            ));
        }
        if kept.is_empty() {
            return;
        }
        let lines: String = kept
            .iter()
            .map(|item| format!("- {}\n", item.replace('\n', "\n  ")))
            .collect();
        *room = room.saturating_sub(header.len() + lines.len());
        body.push_str(&header);
        body.push_str(&lines);
    }

    fn fitting(&self, room: usize) -> Vec<&String> {
        let mut used = 0;
        let fits = |item: &&String| {
            used += item.len() + 3;
            used <= room
        };
        match self.keep {
            Keep::First => self.items.iter().take_while(fits).collect(),
            Keep::Newest => {
                let mut kept: Vec<&String> = self.items.iter().rev().take_while(fits).collect();
                kept.reverse();
                kept
            }
        }
    }
}

#[derive(Default)]
struct Record {
    requests: Vec<String>,
    commands: Vec<String>,
    replies: Vec<String>,
}

impl Record {
    fn from_events(events: &[ThreadEventBody]) -> Record {
        let mut record = Record::default();
        for event in events {
            match event {
                ThreadEventBody::UserMessage { text } => record.requests.push(text.clone()),
                ThreadEventBody::MessageQueued { input, origin, .. } => {
                    record.queued(input, origin);
                }
                ThreadEventBody::ItemCompleted { item, .. } => record.item(item),
                _ => {}
            }
        }
        record
    }

    fn queued(&mut self, input: &[MessageInput], origin: &MessageOrigin) {
        match origin {
            MessageOrigin::User => self.requests.push(input_text(input)),
            MessageOrigin::Thread { thread_id, .. } => self.requests.push(format!(
                "(from Kratos thread {}) {}",
                thread_id.as_str(),
                input_text(input)
            )),
            MessageOrigin::Continuation { .. } | MessageOrigin::Handoff { .. } => {}
        }
    }

    fn item(&mut self, item: &AgentItem) {
        match item {
            AgentItem::Command {
                command,
                status,
                exit_code,
                ..
            } => self
                .commands
                .push(command_line(command, *status, *exit_code)),
            AgentItem::Message { text, .. } => self.replies.push(cut(text, REPLY_CHARS)),
            _ => {}
        }
    }

    fn recent_commands(&self) -> Vec<String> {
        newest(&self.commands, RECENT_COMMANDS)
    }

    fn recent_replies(&self) -> Vec<String> {
        newest(&self.replies, RECENT_REPLIES)
    }
}

fn newest(items: &[String], count: usize) -> Vec<String> {
    items[items.len().saturating_sub(count)..].to_vec()
}

fn command_line(command: &str, status: ItemStatus, exit_code: Option<i32>) -> String {
    let command = cut(command.lines().next().unwrap_or_default(), 200);
    match (exit_code, status) {
        (Some(0), _) => format!("{command} (passed, exit 0)"),
        (Some(code), _) => format!("{command} (failed, exit {code})"),
        (None, ItemStatus::Failed) => format!("{command} (failed)"),
        (None, ItemStatus::Declined) => format!("{command} (declined)"),
        (None, ItemStatus::Completed | ItemStatus::InProgress) => {
            format!("{command} (result not recorded)")
        }
    }
}

fn input_text(input: &[MessageInput]) -> String {
    let parts: Vec<String> = input
        .iter()
        .map(|part| match part {
            MessageInput::Text { text } => text.as_str().to_owned(),
            MessageInput::Image { path } => format!("[image {}]", path.as_str()),
            MessageInput::File { path } => format!("[file {}]", path.as_str()),
        })
        .collect();
    parts.join(" ")
}

fn cut(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        Some((end, _)) => format!("{} [cut]", &text[..end]),
        None => text.to_owned(),
    }
}

struct FileLines {
    path: String,
    added: usize,
    removed: usize,
}

#[derive(Default)]
struct PatchFacts {
    files: Vec<FileLines>,
    before: Tests,
    after: Tests,
}

impl PatchFacts {
    fn read(patch: &str) -> PatchFacts {
        let mut facts = PatchFacts::default();
        let mut before = Vec::new();
        let mut after = Vec::new();
        let mut in_hunk = false;
        for line in patch.lines() {
            if let Some(paths) = line.strip_prefix("diff --git ") {
                facts.files.push(FileLines::named(paths));
                before.push("");
                after.push("");
                in_hunk = false;
            } else if line.starts_with("@@") {
                in_hunk = true;
                before.push("");
                after.push("");
            } else if in_hunk {
                facts.count(line, &mut before, &mut after);
            }
        }
        facts.before = Tests::scan(&before);
        facts.after = Tests::scan(&after);
        facts
    }

    fn count<'a>(&mut self, line: &'a str, before: &mut Vec<&'a str>, after: &mut Vec<&'a str>) {
        let Some(file) = self.files.last_mut() else {
            return;
        };
        if let Some(code) = line.strip_prefix('+') {
            file.added += 1;
            after.push(code);
        } else if let Some(code) = line.strip_prefix('-') {
            file.removed += 1;
            before.push(code);
        } else if let Some(code) = line.strip_prefix(' ') {
            before.push(code);
            after.push(code);
        }
    }

    fn file_lines(&self) -> Vec<String> {
        self.files
            .iter()
            .map(|file| format!("{} +{} -{}", file.path, file.added, file.removed))
            .collect()
    }

    fn removed_tests(&self) -> Vec<String> {
        listed(self.before.defined.difference(&self.after.defined))
    }

    fn skipped_tests(&self) -> Vec<String> {
        listed(self.after.skipped.difference(&self.before.skipped))
    }
}

impl FileLines {
    fn named(paths: &str) -> FileLines {
        let path = paths
            .rsplit_once(" b/")
            .map_or(paths, |(_, path)| path)
            .to_owned();
        FileLines {
            path,
            added: 0,
            removed: 0,
        }
    }
}

fn listed<'a>(names: impl Iterator<Item = &'a String>) -> Vec<String> {
    names.take(LISTED_TESTS).cloned().collect()
}

#[derive(Default)]
struct Tests {
    defined: BTreeSet<String>,
    skipped: BTreeSet<String>,
}

enum Marker {
    Test,
    Skip,
    OtherAttribute,
}

enum Definition {
    Function(String),
    Test(String),
    SkippedTest(String),
}

#[derive(Clone, Copy, Default)]
enum Attributes {
    #[default]
    None,
    Test,
    Skip,
    TestAndSkip,
}

impl Attributes {
    fn with(self, marker: &Marker) -> Attributes {
        match (self, marker) {
            (Attributes::None | Attributes::Test, Marker::Test) => Attributes::Test,
            (Attributes::None | Attributes::Skip, Marker::Skip) => Attributes::Skip,
            (Attributes::Skip | Attributes::TestAndSkip, Marker::Test)
            | (Attributes::Test | Attributes::TestAndSkip, Marker::Skip) => Attributes::TestAndSkip,
            (attributes, Marker::OtherAttribute) => attributes,
        }
    }
}

impl Tests {
    fn scan(lines: &[&str]) -> Tests {
        let mut tests = Tests::default();
        let mut attributes = Attributes::None;
        for line in lines {
            let code = line.trim();
            match marker(code) {
                Some(marker) => attributes = attributes.with(&marker),
                None => {
                    tests.define(definition(code), attributes);
                    attributes = Attributes::None;
                }
            }
        }
        tests
    }

    fn define(&mut self, found: Option<Definition>, attributes: Attributes) {
        let skipped = matches!(attributes, Attributes::Skip | Attributes::TestAndSkip);
        let (name, skipped) = match (found, attributes) {
            (Some(Definition::SkippedTest(name)), _) => (name, true),
            (Some(Definition::Test(name)), _)
            | (Some(Definition::Function(name)), Attributes::Test | Attributes::TestAndSkip) => {
                (name, skipped)
            }
            _ => return,
        };
        if skipped {
            self.skipped.insert(name.clone());
        }
        self.defined.insert(name);
    }
}

fn marker(code: &str) -> Option<Marker> {
    const TEST: [&str; 3] = ["#[test]", "#[tokio::test", "#[gpui::test"];
    const SKIP: [&str; 3] = ["#[ignore", "@pytest.mark.skip", "@unittest.skip"];
    if TEST.iter().any(|start| code.starts_with(start)) {
        Some(Marker::Test)
    } else if SKIP.iter().any(|start| code.starts_with(start)) {
        Some(Marker::Skip)
    } else if code.starts_with("#[") || code.starts_with('@') {
        Some(Marker::OtherAttribute)
    } else {
        None
    }
}

fn definition(code: &str) -> Option<Definition> {
    const SKIPPED_CALLS: [&str; 5] = ["it.skip(", "test.skip(", "xit(", "xtest(", "describe.skip("];
    const TEST_CALLS: [&str; 2] = ["it(", "test("];
    if let Some(name) = rust_function(code) {
        return Some(Definition::Function(name));
    }
    if let Some(name) = python_test(code) {
        return Some(Definition::Test(name));
    }
    if let Some(name) = called_with_name(code, &SKIPPED_CALLS) {
        return Some(Definition::SkippedTest(name));
    }
    called_with_name(code, &TEST_CALLS).map(Definition::Test)
}

fn rust_function(code: &str) -> Option<String> {
    let rest = code
        .trim_start_matches("pub ")
        .trim_start_matches("pub(crate) ")
        .trim_start_matches("async ")
        .strip_prefix("fn ")?;
    let name: String = rest
        .chars()
        .take_while(|character| character.is_alphanumeric() || *character == '_')
        .collect();
    (!name.is_empty()).then_some(name)
}

fn python_test(code: &str) -> Option<String> {
    let rest = code.trim_start_matches("async ").strip_prefix("def ")?;
    let name: String = rest
        .chars()
        .take_while(|character| character.is_alphanumeric() || *character == '_')
        .collect();
    name.starts_with("test").then_some(name)
}

fn called_with_name(code: &str, calls: &[&str]) -> Option<String> {
    let rest = calls.iter().find_map(|call| code.strip_prefix(call))?;
    let quote = rest
        .chars()
        .next()
        .filter(|quote| "\"'`".contains(*quote))?;
    let name = rest[1..].split(quote).next()?;
    Some(name.to_owned())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use kratos_protocol::{
        CappedText, MessageId, RequiredText, Seq, ThreadId, Timestamp, TurnChanges, TurnId,
        TurnOrigin, TurnOutcome,
    };

    use super::*;

    fn from_user(text: &str) -> ThreadEventBody {
        ThreadEventBody::MessageQueued {
            message_id: MessageId::new(text.to_owned()),
            input: vec![MessageInput::Text {
                text: RequiredText::new(text).unwrap(),
            }],
            origin: MessageOrigin::User,
        }
    }

    fn agent(item: AgentItem) -> ThreadEventBody {
        ThreadEventBody::ItemCompleted {
            turn_id: TurnId::new("t".to_owned()),
            item,
        }
    }

    fn reply(text: &str) -> ThreadEventBody {
        agent(AgentItem::Message {
            id: "m".into(),
            text: text.into(),
        })
    }

    fn command(text: &str, exit_code: Option<i32>) -> ThreadEventBody {
        agent(AgentItem::Command {
            id: "c".into(),
            command: text.into(),
            cwd: None,
            status: ItemStatus::Completed,
            exit_code,
            output: CappedText::new("long output that must not reach the packet", 1_000),
        })
    }

    fn no_patch() -> Patch<'static> {
        Patch {
            text: "",
            truncated: false,
            scope: Scope::WholeFolder,
        }
    }

    #[test]
    fn the_packet_carries_the_task_word_for_word_and_asks_for_the_goal_first() {
        let events = [
            from_user("Add a --json flag to `kratos list`. Never touch the store."),
            reply("Working on it."),
            from_user("Also keep the old output as the default."),
        ];
        let packet = packet(&events, &no_patch(), Provider::Claude);

        assert!(packet.contains("from claude"));
        assert!(packet.contains(
            "The user's task, word for word:\nAdd a --json flag to `kratos list`. Never touch the store.\n"
        ));
        assert!(packet.contains("- Also keep the old output as the default.\n"));
        assert!(packet.ends_with("reply in two lines: the goal, and your next step."));
        assert!(packet.contains("read_thread"));
    }

    #[test]
    fn commands_show_their_result_and_never_their_output() {
        let events = [
            from_user("Fix the build."),
            command("cargo build", Some(0)),
            command("cargo test\n--nocapture", Some(101)),
            command("cargo fmt", None),
        ];
        let packet = packet(&events, &no_patch(), Provider::Codex);

        assert!(packet.contains("- cargo build (passed, exit 0)\n"));
        assert!(packet.contains("- cargo test (failed, exit 101)\n"));
        assert!(packet.contains("- cargo fmt (result not recorded)\n"));
        assert!(!packet.contains("long output"));
    }

    #[test]
    fn only_the_newest_commands_and_replies_are_kept() {
        let mut events = vec![from_user("Task.")];
        for index in 0..8 {
            events.push(command(&format!("step {index}"), Some(0)));
            events.push(reply(&format!("reply {index}")));
        }
        let packet = packet(&events, &no_patch(), Provider::Codex);

        assert!(!packet.contains("step 2 "));
        assert!(packet.contains("step 3 "));
        assert!(packet.contains("step 7 "));
        assert!(!packet.contains("reply 5"));
        assert!(packet.contains("- reply 6\n- reply 7\n"));
    }

    #[test]
    fn messages_from_kratos_itself_are_not_mistaken_for_the_users_task() {
        let events = [
            ThreadEventBody::MessageQueued {
                message_id: MessageId::new("auto".to_owned()),
                input: vec![MessageInput::Text {
                    text: RequiredText::new("continue").unwrap(),
                }],
                origin: MessageOrigin::Continuation {
                    continuation_id: kratos_protocol::ContinuationId::new("k".to_owned()),
                },
            },
            from_user("The real task."),
        ];
        let packet = packet(&events, &no_patch(), Provider::Claude);

        assert!(packet.contains("word for word:\nThe real task.\n"));
        assert!(!packet.contains("continue\n"));
    }

    const PATCH: &str = "\
diff --git a/src/lib.rs b/src/lib.rs
index 1..2 100644
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,12 +1,9 @@
 pub fn add() {}
-#[test]
-fn adds_two_numbers() {
-    assert_eq!(2, 2);
-}

 #[test]
+#[ignore]
 fn adds_zero() {}
 #[tokio::test]
-async fn old_name() {}
+async fn new_name() {}
diff --git a/tests/test_api.py b/tests/test_api.py
--- a/tests/test_api.py
+++ b/tests/test_api.py
@@ -1,4 +1,5 @@
+@pytest.mark.skip(reason=\"flaky\")
 def test_login():
     pass
-def test_logout():
-    pass
diff --git a/web/app.test.ts b/web/app.test.ts
--- a/web/app.test.ts
+++ b/web/app.test.ts
@@ -1,2 +1,2 @@
-it('renders the list', () => {});
+it.skip('renders the list', () => {});
";

    #[test]
    fn the_packet_names_each_test_that_was_removed_or_skipped() {
        let patch = Patch {
            text: PATCH,
            truncated: false,
            scope: Scope::WholeFolder,
        };
        let packet = packet(&[from_user("Task.")], &patch, Provider::Codex);

        assert!(packet.contains("Tests removed:\n- adds_two_numbers\n- old_name\n- test_logout\n"));
        assert!(
            packet
                .contains("Tests newly skipped:\n- adds_zero\n- renders the list\n- test_login\n")
        );
        assert!(packet.contains("- src/lib.rs +2 -5\n"));
        assert!(packet.contains("- tests/test_api.py +1 -2\n"));
    }

    #[test]
    fn a_renamed_test_counts_as_removed_but_an_untouched_one_does_not() {
        let patch = Patch {
            text: PATCH,
            truncated: false,
            scope: Scope::WholeFolder,
        };
        let packet = packet(&[from_user("Task.")], &patch, Provider::Codex);

        assert!(!packet.contains("- new_name\n"));
        assert!(!packet.contains("- test_login\n- test_logout"));
    }

    #[test]
    fn a_long_thread_fits_the_budget_and_says_what_it_left_out() {
        let mut events = vec![from_user("Keep the public API stable.")];
        for index in 0..300 {
            events.push(from_user(&format!("follow-up {index} {}", "x".repeat(60))));
        }
        let patch: String = (0..400)
            .map(|index| format!("diff --git a/f{index}.rs b/f{index}.rs\n@@ -1 +1 @@\n-a\n+b\n"))
            .collect();
        let patch = Patch {
            text: &patch,
            truncated: true,
            scope: Scope::WholeFolder,
        };
        let packet = packet(&events, &patch, Provider::Claude);

        assert!(packet.len() <= BUDGET_CHARS, "{} chars", packet.len());
        assert!(packet.contains("word for word:\nKeep the public API stable.\n"));
        assert!(packet.contains(&format!("follow-up 299 {}", "x".repeat(60))));
        assert!(!packet.contains("follow-up 0 "));
        assert!(packet.contains("of 300 later messages from the user"));
        assert!(packet.contains("of 400 files changed"));
        assert!(packet.contains("the end of the diff"));
    }

    #[test]
    fn a_thread_with_no_user_message_still_builds_a_packet() {
        let packet = packet(&[], &no_patch(), Provider::Codex);
        assert!(packet.contains("The thread has no message from the user."));
        let _ = ThreadId::new("unused".to_owned());
    }

    fn turn_edited(files: &[&str]) -> ThreadEventBody {
        ThreadEventBody::TurnCompleted {
            turn_id: TurnId::new("turn".to_owned()),
            outcome: TurnOutcome::Completed,
            changes: TurnChanges {
                files: files.iter().map(|file| (*file).to_owned()).collect(),
                edited_since_command: false,
                ran_command: false,
            },
            context: None,
        }
    }

    fn at(seconds: u64, event: ThreadEventBody) -> ThreadEvent {
        ThreadEvent {
            thread_id: ThreadId::new("thread".to_owned()),
            seq: Seq::BEFORE_FIRST,
            at: Timestamp::at(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds)).unwrap(),
            event,
        }
    }

    fn started() -> ThreadEventBody {
        ThreadEventBody::TurnStarted {
            turn_id: TurnId::new("turn".to_owned()),
            origin: TurnOrigin::default(),
        }
    }

    #[test]
    fn files_an_agent_edited_inside_the_folder_count_as_its_work() {
        let events = [
            at(10, started()),
            at(
                20,
                turn_edited(&[r"C:\work\app\src\lib.rs", "tests/api.rs"]),
            ),
            at(30, started()),
            at(
                40,
                turn_edited(&[
                    "./README.md",
                    r"C:\work\other\notes.md",
                    "../outside.rs",
                    r"\\?\c:\WORK\app\docs\a b.md",
                ]),
            ),
        ];

        let work = AgentWork::read(r"C:\work\app", &events);

        for edited in ["src/lib.rs", "tests/api.rs", "README.md", "docs/a b.md"] {
            assert!(work.did(edited, None), "{edited}");
        }
        for elsewhere in ["notes.md", "outside.rs", "../outside.rs", "src/main.rs"] {
            assert!(!work.did(elsewhere, None), "{elsewhere}");
        }
    }

    #[test]
    fn a_file_changed_while_a_turn_ran_counts_and_one_changed_between_turns_does_not() {
        let events = [
            at(10, started()),
            at(20, turn_edited(&[])),
            at(30, started()),
            at(40, turn_edited(&[])),
        ];
        let work = AgentWork::read("/work/app", &events);
        let second = |seconds| Some(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds));

        assert!(work.did("gen.rs", second(15)));
        assert!(work.did("gen.rs", second(40)));
        assert!(!work.did("gen.rs", second(25)));
        assert!(!work.did("gen.rs", second(5)));
        assert!(!work.did("gen.rs", second(41)));
        assert!(!work.did("gen.rs", None));
    }

    #[test]
    fn a_packet_limited_to_agent_edits_says_what_it_leaves_out() {
        let patch = Patch {
            text: PATCH,
            truncated: false,
            scope: Scope::AgentEdits,
        };
        let limited = packet(&[from_user("Task.")], &patch, Provider::Codex);

        assert!(limited.contains("Files the agents changed, lines added"));
        assert!(limited.contains("can include an edit you made during a turn"));
        assert!(limited.contains("git status shows everything uncommitted"));
        let whole = Patch {
            scope: Scope::WholeFolder,
            ..patch
        };
        assert!(!packet(&[from_user("Task.")], &whole, Provider::Codex).contains("git status"));
    }

    #[test]
    fn a_reply_over_several_lines_stays_inside_its_item() {
        let events = [
            from_user("Task."),
            agent(AgentItem::Message {
                id: "m".into(),
                text: "Done.\n\n1. Ran the tests.".into(),
            }),
        ];

        let text = packet(&events, &no_patch(), Provider::Claude);

        assert!(
            text.contains("- Done.\n  \n  1. Ran the tests.\n"),
            "{text}"
        );
    }
}
