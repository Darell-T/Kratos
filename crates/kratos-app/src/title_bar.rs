//! The title bar: the sidebar button, back and forward, the open tabs, the panel buttons, usage, and the window
//! buttons. Everything clickable sits above the bar's drag area, so a click on it is a click and not a window drag.

use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, Div, Entity, FontWeight, InteractiveElement, IntoElement, MouseButton, ParentElement,
    SharedString, Stateful, StatefulInteractiveElement, Styled, Window, WindowControlArea, div, px,
};

use crate::{
    assets::Icon,
    provider::Provider,
    pulls_page::DraggedPull,
    sheet::Action,
    sidebar, theme,
    usage::UsageStack,
    working::{breathing, sheen},
};

pub(crate) const HEIGHT: f32 = 40.;
/// Room for the macOS traffic lights, which the system draws over the title bar.
const TRAFFIC_LIGHTS_WIDTH: f32 = 72.;
const LEADING: f32 = 12.;
const TAB_WIDTH: f32 = 220.;
/// The provider, settings or pull request icon at a tab's start.
const TAB_ICON: f32 = 15.;

/// What a tab shows at its start.
#[derive(Clone, Copy)]
pub(crate) enum TabMark {
    Provider(Provider),
    /// The agent is working in the tab's thread, which runs on this provider.
    Working(Provider),
    /// The tab's thread waits on you to answer.
    NeedsYou(Provider),
    Settings,
    PullRequests,
}

/// One tab as the bar shows it.
pub(crate) struct TabLabel {
    pub(crate) title: SharedString,
    pub(crate) mark: TabMark,
    pub(crate) active: bool,
}

/// What a tab was asked to do.
#[derive(Clone, Copy)]
pub(crate) enum TabAct {
    Select,
    Close,
}

pub(crate) type OnTab = Rc<dyn Fn(usize, TabAct, &mut Window, &mut App)>;

pub(crate) type DropPull = Rc<dyn Fn(&DraggedPull, &mut Window, &mut App)>;

/// What the bar shows and what its buttons do.
pub(crate) struct Bar {
    pub(crate) tabs: Vec<TabLabel>,
    pub(crate) on_tab: OnTab,
    pub(crate) new_tab: Action,
    /// Back and forward, each given only when there is somewhere to go.
    pub(crate) back: Option<Action>,
    pub(crate) forward: Option<Action>,
    /// Whether the sidebar shows, and the button that shows and hides it.
    pub(crate) sidebar: (bool, Action),
    /// In a thread, whether the session card shows, and its button.
    pub(crate) session: Option<(bool, Action)>,
    /// Whether the terminal shows, and its button.
    pub(crate) terminal: (bool, Action),
    pub(crate) usage: Entity<UsageStack>,
    /// While something is dragged, what dropping a pull request on the tabs does: open it in a new tab.
    pub(crate) drop_pull: Option<DropPull>,
}

pub(crate) fn title_bar(bar: Bar) -> impl IntoElement {
    let Bar {
        tabs,
        on_tab,
        new_tab,
        back,
        forward,
        sidebar: (sidebar_shown, toggle_sidebar),
        session,
        terminal: (terminal_shown, toggle_terminal),
        usage,
        drop_pull,
    } = bar;
    let leading = if cfg!(target_os = "macos") {
        TRAFFIC_LIGHTS_WIDTH
    } else {
        LEADING
    };
    // With the sidebar open, the tabs start where the main panel does.
    let controls = div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(2.))
        .when(sidebar_shown, |controls| {
            controls.w(px(sidebar::WIDTH - leading))
        })
        .when(!sidebar_shown, |controls| controls.mr(px(10.)))
        .child(
            toggle("sidebar-toggle", Icon::PANEL_LEFT, sidebar_shown)
                .on_click(move |_, window, cx| toggle_sidebar(window, cx)),
        )
        .child(arrow("back", Icon::CHEVRON_LEFT, back))
        .child(arrow("forward", Icon::CHEVRON_RIGHT, forward));
    let bar = div()
        .id("title-bar")
        .h(px(HEIGHT))
        .flex_none()
        .flex()
        .items_center()
        .pl(px(leading))
        .child(controls)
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
                .when_some(drop_pull, |tabs, drop| {
                    // Only while dragging does the strip take the pointer, so it stays a window drag area otherwise.
                    tabs.occlude()
                        .drag_over::<DraggedPull>(|style, _, _, _| style.bg(theme::hover()))
                        .on_drop(move |pull: &DraggedPull, window, cx| drop(pull, window, cx))
                })
                .children(
                    tabs.into_iter()
                        .enumerate()
                        .map(|(index, label)| tab(index, label, &on_tab)),
                )
                .child(
                    div()
                        .id("new-tab")
                        .occlude()
                        .size(px(30.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(7.))
                        .hover(|style| style.bg(theme::hover()))
                        .on_click(move |_, window, cx| new_tab(window, cx))
                        .child(Icon::PLUS.render(15., theme::text_muted())),
                )
                .child(div().flex_1().min_w(px(24.))),
        )
        .child(
            toggle("terminal-toggle", Icon::TERMINAL, terminal_shown)
                .on_click(move |_, window, cx| toggle_terminal(window, cx)),
        )
        .children(session.map(|(shown, toggle_card)| {
            toggle("session-toggle", Icon::DETAILS, shown)
                .on_click(move |_, window, cx| toggle_card(window, cx))
        }))
        .child(div().w(px(6.)))
        .child(usage);
    let bar = if cfg!(target_os = "windows") {
        bar.window_control_area(WindowControlArea::Drag)
    } else {
        bar.on_mouse_down(MouseButton::Left, |_, window, _| window.start_window_move())
    };
    if cfg!(target_os = "macos") {
        bar
    } else {
        bar.children(CaptionButton::ALL.map(CaptionButton::render))
    }
}

/// Back or forward: dim and still when there is nowhere to go.
fn arrow(id: &'static str, icon: Icon, go: Option<Action>) -> impl IntoElement {
    let enabled = go.is_some();
    div()
        .id(id)
        .occlude()
        .size(px(30.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(7.))
        .when(enabled, |button| {
            button.hover(|style| style.bg(theme::hover()))
        })
        .when_some(go, |button, go| {
            button.on_click(move |_, window, cx| go(window, cx))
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

/// A button that shows or hides a pane, lit while the pane shows.
fn toggle(id: &'static str, icon: Icon, shown: bool) -> Stateful<Div> {
    div()
        .id(id)
        .occlude()
        .size(px(30.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(7.))
        .when(shown, |button| button.bg(theme::on_glass()))
        .hover(|style| style.bg(theme::hover()))
        .child(icon.render(
            16.,
            if shown {
                theme::text()
            } else {
                theme::text_muted()
            },
        ))
}

/// A tab: the provider it runs on (or the thinking animation while it works), its title, and a close button that
/// shows on the open tab and under the pointer.
fn tab(index: usize, label: TabLabel, on_tab: &OnTab) -> impl IntoElement {
    let group: SharedString = format!("tab-{index}").into();
    let select = on_tab.clone();
    let close = on_tab.clone();
    let mark = match label.mark {
        TabMark::Provider(provider) => provider
            .mark()
            .render(TAB_ICON, provider.tint())
            .into_any_element(),
        TabMark::Working(provider) => sheen(
            move || provider.mark().render(TAB_ICON, provider.tint()),
            TAB_ICON,
            ("tab-working", index),
        )
        .into_any_element(),
        TabMark::NeedsYou(provider) => breathing(
            provider.mark().render(TAB_ICON, provider.tint()),
            ("tab-needs-you", index),
        )
        .into_any_element(),
        TabMark::Settings => Icon::SETTINGS
            .render(TAB_ICON, theme::text_muted())
            .into_any_element(),
        TabMark::PullRequests => Icon::PULL_REQUEST
            .render(TAB_ICON, theme::text_muted())
            .into_any_element(),
    };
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
            if label.active {
                tab.border_color(theme::glass_rim())
                    .bg(theme::on_glass())
                    .text_color(theme::text())
                    .font_weight(FontWeight::MEDIUM)
            } else {
                tab.border_color(gpui::transparent_black())
                    .text_color(theme::text_muted())
                    .hover(|style| style.bg(theme::hover()).text_color(theme::text_soft()))
            }
        })
        .on_mouse_down(MouseButton::Middle, move |_, window, cx| {
            close(index, TabAct::Close, window, cx)
        })
        .on_click(move |_, window, cx| select(index, TabAct::Select, window, cx))
        .child(div().flex_none().child(mark))
        .child(div().flex_1().min_w_0().truncate().child(label.title))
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
                .when(!label.active, |button| {
                    button
                        .invisible()
                        .group_hover(group, |style| style.visible())
                })
                .hover(|style| style.bg(theme::hover()))
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    close(index, TabAct::Close, window, cx);
                })
                .child(Icon::X.render(11., theme::text_muted()))
        })
}

/// The minimize, maximize and close buttons drawn on Windows and Linux.
#[derive(Clone, Copy)]
enum CaptionButton {
    Minimize,
    Maximize,
    Close,
}

impl CaptionButton {
    const ALL: [Self; 3] = [Self::Minimize, Self::Maximize, Self::Close];

    fn render(self) -> impl IntoElement {
        let (id, glyph, area, hover) = match self {
            Self::Minimize => ("minimize", "─", WindowControlArea::Min, theme::hover()),
            Self::Maximize => ("maximize", "□", WindowControlArea::Max, theme::hover()),
            Self::Close => ("close", "×", WindowControlArea::Close, theme::close_hover()),
        };
        // Occluding keeps the bar's drag area from claiming the button in the system's hit test.
        let button = div()
            .id(id)
            .occlude()
            .w(px(46.))
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .text_color(theme::text_muted())
            .hover(move |style| style.bg(hover).text_color(theme::text()))
            .child(glyph);
        // Windows runs these buttons itself from the hit test, which also gives maximize its snap layouts menu.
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
