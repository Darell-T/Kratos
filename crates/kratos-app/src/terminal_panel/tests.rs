//! The panel against a real shell in GPUI's headless test window: keys go in the way a keyboard sends them, and
//! the checks read what the shell printed back.

use std::{
    thread,
    time::{Duration, Instant},
};

use alacritty_terminal::{
    grid::Dimensions as _,
    index::{Column, Line, Point as GridPoint},
};
use std::{cell::RefCell, rc::Rc};

use gpui::{
    Entity, EntityInputHandler as _, Modifiers, MouseButton, TestAppContext, VisualTestContext,
    point, px,
};

use super::{LINE_HEIGHT, TerminalEvent, TerminalPanel};
use crate::{
    code::CodeStyle,
    terminal::{self, ShellKind},
    theme::Appearance,
};

/// A shell that starts fast and echoes what it is given.
fn shell() -> ShellKind {
    terminal::shells()
        .into_iter()
        .find(|shell| ["Command Prompt", "bash", "sh", "zsh"].contains(&shell.name))
        .expect("a test machine has cmd or a POSIX shell")
}

fn screen(panel: &Entity<TerminalPanel>, cx: &mut VisualTestContext) -> String {
    panel.read_with(cx, |panel, _| {
        let session = panel.session().expect("the shell runs");
        let session = session.borrow();
        let term = session.term.lock();
        let bottom = term.screen_lines() as i32 - 1;
        term.bounds_to_string(
            GridPoint::new(Line(-(term.history_size() as i32)), Column(0)),
            GridPoint::new(Line(bottom), term.last_column()),
        )
    })
}

/// Lets the shell answer until `done` holds for what it printed, or fails after a while.
fn wait_for(
    panel: &Entity<TerminalPanel>,
    cx: &mut VisualTestContext,
    what: &str,
    done: impl Fn(&str) -> bool,
) {
    let started = Instant::now();
    loop {
        cx.run_until_parked();
        let shown = screen(panel, cx);
        if done(&shown) {
            return;
        }
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "waited for {what}; the terminal shows:\n{shown}"
        );
        thread::sleep(Duration::from_millis(50));
    }
}

fn open(cx: &mut TestAppContext) -> (Entity<TerminalPanel>, &mut VisualTestContext) {
    let folder = std::env::current_dir().expect("the tests run in a folder");
    // The shell answers on its own reader thread, which the test scheduler would otherwise reject.
    cx.executor().allow_parking();
    let (panel, cx) = cx.add_window_view(|_, cx| {
        let mut panel = TerminalPanel::new(folder, &CodeStyle::kratos(Appearance::Dark), cx);
        panel.start(&shell(), cx);
        panel
    });
    cx.update(|window, cx| panel.read(cx).focus.clone().focus(window, cx));
    wait_for(&panel, cx, "the prompt", |shown| {
        shown.contains('>') || shown.contains('$')
    });
    (panel, cx)
}

#[gpui::test]
fn typed_text_and_what_an_input_method_commits_reach_the_shell(cx: &mut TestAppContext) {
    let (panel, cx) = open(cx);
    cx.simulate_input("echo kratos-");
    panel.update_in(cx, |panel, window, cx| {
        panel.replace_and_mark_text_in_range(None, "nihon", None, window, cx);
    });
    cx.run_until_parked();
    assert_eq!(
        panel.read_with(cx, |panel, _| panel.composing.clone()),
        Some("nihon".into())
    );
    assert!(
        !screen(&panel, cx).contains("nihon"),
        "the shell sees nothing until the input method commits"
    );
    panel.update_in(cx, |panel, window, cx| {
        panel.replace_text_in_range(None, "日本", window, cx);
    });
    assert_eq!(
        panel.read_with(cx, |panel, _| panel.composing.clone()),
        None
    );
    cx.simulate_keystrokes("enter");
    wait_for(&panel, cx, "the echoed line", |shown| {
        shown.matches("kratos-日本").count() >= 2
    });
}

#[gpui::test]
fn the_search_finds_printed_text_and_typing_goes_to_it_not_the_shell(cx: &mut TestAppContext) {
    let (panel, cx) = open(cx);
    cx.simulate_input("echo needle-one");
    cx.simulate_keystrokes("enter");
    wait_for(&panel, cx, "the echo", |shown| {
        shown.matches("needle-one").count() >= 2
    });
    cx.simulate_keystrokes("ctrl-shift-f");
    cx.simulate_input("needle");
    let (query, found) = panel.read_with(cx, |panel, _| {
        let search = panel
            .search
            .as_ref()
            .expect("Ctrl+Shift+F opens the search");
        (search.query.clone(), search.found.clone())
    });
    assert_eq!(query, "needle");
    let found = found.expect("the search found the echoed word");
    assert_eq!(
        found.end().column.0 - found.start().column.0 + 1,
        "needle".len()
    );
    let before = screen(&panel, cx);
    cx.simulate_keystrokes("escape");
    assert!(panel.read_with(cx, |panel, _| panel.search.is_none()));
    assert_eq!(
        before.matches("needle").count(),
        screen(&panel, cx).matches("needle").count(),
        "what the search typed never reached the shell"
    );
}

#[gpui::test]
fn ctrl_click_on_a_printed_path_opens_the_file_at_its_line(cx: &mut TestAppContext) {
    let (panel, cx) = open(cx);
    let opened = Rc::new(RefCell::new(Vec::new()));
    cx.update(|_, cx| {
        let opened = opened.clone();
        cx.subscribe(&panel, move |_, event: &TerminalEvent, _| {
            if let TerminalEvent::Open { path, line } = event {
                opened.borrow_mut().push((path.to_string(), *line));
            }
        })
        .detach();
    });
    cx.simulate_input("echo src/main.rs:5");
    cx.simulate_keystrokes("enter");
    wait_for(&panel, cx, "the printed path", |shown| {
        shown.lines().any(|line| line.trim() == "src/main.rs:5")
    });
    let at = panel.read_with(cx, |panel, _| {
        let session = panel.session().expect("the shell runs");
        let session = session.borrow();
        let term = session.term.lock();
        let row = (0..term.screen_lines() as i32)
            .find(|&row| {
                let line = Line(row);
                let text = term.bounds_to_string(
                    GridPoint::new(line, Column(0)),
                    GridPoint::new(line, term.last_column()),
                );
                text.trim() == "src/main.rs:5"
            })
            .expect("the path is on screen");
        let grid = panel.grid.get();
        let cell = panel.cell.get();
        point(
            grid.origin.x + px(cell * 3.5),
            grid.origin.y + px(LINE_HEIGHT * (row as f32 + 0.5)),
        )
    });
    cx.simulate_mouse_move(at, None, Modifiers::secondary_key());
    assert!(
        panel.read_with(cx, |panel, _| panel.link.is_some()),
        "holding Ctrl over the path underlines it"
    );
    cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::secondary_key());
    assert_eq!(*opened.borrow(), [("src/main.rs".to_owned(), Some(5))]);
}
