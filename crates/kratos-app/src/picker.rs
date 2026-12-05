//! The model picker in the composers: the subscription's mark, the model and the effort, and a menu to switch the
//! thread to another model or effort. The menu is laid out by subscription, since that is what pays and what runs out:
//! a rail with a tile for each subscription, the models of the one on show, and under them its limits and the effort. The shell owns what a thread uses; the picker shows it and reports a
//! pick.

use std::{cell::Cell, rc::Rc};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, AnyElement, App, AppContext as _, Bounds, Context, DispatchPhase, Entity, EventEmitter,
    InteractiveElement, IntoElement, Keystroke, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ParentElement, Pixels, Render, SharedString, StatefulInteractiveElement, Styled,
    Window, canvas, div, point, px,
};
use gpui_base::{
    Textarea,
    input::{InputEvent, TextareaState},
};

use crate::{
    assets::Icon,
    composer,
    effort::{self, Colors, Effort, METER_HEIGHT, Meter, Thumb},
    menu, motion,
    provider::{Model, Provider},
    theme,
    usage::{self, Subscription},
};

const WIDTH: f32 = 348.;
const CARD: f32 = 30.;
/// The space on each side of the rail's tiles.
const RAIL_INSET: f32 = 7.;
const ROW: f32 = 32.;
/// How many rows show before the list scrolls.
const ROWS_SHOWN: f32 = 6.;
/// A pick in the menu.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Choice {
    Model(Model),
    Effort(Effort),
}

/// What the picker tells the shell, after its own update has finished.
#[derive(Clone, Copy, Debug)]
pub(crate) enum PickerEvent {
    Chose(Choice),
    /// The menu closed, so the keyboard goes back to the composer.
    Closed,
}

impl EventEmitter<PickerEvent> for ModelPicker {}

/// What the list shows while the search is empty.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shelf {
    Favorites,
    Subscription(Provider),
}

pub(crate) struct ModelPicker {
    /// The model and effort of what is on screen, as the shell last said.
    pub(crate) current: (Model, Effort),
    open: bool,
    /// Whether the pointer is over the button, whose own click closes the menu, so a press there is not a click away.
    over_button: bool,
    shelf: Shelf,
    pub(crate) favorites: Vec<Model>,
    search: Entity<TextareaState>,
    /// The row the arrow keys and Enter act on.
    highlighted: usize,
    thumb: Thumb,
    /// Where the effort meter was last painted, to turn a press on it into a level.
    meter: Rc<Cell<Bounds<Pixels>>>,
    pub(crate) colors: Colors,
    /// Whether the menu opens below the button, as on the home screen, where the composer sits high.
    pub(crate) opens_down: bool,
    /// Takes the arrows, Enter and Escape while the menu is open, before the search box's own bindings do.
    _keys: gpui::Subscription,
}

impl ModelPicker {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| {
            let mut state = TextareaState::new(window, cx)
                .auto_grow(1, 1)
                .placeholder("Search models");
            state.set_editor_style(composer::editor_style());
            state
        });
        cx.subscribe(&search, |picker, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                picker.rehighlight(cx);
                cx.notify();
            }
        })
        .detach();
        let picker = cx.weak_entity();
        let keys = cx.intercept_keystrokes(move |event, _, cx| {
            picker
                .update(cx, |picker, cx| picker.key(&event.keystroke, cx))
                .ok();
        });
        Self {
            current: (Model::default(), Effort::default()),
            open: false,
            over_button: false,
            shelf: Shelf::Subscription(Provider::default()),
            favorites: Vec::new(),
            search,
            highlighted: 0,
            thumb: Thumb::new(Effort::default()),
            meter: Rc::default(),
            colors: Colors::default(),
            opens_down: false,
            _keys: keys,
        }
    }

    fn toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open {
            self.close(cx);
            return;
        }
        self.open = true;
        self.show(Shelf::Subscription(self.current.0.subscription), window, cx);
        self.search.update(cx, |state, cx| state.focus(window, cx));
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.open = false;
        cx.emit(PickerEvent::Closed);
        cx.notify();
    }

    /// Lays a shelf out in the list and clears the search, which would hide it.
    fn show(&mut self, shelf: Shelf, window: &mut Window, cx: &mut Context<Self>) {
        self.shelf = shelf;
        self.search.update(cx, |state, cx| state.clean(window, cx));
        self.rehighlight(cx);
        cx.notify();
    }

    fn query(&self, cx: &App) -> String {
        self.search.read(cx).value().trim().to_owned()
    }

    /// The models the list shows: the search's matches from every subscription, or else the shelf's.
    fn shown(&self, cx: &App) -> Vec<Model> {
        let query = self.query(cx);
        if query.is_empty() {
            return match self.shelf {
                Shelf::Favorites => self.favorites.clone(),
                Shelf::Subscription(provider) => provider.models().to_vec(),
            };
        }
        Provider::ALL
            .iter()
            .flat_map(|provider| provider.models())
            .filter(|model| matches(model, &query))
            .copied()
            .collect()
    }

    /// Puts the keyboard on the model in use when it is listed, or else on the first row.
    fn rehighlight(&mut self, cx: &App) {
        let current = self.current.0;
        self.highlighted = self
            .shown(cx)
            .iter()
            .position(|model| *model == current)
            .filter(|_| self.query(cx).is_empty())
            .unwrap_or(0);
    }

    fn key(&mut self, keystroke: &Keystroke, cx: &mut Context<Self>) {
        if !self.open || keystroke.modifiers.modified() {
            return;
        }
        let shown = self.shown(cx);
        match keystroke.key.as_str() {
            "up" => self.highlighted = self.highlighted.saturating_sub(1),
            "down" => self.highlighted = (self.highlighted + 1).min(shown.len().saturating_sub(1)),
            "enter" => {
                if let Some(&model) = shown.get(self.highlighted) {
                    self.choose(Choice::Model(model), cx);
                }
            }
            "escape" => self.close(cx),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// Reports a pick. Picking a model closes the menu; picking an effort leaves it open, to pick a model after.
    fn choose(&mut self, choice: Choice, cx: &mut Context<Self>) {
        cx.emit(PickerEvent::Chose(choice));
        match choice {
            Choice::Model(model) => {
                self.current.0 = model;
                self.close(cx);
            }
            Choice::Effort(effort) => self.current.1 = effort,
        }
        cx.notify();
    }

    fn toggle_favorite(&mut self, model: Model) {
        match self.favorites.iter().position(|each| *each == model) {
            Some(at) => {
                self.favorites.remove(at);
            }
            None => self.favorites.push(model),
        }
    }

    /// The levels the model in use offers.
    fn levels(&self) -> &'static [Effort] {
        Effort::offered(self.current.0)
    }

    /// Takes the thumb under the pointer, which jumps there from wherever it was.
    fn hold(&mut self, x: Pixels, cx: &mut Context<Self>) {
        self.thumb.held = Some(effort::at_x(self.meter.get(), x, self.levels()));
        cx.notify();
    }

    fn drag(&mut self, x: Pixels, cx: &mut Context<Self>) {
        if self.thumb.held.is_some() {
            self.hold(x, cx);
        }
    }

    /// Lets go of the thumb, which glides to the nearest level and picks it.
    fn release(&mut self, cx: &mut Context<Self>) {
        let Some(at) = self.thumb.held else {
            return;
        };
        let level = effort::nearest(self.levels(), at);
        self.thumb.glide_to(level);
        self.choose(Choice::Effort(level), cx);
    }
}

impl Render for ModelPicker {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (model, effort) = self.current;
        let subscription = model.subscription;
        div()
            .relative()
            .flex_none()
            .child(
                div()
                    .id("model-picker")
                    .h(px(28.))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .rounded(px(8.))
                    .cursor_pointer()
                    .when(self.open, |button| button.bg(theme::hover()))
                    .hover(|style| style.bg(theme::hover()))
                    .on_hover(cx.listener(|picker, hovered: &bool, _, _| {
                        picker.over_button = *hovered;
                    }))
                    .on_click(cx.listener(|picker, _, window, cx| picker.toggle(window, cx)))
                    .child(subscription.mark().render(13., subscription.tint()))
                    .child(model.name)
                    .child(
                        div()
                            .text_color(theme::text_muted())
                            .child(effort.within(model).name()),
                    )
                    .child(Icon::CHEVRON_DOWN.render(10., theme::text_muted())),
            )
            .when(self.open, |picker| {
                picker.child(div().absolute().top_0().right_0().child(self.menu(cx)))
            })
    }
}

impl ModelPicker {
    fn menu(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let searching = !self.query(cx).is_empty();
        let on_show = match self.shelf {
            Shelf::Subscription(provider) if !searching => provider,
            _ => self.current.0.subscription,
        };
        let contents = div().flex().child(self.rail(searching, cx)).child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(self.search_box())
                .child(self.list(searching, cx))
                .children(usage::subscription(on_show).map(limits))
                .child(self.effort(cx)),
        );
        // Below the button on the home screen, and above it in a thread, whose composer sits at the window's foot.
        let (anchor, offset) = if self.opens_down {
            (Anchor::TopRight, point(px(0.), px(34.)))
        } else {
            (Anchor::BottomRight, point(px(0.), px(-6.)))
        };
        menu::popover(
            "model-menu",
            anchor,
            offset,
            WIDTH,
            cx.listener(|picker, _, _, cx| {
                if !picker.over_button {
                    picker.close(cx);
                }
            }),
            [contents.into_any_element()],
        )
    }

    /// The favorites, then one tile for each subscription, all in one column. The tile on show is lit, with a
    /// marker on the rail's edge pointing at the list it shows.
    fn rail(&self, searching: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let favorites = !searching && self.shelf == Shelf::Favorites;
        let star = if favorites {
            Icon::STAR_FILLED.render(14., theme::text())
        } else {
            Icon::STAR.render(14., theme::text_soft())
        };
        div()
            .flex_none()
            .w(px(CARD + RAIL_INSET * 2.))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(4.))
            .py(px(4.))
            .border_r_1()
            .border_color(theme::divider())
            .child(
                tile("favorites", favorites)
                    .on_click(cx.listener(|picker, _, window, cx| {
                        picker.show(Shelf::Favorites, window, cx);
                    }))
                    .child(star),
            )
            .child(div().w(px(16.)).h(px(1.)).my(px(2.)).bg(theme::divider()))
            .children(
                Provider::ALL
                    .into_iter()
                    .filter(|provider| usage::subscription(*provider).is_some())
                    .map(|provider| {
                        let on_show = !searching && self.shelf == Shelf::Subscription(provider);
                        tile(("subscription", provider as usize), on_show)
                            .on_click(cx.listener(move |picker, _, window, cx| {
                                picker.show(Shelf::Subscription(provider), window, cx);
                            }))
                            .child(provider.mark().render(15., provider.tint()))
                    }),
            )
    }

    fn search_box(&self) -> impl IntoElement + use<> {
        div()
            .h(px(34.))
            .mx(px(4.))
            .px(px(6.))
            .flex()
            .items_center()
            .gap(px(8.))
            .border_b_1()
            .border_color(theme::divider())
            .child(Icon::SEARCH.render(13., theme::text_faint()))
            .child(div().flex_1().min_w_0().child(Textarea::new(&self.search)))
    }

    fn list(&self, searching: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let shown = self.shown(cx);
        // A list from more than one subscription says which one pays for each model.
        let mixed = searching || self.shelf == Shelf::Favorites;
        let empty = match (searching, self.shelf) {
            (true, _) => "No model matches the search.",
            (false, Shelf::Favorites) => "Star a model to keep it here.",
            (false, Shelf::Subscription(_)) => "This subscription offers no models.",
        };
        div()
            .id("models")
            .max_h(px(ROW * ROWS_SHOWN + 8.))
            .overflow_y_scroll()
            .p(px(4.))
            .flex()
            .flex_col()
            .when(shown.is_empty(), |list| {
                list.child(
                    div()
                        .h(px(ROW * 2.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(theme::text_faint())
                        .child(empty),
                )
            })
            .children(
                shown
                    .into_iter()
                    .enumerate()
                    .map(|(index, model)| self.row(index, model, mixed, cx)),
            )
    }

    /// A model: who made it, its name, which subscription pays when the list mixes them, how much it reads at once,
    /// a star to keep it in the favorites, and a check when it is the one in use.
    fn row(&self, index: usize, model: Model, mixed: bool, cx: &mut Context<Self>) -> AnyElement {
        let in_use = model == self.current.0;
        let favorite = self.favorites.contains(&model);
        let group: SharedString = format!("model-{index}").into();
        menu::item(("model", index))
            .h(px(ROW))
            .flex_none()
            .group(group.clone())
            .when(index == self.highlighted, |row| {
                row.bg(theme::hover()).text_color(theme::text())
            })
            .when(in_use, |row| row.text_color(theme::text()))
            .on_hover(cx.listener(move |picker, hovered: &bool, _, cx| {
                if *hovered {
                    picker.highlighted = index;
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |picker, _, _, cx| {
                picker.choose(Choice::Model(model), cx);
            }))
            .child(model.maker.mark().render(14., model.maker.tint()))
            .child(div().min_w_0().truncate().child(model.name))
            .when(mixed, |row| {
                row.child(
                    div()
                        .flex_none()
                        .text_size(px(11.))
                        .text_color(theme::text_faint())
                        .child(model.subscription.name()),
                )
            })
            .child(div().flex_1())
            .child(
                div()
                    .flex_none()
                    .font_family(theme::MONO_FONT)
                    .text_size(px(11.))
                    .text_color(theme::text_faint())
                    .child(model.context),
            )
            .child(
                div()
                    .id(("star", index))
                    .size(px(20.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(5.))
                    // See-through rather than hidden, so a click that lands before the hover draws still stars it.
                    .when(!favorite, |star| {
                        star.opacity(0.)
                            .group_hover(group, |style| style.opacity(1.))
                    })
                    .hover(|style| style.bg(theme::hover()))
                    .on_click(cx.listener(move |picker, _, _, cx| {
                        cx.stop_propagation();
                        picker.toggle_favorite(model);
                        cx.notify();
                    }))
                    .child(if favorite {
                        Icon::STAR_FILLED.render(12., theme::text_soft())
                    } else {
                        Icon::STAR.render(12., theme::text_muted())
                    }),
            )
            .child(div().size(px(13.)).flex_none().when(in_use, |slot| {
                slot.child(Icon::CHECK.render(13., theme::text_soft()))
            }))
            .into_any_element()
    }

    /// The effort: its name, and a meter of dithered ink with a brain for a thumb. A press on the meter takes the
    /// thumb there, and dragging it moves it; on letting go it glides to the nearest level and picks it.
    fn effort(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let levels = self.levels();
        let effort = self.current.1.within(self.current.0);
        if self.thumb.held.is_none() {
            self.thumb.glide_to(effort);
        }
        let shown = self
            .thumb
            .held
            .map_or(effort, |at| effort::nearest(levels, at));
        let meter = Meter {
            thumb: self.thumb,
            levels,
            colors: self.colors,
        };
        let bounds = self.meter.clone();
        let picker = cx.weak_entity();
        let canvas = canvas(
            |_, _, _| {},
            move |at, (), window, _| {
                bounds.set(at);
                let time = motion::frame(window);
                effort::paint_meter(at, &meter, time, window);
                // Followed anywhere in the window while the thumb is held, so a drag off the meter keeps going.
                let moved = picker.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble {
                        moved
                            .update(cx, |picker, cx| picker.drag(event.position.x, cx))
                            .ok();
                    }
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                        picker.update(cx, |picker, cx| picker.release(cx)).ok();
                    }
                });
            },
        )
        .size_full();
        div()
            .mx(px(4.))
            .px(px(6.))
            .pt(px(10.))
            .pb(px(6.))
            .flex()
            .flex_col()
            .gap(px(6.))
            .border_t_1()
            .border_color(theme::divider())
            .child(
                div()
                    .flex()
                    .justify_between()
                    .text_size(px(11.5))
                    .child(div().text_color(theme::text_muted()).child("Effort"))
                    .child(div().text_color(theme::text()).child(shown.name())),
            )
            .child(
                div()
                    .id("effort-meter")
                    .h(px(METER_HEIGHT))
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|picker, event: &MouseDownEvent, _, cx| {
                            picker.hold(event.position.x, cx);
                        }),
                    )
                    .child(canvas),
            )
    }
}

/// A square in the rail: faded until the pointer is over it, and lit, with a marker on the rail's edge, while `lit`.
fn tile(id: impl Into<gpui::ElementId>, lit: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .relative()
        .size(px(CARD))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(7.))
        .cursor_pointer()
        .map(|tile| {
            if lit {
                tile.bg(theme::hover()).child(
                    div()
                        .absolute()
                        .right(px(-RAIL_INSET - 1.))
                        .top(px((CARD - 14.) / 2.))
                        .w(px(2.))
                        .h(px(14.))
                        .rounded_full()
                        .bg(theme::text_soft()),
                )
            } else {
                tile.opacity(0.55)
                    .hover(|style| style.opacity(1.).bg(theme::on_glass()))
            }
        })
}

/// The subscription on show: its name and plan, and each of its limits with the time to its reset.
fn limits(subscription: &Subscription) -> impl IntoElement {
    div()
        .mx(px(4.))
        .px(px(6.))
        .pt(px(9.))
        .pb(px(8.))
        .flex()
        .flex_col()
        .gap(px(6.))
        .border_t_1()
        .border_color(theme::divider())
        .child(
            div()
                .flex()
                .gap(px(6.))
                .text_color(theme::text())
                .child(subscription.provider.name())
                .child(
                    div()
                        .text_color(theme::text_muted())
                        .child(subscription.plan),
                ),
        )
        .children(subscription.limits.iter().map(usage::limit_line))
}

/// Whether every word of `query` is in the model's name or its subscription's, so "cursor opus" finds Opus through
/// Cursor.
fn matches(model: &Model, query: &str) -> bool {
    let label = format!("{} {}", model.name, model.subscription.name()).to_lowercase();
    query
        .to_lowercase()
        .split_whitespace()
        .all(|word| label.contains(word))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_search_finds_models_by_whole_words_across_subscriptions() {
        let found = |query: &str| -> Vec<(Provider, &str)> {
            Provider::ALL
                .iter()
                .flat_map(|provider| provider.models())
                .filter(|model| matches(model, query))
                .map(|model| (model.subscription, model.name))
                .collect()
        };
        assert_eq!(
            found("opus"),
            [
                (Provider::Claude, "Opus 5.5"),
                (Provider::Cursor, "Opus 5.5")
            ],
            "scattered letters, as in Composer, do not count"
        );
        assert_eq!(found("Cursor OPUS"), [(Provider::Cursor, "Opus 5.5")]);
        assert!(found("opus grok").is_empty());
    }
}
