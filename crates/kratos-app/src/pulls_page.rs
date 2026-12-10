//! The Pull requests page: the pull request states with their counts beside the title, above a table of the pull
//! requests in the chosen state, each with GitHub's own state and check marks, a block per CI check, its size, and a line saying what
//! it is waiting on. It reads them through gh off the window's thread, and when gh is not signed in to GitHub it
//! offers the sign-in, which shows a one-time code to type on github.com.

use std::{
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, ClickEvent, ClipboardItem, Context, Div, Entity, EventEmitter,
    FontWeight, InteractiveElement, IntoElement, ParentElement, Pixels, Point, Render, Rgba,
    ScrollHandle, SharedString, Stateful, StatefulInteractiveElement, Styled, Subscription, Task,
    Window, div, px,
};
use gpui_base::{
    Textarea,
    input::{InputEvent, TextareaState},
};

use crate::{
    assets::Icon,
    cli::CommandError,
    composer,
    frost::frosted,
    github::{self, Account, Gh, SignIn},
    menu,
    pulls::{self, Group, Outcome, PullRequest, Review, State},
    theme,
};

const CHECKS_WIDTH: f32 = 128.;
const SIZE_WIDTH: f32 = 92.;
const UPDATED_WIDTH: f32 = 40.;
/// Past this many checks the bar shows the first ones and a count of the rest.
const MOST_BLOCKS: usize = 12;

/// The click that opens a pull request in a new tab, as the right-click menu names it.
const NEW_TAB_CLICK: &str = if cfg!(target_os = "macos") {
    "Cmd+Click"
} else {
    "Ctrl+Click"
};

mod view;
pub(crate) use view::*;

const SIGNED_OUT: &str = "Sign in to GitHub to see this project's pull requests.";
const EXPIRED: &str = "Your GitHub sign-in has expired. Sign in again to see pull requests.";

/// A pull request as the page lists it: the pull request, its group for the signed-in user, and whether that user is
/// asked to review it.
struct Listed {
    pull: PullRequest,
    group: Group,
    asked_me: bool,
}

/// What the page has to show.
enum Shown {
    /// Not opened yet, so nothing has been read.
    Unread,
    Loading(&'static str),
    SignedOut(&'static str),
    /// Waiting for the user to type `code` at `url`.
    SigningIn {
        code: SharedString,
        url: String,
        gh: Gh,
    },
    Failed(SharedString),
    Listed(Vec<Listed>),
}

/// The state the user has chosen, which picks the pull requests the table lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Filter {
    Open,
    Failed,
    Running,
    Ready,
    Drafts,
    Merged,
    Closed,
}

impl Filter {
    const ALL: [Self; 7] = [
        Self::Open,
        Self::Failed,
        Self::Running,
        Self::Ready,
        Self::Drafts,
        Self::Merged,
        Self::Closed,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Open => "All open",
            Self::Failed => "Checks failed",
            Self::Running => "Checks running",
            Self::Ready => "Ready to merge",
            Self::Drafts => "Drafts",
            Self::Merged => "Merged",
            Self::Closed => "Closed",
        }
    }

    fn mark(self) -> (Icon, Rgba) {
        match self {
            Self::Open => (Icon::PR_OPEN, theme::green()),
            Self::Failed => (Icon::CHECK_FAILED, theme::coral()),
            Self::Running => (Icon::CHECK_RUNNING, running_color()),
            Self::Ready => (Icon::CHECK_PASSED, theme::green()),
            Self::Drafts => (Icon::PR_DRAFT, theme::text_muted()),
            Self::Merged => (Icon::PR_MERGED, merged_color()),
            Self::Closed => (Icon::PR_CLOSED, theme::coral()),
        }
    }

    fn holds(self, pull: &PullRequest) -> bool {
        match pull.state {
            State::Merged => self == Self::Merged,
            State::Closed => self == Self::Closed,
            State::Open => self == Self::Open || Some(self) == Self::standing(pull),
        }
    }

    /// Where an open pull request stands besides being open. One waiting on a review stands nowhere else.
    fn standing(pull: &PullRequest) -> Option<Self> {
        if pull.draft {
            Some(Self::Drafts)
        } else if pull.count(Outcome::Failed) > 0 {
            Some(Self::Failed)
        } else if pull.count(Outcome::Running) > 0 {
            Some(Self::Running)
        } else if matches!(pull.review, Review::ChangesRequested | Review::Required) {
            None
        } else {
            Some(Self::Ready)
        }
    }
}

pub(crate) fn running_color() -> Rgba {
    theme::dark_or_light(0x8FB3E8, 0x3366B0)
}

pub(crate) fn merged_color() -> Rgba {
    theme::dark_or_light(0xB39DEB, 0x7A52C7)
}

/// Where the user asked to see a pull request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Opening {
    /// In place of the list, which going back returns to: a click.
    Here,
    /// In a new tab behind this one, so the list stays to pick more: Ctrl+click (Cmd+click on macOS), a middle
    /// click, or the right-click menu.
    Behind,
    /// In a new tab that comes to the front: dropped on the tab bar.
    InFront,
}

pub(crate) struct OpenPull {
    pub(crate) pull: PullRequest,
    pub(crate) opening: Opening,
}

impl EventEmitter<OpenPull> for PullsPage {}

/// A pull request being dragged from the list, to drop on the tab bar.
#[derive(Clone)]
pub(crate) struct DraggedPull(pub(crate) PullRequest);

impl Render for DraggedPull {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let (icon, color) = state_mark(&self.0);
        div()
            .max_w(px(320.))
            .h(px(30.))
            .px(px(10.))
            .flex()
            .items_center()
            .gap(px(8.))
            .rounded(px(8.))
            .border_1()
            .border_color(theme::glass_rim())
            .bg(theme::floating())
            .text_size(px(12.5))
            .text_color(theme::text())
            .child(icon.render(14., color))
            .child(div().min_w_0().truncate().child(self.0.title.clone()))
    }
}

pub(crate) struct PullsPage {
    folder: PathBuf,
    shown: Shown,
    filter: Filter,
    /// The pull requests some tab shows now, which the list dims.
    in_tabs: Vec<u32>,
    /// The pull request whose right-click menu is open, and where the pointer was.
    menu: Option<(PullRequest, Point<Pixels>)>,
    table_scroll: ScrollHandle,
    /// Narrows the list to pull requests whose title, number, branch, or author holds what is typed.
    search: Entity<TextareaState>,
    _search_changed: Subscription,
    /// The read or sign-in under way. A newer one replaces it, so a stale answer never lands.
    work: Option<Task<()>>,
}

/// What reading the project's pull requests found.
enum Read {
    SignedOut(&'static str),
    Listed(Vec<Listed>),
}

/// Reads who gh is signed in as, then the repository's pull requests, sorted by group and then newest change first.
fn read(folder: &Path) -> Result<Read, CommandError> {
    let me = match github::account()? {
        Account::SignedIn(me) => me,
        Account::SignedOut => return Ok(Read::SignedOut(SIGNED_OUT)),
        Account::Expired(_) => return Ok(Read::SignedOut(EXPIRED)),
    };
    let mut listed: Vec<Listed> = pulls::all(folder)?
        .into_iter()
        .map(|pull| Listed {
            group: pull.group(&me),
            asked_me: pull.reviewers.contains(&me),
            pull,
        })
        .collect();
    sort(&mut listed);
    Ok(Read::Listed(listed))
}

/// Puts open pull requests in their groups and every pull request newest change first. Groups say what waits on the
/// user, so a merged or closed pull request has none.
fn sort(listed: &mut [Listed]) {
    listed.sort_by(|one, other| {
        let waits = |each: &Listed| (each.pull.state == State::Open).then_some(each.group);
        waits(one)
            .cmp(&waits(other))
            .then_with(|| other.pull.updated.cmp(&one.pull.updated))
    });
}

/// Whether `pull` holds `query` in its title, number, branch, or author, ignoring case. An empty query holds them all.
fn matches(pull: &PullRequest, query: &str) -> bool {
    let query = query.trim().to_lowercase();
    let number = query.strip_prefix('#').unwrap_or(&query);
    [&pull.title, &pull.branch, &pull.author]
        .iter()
        .any(|field| field.to_lowercase().contains(&query))
        || pull.number.to_string() == number
}

impl PullsPage {
    pub(crate) fn new(folder: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| {
            let mut state = TextareaState::new(window, cx)
                .auto_grow(1, 1)
                .placeholder("Search pull requests");
            state.set_editor_style(composer::editor_style());
            state
        });
        let search_changed = cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        Self {
            folder,
            shown: Shown::Unread,
            filter: Filter::Open,
            in_tabs: Vec::new(),
            menu: None,
            table_scroll: ScrollHandle::new(),
            search,
            _search_changed: search_changed,
            work: None,
        }
    }

    fn query(&self, cx: &Context<Self>) -> String {
        self.search.read(cx).value().to_string()
    }

    /// Tells the list which pull requests the tabs show, so it can dim them.
    pub(crate) fn set_in_tabs(&mut self, numbers: Vec<u32>, cx: &mut Context<Self>) {
        if self.in_tabs != numbers {
            self.in_tabs = numbers;
            cx.notify();
        }
    }

    fn open(&mut self, pull: PullRequest, opening: Opening, cx: &mut Context<Self>) {
        self.menu = None;
        cx.emit(OpenPull { pull, opening });
    }

    fn menu(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let (pull, at) = self.menu.clone()?;
        let item = |id: &'static str, name: &'static str, keys: Option<&'static str>, opening| {
            let pull = pull.clone();
            menu::item(id)
                .on_click(cx.listener(move |page, _, _, cx| page.open(pull.clone(), opening, cx)))
                .child(div().flex_1().child(name))
                .children(keys.map(menu::shortcut))
                .into_any_element()
        };
        Some(menu::at_pointer(
            "pull-menu",
            at,
            220.,
            cx.listener(|page, _, _, cx| {
                page.menu = None;
                cx.notify();
            }),
            [
                item("open-here", "Open", None, Opening::Here),
                item(
                    "open-in-new-tab",
                    "Open in new tab",
                    Some(NEW_TAB_CLICK),
                    Opening::Behind,
                ),
            ],
        ))
    }

    /// Reads the pull requests the first time the page is opened.
    pub(crate) fn opened(&mut self, cx: &mut Context<Self>) {
        if matches!(self.shown, Shown::Unread) {
            self.load(cx);
        }
    }

    /// Moves the page to another project folder, read again the next time it opens.
    pub(crate) fn set_folder(&mut self, folder: PathBuf) {
        self.cancel_sign_in();
        self.folder = folder;
        self.shown = Shown::Unread;
        self.work = None;
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        self.cancel_sign_in();
        self.shown = Shown::Loading("Reading pull requests…");
        let folder = self.folder.clone();
        self.work = Some(cx.spawn(async move |page, cx| {
            let found = cx
                .background_executor()
                .spawn(async move { read(&folder) })
                .await;
            page.update(cx, |page, cx| {
                page.shown = match found {
                    Ok(Read::SignedOut(why)) => Shown::SignedOut(why),
                    Ok(Read::Listed(listed)) => Shown::Listed(listed),
                    Err(error) => Shown::Failed(pulls::explain(&error).into()),
                };
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Asks GitHub for a one-time code, shows it, and reads the pull requests once the user has typed it.
    fn sign_in(&mut self, cx: &mut Context<Self>) {
        self.shown = Shown::Loading("Asking GitHub for a code…");
        self.work = Some(cx.spawn(async move |page, cx| {
            let started = cx
                .background_executor()
                .spawn(async { SignIn::start() })
                .await;
            let sign_in = match started {
                Ok(sign_in) => sign_in,
                Err(error) => {
                    page.update(cx, |page, cx| page.fail(&error, cx)).ok();
                    return;
                }
            };
            page.update(cx, |page, cx| {
                page.shown = Shown::SigningIn {
                    code: sign_in.code.clone().into(),
                    url: sign_in.url.clone(),
                    gh: sign_in.gh(),
                };
                cx.notify();
            })
            .ok();
            let finished = cx
                .background_executor()
                .spawn(async move { sign_in.finish() })
                .await;
            page.update(cx, |page, cx| match finished {
                Ok(()) => page.load(cx),
                Err(error) => page.fail(&error, cx),
            })
            .ok();
        }));
        cx.notify();
    }

    fn fail(&mut self, error: &CommandError, cx: &mut Context<Self>) {
        self.shown = Shown::Failed(pulls::explain(error).into());
        cx.notify();
    }

    fn cancel_sign_in(&mut self) {
        if let Shown::SigningIn { gh, .. } = &self.shown {
            gh.cancel();
        }
    }

    fn stop_signing_in(&mut self, cx: &mut Context<Self>) {
        self.cancel_sign_in();
        self.work = None;
        self.shown = Shown::SignedOut(SIGNED_OUT);
        cx.notify();
    }

    fn header(&self, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .items_center()
            .gap(px(2.))
            .child(
                div()
                    .mr(px(14.))
                    .text_size(px(15.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Pull requests"),
            )
            .when_some(self.listed(), |header, listed| {
                header.child(self.filters(listed, cx))
            })
            .child(div().flex_1())
            .when(self.listed().is_some(), |header| {
                header.child(
                    div()
                        .w(px(220.))
                        .h(px(30.))
                        .mr(px(8.))
                        .px(px(10.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .rounded(px(8.))
                        .bg(theme::on_glass())
                        .child(Icon::SEARCH.render(13., theme::text_muted()))
                        .child(div().flex_1().min_w_0().child(Textarea::new(&self.search))),
                )
            })
            .child(
                button("refresh", Some(Icon::RETRY), "Refresh")
                    .on_click(cx.listener(|page, _, _, cx| page.load(cx))),
            )
    }

    fn body(&self, cx: &mut Context<Self>) -> AnyElement {
        match &self.shown {
            Shown::Unread => div().into_any_element(),
            Shown::Loading(what) => notice(*what).into_any_element(),
            Shown::SignedOut(why) => notice(*why)
                .child(
                    button("sign-in", None, "Sign in to GitHub")
                        .on_click(cx.listener(|page, _, _, cx| page.sign_in(cx))),
                )
                .into_any_element(),
            Shown::SigningIn { code, url, .. } => {
                code_card(code.clone(), url.clone(), cx).into_any_element()
            }
            Shown::Failed(why) => notice(why)
                .child(
                    button("retry", Some(Icon::RETRY), "Try again")
                        .on_click(cx.listener(|page, _, _, cx| page.load(cx))),
                )
                .into_any_element(),
            Shown::Listed(listed) => frosted(12., self.table(listed, cx)).into_any_element(),
        }
    }

    fn listed(&self) -> Option<&[Listed]> {
        match &self.shown {
            Shown::Listed(listed) => Some(listed),
            _ => None,
        }
    }

    /// A mark, name, and count per state, beside the title, counting what the search finds. A state with nothing in it
    /// is left out, unless it is chosen or is all the open ones.
    fn filters(&self, listed: &[Listed], cx: &mut Context<Self>) -> Div {
        let query = self.query(cx);
        let item = |filter: Filter| {
            let count = listed
                .iter()
                .filter(|each| filter.holds(&each.pull) && matches(&each.pull, &query))
                .count();
            let chosen = filter == self.filter;
            if count == 0 && !chosen && filter != Filter::Open {
                return None;
            }
            let (icon, color) = filter.mark();
            let item = div()
                .id(filter.name())
                .h(px(28.))
                .px(px(8.))
                .flex()
                .items_center()
                .gap(px(6.))
                .rounded(px(7.))
                .cursor_pointer()
                .text_color(theme::text_muted())
                .map(|item| {
                    if chosen {
                        item.bg(theme::hover()).text_color(theme::text())
                    } else {
                        item.hover(|style| style.bg(theme::on_glass()))
                    }
                })
                .on_click(cx.listener(move |page, _, _, cx| {
                    page.filter = filter;
                    cx.notify();
                }))
                .child(icon.render(14., color))
                .child(filter.name())
                .child(
                    div()
                        .text_color(theme::text_faint())
                        .child(count.to_string()),
                );
            Some(item.into_any_element())
        };
        let [open, failed, running, ready, drafts, merged, closed] = Filter::ALL;
        let finished: Vec<AnyElement> = [merged, closed].into_iter().filter_map(item).collect();
        div()
            .flex()
            .items_center()
            .gap(px(2.))
            .children(
                [open, failed, running, ready, drafts]
                    .into_iter()
                    .filter_map(item),
            )
            .when(!finished.is_empty(), |filters| {
                filters
                    .child(div().w(px(1.)).h(px(16.)).mx(px(6.)).bg(theme::divider()))
                    .children(finished)
            })
    }

    fn table(&self, listed: &[Listed], cx: &mut Context<Self>) -> Stateful<Div> {
        let now = now();
        let query = self.query(cx);
        let shown: Vec<&Listed> = listed
            .iter()
            .filter(|each| self.filter.holds(&each.pull) && matches(&each.pull, &query))
            .collect();
        let mut rows = Vec::new();
        let mut last = None;
        for each in &shown {
            if self.filter == Filter::Open && last != Some(each.group) {
                rows.push(group_heading(each.group).into_any_element());
                last = Some(each.group);
            }
            let in_tab = self.in_tabs.contains(&each.pull.number);
            rows.push(row(each, now, in_tab, cx).into_any_element());
        }
        if shown.is_empty() {
            let empty = if query.trim().is_empty() {
                "No pull requests here.".to_owned()
            } else {
                format!("No pull requests here match “{}”.", query.trim())
            };
            rows.push(notice(empty).p(px(12.)).into_any_element());
        }
        div()
            .id("pull-table")
            .flex_1()
            .min_h_0()
            .mx(px(-12.))
            .overflow_y_scroll()
            .track_scroll(&self.table_scroll)
            .child(table_heading())
            .children(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pulls::Check;

    fn pull(state: State, checks: &[(&str, Outcome)], review: Review) -> PullRequest {
        PullRequest {
            number: 1,
            title: "Theme dropdown".into(),
            author: "sam".into(),
            branch: "theme-dropdown".into(),
            base: "main".into(),
            state,
            draft: false,
            review,
            checks: checks
                .iter()
                .map(|&(name, outcome)| Check {
                    name: name.into(),
                    outcome,
                })
                .collect(),
            added: 0,
            removed: 0,
            updated: String::new(),
            url: String::new(),
            reviewers: Vec::new(),
        }
    }

    #[test]
    fn search_finds_a_pull_request_by_title_number_branch_or_author_in_any_case() {
        let theme = pull(State::Open, &[], Review::None);
        for query in ["", "  ", "DROPDOWN", "#1", "1", "theme-drop", "Sam"] {
            assert!(matches(&theme, query), "{query:?} finds it");
        }
        for query in ["#12", "11", "kim", "dark mode"] {
            assert!(!matches(&theme, query), "{query:?} does not");
        }
    }

    fn listed(pull: PullRequest, asked_me: bool) -> Listed {
        Listed {
            pull,
            group: Group::Others,
            asked_me,
        }
    }

    #[test]
    fn open_pull_requests_go_by_group_and_finished_ones_newest_first() {
        let at = |number, state, group, updated: &str| Listed {
            pull: PullRequest {
                number,
                updated: updated.into(),
                ..pull(state, &[], Review::None)
            },
            group,
            asked_me: false,
        };
        let mut listed = vec![
            at(1, State::Merged, Group::NeedsYou, "2026-11-20T00:00:00Z"),
            at(2, State::Merged, Group::Others, "2026-11-28T00:00:00Z"),
            at(3, State::Open, Group::Others, "2026-11-30T00:00:00Z"),
            at(4, State::Open, Group::NeedsYou, "2026-11-01T00:00:00Z"),
        ];
        sort(&mut listed);
        let numbers: Vec<u32> = listed.iter().map(|each| each.pull.number).collect();
        assert_eq!(numbers, [2, 1, 4, 3]);
    }

    #[test]
    fn github_times_read_as_seconds_since_1970() {
        assert_eq!(seconds_since_1970("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(seconds_since_1970("1970-01-02T00:00:01Z"), Some(86_401));
        assert_eq!(
            seconds_since_1970("2024-02-29T00:00:00Z"),
            Some(1_709_164_800)
        );
        assert_eq!(seconds_since_1970("yesterday"), None);
    }

    #[test]
    fn ages_read_the_way_a_table_says_them() {
        let then = "2026-11-28T16:17:30Z";
        let at = seconds_since_1970(then).unwrap();
        assert_eq!(ago(then, at + 30), "now");
        assert_eq!(ago(then, at + 5 * 60), "5m");
        assert_eq!(ago(then, at + 3 * 3_600), "3h");
        assert_eq!(ago(then, at + 2 * 86_400), "2d");
        assert_eq!(ago(then, at + 120 * 86_400), "4mo");
        assert_eq!(ago("not a time", at), "");
    }

    #[test]
    fn each_filter_holds_only_its_state() {
        use Outcome::{Failed, Passed, Running};
        let failing = pull(
            State::Open,
            &[("Rust", Passed), ("Lint", Failed)],
            Review::None,
        );
        let running = pull(State::Open, &[("Rust", Running)], Review::None);
        let ready = pull(State::Open, &[("Rust", Passed)], Review::Approved);
        let waiting = pull(State::Open, &[("Rust", Passed)], Review::Required);
        let merged = pull(State::Merged, &[("Rust", Passed)], Review::Approved);
        let held_by = |each: &PullRequest| -> Vec<Filter> {
            Filter::ALL
                .into_iter()
                .filter(|filter| filter.holds(each))
                .collect()
        };
        assert_eq!(held_by(&failing), [Filter::Open, Filter::Failed]);
        assert_eq!(held_by(&running), [Filter::Open, Filter::Running]);
        assert_eq!(held_by(&ready), [Filter::Open, Filter::Ready]);
        assert_eq!(held_by(&waiting), [Filter::Open], "a review is still owed");
        assert_eq!(held_by(&merged), [Filter::Merged]);
    }

    #[test]
    fn the_note_names_what_a_pull_request_waits_on() {
        use Outcome::{Failed, Passed, Running};
        let note_of = |pull, asked_me| note(&listed(pull, asked_me)).map(|(note, _)| note);
        assert_eq!(
            note_of(
                pull(
                    State::Open,
                    &[("Lint", Failed), ("Rust", Passed), ("macOS", Failed)],
                    Review::None
                ),
                false
            ),
            Some("Lint and macOS failed".into())
        );
        assert_eq!(
            note_of(
                pull(
                    State::Open,
                    &[("Rust", Passed), ("macOS", Running)],
                    Review::None
                ),
                false
            ),
            Some("1 of 2 checks running".into())
        );
        assert_eq!(
            note_of(
                pull(State::Open, &[("Rust", Passed)], Review::Required),
                true
            ),
            Some("Waiting for your review".into())
        );
        assert_eq!(
            note_of(pull(State::Merged, &[], Review::Approved), false),
            None,
            "its merged mark already says it"
        );
        assert_eq!(
            listing(&["Lint", "macOS", "Docs", "Linux"]),
            "Lint, macOS and 2 more"
        );
    }
}
