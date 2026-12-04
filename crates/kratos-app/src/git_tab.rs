//! The code sheet's Changes tab: the branch, the changed files with their counts, a message box that commits the
//! files ticked, pushing and opening a pull request, and the latest commits. It reads git again every few seconds
//! while it shows, and a file picked opens its diff in the sheet.

use std::{collections::HashSet, path::PathBuf, time::Duration};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, Context, Div, Entity, EventEmitter, InteractiveElement,
    IntoElement, ParentElement, Render, SharedString, Stateful, StatefulInteractiveElement, Styled,
    Task, Window, div, px,
};
use gpui_base::{Textarea, input::TextareaState};

use crate::{
    assets::Icon,
    cli::CommandError,
    composer,
    diff::{self, Diff},
    file_icon::FileIcon,
    git::{self, Branch, Change, ChangedFile, Head, Scope, Snapshot},
    notice::notice,
    pulls,
    sheet::{list_row, name, note},
    theme,
};

#[cfg(test)]
mod tests;

/// How often git is read again while the tab shows.
const WATCH_EVERY: Duration = Duration::from_secs(3);

pub(crate) struct GitTab {
    project: PathBuf,
    scope: Scope,
    read: Reading,
    /// The files the user ticked or unticked. Files git tracks start ticked and new ones start unticked, so a commit
    /// never sweeps up a stray file the user didn't mean to add.
    flipped: HashSet<String>,
    /// The file whose diff the sheet shows.
    selected: Option<String>,
    message: Entity<TextareaState>,
    doing: Option<Doing>,
    undoing: bool,
    said: Option<Said>,
    reading: Option<Task<()>>,
    watching: Option<Task<()>>,
}

enum Reading {
    Loading,
    Failed(SharedString),
    Read(Snapshot),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Doing {
    Commit,
    CommitAndPush,
    Push,
    CreatePr,
}

/// How the last thing the user asked for went.
enum Said {
    Done(SharedString),
    Failed(SharedString),
    /// A pull request opened, at this address.
    Opened(SharedString),
}

/// A diff for the sheet to show: the one the user `Open`ed, or the one it shows `Changed` on disk, or `Gone` once the
/// file has no changes left. `undoable` says each stretch of it can be put back.
pub(crate) enum GitEvent {
    Open { diff: Diff, undoable: bool },
    Changed { diff: Diff, undoable: bool },
    Gone(SharedString),
}

impl EventEmitter<GitEvent> for GitTab {}

impl GitTab {
    pub(crate) fn new(project: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let message = cx.new(|cx| {
            let mut state = TextareaState::new(window, cx)
                .auto_grow(1, 4)
                .placeholder("Message");
            state.set_editor_style(composer::editor_style());
            state
        });
        Self {
            project,
            scope: Scope::default(),
            read: Reading::Loading,
            flipped: HashSet::new(),
            selected: None,
            message,
            doing: None,
            undoing: false,
            said: None,
            reading: None,
            watching: None,
        }
    }

    /// How many files differ from the last commit, once git has answered.
    pub(crate) fn count(&self) -> Option<usize> {
        match &self.read {
            Reading::Read(snapshot) => Some(snapshot.status.files.len()),
            Reading::Loading | Reading::Failed(_) => None,
        }
    }

    /// Reads git now and every few seconds while `wanted`, and stops when it is not.
    pub(crate) fn watch(&mut self, wanted: bool, cx: &mut Context<Self>) {
        if !wanted {
            self.watching = None;
            return;
        }
        if self.watching.is_some() {
            return;
        }
        self.watching = Some(cx.spawn(async move |tab, cx| {
            loop {
                let read = tab.update(cx, |tab, cx| {
                    // A slow repository is still being read; asking again would only start over.
                    if tab.reading.is_none() {
                        tab.refresh(cx);
                    }
                });
                if read.is_err() {
                    break;
                }
                cx.background_executor().timer(WATCH_EVERY).await;
            }
        }));
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let (folder, scope) = (self.project.clone(), self.scope);
        self.reading = Some(cx.spawn(async move |tab, cx| {
            let read = cx
                .background_spawn(async move { git::snapshot(&folder, scope) })
                .await;
            tab.update(cx, |tab, cx| {
                tab.reading = None;
                tab.settle(read, cx);
            })
            .ok();
        }));
    }

    fn settle(&mut self, read: Result<Snapshot, CommandError>, cx: &mut Context<Self>) {
        let snapshot = match read {
            Ok(snapshot) => snapshot,
            Err(error) => {
                self.read = Reading::Failed(why(&error).into());
                cx.notify();
                return;
            }
        };
        if matches!(&self.read, Reading::Read(old) if *old == snapshot) {
            return;
        }
        let before = self.selected.as_deref().and_then(|path| self.diff_of(path));
        self.read = Reading::Read(snapshot);
        if let Some(path) = self.selected.clone() {
            match self.diff_of(&path) {
                Some((diff, undoable)) if before.as_ref() != Some(&(diff.clone(), undoable)) => {
                    cx.emit(GitEvent::Changed { diff, undoable });
                }
                Some(_) => {}
                None => {
                    self.selected = None;
                    cx.emit(GitEvent::Gone(path.into()));
                }
            }
        }
        cx.notify();
    }

    /// The diff of `path` in the scope shown, and whether its stretches can be undone one at a time: only changes not
    /// yet committed to a file the last commit has.
    fn diff_of(&self, path: &str) -> Option<(Diff, bool)> {
        let Reading::Read(snapshot) = &self.read else {
            return None;
        };
        let diff = snapshot.diffs.iter().find(|diff| diff.path == path)?;
        let tracked = snapshot.status.files.iter().any(|file| {
            file.path == path && !matches!(file.change, Change::Added | Change::Untracked)
        });
        Some((diff.clone(), self.scope == Scope::Uncommitted && tracked))
    }

    fn open(&mut self, path: String, cx: &mut Context<Self>) {
        if let Some((diff, undoable)) = self.diff_of(&path) {
            self.selected = Some(path);
            cx.emit(GitEvent::Open { diff, undoable });
            cx.notify();
        }
    }

    fn tick(&mut self, path: String, cx: &mut Context<Self>) {
        if !self.flipped.remove(&path) {
            self.flipped.insert(path);
        }
        cx.notify();
    }

    fn set_scope(&mut self, scope: Scope, cx: &mut Context<Self>) {
        if scope != self.scope {
            self.scope = scope;
            self.read = Reading::Loading;
            self.refresh(cx);
            cx.notify();
        }
    }

    fn ticked(&self, file: &ChangedFile) -> bool {
        (file.change != Change::Untracked) != self.flipped.contains(&file.path)
    }

    /// The files a commit takes: every changed file ticked, and where a renamed one came from.
    fn chosen(&self, snapshot: &Snapshot) -> Vec<String> {
        snapshot
            .status
            .files
            .iter()
            .filter(|file| self.ticked(file))
            .flat_map(|file| match &file.change {
                Change::Renamed { from } => vec![file.path.clone(), from.clone()],
                _ => vec![file.path.clone()],
            })
            .collect()
    }

    fn run(&mut self, doing: Doing, window: &mut Window, cx: &mut Context<Self>) {
        let Reading::Read(snapshot) = &self.read else {
            return;
        };
        if self.doing.is_some() || self.undoing {
            return;
        }
        let message = self.message.read(cx).value().trim().to_owned();
        if matches!(doing, Doing::Commit | Doing::CommitAndPush) && message.is_empty() {
            self.said = Some(Said::Failed("Write a message first.".into()));
            cx.notify();
            return;
        }
        let job = Job {
            doing,
            folder: self.project.clone(),
            paths: self.chosen(snapshot),
            message,
            branch: snapshot.status.branch.clone(),
        };
        self.doing = Some(doing);
        self.said = None;
        cx.notify();
        cx.spawn_in(window, async move |tab, cx| {
            let said = cx.background_spawn(async move { job.perform() }).await;
            tab.update_in(cx, |tab, window, cx| {
                tab.doing = None;
                if matches!(said, Said::Done(_))
                    && matches!(doing, Doing::Commit | Doing::CommitAndPush)
                {
                    tab.message
                        .update(cx, |message, cx| message.set_value("", window, cx));
                }
                tab.said = Some(said);
                tab.refresh(cx);
            })
            .ok();
        })
        .detach();
    }

    /// Puts stretch `hunk` of `diff` back the way the last commit has it.
    pub(crate) fn undo(&mut self, diff: Diff, hunk: usize, cx: &mut Context<Self>) {
        if self.doing.is_some() || self.undoing {
            return;
        }
        self.undoing = true;
        let folder = self.project.clone();
        cx.spawn(async move |tab, cx| {
            let undone = cx
                .background_spawn(async move { git::undo(&folder, &diff, hunk) })
                .await;
            tab.update(cx, |tab, cx| {
                tab.undoing = false;
                tab.said = undone.err().map(|error| Said::Failed(why(&error).into()));
                tab.refresh(cx);
            })
            .ok();
        })
        .detach();
    }
}

/// What the user asked git or gh to do, with what it needs, sent off the window's thread.
struct Job {
    doing: Doing,
    folder: PathBuf,
    paths: Vec<String>,
    message: String,
    branch: Branch,
}

impl Job {
    fn perform(self) -> Said {
        let folder = self.folder.as_path();
        let paths: Vec<&str> = self.paths.iter().map(String::as_str).collect();
        let done = match self.doing {
            Doing::Commit => {
                git::commit(folder, &paths, &self.message).map(|()| Said::Done("Committed.".into()))
            }
            Doing::CommitAndPush => git::commit(folder, &paths, &self.message)
                .and_then(|()| git::push(folder, &self.branch))
                .map(|()| Said::Done("Committed and pushed.".into())),
            Doing::Push => git::push(folder, &self.branch).map(|()| Said::Done("Pushed.".into())),
            Doing::CreatePr => self.open_pull(),
        };
        done.unwrap_or_else(|error| Said::Failed(why(&error).into()))
    }

    /// Pushes what GitHub doesn't have yet, then opens the pull request.
    fn open_pull(&self) -> Result<Said, CommandError> {
        if self.branch.upstream.is_none() || self.branch.ahead > 0 {
            git::push(&self.folder, &self.branch)?;
        }
        pulls::create(&self.folder).map(|address| Said::Opened(address.into()))
    }
}

/// A git or gh refusal as one plain sentence.
fn why(error: &CommandError) -> String {
    if error
        .to_string()
        .to_lowercase()
        .contains("not a git repository")
    {
        return "This folder isn't a git repository.".to_owned();
    }
    pulls::explain(error)
}

impl Render for GitTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut list = div()
            .id("changes")
            .flex_1()
            .min_h_0()
            .px(px(6.))
            .pb(px(8.))
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .children(self.rows(cx));
        list.style().restrict_scroll_to_axis = Some(true);
        div()
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .child(self.top(cx))
            .child(list)
            .children(self.actions(cx))
    }
}

impl GitTab {
    /// The branch, how far it is from its upstream, the button that reads git again, and the scope switch.
    fn top(&self, cx: &mut Context<Self>) -> Div {
        let branch = match &self.read {
            Reading::Read(snapshot) => Some(&snapshot.status.branch),
            Reading::Loading | Reading::Failed(_) => None,
        };
        let head: SharedString = match branch.map(|branch| &branch.head) {
            Some(Head::Branch(name)) => name.clone().into(),
            Some(Head::Detached) => "No branch".into(),
            None => "".into(),
        };
        let distance = branch
            .filter(|branch| branch.ahead + branch.behind > 0)
            .map(|branch| format!("↑{} ↓{}", branch.ahead, branch.behind));
        div()
            .flex_none()
            .px(px(10.))
            .pt(px(8.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .h(px(28.))
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .text_size(px(12.5))
                    .child(Icon::BRANCH.render(14., theme::text_muted()))
                    .child(name(head).text_color(theme::text()))
                    .children(distance.map(|distance| {
                        div()
                            .flex_none()
                            .font_family(theme::MONO_FONT)
                            .text_size(px(11.))
                            .text_color(theme::text_muted())
                            .child(distance)
                    }))
                    .child(
                        small_button("reread", Icon::RETRY)
                            .on_click(cx.listener(|tab, _, _, cx| tab.refresh(cx))),
                    ),
            )
            .child(self.scopes(cx))
    }

    fn scopes(&self, cx: &mut Context<Self>) -> Div {
        let option = |scope: Scope, label: &'static str| {
            let chosen = scope == self.scope;
            div()
                .id(label)
                .flex_1()
                .h(px(24.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .text_size(px(12.))
                .cursor_pointer()
                .map(|option| {
                    if chosen {
                        option.bg(theme::hover()).text_color(theme::text())
                    } else {
                        option
                            .text_color(theme::text_muted())
                            .hover(|style| style.text_color(theme::text()))
                    }
                })
                .on_click(cx.listener(move |tab, _, _, cx| tab.set_scope(scope, cx)))
                .child(label)
        };
        div()
            .p(px(2.))
            .flex()
            .gap(px(2.))
            .rounded(px(8.))
            .bg(theme::on_glass())
            .child(option(Scope::Uncommitted, "Uncommitted"))
            .child(option(Scope::Branch, "Branch"))
    }

    /// The changed files.
    fn rows(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let snapshot = match &self.read {
            Reading::Loading => return vec![note("Reading git…").into_any_element()],
            Reading::Failed(why) => {
                return vec![notice("Can't show changes", why.clone()).into_any_element()];
            }
            Reading::Read(snapshot) => snapshot,
        };
        let mut rows = vec![self.heading(snapshot).into_any_element()];
        rows.extend(
            snapshot
                .diffs
                .iter()
                .enumerate()
                .map(|row| self.file_row(row, snapshot, cx)),
        );
        rows
    }

    /// What the files are: changes not committed yet, or the branch's since it left its base.
    fn heading(&self, snapshot: &Snapshot) -> Div {
        let count = snapshot.diffs.len();
        let text: SharedString = match (self.scope, &snapshot.base) {
            (Scope::Uncommitted, _) if count == 0 => "Nothing to commit".into(),
            (Scope::Uncommitted, _) => format!("{count} changed").into(),
            (Scope::Branch, Some(base)) => format!("{count} changed since {base}").into(),
            (Scope::Branch, None) => "No main branch to compare with".into(),
        };
        div()
            .h(px(26.))
            .mt(px(4.))
            .px(px(10.))
            .flex()
            .items_center()
            .text_size(px(11.5))
            .text_color(theme::text_muted())
            .child(text)
    }

    fn file_row(
        &self,
        (index, diff): (usize, &Diff),
        snapshot: &Snapshot,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let path = diff.path.to_string();
        let file_name = path.rsplit('/').next().unwrap_or(&path).to_owned();
        let selected = self.selected.as_deref() == Some(path.as_str());
        let ticks = self.scope == Scope::Uncommitted;
        let ticked = snapshot
            .status
            .files
            .iter()
            .any(|file| file.path == path && self.ticked(file));
        let (open, tick) = (path.clone(), path.clone());
        list_row(("changed", index), selected)
            .pl(px(10.))
            .on_click(cx.listener(move |tab, _, _, cx| tab.open(open.clone(), cx)))
            .when(ticks, |row| {
                row.child(checkbox(("tick", index), ticked).on_click(cx.listener(
                    move |tab, _, _, cx| {
                        cx.stop_propagation();
                        tab.tick(tick.clone(), cx);
                    },
                )))
            })
            .child(FileIcon::file(&file_name).render(15.))
            .child(name(file_name.into()))
            .child(diff::counts(diff).text_size(px(11.)))
            .into_any_element()
    }

    /// The message box and Commit, Push and Create PR, as far as each makes sense, and how the last one went.
    fn actions(&self, cx: &mut Context<Self>) -> Option<Div> {
        let Reading::Read(snapshot) = &self.read else {
            return None;
        };
        let commits = self.scope == Scope::Uncommitted && !snapshot.status.files.is_empty();
        let branch = &snapshot.status.branch;
        let pushes =
            !commits && (branch.ahead > 0 || branch.upstream.is_none()) && snapshot.committed;
        let pulls = feature_branch(branch, snapshot.base.as_deref());
        let chosen = self.chosen(snapshot).len();
        let button = |doing: Doing, label: SharedString, main: bool| {
            action_button(doing, label, main, self.doing)
                .on_click(cx.listener(move |tab, _, window, cx| tab.run(doing, window, cx)))
        };
        Some(
            div()
                .flex_none()
                .p(px(10.))
                .flex()
                .flex_col()
                .gap(px(8.))
                .border_t_1()
                .border_color(theme::ink(0.06))
                .when(commits, |box_| {
                    box_.child(
                        div()
                            .px(px(9.))
                            .py(px(6.))
                            .rounded(px(8.))
                            .bg(theme::on_glass())
                            .text_size(px(12.5))
                            .child(Textarea::new(&self.message)),
                    )
                })
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(6.))
                        .when(commits, |row| {
                            row.child(button(
                                Doing::Commit,
                                format!("Commit {chosen}").into(),
                                true,
                            ))
                            .child(button(
                                Doing::CommitAndPush,
                                "Commit and push".into(),
                                false,
                            ))
                        })
                        .when(pushes, |row| {
                            row.child(button(Doing::Push, "Push".into(), !commits))
                        })
                        .when(pulls, |row| {
                            row.child(button(Doing::CreatePr, "Create PR".into(), false))
                        }),
                )
                .children(self.said.as_ref().map(|said| said_line(said, cx))),
        )
    }
}

/// Whether `branch` is one a pull request could come from: a branch other than the one changes are compared with.
fn feature_branch(branch: &Branch, base: Option<&str>) -> bool {
    match (&branch.head, base) {
        (Head::Branch(name), Some(base)) => base.rsplit('/').next() != Some(name.as_str()),
        (Head::Branch(_), None) | (Head::Detached, _) => false,
    }
}

fn said_line(said: &Said, cx: &mut Context<GitTab>) -> AnyElement {
    match said {
        Said::Done(text) => message(text.clone(), theme::text_muted()),
        Said::Failed(text) => message(text.clone(), theme::coral()),
        Said::Opened(address) => {
            let open = address.clone();
            div()
                .id("opened-pull")
                .text_size(px(12.))
                .text_color(theme::accent())
                .cursor_pointer()
                .hover(|style| style.underline())
                .on_click(cx.listener(move |_, _, _, cx| cx.open_url(&open)))
                .child(format!("Opened {address}"))
                .into_any_element()
        }
    }
}

fn message(text: SharedString, color: gpui::Rgba) -> AnyElement {
    div()
        .px(px(4.))
        .text_size(px(12.))
        .text_color(color)
        .child(text)
        .into_any_element()
}

fn action_button(
    doing: Doing,
    label: SharedString,
    main: bool,
    busy: Option<Doing>,
) -> Stateful<Div> {
    let running = busy == Some(doing);
    div()
        .id(label.clone())
        .h(px(28.))
        .px(px(11.))
        .flex()
        .flex_none()
        .items_center()
        .rounded(px(7.))
        .text_size(px(12.))
        .cursor_pointer()
        .map(|button| {
            if main {
                button
                    .bg(theme::with_alpha(theme::accent(), 0.28))
                    .text_color(theme::text())
                    .hover(|style| style.bg(theme::with_alpha(theme::accent(), 0.4)))
            } else {
                button
                    .bg(theme::on_glass())
                    .text_color(theme::text_soft())
                    .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
            }
        })
        .when(busy.is_some() && !running, |button| button.opacity(0.5))
        .child(if running { "Working…".into() } else { label })
}

fn checkbox(id: (&'static str, usize), ticked: bool) -> Stateful<Div> {
    div()
        .id(id)
        .size(px(14.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .border_1()
        .border_color(theme::ink(0.25))
        .when(ticked, |box_| {
            box_.bg(theme::with_alpha(theme::accent(), 0.5))
                .child(Icon::CHECK.render(10., theme::text()))
        })
}

fn small_button(id: &'static str, icon: Icon) -> Stateful<Div> {
    div()
        .id(id)
        .size(px(24.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .cursor_pointer()
        .hover(|style| style.bg(theme::hover()))
        .child(icon.render(13., theme::text_muted()))
}
