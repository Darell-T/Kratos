use std::path::PathBuf;
use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, AnimationExt as _, AnyElement, App, Div, ElementId, Entity, FontWeight,
    InteractiveElement, IntoElement, MouseButton, ObjectFit, ParentElement, SharedString, Stateful,
    StatefulInteractiveElement, Styled, StyledImage as _, Window, div, img, point, px, rgba,
};
use gpui_base::input::{Input, InputState};

use crate::{
    assets::Icon,
    frost::frosted,
    menu, motion,
    provider::{Model, Provider},
    sidebar::{
        OnSidebarAction, Section, SidebarAction, TeamSidebarAction, list_row, section_heading,
    },
    theme,
    ui::icon_button,
};

const WIDTH: f32 = 500.;
const ROW: f32 = 56.;
const TILE: f32 = 32.;
const SIDEBAR_TILE: f32 = 70.;
const TILES_PER_ROW: usize = 3;
const SIDEBAR_PICTURE: f32 = 40.;
const ROLE_WIDTH: f32 = 76.;
const PICTURE: f32 = 56.;
const CONTROL_WIDTH: f32 = 196.;
const CONTROL_HEIGHT: f32 = 34.;
const MENU_WIDTH: f32 = 240.;
const MENU_HEIGHT: f32 = 320.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Seat {
    Orchestrator,
    Builder,
    Reviewer,
}

impl Seat {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Orchestrator => "Orchestrator",
            Self::Builder => "Builder",
            Self::Reviewer => "Reviewer",
        }
    }

    fn duty(self) -> &'static str {
        match self {
            Self::Orchestrator => "Hands out each step",
            Self::Builder => "Builds each step",
            Self::Reviewer => "Checks each step",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Team {
    pub(crate) name: SharedString,
    pub(crate) picture: Option<PathBuf>,
    pub(crate) orchestrator: Option<Model>,
    pub(crate) builder: Model,
    pub(crate) reviewer: Model,
}

impl Default for Team {
    fn default() -> Self {
        Self {
            name: SharedString::default(),
            picture: None,
            orchestrator: None,
            builder: Provider::OpenAi.models()[1],
            reviewer: Provider::Claude.default_model(),
        }
    }
}

impl Team {
    pub(crate) fn lead(&self) -> Seat {
        self.orchestrator
            .map_or(Seat::Builder, |_| Seat::Orchestrator)
    }

    pub(crate) fn members(&self) -> Vec<(Seat, Model)> {
        self.orchestrator
            .map(|model| (Seat::Orchestrator, model))
            .into_iter()
            .chain([
                (Seat::Builder, self.builder),
                (Seat::Reviewer, self.reviewer),
            ])
            .collect()
    }

    pub(crate) fn set_model(&mut self, seat: Seat, model: Model) {
        match seat {
            Seat::Orchestrator => self.orchestrator = Some(model),
            Seat::Builder => self.builder = model,
            Seat::Reviewer => self.reviewer = model,
        }
    }

    pub(crate) fn add_orchestrator(&mut self) {
        self.orchestrator
            .get_or_insert(Provider::Claude.models()[1]);
    }

    pub(crate) fn step(&self, seat: Seat) -> usize {
        self.members()
            .iter()
            .position(|&(each, _)| each == seat)
            .map_or(0, |at| at + 1)
    }

    pub(crate) fn duty(&self, seat: Seat) -> SharedString {
        let lead = self.lead();
        if seat == lead {
            let own = if seat == Seat::Builder {
                "Plans and builds each step"
            } else {
                seat.duty()
            };
            return own.into();
        }
        format!(
            "{} · reports to the {}",
            seat.duty(),
            lead.label().to_lowercase()
        )
        .into()
    }

    pub(crate) fn summary(&self) -> SharedString {
        format!(
            "Led by the {} · {} members",
            self.lead().label().to_lowercase(),
            self.members().len()
        )
        .into()
    }

    pub(crate) fn initial(&self) -> SharedString {
        initial_of(&self.name)
    }

    pub(crate) fn label(&self) -> SharedString {
        if self.name.trim().is_empty() {
            "Untitled team".into()
        } else {
            self.name.clone()
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TeamTarget {
    New,
    Existing(usize),
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum TeamAction {
    Close,
    Save,
    ChoosePicture,
    Edit(Edit),
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Edit {
    ClearPicture,
    AddOrchestrator,
    RemoveOrchestrator,
    OpenMenu(Seat),
    CloseMenu,
    Pick(Seat, Model),
}

pub(crate) type OnTeamAction = Rc<dyn Fn(TeamAction, &mut Window, &mut App)>;

pub(crate) struct TeamDialog {
    pub(crate) name: Entity<InputState>,
    pub(crate) draft: Team,
    pub(crate) target: TeamTarget,
    pub(crate) menu: Option<Seat>,
}

impl TeamDialog {
    pub(crate) fn apply(&mut self, edit: Edit) {
        match edit {
            Edit::ClearPicture => self.draft.picture = None,
            Edit::AddOrchestrator => self.draft.add_orchestrator(),
            Edit::RemoveOrchestrator => self.draft.orchestrator = None,
            Edit::OpenMenu(seat) => self.menu = Some(seat),
            Edit::CloseMenu => self.menu = None,
            Edit::Pick(seat, model) => {
                self.draft.set_model(seat, model);
                self.menu = None;
            }
        }
    }
}

pub(crate) struct Place {
    pub(crate) project: SharedString,
    pub(crate) machine: &'static str,
    pub(crate) named: bool,
}

fn initial_of(name: &str) -> SharedString {
    name.chars()
        .find(|letter| letter.is_alphanumeric())
        .map_or_else(
            || "T".into(),
            |first| first.to_uppercase().collect::<String>(),
        )
        .into()
}

pub(crate) fn render(
    dialog: &TeamDialog,
    place: Place,
    on: OnTeamAction,
    cx: &App,
) -> impl IntoElement + use<> {
    let on = &on;
    let close = on.clone();
    div()
        .id("team-layer")
        .occlude()
        .absolute()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(rgba(0x00000066))
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            close(TeamAction::Close, window, cx)
        })
        .child(frosted(
            16.,
            div()
                .id("team-dialog")
                .occlude()
                .w(px(WIDTH))
                .flex()
                .flex_col()
                .rounded(px(16.))
                .border_1()
                .border_color(theme::glass_rim())
                .bg(theme::floating())
                .shadow(vec![gpui::BoxShadow {
                    color: gpui::Hsla::black().opacity(0.55),
                    offset: point(px(0.), px(28.)),
                    blur_radius: px(70.),
                    spread_radius: px(0.),
                    inset: false,
                }])
                .text_size(px(13.))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(header(dialog, on, cx))
                .child(
                    list()
                        .child(place_row(
                            Icon::FOLDER,
                            "Project",
                            "Where the team works",
                            place.project,
                            true,
                        ))
                        .child(place_row(
                            Icon::MONITOR,
                            "Machine",
                            "Where it runs",
                            SharedString::from(place.machine),
                            false,
                        )),
                )
                .child(
                    div()
                        .px(px(20.))
                        .pt(px(14.))
                        .pb(px(8.))
                        .text_size(px(11.5))
                        .text_color(theme::text_faint())
                        .child("Members"),
                )
                .child(members(dialog, on))
                .child(footer(dialog.target, place.named, on))
                .with_animation(
                    "team-dialog-in",
                    motion::appear(motion::QUICK_DURATION.mul_f32(1.5)),
                    |dialog, shown| dialog.opacity(shown).relative().top(px(8. * (1. - shown))),
                ),
        ))
}

fn header(dialog: &TeamDialog, on: &OnTeamAction, cx: &App) -> Div {
    let close = on.clone();
    let name = dialog.name.read(cx).value();
    div()
        .flex()
        .items_center()
        .gap(px(14.))
        .pt(px(20.))
        .pb(px(18.))
        .pl(px(20.))
        .pr(px(16.))
        .child(picture(&dialog.draft, &name, on))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(
                    div()
                        .text_size(px(18.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(Input::new(&dialog.name)),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(theme::text_muted())
                        .child(dialog.draft.summary()),
                ),
        )
        .child(
            icon_button("team-close", 28., 7.)
                .self_start()
                .on_click(move |_, window, cx| close(TeamAction::Close, window, cx))
                .child(Icon::X.render(14., theme::text_muted())),
        )
}

fn picture(team: &Team, live_name: &str, on: &OnTeamAction) -> AnyElement {
    let choose = on.clone();
    let change = on.clone();
    let clear = on.clone();
    let face = face(team.picture.clone(), initial_of(live_name), PICTURE);
    div()
        .relative()
        .flex_none()
        .group("team-picture")
        .child(
            div()
                .id("team-picture")
                .size(px(PICTURE))
                .rounded(px(16.))
                .overflow_hidden()
                .border_1()
                .border_color(theme::ink(0.08))
                .cursor_pointer()
                .on_click(move |_, window, cx| choose(TeamAction::ChoosePicture, window, cx))
                .child(face),
        )
        .child(
            div()
                .id("team-picture-change")
                .absolute()
                .bottom(px(-4.))
                .right(px(-4.))
                .size(px(22.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .border_1()
                .border_color(theme::glass_rim())
                .bg(theme::surface(1.))
                .debug_selector(|| "team-picture-change".to_owned())
                .cursor_pointer()
                .hover(|style| style.bg(theme::hover()))
                .on_click(move |_, window, cx| change(TeamAction::ChoosePicture, window, cx))
                .child(Icon::IMAGE.render(11., theme::text_soft())),
        )
        .when(team.picture.is_some(), |frame| {
            frame.child(
                icon_button("team-picture-clear", 18., 9.)
                    .absolute()
                    .top(px(-5.))
                    .right(px(-5.))
                    .bg(theme::surface(1.))
                    .border_1()
                    .border_color(theme::glass_rim())
                    .invisible()
                    .group_hover("team-picture", |style| style.visible())
                    .on_click(move |_, window, cx| {
                        clear(TeamAction::Edit(Edit::ClearPicture), window, cx)
                    })
                    .child(Icon::X.render(10., theme::text_soft())),
            )
        })
        .into_any_element()
}

pub(crate) fn face(picture: Option<PathBuf>, initial: SharedString, side: f32) -> AnyElement {
    let letter = move || {
        div()
            .size(px(side))
            .flex()
            .items_center()
            .justify_center()
            .bg(theme::ink(0.07))
            .text_size(px(side * 0.38))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme::text())
            .child(initial.clone())
            .into_any_element()
    };
    match picture {
        Some(path) => img(path)
            .size(px(side))
            .object_fit(ObjectFit::Cover)
            .with_fallback(letter)
            .into_any_element(),
        None => letter(),
    }
}

fn list() -> Div {
    div()
        .mx(px(12.))
        .flex()
        .flex_col()
        .rounded(px(12.))
        .border_1()
        .border_color(theme::ink(0.07))
        .bg(theme::ink(0.025))
        .overflow_hidden()
}

fn row(id: impl Into<gpui::ElementId>, first: bool) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(ROW))
        .flex()
        .items_center()
        .gap(px(12.))
        .pl(px(12.))
        .pr(px(10.))
        .when(!first, |row| {
            row.border_t_1().border_color(theme::ink(0.07))
        })
}

fn tile(lead: bool) -> Div {
    let (rim, fill, text) = if lead {
        (0.16, 0.1, theme::text())
    } else {
        (0.05, 0.04, theme::text_muted())
    };
    div()
        .size(px(TILE))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(9.))
        .border_1()
        .border_color(theme::ink(rim))
        .bg(theme::ink(fill))
        .font_family(theme::MONO_FONT)
        .text_size(px(11.))
        .text_color(text)
}

fn text_block(title: impl IntoElement, detail: SharedString) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(title)
        .child(
            div()
                .text_size(px(11.5))
                .text_color(theme::text_faint())
                .child(detail),
        )
}

fn control() -> Div {
    div()
        .w(px(CONTROL_WIDTH))
        .h(px(CONTROL_HEIGHT))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(7.))
        .px(px(10.))
        .rounded(px(8.))
        .border_1()
        .border_color(theme::ink(0.05))
        .bg(theme::ink(0.045))
        .text_size(px(12.5))
        .text_color(theme::text())
}

fn place_row(
    icon: Icon,
    title: &'static str,
    detail: &'static str,
    value: SharedString,
    first: bool,
) -> Stateful<Div> {
    row(title, first)
        .child(tile(false).child(icon.render(14., theme::text_muted())))
        .child(text_block(
            div().text_size(px(13.5)).child(title),
            detail.into(),
        ))
        .child(control().child(div().flex_1().min_w_0().truncate().child(value)))
}

fn members(dialog: &TeamDialog, on: &OnTeamAction) -> Div {
    let team = &dialog.draft;
    let adding = team.orchestrator.is_none();
    list()
        .children(adding.then(|| add_row(on)))
        .children(
            team.members()
                .into_iter()
                .enumerate()
                .map(|(index, (seat, model))| {
                    member_row(dialog, seat, model, index == 0 && !adding, on)
                }),
        )
        .mb(px(18.))
}

fn add_row(on: &OnTeamAction) -> AnyElement {
    let add = on.clone();
    row("team-add-orchestrator", true)
        .cursor_pointer()
        .hover(|style| style.bg(theme::ink(0.025)))
        .on_click(move |_, window, cx| add(TeamAction::Edit(Edit::AddOrchestrator), window, cx))
        .child(
            tile(false)
                .bg(gpui::transparent_black())
                .border_dashed()
                .border_color(theme::ink(0.2))
                .child(Icon::PLUS.render(12., theme::text_muted())),
        )
        .child(text_block(
            div()
                .text_size(px(13.5))
                .text_color(theme::text_soft())
                .child("Add an orchestrator"),
            "Optional. It takes over as team lead".into(),
        ))
        .into_any_element()
}

fn member_row(
    dialog: &TeamDialog,
    seat: Seat,
    model: Model,
    first: bool,
    on: &OnTeamAction,
) -> AnyElement {
    let team = &dialog.draft;
    let lead = team.lead() == seat;
    let remove = on.clone();
    let title = div()
        .flex()
        .items_center()
        .gap(px(7.))
        .text_size(px(13.5))
        .child(seat.label())
        .when(lead, |title| title.child(lead_badge(seat)));
    row(("team-seat", seat as usize), first)
        .group("team-seat")
        .debug_selector(move || format!("team-seat-{}", seat.label().to_lowercase()))
        .child(tile(lead).child(format!("{:02}", team.step(seat))))
        .child(text_block(title, team.duty(seat)))
        .when(seat == Seat::Orchestrator, |row| {
            row.child(
                icon_button("team-remove-orchestrator", 24., 6.)
                    .invisible()
                    .group_hover("team-seat", |style| style.visible())
                    .on_click(move |_, window, cx| {
                        remove(TeamAction::Edit(Edit::RemoveOrchestrator), window, cx)
                    })
                    .child(Icon::X.render(12., theme::text_faint())),
            )
        })
        .child(model_control(dialog, seat, model, on))
        .into_any_element()
}

fn lead_badge(seat: Seat) -> impl IntoElement {
    div()
        .debug_selector(|| "team-lead-badge".to_owned())
        .h(px(20.))
        .px(px(8.))
        .flex()
        .items_center()
        .rounded_full()
        .border_1()
        .border_color(theme::ink(0.08))
        .bg(theme::ink(0.07))
        .text_size(px(11.))
        .font_weight(FontWeight::MEDIUM)
        .child("Team lead")
        .with_animation(
            ("team-lead-badge", seat as usize),
            motion::appear(motion::QUICK_DURATION.mul_f32(2.)),
            |badge, shown| badge.opacity(shown).relative().left(px(-6. * (1. - shown))),
        )
}

fn model_control(dialog: &TeamDialog, seat: Seat, model: Model, on: &OnTeamAction) -> AnyElement {
    let open = dialog.menu == Some(seat);
    let toggle = on.clone();
    div()
        .relative()
        .flex_none()
        .child(
            control()
                .id(("team-model", seat as usize))
                .cursor_pointer()
                .hover(|style| style.bg(theme::ink(0.07)))
                .when(open, |control| control.bg(theme::ink(0.08)))
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    if !open {
                        toggle(TeamAction::Edit(Edit::OpenMenu(seat)), window, cx);
                    }
                })
                .child(model.maker.mark().render(13., model.maker.tint()))
                .child(div().flex_1().min_w_0().truncate().child(model.name))
                .child(Icon::CHEVRON_DOWN.render(11., theme::text_faint())),
        )
        .when(open, |anchor| anchor.child(model_menu(seat, model, on)))
        .into_any_element()
}

fn model_menu(seat: Seat, current: Model, on: &OnTeamAction) -> impl IntoElement {
    let dismiss = on.clone();
    let rows = Provider::ALL.into_iter().flat_map(|provider| {
        let heading = menu::heading(provider.name()).into_any_element();
        let choices = provider
            .models()
            .iter()
            .enumerate()
            .map(move |(index, &model)| {
                let pick = on.clone();
                menu::choice(
                    ("team-model-choice", provider as usize * 16 + index),
                    None,
                    model.name,
                    model == current,
                )
                .on_click(move |_, window, cx| {
                    pick(TeamAction::Edit(Edit::Pick(seat, model)), window, cx)
                })
                .into_any_element()
            });
        std::iter::once(heading).chain(choices).collect::<Vec<_>>()
    });
    div().absolute().top_0().right_0().child(menu::popover(
        "team-model-menu",
        Anchor::TopRight,
        point(px(CONTROL_WIDTH), px(CONTROL_HEIGHT + 6.)),
        MENU_WIDTH,
        move |_, window, cx| dismiss(TeamAction::Edit(Edit::CloseMenu), window, cx),
        [div()
            .id("team-model-list")
            .max_h(px(MENU_HEIGHT))
            .overflow_y_scroll()
            .children(rows.collect::<Vec<_>>())
            .into_any_element()],
    ))
}

fn footer(target: TeamTarget, named: bool, on: &OnTeamAction) -> Div {
    let cancel = on.clone();
    let save = on.clone();
    div()
        .flex()
        .items_center()
        .justify_end()
        .gap(px(8.))
        .px(px(16.))
        .py(px(14.))
        .border_t_1()
        .border_color(theme::divider())
        .child(
            div()
                .id("team-cancel")
                .h(px(32.))
                .px(px(14.))
                .flex()
                .items_center()
                .rounded(px(9.))
                .cursor_pointer()
                .text_color(theme::text_soft())
                .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
                .on_click(move |_, window, cx| cancel(TeamAction::Close, window, cx))
                .child("Cancel"),
        )
        .child(
            div()
                .id("team-save")
                .h(px(32.))
                .px(px(14.))
                .flex()
                .items_center()
                .rounded(px(9.))
                .bg(theme::text())
                .text_color(theme::surface(1.))
                .font_weight(FontWeight::MEDIUM)
                .map(|button| {
                    if named {
                        button
                            .cursor_pointer()
                            .on_click(move |_, window, cx| save(TeamAction::Save, window, cx))
                    } else {
                        button.opacity(0.35)
                    }
                })
                .child(match target {
                    TeamTarget::Existing(_) => "Save",
                    TeamTarget::New => "Create team",
                }),
        )
}

pub(crate) fn sidebar_section(
    teams: &[Team],
    open: Option<usize>,
    folded: bool,
    on_action: &OnSidebarAction,
) -> Div {
    let add = on_action.clone();
    let heading = section_heading(Section::Teams, None, "Teams".into(), folded, on_action)
        .pr(px(2.))
        .when(!teams.is_empty(), |heading| {
            heading.child(
                icon_button("new-team", 22., 6.)
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        add(
                            SidebarAction::Team(TeamSidebarAction::OpenDialog(TeamTarget::New)),
                            window,
                            cx,
                        );
                    })
                    .child(Icon::PLUS.render(13., theme::text_faint())),
            )
        });
    if folded {
        return div().child(heading);
    }
    let rows = teams.chunks(TILES_PER_ROW).enumerate().map(|(row, chunk)| {
        let first = row * TILES_PER_ROW;
        div()
            .child(div().flex().gap(px(2.)).px(px(2.)).pb(px(4.)).children(
                chunk.iter().enumerate().map(|(offset, team)| {
                    let at = first + offset;
                    team_tile(at, team, open == Some(at), on_action)
                }),
            ))
            .children(
                open.filter(|at| at / TILES_PER_ROW == row)
                    .and_then(|at| Some(crew(at, teams.get(at)?, on_action))),
            )
    });
    div()
        .child(heading)
        .when(teams.is_empty(), |section| {
            section.child(new_team_row(on_action))
        })
        .children(rows)
}

fn tile_frame(id: impl Into<ElementId>) -> Stateful<Div> {
    div()
        .id(id)
        .w(px(SIDEBAR_TILE))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(6.))
        .pt(px(7.))
        .pb(px(5.))
        .rounded(px(10.))
        .cursor_pointer()
        .hover(|style| style.bg(theme::ink(0.035)))
        .active(|style| style.bg(theme::ink(0.06)))
}

fn team_tile(at: usize, team: &Team, open: bool, on_action: &OnSidebarAction) -> AnyElement {
    let toggle = on_action.clone();
    let peak = if open { 0.45 } else { 0. };
    let ring = div()
        .p(px(2.))
        .rounded(px(14.))
        .border_1()
        .border_color(gpui::transparent_black())
        .child(
            div()
                .size(px(SIDEBAR_PICTURE))
                .rounded(px(11.))
                .overflow_hidden()
                .border_1()
                .border_color(theme::ink(0.08))
                .child(face(team.picture.clone(), team.initial(), SIDEBAR_PICTURE)),
        )
        .with_animation(
            SharedString::from(format!("team-ring-{at}-{open}")),
            motion::appear(motion::QUICK_DURATION),
            move |ring, shown| ring.border_color(theme::ink(peak * shown)),
        );
    tile_frame(("team-tile", at))
        .debug_selector(move || format!("team-{at}"))
        .on_click(move |_, window, cx| {
            toggle(
                SidebarAction::Team(TeamSidebarAction::Toggle(at)),
                window,
                cx,
            )
        })
        .child(ring)
        .child(
            div()
                .max_w(px(SIDEBAR_TILE - 4.))
                .truncate()
                .text_size(px(11.5))
                .text_color(if open {
                    theme::text()
                } else {
                    theme::text_muted()
                })
                .child(team.label()),
        )
        .into_any_element()
}

fn new_team_row(on_action: &OnSidebarAction) -> AnyElement {
    let add = on_action.clone();
    list_row()
        .id("team-new")
        .h(px(34.))
        .gap(px(9.))
        .text_size(px(13.))
        .text_color(theme::text_muted())
        .cursor_pointer()
        .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
        .active(|style| style.bg(theme::ink(0.08)))
        .on_click(move |_, window, cx| {
            add(
                SidebarAction::Team(TeamSidebarAction::OpenDialog(TeamTarget::New)),
                window,
                cx,
            )
        })
        .child(
            div()
                .size(px(22.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(7.))
                .border_1()
                .border_dashed()
                .border_color(theme::ink(0.18))
                .child(Icon::PLUS.render(12., theme::text_muted())),
        )
        .child("New team")
        .into_any_element()
}

fn crew(at: usize, team: &Team, on_action: &OnSidebarAction) -> AnyElement {
    let rows = team
        .members()
        .into_iter()
        .enumerate()
        .map(|(order, (seat, model))| {
            let edit = on_action.clone();
            let role = seat.label();
            motion::rise_in(
                list_row()
                    .id(("crew", at * 8 + order))
                    .debug_selector(move || format!("crew-{role}"))
                    .h(px(28.))
                    .gap(px(8.))
                    .cursor_pointer()
                    .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
                    .active(|style| style.bg(theme::ink(0.08)))
                    .on_click(move |_, window, cx| {
                        edit(
                            SidebarAction::Team(TeamSidebarAction::OpenDialog(
                                TeamTarget::Existing(at),
                            )),
                            window,
                            cx,
                        )
                    })
                    .child(
                        div()
                            .w(px(ROLE_WIDTH))
                            .flex_none()
                            .text_size(px(11.5))
                            .text_color(theme::text_faint())
                            .child(role),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.))
                            .child(model.name),
                    ),
                ("crew-in", at * 8 + order),
                order,
            )
        });
    div()
        .ml(px(16.))
        .mb(px(4.))
        .pl(px(4.))
        .border_l_1()
        .border_color(theme::ink(0.1))
        .children(rows)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use gpui::{AppContext as _, Context, Render, TestAppContext};

    use super::*;

    struct Host {
        dialog: TeamDialog,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(render(
                &self.dialog,
                Place {
                    project: "kratos".into(),
                    machine: "This machine",
                    named: true,
                },
                Rc::new(|_, _, _| {}),
                cx,
            ))
        }
    }

    #[gpui::test]
    fn the_lead_badge_follows_the_lead_on_screen(cx: &mut TestAppContext) {
        cx.update(gpui_base::init);
        let (host, cx) = cx.add_window_view(|window, cx| Host {
            dialog: TeamDialog {
                name: cx.new(|cx| gpui_base::input::InputState::new(window, cx)),
                draft: Team::default(),
                target: TeamTarget::New,
                menu: None,
            },
        });
        let badge_in = |cx: &mut gpui::VisualTestContext, seat: &'static str| {
            let row = cx.debug_bounds(seat).expect("the member row is drawn");
            let badge = cx
                .debug_bounds("team-lead-badge")
                .expect("one badge is drawn");
            row.contains(&badge.center())
        };
        cx.run_until_parked();
        assert!(cx.debug_bounds("team-seat-orchestrator").is_none());
        assert!(badge_in(cx, "team-seat-builder"));
        host.update(cx, |host, cx| {
            host.dialog.draft.add_orchestrator();
            cx.notify();
        });
        cx.run_until_parked();
        assert!(badge_in(cx, "team-seat-orchestrator"));
        assert!(!badge_in(cx, "team-seat-builder"));
        let picture = cx
            .debug_bounds("team-picture-change")
            .expect("the change-picture button is drawn");
        assert!(picture.size.width > px(0.));
    }

    #[test]
    fn the_initial_is_the_first_letter_in_capitals() {
        let initial = |name: &str| {
            Team {
                name: name.to_string().into(),
                ..Team::default()
            }
            .initial()
        };
        assert_eq!(initial("night shift"), "N");
        assert_eq!(initial("łódź crew"), "Ł");
        assert_eq!(initial("👩‍💻 Pair"), "P");
        assert_eq!(initial("   "), "T");
    }

    fn seats(team: &Team) -> Vec<Seat> {
        team.members().into_iter().map(|(seat, _)| seat).collect()
    }

    #[test]
    fn the_builder_leads_until_an_orchestrator_joins() {
        let mut team = Team::default();
        assert_eq!(team.lead(), Seat::Builder);
        assert_eq!(seats(&team), [Seat::Builder, Seat::Reviewer]);
        team.add_orchestrator();
        assert_eq!(team.lead(), Seat::Orchestrator);
        assert_eq!(
            seats(&team),
            [Seat::Orchestrator, Seat::Builder, Seat::Reviewer]
        );
        team.orchestrator = None;
        assert_eq!(team.lead(), Seat::Builder);
    }

    #[test]
    fn steps_follow_the_order_of_work() {
        let mut team = Team::default();
        assert_eq!(
            (team.step(Seat::Builder), team.step(Seat::Reviewer)),
            (1, 2)
        );
        assert_eq!(team.step(Seat::Orchestrator), 0);
        team.add_orchestrator();
        assert_eq!(
            [Seat::Orchestrator, Seat::Builder, Seat::Reviewer].map(|seat| team.step(seat)),
            [1, 2, 3]
        );
    }

    #[test]
    fn each_member_says_who_it_reports_to() {
        let mut team = Team::default();
        assert_eq!(team.duty(Seat::Builder), "Plans and builds each step");
        assert_eq!(
            team.duty(Seat::Reviewer),
            "Checks each step · reports to the builder"
        );
        team.add_orchestrator();
        assert_eq!(team.duty(Seat::Orchestrator), "Hands out each step");
        assert_eq!(
            team.duty(Seat::Builder),
            "Builds each step · reports to the orchestrator"
        );
        assert_eq!(team.summary(), "Led by the orchestrator · 3 members");
    }

    #[test]
    fn a_model_change_lands_on_its_own_seat() {
        let mut team = Team::default();
        let grok = Provider::GrokBuild.default_model();
        team.set_model(Seat::Reviewer, grok);
        assert_eq!(team.reviewer, grok);
        assert_ne!(team.builder, grok);
        assert_eq!(team.orchestrator, None);
    }

    #[test]
    fn adding_an_orchestrator_twice_keeps_its_model() {
        let mut team = Team::default();
        team.add_orchestrator();
        let grok = Provider::GrokBuild.default_model();
        team.set_model(Seat::Orchestrator, grok);
        team.add_orchestrator();
        assert_eq!(team.orchestrator, Some(grok));
    }

    #[test]
    fn the_picture_falls_back_to_the_first_letter() {
        let team = Team {
            name: "  night shift".into(),
            ..Team::default()
        };
        assert_eq!(team.initial(), "N");
        assert_eq!(Team::default().initial(), "T");
    }

    #[test]
    fn a_blank_team_name_reads_as_untitled() {
        let with_name = |name: &str| Team {
            name: name.to_string().into(),
            ..Team::default()
        };
        assert_eq!(with_name("   ").label(), "Untitled team");
        assert_eq!(with_name("Night shift").label(), "Night shift");
    }
}
