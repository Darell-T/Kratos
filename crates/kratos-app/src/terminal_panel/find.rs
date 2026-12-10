//! Finding things in the terminal's text: the link under the pointer, and what the user searches the history for.

use std::path::Path;

use alacritty_terminal::{
    grid::Dimensions as _,
    index::{Boundary, Column, Direction, Line, Point as GridPoint, Side},
    term::{
        Term,
        search::{Match, RegexIter, RegexSearch},
    },
};
use gpui::{
    Context, InteractiveElement, IntoElement, Keystroke, ParentElement, Pixels, Point,
    SharedString, StatefulInteractiveElement, Styled, div, prelude::FluentBuilder as _, px,
};

use super::{TerminalEvent, TerminalPanel};
use crate::{
    assets::Icon,
    terminal::{Listener, Press, Session},
    theme,
};
use std::{cell::RefCell, rc::Rc};

/// A run of text with no spaces or brackets, which is how a link or a path shows in a terminal.
const WORD: &str = r#"[^\s"'`()\[\]{}<>|]+"#;

/// What Ctrl+click on the terminal's text opens.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Link {
    Web(String),
    /// A project file, by its path from the project's folder, at a line when the text named one.
    File {
        path: SharedString,
        line: Option<u32>,
    },
}

/// The link at `point` and the cells it covers, if the text there is a web address or a file in `folder`.
pub(super) fn link_at<T>(term: &Term<T>, point: GridPoint, folder: &Path) -> Option<(Match, Link)> {
    let mut word = RegexSearch::new(WORD).ok()?;
    let start = GridPoint::new(point.line, Column(0));
    let end = GridPoint::new(point.line, term.last_column());
    let cells = RegexIter::new(start, end, Direction::Right, term, &mut word)
        .find(|found| found.contains(&point))?;
    let text = term.bounds_to_string(*cells.start(), *cells.end());
    Some((cells, link(&text, folder)?))
}

fn link(text: &str, folder: &Path) -> Option<Link> {
    let text = text.trim_end_matches(['.', ',', ';', ':', '!', '?']);
    if text.starts_with("https://") || text.starts_with("http://") {
        return Some(Link::Web(text.to_owned()));
    }
    let (path, line) = with_line(text);
    let file = folder.join(path);
    let inside = file.strip_prefix(folder).ok()?;
    file.is_file().then(|| Link::File {
        path: inside.to_string_lossy().replace('\\', "/").into(),
        line,
    })
}

/// Splits `src/main.rs:12` or `src/main.rs:12:5` into the path and its line.
fn with_line(text: &str) -> (&str, Option<u32>) {
    let mut path = text;
    let mut line = None;
    for _ in 0..2 {
        match path.rsplit_once(':') {
            Some((head, tail)) if !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()) => {
                line = tail.parse().ok();
                path = head;
            }
            _ => break,
        }
    }
    (path, line)
}

/// A search through the terminal's history, with what it last found.
pub(super) struct Search {
    pub(super) query: String,
    pub(super) regex: Option<RegexSearch>,
    pub(super) found: Option<Match>,
}

impl Search {
    pub(super) fn new() -> Self {
        Self {
            query: String::new(),
            regex: None,
            found: None,
        }
    }

    /// Searches again for the query as it now reads, starting from the newest text.
    pub(super) fn retype<T>(&mut self, query: String, term: &Term<T>) {
        self.regex = RegexSearch::new(&literal(&query)).ok();
        self.query = query;
        self.found = None;
        self.step(Direction::Left, term);
    }

    /// Moves to the next match: older text going `Left`, newer going `Right`, wrapping at either end.
    pub(super) fn step<T>(&mut self, direction: Direction, term: &Term<T>) {
        let Some(regex) = self.regex.as_mut().filter(|_| !self.query.is_empty()) else {
            self.found = None;
            return;
        };
        let origin = match (&self.found, direction) {
            (Some(found), Direction::Left) => found.start().sub(term, Boundary::None, 1),
            (Some(found), Direction::Right) => found.end().add(term, Boundary::None, 1),
            (None, _) => GridPoint::new(term.bottommost_line(), term.last_column()),
        };
        let side = match direction {
            Direction::Left => Side::Left,
            Direction::Right => Side::Right,
        };
        self.found = term.search_next(regex, origin, direction, side, None);
    }

    /// Every match on the lines in view, for the grid to light up.
    pub(super) fn in_view<T>(&self, term: &Term<T>) -> Vec<Match> {
        let Some(mut regex) = self.regex.clone().filter(|_| !self.query.is_empty()) else {
            return Vec::new();
        };
        let offset = term.grid().display_offset() as i32;
        let top = GridPoint::new(Line(-offset), Column(0));
        let bottom = GridPoint::new(
            Line(term.screen_lines() as i32 - 1 - offset),
            term.last_column(),
        );
        RegexIter::new(top, bottom, Direction::Right, term, &mut regex)
            .take(500)
            .collect()
    }
}

impl TerminalPanel {
    pub(super) fn open_search(&mut self, cx: &mut Context<Self>) {
        self.search.get_or_insert_with(Search::new);
        cx.notify();
    }

    fn close_search(&mut self, cx: &mut Context<Self>) {
        self.search = None;
        cx.notify();
    }

    /// While the search is open, keys edit and step through it instead of reaching the shell. Says whether the
    /// search took the key. Typed characters still come through the text input, which hands them to the search.
    pub(super) fn search_key(&mut self, keystroke: &Keystroke, cx: &mut Context<Self>) -> bool {
        let Some(search) = &self.search else {
            return false;
        };
        match keystroke.key.as_str() {
            "escape" => self.close_search(cx),
            "enter" if keystroke.modifiers.shift => self.step(Direction::Right, cx),
            "enter" => self.step(Direction::Left, cx),
            "backspace" => {
                let mut query = search.query.clone();
                query.pop();
                self.retype(query, cx);
            }
            _ => match Press::of(keystroke, false) {
                Press::Paste => {
                    if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                        self.search_for(&text, cx);
                    }
                }
                Press::Window | Press::Text | Press::Copy => return false,
                Press::Find | Press::Shell => {}
            },
        }
        cx.stop_propagation();
        true
    }

    /// Adds `text` to what the search looks for.
    pub(super) fn search_for(&mut self, text: &str, cx: &mut Context<Self>) {
        if let Some(search) = &self.search {
            let query = format!("{}{}", search.query, text.replace(['\r', '\n'], " "));
            self.retype(query, cx);
        }
    }

    fn retype(&mut self, query: String, cx: &mut Context<Self>) {
        self.with_search(cx, |search, term| search.retype(query, term));
    }

    fn step(&mut self, direction: Direction, cx: &mut Context<Self>) {
        self.with_search(cx, |search, term| search.step(direction, term));
    }

    /// Changes the search against the shell's text, then scrolls the history to what it found.
    fn with_search(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Search, &Term<Listener>),
    ) {
        let (Some(session), Some(search)) = (self.session(), self.search.as_mut()) else {
            return;
        };
        let session = session.borrow();
        let mut term = session.term.lock();
        change(search, &term);
        if let Some(found) = &search.found {
            term.scroll_to_point(*found.start());
        }
        cx.notify();
    }

    /// The matches to light up: the one the search stopped on, then the rest in view.
    pub(super) fn found(&self, session: &Rc<RefCell<Session>>) -> Vec<Match> {
        let Some(search) = &self.search else {
            return Vec::new();
        };
        let session = session.borrow();
        let term = session.term.lock();
        let mut found: Vec<Match> = search.found.iter().cloned().collect();
        found.extend(
            search
                .in_view(&term)
                .into_iter()
                .filter(|seen| Some(seen) != search.found.as_ref()),
        );
        found
    }

    fn link_under(&self, position: Point<Pixels>) -> Option<(Match, Link)> {
        let session = self.session()?;
        let session = session.borrow();
        let term = session.term.lock();
        let (cell, _) = self.cell_at(position, term.grid().display_offset());
        link_at(&term, cell, &self.folder)
    }

    /// Underlines the link under the pointer while Ctrl is `held`.
    pub(super) fn hover(&mut self, position: Point<Pixels>, held: bool, cx: &mut Context<Self>) {
        let link = held
            .then(|| self.link_under(position))
            .flatten()
            .map(|(cells, _)| cells);
        if link != self.link {
            self.link = link;
            cx.notify();
        }
    }

    /// Opens the link at `position`, if there is one there. Says whether there was.
    pub(super) fn open_link(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) -> bool {
        let Some((_, link)) = self.link_under(position) else {
            return false;
        };
        match link {
            Link::Web(address) => cx.open_url(&address),
            Link::File { path, line } => cx.emit(TerminalEvent::Open { path, line }),
        }
        self.link = None;
        cx.notify();
        true
    }

    /// The magnifier in the header, which opens and closes the search.
    pub(super) fn search_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("search-terminal")
            .size(px(28.))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .rounded(px(7.))
            .when(self.search.is_some(), |button| button.bg(theme::hover()))
            .hover(|style| style.bg(theme::hover()))
            .on_click(cx.listener(|panel, _, window, cx| {
                match panel.search {
                    Some(_) => panel.close_search(cx),
                    None => panel.open_search(cx),
                }
                panel.focus.focus(window, cx);
            }))
            .child(Icon::SEARCH.render(13., theme::text_muted()))
    }

    /// The search's row under the header: what it looks for, whether it found it, and buttons to step and close.
    pub(super) fn search_bar(&self, search: &Search, cx: &mut Context<Self>) -> impl IntoElement {
        let missing = !search.query.is_empty() && search.found.is_none();
        let query = div().flex_1().min_w_0().truncate();
        let query = if search.query.is_empty() {
            query
                .text_color(theme::text_faint())
                .child("Search the terminal")
        } else {
            query
                .text_color(theme::text())
                .child(SharedString::from(search.query.clone()))
        };
        div()
            .h(px(34.))
            .flex_none()
            .px(px(12.))
            .flex()
            .items_center()
            .gap(px(6.))
            .border_b_1()
            .border_color(theme::ink(0.06))
            .text_size(px(12.5))
            .child(Icon::SEARCH.render(13., theme::text_muted()))
            .child(query)
            .when(missing, |bar| {
                bar.child(div().text_color(theme::coral()).child("No matches"))
            })
            .child(bar_button(
                "search-older",
                Icon::ARROW_UP,
                cx,
                |panel, cx| {
                    panel.step(Direction::Left, cx);
                },
            ))
            .child(bar_button(
                "search-newer",
                Icon::ARROW_DOWN,
                cx,
                |panel, cx| {
                    panel.step(Direction::Right, cx);
                },
            ))
            .child(bar_button("search-close", Icon::X, cx, Self::close_search))
    }
}

fn bar_button(
    id: &'static str,
    icon: Icon,
    cx: &mut Context<TerminalPanel>,
    act: impl Fn(&mut TerminalPanel, &mut Context<TerminalPanel>) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .size(px(24.))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .hover(|style| style.bg(theme::hover()))
        .on_click(cx.listener(move |panel, _, window, cx| {
            act(panel, cx);
            panel.focus.focus(window, cx);
        }))
        .child(icon.render(12., theme::text_muted()))
}

/// `query` as a pattern that matches its exact text.
fn literal(query: &str) -> String {
    let mut pattern = String::with_capacity(query.len());
    for c in query.chars() {
        if r"\.+*?()|[]{}^$#&-~".contains(c) {
            pattern.push('\\');
        }
        pattern.push(c);
    }
    pattern
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn a_path_keeps_its_line_and_drops_the_column() {
        assert_eq!(with_line("src/main.rs:12:5"), ("src/main.rs", Some(12)));
        assert_eq!(with_line("src/main.rs:12"), ("src/main.rs", Some(12)));
        assert_eq!(with_line("src/main.rs"), ("src/main.rs", None));
        assert_eq!(with_line(r"C:\work\a.rs"), (r"C:\work\a.rs", None));
    }

    #[test]
    fn web_addresses_and_project_files_are_links_and_other_words_are_not() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path();
        fs::create_dir_all(folder.join("src")).unwrap();
        fs::write(folder.join("src").join("main.rs"), "fn main() {}").unwrap();
        assert_eq!(
            link("https://example.com/a.", folder),
            Some(Link::Web("https://example.com/a".into()))
        );
        assert_eq!(
            link("src/main.rs:3:1:", folder),
            Some(Link::File {
                path: "src/main.rs".into(),
                line: Some(3)
            })
        );
        assert_eq!(link("src/missing.rs", folder), None);
        assert_eq!(link("warning", folder), None);
    }

    #[test]
    fn a_search_matches_its_text_exactly_even_with_pattern_characters() {
        assert_eq!(literal("a.b(c)"), r"a\.b\(c\)");
    }
}
