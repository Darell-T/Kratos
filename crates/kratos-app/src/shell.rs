//! The window: a frame (title bar, sidebar, margins) of tinted glass over the system's blur of whatever is behind the
//! window, and the rounded main panel, which is solid and shows the wallpaper.

use std::sync::Arc;

use gpui::{
    AppContext, Bounds, Context, Entity, Focusable, ImageSource, IntoElement, ParentElement,
    Pixels, Render, RenderImage, Size, Styled, Window, div, img, point, px, size,
};
use gpui_base::input::{InputEvent, TextareaState};

use crate::{
    composer::{self, State},
    home::{home, wallpaper_focus},
    sidebar::{self, sidebar},
    theme,
    title_bar::{self, title_bar},
    usage::UsageStack,
    wallpaper::Wallpaper,
};

/// The gap between the main panel and the window's right and bottom edges.
const PANEL_MARGIN: f32 = 8.;
const PANEL_RADIUS: f32 = 12.;

pub(crate) struct Shell {
    wallpaper: Option<Wallpaper>,
    message: Entity<TextareaState>,
    usage: Entity<UsageStack>,
}

/// The wallpaper dithered for this frame, and where it sits in the main panel.
struct Picture {
    image: Arc<RenderImage>,
    bounds: Bounds<Pixels>,
}

impl Shell {
    pub(crate) fn new(
        wallpaper: Option<Wallpaper>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let message = cx.new(|cx| {
            let (rest, most) = composer::ROWS;
            let mut state = TextareaState::new(window, cx)
                .auto_grow(rest, most)
                .placeholder("Ask anything, @ to mention a file or agent");
            state.set_editor_style(composer::editor_style());
            state.focus(window, cx);
            state
        });
        // Send lights up with a message and the edge brightens with focus, so those changes redraw the window.
        cx.subscribe(&message, |_, _, event: &InputEvent, cx| {
            if matches!(
                event,
                InputEvent::Change | InputEvent::Focus | InputEvent::Blur
            ) {
                cx.notify();
            }
        })
        .detach();
        Self {
            wallpaper,
            message,
            usage: cx.new(|_| UsageStack::default()),
        }
    }

    /// Places the wallpaper in the main panel, with its subject looking out above the composer.
    fn picture(&mut self, window: &mut Window) -> Option<Picture> {
        let wallpaper = self.wallpaper.as_mut()?;
        let panel = panel_size(window);
        let placed = wallpaper.placement(panel, wallpaper_focus(panel));
        // Snapped to whole screen pixels, so the dither's dots land on the screen's own pixels.
        let scale = window.scale_factor();
        let snap = |length: Pixels| (f32::from(length) * scale).round();
        let pixels = size(
            snap(placed.size.width) as u32,
            snap(placed.size.height) as u32,
        );
        Some(Picture {
            image: wallpaper.image_at(pixels, window),
            bounds: Bounds::new(
                point(
                    px(snap(placed.origin.x) / scale),
                    px(snap(placed.origin.y) / scale),
                ),
                size(
                    px(pixels.width as f32 / scale),
                    px(pixels.height as f32 / scale),
                ),
            ),
        })
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let picture = self.picture(window);
        let state = State {
            has_text: !self.message.read(cx).value().trim().is_empty(),
            focused: self.message.focus_handle(cx).is_focused(window),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::chrome_glass())
            .text_color(theme::text())
            .font_family(theme::UI_FONT)
            .text_size(px(14.))
            .child(title_bar("New thread", self.usage.clone()))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(sidebar())
                    .child(main_panel(picture, &self.message, state)),
            )
    }
}

impl Picture {
    fn element(self) -> impl IntoElement {
        img(ImageSource::Render(self.image))
            .absolute()
            .left(self.bounds.origin.x)
            .top(self.bounds.origin.y)
            .w(self.bounds.size.width)
            .h(self.bounds.size.height)
    }
}

fn main_panel(
    picture: Option<Picture>,
    message: &Entity<TextareaState>,
    state: State,
) -> impl IntoElement {
    div()
        .relative()
        .flex_1()
        .min_w_0()
        .mr(px(PANEL_MARGIN))
        .mb(px(PANEL_MARGIN))
        .rounded(px(PANEL_RADIUS))
        .border_1()
        .border_color(theme::glass_rim())
        .bg(theme::window())
        .overflow_hidden()
        .children(picture.map(Picture::element))
        .child(home(message, state))
}

/// The main panel's inside size, from the window's: what the title bar, the sidebar, the margins and the 1px border
/// leave.
fn panel_size(window: &Window) -> Size<Pixels> {
    let viewport = window.viewport_size();
    size(
        viewport.width - px(sidebar::WIDTH + PANEL_MARGIN + 2.),
        viewport.height - px(title_bar::HEIGHT + PANEL_MARGIN + 2.),
    )
}
