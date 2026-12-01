//! The main panel's wallpaper: a picture the user picks, in its own colors, faded a little toward the bottom, and drawn
//! as a fine ordered dither, then placed so its subject looks over the composer.

use std::{path::Path, sync::Arc};

use gpui::{Bounds, Pixels, Point, RenderImage, Size, Window, point, px, size};
use image::{Frame, ImageResult, RgbaImage, imageops::FilterType};

/// Side of one dither cell in screen pixels.
const CELL: u32 = 2;
/// Levels each color channel is cut to.
const LEVELS: u8 = 8;
/// The 4x4 Bayer matrix, the threshold pattern of an ordered dither.
const BAYER: [[u8; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];
/// Brightness at the top and the bottom of the picture. The picture keeps its own colors; only the bottom, under the
/// composer, is dimmed so the panel settles there.
const TOP_BRIGHTNESS: f32 = 1.;
const BOTTOM_BRIGHTNESS: f32 = 0.45;
/// Where a portrait's eyes usually sit, as fractions of the picture's width and height. This point is placed just
/// above the composer, so the subject looks over it.
const FOCUS: (f32, f32) = (0.5, 0.4);

/// A loaded wallpaper: the toned picture at its own size, and the dither of it last drawn.
pub(crate) struct Wallpaper {
    toned: RgbaImage,
    /// The dither is made at the exact screen size the picture is drawn at, so every dot is one sharp screen pixel
    /// block. It is made again only when that size changes.
    drawn: Option<(Size<u32>, Arc<RenderImage>)>,
}

/// Loads the picture at `path` and tones it for the panel.
pub(crate) fn load(path: &Path) -> ImageResult<Wallpaper> {
    Ok(Wallpaper {
        toned: tone(&image::open(path)?.to_rgba8()),
        drawn: None,
    })
}

impl Wallpaper {
    fn size(&self) -> Size<f32> {
        size(self.toned.width() as f32, self.toned.height() as f32)
    }

    /// The picture dithered for drawing at `pixels`, the screen size of its placement. A resize makes a new one and
    /// frees the old one from GPUI's image cache.
    pub(crate) fn image_at(&mut self, pixels: Size<u32>, window: &mut Window) -> Arc<RenderImage> {
        if let Some((drawn_at, image)) = &self.drawn
            && *drawn_at == pixels
        {
            return image.clone();
        }
        let resized = image::imageops::resize(
            &self.toned,
            pixels.width.max(1),
            pixels.height.max(1),
            FilterType::CatmullRom,
        );
        let mut dithered = dither(&resized);
        // GPUI uploads frames as BGRA.
        for pixel in dithered.pixels_mut() {
            pixel.0.swap(0, 2);
        }
        let image = Arc::new(RenderImage::new([Frame::new(dithered)]));
        if let Some((_, old)) = self.drawn.replace((pixels, image.clone())) {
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

/// Fades the picture from `TOP_BRIGHTNESS` at the top to `BOTTOM_BRIGHTNESS` at the bottom, scaling every channel
/// alike so each color keeps its hue and saturation.
fn tone(source: &RgbaImage) -> RgbaImage {
    let mut toned = source.clone();
    let last_row = (toned.height().max(2) - 1) as f32;
    for (_, y, pixel) in toned.enumerate_pixels_mut() {
        let brightness =
            TOP_BRIGHTNESS + (BOTTOM_BRIGHTNESS - TOP_BRIGHTNESS) * y as f32 / last_row;
        for channel in &mut pixel.0[..3] {
            *channel = (f32::from(*channel) * brightness).round().clamp(0., 255.) as u8;
        }
    }
    toned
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
    fn white_fades_from_full_at_the_top_to_dim_at_the_bottom() {
        let toned = tone(&RgbaImage::from_pixel(4, 100, Rgba([255, 255, 255, 255])));
        assert_eq!(
            toned.get_pixel(0, 0).0[..3],
            [255; 3],
            "the top keeps full brightness"
        );
        assert_eq!(
            toned.get_pixel(0, 99).0[..3],
            [115; 3],
            "the bottom keeps 45%"
        );
    }

    #[test]
    fn a_color_keeps_its_hue_and_saturation() {
        let toned = tone(&RgbaImage::from_pixel(1, 3, Rgba([200, 100, 50, 255])));
        assert_eq!(
            toned.get_pixel(0, 0).0,
            [200, 100, 50, 255],
            "the top row is unchanged"
        );
        let [r, g, b, _] = toned.get_pixel(0, 2).0.map(f32::from);
        assert!(
            (g / r - 0.5).abs() < 0.01 && (b / r - 0.25).abs() < 0.01,
            "dimmed, the channels keep their proportions: {r} {g} {b}"
        );
    }

    fn wallpaper(width: u32, height: u32) -> Wallpaper {
        Wallpaper {
            toned: RgbaImage::new(width, height),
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
