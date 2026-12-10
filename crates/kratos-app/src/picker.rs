use std::{cell::Cell, rc::Rc, time::Duration};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, AnimationExt as _, AnyElement, App, AppContext as _, Bounds, Context, DispatchPhase,
    Div, ElementId, Entity, EventEmitter, InteractiveElement, IntoElement, Keystroke, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Render, SharedString,
    Stateful, StatefulInteractiveElement, Styled, Window, canvas, div, point, px,
};
use gpui_base::{
    Textarea,
    input::{InputEvent, TextareaState},
};

use crate::{
    assets::Icon,
    effort::{self, Colors, Effort, METER_HEIGHT, Meter, Thumb},
    menu, motion,
    provider::{Model, Provider},
    theme, ui,
    usage::{self, Subscription},
};

const WIDTH: f32 = 348.;
const RAIL_TILE_SIZE: f32 = 30.;
const RAIL_INSET: f32 = 7.;
const ROW_HEIGHT: f32 = 32.;
const MAX_VISIBLE_ROWS: f32 = 6.;
/// How long the rail's marker takes to slide and a newly picked subscription's models take to come in.
const SWITCH: Duration = Duration::from_millis(220);
/// How far the models slide in from, toward the side the pick came from.
const SWITCH_RISE: f32 = 8.;
/// The rail's padding above its first tile, its gap between tiles, and the height of the line under Favorites.
const RAIL_PADDING: f32 = 4.;
const RAIL_GAP: f32 = 4.;
const RAIL_SEPARATOR: f32 = 5.;
const MARKER_HEIGHT: f32 = 14.;

#[derive(Clone, Copy, Debug)]
pub(crate) enum Choice {
    Model(Model),
    Effort(Effort),
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum PickerEvent {
    Chose(Choice),
    Closed,
}

impl EventEmitter<PickerEvent> for ModelPicker {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ModelTab {
    Favorites,
    Subscription(Provider),
}

/// A move from one rail tile to another, by their places on the rail. `serial` tells each move's animation apart, so
/// picking again before one ends starts it over.
#[derive(Clone, Copy, Debug)]
struct TabSwitch {
    from: usize,
    to: usize,
    serial: u64,
}

pub(crate) struct ModelPicker {
    pub(crate) current: (Model, Effort),
    open: bool,
    over_button: bool,
    tab: ModelTab,
    switch: Option<TabSwitch>,
    switches: u64,
    pub(crate) favorites: Vec<Model>,
    search: Entity<TextareaState>,
    highlighted: usize,
    thumb: Thumb,
    meter_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub(crate) colors: Colors,
    pub(crate) opens_down: bool,
    _keys: gpui::Subscription,
}

impl ModelPicker {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| ui::textarea((1, 1), "Search models", window, cx));
        cx.subscribe(&search, |picker, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                picker.reset_highlight(cx);
                cx.notify();
            }
        })
        .detach();
        let picker = cx.weak_entity();
        let keys = cx.intercept_keystrokes(move |event, _, cx| {
            picker
                .update(cx, |picker, cx| picker.handle_key(&event.keystroke, cx))
                .ok();
        });
        Self {
            current: (Model::default(), Effort::default()),
            open: false,
            over_button: false,
            tab: ModelTab::Subscription(Provider::default()),
            switch: None,
            switches: 0,
            favorites: Vec::new(),
            search,
            highlighted: 0,
            thumb: Thumb::new(Effort::default()),
            meter_bounds: Rc::default(),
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
        self.show_tab(
            ModelTab::Subscription(self.current.0.subscription),
            window,
            cx,
        );
        // The menu opens on the current subscription; only a pick inside it moves the marker.
        self.switch = None;
        self.search.update(cx, |state, cx| state.focus(window, cx));
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.open = false;
        cx.emit(PickerEvent::Closed);
        cx.notify();
    }

    fn show_tab(&mut self, tab: ModelTab, window: &mut Window, cx: &mut Context<Self>) {
        if let (Some(from), Some(to)) = (rail_slot(self.tab), rail_slot(tab))
            && from != to
        {
            self.switches += 1;
            self.switch = Some(TabSwitch {
                from,
                to,
                serial: self.switches,
            });
        }
        self.tab = tab;
        self.search.update(cx, |state, cx| state.clean(window, cx));
        self.reset_highlight(cx);
        cx.notify();
    }

    fn query(&self, cx: &App) -> String {
        self.search.read(cx).value().trim().to_owned()
    }

    fn visible_models(&self, cx: &App) -> Vec<Model> {
        let query = self.query(cx);
        if query.is_empty() {
            return match self.tab {
                ModelTab::Favorites => self.favorites.clone(),
                ModelTab::Subscription(provider) => provider.models().to_vec(),
            };
        }
        Provider::ALL
            .iter()
            .flat_map(|provider| provider.models())
            .filter(|model| matches_query(model, &query))
            .copied()
            .collect()
    }

    fn reset_highlight(&mut self, cx: &App) {
        if !self.query(cx).is_empty() {
            self.highlighted = 0;
            return;
        }
        let current = self.current.0;
        self.highlighted = self
            .visible_models(cx)
            .iter()
            .position(|model| *model == current)
            .unwrap_or(0);
    }

    fn handle_key(&mut self, keystroke: &Keystroke, cx: &mut Context<Self>) {
        if !self.open || keystroke.modifiers.modified() {
            return;
        }
        let models = self.visible_models(cx);
        match keystroke.key.as_str() {
            "up" => self.highlighted = self.highlighted.saturating_sub(1),
            "down" => self.highlighted = (self.highlighted + 1).min(models.len().saturating_sub(1)),
            "enter" => {
                if let Some(&model) = models.get(self.highlighted) {
                    self.select(Choice::Model(model), cx);
                }
            }
            "escape" => self.close(cx),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn select(&mut self, choice: Choice, cx: &mut Context<Self>) {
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
            Some(index) => {
                self.favorites.remove(index);
            }
            None => self.favorites.push(model),
        }
    }

    fn effort_levels(&self) -> &'static [Effort] {
        Effort::offered(self.current.0)
    }

    fn start_effort_drag(&mut self, x: Pixels, cx: &mut Context<Self>) {
        self.thumb.held = Some(effort::at_x(
            self.meter_bounds.get(),
            x,
            self.effort_levels(),
        ));
        cx.notify();
    }

    fn update_effort_drag(&mut self, x: Pixels, cx: &mut Context<Self>) {
        if self.thumb.held.is_some() {
            self.start_effort_drag(x, cx);
        }
    }

    fn finish_effort_drag(&mut self, cx: &mut Context<Self>) {
        let Some(position) = self.thumb.held else {
            return;
        };
        let level = effort::nearest(self.effort_levels(), position);
        self.thumb.glide_to(level);
        self.select(Choice::Effort(level), cx);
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
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(subscription.mark().render(13., subscription.tint()))
                            .child(model.name)
                            .with_animation(
                                ("picked-subscription", subscription as usize),
                                motion::appear(SWITCH),
                                |label, shown| label.opacity(shown).ml(px((1. - shown) * -4.)),
                            ),
                    )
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
        let active_provider = match self.tab {
            ModelTab::Subscription(provider) if !searching => provider,
            _ => self.current.0.subscription,
        };
        let contents = div().flex().child(self.rail(searching, cx)).child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(self.search_box())
                .child(
                    self.switched_in(
                        div()
                            .flex()
                            .flex_col()
                            .child(self.model_list(searching, cx))
                            .children(
                                usage::subscription(active_provider).map(subscription_limits),
                            ),
                    ),
                )
                .child(self.effort_section(cx)),
        );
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

    /// The models and limits of a newly picked tab, fading in and sliding from the side of the rail the pick came
    /// from.
    fn switched_in(&self, content: Div) -> AnyElement {
        let Some(switch) = self.switch else {
            return content.into_any_element();
        };
        let from_below = if switch.to > switch.from { 1. } else { -1. };
        content
            .relative()
            .with_animation(
                ("switched-in", switch.serial),
                motion::appear(SWITCH),
                move |content, shown| {
                    content
                        .opacity(shown)
                        .top(px((1. - shown) * SWITCH_RISE * from_below))
                },
            )
            .into_any_element()
    }

    /// The marker beside the open tab, which slides there from the last tab picked.
    fn rail_marker(&self, searching: bool) -> Option<AnyElement> {
        let at = rail_slot(self.tab).filter(|_| !searching)?;
        let marker = |top: f32| {
            div()
                .absolute()
                .right(px(-1.))
                .top(px(top))
                .w(px(2.))
                .h(px(MARKER_HEIGHT))
                .rounded_full()
                .bg(theme::text_soft())
        };
        Some(match self.switch.filter(|switch| switch.to == at) {
            Some(switch) => {
                let (from, to) = (marker_top(switch.from), marker_top(switch.to));
                marker(to)
                    .with_animation(
                        ("rail-marker", switch.serial),
                        motion::appear(SWITCH),
                        move |marker, shown| marker.top(px(from + (to - from) * shown)),
                    )
                    .into_any_element()
            }
            None => marker(marker_top(at))
                .debug_selector(|| "rail-marker".to_owned())
                .into_any_element(),
        })
    }

    fn rail(&self, searching: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let favorites_active = !searching && self.tab == ModelTab::Favorites;
        let star = if favorites_active {
            Icon::STAR_FILLED.render(14., theme::text())
        } else {
            Icon::STAR.render(14., theme::text_soft())
        };
        div()
            .relative()
            .flex_none()
            .w(px(RAIL_TILE_SIZE + RAIL_INSET * 2.))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(RAIL_GAP))
            .py(px(RAIL_PADDING))
            .border_r_1()
            .border_color(theme::divider())
            .child(
                rail_button("favorites", favorites_active)
                    .debug_selector(|| "rail-tile-0".to_owned())
                    .on_click(cx.listener(|picker, _, window, cx| {
                        picker.show_tab(ModelTab::Favorites, window, cx);
                    }))
                    .child(star),
            )
            .child(
                div()
                    .w(px(16.))
                    .h(px(1.))
                    .my(px((RAIL_SEPARATOR - 1.) / 2.))
                    .bg(theme::divider()),
            )
            .children(rail_providers().map(|provider| {
                let active = !searching && self.tab == ModelTab::Subscription(provider);
                rail_button(("subscription", provider as usize), active)
                    .debug_selector(move || {
                        let slot = rail_slot(ModelTab::Subscription(provider)).unwrap_or_default();
                        format!("rail-tile-{slot}")
                    })
                    .on_click(cx.listener(move |picker, _, window, cx| {
                        picker.show_tab(ModelTab::Subscription(provider), window, cx);
                    }))
                    .child(provider.mark().render(15., provider.tint()))
            }))
            .children(self.rail_marker(searching))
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

    fn model_list(&self, searching: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let models = self.visible_models(cx);
        let show_subscription = searching || self.tab == ModelTab::Favorites;
        let empty_message = match (searching, self.tab) {
            (true, _) => "No model matches the search.",
            (false, ModelTab::Favorites) => "Star a model to keep it here.",
            (false, ModelTab::Subscription(_)) => "This subscription offers no models.",
        };
        div()
            .id("models")
            .max_h(px(ROW_HEIGHT * MAX_VISIBLE_ROWS + 8.))
            .overflow_y_scroll()
            .p(px(4.))
            .flex()
            .flex_col()
            .when(models.is_empty(), |list| {
                list.child(
                    div()
                        .h(px(ROW_HEIGHT * 2.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(theme::text_faint())
                        .child(empty_message),
                )
            })
            .children(
                models
                    .into_iter()
                    .enumerate()
                    .map(|(index, model)| self.model_row(index, model, show_subscription, cx)),
            )
    }

    fn model_row(
        &self,
        index: usize,
        model: Model,
        show_subscription: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = model == self.current.0;
        let favorite = self.favorites.contains(&model);
        let group: SharedString = format!("model-{index}").into();
        menu::item(("model", index))
            .h(px(ROW_HEIGHT))
            .flex_none()
            .group(group.clone())
            .when(index == self.highlighted, |row| {
                row.bg(theme::hover()).text_color(theme::text())
            })
            .when(selected, |row| row.text_color(theme::text()))
            .on_hover(cx.listener(move |picker, hovered: &bool, _, cx| {
                if *hovered {
                    picker.highlighted = index;
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |picker, _, _, cx| {
                picker.select(Choice::Model(model), cx);
            }))
            .child(model.maker.mark().render(14., model.maker.tint()))
            .child(div().min_w_0().truncate().child(model.name))
            .when(show_subscription, |row| {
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
                ui::icon_button(("star", index), 20., 5.)
                    .when(!favorite, |star| {
                        star.opacity(0.)
                            .group_hover(group, |style| style.opacity(1.))
                    })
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
            .child(div().size(px(13.)).flex_none().when(selected, |slot| {
                slot.child(Icon::CHECK.render(13., theme::text_soft()))
            }))
            .into_any_element()
    }

    fn effort_section(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let levels = self.effort_levels();
        let effort = self.current.1.within(self.current.0);
        if self.thumb.held.is_none() {
            self.thumb.glide_to(effort);
        }
        let displayed = self
            .thumb
            .held
            .map_or(effort, |position| effort::nearest(levels, position));
        let meter = Meter {
            thumb: self.thumb,
            levels,
            colors: self.colors,
        };
        let bounds = self.meter_bounds.clone();
        let picker = cx.weak_entity();
        let meter_canvas = canvas(
            |_, _, _| {},
            move |rect, (), window, _| {
                bounds.set(rect);
                let time = motion::frame(window);
                effort::paint_meter(rect, &meter, time, window);
                let drag_picker = picker.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble {
                        drag_picker
                            .update(cx, |picker, cx| {
                                picker.update_effort_drag(event.position.x, cx)
                            })
                            .ok();
                    }
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                        picker
                            .update(cx, |picker, cx| picker.finish_effort_drag(cx))
                            .ok();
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
                    .child(div().text_color(theme::text()).child(displayed.name())),
            )
            .child(
                div()
                    .id("effort-meter")
                    .h(px(METER_HEIGHT))
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|picker, event: &MouseDownEvent, _, cx| {
                            picker.start_effort_drag(event.position.x, cx);
                        }),
                    )
                    .child(meter_canvas),
            )
    }
}

fn rail_button(id: impl Into<ElementId>, active: bool) -> Stateful<Div> {
    div()
        .id(id)
        .relative()
        .size(px(RAIL_TILE_SIZE))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(7.))
        .cursor_pointer()
        .map(|button| {
            if active {
                button.bg(theme::hover())
            } else {
                button
                    .opacity(0.55)
                    .hover(|style| style.opacity(1.).bg(theme::on_glass()))
            }
        })
}

/// The subscriptions with a rail tile, in rail order.
fn rail_providers() -> impl Iterator<Item = Provider> {
    Provider::ALL
        .into_iter()
        .filter(|provider| usage::subscription(*provider).is_some())
}

/// A tab's place on the rail: Favorites first, then each subscription with a tile.
fn rail_slot(tab: ModelTab) -> Option<usize> {
    match tab {
        ModelTab::Favorites => Some(0),
        ModelTab::Subscription(provider) => rail_providers()
            .position(|each| each == provider)
            .map(|place| place + 1),
    }
}

/// How far down the rail the marker sits beside the tile in `slot`. Favorites has the line under it before the
/// subscriptions start.
fn marker_top(slot: usize) -> f32 {
    let tile_top = match slot {
        0 => RAIL_PADDING,
        _ => {
            RAIL_PADDING
                + RAIL_TILE_SIZE
                + RAIL_SEPARATOR
                + RAIL_GAP * 2.
                + (slot - 1) as f32 * (RAIL_TILE_SIZE + RAIL_GAP)
        }
    };
    tile_top + (RAIL_TILE_SIZE - MARKER_HEIGHT) / 2.
}

fn subscription_limits(subscription: &Subscription) -> impl IntoElement {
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

fn matches_query(model: &Model, query: &str) -> bool {
    let label = format!("{} {}", model.name, model.subscription.name()).to_lowercase();
    query
        .to_lowercase()
        .split_whitespace()
        .all(|word| label.contains(word))
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;

    #[gpui::test]
    fn the_rail_marker_sits_beside_each_tile(cx: &mut TestAppContext) {
        cx.update(gpui_base::init);
        let (picker, cx) = cx.add_window_view(ModelPicker::new);
        picker.update_in(cx, |picker, window, cx| picker.toggle(window, cx));
        let tabs = std::iter::once(ModelTab::Favorites)
            .chain(rail_providers().map(ModelTab::Subscription));
        for (slot, tab) in tabs.enumerate() {
            picker.update_in(cx, |picker, window, cx| {
                picker.show_tab(tab, window, cx);
                picker.switch = None;
            });
            cx.run_until_parked();
            let tile = cx
                .debug_bounds(format!("rail-tile-{slot}").leak())
                .expect("the tile is drawn");
            let marker = cx.debug_bounds("rail-marker").expect("the marker is drawn");
            assert_eq!(
                marker.center().y,
                tile.center().y,
                "the marker is level with tile {slot}"
            );
        }
    }

    #[test]
    fn tabs_take_their_place_on_the_rail_in_order() {
        assert_eq!(rail_slot(ModelTab::Favorites), Some(0));
        let first = rail_providers().next().expect("a subscription has a tile");
        assert_eq!(rail_slot(ModelTab::Subscription(first)), Some(1));
        assert!(marker_top(2) > marker_top(1) && marker_top(1) > marker_top(0));
    }

    #[gpui::test]
    fn a_pick_slides_the_marker_and_opening_the_menu_does_not(cx: &mut TestAppContext) {
        cx.update(gpui_base::init);
        let (picker, cx) = cx.add_window_view(ModelPicker::new);
        let last = rail_providers().last().expect("a subscription has a tile");
        picker.update_in(cx, |picker, window, cx| {
            picker.toggle(window, cx);
            picker.show_tab(ModelTab::Subscription(last), window, cx);
        });
        let switch = picker
            .read_with(cx, |picker, _| picker.switch)
            .expect("the pick slid the marker");
        assert_eq!(Some(switch.to), rail_slot(ModelTab::Subscription(last)));
        picker.update_in(cx, |picker, window, cx| {
            picker.toggle(window, cx);
            picker.toggle(window, cx);
        });
        assert!(picker.read_with(cx, |picker, _| picker.switch).is_none());
    }

    #[test]
    fn search_matches_whole_words_across_subscriptions() {
        let find = |query: &str| -> Vec<(Provider, &str)> {
            Provider::ALL
                .iter()
                .flat_map(|provider| provider.models())
                .filter(|model| matches_query(model, query))
                .map(|model| (model.subscription, model.name))
                .collect()
        };
        assert_eq!(
            find("opus"),
            [
                (Provider::Claude, "Opus 5.5"),
                (Provider::Cursor, "Opus 5.5")
            ]
        );
        assert_eq!(find("Cursor OPUS"), [(Provider::Cursor, "Opus 5.5")]);
        assert!(find("opus grok").is_empty());
    }
}
