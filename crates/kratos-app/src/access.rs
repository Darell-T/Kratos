use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, AnimationExt as _, App, Context, InteractiveElement, IntoElement, MouseButton,
    ParentElement, Render, Rgba, StatefulInteractiveElement, Styled, Window, div, point, px,
};

use crate::{assets::Icon, menu, motion, picker::ChipPlace, theme, ui::toggle_switch};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Access {
    Ask,
    #[default]
    Approve,
    Full,
}

impl Access {
    pub(crate) const ALL: [Self; 3] = [Self::Ask, Self::Approve, Self::Full];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Ask => "Ask me",
            Self::Approve => "Approve for me",
            Self::Full => "Full access",
        }
    }

    pub(crate) fn detail(self) -> &'static str {
        match self {
            Self::Ask => "Asks before every edit and command.",
            Self::Approve => "Edits the workspace on its own. Asks before risky commands.",
            Self::Full => "No sandbox. Still asks before a dangerous command.",
        }
    }

    pub(crate) fn icon(self) -> Icon {
        match self {
            Self::Ask => Icon::HAND,
            Self::Approve => Icon::SHIELD_CHECK,
            Self::Full => Icon::UNLOCK,
        }
    }

    pub(crate) fn color(self) -> Rgba {
        match self {
            Self::Full => theme::dark_or_light(0xF0A23C, 0xB5650A),
            Self::Ask | Self::Approve => theme::text_soft(),
        }
    }
}

pub(crate) fn plan_color() -> Rgba {
    theme::dark_or_light(0x8FB3E8, 0x3366B0)
}

pub(crate) const PLAN_DETAIL: &str =
    "Reads and plans first, then waits for your go-ahead before it changes anything.";

#[derive(Clone, Copy, Debug)]
pub(crate) enum Pick {
    Access(Access),
    Plan(bool),
}

pub(crate) type OnPick = Rc<dyn Fn(Pick, &mut Window, &mut App)>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum MenuState {
    #[default]
    Closed,
    Open,
}

pub(crate) struct AccessPicker {
    pub(crate) current: Access,
    pub(crate) plan: bool,
    pub(crate) place: ChipPlace,
    menu: MenuState,
    on_pick: OnPick,
}

impl AccessPicker {
    pub(crate) fn new(on_pick: OnPick) -> Self {
        Self {
            current: Access::default(),
            plan: false,
            place: ChipPlace::NewThread,
            menu: MenuState::Closed,
            on_pick,
        }
    }
}

impl Render for AccessPicker {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let open = self.menu == MenuState::Open;
        let current = self.current;
        let compact = self.place == ChipPlace::Thread;
        let (height, radius) = match self.place {
            ChipPlace::Thread => (24., 6.),
            ChipPlace::NewThread => (28., 8.),
        };
        let items = Access::ALL.into_iter().map(|access| {
            menu::described(
                access.name(),
                (access.icon(), access.color()),
                access.name(),
                access.detail(),
                access == current,
            )
            .on_click(cx.listener(move |picker, _, window, cx| {
                picker.menu = MenuState::Closed;
                (picker.on_pick)(Pick::Access(access), window, cx);
                cx.notify();
            }))
            .into_any_element()
        });
        let plan_enabled = self.plan;
        let plan_row = menu::described(
            "plan",
            (Icon::PLAN, plan_color()),
            "Plan mode",
            PLAN_DETAIL,
            false,
        )
        .child(div().pt(px(1.)).child(toggle_switch(plan_enabled)))
        .on_click(cx.listener(move |picker, _, window, cx| {
            (picker.on_pick)(Pick::Plan(!plan_enabled), window, cx);
            cx.notify();
        }))
        .into_any_element();
        let (anchor, offset, corner) = match self.place {
            ChipPlace::Thread => (
                Anchor::BottomRight,
                point(px(0.), px(-6.)),
                div().absolute().top_0().right_0(),
            ),
            ChipPlace::NewThread => (
                Anchor::TopRight,
                point(px(0.), px(height + 6.)),
                div().absolute().top_0().right_0(),
            ),
        };
        div()
            .relative()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(2.))
            .when(plan_enabled, |row| {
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
                            (picker.on_pick)(Pick::Plan(false), window, cx);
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
                    .when(open, |button| button.bg(theme::hover()))
                    .hover(|style| style.bg(theme::hover()))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |picker, _, _, cx| {
                            if !open {
                                picker.menu = MenuState::Open;
                                cx.notify();
                            }
                        }),
                    )
                    .when(!compact, |button| {
                        button.child(current.icon().render(12., current.color()))
                    })
                    .child(div().child(current.name()).with_animation(
                        current.name(),
                        motion::appear(motion::QUICK_DURATION),
                        Styled::opacity,
                    ))
                    .when(!compact, |button| {
                        button.child(Icon::CHEVRON_DOWN.render(10., current.color()))
                    }),
            )
            .when(open, |button| {
                button.child(
                    corner.child(menu::popover(
                        "access-menu",
                        anchor,
                        offset,
                        320.,
                        cx.listener(|picker, _, _, cx| {
                            picker.menu = MenuState::Closed;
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
