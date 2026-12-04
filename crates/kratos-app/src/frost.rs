//! Frosted glass: a surface that blurs the wallpaper behind it, then draws its own translucent fill and content on top.

use gpui::{
    AnyElement, App, Bounds, Corners, Element, ElementId, GlobalElementId, InspectorElementId,
    IntoElement, LayoutId, Pixels, Window, px,
};

use crate::theme;

/// How far every frosted surface blurs what is behind it, Zeron's on zui.
const BLUR: f32 = 16.;

/// Frosts `child`, whose corners are rounded by `corner_radius`, blurring what is behind it. The child should have a
/// translucent fill, such as `theme::floating()` or `theme::card()`, or the blur beneath it does not show.
pub(crate) fn frosted(corner_radius: f32, child: impl IntoElement) -> Frosted {
    Frosted {
        corner_radius,
        child: child.into_any_element(),
    }
}

pub(crate) struct Frosted {
    corner_radius: f32,
    child: AnyElement,
}

impl Element for Frosted {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        _prepaint: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        // One layer for the blur and everything on it, so the surface's own fill, border and text always draw after
        // the blur and are never blurred with the wallpaper.
        window.paint_layer(bounds, |window| {
            if theme::blurs() {
                window.paint_backdrop_blur(bounds, Corners::all(px(self.corner_radius)), px(BLUR));
            }
            self.child.paint(window, cx);
        });
    }
}

impl IntoElement for Frosted {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}
