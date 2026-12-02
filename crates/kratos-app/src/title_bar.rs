//! The title bar: the mark, navigation, the open tab, usage, and the window buttons.

use gpui::{
    Entity, FontWeight, InteractiveElement, IntoElement, MouseButton, ParentElement, Rgba,
    SharedString, StatefulInteractiveElement, Styled, WindowControlArea, div, px,
};

use gpui::prelude::FluentBuilder as _;

use crate::{assets::Icon, provider::Provider, sheet::Action, theme, usage::UsageStack};

pub(crate) const HEIGHT: f32 = 40.;
/// Room for the macOS traffic lights, which the system draws over the title bar.
const TRAFFIC_LIGHTS_WIDTH: f32 = 72.;

/// What the bar shows and what its buttons do.
pub(crate) struct Bar {
    /// The open tab: its title and the provider its thread runs on.
    pub(crate) title: SharedString,
    pub(crate) provider: Provider,
    /// Whether the sidebar shows, and the button that shows and hides it.
    pub(crate) sidebar: (bool, Action),
    /// In a thread, whether the session card shows, and the button that shows and hides it.
    pub(crate) session: Option<(bool, Action)>,
    pub(crate) usage: Entity<UsageStack>,
}

pub(crate) fn title_bar(bar: Bar) -> impl IntoElement {
    let Bar {
        title,
        provider,
        sidebar: (sidebar_shown, toggle_sidebar),
        session,
        usage,
    } = bar;
    let leading = if cfg!(target_os = "macos") {
        px(TRAFFIC_LIGHTS_WIDTH)
    } else {
        px(12.)
    };
    let bar = div()
        .id("title-bar")
        .h(px(HEIGHT))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(4.))
        .pl(leading)
        .child(
            div()
                .w(px(28.))
                .text_center()
                .text_color(theme::amber())
                .text_size(px(16.))
                .child("◆"),
        )
        .child(
            toggle("sidebar-toggle", Icon::PANEL_LEFT, sidebar_shown)
                .on_click(move |_, window, cx| toggle_sidebar(window, cx)),
        )
        .child(icon_button(Icon::CHEVRON_LEFT, theme::text_muted()))
        .child(icon_button(Icon::CHEVRON_RIGHT, theme::text_faint()))
        .child(tab(title, provider))
        .child(
            div()
                .size(px(32.))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(18.))
                .text_color(theme::text_muted())
                .child("+"),
        )
        .child(div().flex_1())
        .children(session.map(|(shown, toggle_card)| {
            toggle("session-toggle", Icon::DETAILS, shown)
                .mr(px(6.))
                .on_click(move |_, window, cx| toggle_card(window, cx))
        }))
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

fn icon_button(icon: Icon, color: Rgba) -> impl IntoElement {
    div()
        .size(px(32.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .hover(|style| style.bg(theme::hover()))
        .child(icon.render(16., color))
}

/// A button that shows or hides a pane, lit while the pane shows. It sits above the drag area, so a click toggles the
/// pane instead of starting a window drag.
fn toggle(id: &'static str, icon: Icon, shown: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .occlude()
        .size(px(30.))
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

/// The open tab, with the mark of the provider its thread runs on.
fn tab(title: SharedString, provider: Provider) -> impl IntoElement {
    div()
        .ml(px(120.))
        .h(px(30.))
        .min_w(px(200.))
        .px(px(12.))
        .flex()
        .items_center()
        .gap(px(8.))
        .child(provider.mark().render(13., provider.tint()))
        .rounded(px(8.))
        .border_1()
        .border_color(theme::glass_rim())
        .bg(theme::on_glass())
        .text_size(px(13.))
        .font_weight(FontWeight::MEDIUM)
        .child(title)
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
        let button = div()
            .id(id)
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
