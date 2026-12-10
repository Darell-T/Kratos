//! The desktop picture behind the window, read once so clear glass can tint only as much as that picture needs for
//! text to read over it.

use std::path::PathBuf;

use gpui::Rgba;

/// Of the picture's pixels, the share brighter than the shade text must read over. Text crosses the bright parts of a
/// picture too, so the shade is near the brightest, not the average; the very brightest few are left to the tint's
/// margin.
const BRIGHT_SHARE: f32 = 0.1;
/// Pixels on a side once the picture is shrunk for reading. Plenty for a brightness spread, and quick to decode.
const SAMPLE: u32 = 64;

/// The bright shade of the desktop picture, or nothing when there is no picture to read.
pub(crate) fn shade() -> Option<Rgba> {
    let picture = image::open(picture_path()?)
        .ok()?
        .thumbnail(SAMPLE, SAMPLE)
        .to_rgb8();
    bright_shade(picture.pixels().map(|pixel| pixel.0))
}

/// The color `BRIGHT_SHARE` of the way down from the brightest of `pixels`.
fn bright_shade(pixels: impl Iterator<Item = [u8; 3]>) -> Option<Rgba> {
    let mut colors: Vec<[u8; 3]> = pixels.collect();
    colors.sort_by(|a, b| luminance(*a).total_cmp(&luminance(*b)));
    let at = ((colors.len() as f32 - 1.) * (1. - BRIGHT_SHARE)).round() as usize;
    let [r, g, b] = *colors.get(at)?;
    Some(Rgba {
        r: f32::from(r) / 255.,
        g: f32::from(g) / 255.,
        b: f32::from(b) / 255.,
        a: 1.,
    })
}

fn luminance([r, g, b]: [u8; 3]) -> f32 {
    0.2126 * f32::from(r) + 0.7152 * f32::from(g) + 0.0722 * f32::from(b)
}

#[cfg(windows)]
fn picture_path() -> Option<PathBuf> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SPI_GETDESKWALLPAPER, SystemParametersInfoW,
    };
    let mut path = [0u16; 260];
    #[allow(unsafe_code, reason = "SystemParametersInfoW has no safe wrapper")]
    // SAFETY: the buffer is MAX_PATH wide characters, the length SPI_GETDESKWALLPAPER writes at most.
    let read = unsafe {
        SystemParametersInfoW(
            SPI_GETDESKWALLPAPER,
            path.len() as u32,
            path.as_mut_ptr().cast(),
            0,
        )
    };
    let length = path.iter().position(|&unit| unit == 0)?;
    (read != 0 && length > 0).then(|| PathBuf::from(String::from_utf16_lossy(&path[..length])))
}

#[cfg(not(windows))]
fn picture_path() -> Option<PathBuf> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_that_is_mostly_dark_with_a_bright_patch_reads_as_bright() {
        let dark = std::iter::repeat_n([20, 20, 30], 80);
        let bright = std::iter::repeat_n([240, 240, 250], 20);
        let shade = bright_shade(dark.chain(bright)).expect("pixels");
        assert!(
            shade.r > 0.9,
            "a fifth of the picture is bright, so text crosses it"
        );
        let shade = bright_shade(std::iter::repeat_n([20, 20, 30], 100)).expect("pixels");
        assert!(shade.r < 0.1);
        assert_eq!(bright_shade(std::iter::empty()), None);
    }
}
