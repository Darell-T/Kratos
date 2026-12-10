use std::{cell::RefCell, fs, path::Path, rc::Rc};

use gpui::{Entity, TestAppContext, VisualTestContext};

use super::{Doing, GitEvent, GitTab, Reading, feature_branch};
use crate::cli::run;
use crate::git::{Branch, Head};

fn git(folder: &Path, args: &[&str]) -> String {
    run("git", folder, args).expect("git runs")
}

fn repo() -> tempfile::TempDir {
    let folder = tempfile::tempdir().expect("temp folder");
    let path = folder.path();
    for args in [
        &["init", "--quiet", "--initial-branch=main"][..],
        &["config", "user.name", "Test"],
        &["config", "user.email", "test@example.com"],
        &["config", "commit.gpgsign", "false"],
    ] {
        git(path, args);
    }
    fs::write(path.join("a.txt"), "a\n").unwrap();
    fs::write(path.join("b.txt"), "b\n").unwrap();
    git(path, &["add", "."]);
    git(path, &["commit", "--quiet", "--message", "first"]);
    folder
}

type Heard = Rc<RefCell<Vec<(String, bool)>>>;

fn open<'a>(
    folder: &Path,
    cx: &'a mut TestAppContext,
) -> (Entity<GitTab>, Heard, &'a mut VisualTestContext) {
    cx.executor().allow_parking();
    let project = folder.to_owned();
    let (tab, cx) = cx.add_window_view(|window, cx| GitTab::new(project, window, cx));
    let heard: Heard = Rc::default();
    cx.update(|_, cx| {
        let heard = heard.clone();
        cx.subscribe(&tab, move |_, event: &GitEvent, _| {
            if let GitEvent::Open { diff, undoable } | GitEvent::Changed { diff, undoable } = event
            {
                heard.borrow_mut().push((diff.path.to_string(), *undoable));
            }
        })
        .detach();
    });
    tab.update(cx, |tab, cx| tab.watch(true, cx));
    cx.run_until_parked();
    (tab, heard, cx)
}

fn changed(tab: &Entity<GitTab>, cx: &mut VisualTestContext) -> Vec<String> {
    tab.read_with(cx, |tab, _| match &tab.read {
        Reading::Read(snapshot) => snapshot
            .diffs
            .iter()
            .map(|diff| diff.path.to_string())
            .collect(),
        Reading::Loading => panic!("git has not answered"),
        Reading::Failed(why) => panic!("git failed: {why}"),
    })
}

#[gpui::test]
fn the_tab_lists_what_changed_and_opens_a_files_diff(cx: &mut TestAppContext) {
    let folder = repo();
    fs::write(folder.path().join("a.txt"), "a\nmore\n").unwrap();
    fs::write(folder.path().join("new.txt"), "new\n").unwrap();
    let (tab, heard, cx) = open(folder.path(), cx);
    assert_eq!(changed(&tab, cx), ["a.txt", "new.txt"]);
    assert_eq!(tab.read_with(cx, |tab, _| tab.count()), Some(2));
    tab.update(cx, |tab, cx| {
        tab.open("a.txt".into(), cx);
        tab.open("new.txt".into(), cx);
    });
    assert_eq!(
        *heard.borrow(),
        [("a.txt".to_owned(), true), ("new.txt".to_owned(), false)],
        "a change to a committed file can be undone a stretch at a time; a new file can't"
    );
}

#[gpui::test]
fn commit_takes_the_ticked_files_and_clears_the_message(cx: &mut TestAppContext) {
    let folder = repo();
    let path = folder.path();
    fs::write(path.join("a.txt"), "a changed\n").unwrap();
    fs::write(path.join("b.txt"), "b changed\n").unwrap();
    let (tab, _, cx) = open(path, cx);
    tab.update_in(cx, |tab, window, cx| {
        tab.tick("b.txt".into(), cx);
        tab.message
            .update(cx, |message, cx| message.set_value("Change a", window, cx));
        tab.run(Doing::Commit, window, cx);
    });
    cx.run_until_parked();
    assert_eq!(git(path, &["log", "-1", "--format=%s"]).trim(), "Change a");
    assert_eq!(
        changed(&tab, cx),
        ["b.txt"],
        "the unticked file is still uncommitted"
    );
    assert_eq!(
        tab.read_with(cx, |tab, cx| tab.message.read(cx).value().to_string()),
        ""
    );
}

#[gpui::test]
fn a_new_file_waits_to_be_ticked_before_a_commit_takes_it(cx: &mut TestAppContext) {
    let folder = repo();
    let path = folder.path();
    fs::write(path.join("a.txt"), "a changed\n").unwrap();
    fs::write(path.join("stray.txt"), "not meant for the repo\n").unwrap();
    let (tab, _, cx) = open(path, cx);
    tab.update_in(cx, |tab, window, cx| {
        tab.message
            .update(cx, |message, cx| message.set_value("Change a", window, cx));
        tab.run(Doing::Commit, window, cx);
    });
    cx.run_until_parked();
    assert_eq!(
        changed(&tab, cx),
        ["stray.txt"],
        "the new file was left out"
    );
    tab.update_in(cx, |tab, window, cx| {
        tab.tick("stray.txt".into(), cx);
        tab.message
            .update(cx, |message, cx| message.set_value("Add stray", window, cx));
        tab.run(Doing::Commit, window, cx);
    });
    cx.run_until_parked();
    assert!(changed(&tab, cx).is_empty(), "ticked, it is committed");
}

#[gpui::test]
fn a_commit_needs_a_message(cx: &mut TestAppContext) {
    let folder = repo();
    let path = folder.path();
    fs::write(path.join("a.txt"), "a changed\n").unwrap();
    let (tab, _, cx) = open(path, cx);
    tab.update_in(cx, |tab, window, cx| tab.run(Doing::Commit, window, cx));
    cx.run_until_parked();
    assert_eq!(git(path, &["log", "-1", "--format=%s"]).trim(), "first");
    assert_eq!(changed(&tab, cx), ["a.txt"]);
}

#[gpui::test]
fn undoing_the_only_change_to_a_file_takes_it_off_the_list(cx: &mut TestAppContext) {
    let folder = repo();
    let path = folder.path();
    fs::write(path.join("a.txt"), "a changed\n").unwrap();
    let (tab, _, cx) = open(path, cx);
    let gone = Rc::new(RefCell::new(Vec::new()));
    cx.update(|_, cx| {
        let gone = gone.clone();
        cx.subscribe(&tab, move |_, event: &GitEvent, _| {
            if let GitEvent::Gone(path) = event {
                gone.borrow_mut().push(path.to_string());
            }
        })
        .detach();
    });
    tab.update(cx, |tab, cx| {
        tab.open("a.txt".into(), cx);
        let (diff, _) = tab.diff_of("a.txt").expect("a.txt changed");
        tab.undo(diff, 0, cx);
    });
    cx.run_until_parked();
    assert_eq!(fs::read_to_string(path.join("a.txt")).unwrap().trim(), "a");
    assert!(changed(&tab, cx).is_empty());
    assert_eq!(
        *gone.borrow(),
        ["a.txt"],
        "the sheet is told the diff it shows is gone"
    );
}

#[gpui::test]
fn a_folder_outside_git_says_so(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (tab, _, cx) = open(folder.path(), cx);
    let said = tab.read_with(cx, |tab, _| match &tab.read {
        Reading::Failed(why) => why.to_string(),
        Reading::Loading | Reading::Read(_) => String::new(),
    });
    assert_eq!(said, "This folder isn't a git repository.");
}

#[test]
fn only_a_branch_other_than_the_base_can_open_a_pull_request() {
    let on = |head| Branch {
        head,
        upstream: None,
        ahead: 0,
        behind: 0,
    };
    assert!(feature_branch(
        &on(Head::Branch("fix".into())),
        Some("origin/main")
    ));
    assert!(!feature_branch(
        &on(Head::Branch("main".into())),
        Some("origin/main")
    ));
    assert!(!feature_branch(&on(Head::Branch("fix".into())), None));
    assert!(!feature_branch(&on(Head::Detached), Some("origin/main")));
}
