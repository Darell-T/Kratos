//! The window: a frame (title bar, sidebar, margins) of tinted glass over the system's blur of whatever is behind the
//! window, and the rounded main panel, which is solid and shows the wallpaper.

use std::{rc::Rc, sync::Arc};

use gpui::{
    AnyElement, AppContext, Bounds, Context, Entity, Focusable, ImageSource, IntoElement,
    ParentElement, Pixels, Render, RenderImage, SharedString, Size, Styled, Window, div, img,
    point, px, rgba, size,
};
use gpui_base::input::{InputEvent, TextareaState};

use crate::{
    composer::{self, SendAction, State},
    home::{home, wallpaper_focus},
    sidebar::{self, sidebar},
    theme,
    thread::{thread, title_from},
    title_bar::{self, title_bar},
    usage::UsageStack,
    wallpaper::Wallpaper,
};

/// The gap between the main panel and the window's right and bottom edges.
const PANEL_MARGIN: f32 = 8.;
const PANEL_RADIUS: f32 = 12.;

/// What the main panel shows.
enum Screen {
    /// The composer that starts a new thread.
    Home,
    /// A thread started from it.
    Thread {
        title: SharedString,
        messages: Vec<SharedString>,
    },
}

pub(crate) struct Shell {
    wallpaper: Option<Wallpaper>,
    screen: Screen,
    /// The new-thread composer's message, and the reply capsule's.
    message: Entity<TextareaState>,
    reply: Entity<TextareaState>,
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
        let message = input(
            composer::ROWS,
            "Ask anything, @ to mention a file or agent",
            window,
            cx,
        );
        let reply = input(
            composer::REPLY_ROWS,
            "Reply, or steer the agent while it works",
            window,
            cx,
        );
        message.update(cx, |state, cx| state.focus(window, cx));
        Self {
            wallpaper,
            screen: Screen::Home,
            message,
            reply,
            usage: cx.new(|_| UsageStack::default()),
        }
    }

    /// The input on screen: the new-thread composer's at home, the reply capsule's in a thread.
    fn input(&self) -> &Entity<TextareaState> {
        match self.screen {
            Screen::Home => &self.message,
            Screen::Thread { .. } => &self.reply,
        }
    }

    /// Sends what the input on screen holds. From home it starts a thread; in a thread it adds to it.
    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.input().clone();
        let text: SharedString = input.read(cx).value().trim().to_owned().into();
        if text.is_empty() {
            return;
        }
        input.update(cx, |state, cx| state.clean(window, cx));
        match &mut self.screen {
            Screen::Home => {
                self.screen = Screen::Thread {
                    title: title_from(&text),
                    messages: vec![text],
                };
                self.reply.update(cx, |state, cx| state.focus(window, cx));
            }
            Screen::Thread { messages, .. } => messages.push(text),
        }
        cx.notify();
    }

    fn new_thread(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.screen = Screen::Home;
        self.message.update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    /// The send handler both composers' buttons call.
    fn send_action(cx: &Context<Self>) -> SendAction {
        let shell = cx.weak_entity();
        Rc::new(move |window, cx| {
            shell.update(cx, |shell, cx| shell.send(window, cx)).ok();
        })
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
        let input = self.input();
        let state = State {
            has_text: !input.read(cx).value().trim().is_empty(),
            focused: input.focus_handle(cx).is_focused(window),
        };
        let send = Self::send_action(cx);
        let (title, content) = match &self.screen {
            Screen::Home => (
                SharedString::from("New thread"),
                home(&self.message, state, send).into_any_element(),
            ),
            Screen::Thread { title, messages } => (
                title.clone(),
                div()
                    .size_full()
                    // Dims the wallpaper so the conversation reads over it.
                    .bg(rgba(0x0B0B0AB8))
                    .child(thread(messages, &self.reply, state, send))
                    .into_any_element(),
            ),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::chrome_glass())
            .text_color(theme::text())
            .font_family(theme::UI_FONT)
            .text_size(px(14.))
            .child(title_bar(title, self.usage.clone()))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(sidebar(cx.listener(|shell, _, window, cx| {
                        shell.new_thread(window, cx);
                    })))
                    .child(main_panel(picture, content)),
            )
    }
}

/// A message input: its rows, its placeholder, the composers' colors, and Enter to send (Shift+Enter starts a new
/// line). Its changes, focus and Enter reach the shell.
fn input(
    rows: (usize, usize),
    placeholder: &'static str,
    window: &mut Window,
    cx: &mut Context<Shell>,
) -> Entity<TextareaState> {
    let input = cx.new(|cx| {
        let mut state = TextareaState::new(window, cx)
            .auto_grow(rows.0, rows.1)
            .placeholder(placeholder)
            .submit_on_enter(true);
        state.set_editor_style(composer::editor_style());
        state
    });
    // Send lights up with a message and the edge brightens with focus, so those changes redraw the window.
    cx.subscribe_in(
        &input,
        window,
        |shell, _, event: &InputEvent, window, cx| match event {
            InputEvent::PressEnter { shift: false, .. } => shell.send(window, cx),
            InputEvent::Change | InputEvent::Focus | InputEvent::Blur => cx.notify(),
            InputEvent::PressEnter { .. } => {}
        },
    )
    .detach();
    input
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

fn main_panel(picture: Option<Picture>, content: AnyElement) -> impl IntoElement {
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
        .child(div().absolute().size_full().child(content))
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
