use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, Div, Entity, FontWeight, InteractiveElement, IntoElement, MouseButton, ParentElement,
    Rgba, SharedString, Stateful, StatefulInteractiveElement, Styled, Window, WindowControlArea,
    div, px,
};

use crate::{
    assets::Icon,
    provider::Provider,
    pulls_page::DraggedPull,
    sidebar, theme,
    ui::WindowAction,
    usage::UsageStack,
    working::{breathing, sheen},
};

pub(crate) const HEIGHT: f32 = 40.;
const TRAFFIC_LIGHTS_WIDTH: f32 = 72.;
const LEFT_PADDING: f32 = 12.;
const TAB_WIDTH: f32 = 220.;
const TAB_ICON_SIZE: f32 = 15.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Backdrop {
    Glass,
    Wallpaper,
}

#[derive(Clone, Copy)]
pub(crate) enum TabIcon {
    Provider(Provider),
    Working(Provider),
    NeedsYou(Provider),
    Settings,
    PullRequests,
}

pub(crate) struct TabItem {
    pub(crate) title: SharedString,
    pub(crate) icon: TabIcon,
    pub(crate) active: bool,
}

#[derive(Clone, Copy)]
pub(crate) enum TabAction {
    Select,
    Close,
}

pub(crate) type OnTabAction = Rc<dyn Fn(usize, TabAction, &mut Window, &mut App)>;
pub(crate) type OnDropPull = Rc<dyn Fn(&DraggedPull, &mut Window, &mut App)>;

pub(crate) struct TitleBarProps {
    pub(crate) tabs: Vec<TabItem>,
    pub(crate) on_tab: OnTabAction,
    pub(crate) new_tab: WindowAction,
    pub(crate) back: Option<WindowAction>,
    pub(crate) forward: Option<WindowAction>,
    pub(crate) sidebar: (bool, WindowAction),
    pub(crate) session: Option<(bool, WindowAction)>,
    pub(crate) terminal: (bool, WindowAction),
    pub(crate) usage: Entity<UsageStack>,
    pub(crate) drop_pull: Option<OnDropPull>,
    pub(crate) backdrop: Backdrop,
    pub(crate) is_fullscreen: bool,
}

pub(crate) fn title_bar(props: TitleBarProps) -> impl IntoElement {
    let TitleBarProps {
        tabs,
        on_tab,
        new_tab,
        back,
        forward,
        sidebar: (sidebar_open, toggle_sidebar),
        session,
        terminal: (terminal_open, toggle_terminal),
        usage,
        drop_pull,
        backdrop,
        is_fullscreen,
    } = props;
    let left_padding = if cfg!(target_os = "macos") {
        TRAFFIC_LIGHTS_WIDTH
    } else {
        LEFT_PADDING
    };
    let nav_pill = div()
        .flex()
        .items_center()
        .gap(px(1.))
        .p(px(2.))
        .rounded(px(9.))
        .border_1()
        .border_color(if sidebar_open {
            gpui::transparent_black().into()
        } else {
            theme::ink(0.08)
        })
        .when(!sidebar_open, |pill| pill.bg(theme::floating()))
        .child(nav_button(
            "sidebar-toggle",
            Icon::PANEL_LEFT,
            Some(toggle_sidebar),
        ))
        .child(nav_button("back", Icon::CHEVRON_LEFT, back))
        .child(nav_button("forward", Icon::CHEVRON_RIGHT, forward));
    let leading_controls = div()
        .flex()
        .flex_none()
        .items_center()
        .when(sidebar_open, |controls| {
            controls.w(px(sidebar::WIDTH - left_padding))
        })
        .mr(px(10.))
        .child(nav_pill);
    let bar = div()
        .id("title-bar")
        .h(px(HEIGHT))
        .flex_none()
        .when(
            !theme::uses_backdrop_blur() && backdrop == Backdrop::Glass,
            |bar| bar.bg(theme::chrome_glass()),
        )
        .flex()
        .items_center()
        .pl(px(left_padding))
        .child(leading_controls)
        .child(
            div()
                .id("tabs")
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .items_center()
                .gap(px(4.))
                .rounded(px(8.))
                .when_some(drop_pull, |tabs, on_drop| {
                    tabs.occlude()
                        .drag_over::<DraggedPull>(|style, _, _, _| style.bg(theme::hover()))
                        .on_drop(move |pull: &DraggedPull, window, cx| on_drop(pull, window, cx))
                })
                .children(
                    tabs.into_iter()
                        .enumerate()
                        .map(|(index, item)| tab_element(index, item, &on_tab, backdrop)),
                )
                .child(
                    bar_icon_button("new-tab")
                        .hover(|style| style.bg(theme::hover()))
                        .on_click(move |_, window, cx| new_tab(window, cx))
                        .child(Icon::PLUS.render(15., theme::text_muted())),
                )
                .child(div().flex_1().min_w(px(24.))),
        )
        .child(
            pane_toggle_button("terminal-toggle", Icon::TERMINAL, terminal_open)
                .on_click(move |_, window, cx| toggle_terminal(window, cx)),
        )
        .children(session.map(|(open, toggle_card)| {
            pane_toggle_button("session-toggle", Icon::DETAILS, open)
                .on_click(move |_, window, cx| toggle_card(window, cx))
        }))
        .child(div().w(px(6.)))
        .child(usage);
    let bar = if cfg!(target_os = "windows") {
        bar.window_control_area(WindowControlArea::Drag)
    } else {
        bar.on_mouse_down(MouseButton::Left, |_, window, _| window.start_window_move())
    };
    if cfg!(target_os = "macos") || is_fullscreen {
        bar
    } else {
        bar.children(CaptionButton::ALL.map(CaptionButton::render))
    }
}

fn bar_icon_button(id: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .occlude()
        .size(px(30.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(7.))
}

fn nav_button(id: &'static str, icon: Icon, action: Option<WindowAction>) -> impl IntoElement {
    let enabled = action.is_some();
    bar_icon_button(id)
        .when(enabled, |button| {
            button.hover(|style| style.bg(theme::hover()))
        })
        .when_some(action, |button, action| {
            button.on_click(move |_, window, cx| action(window, cx))
        })
        .child(icon.render(
            16.,
            if enabled {
                theme::text_muted()
            } else {
                theme::text_faint()
            },
        ))
}

fn pane_toggle_button(id: &'static str, icon: Icon, active: bool) -> Stateful<Div> {
    bar_icon_button(id)
        .when(active, |button| button.bg(theme::on_glass()))
        .hover(|style| style.bg(theme::hover()))
        .child(icon.render(
            16.,
            if active {
                theme::text()
            } else {
                theme::text_muted()
            },
        ))
}

fn tab_element(
    index: usize,
    item: TabItem,
    on_tab: &OnTabAction,
    backdrop: Backdrop,
) -> impl IntoElement {
    let group: SharedString = format!("tab-{index}").into();
    let select = on_tab.clone();
    let close_middle = on_tab.clone();
    let icon = match item.icon {
        TabIcon::Provider(provider) => provider
            .mark()
            .render(TAB_ICON_SIZE, provider.tint())
            .into_any_element(),
        TabIcon::Working(provider) => sheen(
            move || provider.mark().render(TAB_ICON_SIZE, provider.tint()),
            TAB_ICON_SIZE,
            ("tab-working", index),
        )
        .into_any_element(),
        TabIcon::NeedsYou(provider) => breathing(
            provider.mark().render(TAB_ICON_SIZE, provider.tint()),
            ("tab-needs-you", index),
        )
        .into_any_element(),
        TabIcon::Settings => Icon::SETTINGS
            .render(TAB_ICON_SIZE, theme::text_muted())
            .into_any_element(),
        TabIcon::PullRequests => Icon::PULL_REQUEST
            .render(TAB_ICON_SIZE, theme::text_muted())
            .into_any_element(),
    };
    let over_wallpaper = backdrop == Backdrop::Wallpaper;
    div()
        .id(("tab", index))
        .group(group.clone())
        .occlude()
        .h(px(30.))
        .min_w(px(72.))
        .max_w(px(TAB_WIDTH))
        .flex_1()
        .pl(px(11.))
        .pr(px(4.))
        .flex()
        .items_center()
        .gap(px(8.))
        .rounded(px(8.))
        .border_1()
        .text_size(px(13.))
        .map(|tab| {
            if item.active {
                tab.border_color(theme::glass_rim())
                    .bg(if over_wallpaper {
                        theme::floating()
                    } else {
                        theme::on_glass()
                    })
                    .text_color(theme::text())
                    .font_weight(FontWeight::MEDIUM)
            } else {
                let (inactive_bg, hover_bg) = inactive_tab_backgrounds(backdrop);
                tab.border_color(gpui::transparent_black())
                    .when_some(inactive_bg, |tab, fill| tab.bg(fill))
                    .text_color(theme::text_muted())
                    .hover(move |style| style.bg(hover_bg).text_color(theme::text_soft()))
            }
        })
        .on_mouse_down(MouseButton::Middle, move |_, window, cx| {
            close_middle(index, TabAction::Close, window, cx);
        })
        .on_click(move |_, window, cx| select(index, TabAction::Select, window, cx))
        .child(div().flex_none().child(icon))
        .child(div().flex_1().min_w_0().truncate().child(item.title))
        .child({
            let close = on_tab.clone();
            div()
                .id(("close-tab", index))
                .size(px(20.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(5.))
                .when(!item.active, |button| {
                    button
                        .invisible()
                        .group_hover(group, |style| style.visible())
                })
                .hover(|style| style.bg(theme::hover()))
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    close(index, TabAction::Close, window, cx);
                })
                .child(Icon::X.render(11., theme::text_muted()))
        })
}

fn inactive_tab_backgrounds(backdrop: Backdrop) -> (Option<Rgba>, Rgba) {
    if backdrop == Backdrop::Wallpaper {
        return (Some(theme::floating()), theme::floating_hover());
    }
    let rest = (!theme::uses_backdrop_blur()).then(|| theme::ink(0.04));
    (rest, theme::hover())
}

#[derive(Clone, Copy)]
enum CaptionButton {
    Minimize,
    Maximize,
    Close,
}

impl CaptionButton {
    const ALL: [Self; 3] = [Self::Minimize, Self::Maximize, Self::Close];

    fn render(self) -> impl IntoElement {
        let (id, glyph, area, hover_bg) = match self {
            Self::Minimize => ("minimize", "─", WindowControlArea::Min, theme::hover()),
            Self::Maximize => ("maximize", "□", WindowControlArea::Max, theme::hover()),
            Self::Close => ("close", "×", WindowControlArea::Close, theme::close_hover()),
        };
        let button = div()
            .id(id)
            .occlude()
            .w(px(46.))
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .text_color(theme::text_muted())
            .hover(move |style| style.bg(hover_bg).text_color(theme::text()))
            .child(glyph);
        if cfg!(target_os = "windows") {
            button.window_control_area(area)
        } else {
            button.on_click(move |_, window, _| match self {
                Self::Minimize => window.minimize_window(),
                Self::Maximize => window.zoom_window(),
                Self::Close => window.remove_window(),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{Glass, Palette};

    #[test]
    fn inactive_tab_hover_over_wallpaper_preserves_floating_backing() {
        for palette in [Palette::KRATOS_DARK, Palette::KRATOS_LIGHT] {
            for glass in Glass::ALL {
                theme::set(palette, glass);
                let floating = theme::floating();
                let (rest, hover) = inactive_tab_backgrounds(Backdrop::Wallpaper);
                assert_eq!(rest, Some(floating));
                assert!(
                    hover.a >= floating.a,
                    "hover alpha {} dropped below floating alpha {} for {:?}",
                    hover.a,
                    floating.a,
                    glass
                );
                assert_ne!(hover, floating);
            }
        }
    }
}
