//! The home screen: the composer, low in the panel, under the wallpaper's subject.

use gpui::{Entity, IntoElement, ParentElement, Pixels, Point, Size, Styled, div, point, px};
use gpui_base::input::TextareaState;

use crate::{
    composer::{Controls, composer},
    environment::Environment,
};

const COMPOSER_WIDTH: f32 = 744.;
/// How far above the panel's middle the wallpaper's subject looks out: where the eyes sat when the composer was
/// centered, which is where Darell placed the picture. The composer has since moved lower, and the picture stays put.
const EYES_ABOVE_MIDDLE: f32 = 176.;
/// How the free height is shared above and below the composer: most above, so it sits low, and a fifth below, so it
/// keeps clear of the panel's foot on a tall window.
const SPACE_ABOVE: f32 = 4.;
const SPACE_BELOW: f32 = 1.;
/// The least space under the composer, the same as under a thread's.
const LEAST_BELOW: f32 = 20.;

/// The point in a panel of `panel` size where the wallpaper's subject should look out.
pub(crate) fn wallpaper_focus(panel: Size<Pixels>) -> Point<Pixels> {
    point(panel.width / 2., panel.height / 2. - px(EYES_ABOVE_MIDDLE))
}

pub(crate) fn home(
    message: &Entity<TextareaState>,
    controls: Controls,
    environment: Entity<Environment>,
    dim: f32,
) -> impl IntoElement {
    div()
        .relative()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        // The margin puts the composer where a thread's composer sits, so a pane opening at the right narrows it from
        // the right instead of moving it.
        .px(px(34.))
        .pb(px(LEAST_BELOW))
        .child(div().flex_grow(SPACE_ABOVE))
        .child(div().w_full().max_w(px(COMPOSER_WIDTH)).child(composer(
            message,
            controls,
            environment,
            dim,
        )))
        .child(div().flex_grow(SPACE_BELOW))
}
