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

const WORD: &str = r#"[^\s"'`()\[\]{}<>|]+"#;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Link {
    Web(String),
    File {
        path: SharedString,
        line: Option<u32>,
    },
}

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
    let root = folder.canonicalize().ok()?;
    let file = root.join(path).canonicalize().ok()?;
    let inside = file.strip_prefix(&root).ok()?;
    file.is_file().then(|| Link::File {
        path: inside.to_string_lossy().replace('\\', "/").into(),
        line,
    })
}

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

struct CompiledSearch {
    regex: RegexSearch,
    found: Option<Match>,
}

pub(super) struct Search {
    pub(super) query: String,
    compiled: Option<CompiledSearch>,
}

impl Search {
    pub(super) fn new() -> Self {
        Self {
            query: String::new(),
            compiled: None,
        }
    }

    pub(super) fn has_match(&self) -> bool {
        self.compiled
            .as_ref()
            .is_some_and(|compiled| compiled.found.is_some())
    }

    pub(super) fn found_match(&self) -> Option<&Match> {
        self.compiled
            .as_ref()
            .and_then(|compiled| compiled.found.as_ref())
    }

    pub(super) fn retype<T>(&mut self, query: String, term: &Term<T>) {
        self.compiled = (!query.is_empty())
            .then(|| RegexSearch::new(&literal(&query)).ok())
            .flatten()
            .map(|regex| CompiledSearch { regex, found: None });
        self.query = query;
        self.step(Direction::Left, term);
    }

    pub(super) fn step<T>(&mut self, direction: Direction, term: &Term<T>) {
        let Some(compiled) = self.compiled.as_mut() else {
            return;
        };
        let origin = match (&compiled.found, direction) {
            (Some(found), Direction::Left) => found.start().sub(term, Boundary::None, 1),
            (Some(found), Direction::Right) => found.end().add(term, Boundary::None, 1),
            (None, _) => GridPoint::new(term.bottommost_line(), term.last_column()),
        };
        let side = match direction {
            Direction::Left => Side::Left,
            Direction::Right => Side::Right,
        };
        compiled.found = term.search_next(&mut compiled.regex, origin, direction, side, None);
    }

    pub(super) fn in_view<T>(&self, term: &Term<T>) -> Vec<Match> {
        let Some(mut regex) = self
            .compiled
            .as_ref()
            .map(|compiled| compiled.regex.clone())
        else {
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
        if let Some(found) = search.found_match() {
            term.scroll_to_point(*found.start());
        }
        cx.notify();
    }

    pub(super) fn found(&self, session: &Rc<RefCell<Session>>) -> Vec<Match> {
        let Some(search) = &self.search else {
            return Vec::new();
        };
        let session = session.borrow();
        let term = session.term.lock();
        let mut found: Vec<Match> = search.found_match().into_iter().cloned().collect();
        found.extend(
            search
                .in_view(&term)
                .into_iter()
                .filter(|seen| Some(seen) != search.found_match()),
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

    pub(super) fn search_bar(&self, search: &Search, cx: &mut Context<Self>) -> impl IntoElement {
        let missing = !search.query.is_empty() && !search.has_match();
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
    fn links_cannot_escape_the_project_folder() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        fs::create_dir_all(&project).unwrap();
        fs::write(temp.path().join("secret.txt"), "secret").unwrap();
        assert_eq!(link("../secret.txt", &project), None);
        assert_eq!(link("../secret.txt:1", &project), None);
    }

    #[test]
    fn a_search_matches_its_text_exactly_even_with_pattern_characters() {
        assert_eq!(literal("a.b(c)"), r"a\.b\(c\)");
    }
}
