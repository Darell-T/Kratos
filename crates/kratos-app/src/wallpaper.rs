use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
};

use gpui::{
    Bounds, ImageSource, IntoElement, ParentElement, Pixels, Point, RenderImage, Size, Styled,
    Window, div, img, point, px, size,
};
use image::{Frame, ImageResult, RgbaImage, imageops::FilterType};
use serde::{Deserialize, Serialize};

use crate::{effort::BAYER, home::wallpaper_focus, slider::SliderRange, theme};

const DITHER_CELL_SIZE: u32 = 2;
const DITHER_LEVELS: u8 = 8;
const BLUR_REFERENCE_HEIGHT: f32 = 650.;
const FOCUS_POINT: (f32, f32) = (0.5, 0.4);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct WallpaperSettings {
    pub(crate) dither: bool,
    pub(crate) brightness: u8,
    pub(crate) blur: u8,
    pub(crate) fade: u8,
    pub(crate) dim: u8,
}

impl Default for WallpaperSettings {
    fn default() -> Self {
        Self {
            dither: true,
            brightness: 100,
            blur: 0,
            fade: 48,
            dim: 32,
        }
    }
}

impl WallpaperSettings {
    pub(crate) fn clamped(self) -> Self {
        WallpaperSlider::ALL
            .into_iter()
            .fold(self, |settings, slider| {
                slider.apply(settings, slider.value(settings))
            })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WallpaperSlider {
    Brightness,
    Blur,
    Fade,
    Dim,
}

impl WallpaperSlider {
    pub(crate) const ALL: [Self; 4] = [Self::Brightness, Self::Blur, Self::Fade, Self::Dim];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Brightness => "Brightness",
            Self::Blur => "Blur",
            Self::Fade => "Fade at the bottom",
            Self::Dim => "Dim around the composer",
        }
    }

    pub(crate) fn range(self) -> SliderRange {
        match self {
            Self::Brightness => SliderRange {
                min: 50,
                max: 150,
                step: 10,
            },
            Self::Blur => SliderRange {
                min: 0,
                max: 20,
                step: 2,
            },
            Self::Fade | Self::Dim => SliderRange {
                min: 0,
                max: 80,
                step: 8,
            },
        }
    }

    pub(crate) fn value(self, settings: WallpaperSettings) -> u8 {
        match self {
            Self::Brightness => settings.brightness,
            Self::Blur => settings.blur,
            Self::Fade => settings.fade,
            Self::Dim => settings.dim,
        }
    }

    pub(crate) fn apply(self, mut settings: WallpaperSettings, value: u8) -> WallpaperSettings {
        let range = self.range();
        let clamped = value.clamp(range.min, range.max);
        match self {
            Self::Brightness => settings.brightness = clamped,
            Self::Blur => settings.blur = clamped,
            Self::Fade => settings.fade = clamped,
            Self::Dim => settings.dim = clamped,
        }
        settings
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RenderKey {
    pixels: Size<u32>,
    dither: bool,
    brightness: u8,
    blur: u8,
}

pub(crate) struct Wallpaper {
    source: RgbaImage,
    cached: Option<(RenderKey, Arc<RenderImage>)>,
}

#[derive(Default)]
pub(crate) enum Chosen {
    #[default]
    None,
    Missing(PathBuf),
    Loaded {
        path: PathBuf,
        image: Wallpaper,
    },
}

impl Chosen {
    pub(crate) fn path(&self) -> Option<&Path> {
        match self {
            Self::None => None,
            Self::Missing(path) | Self::Loaded { path, .. } => Some(path),
        }
    }

    #[cfg(test)]
    pub(crate) fn image(&self) -> Option<&Wallpaper> {
        match self {
            Self::Loaded { image, .. } => Some(image),
            Self::None | Self::Missing(_) => None,
        }
    }
}

pub(crate) struct WallpaperState {
    chosen: Chosen,
    pub(crate) settings: WallpaperSettings,
}

impl WallpaperState {
    pub(crate) fn new(chosen: Chosen, settings: WallpaperSettings) -> Self {
        Self { chosen, settings }
    }

    pub(crate) fn set_image(&mut self, image: Wallpaper, path: PathBuf) {
        self.chosen = Chosen::Loaded { path, image };
    }

    pub(crate) fn clear(&mut self) {
        self.chosen = Chosen::None;
    }

    pub(crate) fn path(&self) -> Option<&Path> {
        self.chosen.path()
    }

    pub(crate) fn dim_fraction(&self) -> f32 {
        f32::from(self.settings.dim) / 100.
    }

    pub(crate) fn prepare_layer(
        &mut self,
        window: &mut Window,
        panel: Size<Pixels>,
        panel_origin: Point<Pixels>,
    ) -> Option<WallpaperLayer> {
        let Chosen::Loaded { image, .. } = &mut self.chosen else {
            return None;
        };
        let focus = wallpaper_focus(panel) + panel_origin;
        let placed = image.placement(window.viewport_size(), focus);
        let scale = window.scale_factor();
        let snap = |length: Pixels| (f32::from(length) * scale).round();
        let pixels = size(
            snap(placed.size.width) as u32,
            snap(placed.size.height) as u32,
        );
        Some(WallpaperLayer {
            image: image.render_image(pixels, self.settings, window),
            bounds: Bounds::new(
                point(
                    px(snap(placed.origin.x) / scale),
                    px(snap(placed.origin.y) / scale),
                ),
                size(
                    px(pixels.width as f32 / scale),
                    px(pixels.height as f32 / scale),
                ),
            ),
            fade_fraction: f32::from(self.settings.fade) / 100.,
        })
    }
}

pub(crate) struct WallpaperLayer {
    image: Arc<RenderImage>,
    bounds: Bounds<Pixels>,
    fade_fraction: f32,
}

impl WallpaperLayer {
    pub(crate) fn render(self) -> impl IntoElement {
        div()
            .absolute()
            .size_full()
            .bg(theme::wallpaper_backing())
            .child(
                img(ImageSource::Render(self.image.clone()))
                    .absolute()
                    .left(self.bounds.origin.x)
                    .top(self.bounds.origin.y)
                    .w(self.bounds.size.width)
                    .h(self.bounds.size.height),
            )
            .child(bottom_fade_overlay(self.fade_fraction))
    }
}

fn bottom_fade_overlay(height_fraction: f32) -> impl IntoElement {
    let background = theme::current().background;
    div()
        .absolute()
        .left_0()
        .right_0()
        .bottom_0()
        .h(gpui::relative(height_fraction))
        .bg(gpui::linear_gradient(
            180.,
            gpui::linear_color_stop(theme::with_alpha(background, 0.), 0.),
            gpui::linear_color_stop(theme::with_alpha(background, 0.9), 1.),
        ))
}

fn same_file(first: &Path, second: &Path) -> bool {
    first == second
        || matches!(
            (fs::canonicalize(first), fs::canonicalize(second)),
            (Ok(first), Ok(second)) if first == second
        )
}

fn remove_stale(folder: &Path, kept: &Path) {
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let old = entry.path();
        let is_dir = entry.file_type().is_ok_and(|kind| kind.is_dir());
        if !is_dir && !same_file(&old, kept) {
            let _ = fs::remove_file(old);
        }
    }
}

pub(crate) fn keep(picked: &Path, folder: &Path) -> io::Result<PathBuf> {
    let name = picked
        .file_name()
        .ok_or_else(|| io::Error::other("the picture has no file name"))?;
    let kept = folder.join(name);
    if same_file(picked, &kept) {
        return Ok(kept);
    }
    fs::create_dir_all(folder)?;
    fs::copy(picked, &kept)?;
    remove_stale(folder, &kept);
    Ok(kept)
}

pub(crate) fn load(path: &Path) -> ImageResult<Wallpaper> {
    Ok(Wallpaper {
        source: image::open(path)?.to_rgba8(),
        cached: None,
    })
}

impl Wallpaper {
    fn size(&self) -> Size<f32> {
        size(self.source.width() as f32, self.source.height() as f32)
    }

    fn render_image(
        &mut self,
        pixels: Size<u32>,
        settings: WallpaperSettings,
        window: &mut Window,
    ) -> Arc<RenderImage> {
        let key = RenderKey {
            pixels,
            dither: settings.dither,
            brightness: settings.brightness,
            blur: settings.blur,
        };
        if let Some((cached_key, image)) = &self.cached
            && *cached_key == key
        {
            return image.clone();
        }
        let mut rendered = image::imageops::resize(
            &self.source,
            pixels.width.max(1),
            pixels.height.max(1),
            FilterType::CatmullRom,
        );
        if settings.brightness != 100 {
            rendered = adjust_brightness(rendered, f32::from(settings.brightness) / 100.);
        }
        if settings.blur > 0 {
            let sigma = f32::from(settings.blur) * pixels.height as f32 / BLUR_REFERENCE_HEIGHT;
            rendered = image::imageops::fast_blur(&rendered, sigma);
        }
        if settings.dither {
            rendered = apply_dither(&rendered);
        }
        for pixel in rendered.pixels_mut() {
            pixel.0.swap(0, 2);
        }
        let image = Arc::new(RenderImage::new([Frame::new(rendered)]));
        if let Some((_, previous)) = self.cached.replace((key, image.clone())) {
            window.drop_image(previous).ok();
        }
        image
    }

    fn placement(&self, panel: Size<Pixels>, focus_at: Point<Pixels>) -> Bounds<Pixels> {
        let (panel_w, panel_h) = (f32::from(panel.width), f32::from(panel.height));
        let (target_x, target_y) = (f32::from(focus_at.x), f32::from(focus_at.y));
        let image_size = self.size();
        let (focus_x, focus_y) = (
            FOCUS_POINT.0 * image_size.width,
            FOCUS_POINT.1 * image_size.height,
        );
        let (rem_x, rem_y) = (image_size.width - focus_x, image_size.height - focus_y);
        let scale = [
            target_x / focus_x,
            (panel_w - target_x) / rem_x,
            target_y / focus_y,
            (panel_h - target_y) / rem_y,
        ]
        .into_iter()
        .fold(0., f32::max);
        Bounds::new(
            point(
                px(target_x - focus_x * scale),
                px(target_y - focus_y * scale),
            ),
            size(px(image_size.width * scale), px(image_size.height * scale)),
        )
    }
}

fn adjust_brightness(mut image: RgbaImage, factor: f32) -> RgbaImage {
    for pixel in image.pixels_mut() {
        for channel in &mut pixel.0[..3] {
            *channel = (f32::from(*channel) * factor).round().clamp(0., 255.) as u8;
        }
    }
    image
}

fn apply_dither(source: &RgbaImage) -> RgbaImage {
    let (width, height) = (
        source.width() / DITHER_CELL_SIZE,
        source.height() / DITHER_CELL_SIZE,
    );
    let mut cells =
        image::imageops::resize(source, width.max(1), height.max(1), FilterType::Triangle);
    let step = 255. / f32::from(DITHER_LEVELS - 1);
    for (x, y, pixel) in cells.enumerate_pixels_mut() {
        let threshold = f32::from(BAYER[(y % 4) as usize][(x % 4) as usize]) / 16. - 0.5;
        for channel in &mut pixel.0[..3] {
            let level = (f32::from(*channel) / step + threshold).round();
            *channel = (level.clamp(0., f32::from(DITHER_LEVELS - 1)) * step).round() as u8;
        }
    }
    image::imageops::resize(&cells, source.width(), source.height(), FilterType::Nearest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chosen_picture_is_copied_in_and_replaces_the_last_one() {
        let home = tempfile::tempdir().expect("a temp folder");
        let folder = home.path().join("wallpaper");
        let first = home.path().join("dunes.png");
        let second = home.path().join("harbor.jpg");
        fs::write(&first, b"first").expect("write the first picture");
        fs::write(&second, b"second").expect("write the second picture");
        let kept = keep(&first, &folder).expect("keep the first picture");
        fs::remove_file(&first).expect("move the original away");
        assert_eq!(fs::read(&kept).expect("the copy reads"), b"first");
        let kept = keep(&second, &folder).expect("keep the second picture");
        assert_eq!(keep(&kept, &folder).expect("re-pick the copy"), kept);
        let left: Vec<_> = fs::read_dir(&folder)
            .expect("list the folder")
            .map(|entry| entry.expect("an entry").file_name())
            .collect();
        assert_eq!(left, ["harbor.jpg"]);
    }

    #[test]
    fn keeping_an_aliased_path_inside_the_folder_does_not_truncate_it() {
        let home = tempfile::tempdir().expect("a temp folder");
        let folder = home.path().join("wallpaper");
        let source = home.path().join("dunes.png");
        fs::write(&source, b"pixels").expect("write source");
        let kept = keep(&source, &folder).expect("keep picture");
        let alias = folder.join("..").join("wallpaper").join("dunes.png");
        assert_ne!(alias, kept);
        assert_eq!(keep(&alias, &folder).expect("re-keep alias"), kept);
        assert_eq!(fs::read(&kept).expect("bytes preserved"), b"pixels");
    }

    #[test]
    fn keeping_a_picture_skips_subdirectories_without_failing() {
        let home = tempfile::tempdir().expect("a temp folder");
        let folder = home.path().join("wallpaper");
        let nested = folder.join("archive");
        fs::create_dir_all(&nested).expect("create subdir");
        let old = folder.join("old.png");
        let next = home.path().join("new.png");
        fs::write(&old, b"old").expect("write old");
        fs::write(&next, b"new").expect("write next");
        let kept = keep(&next, &folder).expect("keep succeeds despite subdir");
        assert_eq!(fs::read(&kept).expect("new bytes"), b"new");
        assert!(!old.exists(), "old file removed");
        assert!(nested.is_dir(), "subdirectory preserved");
    }
    use image::Rgba;

    fn sample_gradient() -> RgbaImage {
        RgbaImage::from_fn(96, 48, |x, y| {
            Rgba([(x * 2) as u8, (y * 5) as u8, 128, 255])
        })
    }

    #[test]
    fn dither_quantizes_every_channel_to_palette_levels() {
        let step = 255. / f32::from(DITHER_LEVELS - 1);
        let allowed: Vec<u8> = (0..DITHER_LEVELS)
            .map(|level| (f32::from(level) * step).round() as u8)
            .collect();
        for pixel in apply_dither(&sample_gradient()).pixels() {
            for channel in &pixel.0[..3] {
                assert!(
                    allowed.contains(channel),
                    "{channel} is not one of {allowed:?}"
                );
            }
        }
    }

    #[test]
    fn dither_cells_have_uniform_color() {
        let dithered = apply_dither(&sample_gradient());
        for (x, y, pixel) in dithered.enumerate_pixels() {
            let corner = dithered.get_pixel(x - x % DITHER_CELL_SIZE, y - y % DITHER_CELL_SIZE);
            assert_eq!(pixel, corner, "pixel ({x}, {y}) differs from its cell");
        }
    }

    #[test]
    fn dither_splits_midtone_across_adjacent_levels() {
        let flat = RgbaImage::from_pixel(48, 48, Rgba([140, 140, 140, 255]));
        let mut shades: Vec<u8> = apply_dither(&flat)
            .pixels()
            .map(|pixel| pixel.0[0])
            .collect();
        shades.sort_unstable();
        shades.dedup();
        let step = 255. / f32::from(DITHER_LEVELS - 1);
        let lower = (140. / step).floor();
        let expected = [lower, lower + 1.].map(|level| (level * step).round() as u8);
        assert_eq!(shades, expected);
    }

    #[test]
    fn brightness_scales_channels_and_clamps_to_white() {
        let gray = RgbaImage::from_pixel(2, 2, Rgba([100, 100, 100, 255]));
        assert_eq!(
            adjust_brightness(gray.clone(), 0.5).get_pixel(0, 0).0,
            [50, 50, 50, 255]
        );
        assert_eq!(
            adjust_brightness(gray.clone(), 1.5).get_pixel(0, 0).0,
            [150, 150, 150, 255]
        );
        assert_eq!(
            adjust_brightness(gray, 3.).get_pixel(0, 0).0,
            [255, 255, 255, 255]
        );
    }

    #[test]
    fn clamped_settings_enforce_slider_bounds() {
        let above_max = WallpaperSettings {
            dither: false,
            brightness: 255,
            blur: 90,
            fade: 100,
            dim: 0,
        };
        assert_eq!(
            above_max.clamped(),
            WallpaperSettings {
                dither: false,
                brightness: 150,
                blur: 20,
                fade: 80,
                dim: 0,
            }
        );
        let below_min = WallpaperSettings {
            dither: true,
            brightness: 0,
            blur: 0,
            fade: 0,
            dim: 0,
        };
        assert_eq!(below_min.clamped().brightness, 50);
        for slider in WallpaperSlider::ALL {
            let range = slider.range();
            assert!(range.min < range.max && range.step > 0);
            assert_eq!(
                slider.value(slider.apply(WallpaperSettings::default(), range.min)),
                range.min
            );
            assert_eq!(
                slider.value(slider.apply(WallpaperSettings::default(), range.max)),
                range.max
            );
        }
    }

    #[test]
    fn brightness_preserves_channel_ratios() {
        let adjusted =
            adjust_brightness(RgbaImage::from_pixel(1, 1, Rgba([200, 100, 50, 255])), 0.6);
        let [r, g, b, _] = adjusted.get_pixel(0, 0).0.map(f32::from);
        assert!((g / r - 0.5).abs() < 0.01 && (b / r - 0.25).abs() < 0.01);
    }

    fn blank_wallpaper(width: u32, height: u32) -> Wallpaper {
        Wallpaper {
            source: RgbaImage::new(width, height),
            cached: None,
        }
    }

    #[test]
    fn placement_aligns_focus_and_covers_panel() {
        let panel = size(px(1166.), px(846.));
        let target = point(px(583.), px(280.));
        let placed = blank_wallpaper(1920, 1080).placement(panel, target);
        let focus = placed.origin
            + point(
                placed.size.width * FOCUS_POINT.0,
                placed.size.height * FOCUS_POINT.1,
            );
        assert!((focus.x - target.x).abs() < px(0.01) && (focus.y - target.y).abs() < px(0.01));
        assert!(placed.origin.x <= px(0.) && placed.origin.y <= px(0.));
        assert!(placed.right() >= panel.width && placed.bottom() >= panel.height);
    }

    #[test]
    fn default_settings_align_to_every_slider_stop() {
        let defaults = WallpaperSettings::default();
        for slider in WallpaperSlider::ALL {
            let value = slider.value(defaults);
            assert!(
                slider.range().contains_stop(value),
                "{} default {value} is off-grid for {:?}",
                slider.label(),
                slider.range()
            );
        }
    }
}
