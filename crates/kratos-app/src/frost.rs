use gpui::{
    AnyElement, App, Bounds, BoxShadow, Corners, Div, Element, ElementId, GlobalElementId, Hsla,
    InspectorElementId, IntoElement, LayoutId, Pixels, Styled, Window, point, px,
};

use crate::theme;

const BLUR_RADIUS: f32 = 16.;

pub(crate) fn frosted(corner_radius: f32, child: impl IntoElement) -> Frosted {
    frosted_with_corners(Corners::all(px(corner_radius)), child)
}

pub(crate) fn frosted_with_corners(corners: Corners<Pixels>, child: impl IntoElement) -> Frosted {
    Frosted {
        corners,
        child: child.into_any_element(),
    }
}

pub(crate) fn drop_shadow(offset_y: f32, blur_radius: f32, opacity: f32) -> BoxShadow {
    BoxShadow {
        color: Hsla::black().opacity(opacity),
        offset: point(px(0.), px(offset_y)),
        blur_radius: px(blur_radius),
        spread_radius: px(0.),
        inset: false,
    }
}

pub(crate) fn floating_shadow() -> BoxShadow {
    drop_shadow(16., 40., 0.35)
}

pub(crate) fn floating_card(corner_radius: f32, shadow: BoxShadow, content: Div) -> Frosted {
    frosted(
        corner_radius,
        content
            .rounded(px(corner_radius))
            .border_1()
            .border_color(theme::glass_rim())
            .bg(theme::floating())
            .shadow(vec![shadow]),
    )
}

pub(crate) struct Frosted {
    corners: Corners<Pixels>,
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
        window.paint_layer(bounds, |window| {
            if theme::uses_backdrop_blur() {
                window.paint_backdrop_blur(bounds, self.corners, px(BLUR_RADIUS));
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
