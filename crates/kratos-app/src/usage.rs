use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, AnchoredPositionMode, AnimationExt as _, App, BoxShadow, Context, Global, Hsla,
    InteractiveElement, IntoElement, MouseButton, ParentElement, Render,
    StatefulInteractiveElement, Styled, Window, anchored, deferred, div, point, px,
};

use std::{
    fs,
    path::{Path, PathBuf},
    time::SystemTime,
};

use kratos_protocol::{Allowance, Provider as EngineProvider, UsageBucket, UsageReport};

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

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Limit {
    period: String,
    used: f32,
    resets_at: Option<SystemTime>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Subscription {
    pub(crate) provider: Provider,
    pub(crate) plan: String,
    pub(crate) blocked: bool,
    pub(crate) limits: Vec<Limit>,
}

#[derive(Default)]
pub(crate) struct Subscriptions(pub(crate) Vec<Subscription>);

impl Global for Subscriptions {}

pub(crate) fn cache_path(settings_path: &Path) -> PathBuf {
    settings_path.with_file_name("usage-cache.json")
}

pub(crate) fn load_cached(path: &Path) -> Vec<Subscription> {
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(report) = serde_json::from_str::<UsageReport>(&text) else {
        return Vec::new();
    };
    subscriptions(&report)
}

pub(crate) fn save_cached(path: &Path, report: &UsageReport) {
    if report.accounts.is_empty() {
        return;
    }
    let Ok(json) = serde_json::to_string(report) else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let temp = path.with_extension("json.tmp");
    if fs::write(&temp, json).is_ok() && fs::rename(&temp, path).is_err() {
        let _ = fs::remove_file(path);
        let _ = fs::rename(&temp, path);
    }
}

pub(crate) fn subscriptions(report: &UsageReport) -> Vec<Subscription> {
    report
        .accounts
        .iter()
        .map(|account| {
            let provider = match account.provider {
                EngineProvider::Claude => Provider::Claude,
                EngineProvider::Codex => Provider::OpenAi,
            };
            Subscription {
                provider,
                plan: account
                    .plan
                    .as_deref()
                    .map(|plan| plan_name(provider, plan))
                    .unwrap_or_default(),
                blocked: matches!(account.allowance, Allowance::Blocked),
                limits: account.buckets.iter().flat_map(limits).collect(),
            }
        })
        .filter(|subscription| {
            !subscription.plan.is_empty() || !subscription.limits.is_empty() || subscription.blocked
        })
        .collect()
}

fn plan_name(provider: Provider, plan: &str) -> String {
    let trimmed = plan.trim();
    let lower = trimmed.to_ascii_lowercase();
    let prefixes: &[&str] = match provider {
        Provider::Claude => &["claude "],
        Provider::OpenAi => &["openai ", "chatgpt "],
        Provider::GrokBuild => &["grok build ", "grok "],
    };
    let bare = prefixes
        .iter()
        .find_map(|prefix| {
            lower
                .starts_with(prefix)
                .then(|| trimmed[prefix.len()..].trim())
        })
        .unwrap_or(trimmed);
    let mut letters = bare.chars();
    letters
        .next()
        .map(|first| first.to_uppercase().chain(letters).collect())
        .unwrap_or_default()
}

fn left_percent(limit: &Limit) -> u32 {
    (100. - (limit.used.clamp(0., 1.) * 100.).round()).max(0.) as u32
}

fn most_constrained(subscription: &Subscription) -> Option<&Limit> {
    subscription
        .limits
        .iter()
        .max_by(|a, b| a.used.total_cmp(&b.used))
}

fn limits(bucket: &UsageBucket) -> impl Iterator<Item = Limit> + '_ {
    let reached = bucket.reached.is_some();
    [&bucket.primary, &bucket.secondary]
        .into_iter()
        .flatten()
        .map(move |window| {
            let used = if reached && window.used_percent >= 100 {
                1.
            } else {
                window.used_percent.clamp(0, 100) as f32 / 100.
            };
            Limit {
                period: match &bucket.name {
                    Some(name) => format!("{} {name}", period_name(window.window_minutes)),
                    None => period_name(window.window_minutes),
                },
                used,
                resets_at: window.resets_at.as_ref().map(|at| at.instant()),
            }
        })
}

fn period_name(minutes: Option<i64>) -> String {
    match minutes {
        Some(300) => "5-hour".to_owned(),
        Some(10_080) => "Weekly".to_owned(),
        Some(43_200) => "Monthly".to_owned(),
        Some(minutes) if minutes % 1440 == 0 => format!("{}-day", minutes / 1440),
        Some(minutes) => format!("{}-hour", minutes / 60),
        None => "Limit".to_owned(),
    }
}

fn resets_in(limit: &Limit, now: SystemTime) -> String {
    let Some(left) = limit.resets_at.and_then(|at| at.duration_since(now).ok()) else {
        return "now".to_owned();
    };
    let minutes = left.as_secs() / 60;
    match (minutes / 1440, minutes / 60 % 24, minutes % 60) {
        (0, 0, minutes) => format!("{minutes}m"),
        (0, hours, minutes) => format!("{hours}h {minutes}m"),
        (days, _, _) => format!("{days}d"),
    }
}

pub(crate) fn subscription(provider: Provider, cx: &App) -> Option<Subscription> {
    cx.try_global::<Subscriptions>()?
        .0
        .iter()
        .find(|entry| entry.provider == provider)
        .cloned()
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
        let entries = cx
            .try_global::<Subscriptions>()
            .map(|subscriptions| subscriptions.0.clone())
            .unwrap_or_default();
        if entries.is_empty() {
            return div();
        }
        let visible_count = entries.len().min(MAX_VISIBLE_CARDS);
        let overflow_count = entries.len() - visible_count;
        let fan_progress = self.fan_transition.progress(window);
        let spacing = CARD_SPACING + (CARD_SPACING_HOVERED - CARD_SPACING) * fan_progress;
        let stack_width = CARD_SIZE + spacing * (visible_count - 1) as f32;
        let stack =
            div()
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
                .children(entries[..visible_count].iter().enumerate().rev().map(
                    |(index, entry)| {
                        let lift_y = CARD_LIFT_STEP * fan_progress * (visible_count - index) as f32;
                        stacked_card(spacing * index as f32, lift_y, entry)
                    },
                ))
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
                                    .child(usage_panel(&entries))
                                    .with_animation(
                                        "appear",
                                        motion::appear(motion::QUICK_DURATION),
                                        |panel, shown| {
                                            panel.opacity(shown).mt(px(-4. * (1. - shown)))
                                        },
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

fn usage_panel(entries: &[Subscription]) -> impl IntoElement {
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
            .children(entries.iter().map(subscription_row)),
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
                        .child(
                            div()
                                .text_color(theme::text_muted())
                                .child(entry.plan.clone()),
                        ),
                )
                .children(entry.limits.iter().map(limit_line)),
        )
}

pub(crate) fn headline(subscription: Subscription) -> Option<gpui::Div> {
    let title = format!("{} {}", subscription.provider.name(), subscription.plan)
        .trim_end()
        .to_owned();
    let Some(limit) = most_constrained(&subscription).cloned() else {
        return (!subscription.plan.is_empty() || subscription.blocked)
            .then(|| headline_without_limits(title, subscription.blocked));
    };
    Some(headline_with_limit(title, &limit, subscription.blocked))
}

fn headline_without_limits(title: String, blocked: bool) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .text_size(px(11.5))
        .text_color(theme::text_muted())
        .child(title)
        .when(blocked, |row| {
            row.child(div().text_color(usage_color(1.)).child("Limit reached"))
        })
}

fn headline_with_limit(title: String, limit: &Limit, blocked: bool) -> gpui::Div {
    let left = left_percent(limit);
    let (bar_used, status, color, prefix) = if left == 0 || blocked {
        (1., "Limit reached".to_owned(), usage_color(1.), "")
    } else {
        (
            limit.used,
            format!("{left}% left"),
            Hsla::from(theme::text_soft()),
            "of ",
        )
    };
    let detail = format!(
        "{prefix}{} · resets in {}",
        limit.period.to_lowercase(),
        resets_in(limit, SystemTime::now())
    );
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .text_size(px(11.5))
        .text_color(theme::text_muted())
        .child(title)
        .child(
            div()
                .w(px(80.))
                .flex_none()
                .h(px(3.))
                .rounded_full()
                .bg(theme::on_glass())
                .child(
                    div()
                        .h_full()
                        .w(gpui::relative(bar_used))
                        .rounded_full()
                        .bg(usage_color(bar_used)),
                ),
        )
        .child(
            div()
                .flex_none()
                .font_family(theme::MONO_FONT)
                .text_size(px(11.))
                .text_color(color)
                .child(status),
        )
        .child(div().min_w_0().truncate().child(detail))
}

pub(crate) fn limit_line(limit: &Limit) -> impl IntoElement {
    let left = left_percent(limit);
    let done = left == 0;
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .text_size(px(11.))
        .text_color(theme::text_muted())
        .child(div().w(px(46.)).flex_none().child(limit.period.clone()))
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
                .w(px(56.))
                .flex_none()
                .flex()
                .justify_end()
                .font_family(theme::MONO_FONT)
                .text_color(if done {
                    usage_color(1.)
                } else {
                    Hsla::from(theme::text_soft())
                })
                .child(if done {
                    "Done".to_owned()
                } else {
                    format!("{left}% left")
                }),
        )
        .child(
            div()
                .w(px(44.))
                .flex_none()
                .flex()
                .justify_end()
                .child(resets_in(limit, SystemTime::now())),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_report_round_trips_through_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = cache_path(&dir.path().join("app-settings.json"));
        assert!(load_cached(&path).is_empty());
        let report: UsageReport = serde_json::from_value(serde_json::json!({ "accounts": [
            { "provider": "claude", "account": null, "plan": "Claude Pro", "allowance": { "state": "allowed" },
              "buckets": [{ "limitId": "unified", "name": null, "reached": null,
                "primary": { "usedPercent": 9, "windowMinutes": 300, "resetsAt": null },
                "secondary": { "usedPercent": 99, "windowMinutes": 10080, "resetsAt": null } }],
              "readAt": "2026-12-12T20:50:11.831Z" }
        ]}))
        .unwrap();
        save_cached(&path, &report);
        let loaded = load_cached(&path);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].provider, Provider::Claude);
        assert_eq!(loaded[0].plan, "Pro");
    }

    #[test]
    fn only_the_accounts_the_engine_reports_are_shown_with_their_own_plan() {
        let report: UsageReport = serde_json::from_value(serde_json::json!({ "accounts": [
            { "provider": "codex", "account": "a", "plan": "free", "allowance": { "state": "allowed" },
              "buckets": [{ "limitId": "codex", "name": null, "reached": null, "secondary": null,
                "primary": { "usedPercent": 13, "windowMinutes": 43200, "resetsAt": "2026-12-28T04:37:36.000Z" } }],
              "readAt": "2026-12-12T20:50:11.831Z" },
            { "provider": "claude", "account": null, "plan": "Claude Pro", "allowance": { "state": "allowed" },
              "buckets": [{ "limitId": "unified", "name": null, "reached": null,
                "primary": { "usedPercent": 9, "windowMinutes": 300, "resetsAt": null },
                "secondary": { "usedPercent": 99, "windowMinutes": 10080, "resetsAt": null } }],
              "readAt": "2026-12-12T20:50:11.831Z" },
            { "provider": "claude", "account": null, "plan": null,
              "allowance": { "state": "unavailable", "reason": "not signed in" },
              "buckets": [], "readAt": "2026-12-12T20:50:11.831Z" }
        ]}))
        .unwrap();
        let shown = subscriptions(&report);
        let summary: Vec<_> = shown
            .iter()
            .map(|entry| {
                let limits: Vec<_> = entry
                    .limits
                    .iter()
                    .map(|limit| (limit.period.as_str(), (limit.used * 100.).round() as i32))
                    .collect();
                (entry.provider, entry.plan.as_str(), limits)
            })
            .collect();
        assert_eq!(
            summary,
            [
                (Provider::OpenAi, "Free", vec![("Monthly", 13)]),
                (Provider::Claude, "Pro", vec![("5-hour", 9), ("Weekly", 99)]),
            ]
        );
        let tightest = most_constrained(&shown[1]).unwrap();
        assert_eq!(tightest.period, "Weekly");
        assert_eq!(left_percent(tightest), 1);
        let resets = shown[0].limits[0].resets_at.unwrap();
        let day = std::time::Duration::from_secs(86_400);
        assert_eq!(resets_in(&shown[0].limits[0], resets - day * 3), "3d");
        assert_eq!(
            resets_in(
                &shown[0].limits[0],
                resets - std::time::Duration::from_secs(5_400)
            ),
            "1h 30m"
        );
        assert_eq!(resets_in(&shown[1].limits[0], resets), "now");
    }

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
