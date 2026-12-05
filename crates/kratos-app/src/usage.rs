//! The subscriptions in the title bar: a hand of provider cards slid across the table, which fans out wider under the
//! pointer and opens a panel of each subscription's usage when clicked.

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, AnchoredPositionMode, AnimationExt as _, Context, Div, Hsla, InteractiveElement,
    IntoElement, ParentElement, Render, StatefulInteractiveElement, Styled, Window, anchored,
    deferred, div, point, px,
};

use crate::{
    frost::frosted,
    motion::{self, Presence},
    provider::Provider,
    theme,
};

const CARD: f32 = 22.;
/// How far each card slides out from under the one on top of it, at rest and while the pointer is over the hand.
const STEP: f32 = 14.;
const STEP_FANNED: f32 = 26.;
/// How far the cards rise as they fan out, each one a little more than the card under it.
const LIFT: f32 = 1.;
/// Past this many subscriptions the hand shows the first ones and a count of the rest.
const MOST_SHOWN: usize = 6;
const PANEL_WIDTH: f32 = 330.;

/// The stretch of time a usage limit counts over.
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

/// One usage limit of a subscription: how much of it is used, from 0 to 1, and how long until it resets.
pub(crate) struct Limit {
    period: Period,
    used: f32,
    resets_in: &'static str,
}

pub(crate) struct Subscription {
    pub(crate) provider: Provider,
    pub(crate) plan: &'static str,
    /// Shortest period first. A plan has only the limits it really has.
    pub(crate) limits: &'static [Limit],
}

/// Sample subscriptions until the engine reports the real ones. The one in use comes first and sits on top.
const SAMPLE: [Subscription; 4] = [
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

/// A provider's subscription, if the user has one.
pub(crate) fn subscription(provider: Provider) -> Option<&'static Subscription> {
    SAMPLE.iter().find(|each| each.provider == provider)
}

pub(crate) struct UsageStack {
    open: bool,
    /// Whether the pointer is over the hand, which fans the cards out.
    hovered: bool,
    fan: Presence,
}

impl Default for UsageStack {
    fn default() -> Self {
        Self {
            open: false,
            hovered: false,
            fan: Presence::new(false),
        }
    }
}

impl Render for UsageStack {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shown = SAMPLE.len().min(MOST_SHOWN);
        let hidden = SAMPLE.len() - shown;
        let fanned = self.fan.amount(window);
        let step = STEP + (STEP_FANNED - STEP) * fanned;
        let width = CARD + step * (shown - 1) as f32;
        let stack = div()
            .id("subscriptions")
            // Above the title bar's drag area, so a click opens the panel instead of starting a window drag.
            .occlude()
            .relative()
            .h(px(CARD))
            .w(px(width))
            .cursor_pointer()
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                this.hovered = *hovered;
                this.fan.follow(*hovered);
                cx.notify();
            }))
            .on_click(cx.listener(|this, _, _, cx| {
                this.open = !this.open;
                cx.notify();
            }))
            // The card on top is drawn last.
            .children(
                SAMPLE[..shown]
                    .iter()
                    .enumerate()
                    .rev()
                    .map(|(index, subscription)| {
                        let lift = LIFT * fanned * (shown - index) as f32;
                        card(step * index as f32, lift, subscription)
                    }),
            )
            .when(self.open, |stack| {
                stack.child(deferred(
                    anchored()
                        .position_mode(AnchoredPositionMode::Local)
                        .anchor(Anchor::TopRight)
                        .position(point(px(width), px(CARD + 10.)))
                        .snap_to_window_with_margin(px(8.))
                        .child(
                            div()
                                .id("usage-panel")
                                .occlude()
                                .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                                    // A press on the hand itself is left to its click, which closes the panel.
                                    if !this.hovered {
                                        this.open = false;
                                        cx.notify();
                                    }
                                }))
                                .child(panel())
                                .with_animation(
                                    "appear",
                                    motion::appear(motion::QUICK),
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
            .when(hidden > 0, |row| {
                row.child(
                    div()
                        .text_size(px(11.))
                        .text_color(theme::text_muted())
                        .child(format!("+{hidden}")),
                )
            })
    }
}

/// One card of the hand: a small tile with a provider's logo, `left` from the hand's start, casting a shadow on the
/// card it overlaps so the edge between them shows.
/// A card `left` pixels from the hand's left edge, raised `lift` pixels.
fn card(left: f32, lift: f32, subscription: &Subscription) -> impl IntoElement {
    card_face(CARD, subscription.provider, 13.)
        .absolute()
        .top(px(-lift))
        .left(px(left))
        .shadow(vec![card_shadow(point(px(3.), px(0.)))])
}

/// A subscription's card, `size` pixels square with its logo in the middle.
fn card_face(size: f32, provider: Provider, logo: f32) -> Div {
    div()
        .size(px(size))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .border_1()
        .border_color(theme::ink(0.18))
        .bg(theme::surface(1.))
        .child(provider.mark().render(logo, provider.tint()))
}

/// The shadow a card casts on the one under it, toward `offset`.
fn card_shadow(offset: gpui::Point<gpui::Pixels>) -> gpui::BoxShadow {
    gpui::BoxShadow {
        color: gpui::Hsla::black().opacity(0.6),
        offset,
        blur_radius: px(5.),
        spread_radius: px(0.),
        inset: false,
    }
}

/// The fill of a usage bar: soft green with plenty left, through yellow, to red at the limit. The hue moves smoothly
/// with `used` (0 to 1) at one saturation and lightness, so no step jumps out.
pub(crate) fn usage_color(used: f32) -> Hsla {
    const GREEN_HUE: f32 = 130. / 360.;
    gpui::hsla(GREEN_HUE * (1. - used.clamp(0., 1.)), 0.55, 0.6, 1.)
}

/// The usage of every subscription, one row each.
fn panel() -> impl IntoElement {
    frosted(
        14.,
        div()
            .w(px(PANEL_WIDTH))
            .flex()
            .flex_col()
            .gap(px(4.))
            .p(px(8.))
            .rounded(px(14.))
            .border_1()
            .border_color(theme::glass_rim())
            .bg(theme::floating())
            .shadow(vec![gpui::BoxShadow {
                color: gpui::Hsla::black().opacity(0.45),
                offset: point(px(0.), px(14.)),
                blur_radius: px(36.),
                spread_radius: px(0.),
                inset: false,
            }])
            .child(
                div()
                    .px(px(8.))
                    .pt(px(4.))
                    .pb(px(2.))
                    .text_size(px(12.))
                    .text_color(theme::text_muted())
                    .child("Subscriptions"),
            )
            .children(SAMPLE.iter().map(row)),
    )
}

fn row(subscription: &Subscription) -> impl IntoElement {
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
                .child(
                    subscription
                        .provider
                        .mark()
                        .render(15., subscription.provider.tint()),
                ),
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
                        .child(subscription.provider.name())
                        .child(
                            div()
                                .text_color(theme::text_muted())
                                .child(subscription.plan),
                        ),
                )
                .children(subscription.limits.iter().map(limit_line)),
        )
}

/// One limit on one line: its period, a bar colored by how much is used, the percentage, and the time to its reset.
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
    fn the_bar_runs_from_green_to_red() {
        assert!(
            (usage_color(0.).h * 360. - 130.).abs() < 0.01,
            "empty is green"
        );
        assert_eq!(usage_color(1.).h, 0., "full is red");
        assert!(
            usage_color(0.3).h > usage_color(0.6).h,
            "more use is redder"
        );
        assert_eq!(
            usage_color(1.5),
            usage_color(1.),
            "past the limit stays red"
        );
    }
}
