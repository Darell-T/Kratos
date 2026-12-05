//! The session card: a small pane of glass at the top right of a thread with what the thread has changed, how much of
//! the model's context it has used, and where it runs. It appears once the thread changes a file; the title bar's
//! details button shows and hides it, and each of its sections can be hidden on its own.

use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, Div, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, div, point, px, rgba,
};

use crate::{
    agent::OpenFile,
    assets::Icon,
    diff::{self, Diff},
    file_icon::FileIcon,
    frost::frosted,
    ring::context_ring,
    sheet::Action,
    theme,
};

/// The card's width at first, and the narrowest and widest it can be dragged to.
pub(crate) const WIDTH: f32 = 280.;
pub(crate) const NARROWEST: f32 = 240.;
pub(crate) const WIDEST: f32 = 460.;
const RADIUS: f32 = 14.;
const ROW: f32 = 28.;

/// A part of the card that can be hidden.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Section {
    Changes,
    Context,
    Environment,
}

impl Section {
    fn label(self) -> &'static str {
        match self {
            Self::Changes => "Changes",
            Self::Context => "Context",
            Self::Environment => "Environment",
        }
    }
}

/// Hiding or showing a section.
pub(crate) type SectionAction = Rc<dyn Fn(Section, &mut Window, &mut App)>;

/// What the card's rows do: open a changed file in the code sheet, open the sheet on the file tree, and hide or show a
/// section.
pub(crate) struct Actions {
    pub(crate) open: OpenFile,
    pub(crate) view_code: Action,
    pub(crate) toggle: SectionAction,
}

/// What the card shows.
pub(crate) struct Contents<'a> {
    pub(crate) changes: &'a [&'static Diff],
    pub(crate) context_used: f32,
    pub(crate) hidden: &'a [Section],
}

pub(crate) fn card(contents: &Contents, actions: &Actions) -> impl IntoElement {
    let shown = |section| !contents.hidden.contains(&section);
    frosted(
        RADIUS,
        28.,
        div()
            .w_full()
            .p(px(6.))
            .flex()
            .flex_col()
            .rounded(px(RADIUS))
            .border_1()
            .border_color(theme::glass_rim())
            .bg(rgba(0x141413D9))
            .shadow(vec![gpui::BoxShadow {
                color: gpui::Hsla::black().opacity(0.35),
                offset: point(px(0.), px(12.)),
                blur_radius: px(32.),
                spread_radius: px(0.),
                inset: false,
            }])
            .text_size(px(12.5))
            .child(
                label(Section::Changes, shown(Section::Changes), actions)
                    .children((!contents.changes.is_empty()).then(|| totals(contents.changes))),
            )
            .when(shown(Section::Changes), |card| {
                card.child(changed(contents.changes, actions))
            })
            .child(label(Section::Context, shown(Section::Context), actions))
            .when(shown(Section::Context), |card| {
                card.child(
                    row()
                        .child(context_ring(contents.context_used))
                        .child(format!("{:.0}% used", contents.context_used * 100.)),
                )
            })
            .child(label(
                Section::Environment,
                shown(Section::Environment),
                actions,
            ))
            .when(shown(Section::Environment), |card| {
                card.child(environment())
            }),
    )
}

/// A section's name, which hides or shows it when clicked; the word saying which appears under the pointer.
fn label(section: Section, shown: bool, actions: &Actions) -> gpui::Stateful<Div> {
    let toggle = actions.toggle.clone();
    let group: SharedString = format!("label-{}", section.label()).into();
    div()
        .id(section.label())
        .group(group.clone())
        .h(px(26.))
        .mt(px(2.))
        .px(px(8.))
        .flex()
        .items_center()
        .gap(px(6.))
        .rounded(px(7.))
        .cursor_pointer()
        .text_size(px(11.5))
        .text_color(theme::text_muted())
        .on_click(move |_, window, cx| toggle(section, window, cx))
        .child(section.label())
        .child(
            div()
                .text_color(rgba(0x00000000))
                .group_hover(group, |style| style.text_color(theme::text_faint()))
                .child(if shown { "Hide" } else { "Show" }),
        )
        .child(div().flex_1())
}

fn totals(changes: &[&'static Diff]) -> impl IntoElement {
    let (added, removed) = changes.iter().fold((0, 0), |(added, removed), diff| {
        let (a, r) = diff.counts();
        (added + a, removed + r)
    });
    div()
        .flex()
        .gap(px(5.))
        .font_family(theme::MONO_FONT)
        .text_size(px(11.))
        .child(div().text_color(theme::green()).child(format!("+{added}")))
        .child(
            div()
                .text_color(theme::coral())
                .child(format!("−{removed}")),
        )
}

/// The files the thread changed, each opening its diff, and the button that opens the whole tree.
fn changed(changes: &[&'static Diff], actions: &Actions) -> Div {
    let view_code = actions.view_code.clone();
    let files = changes.iter().enumerate().map(|(index, diff)| {
        let open = actions.open.clone();
        let path: SharedString = diff.path.into();
        let name = diff.path.rsplit('/').next().unwrap_or(diff.path);
        row()
            .id(("change", index))
            .cursor_pointer()
            .hover(|style| style.bg(theme::hover()))
            .on_click(move |_, window, cx| open(path.clone(), window, cx))
            .child(FileIcon::file(name).render(14.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_color(theme::text())
                    .child(name.to_owned()),
            )
            .child(diff::counts(diff).text_size(px(11.)))
    });
    div()
        .flex()
        .flex_col()
        .children(files)
        .children(changes.is_empty().then(|| {
            row()
                .text_color(theme::text_faint())
                .child("No changes yet")
        }))
        .child(
            row()
                .id("view-code")
                .cursor_pointer()
                .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
                .text_color(theme::text_soft())
                .on_click(move |_, window, cx| view_code(window, cx))
                .child(Icon::TERMINAL.render(13., theme::text_muted()))
                .child("View code"),
        )
}

fn environment() -> Div {
    div()
        .flex()
        .flex_col()
        .child(
            row()
                .child(Icon::FOLDER.render(13., theme::text_muted()))
                .child("dev-tool"),
        )
        .child(
            row()
                .child(Icon::MONITOR.render(13., theme::text_muted()))
                .child("This machine")
                .child(div().size(px(6.)).rounded_full().bg(theme::green())),
        )
        .child(
            row()
                .child(Icon::BRANCH.render(13., theme::text_muted()))
                .child("New worktree"),
        )
}

fn row() -> Div {
    div()
        .h(px(ROW))
        .px(px(8.))
        .flex()
        .items_center()
        .gap(px(8.))
        .rounded(px(7.))
        .text_color(theme::text_soft())
}
