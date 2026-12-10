//! The Open in button: opens the code sheet's file in an editor installed here.

use super::*;

/// The button that opens the panel's file in an editor, with a list of the editors installed here to pick from.
pub(crate) struct OpenIn {
    editors: Vec<Editor>,
    chosen: usize,
    open: bool,
    /// The file and line to open, from the panel.
    target: Option<(PathBuf, u32)>,
}

impl OpenIn {
    pub(crate) fn new() -> Self {
        Self {
            editors: editors::installed(),
            chosen: 0,
            open: false,
            target: None,
        }
    }

    pub(crate) fn aim(&mut self, path: PathBuf, line: u32) {
        self.target = Some((path, line));
    }

    fn launch(&self, editor: Editor, cx: &App) {
        if let Some((path, line)) = &self.target {
            cx.open_url(&editor.link(path, *line));
        }
    }
}

impl Render for OpenIn {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(&editor) = self.editors.get(self.chosen) else {
            return div();
        };
        let open = div()
            .id("open-in")
            .h_full()
            .px(px(10.))
            .flex()
            .items_center()
            .hover(|style| style.bg(theme::hover()))
            .on_click(cx.listener(move |this, _, _, cx| this.launch(editor, cx)))
            .gap(px(7.))
            .child(mark(editor))
            .child(format!("Open in {}", editor.name()));
        let pick = div()
            .id("pick-editor")
            .h_full()
            .px(px(6.))
            .flex()
            .items_center()
            .border_l_1()
            .border_color(theme::ink(0.08))
            .hover(|style| style.bg(theme::hover()))
            .on_click(cx.listener(|this, _, _, cx| {
                this.open = !this.open;
                cx.notify();
            }))
            .child(Icon::CHEVRON_DOWN.render(12., theme::text_muted()));
        div()
            .relative()
            .flex_none()
            .child(
                div()
                    .h(px(BUTTON))
                    .flex()
                    .rounded(px(7.))
                    .bg(theme::on_glass())
                    .overflow_hidden()
                    .text_size(px(12.))
                    .text_color(theme::text_soft())
                    .child(open)
                    .when(self.editors.len() > 1, |button| button.child(pick)),
            )
            // The menu hangs from the button's right end, outside its clipped corners.
            .when(self.open, |button| {
                button.child(div().absolute().top_0().right_0().child(self.menu(cx)))
            })
    }
}

impl OpenIn {
    /// The editors installed here; picking one opens the file in it and makes it the button's editor.
    fn menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let items = self.editors.iter().enumerate().map(|(index, &editor)| {
            div()
                .id(("editor", index))
                .h(px(30.))
                .px(px(10.))
                .flex()
                .items_center()
                .rounded(px(6.))
                .hover(|style| style.bg(theme::hover()))
                .gap(px(8.))
                .when(index == self.chosen, |item| item.text_color(theme::text()))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.chosen = index;
                    this.open = false;
                    this.launch(editor, cx);
                    cx.notify();
                }))
                .child(mark(editor))
                .child(editor.name())
        });
        deferred(
            anchored()
                .position_mode(AnchoredPositionMode::Local)
                .anchor(Anchor::TopRight)
                .position(point(px(0.), px(BUTTON + 6.)))
                .snap_to_window_with_margin(px(8.))
                .child(
                    div()
                        .id("editor-menu")
                        .occlude()
                        .w(px(160.))
                        .p(px(4.))
                        .flex()
                        .flex_col()
                        .rounded(px(9.))
                        .border_1()
                        .border_color(theme::glass_rim())
                        .bg(theme::surface(1.))
                        .text_size(px(12.5))
                        .text_color(theme::text_soft())
                        .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                            this.open = false;
                            cx.notify();
                        }))
                        .children(items),
                ),
        )
    }
}
