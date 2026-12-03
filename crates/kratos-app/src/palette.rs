//! The command palette (Ctrl+K): one box that finds threads, files and actions by name. The arrow keys pick, Enter
//! runs, and Escape closes.

use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnimationExt as _, AnyElement, App, Entity, InteractiveElement, IntoElement, MouseButton,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, Window, div, px, rgba,
};
use gpui_base::{Textarea, input::TextareaState};

use crate::{
    assets::Icon, file_icon::FileIcon, frost::frosted, menu, motion, motion::Glide,
    provider::Provider, sheet::Action, theme, threads::ThreadId,
};

const WIDTH: f32 = 600.;
/// The most rows found, and the most shown at once; the rest scroll.
const MOST: usize = 50;
const SHOWN: usize = 10;
const ROW: f32 = 36.;
/// The space around the rows.
const INSET: f32 = 6.;

/// What a row of the palette does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Run {
    NewThread,
    NewTab,
    ToggleSidebar,
    ToggleTerminal,
    ToggleDetails,
    ViewCode,
    Settings,
    Thread(ThreadId),
    File(SharedString),
}

/// What a row shows at its start.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Mark {
    Icon(Icon),
    Provider(Provider),
    File,
}

/// A row of the palette.
#[derive(Clone, Debug)]
pub(crate) struct Command {
    pub(crate) mark: Mark,
    pub(crate) label: SharedString,
    /// A quiet note at the end: a shortcut, or where a file sits.
    pub(crate) note: SharedString,
    pub(crate) run: Run,
}

/// The palette while it is open.
pub(crate) struct Palette {
    pub(crate) input: Entity<TextareaState>,
    selected: usize,
    scroll: Glide,
}

impl Palette {
    pub(crate) fn new(input: Entity<TextareaState>) -> Self {
        Self {
            input,
            selected: 0,
            scroll: Glide::new(),
        }
    }

    pub(crate) fn selected(&self) -> usize {
        self.selected
    }

    /// Picks row `index` and glides the list to show it.
    pub(crate) fn select(&mut self, index: usize) {
        self.selected = index;
        let top = INSET + ROW * index as f32;
        self.scroll.reveal(top - INSET, top + ROW + INSET);
    }
}

/// How well `label` matches `query`, or `None` if it does not. Higher is better: the query as a run of the label beats
/// its letters spread out, and an earlier run beats a later one.
pub(crate) fn score(label: &str, query: &str) -> Option<i32> {
    let label = label.to_lowercase();
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return Some(0);
    }
    if let Some(at) = label.find(&query) {
        let word_start = at == 0 || !label[..at].ends_with(char::is_alphanumeric);
        return Some(1000 - at as i32 + if word_start { 100 } else { 0 });
    }
    let mut letters = label.chars();
    query
        .chars()
        .all(|wanted| letters.any(|letter| letter == wanted))
        .then_some(10)
}

/// The commands that match `query`, best first, each kind keeping its own order among equals.
pub(crate) fn filter(commands: Vec<Command>, query: &str) -> Vec<Command> {
    let mut found: Vec<(i32, Command)> = commands
        .into_iter()
        .filter_map(|command| Some((score(&command.label, query)?, command)))
        .collect();
    found.sort_by_key(|(score, _)| -score);
    found
        .into_iter()
        .map(|(_, command)| command)
        .take(MOST)
        .collect()
}

/// What a click or Enter on a row does.
pub(crate) type OnRun = Rc<dyn Fn(Run, &mut Window, &mut App)>;

pub(crate) fn render(
    palette: &Palette,
    found: &[Command],
    run: OnRun,
    close: Action,
) -> impl IntoElement + use<> {
    let rows: Vec<AnyElement> = found
        .iter()
        .enumerate()
        .map(|(index, command)| {
            let run = run.clone();
            let what = command.run.clone();
            menu::item(("palette", index))
                .flex_none()
                .h(px(ROW))
                .when(index == palette.selected, |row| {
                    row.bg(theme::hover()).text_color(theme::text())
                })
                .on_click(move |_, window, cx| run(what.clone(), window, cx))
                .child(match command.mark {
                    Mark::Icon(icon) => icon.render(15., theme::text_muted()).into_any_element(),
                    Mark::Provider(provider) => provider
                        .mark()
                        .render(14., provider.tint())
                        .into_any_element(),
                    Mark::File => FileIcon::file(&command.label)
                        .render(15.)
                        .into_any_element(),
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(command.label.clone()),
                )
                .child(menu::shortcut(command.note.clone()))
                .into_any_element()
        })
        .collect();
    // A full-window layer: the palette near the top, and a click anywhere else closes it.
    div()
        .id("palette-layer")
        .occlude()
        .absolute()
        .size_full()
        .flex()
        .justify_center()
        .items_start()
        .pt(px(72.))
        .bg(rgba(0x00000033))
        .on_mouse_down(MouseButton::Left, move |_, window, cx| close(window, cx))
        .child(frosted(
            14.,
            32.,
            div()
                .id("palette")
                .occlude()
                .w(px(WIDTH))
                .flex()
                .flex_col()
                .rounded(px(14.))
                .border_1()
                .border_color(theme::glass_rim())
                .bg(theme::surface(0.94))
                .shadow(vec![gpui::BoxShadow {
                    color: gpui::Hsla::black().opacity(0.5),
                    offset: gpui::point(px(0.), px(24.)),
                    blur_radius: px(60.),
                    spread_radius: px(0.),
                    inset: false,
                }])
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .h(px(50.))
                        .px(px(16.))
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .border_b_1()
                        .border_color(theme::divider())
                        .text_size(px(15.))
                        .child(Icon::SEARCH.render(16., theme::text_muted()))
                        .child(div().flex_1().child(Textarea::new(&palette.input))),
                )
                .child(
                    div()
                        .relative()
                        .child(
                            div()
                                .id("palette-rows")
                                .max_h(px(ROW * SHOWN as f32 + INSET * 2.))
                                .overflow_y_scroll()
                                .track_scroll(&palette.scroll.handle)
                                .p(px(INSET))
                                .flex()
                                .flex_col()
                                .text_size(px(13.))
                                .text_color(theme::text_soft())
                                .children(rows)
                                .when(found.is_empty(), |list| {
                                    list.child(
                                        div()
                                            .h(px(64.))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_color(theme::text_muted())
                                            .child("Nothing matches. Try fewer letters."),
                                    )
                                }),
                        )
                        .child(palette.scroll.wheel()),
                ),
        ))
        // The layer darkens in as the palette drops a few pixels into place.
        .with_animation("appear", motion::appear(motion::QUICK), |layer, shown| {
            layer.opacity(shown).pt(px(64. + 8. * shown))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_of_the_label_beats_spread_letters_and_misses_are_left_out() {
        let run = score("Show or hide the terminal", "term").expect("a match");
        let spread = score("Toggle the sidebar", "tsb").expect("letters in order");
        assert!(run > spread);
        assert_eq!(score("Settings", "xyz"), None);
        assert!(score("sheet.rs", "sheet") > score("crates/sheet.rs", "sheet"));
    }

    #[test]
    fn the_best_matches_come_first() {
        let command = |label: &'static str| Command {
            mark: Mark::Icon(Icon::FILE),
            label: label.into(),
            note: "".into(),
            run: Run::NewThread,
        };
        let found = filter(
            vec![
                command("New tab"),
                command("Settings"),
                command("Toggle sidebar"),
            ],
            "set",
        );
        let labels: Vec<_> = found.iter().map(|command| command.label.as_ref()).collect();
        assert_eq!(labels, ["Settings"]);
    }
}
