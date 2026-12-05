//! How much a thread's agent may do without asking, and the menu in the composers that sets it.

use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, AnimationExt as _, App, Context, InteractiveElement, IntoElement, ParentElement,
    Render, Rgba, StatefulInteractiveElement, Styled, Window, div, point, px,
};

use crate::{assets::Icon, menu, motion, theme};

/// A thread's permission, with Kratos's names for them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Access {
    /// Asks before every edit and command.
    Ask,
    /// Works in the thread's workspace on its own, and asks before risky commands.
    #[default]
    Approve,
    /// No sandbox. Still asks before a dangerous command.
    Yolo,
}

impl Access {
    pub(crate) const ALL: [Self; 3] = [Self::Ask, Self::Approve, Self::Yolo];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Ask => "Ask me",
            Self::Approve => "Approve for me",
            Self::Yolo => "Yolo",
        }
    }

    pub(crate) fn detail(self) -> &'static str {
        match self {
            Self::Ask => "Asks before every edit and command.",
            Self::Approve => "Edits the workspace on its own. Asks before risky commands.",
            Self::Yolo => "No sandbox. Still asks before a dangerous command.",
        }
    }

    pub(crate) fn icon(self) -> Icon {
        match self {
            Self::Ask => Icon::HAND,
            Self::Approve => Icon::SHIELD_CHECK,
            Self::Yolo => Icon::UNLOCK,
        }
    }

    /// Yolo has the most reach, so it is the one shown in a warning color.
    pub(crate) fn color(self) -> Rgba {
        match self {
            Self::Yolo => theme::dark_or_light(0xF0A23C, 0xB5650A),
            Self::Ask | Self::Approve => theme::text_soft(),
        }
    }
}

/// The color of plan mode, calm next to Yolo's warning.
pub(crate) fn plan_color() -> Rgba {
    theme::dark_or_light(0x8FB3E8, 0x3366B0)
}

/// What plan mode does, as the menu and the settings page say it.
pub(crate) const PLAN_DETAIL: &str =
    "Reads and plans first, then waits for your go-ahead before it changes anything.";

/// A pick in the menu: a permission, or plan mode on or off.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Pick {
    Access(Access),
    Plan(bool),
}

pub(crate) type OnPick = Rc<dyn Fn(Pick, &mut Window, &mut App)>;

pub(crate) struct AccessPicker {
    /// The access and plan mode of what is on screen, as the shell last said, and whether the picker sits in the
    /// reply's quiet line.
    pub(crate) current: Access,
    pub(crate) plan: bool,
    pub(crate) compact: bool,
    open: bool,
    pick: OnPick,
}

impl AccessPicker {
    pub(crate) fn new(pick: OnPick) -> Self {
        Self {
            current: Access::default(),
            plan: false,
            compact: false,
            open: false,
            pick,
        }
    }
}

impl Render for AccessPicker {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let current = self.current;
        let (height, radius) = if self.compact { (26., 6.) } else { (32., 16.) };
        let items = Access::ALL.into_iter().map(|access| {
            menu::described(
                access.name(),
                (access.icon(), access.color()),
                access.name(),
                access.detail(),
                access == current,
            )
            .on_click(cx.listener(move |picker, _, window, cx| {
                picker.open = false;
                (picker.pick)(Pick::Access(access), window, cx);
                cx.notify();
            }))
            .into_any_element()
        });
        let plan = self.plan;
        let plan_row = menu::item("plan")
            .py(px(6.))
            .items_start()
            .child(div().pt(px(2.)).child(Icon::PLAN.render(14., plan_color())))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(div().text_color(theme::text()).child("Plan mode"))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .line_height(px(15.))
                            .text_color(theme::text_muted())
                            .child(PLAN_DETAIL),
                    ),
            )
            .child(div().pt(px(1.)).child(switch(plan)))
            .on_click(cx.listener(move |picker, _, window, cx| {
                (picker.pick)(Pick::Plan(!plan), window, cx);
                cx.notify();
            }))
            .into_any_element();
        // Below the button on the home screen, and above it in a thread, whose composer sits at the window's foot.
        let (anchor, offset, corner) = if self.compact {
            (
                Anchor::BottomRight,
                point(px(0.), px(-6.)),
                div().absolute().top_0().right_0(),
            )
        } else {
            (
                Anchor::TopLeft,
                point(px(0.), px(height + 6.)),
                div().absolute().top_0().left_0(),
            )
        };
        div()
            .relative()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(2.))
            .when(plan, |row| {
                row.child(
                    div()
                        .id("plan-chip")
                        .h(px(height))
                        .px(px(8.))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .rounded(px(radius))
                        .cursor_pointer()
                        .text_color(plan_color())
                        .hover(|style| style.bg(theme::hover()))
                        .on_click(cx.listener(|picker, _, window, cx| {
                            (picker.pick)(Pick::Plan(false), window, cx);
                            cx.notify();
                        }))
                        .child(Icon::PLAN.render(12., plan_color()))
                        .child("Plan"),
                )
            })
            .child(
                div()
                    .id("access")
                    .h(px(height))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .rounded(px(radius))
                    .cursor_pointer()
                    .text_color(current.color())
                    .when(self.open, |button| button.bg(theme::hover()))
                    .hover(|style| style.bg(theme::hover()))
                    .on_click(cx.listener(|picker, _, _, cx| {
                        picker.open = !picker.open;
                        cx.notify();
                    }))
                    .when(!self.compact, |button| {
                        button.child(current.icon().render(12., current.color()))
                    })
                    .child(div().child(current.name()).with_animation(
                        current.name(),
                        motion::appear(motion::QUICK),
                        |label, shown| label.opacity(shown),
                    ))
                    .when(!self.compact, |button| {
                        button.child(Icon::CHEVRON_DOWN.render(10., current.color()))
                    }),
            )
            .when(self.open, |button| {
                button.child(
                    corner.child(menu::popover(
                        "access-menu",
                        anchor,
                        offset,
                        320.,
                        cx.listener(|picker, _, _, cx| {
                            picker.open = false;
                            cx.notify();
                        }),
                        std::iter::once(menu::heading("Permissions").into_any_element())
                            .chain(items)
                            .chain([
                                div()
                                    .my(px(4.))
                                    .h(px(1.))
                                    .bg(theme::divider())
                                    .into_any_element(),
                                plan_row,
                            ]),
                    )),
                )
            })
    }
}

/// An on and off switch: a pill with a knob at its right end when on.
pub(crate) fn switch(on: bool) -> impl IntoElement {
    div()
        .w(px(26.))
        .h(px(15.))
        .p(px(2.))
        .flex()
        .rounded_full()
        .when(on, |track| track.justify_end().bg(plan_color()))
        .when(!on, |track| track.bg(theme::ink(0.12)))
        .child(div().size(px(11.)).rounded_full().bg(if on {
            theme::surface(1.)
        } else {
            theme::text_muted()
        }))
}
