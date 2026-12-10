//! The terminal's text input. Plain typing and every input method reach the shell through here: the window hands
//! over each committed piece of text, and while an input method composes, the panel shows the unfinished text at
//! the cursor. A shell has no notion of a half-typed character, so nothing reaches it until the input method commits.

use std::ops::Range;

use alacritty_terminal::grid::Scroll;
use gpui::{
    Bounds, Context, EntityInputHandler, Pixels, Point, UTF16Selection, Window, point, px, size,
};

use super::{LINE_HEIGHT, TerminalPanel};

impl TerminalPanel {
    /// Sends committed text to the shell and brings its prompt back into view.
    fn type_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.composing = None;
        if self.search.is_some() {
            return self.search_for(text, cx);
        }
        if let Some(session) = self.session()
            && !text.is_empty()
        {
            let session = session.borrow();
            let mut term = session.term.lock();
            term.selection = None;
            term.scroll_display(Scroll::Bottom);
            drop(term);
            session.write(text.as_bytes().to_vec());
        }
        cx.notify();
    }

    fn composing_len(&self) -> usize {
        self.composing
            .as_ref()
            .map_or(0, |text| text.encode_utf16().count())
    }
}

impl EntityInputHandler for TerminalPanel {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let text: Vec<u16> = self.composing.as_ref()?.encode_utf16().collect();
        let range = range.start.min(text.len())..range.end.min(text.len());
        *adjusted = Some(range.clone());
        Some(String::from_utf16_lossy(&text[range]))
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let end = self.composing_len();
        Some(UTF16Selection {
            range: end..end,
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.composing.as_ref().map(|_| 0..self.composing_len())
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.composing = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        _range: Option<Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.type_text(text, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _range: Option<Range<usize>>,
        text: &str,
        _selected: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.composing = (!text.is_empty()).then(|| text.to_owned().into());
        cx.notify();
    }

    /// Where the input method puts its list of candidates: just under the cursor.
    fn bounds_for_range(
        &mut self,
        _range: Range<usize>,
        _element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let session = self.session()?;
        let session = session.borrow();
        let term = session.term.lock();
        let cursor = term.grid().cursor.point;
        let row = cursor.line.0 + term.grid().display_offset() as i32;
        let grid = self.grid.get();
        let width = px(self.cell.get());
        let at = point(
            grid.origin.x + width * cursor.column.0 as f32,
            grid.origin.y + px(LINE_HEIGHT) * row as f32,
        );
        Some(Bounds::new(at, size(width, px(LINE_HEIGHT))))
    }

    fn character_index_for_point(
        &mut self,
        _point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}
