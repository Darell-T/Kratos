//! The settings page: what a new thread starts with, the effort meter's colors, the wallpaper, the terminal's default
//! shell, and the keyboard shortcuts.

use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, Div, Entity, FontWeight, InteractiveElement, IntoElement, MouseButton,
    MouseMoveEvent, ParentElement, SharedString, StatefulInteractiveElement, Styled, Window,
    canvas, div, px, relative, rgb,
};
use gpui_base::{Textarea, input::TextareaState};

use crate::{
    access::{self, Access},
    appearance::{ThemeSettings, theme_dropdown},
    assets::Icon,
    effort::{self, Colors, Effort, Slot},
    keys,
    motion::Glide,
    provider::{AgentColors, Model, Provider, SWATCHES},
    theme::{self, Appearance, Glass},
    themes::Mode,
    wallpaper::{Dial, Look},
    working::{Mark, working},
};

const WIDTH: f32 = 680.;

/// A change made on the page.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Change {
    /// A model, picked itself or as the first of a provider picked.
    Model(Model),
    Effort(Effort),
    Access(Access),
    Plan(bool),
    Wallpaper(WallpaperChange),
    Shell(usize),
    /// One of the effort meter's preset palettes, by its place in the list.
    Palette(usize),
    ColorSlot(Slot),
    /// A company's agent color, from a swatch or Reset.
    AgentColor(Provider, u32),
    Theme(ThemeChange),
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum ThemeChange {
    Mode(Mode),
    Glass(Glass),
    /// A theme, by its place in the list of every theme.
    Theme(usize),
    /// The theme dropdown opening or closing.
    Menu(bool),
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum WallpaperChange {
    Choose,
    Remove,
    Look(Look),
}

pub(crate) type OnChange = Rc<dyn Fn(Change, &mut Window, &mut App)>;

/// What the page shows.
pub(crate) struct Settings {
    pub(crate) model: Model,
    pub(crate) effort: Effort,
    pub(crate) colors: Colors,
    pub(crate) color_slot: Slot,
    pub(crate) color_hex: Entity<TextareaState>,
    pub(crate) agent_colors: AgentColors,
    /// The boxes each company's agent color is typed in, in the order of `Provider::ALL`.
    pub(crate) agent_hex: [Entity<TextareaState>; Provider::ALL.len()],
    pub(crate) access: Access,
    pub(crate) plan: bool,
    /// The wallpaper's file name, if there is one.
    pub(crate) wallpaper: Option<SharedString>,
    pub(crate) wallpaper_look: Look,
    pub(crate) shells: Vec<&'static str>,
    pub(crate) shell: usize,
    pub(crate) scroll: Glide,
    pub(crate) themes: ThemeSettings,
}

pub(crate) fn settings_page(settings: Settings, change: OnChange) -> impl IntoElement {
    let pick = |what: Change| {
        let change = change.clone();
        move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut App| change(what, window, cx)
    };
    let providers = Provider::ALL.into_iter().map(|provider| {
        option(
            ("provider", provider as usize),
            provider == settings.model.subscription,
            div()
                .flex()
                .items_center()
                .gap(px(7.))
                .child(provider.mark().render(13., provider.tint()))
                .child(provider.name()),
        )
        .on_click(pick(Change::Model(provider.default_model())))
        .into_any_element()
    });
    let models = settings
        .model
        .subscription
        .models()
        .iter()
        .enumerate()
        .map(|(index, &model)| {
            let maker = (model.maker != model.subscription)
                .then(|| model.maker.mark().render(12., model.maker.tint()));
            option(
                ("model", index),
                model == settings.model,
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .children(maker)
                    .child(model.name),
            )
            .on_click(pick(Change::Model(model)))
            .into_any_element()
        });
    let efforts = Effort::offered(settings.model).iter().map(|&effort| {
        option(
            ("effort", effort as usize),
            effort == settings.effort,
            div().child(effort.name()),
        )
        .on_click(pick(Change::Effort(effort)))
        .into_any_element()
    });
    let shells = settings.shells.iter().enumerate().map(|(index, name)| {
        option(
            ("shell", index),
            index == settings.shell,
            div().child(*name),
        )
        .on_click(pick(Change::Shell(index)))
        .into_any_element()
    });
    let page = div()
        .id("settings-page")
        .size_full()
        .overflow_y_scroll()
        .track_scroll(&settings.scroll.handle)
        .flex()
        .flex_col()
        .items_center()
        .px(px(24.))
        .py(px(40.))
        .child(
            div()
                // Its own height rather than the page's, so the page has something to scroll.
                .flex_none()
                .w(px(WIDTH))
                .max_w_full()
                .flex()
                .flex_col()
                .gap(px(28.))
                .child(
                    div()
                        .text_size(px(22.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Settings"),
                )
                .child(appearance(&settings.themes, &change))
                .child(section(
                    "New threads",
                    "What a thread starts with. You can change each thread on its own from its composer.",
                    vec![
                        field("Provider", segmented(providers)),
                        field("Model", segmented(models)),
                        field("Effort", segmented(efforts)),
                        field("Permissions", permissions(settings.access, &change)),
                        field(
                            "Plan mode",
                            div()
                                .id("plan")
                                .flex()
                                .items_center()
                                .gap(px(10.))
                                .cursor_pointer()
                                .on_click(pick(Change::Plan(!settings.plan)))
                                .child(access::switch(settings.plan))
                                .child(div().text_color(theme::text_soft()).child(access::PLAN_DETAIL)),
                        ),
                    ],
                ))
                .child(effort_colors(&settings, &change))
                .child(agent_colors(&settings, &change))
                .child(section(
                    "Wallpaper",
                    "The picture behind the new-thread composer. Threads sit on frosted glass instead.",
                    wallpaper_rows(&settings, &change, field(
                        "Picture",
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(theme::text_soft())
                                    .child(settings.wallpaper.clone().unwrap_or("None".into())),
                            )
                            .child(button("choose-wallpaper", "Choose picture…").on_click(pick(Change::Wallpaper(WallpaperChange::Choose))))
                            .when(settings.wallpaper.is_some(), |row| {
                                row.child(button("remove-wallpaper", "Remove").on_click(pick(Change::Wallpaper(WallpaperChange::Remove))))
                            }),
                    )),
                ))
                .child(section(
                    "Terminal",
                    "The shell a new terminal starts. The + menu in the terminal starts any of them.",
                    vec![field("Default shell", segmented(shells))],
                ))
                .child(section(
                    "Keyboard shortcuts",
                    "",
                    keys::SHORTCUTS
                        .iter()
                        .map(|(_, _, what)| (keys::label(what), *what))
                        .chain(keys::COMPOSER_SHORTCUTS)
                        .map(|(keys, what)| shortcut(keys, what))
                        .collect(),
                )),
        );
    div()
        .relative()
        .size_full()
        .child(page)
        .child(settings.scroll.wheel())
}

/// The permission cards, side by side while they fit and one under another when the page is narrow.
fn permissions(current: Access, change: &OnChange) -> Div {
    let cards = Access::ALL.into_iter().map(|access| {
        let chosen = access == current;
        let change = change.clone();
        div()
            .id(("access", access as usize))
            .flex_grow(1.)
            .flex_basis(px(190.))
            // Without this each card claims its sentence's full width, and Yolo drops under the other two.
            .min_w_0()
            .p(px(12.))
            .flex()
            .flex_col()
            .gap(px(6.))
            .rounded(px(10.))
            .border_1()
            .cursor_pointer()
            .map(|card| {
                if chosen {
                    card.border_color(theme::ink(0.2)).bg(theme::hover())
                } else {
                    card.border_color(theme::ink(0.07))
                        .hover(|style| style.bg(theme::on_glass()))
                }
            })
            .debug_selector(|| format!("access-{}", access.name()))
            .on_click(move |_, window, cx| change(Change::Access(access), window, cx))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .text_color(access.color())
                    .child(access.icon().render(13., access.color()))
                    .child(access.name()),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .line_height(px(17.))
                    .text_color(theme::text_muted())
                    .child(access.detail()),
            )
    });
    div().flex().flex_wrap().gap(px(8.)).children(cards)
}

/// The light, dark or system mode, and the themes for the appearance in use.
fn appearance(themes: &ThemeSettings, change: &OnChange) -> Div {
    let modes = Mode::ALL.into_iter().map(|mode| {
        let change = change.clone();
        option(
            ("theme-mode", mode as usize),
            mode == themes.choice.mode,
            div().child(mode.name()),
        )
        .on_click(move |_, window, cx| change(Change::Theme(ThemeChange::Mode(mode)), window, cx))
        .into_any_element()
    });
    let showing = match themes.showing {
        Appearance::Light => "light",
        Appearance::Dark => "dark",
    };
    let mode_detail: SharedString = match themes.choice.mode {
        Mode::System => format!("Follows your system, which is {showing} now.").into(),
        Mode::Light | Mode::Dark => format!("Always {showing}.").into(),
    };
    let glasses = Glass::ALL.into_iter().map(|glass| {
        let change = change.clone();
        option(
            ("window-glass", glass as usize),
            glass == themes.choice.glass,
            div().child(glass.name()),
        )
        .debug_selector(|| format!("window-glass-{}", glass.name()))
        .on_click(move |_, window, cx| change(Change::Theme(ThemeChange::Glass(glass)), window, cx))
        .into_any_element()
    });
    let glass_detail = match themes.choice.glass {
        Glass::SeeThrough => "Your desktop shows through, blurred.",
        Glass::Clear => "Your desktop shows sharp. The sidebar keeps a tint.",
        Glass::Solid => "Filled with the theme's color.",
    };
    let list_label = match themes.showing {
        Appearance::Light => "Light theme",
        Appearance::Dark => "Dark theme",
    };
    section(
        "Appearance",
        "How Kratos looks on this computer. Themes come from Kratos, a few popular ones, and the VS Code and Zed themes you have installed.",
        vec![
            field("Mode", explained(segmented(modes), mode_detail)),
            field(list_label, theme_dropdown(themes, change)),
            field("Window", explained(segmented(glasses), glass_detail)),
        ],
    )
}

/// The effort meter's palette: the presets, a still brain at each level in the chosen colors, and every color on its
/// own, picked and then typed as hex.
fn effort_colors(settings: &Settings, change: &OnChange) -> Div {
    let pick = |what: Change| {
        let change = change.clone();
        move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut App| change(what, window, cx)
    };
    let presets = effort::PRESETS.iter().enumerate().map(|(index, preset)| {
        option(
            ("palette", index),
            preset.colors == settings.colors,
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(div().flex().children(preset.colors.levels.map(swatch)))
                .child(preset.name),
        )
        .on_click(pick(Change::Palette(index)))
        .into_any_element()
    });
    let custom =
        settings.colors.preset().is_none().then(|| {
            option(("palette", usize::MAX), true, div().child("Custom")).into_any_element()
        });
    let colors = settings.colors;
    let preview = div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, (), window, _| effort::paint_levels(bounds, &colors, window),
            )
            .w_full()
            .h(px(30.)),
        )
        .child(div().flex().children(Effort::ALL[..5].iter().map(|level| {
            div()
                .flex_1()
                .flex()
                .justify_center()
                .text_size(px(11.))
                .text_color(theme::text_muted())
                .child(level.name())
        })));
    let slots = Slot::ALL.into_iter().map(|slot| {
        let chosen = slot == settings.color_slot;
        div()
            .id((
                "color-slot",
                Slot::ALL.iter().position(|each| *each == slot).unwrap_or(0),
            ))
            .h(px(28.))
            .px(px(8.))
            .flex()
            .items_center()
            .gap(px(7.))
            .rounded(px(7.))
            .border_1()
            .cursor_pointer()
            .map(|chip| {
                if chosen {
                    chip.border_color(theme::ink(0.25))
                        .bg(theme::hover())
                        .text_color(theme::text())
                } else {
                    chip.border_color(theme::ink(0.07))
                        .text_color(theme::text_muted())
                        .hover(|style| style.text_color(theme::text()))
                }
            })
            .on_click(pick(Change::ColorSlot(slot)))
            .child(swatch(colors.get(slot)).size(px(12.)).rounded(px(3.)))
            .child(slot.name())
            .into_any_element()
    });
    section(
        "Effort colors",
        "The colors of the effort meter's dots and its brain. Max lights each lobe in its own color.",
        vec![
            field("Palette", segmented(presets.chain(custom))),
            field("Preview", preview),
            field(
                "Customize",
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(div().flex().flex_wrap().gap(px(6.)).children(slots))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_color(theme::text_muted())
                                    .child(format!("{} #", settings.color_slot.name())),
                            )
                            .child(
                                div()
                                    .w(px(120.))
                                    .h(px(30.))
                                    .px(px(8.))
                                    .flex()
                                    .items_center()
                                    .rounded(px(7.))
                                    .bg(theme::on_glass())
                                    .font_family(theme::MONO_FONT)
                                    .child(Textarea::new(&settings.color_hex)),
                            ),
                    ),
            ),
        ],
    )
}

/// Each company's agent color: a moving preview of its working ring and grid, the swatches, and the color as hex, where
/// any color can be typed.
fn agent_colors(settings: &Settings, change: &OnChange) -> Div {
    let rows = Provider::ALL
        .into_iter()
        .zip(&settings.agent_hex)
        .map(|(provider, hex)| {
            agent_color_row(provider, settings.agent_colors.get(provider), hex, change)
        })
        .collect();
    section(
        "Agent colors",
        "The color of each company's working ring in chat and its working grid in the sidebar and on tabs. Pick one, or type \
         any color as hex.",
        rows,
    )
}

fn agent_color_row(
    provider: Provider,
    color: u32,
    hex: &Entity<TextareaState>,
    change: &OnChange,
) -> AnyElement {
    let pick = |color: u32| {
        let change = change.clone();
        move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut App| {
            change(Change::AgentColor(provider, color), window, cx)
        }
    };
    let ids = SharedString::from(format!("agent-swatch-{}", provider.name()));
    let swatches = SWATCHES.iter().enumerate().map(|(index, &swatch)| {
        div()
            .id((ids.clone(), index))
            .size(px(18.))
            .rounded(px(5.))
            .bg(rgb(swatch))
            .cursor_pointer()
            .when(swatch == color, |chosen| {
                chosen.border_2().border_color(theme::text())
            })
            .on_click(pick(swatch))
    });
    div()
        .h(px(40.))
        .flex()
        .items_center()
        .gap(px(12.))
        .border_b_1()
        .border_color(theme::divider())
        .child(
            div()
                .w(px(64.))
                .text_color(theme::text_soft())
                .child(provider.name()),
        )
        .child(working(Mark::Atom, rgb(color), 16.))
        .child(working(Mark::Mori, rgb(color), 13.))
        .child(div().ml(px(6.)).flex().gap(px(8.)).children(swatches))
        .child(div().flex_1())
        .child(
            div()
                .w(px(96.))
                .h(px(28.))
                .px(px(8.))
                .flex()
                .items_center()
                .gap(px(2.))
                .rounded(px(7.))
                .bg(theme::on_glass())
                .font_family(theme::MONO_FONT)
                .child(div().text_color(theme::text_muted()).child("#"))
                .child(div().flex_1().child(Textarea::new(hex))),
        )
        .when(color != provider.color(), |row| {
            let reset = SharedString::from(format!("agent-reset-{}", provider.name()));
            row.child(button(reset, "Reset").on_click(pick(provider.color())))
        })
        .into_any_element()
}

/// The wallpaper section's rows: the picture, then the dither switch and a slider for each dial of its look.
fn wallpaper_rows(settings: &Settings, change: &OnChange, picture: AnyElement) -> Vec<AnyElement> {
    let look = settings.wallpaper_look;
    let dither = {
        let change = change.clone();
        let flipped = Look {
            dither: !look.dither,
            ..look
        };
        div()
            .id("dither")
            .cursor_pointer()
            .on_click(move |_, window, cx| {
                change(
                    Change::Wallpaper(WallpaperChange::Look(flipped)),
                    window,
                    cx,
                )
            })
            .child(explained(
                div().child(access::switch(look.dither)),
                "Draw the picture as a fine pattern of dots. Off, it shows as it is.",
            ))
    };
    std::iter::once(picture)
        .chain([field("Dither", dither)])
        .chain(Dial::ALL.map(|dial| slider(dial, look, change)))
        .collect()
}

/// A slider with a stop for each step of `dial`'s range. Pressing a stop, or dragging across them, sets the dial.
fn slider(dial: Dial, look: Look, change: &OnChange) -> AnyElement {
    let (low, high, step) = dial.range();
    let value = dial.of(look);
    let stops: Vec<u8> = (low..=high).step_by(step.into()).collect();
    let at = stops
        .iter()
        .position(|&stop| stop >= value)
        .unwrap_or(stops.len() - 1);
    // Each stop is a cell of the track, and the thumb sits at its cell's middle.
    let shown = (at as f32 + 0.5) / stops.len() as f32;
    let cells = stops.iter().map(|&stop| {
        let set = Change::Wallpaper(WallpaperChange::Look(dial.set(look, stop)));
        let pressed = change.clone();
        let dragged = change.clone();
        div()
            .id((dial.name(), usize::from(stop)))
            .debug_selector(move || format!("{}-{stop}", dial.name()))
            .flex_1()
            .h_full()
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                pressed(set, window, cx)
            })
            .on_mouse_move(move |event: &MouseMoveEvent, window, cx| {
                if event.pressed_button == Some(MouseButton::Left) && stop != value {
                    dragged(set, window, cx);
                }
            })
    });
    let track = div()
        .relative()
        .h(px(20.))
        .child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .top(px(8.))
                .h(px(4.))
                .rounded_full()
                .bg(theme::ink(0.12)),
        )
        .child(
            div()
                .absolute()
                .left_0()
                .top(px(8.))
                .h(px(4.))
                .w(relative(shown))
                .rounded_full()
                .bg(theme::accent()),
        )
        .child(
            div()
                .absolute()
                .top(px(3.))
                .left(relative(shown))
                .ml(px(-7.))
                .size(px(14.))
                .rounded_full()
                .bg(theme::text()),
        )
        .child(div().absolute().size_full().flex().children(cells));
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(
            div()
                .flex()
                .justify_between()
                .text_size(px(12.))
                .child(div().text_color(theme::text_muted()).child(dial.name()))
                .child(
                    div()
                        .text_color(theme::text_soft())
                        .child(format!("{value}%")),
                ),
        )
        .child(track)
        .into_any_element()
}

fn shortcut(keys: &'static str, what: &'static str) -> AnyElement {
    div()
        .h(px(32.))
        .flex()
        .items_center()
        .border_b_1()
        .border_color(theme::divider())
        .child(div().flex_1().text_color(theme::text_soft()).child(what))
        .child(
            div()
                .px(px(7.))
                .py(px(2.))
                .rounded(px(5.))
                .border_1()
                .border_color(theme::ink(0.1))
                .bg(theme::on_glass())
                .font_family(theme::MONO_FONT)
                .text_size(px(11.5))
                .text_color(theme::text_soft())
                .child(keys),
        )
        .into_any_element()
}

/// A small square of `color`.
fn swatch(color: u32) -> Div {
    div().size(px(10.)).bg(rgb(color))
}

fn section(title: &'static str, detail: &'static str, rows: Vec<AnyElement>) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(14.))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .text_size(px(15.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title),
                )
                .when(!detail.is_empty(), |heading| {
                    heading.child(
                        div()
                            .text_size(px(12.5))
                            .text_color(theme::text_muted())
                            .child(detail),
                    )
                }),
        )
        .child(
            div()
                .p(px(16.))
                .flex()
                .flex_col()
                .gap(px(16.))
                .rounded(px(12.))
                .border_1()
                .border_color(theme::glass_rim())
                .bg(theme::card())
                .text_size(px(13.))
                .children(rows),
        )
}

fn field(label: &'static str, control: impl IntoElement) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(
            div()
                .text_size(px(12.))
                .text_color(theme::text_muted())
                .child(label),
        )
        .child(control)
        .into_any_element()
}

/// A switch with a sentence about its choice beside it. The switch keeps its width and the sentence wraps, so a long
/// sentence never pushes one of the options onto a second line.
fn explained(switch: Div, detail: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(12.))
        .child(switch.flex_none())
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_color(theme::text_muted())
                .child(detail.into()),
        )
}

fn segmented(options: impl IntoIterator<Item = AnyElement>) -> Div {
    div()
        .p(px(3.))
        .flex()
        .flex_wrap()
        .gap(px(3.))
        .rounded(px(9.))
        .bg(theme::on_glass())
        .children(options)
}

fn option(id: (&'static str, usize), chosen: bool, label: Div) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .h(px(30.))
        .px(px(12.))
        .flex()
        .items_center()
        .rounded(px(7.))
        .cursor_pointer()
        .map(|option| {
            if chosen {
                option.bg(theme::hover()).text_color(theme::text())
            } else {
                option
                    .text_color(theme::text_muted())
                    .hover(|style| style.text_color(theme::text()))
            }
        })
        .child(label)
}

fn button(id: impl Into<gpui::ElementId>, label: &'static str) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .h(px(30.))
        .px(px(12.))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .rounded(px(8.))
        .cursor_pointer()
        .bg(theme::on_glass())
        .text_color(theme::text_soft())
        .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
        .when(label.ends_with('…'), |button| {
            button.child(Icon::IMAGE.render(13., theme::text_muted()))
        })
        .child(label)
}

#[cfg(test)]
mod tests {
    use gpui::{Context, Render, ScrollHandle, TestAppContext};

    use super::*;
    use crate::{
        theme::Palette,
        themes::{Source, Theme, ThemeChoice},
    };

    /// Part of the page, drawn at the page's full width.
    struct Part(fn(&OnChange) -> Div);

    impl Render for Part {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let ignore: OnChange = Rc::new(|_: Change, _: &mut Window, _: &mut App| {});
            div().w(px(WIDTH)).child((self.0)(&ignore))
        }
    }

    fn tops(cx: &mut gpui::VisualTestContext, selectors: &[&'static str]) -> Vec<gpui::Pixels> {
        selectors
            .iter()
            .map(|selector| {
                cx.debug_bounds(selector)
                    .unwrap_or_else(|| panic!("{selector} is drawn"))
                    .origin
                    .y
            })
            .collect()
    }

    fn appearance_with(glass: Glass, change: &OnChange) -> Div {
        let themes = ThemeSettings {
            themes: Rc::new(vec![Theme {
                name: "Kratos Dark".into(),
                source: Source::Kratos,
                palette: Palette::KRATOS_DARK,
            }]),
            choice: ThemeChoice {
                glass,
                ..ThemeChoice::default()
            },
            showing: Appearance::Dark,
            open: false,
            scroll: ScrollHandle::new(),
        };
        appearance(&themes, change)
    }

    #[gpui::test]
    fn the_window_switch_keeps_its_three_options_on_one_line_whichever_is_chosen(
        cx: &mut TestAppContext,
    ) {
        let pages: [fn(&OnChange) -> Div; 3] = [
            |change| appearance_with(Glass::SeeThrough, change),
            |change| appearance_with(Glass::Clear, change),
            |change| appearance_with(Glass::Solid, change),
        ];
        for (glass, page) in Glass::ALL.into_iter().zip(pages) {
            let (_, cx) = cx.add_window_view(|_, _| Part(page));
            let tops = tops(
                cx,
                &[
                    "window-glass-See-through",
                    "window-glass-Clear",
                    "window-glass-Solid",
                ],
            );
            assert!(
                tops.iter().all(|top| *top == tops[0]),
                "with {} chosen the options start at {tops:?}",
                glass.name()
            );
        }
    }

    /// One slider, which keeps the last look it was changed to.
    struct Slid(Rc<std::cell::Cell<Look>>);

    impl Render for Slid {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let kept = self.0.clone();
            let change: OnChange = Rc::new(move |change: Change, _: &mut Window, _: &mut App| {
                if let Change::Wallpaper(WallpaperChange::Look(look)) = change {
                    kept.set(look);
                }
            });
            div()
                .w(px(WIDTH))
                .child(slider(Dial::Brightness, self.0.get(), &change))
        }
    }

    #[gpui::test]
    fn a_slider_takes_the_stop_pressed_and_follows_a_drag(cx: &mut TestAppContext) {
        let look = Rc::new(std::cell::Cell::new(Look::default()));
        let (_, cx) = cx.add_window_view(|_, _| Slid(look.clone()));
        let center = |cx: &mut gpui::VisualTestContext, stop: &'static str| {
            cx.debug_bounds(stop)
                .unwrap_or_else(|| panic!("{stop} is drawn"))
                .center()
        };
        let lowest = center(cx, "Brightness-50");
        cx.simulate_mouse_down(lowest, MouseButton::Left, gpui::Modifiers::none());
        assert_eq!(look.get().brightness, 50, "pressing the first stop");
        let highest = center(cx, "Brightness-150");
        cx.simulate_mouse_move(highest, MouseButton::Left, gpui::Modifiers::none());
        assert_eq!(look.get().brightness, 150, "dragging to the last stop");
        cx.simulate_mouse_move(lowest, None, gpui::Modifiers::none());
        assert_eq!(
            look.get().brightness,
            150,
            "moving without the button changes nothing"
        );
    }

    #[gpui::test]
    fn the_permission_cards_sit_side_by_side_at_the_page_width(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| {
            Part(|change| {
                section(
                    "New threads",
                    "",
                    vec![field("Permissions", permissions(Access::Ask, change))],
                )
            })
        });
        let tops = tops(
            cx,
            &["access-Ask me", "access-Approve for me", "access-Yolo"],
        );
        assert!(
            tops.iter().all(|top| *top == tops[0]),
            "the cards start at {tops:?}"
        );
    }
}
