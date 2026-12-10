//! The theme dropdown in the Appearance settings: the themes for the light or dark appearance in use, grouped by
//! where they come from, each with dots in its background, text and accent colors.

use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, AnyElement, Div, InteractiveElement, IntoElement, MouseButton, ParentElement,
    ScrollHandle, StatefulInteractiveElement, Styled, div, point, px,
};

use crate::{
    assets::Icon,
    menu,
    settings_page::{Change, OnChange, ThemeChange},
    theme::{self, Appearance, Palette},
    themes::{self, Source, Theme, ThemeChoice},
};

/// What the theme dropdown shows.
pub(crate) struct ThemeSettings {
    pub(crate) themes: Rc<Vec<Theme>>,
    pub(crate) choice: ThemeChoice,
    /// The appearance whose themes are listed: the mode's, or the system's in System mode.
    pub(crate) showing: Appearance,
    pub(crate) open: bool,
    pub(crate) scroll: ScrollHandle,
}

const WIDTH: f32 = 280.;
const LIST_HEIGHT: f32 = 360.;

enum Line<'a> {
    Group(Source),
    Theme(usize, &'a Theme),
}

/// The dropdown's lines: each group's heading, then its themes for `showing`, with each theme's place in `themes`.
fn lines(themes: &[Theme], showing: Appearance) -> Vec<Line<'_>> {
    let mut lines = Vec::new();
    let mut group = None;
    for (index, theme) in themes.iter().enumerate() {
        if theme.palette.appearance != showing {
            continue;
        }
        if group != Some(theme.source) {
            group = Some(theme.source);
            lines.push(Line::Group(theme.source));
        }
        lines.push(Line::Theme(index, theme));
    }
    lines
}

/// Which line of the dropdown holds the chosen theme, so it can open scrolled to it.
pub(crate) fn chosen_line(themes: &[Theme], choice: &ThemeChoice, showing: Appearance) -> usize {
    let chosen = themes::find(themes, choice.name(showing), showing);
    lines(themes, showing)
        .iter()
        .position(|line| matches!(line, Line::Theme(_, theme) if std::ptr::eq(*theme, chosen)))
        .unwrap_or(0)
}

/// A button naming the chosen theme, and under it, while open, the menu of themes. It opens on the press, so a press
/// on the button while the menu is open closes it instead of closing and reopening it.
pub(crate) fn theme_dropdown(settings: &ThemeSettings, change: &OnChange) -> Div {
    let chosen = themes::find(
        &settings.themes,
        settings.choice.name(settings.showing),
        settings.showing,
    );
    let open = settings.open;
    let toggle = change.clone();
    let button = div()
        .id("theme-button")
        .h(px(34.))
        .px(px(10.))
        .flex()
        .items_center()
        .gap(px(10.))
        .rounded(px(8.))
        .border_1()
        .border_color(theme::glass_rim())
        .bg(theme::on_glass())
        .cursor_pointer()
        .text_color(theme::text())
        .hover(|style| style.bg(theme::hover()))
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            toggle(Change::Theme(ThemeChange::Menu(!open)), window, cx)
        })
        .child(dots(&chosen.palette))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(chosen.name.clone()),
        )
        .child(Icon::CHEVRON_DOWN.render(14., theme::text_muted()));
    div()
        .relative()
        .w(px(WIDTH))
        .child(button)
        .when(open, |dropdown| {
            dropdown.child(theme_menu(settings, chosen, change))
        })
}

fn theme_menu(settings: &ThemeSettings, chosen: &Theme, change: &OnChange) -> impl IntoElement {
    let rows = lines(&settings.themes, settings.showing)
        .into_iter()
        .map(|line| match line {
            Line::Group(source) => menu::heading(source.name()).into_any_element(),
            Line::Theme(index, theme) => {
                theme_row(index, theme, std::ptr::eq(theme, chosen), change)
            }
        });
    let dismiss = change.clone();
    div().absolute().top_0().left_0().child(menu::popover(
        "theme-menu",
        Anchor::TopLeft,
        point(px(0.), px(40.)),
        WIDTH,
        move |_, window, cx| dismiss(Change::Theme(ThemeChange::Menu(false)), window, cx),
        [div()
            .id("theme-list")
            .max_h(px(LIST_HEIGHT))
            .overflow_y_scroll()
            .track_scroll(&settings.scroll)
            .children(rows)
            .into_any_element()],
    ))
}

fn theme_row(index: usize, theme: &Theme, chosen: bool, change: &OnChange) -> AnyElement {
    let change = change.clone();
    menu::item(("theme", index))
        .when(chosen, |row| {
            row.bg(theme::hover()).text_color(theme::text())
        })
        .on_click(move |_, window, cx| change(Change::Theme(ThemeChange::Theme(index)), window, cx))
        .child(dots(&theme.palette))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(theme.name.clone()),
        )
        .when(chosen, |row| {
            row.child(Icon::CHECK.render(13., theme::text_soft()))
        })
        .into_any_element()
}

/// The theme's background, text and accent colors, as three small dots.
fn dots(palette: &Palette) -> Div {
    div().flex_none().flex().gap(px(3.)).children(
        [palette.background, palette.text, palette.accent].map(|color| {
            div()
                .size(px(9.))
                .rounded_full()
                .border_1()
                .border_color(theme::ink(0.35))
                .bg(color)
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn theme(name: &str, source: Source, palette: Palette) -> Theme {
        Theme {
            name: name.to_owned().into(),
            source,
            palette,
        }
    }

    #[test]
    fn the_dropdown_opens_on_the_chosen_themes_line_past_the_group_headings() {
        let themes = [
            theme("Kratos Dark", Source::Kratos, Palette::KRATOS_DARK),
            theme("Kratos Light", Source::Kratos, Palette::KRATOS_LIGHT),
            theme("Dracula", Source::Popular, Palette::KRATOS_DARK),
            theme("Tokyo Night", Source::VsCode, Palette::KRATOS_DARK),
        ];
        let choice = ThemeChoice {
            dark: "Tokyo Night".into(),
            ..ThemeChoice::default()
        };
        assert_eq!(
            chosen_line(&themes, &choice, Appearance::Dark),
            5,
            "Kratos, Kratos Dark, Popular, Dracula, From VS Code, Tokyo Night"
        );
        assert_eq!(
            chosen_line(&themes, &choice, Appearance::Light),
            1,
            "the light list has only Kratos Light under its heading"
        );
    }
}
