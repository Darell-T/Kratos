use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, AnchoredPositionMode, AnimationExt as _, BoxShadow, Context, Hsla, InteractiveElement,
    IntoElement, MouseButton, ParentElement, Render, StatefulInteractiveElement, Styled, Window,
    anchored, deferred, div, point, px,
};

use crate::{
    frost::{drop_shadow, floating_card},
    motion::{self, Presence},
    provider::Provider,
    theme,
};

const CARD_SIZE: f32 = 22.;
const CARD_SPACING: f32 = 14.;
const CARD_SPACING_HOVERED: f32 = 26.;
const CARD_LIFT_STEP: f32 = 1.;
const MAX_VISIBLE_CARDS: usize = 6;
const PANEL_WIDTH: f32 = 330.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Period {
    FiveHours,
    Week,
    Month,
}

impl Period {
    fn label(self) -> &'static str {
        match self {
            Self::FiveHours => "5-hour",
            Self::Week => "Weekly",
            Self::Month => "Monthly",
        }
    }
}

pub(crate) struct Limit {
    period: Period,
    used: f32,
    resets_in: &'static str,
}

pub(crate) struct Subscription {
    pub(crate) provider: Provider,
    pub(crate) plan: &'static str,
    pub(crate) limits: &'static [Limit],
}

const SAMPLE_SUBSCRIPTIONS: [Subscription; 4] = [
    Subscription {
        provider: Provider::Claude,
        plan: "Max",
        limits: &[
            Limit {
                period: Period::FiveHours,
                used: 0.82,
                resets_in: "41m",
            },
            Limit {
                period: Period::Week,
                used: 0.46,
                resets_in: "3d",
            },
        ],
    },
    Subscription {
        provider: Provider::OpenAi,
        plan: "Pro",
        limits: &[
            Limit {
                period: Period::FiveHours,
                used: 0.34,
                resets_in: "2h 10m",
            },
            Limit {
                period: Period::Week,
                used: 0.21,
                resets_in: "5d",
            },
        ],
    },
    Subscription {
        provider: Provider::Cursor,
        plan: "Pro",
        limits: &[Limit {
            period: Period::Month,
            used: 0.58,
            resets_in: "12d",
        }],
    },
    Subscription {
        provider: Provider::Grok,
        plan: "SuperGrok",
        limits: &[
            Limit {
                period: Period::FiveHours,
                used: 0.12,
                resets_in: "3h",
            },
            Limit {
                period: Period::Week,
                used: 0.08,
                resets_in: "6d",
            },
        ],
    },
];

pub(crate) fn subscription(provider: Provider) -> Option<&'static Subscription> {
    SAMPLE_SUBSCRIPTIONS
        .iter()
        .find(|entry| entry.provider == provider)
}

pub(crate) struct UsageStack {
    open: bool,
    fan_transition: Presence,
}

impl Default for UsageStack {
    fn default() -> Self {
        Self {
            open: false,
            fan_transition: Presence::new(false),
        }
    }
}

impl Render for UsageStack {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let open = self.open;
        let visible_count = SAMPLE_SUBSCRIPTIONS.len().min(MAX_VISIBLE_CARDS);
        let overflow_count = SAMPLE_SUBSCRIPTIONS.len() - visible_count;
        let fan_progress = self.fan_transition.progress(window);
        let spacing = CARD_SPACING + (CARD_SPACING_HOVERED - CARD_SPACING) * fan_progress;
        let stack_width = CARD_SIZE + spacing * (visible_count - 1) as f32;
        let stack = div()
            .id("subscriptions")
            .occlude()
            .relative()
            .h(px(CARD_SIZE))
            .w(px(stack_width))
            .cursor_pointer()
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                this.fan_transition.set_visible(*hovered);
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    if !open {
                        this.open = true;
                        cx.notify();
                    }
                }),
            )
            .children(
                SAMPLE_SUBSCRIPTIONS[..visible_count]
                    .iter()
                    .enumerate()
                    .rev()
                    .map(|(index, entry)| {
                        let lift_y = CARD_LIFT_STEP * fan_progress * (visible_count - index) as f32;
                        stacked_card(spacing * index as f32, lift_y, entry)
                    }),
            )
            .when(self.open, |stack| {
                stack.child(deferred(
                    anchored()
                        .position_mode(AnchoredPositionMode::Local)
                        .anchor(Anchor::TopRight)
                        .position(point(px(stack_width), px(CARD_SIZE + 10.)))
                        .snap_to_window_with_margin(px(8.))
                        .child(
                            div()
                                .id("usage-panel")
                                .occlude()
                                .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                                    if !this.fan_transition.is_visible() {
                                        this.open = false;
                                        cx.notify();
                                    }
                                }))
                                .child(usage_panel())
                                .with_animation(
                                    "appear",
                                    motion::appear(motion::QUICK_DURATION),
                                    |panel, shown| panel.opacity(shown).mt(px(-4. * (1. - shown))),
                                ),
                        ),
                ))
            });
        div()
            .mr(px(12.))
            .flex()
            .items_center()
            .gap(px(6.))
            .child(stack)
            .when(overflow_count > 0, |row| {
                row.child(
                    div()
                        .text_size(px(11.))
                        .text_color(theme::text_muted())
                        .child(format!("+{overflow_count}")),
                )
            })
    }
}

fn stacked_card(offset_x: f32, lift_y: f32, entry: &Subscription) -> impl IntoElement {
    div()
        .absolute()
        .top(px(-lift_y))
        .left(px(offset_x))
        .size(px(CARD_SIZE))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .border_1()
        .border_color(theme::ink(0.18))
        .bg(theme::surface(1.))
        .shadow(vec![BoxShadow {
            color: Hsla::black().opacity(0.6),
            offset: point(px(3.), px(0.)),
            blur_radius: px(5.),
            spread_radius: px(0.),
            inset: false,
        }])
        .child(entry.provider.mark().render(13., entry.provider.tint()))
}

fn usage_color(used: f32) -> Hsla {
    const GREEN_HUE: f32 = 130. / 360.;
    gpui::hsla(GREEN_HUE * (1. - used.clamp(0., 1.)), 0.55, 0.6, 1.)
}

fn usage_panel() -> impl IntoElement {
    floating_card(
        14.,
        drop_shadow(14., 36., 0.45),
        div()
            .w(px(PANEL_WIDTH))
            .flex()
            .flex_col()
            .gap(px(4.))
            .p(px(8.))
            .child(
                div()
                    .px(px(8.))
                    .pt(px(4.))
                    .pb(px(2.))
                    .text_size(px(12.))
                    .text_color(theme::text_muted())
                    .child("Subscriptions"),
            )
            .children(SAMPLE_SUBSCRIPTIONS.iter().map(subscription_row)),
    )
}

fn subscription_row(entry: &Subscription) -> impl IntoElement {
    div()
        .flex()
        .gap(px(10.))
        .p(px(8.))
        .rounded(px(9.))
        .hover(|style| style.bg(theme::hover()))
        .child(
            div()
                .size(px(28.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(7.))
                .bg(theme::on_glass())
                .child(entry.provider.mark().render(15., entry.provider.tint())),
        )
        .child(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .text_size(px(13.))
                        .child(entry.provider.name())
                        .child(div().text_color(theme::text_muted()).child(entry.plan)),
                )
                .children(entry.limits.iter().map(limit_line)),
        )
}

pub(crate) fn headline(subscription: &Subscription) -> Option<impl IntoElement> {
    let limit = subscription.limits.first()?;
    Some(
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .text_size(px(11.5))
            .text_color(theme::text_muted())
            .child(format!(
                "{} {}",
                subscription.provider.name(),
                subscription.plan
            ))
            .child(
                div()
                    .w(px(96.))
                    .flex_none()
                    .h(px(3.))
                    .rounded_full()
                    .bg(theme::on_glass())
                    .child(
                        div()
                            .h_full()
                            .w(gpui::relative(limit.used))
                            .rounded_full()
                            .bg(usage_color(limit.used)),
                    ),
            )
            .child(
                div()
                    .font_family(theme::MONO_FONT)
                    .text_size(px(11.))
                    .text_color(theme::text_soft())
                    .child(format!("{:.0}%", limit.used * 100.)),
            )
            .child(div().min_w_0().truncate().child(format!(
                "of {} · resets in {}",
                limit.period.label().to_lowercase(),
                limit.resets_in
            ))),
    )
}

pub(crate) fn limit_line(limit: &Limit) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .text_size(px(11.))
        .text_color(theme::text_muted())
        .child(div().w(px(46.)).flex_none().child(limit.period.label()))
        .child(
            div()
                .flex_1()
                .h(px(4.))
                .rounded_full()
                .bg(theme::on_glass())
                .child(
                    div()
                        .h_full()
                        .w(gpui::relative(limit.used))
                        .rounded_full()
                        .bg(usage_color(limit.used)),
                ),
        )
        .child(
            div()
                .w(px(32.))
                .flex_none()
                .flex()
                .justify_end()
                .font_family(theme::MONO_FONT)
                .text_color(theme::text_soft())
                .child(format!("{:.0}%", limit.used * 100.)),
        )
        .child(
            div()
                .w(px(44.))
                .flex_none()
                .flex()
                .justify_end()
                .child(limit.resets_in),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_color_runs_from_green_to_red() {
        assert!((usage_color(0.).h * 360. - 130.).abs() < 0.01);
        assert_eq!(usage_color(1.).h, 0.);
        assert!(usage_color(0.3).h > usage_color(0.6).h);
        assert_eq!(usage_color(1.5), usage_color(1.));
    }

    #[test]
    fn usage_stack_starts_closed_and_tracks_hover_fan_state() {
        let mut stack = UsageStack::default();
        assert!(!stack.open);
        assert!(!stack.fan_transition.is_visible());
        stack.fan_transition.set_visible(true);
        assert!(stack.fan_transition.is_visible());
        stack.fan_transition.set_visible(false);
        assert!(!stack.fan_transition.is_visible());
    }
}
