use gpui::{Entity, IntoElement, ParentElement, Pixels, Point, Size, Styled, div, point, px};
use gpui_base::input::TextareaState;

use crate::{
    composer::{ComposerControls, composer},
    environment::Environment,
};

const COMPOSER_WIDTH: f32 = 744.;
const HORIZONTAL_PADDING: f32 = 34.;
pub(crate) const MAX_PANEL_WIDTH: f32 = COMPOSER_WIDTH + HORIZONTAL_PADDING * 2.;
const WALLPAPER_FOCUS_Y_OFFSET: f32 = 176.;
const TOP_SPACER_GROW: f32 = 4.;
const BOTTOM_SPACER_GROW: f32 = 1.;
const MIN_BOTTOM_PADDING: f32 = 20.;

pub(crate) fn wallpaper_focus(panel: Size<Pixels>) -> Point<Pixels> {
    point(
        panel.width / 2.,
        panel.height / 2. - px(WALLPAPER_FOCUS_Y_OFFSET),
    )
}

pub(crate) fn home(
    message: &Entity<TextareaState>,
    controls: ComposerControls,
    environment: Entity<Environment>,
    backdrop_dim: f32,
) -> impl IntoElement {
    div()
        .relative()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .px(px(HORIZONTAL_PADDING))
        .pb(px(MIN_BOTTOM_PADDING))
        .child(div().flex_grow(TOP_SPACER_GROW))
        .child(div().w_full().max_w(px(COMPOSER_WIDTH)).child(composer(
            message,
            controls,
            environment,
            backdrop_dim,
        )))
        .child(div().flex_grow(BOTTOM_SPACER_GROW))
}
