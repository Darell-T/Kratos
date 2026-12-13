use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, Div, Entity, FontWeight, InteractiveElement, IntoElement, MouseButton, ParentElement,
    ScrollHandle, SharedString, Stateful, StatefulInteractiveElement, Styled, Window,
    WindowControlArea, div, px,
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
const TAB_MIN_WIDTH: f32 = 104.;
const TAB_ICON_SIZE: f32 = 15.;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ThreadActivity {
    Idle,
    Working,
    NeedsYou,
}

#[derive(Clone, Copy)]
pub(crate) enum TabIcon {
    Provider(Provider, ThreadActivity),
    Icon(Icon),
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

pub(crate) struct Toggle {
    pub(crate) active: bool,
    pub(crate) action: WindowAction,
}

pub(crate) enum NavButton {
    Disabled,
    Enabled(WindowAction),
}

pub(crate) enum PullDrop {
    Disabled,
    Active(OnDropPull),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum WindowChrome {
    Windowed,
    Fullscreen,
}

pub(crate) struct TitleBarProps {
    pub(crate) tabs: Vec<TabItem>,
    pub(crate) on_tab: OnTabAction,
    pub(crate) new_tab: WindowAction,
    pub(crate) back: NavButton,
    pub(crate) forward: NavButton,
    pub(crate) sidebar: Toggle,
    pub(crate) session: Option<Toggle>,
    pub(crate) terminal: Toggle,
    pub(crate) usage: Entity<UsageStack>,
    pub(crate) drop_pull: PullDrop,
    pub(crate) chrome: WindowChrome,
    pub(crate) tab_scroll: ScrollHandle,
}

pub(crate) fn title_bar(props: TitleBarProps) -> impl IntoElement {
    let TitleBarProps {
        tabs,
        on_tab,
        new_tab,
        back,
        forward,
        sidebar,
        session,
        terminal,
        usage,
        drop_pull,
        chrome,
        tab_scroll,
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
        .border_color(if sidebar.active {
            gpui::transparent_black().into()
        } else {
            theme::ink(0.08)
        })
        .when(!sidebar.active, |pill| pill.bg(theme::floating()))
        .child(nav_button(
            "sidebar-toggle",
            Icon::PANEL_LEFT,
            NavButton::Enabled(sidebar.action),
        ))
        .child(nav_button("back", Icon::CHEVRON_LEFT, back))
        .child(nav_button("forward", Icon::CHEVRON_RIGHT, forward));
    let leading_controls = div()
        .flex()
        .flex_none()
        .items_center()
        .when(sidebar.active, |controls| {
            controls.w(px(sidebar::WIDTH - left_padding))
        })
        .mr(px(10.))
        .child(nav_pill);
    let drop_target = match drop_pull {
        PullDrop::Active(on_drop) => Some(on_drop),
        PullDrop::Disabled => None,
    };
    let bar = div()
        .id("title-bar")
        .h(px(HEIGHT))
        .flex_none()
        .when(!theme::uses_backdrop_blur(), |bar| {
            bar.bg(theme::chrome_glass())
        })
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
                .when_some(drop_target, |tabs, on_drop| {
                    tabs.occlude()
                        .drag_over::<DraggedPull>(|style, _, _, _| style.bg(theme::hover()))
                        .on_drop(move |pull: &DraggedPull, window, cx| on_drop(pull, window, cx))
                })
                .child(
                    div()
                        .id("tab-strip")
                        .track_scroll(&tab_scroll)
                        .min_w_0()
                        .flex_shrink(1.)
                        .h_full()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .overflow_x_scroll()
                        .children(
                            tabs.into_iter()
                                .enumerate()
                                .map(|(index, item)| tab_element(index, item, &on_tab)),
                        ),
                )
                .child(
                    bar_icon_button("new-tab")
                        .hover(|style| style.bg(theme::hover()))
                        .on_click(move |_, window, cx| new_tab(window, cx))
                        .child(Icon::PLUS.render(15., theme::text_muted())),
                )
                .child(div().flex_1().min_w(px(24.))),
        )
        .child(pane_toggle_button(
            "terminal-toggle",
            Icon::TERMINAL,
            terminal,
        ))
        .children(session.map(|toggle| pane_toggle_button("session-toggle", Icon::DETAILS, toggle)))
        .child(div().w(px(6.)))
        .child(usage);
    let bar = if cfg!(target_os = "windows") {
        bar.window_control_area(WindowControlArea::Drag)
    } else {
        bar.on_mouse_down(MouseButton::Left, |_, window, _| window.start_window_move())
    };
    if cfg!(target_os = "macos") || chrome == WindowChrome::Fullscreen {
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

fn nav_button(id: &'static str, icon: Icon, button: NavButton) -> impl IntoElement {
    let action = match button {
        NavButton::Enabled(action) => Some(action),
        NavButton::Disabled => None,
    };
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

fn pane_toggle_button(id: &'static str, icon: Icon, toggle: Toggle) -> Stateful<Div> {
    let Toggle { active, action } = toggle;
    bar_icon_button(id)
        .when(active, |button| button.bg(theme::on_glass()))
        .hover(|style| style.bg(theme::hover()))
        .on_click(move |_, window, cx| action(window, cx))
        .child(icon.render(
            16.,
            if active {
                theme::text()
            } else {
                theme::text_muted()
            },
        ))
}

fn tab_element(index: usize, item: TabItem, on_tab: &OnTabAction) -> impl IntoElement {
    let group: SharedString = format!("tab-{index}").into();
    let select = on_tab.clone();
    let close_middle = on_tab.clone();
    let icon = match item.icon {
        TabIcon::Provider(provider, ThreadActivity::Idle) => provider
            .mark()
            .render(TAB_ICON_SIZE, provider.tint())
            .into_any_element(),
        TabIcon::Provider(provider, ThreadActivity::Working) => sheen(
            move || provider.mark().render(TAB_ICON_SIZE, provider.tint()),
            TAB_ICON_SIZE,
            ("tab-working", index),
        )
        .into_any_element(),
        TabIcon::Provider(provider, ThreadActivity::NeedsYou) => breathing(
            provider.mark().render(TAB_ICON_SIZE, provider.tint()),
            ("tab-needs-you", index),
        )
        .into_any_element(),
        TabIcon::Icon(icon) => icon
            .render(TAB_ICON_SIZE, theme::text_muted())
            .into_any_element(),
    };
    div()
        .id(("tab", index))
        .group(group.clone())
        .occlude()
        .h(px(30.))
        .min_w(px(TAB_MIN_WIDTH))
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
                    .bg(theme::on_glass())
                    .text_color(theme::text())
                    .font_weight(FontWeight::MEDIUM)
            } else {
                tab.border_color(gpui::transparent_black())
                    .when(!theme::uses_backdrop_blur(), |tab| tab.bg(theme::ink(0.04)))
                    .text_color(theme::text_muted())
                    .hover(|style| style.bg(theme::hover()).text_color(theme::text_soft()))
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
