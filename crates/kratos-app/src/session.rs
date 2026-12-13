use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, Div, InteractiveElement, IntoElement, ParentElement, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Window, div, px, rgba,
};

use crate::{
    access::Access,
    agent::OpenFile,
    assets::Icon,
    diff::{self, Diff},
    effort::Effort,
    file_icon::FileIcon,
    frost::{drop_shadow, floating_card},
    provider::Model,
    ring::{NOT_MEASURED, context_ring},
    theme,
    ui::WindowAction,
};

pub(crate) const WIDTH: f32 = 280.;
pub(crate) const NARROWEST: f32 = 240.;
pub(crate) const WIDEST: f32 = 460.;
const CORNER_RADIUS: f32 = 14.;
const ROW_HEIGHT: f32 = 28.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

pub(crate) type OnToggleSection = Rc<dyn Fn(Section, &mut Window, &mut App)>;

pub(crate) struct Actions {
    pub(crate) open: OpenFile,
    pub(crate) view_code: WindowAction,
    pub(crate) toggle: OnToggleSection,
}

pub(crate) struct Contents<'a> {
    pub(crate) changes: &'a [&'static Diff],
    pub(crate) context_used: Option<f32>,
    pub(crate) hidden: &'a [Section],
    pub(crate) facts: Facts,
}

pub(crate) struct Facts {
    pub(crate) project: SharedString,
    pub(crate) worktree: &'static str,
    pub(crate) model: Model,
    pub(crate) effort: Effort,
    pub(crate) access: Access,
}

pub(crate) fn card(contents: &Contents, actions: &Actions) -> impl IntoElement {
    let is_expanded = |section| !contents.hidden.contains(&section);
    floating_card(
        CORNER_RADIUS,
        drop_shadow(12., 32., 0.35),
        div()
            .occlude()
            .w_full()
            .p(px(6.))
            .flex()
            .flex_col()
            .text_size(px(12.5))
            .child(
                section_header(Section::Changes, is_expanded(Section::Changes), actions).children(
                    (!contents.changes.is_empty()).then(|| diff_totals(contents.changes)),
                ),
            )
            .when(is_expanded(Section::Changes), |card| {
                card.child(changed_files_list(contents.changes, actions))
            })
            .child(section_header(
                Section::Context,
                is_expanded(Section::Context),
                actions,
            ))
            .when(is_expanded(Section::Context), |card| {
                card.child(
                    list_row()
                        .child(context_ring(contents.context_used.unwrap_or(0.)))
                        .child(contents.context_used.map_or_else(
                            || NOT_MEASURED.to_owned(),
                            |used| format!("{:.0}% used", used * 100.),
                        )),
                )
            })
            .child(section_header(
                Section::Environment,
                is_expanded(Section::Environment),
                actions,
            ))
            .when(is_expanded(Section::Environment), |card| {
                card.child(facts(&contents.facts))
            }),
    )
}

fn facts(facts: &Facts) -> impl IntoElement {
    let subscription = facts.model.subscription;
    let access = facts.access;
    div()
        .flex()
        .flex_col()
        .child(fact(
            "Machine",
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(div().size(px(6.)).rounded_full().bg(theme::green()))
                .child("This machine")
                .into_any_element(),
        ))
        .child(fact(
            "Project",
            div()
                .font_family(theme::MONO_FONT)
                .text_size(px(11.5))
                .truncate()
                .child(facts.project.clone())
                .into_any_element(),
        ))
        .child(fact(
            "Worktree",
            div().child(facts.worktree).into_any_element(),
        ))
        .child(fact(
            "Model",
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(subscription.mark().render(12., subscription.tint()))
                .child(facts.model.name)
                .child(
                    div()
                        .text_color(theme::text_muted())
                        .child(facts.effort.within(facts.model).name()),
                )
                .into_any_element(),
        ))
        .child(fact(
            "Access",
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .text_color(access.color())
                .child(access.icon().render(12., access.color()))
                .child(access.name())
                .into_any_element(),
        ))
}

fn fact(label: &'static str, value: AnyElement) -> Div {
    list_row()
        .child(
            div()
                .w(px(68.))
                .flex_none()
                .text_color(theme::text_faint())
                .child(label),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_color(theme::text_soft())
                .child(value),
        )
}

fn section_header(section: Section, expanded: bool, actions: &Actions) -> Stateful<Div> {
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
                .text_color(if expanded {
                    rgba(0x00000000)
                } else {
                    theme::text_faint()
                })
                .group_hover(group, |style| style.text_color(theme::text_muted()))
                .child(if expanded { "Hide" } else { "Show" }),
        )
        .child(div().flex_1())
}

fn diff_totals(changes: &[&'static Diff]) -> impl IntoElement {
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

fn changed_files_list(changes: &[&'static Diff], actions: &Actions) -> Div {
    let view_code = actions.view_code.clone();
    let files = changes.iter().enumerate().map(|(index, diff)| {
        let open = actions.open.clone();
        let path = SharedString::from(diff.path.to_string());
        let name = diff.path.rsplit('/').next().unwrap_or_default();
        list_row()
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
            list_row()
                .text_color(theme::text_faint())
                .child("No changes yet")
        }))
        .child(
            list_row()
                .id("view-code")
                .cursor_pointer()
                .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
                .text_color(theme::text_soft())
                .on_click(move |_, window, cx| view_code(window, cx))
                .child(Icon::TERMINAL.render(13., theme::text_muted()))
                .child("View code"),
        )
}

fn list_row() -> Div {
    div()
        .h(px(ROW_HEIGHT))
        .px(px(8.))
        .flex()
        .items_center()
        .gap(px(8.))
        .rounded(px(7.))
        .text_color(theme::text_soft())
}
