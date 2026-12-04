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

impl Render for PullsPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(16.))
            .px(px(24.))
            .py(px(20.))
            .text_size(px(13.))
            .child(self.header(cx))
            .child(self.body(cx))
            .children(self.menu(cx))
    }
}

pub(crate) fn panel() -> Div {
    div()
        .rounded(px(12.))
        .border_1()
        .border_color(theme::glass_rim())
        .bg(theme::card())
}

pub(crate) fn notice(text: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .flex_col()
        .items_start()
        .gap(px(12.))
        .text_color(theme::text_muted())
        .child(text.into())
}

pub(crate) fn button(id: &'static str, icon: Option<Icon>, label: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(30.))
        .px(px(12.))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .rounded(px(8.))
        .cursor_pointer()
        .bg(theme::on_glass())
        .text_color(theme::text_soft())
        .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
        .when_some(icon, |button, icon| {
            button.child(icon.render(13., theme::text_muted()))
        })
        .child(label)
}

/// The one-time code to type on GitHub, with buttons to copy it, open the page, and cancel.
fn code_card(code: SharedString, url: String, cx: &mut Context<PullsPage>) -> Div {
    let copied = code.clone();
    panel()
        .w(px(320.))
        .p(px(16.))
        .flex()
        .flex_col()
        .gap(px(10.))
        .child(
            div()
                .text_color(theme::text_muted())
                .child("Type this code on GitHub"),
        )
        .child(
            div()
                .font_family(theme::MONO_FONT)
                .text_size(px(22.))
                .child(code),
        )
        .child(
            div()
                .flex()
                .gap(px(6.))
                .child(
                    button("copy-code", Some(Icon::COPY), "Copy").on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copied.to_string()));
                    }),
                )
                .child(
                    button("open-github", None, "Open GitHub")
                        .on_click(move |_, _, cx| cx.open_url(&url)),
                )
                .child(
                    button("cancel-sign-in", None, "Cancel")
                        .on_click(cx.listener(|page, _, _, cx| page.stop_signing_in(cx))),
                ),
        )
        .child(
            div()
                .text_size(px(12.))
                .text_color(theme::text_faint())
                .child("Waiting for GitHub…"),
        )
}

/// A table line: the state column, the title, then the checks, size and update columns.
fn columns(state: impl IntoElement, title: impl IntoElement, rest: [AnyElement; 3]) -> Div {
    let [checks, size, updated] = rest;
    div()
        .px(px(12.))
        .flex()
        .items_center()
        .gap(px(12.))
        .child(div().w(px(16.)).flex_none().child(state))
        .child(div().flex_1().min_w_0().child(title))
        .child(div().w(px(CHECKS_WIDTH)).flex_none().child(checks))
        .child(div().w(px(SIZE_WIDTH)).flex_none().child(size))
        .child(
            div()
                .w(px(UPDATED_WIDTH))
                .flex_none()
                .flex()
                .justify_end()
                .child(updated),
        )
}

fn table_heading() -> Div {
    let label = |text: &'static str| div().child(text).into_any_element();
    columns(
        div(),
        "Title",
        [label("Checks"), label("Size"), label("Updated")],
    )
    .h(px(28.))
    .text_size(px(11.5))
    .text_color(theme::text_faint())
}

fn group_heading(group: Group) -> Div {
    div()
        .px(px(12.))
        .pt(px(10.))
        .pb(px(2.))
        .text_size(px(11.5))
        .text_color(theme::text_faint())
        .child(match group {
            Group::NeedsYou => "Needs you",
            Group::Yours => "Yours",
            Group::Others => "Others",
            Group::Drafts => "Drafts",
        })
}

/// A pull request's mark: GitHub's symbol for its state.
pub(crate) fn state_mark(pull: &PullRequest) -> (Icon, Rgba) {
    match pull.state {
        State::Merged => (Icon::PR_MERGED, merged_color()),
        State::Closed => (Icon::PR_CLOSED, theme::coral()),
        State::Open if pull.draft => (Icon::PR_DRAFT, theme::text_muted()),
        State::Open => (Icon::PR_OPEN, theme::green()),
    }
}

/// How its checks stand overall, as GitHub marks it, if it has any.
pub(crate) fn checks_mark(pull: &PullRequest) -> Option<(Icon, Rgba)> {
    if pull.count(Outcome::Failed) > 0 {
        Some((Icon::CHECK_FAILED, theme::coral()))
    } else if pull.count(Outcome::Running) > 0 {
        Some((Icon::CHECK_RUNNING, running_color()))
    } else if pull.checks.is_empty() {
        None
    } else {
        Some((Icon::CHECK_PASSED, theme::green()))
    }
}

/// A pull request's row. One a tab shows already is dimmed. A click opens it here, Ctrl+click or a middle click opens
/// it in a tab behind this one, a right click offers both, and it can be dragged onto the tab bar.
fn row(each: &Listed, now: i64, in_tab: bool, cx: &mut Context<PullsPage>) -> Stateful<Div> {
    let pull = &each.pull;
    let (icon, color) = state_mark(pull);
    let (clicked, other_click) = (pull.clone(), pull.clone());
    let title = div()
        .flex()
        .flex_col()
        .child(
            div()
                .flex()
                .gap(px(6.))
                .child(div().min_w_0().truncate().child(pull.title.clone()))
                .child(
                    div()
                        .flex_none()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(11.))
                        .text_color(theme::text_muted())
                        .child(format!("#{}", pull.number)),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .text_size(px(11.5))
                .text_color(theme::text_muted())
                .children(
                    note(each).map(|(note, color)| div().flex_none().text_color(color).child(note)),
                )
                .child(
                    div()
                        .flex_none()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(11.))
                        .child(pull.branch.clone()),
                )
                .child(div().flex_none().child(format!("into {} by", pull.base)))
                .child(github::avatar(&pull.author, 18.))
                .child(div().min_w_0().truncate().child(pull.author.clone())),
        );
    columns(
        icon.render(15., color),
        title,
        [
            checks(pull).into_any_element(),
            size(pull).into_any_element(),
            div()
                .text_color(theme::text_muted())
                .child(ago(&pull.updated, now))
                .into_any_element(),
        ],
    )
    .id(("pull", pull.number as usize))
    .py(px(7.))
    .border_t_1()
    .border_color(theme::divider())
    .cursor_pointer()
    .hover(|style| style.bg(theme::on_glass()))
    .when(in_tab, |row| row.opacity(0.45))
    .on_click(cx.listener(move |page, event: &ClickEvent, _, cx| {
        let opening = if event.modifiers().secondary() {
            Opening::Behind
        } else {
            Opening::Here
        };
        page.open(clicked.clone(), opening, cx);
    }))
    .on_aux_click(cx.listener(move |page, event: &ClickEvent, _, cx| {
        if event.is_middle_click() {
            page.open(other_click.clone(), Opening::Behind, cx);
        } else if event.is_right_click() {
            page.menu = Some((other_click.clone(), event.position()));
            cx.notify();
        }
    }))
    .on_drag(DraggedPull(pull.clone()), |dragged, _, _, cx| {
        cx.new(|_| dragged.clone())
    })
}

/// GitHub's mark for the checks overall, then a block per check in its outcome's color.
fn checks(pull: &PullRequest) -> Div {
    let Some((icon, color)) = checks_mark(pull) else {
        return div().text_color(theme::text_faint()).child("No checks");
    };
    let blocks = pull.checks.iter().take(MOST_BLOCKS).map(|check| {
        let color = match check.outcome {
            Outcome::Passed => theme::green(),
            Outcome::Failed => theme::coral(),
            Outcome::Running => theme::with_alpha(running_color(), 0.55),
        };
        div().w(px(5.)).h(px(10.)).rounded(px(1.5)).bg(color)
    });
    let more = pull.checks.len().saturating_sub(MOST_BLOCKS);
    div()
        .flex()
        .items_center()
        .gap(px(6.))
        .child(icon.render(14., color))
        .child(div().flex().gap(px(2.)).children(blocks))
        .when(more > 0, |bar| {
            bar.child(
                div()
                    .text_size(px(11.))
                    .text_color(theme::text_faint())
                    .child(format!("+{more}")),
            )
        })
}

pub(crate) fn size(pull: &PullRequest) -> Div {
    div()
        .flex()
        .gap(px(6.))
        .font_family(theme::MONO_FONT)
        .text_size(px(11.5))
        .child(
            div()
                .text_color(theme::green())
                .child(format!("+{}", pull.added)),
        )
        .child(
            div()
                .text_color(theme::coral())
                .child(format!("−{}", pull.removed)),
        )
}

/// The line under a pull request's title: what it is waiting on, in the color of how it stands.
/// What an open pull request waits on. A merged or closed one waits on nothing, and its mark already says which.
fn note(each: &Listed) -> Option<(String, Rgba)> {
    let pull = &each.pull;
    match pull.state {
        State::Merged | State::Closed => None,
        State::Open if pull.draft => Some(("Draft".into(), theme::text_faint())),
        State::Open => Some(checks_note(pull).unwrap_or_else(|| review_note(each))),
    }
}

pub(crate) fn checks_note(pull: &PullRequest) -> Option<(String, Rgba)> {
    let failed: Vec<&str> = pull
        .checks
        .iter()
        .filter(|check| check.outcome == Outcome::Failed)
        .map(|check| check.name.as_str())
        .collect();
    let running = pull.count(Outcome::Running);
    if !failed.is_empty() {
        Some((format!("{} failed", listing(&failed)), theme::coral()))
    } else if running > 0 {
        let total = pull.checks.len();
        Some((
            format!("{running} of {total} checks running"),
            running_color(),
        ))
    } else {
        None
    }
}

fn review_note(each: &Listed) -> (String, Rgba) {
    let muted = theme::text_muted();
    match each.pull.review {
        Review::ChangesRequested => ("Changes requested".into(), theme::coral()),
        Review::Required if each.asked_me => ("Waiting for your review".into(), muted),
        Review::Required => ("Waiting for a review".into(), muted),
        Review::Approved => ("Approved, ready to merge".into(), theme::green()),
        Review::None if each.pull.checks.is_empty() => ("No checks".into(), muted),
        Review::None => ("Checks passed".into(), muted),
    }
}

/// Names joined the way a sentence lists them: `Lint`, `Lint and macOS`, `Lint, macOS and 2 more`.
fn listing(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [one, two] => format!("{one} and {two}"),
        [one, two, rest @ ..] => format!("{one}, {two} and {} more", rest.len()),
    }
}

/// How long ago `stamp`, a time as GitHub writes it such as `2026-11-28T16:17:30Z`, was before `now` in seconds since
/// 1970, the way a table column says it: `now`, `5m`, `3h`, `2d`, `4mo`.
pub(crate) fn ago(stamp: &str, now: i64) -> String {
    let Some(then) = seconds_since_1970(stamp) else {
        return String::new();
    };
    let seconds = (now - then).max(0);
    match seconds {
        0..60 => "now".into(),
        60..3_600 => format!("{}m", seconds / 60),
        3_600..86_400 => format!("{}h", seconds / 3_600),
        86_400..2_592_000 => format!("{}d", seconds / 86_400),
        _ => format!("{}mo", seconds / 2_592_000),
    }
}

/// Now, in seconds since 1970.
pub(crate) fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs() as i64)
}

pub(crate) fn seconds_since_1970(stamp: &str) -> Option<i64> {
    let (date, time) = stamp.strip_suffix('Z')?.split_once('T')?;
    let numbers = |text: &str, separator: char| -> Option<Vec<i64>> {
        text.split(separator)
            .map(|part| part.parse().ok())
            .collect()
    };
    let [year, month, day]: [i64; 3] = numbers(date, '-')?.try_into().ok()?;
    let [hour, minute, second]: [i64; 3] = numbers(time, ':')?.try_into().ok()?;
    Some(days_since_1970(year, month, day) * 86_400 + hour * 3_600 + minute * 60 + second)
}

/// Days from 1970-01-01 to a date, by Howard Hinnant's `days_from_civil`.
fn days_since_1970(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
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
