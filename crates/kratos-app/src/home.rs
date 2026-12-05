//! The home screen: the composer, low in the panel, under the wallpaper's subject.

use gpui::{Entity, IntoElement, ParentElement, Pixels, Point, Size, Styled, div, point, px};
use gpui_base::input::TextareaState;

use crate::{
    composer::{SendAction, State, composer},
    picker::ModelPicker,
};

const COMPOSER_WIDTH: f32 = 700.;
/// How far above the panel's middle the wallpaper's subject looks out: where the eyes sat when the composer was
/// centered, which is where Darell placed the picture. The composer has since moved lower, and the picture stays put.
const EYES_ABOVE_MIDDLE: f32 = 176.;
/// How the space around the composer is shared above and below it, which sets it in the lower part of the panel.
const SPACE_ABOVE: f32 = 4.;
const SPACE_BELOW: f32 = 3.;

/// The point in a panel of `panel` size where the wallpaper's subject should look out.
pub(crate) fn wallpaper_focus(panel: Size<Pixels>) -> Point<Pixels> {
    point(panel.width / 2., panel.height / 2. - px(EYES_ABOVE_MIDDLE))
}

pub(crate) fn home(
    message: &Entity<TextareaState>,
    state: State,
    send: SendAction,
    picker: Entity<ModelPicker>,
) -> impl IntoElement {
    div()
        .relative()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .child(div().flex_grow(SPACE_ABOVE))
        .child(
            div()
                .w(px(COMPOSER_WIDTH))
                .child(composer(message, state, send, picker)),
        )
        .child(div().flex_grow(SPACE_BELOW))
}
