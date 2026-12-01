//! The Kratos desktop window.

// A release build opened from a shortcut gets no console window beside it.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod assets;
mod composer;
mod context_ring;
mod frost;
mod home;
mod shell;
mod sidebar;
mod theme;
mod thread;
mod title_bar;
mod usage;
mod wallpaper;

use std::{env, ffi::OsString, path::PathBuf};

use gpui::{
    App, AppContext, Bounds, TitlebarOptions, WindowBackgroundAppearance, WindowBounds,
    WindowDecorations, WindowOptions, point, px, size,
};

use crate::{assets::Assets, shell::Shell, wallpaper::Wallpaper};

fn main() {
    gpui_platform::application()
        .with_assets(Assets)
        .run(|cx: &mut App| {
            gpui_base::init(cx);
            assets::load_fonts(cx);
            // GPUI keeps running with no windows open; Kratos has one window, so closing it ends the app.
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1440.), px(900.)),
                    cx,
                ))),
                titlebar: Some(TitlebarOptions {
                    title: Some("Kratos".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(14.), px(13.))),
                }),
                window_decorations: Some(WindowDecorations::Client),
                // The system blurs what is behind the window; the frame's tint shows it as frosted glass.
                window_background: WindowBackgroundAppearance::Blurred,
                window_min_size: Some(size(px(720.), px(480.))),
                ..Default::default()
            };
            let args: Vec<OsString> = env::args_os().skip(1).collect();
            let wallpaper = load_wallpaper(&args);
            cx.open_window(options, |window, cx| {
                cx.new(|cx| Shell::new(wallpaper, window, cx))
            })
            .expect("open the Kratos window");
            cx.activate(true);
        });
}

/// The panel's wallpaper, from the picture `--wallpaper <path>` or else `KRATOS_WALLPAPER` names. A picture that cannot
/// be read leaves the panel plain: the wallpaper never stops the app from opening.
fn load_wallpaper(args: &[OsString]) -> Option<Wallpaper> {
    let path = flag(args, "--wallpaper")
        .or_else(|| env::var_os("KRATOS_WALLPAPER"))
        .map(PathBuf::from)?;
    wallpaper::load(&path)
        .inspect_err(|error| {
            eprintln!(
                "kratos: no wallpaper, {} could not be read: {error}",
                path.display()
            )
        })
        .ok()
}

/// The value after `name` in the arguments, which a shortcut can pass.
fn flag(args: &[OsString], name: &str) -> Option<OsString> {
    let at = args.iter().position(|arg| arg == name)?;
    args.get(at + 1).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    #[test]
    fn a_flag_gives_the_argument_after_it() {
        let given = args(&["--other", "x", "--wallpaper", "a.png"]);
        assert_eq!(flag(&given, "--wallpaper"), Some("a.png".into()));
        assert_eq!(flag(&given, "--other"), Some("x".into()));
        assert_eq!(flag(&args(&["--wallpaper"]), "--wallpaper"), None);
        assert_eq!(flag(&args(&[]), "--wallpaper"), None);
    }
}
