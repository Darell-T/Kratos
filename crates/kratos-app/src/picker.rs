mod roll;

use std::{cell::Cell, rc::Rc, time::Duration};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, AnimationExt as _, AnyElement, App, AppContext as _, Bounds, Context, DispatchPhase,
    Div, ElementId, Entity, EventEmitter, FontWeight, InteractiveElement, IntoElement, Keystroke,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Render,
    SharedString, Stateful, StatefulInteractiveElement, Styled, Window, canvas, div, point, px,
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
    theme, ui, usage,
};
use roll::NameRoll;

const WIDTH: f32 = 372.;
const TAB_SIZE: f32 = 30.;
const TAB_GAP: f32 = 4.;
const RAIL_INSET: f32 = 10.;
const ROW_HEIGHT: f32 = 34.;
const MAX_VISIBLE_ROWS: f32 = 5.;
const SWITCH: Duration = Duration::from_millis(220);
const SWITCH_RISE: f32 = 8.;

#[derive(Clone, Copy, Debug)]
pub(crate) enum Choice {
    Model(Model),
    Effort(Effort),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RowHighlight {
    Plain,
    Highlighted,
}

struct ModelRow {
    index: usize,
    model: Model,
    highlight: RowHighlight,
    subscription: Option<Provider>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum PickerEvent {
    Chose(Choice),
    Closed,
    FavoritesChanged,
}

impl EventEmitter<PickerEvent> for ModelPicker {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ModelTab {
    Favorites,
    Subscription(Provider),
}

#[derive(Clone, Copy, Debug)]
struct TabSwitch {
    from: usize,
    serial: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ChipPlace {
    NewThread,
    Thread,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ButtonHover {
    #[default]
    Outside,
    Over,
}

struct OpenMenu {
    tab: ModelTab,
    switch: Option<TabSwitch>,
    switches: u64,
    highlighted: usize,
    thumb: Thumb,
    name: NameRoll,
    meter_bounds: Rc<Cell<Bounds<Pixels>>>,
}

impl OpenMenu {
    fn new(current: (Model, Effort)) -> Self {
        let effort = current.1.within(current.0);
        Self {
            tab: ModelTab::Subscription(current.0.subscription),
            switch: None,
            switches: 0,
            highlighted: 0,
            thumb: Thumb::new(effort),
            name: NameRoll::new(effort),
            meter_bounds: Rc::default(),
        }
    }
}

pub(crate) struct ModelPicker {
    pub(crate) current: (Model, Effort),
    menu: Option<OpenMenu>,
    hover: ButtonHover,
    pub(crate) favorites: Vec<Model>,
    search: Entity<TextareaState>,
    pub(crate) colors: Colors,
    pub(crate) place: ChipPlace,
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
            menu: None,
            hover: ButtonHover::Outside,
            favorites: Vec::new(),
            search,
            colors: Colors::default(),
            place: ChipPlace::Thread,
            _keys: keys,
        }
    }

    fn toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu.is_some() {
            self.close(cx);
            return;
        }
        self.menu = Some(OpenMenu::new(self.current));
        self.search.update(cx, |state, cx| {
            state.clean(window, cx);
            state.focus(window, cx);
        });
        self.reset_highlight(cx);
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.menu = None;
        cx.emit(PickerEvent::Closed);
        cx.notify();
    }

    fn show_tab(&mut self, tab: ModelTab, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.menu.as_mut() else {
            return;
        };
        if let (Some(from), Some(to)) = (rail_slot(menu.tab), rail_slot(tab))
            && from != to
        {
            menu.switches += 1;
            menu.switch = Some(TabSwitch {
                from,
                serial: menu.switches,
            });
        }
        menu.tab = tab;
        self.search.update(cx, |state, cx| state.clean(window, cx));
        self.reset_highlight(cx);
        cx.notify();
    }

    fn query(&self, cx: &App) -> String {
        self.search.read(cx).value().trim().to_owned()
    }

    fn visible_models(&self, tab: ModelTab, cx: &App) -> Vec<Model> {
        let query = self.query(cx);
        if query.is_empty() {
            return match tab {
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
        let Some(tab) = self.menu.as_ref().map(|menu| menu.tab) else {
            return;
        };
        let highlighted = if !self.query(cx).is_empty() {
            0
        } else {
            let current = self.current.0;
            self.visible_models(tab, cx)
                .iter()
                .position(|model| *model == current)
                .unwrap_or(0)
        };
        if let Some(menu) = self.menu.as_mut() {
            menu.highlighted = highlighted;
        }
    }

    fn handle_key(&mut self, keystroke: &Keystroke, cx: &mut Context<Self>) {
        let Some(tab) = self
            .menu
            .as_ref()
            .filter(|_| !keystroke.modifiers.modified())
            .map(|menu| menu.tab)
        else {
            return;
        };
        let models = self.visible_models(tab, cx);
        let Some(menu) = self.menu.as_mut() else {
            return;
        };
        match keystroke.key.as_str() {
            "up" => menu.highlighted = menu.highlighted.saturating_sub(1),
            "down" => menu.highlighted = (menu.highlighted + 1).min(models.len().saturating_sub(1)),
            "enter" => {
                if let Some(&model) = models.get(menu.highlighted) {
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
                self.current.1 = self.current.1.within(model);
                self.close(cx);
            }
            Choice::Effort(effort) => self.current.1 = effort,
        }
        cx.notify();
    }

    fn toggle_favorite(&mut self, model: Model, cx: &mut Context<Self>) {
        match self.favorites.iter().position(|each| *each == model) {
            Some(index) => {
                self.favorites.remove(index);
            }
            None => self.favorites.push(model),
        }
        cx.emit(PickerEvent::FavoritesChanged);
    }

    fn effort_levels(&self) -> &'static [Effort] {
        Effort::offered(self.current.0)
    }

    fn start_effort_drag(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let levels = self.effort_levels();
        if let Some(menu) = self.menu.as_mut() {
            menu.thumb
                .hold(effort::at_x(menu.meter_bounds.get(), x, levels));
            cx.notify();
        }
    }

    fn update_effort_drag(&mut self, x: Pixels, cx: &mut Context<Self>) {
        if self
            .menu
            .as_ref()
            .is_some_and(|menu| menu.thumb.held().is_some())
        {
            self.start_effort_drag(x, cx);
        }
    }

    fn finish_effort_drag(&mut self, cx: &mut Context<Self>) {
        let levels = self.effort_levels();
        let Some(position) = self.menu.as_ref().and_then(|menu| menu.thumb.held()) else {
            return;
        };
        let level = effort::nearest(levels, position);
        if let Some(menu) = self.menu.as_mut() {
            menu.thumb.glide_to(level);
        }
        self.select(Choice::Effort(level), cx);
    }
}

impl Render for ModelPicker {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (model, effort) = self.current;
        let open = self.menu.is_some();
        let subscription = model.subscription;
        let (height, radius) = match self.place {
            ChipPlace::NewThread => (28., 8.),
            ChipPlace::Thread => (24., 6.),
        };
        div()
            .relative()
            .flex_none()
            .child(
                div()
                    .id("model-picker")
                    .h(px(height))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .rounded(px(radius))
                    .cursor_pointer()
                    .when(open, |button| button.bg(theme::hover()))
                    .hover(|style| style.bg(theme::hover()))
                    .on_hover(cx.listener(|picker, hovered: &bool, _, _| {
                        picker.hover = if *hovered {
                            ButtonHover::Over
                        } else {
                            ButtonHover::Outside
                        };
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
                    .when(self.place == ChipPlace::NewThread, |button| {
                        button.child(Icon::CHEVRON_DOWN.render(10., theme::text_muted()))
                    }),
            )
            .when(open, |picker| {
                picker.child(div().absolute().top_0().right_0().child(self.menu(cx)))
            })
    }
}

impl ModelPicker {
    fn menu(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(menu) = self.menu.as_ref() else {
            return div().into_any_element();
        };
        let (tab, switch, highlighted) = (menu.tab, menu.switch, menu.highlighted);
        let searching = !self.query(cx).is_empty();
        let models = self.visible_models(tab, cx);
        let active_provider = match tab {
            ModelTab::Subscription(provider) if !searching => provider,
            _ => models
                .get(highlighted)
                .map(|model| model.subscription)
                .unwrap_or(self.current.0.subscription),
        };
        let headline = usage::subscription(active_provider, cx).and_then(usage::headline);
        let contents = div()
            .m(px(-4.))
            .flex()
            .flex_col()
            .child(self.search_box())
            .child(self.rail(tab, switch, searching, cx))
            .child(
                self.switched_in(
                    tab,
                    switch,
                    div()
                        .flex()
                        .flex_col()
                        .children(headline.map(|line| div().px(px(14.)).pb(px(8.)).child(line)))
                        .child(self.model_list(tab, highlighted, searching, models, cx)),
                ),
            )
            .child(self.effort_section(cx))
            .child(key_hints());
        menu::popover(
            "model-menu",
            Anchor::BottomRight,
            point(px(0.), px(-8.)),
            WIDTH,
            cx.listener(|picker, _, _, cx| {
                if picker.hover == ButtonHover::Outside {
                    picker.close(cx);
                }
            }),
            [contents.into_any_element()],
        )
        .into_any_element()
    }

    fn switched_in(&self, tab: ModelTab, switch: Option<TabSwitch>, content: Div) -> AnyElement {
        let Some((switch, to)) = switch.zip(rail_slot(tab)) else {
            return content.into_any_element();
        };
        let from_below = if to > switch.from { 1. } else { -1. };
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

    fn tab_highlight(
        &self,
        tab: ModelTab,
        switch: Option<TabSwitch>,
        searching: bool,
    ) -> Option<AnyElement> {
        let at = rail_slot(tab).filter(|_| !searching)?;
        let highlight = |left: f32| {
            div()
                .absolute()
                .top(px(8.))
                .left(px(left))
                .size(px(TAB_SIZE))
                .rounded(px(7.))
                .bg(theme::hover())
        };
        Some(match switch {
            Some(switch) => {
                let (from, to) = (tab_left(switch.from), tab_left(at));
                highlight(to)
                    .with_animation(
                        ("tab-highlight", switch.serial),
                        motion::appear(SWITCH),
                        move |highlight, shown| highlight.left(px(from + (to - from) * shown)),
                    )
                    .into_any_element()
            }
            None => highlight(tab_left(at))
                .debug_selector(|| "tab-highlight".to_owned())
                .into_any_element(),
        })
    }

    fn rail(
        &self,
        tab: ModelTab,
        switch: Option<TabSwitch>,
        searching: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let favorites_active = !searching && tab == ModelTab::Favorites;
        let star = if favorites_active {
            Icon::STAR_FILLED.render(15., theme::text())
        } else {
            Icon::STAR.render(15., theme::text_soft())
        };
        div()
            .relative()
            .flex()
            .gap(px(TAB_GAP))
            .px(px(RAIL_INSET))
            .pt(px(8.))
            .pb(px(6.))
            .when(searching, |rail| rail.opacity(0.5))
            .children(self.tab_highlight(tab, switch, searching))
            .child(
                tab_button("favorites", favorites_active)
                    .debug_selector(|| "tab-0".to_owned())
                    .on_click(cx.listener(|picker, _, window, cx| {
                        picker.show_tab(ModelTab::Favorites, window, cx);
                    }))
                    .child(star),
            )
            .children(Provider::ALL.into_iter().map(|provider| {
                let active = !searching && tab == ModelTab::Subscription(provider);
                tab_button(("subscription", provider as usize), active)
                    .debug_selector(move || {
                        let slot = rail_slot(ModelTab::Subscription(provider)).unwrap_or_default();
                        format!("tab-{slot}")
                    })
                    .on_click(cx.listener(move |picker, _, window, cx| {
                        picker.show_tab(ModelTab::Subscription(provider), window, cx);
                    }))
                    .child(provider.mark().render(15., provider.tint()))
            }))
    }

    fn search_box(&self) -> impl IntoElement + use<> {
        div()
            .h(px(42.))
            .px(px(12.))
            .flex()
            .items_center()
            .gap(px(8.))
            .border_b_1()
            .border_color(theme::divider())
            .text_size(px(13.5))
            .child(Icon::SEARCH.render(14., theme::text_muted()))
            .child(div().flex_1().min_w_0().child(Textarea::new(&self.search)))
            .child(key_chip("Esc"))
    }

    fn model_list(
        &self,
        tab: ModelTab,
        highlighted: usize,
        searching: bool,
        models: Vec<Model>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let show_subscription = searching || tab == ModelTab::Favorites;
        let empty_message = match (searching, tab) {
            (true, _) => "No model matches the search.",
            (false, ModelTab::Favorites) => "Star a model to keep it here.",
            (false, ModelTab::Subscription(_)) => "This subscription offers no models.",
        };
        div()
            .id("models")
            .max_h(px(ROW_HEIGHT * MAX_VISIBLE_ROWS + 6.))
            .overflow_y_scroll()
            .px(px(6.))
            .pb(px(6.))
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
            .children(models.into_iter().enumerate().map(|(index, model)| {
                let row = ModelRow {
                    index,
                    model,
                    highlight: if index == highlighted {
                        RowHighlight::Highlighted
                    } else {
                        RowHighlight::Plain
                    },
                    subscription: show_subscription.then_some(model.subscription),
                };
                self.model_row(row, cx)
            }))
    }

    fn model_row(&self, row: ModelRow, cx: &mut Context<Self>) -> AnyElement {
        let ModelRow {
            index,
            model,
            highlight,
            subscription,
        } = row;
        let selected = model == self.current.0;
        let favorite = self.favorites.contains(&model);
        let group: SharedString = format!("model-{index}").into();
        menu::item(("model", index))
            .h(px(ROW_HEIGHT))
            .flex_none()
            .group(group.clone())
            .when(highlight == RowHighlight::Highlighted, |row| {
                row.bg(theme::hover()).text_color(theme::text())
            })
            .when(selected, |row| row.text_color(theme::text()))
            .on_hover(cx.listener(move |picker, hovered: &bool, _, cx| {
                if *hovered && let Some(menu) = picker.menu.as_mut() {
                    menu.highlighted = index;
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |picker, _, _, cx| {
                picker.select(Choice::Model(model), cx);
            }))
            .text_size(px(13.))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .when(selected, |name| name.font_weight(FontWeight::SEMIBOLD))
                    .child(model.name),
            )
            .when(selected, |row| {
                row.child(Icon::CHECK.render(13., theme::text()))
            })
            .when_some(subscription, |row, subscription| {
                row.child(
                    div()
                        .flex_none()
                        .text_size(px(11.))
                        .text_color(theme::text_faint())
                        .child(subscription.name()),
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
                        picker.toggle_favorite(model, cx);
                        cx.notify();
                    }))
                    .child(if favorite {
                        Icon::STAR_FILLED.render(12., theme::text_soft())
                    } else {
                        Icon::STAR.render(12., theme::text_muted())
                    }),
            )
            .into_any_element()
    }

    fn effort_section(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let model = self.current.0;
        let levels = self.effort_levels();
        let effort = self.current.1.within(model);
        let colors = self.colors;
        let Some(menu) = self.menu.as_mut() else {
            return div().into_any_element();
        };
        if menu.thumb.held().is_none() {
            menu.thumb.glide_to(effort);
        }
        let displayed = menu
            .thumb
            .held()
            .map_or(effort, |position| effort::nearest(levels, position));
        menu.name.show(displayed);
        let meter = Meter {
            thumb: menu.thumb,
            levels,
            colors,
        };
        let name = menu.name;
        let bounds = menu.meter_bounds.clone();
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
            .px(px(14.))
            .pt(px(12.))
            .pb(px(10.))
            .flex()
            .flex_col()
            .gap(px(6.))
            .border_t_1()
            .border_color(theme::divider())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_size(px(12.5))
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::text())
                            .child(model.name),
                    )
                    .child(div().flex_1())
                    .child(div().text_color(theme::text_muted()).child("Effort"))
                    .child(div().text_color(theme::text()).child(name.render())),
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
            .into_any_element()
    }
}

fn tab_button(id: impl Into<ElementId>, active: bool) -> Stateful<Div> {
    div()
        .id(id)
        .relative()
        .size(px(TAB_SIZE))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(7.))
        .cursor_pointer()
        .when(!active, |button| {
            button
                .opacity(0.55)
                .hover(|style| style.opacity(1.).bg(theme::on_glass()))
        })
}

fn key_chip(keys: &'static str) -> Div {
    div()
        .px(px(5.))
        .h(px(18.))
        .flex()
        .flex_none()
        .items_center()
        .rounded(px(4.))
        .border_1()
        .border_color(theme::ink(0.08))
        .bg(theme::ink(0.03))
        .font_family(theme::MONO_FONT)
        .text_size(px(10.))
        .text_color(theme::text_muted())
        .child(keys)
}

fn key_hints() -> impl IntoElement {
    let hint = |keys, label| {
        div()
            .flex()
            .items_center()
            .gap(px(5.))
            .mr(px(6.))
            .child(key_chip(keys))
            .child(label)
    };
    div()
        .flex()
        .items_center()
        .px(px(14.))
        .py(px(8.))
        .border_t_1()
        .border_color(theme::divider())
        .text_size(px(11.))
        .text_color(theme::text_faint())
        .child(hint("↑↓", "model"))
        .child(hint("←→", "effort"))
        .child(hint("Tab", "subscription"))
        .child(hint("↵", "pick"))
}

fn rail_slot(tab: ModelTab) -> Option<usize> {
    match tab {
        ModelTab::Favorites => Some(0),
        ModelTab::Subscription(provider) => Provider::ALL
            .into_iter()
            .position(|each| each == provider)
            .map(|place| place + 1),
    }
}

fn tab_left(slot: usize) -> f32 {
    RAIL_INSET + slot as f32 * (TAB_SIZE + TAB_GAP)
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
    fn the_highlight_sits_behind_each_tab(cx: &mut TestAppContext) {
        cx.update(gpui_base::init);
        let (picker, cx) = cx.add_window_view(ModelPicker::new);
        picker.update_in(cx, |picker, window, cx| picker.toggle(window, cx));
        let tabs = std::iter::once(ModelTab::Favorites)
            .chain(Provider::ALL.into_iter().map(ModelTab::Subscription));
        for (slot, tab) in tabs.enumerate() {
            picker.update_in(cx, |picker, window, cx| {
                picker.show_tab(tab, window, cx);
                if let Some(menu) = picker.menu.as_mut() {
                    menu.switch = None;
                }
            });
            cx.run_until_parked();
            let tile = cx
                .debug_bounds(format!("tab-{slot}").leak())
                .expect("the tab is drawn");
            let highlight = cx
                .debug_bounds("tab-highlight")
                .expect("the highlight is drawn");
            assert_eq!(
                highlight.center(),
                tile.center(),
                "the highlight is behind tab {slot}"
            );
        }
    }

    #[test]
    fn tabs_take_their_place_in_the_row_in_order() {
        assert_eq!(rail_slot(ModelTab::Favorites), Some(0));
        let first = Provider::ALL[0];
        assert_eq!(rail_slot(ModelTab::Subscription(first)), Some(1));
        assert!(tab_left(2) > tab_left(1) && tab_left(1) > tab_left(0));
    }

    #[gpui::test]
    fn a_pick_slides_the_highlight_and_opening_the_menu_does_not(cx: &mut TestAppContext) {
        cx.update(gpui_base::init);
        let (picker, cx) = cx.add_window_view(ModelPicker::new);
        let last = Provider::ALL[Provider::ALL.len() - 1];
        picker.update_in(cx, |picker, window, cx| {
            picker.toggle(window, cx);
            picker.show_tab(ModelTab::Subscription(last), window, cx);
        });
        let (tab, switch) = picker.read_with(cx, |picker, _| {
            let menu = picker.menu.as_ref().expect("the menu is open");
            (menu.tab, menu.switch)
        });
        assert!(switch.is_some(), "the pick slid the highlight");
        assert_eq!(rail_slot(tab), rail_slot(ModelTab::Subscription(last)));
        picker.update_in(cx, |picker, window, cx| {
            picker.toggle(window, cx);
            picker.toggle(window, cx);
        });
        assert!(picker.read_with(cx, |picker, _| {
            picker.menu.as_ref().and_then(|menu| menu.switch).is_none()
        }));
    }

    #[gpui::test]
    fn closing_mid_drag_drops_held_thumb_state(cx: &mut TestAppContext) {
        cx.update(gpui_base::init);
        let (picker, cx) = cx.add_window_view(ModelPicker::new);
        picker.update_in(cx, |picker, window, cx| {
            picker.toggle(window, cx);
            picker.start_effort_drag(px(50.), cx);
            assert!(
                picker
                    .menu
                    .as_ref()
                    .is_some_and(|menu| menu.thumb.held().is_some())
            );
            picker.close(cx);
            assert!(picker.menu.is_none());
            picker.toggle(window, cx);
            assert!(
                picker
                    .menu
                    .as_ref()
                    .is_some_and(|menu| menu.thumb.held().is_none())
            );
        });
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
        assert_eq!(find("opus"), [(Provider::Claude, "Opus 5.5")]);
        assert_eq!(find("Claude HAIKU"), [(Provider::Claude, "Haiku 5.5")]);
        assert_eq!(
            find("build fast"),
            [(Provider::GrokBuild, "Grok 4.7 Build Fast")]
        );
        assert!(find("opus grok").is_empty());
    }
}
