//! The main panel's wallpaper: a picture the user picks, in its own colors, drawn as the user set its look (bright or
//! dim, sharp or blurred, and as a fine ordered dither or plain), then placed so its subject looks over the composer.

use std::{path::Path, sync::Arc};

use gpui::{Bounds, Pixels, Point, RenderImage, Size, Window, point, px, size};
use image::{Frame, ImageResult, RgbaImage, imageops::FilterType};
use serde::{Deserialize, Serialize};

/// Side of one dither cell in screen pixels.
const CELL: u32 = 2;
/// Levels each color channel is cut to.
const LEVELS: u8 = 8;
/// The 4x4 Bayer matrix, the threshold pattern of an ordered dither.
const BAYER: [[u8; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];
/// The screen height a blur of 1% softens by one pixel at, so a blur looks the same on any panel.
const BLUR_HEIGHT: f32 = 650.;
/// Where a portrait's eyes usually sit, as fractions of the picture's width and height. This point is placed just
/// above the composer, so the subject looks over it.
const FOCUS: (f32, f32) = (0.5, 0.4);

/// How the wallpaper is drawn, as the user set it in Settings. Each number is a percent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Look {
    pub(crate) dither: bool,
    pub(crate) brightness: u8,
    pub(crate) blur: u8,
    /// The share of the panel, from its foot, over which the picture fades into the window's color.
    pub(crate) fade: u8,
    /// How much the picture dims around the new-thread composer.
    pub(crate) dim: u8,
}

impl Default for Look {
    fn default() -> Self {
        Self {
            dither: true,
            brightness: 100,
            blur: 0,
            fade: 45,
            dim: 35,
        }
    }
}

impl Look {
    /// Each dial within its range, for a look read from a file someone may have edited by hand.
    pub(crate) fn clamped(self) -> Self {
        Dial::ALL
            .into_iter()
            .fold(self, |look, dial| dial.set(look, dial.of(look)))
    }
}

/// A number in the look that Settings sets with a slider.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Dial {
    Brightness,
    Blur,
    Fade,
    Dim,
}

impl Dial {
    pub(crate) const ALL: [Self; 4] = [Self::Brightness, Self::Blur, Self::Fade, Self::Dim];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Brightness => "Brightness",
            Self::Blur => "Blur",
            Self::Fade => "Fade at the bottom",
            Self::Dim => "Dim around the composer",
        }
    }

    /// The lowest and highest values, and the step between the slider's stops.
    pub(crate) fn range(self) -> (u8, u8, u8) {
        match self {
            Self::Brightness => (50, 150, 10),
            Self::Blur => (0, 20, 2),
            Self::Fade | Self::Dim => (0, 80, 8),
        }
    }

    pub(crate) fn of(self, look: Look) -> u8 {
        match self {
            Self::Brightness => look.brightness,
            Self::Blur => look.blur,
            Self::Fade => look.fade,
            Self::Dim => look.dim,
        }
    }

    pub(crate) fn set(self, mut look: Look, value: u8) -> Look {
        let (low, high, _) = self.range();
        let value = value.clamp(low, high);
        match self {
            Self::Brightness => look.brightness = value,
            Self::Blur => look.blur = value,
            Self::Fade => look.fade = value,
            Self::Dim => look.dim = value,
        }
        look
    }
}

/// What of the look is baked into the drawn picture, rather than laid over it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Baked {
    pixels: Size<u32>,
    dither: bool,
    brightness: u8,
    blur: u8,
}

/// A loaded wallpaper: the picture at its own size, and the last one drawn from it.
pub(crate) struct Wallpaper {
    source: RgbaImage,
    /// Drawn at the exact screen size of its placement, so every dither dot is one sharp screen pixel block. It is
    /// drawn again only when that size or the look baked into it changes.
    drawn: Option<(Baked, Arc<RenderImage>)>,
}

/// Loads the picture at `path`.
pub(crate) fn load(path: &Path) -> ImageResult<Wallpaper> {
    Ok(Wallpaper {
        source: image::open(path)?.to_rgba8(),
        drawn: None,
    })
}

impl Wallpaper {
    fn size(&self) -> Size<f32> {
        size(self.source.width() as f32, self.source.height() as f32)
    }

    /// The picture drawn as `look` says at `pixels`, the screen size of its placement. A new size or look makes a new
    /// one and frees the old one from GPUI's image cache.
    pub(crate) fn image_at(
        &mut self,
        pixels: Size<u32>,
        look: Look,
        window: &mut Window,
    ) -> Arc<RenderImage> {
        let baked = Baked {
            pixels,
            dither: look.dither,
            brightness: look.brightness,
            blur: look.blur,
        };
        if let Some((drawn_as, image)) = &self.drawn
            && *drawn_as == baked
        {
            return image.clone();
        }
        let resized = image::imageops::resize(
            &self.source,
            pixels.width.max(1),
            pixels.height.max(1),
            FilterType::CatmullRom,
        );
        let mut drawn = brighten(resized, f32::from(look.brightness) / 100.);
        if look.blur > 0 {
            let sigma = f32::from(look.blur) * pixels.height as f32 / BLUR_HEIGHT;
            drawn = image::imageops::fast_blur(&drawn, sigma);
        }
        if look.dither {
            drawn = dither(&drawn);
        }
        // GPUI uploads frames as BGRA.
        for pixel in drawn.pixels_mut() {
            pixel.0.swap(0, 2);
        }
        let image = Arc::new(RenderImage::new([Frame::new(drawn)]));
        if let Some((_, old)) = self.drawn.replace((baked, image.clone())) {
            // The image may never have been drawn, and then there is nothing to free.
            window.drop_image(old).ok();
        }
        image
    }

    /// Where to draw the picture in a panel of `panel` size so that its focus lands on `focus_at`. It is scaled just
    /// enough to cover the whole panel from there, so no edge of the panel is left bare.
    pub(crate) fn placement(&self, panel: Size<Pixels>, focus_at: Point<Pixels>) -> Bounds<Pixels> {
        let (panel_w, panel_h) = (f32::from(panel.width), f32::from(panel.height));
        let (at_x, at_y) = (f32::from(focus_at.x), f32::from(focus_at.y));
        let picture = self.size();
        let (focus_x, focus_y) = (FOCUS.0 * picture.width, FOCUS.1 * picture.height);
        let (rest_x, rest_y) = (picture.width - focus_x, picture.height - focus_y);
        let scale = [
            at_x / focus_x,
            (panel_w - at_x) / rest_x,
            at_y / focus_y,
            (panel_h - at_y) / rest_y,
        ]
        .into_iter()
        .fold(0., f32::max);
        Bounds::new(
            point(px(at_x - focus_x * scale), px(at_y - focus_y * scale)),
            size(px(picture.width * scale), px(picture.height * scale)),
        )
    }
}

/// Scales every channel by `gain` alike, so each color keeps its hue and saturation.
fn brighten(mut picture: RgbaImage, gain: f32) -> RgbaImage {
    if gain != 1. {
        for pixel in picture.pixels_mut() {
            for channel in &mut pixel.0[..3] {
                *channel = (f32::from(*channel) * gain).round().clamp(0., 255.) as u8;
            }
        }
    }
    picture
}

/// Averages `source` into `CELL`-sized cells, cuts each channel to `LEVELS` shades with a Bayer threshold, and scales
/// the cells back up to the source's size without smoothing.
fn dither(source: &RgbaImage) -> RgbaImage {
    let (width, height) = (source.width() / CELL, source.height() / CELL);
    let mut cells =
        image::imageops::resize(source, width.max(1), height.max(1), FilterType::Triangle);
    let step = 255. / f32::from(LEVELS - 1);
    for (x, y, pixel) in cells.enumerate_pixels_mut() {
        let threshold = f32::from(BAYER[(y % 4) as usize][(x % 4) as usize]) / 16. - 0.5;
        for channel in &mut pixel.0[..3] {
            let level = (f32::from(*channel) / step + threshold).round();
            *channel = (level.clamp(0., f32::from(LEVELS - 1)) * step).round() as u8;
        }
    }
    image::imageops::resize(&cells, source.width(), source.height(), FilterType::Nearest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    fn gradient() -> RgbaImage {
        RgbaImage::from_fn(96, 48, |x, y| {
            Rgba([(x * 2) as u8, (y * 5) as u8, 128, 255])
        })
    }

    #[test]
    fn every_channel_lands_on_one_of_the_levels() {
        let step = 255. / f32::from(LEVELS - 1);
        let allowed: Vec<u8> = (0..LEVELS)
            .map(|level| (f32::from(level) * step).round() as u8)
            .collect();
        for pixel in dither(&gradient()).pixels() {
            for channel in &pixel.0[..3] {
                assert!(
                    allowed.contains(channel),
                    "{channel} is not one of {allowed:?}"
                );
            }
        }
    }

    #[test]
    fn each_cell_is_one_flat_color() {
        let dithered = dither(&gradient());
        for (x, y, pixel) in dithered.enumerate_pixels() {
            let corner = dithered.get_pixel(x - x % CELL, y - y % CELL);
            assert_eq!(pixel, corner, "pixel ({x}, {y}) differs from its cell");
        }
    }

    #[test]
    fn a_flat_midtone_becomes_a_pattern_of_two_neighboring_levels() {
        let flat = RgbaImage::from_pixel(48, 48, Rgba([140, 140, 140, 255]));
        let mut shades: Vec<u8> = dither(&flat).pixels().map(|pixel| pixel.0[0]).collect();
        shades.sort_unstable();
        shades.dedup();
        let step = 255. / f32::from(LEVELS - 1);
        let below = (140. / step).floor();
        let neighbors = [below, below + 1.].map(|level| (level * step).round() as u8);
        assert_eq!(shades, neighbors, "140 sits between two neighboring levels");
    }

    #[test]
    fn brightness_dims_and_lifts_and_stops_at_white() {
        let gray = RgbaImage::from_pixel(2, 2, Rgba([100, 100, 100, 255]));
        assert_eq!(
            brighten(gray.clone(), 0.5).get_pixel(0, 0).0,
            [50, 50, 50, 255]
        );
        assert_eq!(
            brighten(gray.clone(), 1.5).get_pixel(0, 0).0,
            [150, 150, 150, 255]
        );
        assert_eq!(brighten(gray, 3.).get_pixel(0, 0).0, [255, 255, 255, 255]);
    }

    #[test]
    fn a_hand_edited_look_comes_back_within_each_dial() {
        let wild = Look {
            dither: false,
            brightness: 255,
            blur: 90,
            fade: 100,
            dim: 0,
        };
        assert_eq!(
            wild.clamped(),
            Look {
                dither: false,
                brightness: 150,
                blur: 20,
                fade: 80,
                dim: 0,
            }
        );
    }

    #[test]
    fn a_color_keeps_its_hue_and_saturation() {
        let toned = brighten(RgbaImage::from_pixel(1, 1, Rgba([200, 100, 50, 255])), 0.6);
        let [r, g, b, _] = toned.get_pixel(0, 0).0.map(f32::from);
        assert!(
            (g / r - 0.5).abs() < 0.01 && (b / r - 0.25).abs() < 0.01,
            "dimmed, the channels keep their proportions: {r} {g} {b}"
        );
    }

    fn wallpaper(width: u32, height: u32) -> Wallpaper {
        Wallpaper {
            source: RgbaImage::new(width, height),
            drawn: None,
        }
    }

    #[test]
    fn the_focus_lands_where_asked_and_the_panel_is_covered() {
        let panel = size(px(1166.), px(846.));
        let at = point(px(583.), px(280.));
        let placed = wallpaper(1920, 1080).placement(panel, at);
        let focus =
            placed.origin + point(placed.size.width * FOCUS.0, placed.size.height * FOCUS.1);
        assert!((focus.x - at.x).abs() < px(0.01) && (focus.y - at.y).abs() < px(0.01));
        assert!(placed.origin.x <= px(0.) && placed.origin.y <= px(0.));
        assert!(placed.right() >= panel.width && placed.bottom() >= panel.height);
    }
}
