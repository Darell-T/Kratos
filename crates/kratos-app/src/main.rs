//! The Kratos desktop window.

// A release build opened from a shortcut gets no console window beside it.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod access;
mod agent;
mod appearance;
mod assets;
mod attached;
mod cli;
mod code;
mod composer;
mod desktop;
mod dictation;
mod diff;
mod editors;
mod effort;
mod engine;
mod environment;
mod file_icon;
mod frost;
mod git;
mod git_tab;
mod github;
mod home;
mod keys;
mod live;
mod markdown;
mod menu;
mod motion;
mod notice;
mod palette;
mod picker;
mod provider;
mod pull_page;
mod pull_side;
mod pulls;
mod pulls_page;
mod ring;
mod saved;
mod search;
mod session;
mod settings_page;
mod sheet;
mod shell;
mod sidebar;
mod stir;
mod terminal;
mod terminal_panel;
mod theme;
mod themes;
mod thread;
mod threads;
mod title_bar;
mod tree;
mod updates;
mod usage;
mod wallpaper;
mod working;
mod zed;

use std::{
    env,
    ffi::OsString,
    path::{Path, PathBuf},
    sync::Arc,
};

use gpui::{
    App, AppContext, Bounds, TitlebarOptions, WindowBackgroundAppearance, WindowBounds,
    WindowDecorations, WindowOptions, point, px, size,
};

use reqwest_client::ReqwestClient;

use crate::{assets::Assets, shell::Shell, wallpaper::Wallpaper};

fn main() {
    gpui_platform::application()
        .with_assets(Assets)
        // Pictures from the web, such as GitHub profile pictures, load through it.
        .with_http_client(Arc::new(ReqwestClient::new()))
        .run(|cx: &mut App| {
            gpui_base::init(cx);
            keys::bind(cx);
            assets::load_fonts(cx);
            // GPUI keeps running with no windows open; Kratos has one window, so closing it ends the app.
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            let settings = saved::path();
            let saved = settings.as_deref().map(saved::load).unwrap_or_default();
            let screens: Vec<_> = cx.displays().iter().map(|screen| screen.bounds()).collect();
            let window_bounds = saved
                .window
                .and_then(|place| place.on(&screens))
                .unwrap_or_else(|| {
                    WindowBounds::Windowed(Bounds::centered(None, size(px(1440.), px(900.)), cx))
                });
            let options = WindowOptions {
                window_bounds: Some(window_bounds),
                titlebar: Some(TitlebarOptions {
                    title: Some("Kratos".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(14.), px(13.))),
                }),
                window_decorations: Some(WindowDecorations::Client),
                // Frosted glass as Zeron has it on zui: the system blurs what is behind the window, Acrylic on
                // Windows. Mica only takes the desktop's color and blurs nothing, so the glass looked solid.
                window_background: WindowBackgroundAppearance::Blurred,
                window_min_size: Some(size(px(720.), px(480.))),
                ..Default::default()
            };
            let args: Vec<OsString> = env::args_os().skip(1).collect();
            let wallpaper = load_wallpaper(&args, saved.wallpaper.as_deref());
            let project = project(&args);
            cx.open_window(options, |window, cx| {
                cx.new(|cx| Shell::new(wallpaper, project, (saved, settings), window, cx))
            })
            .expect("open the Kratos window");
            cx.activate(true);
        });
}

/// The folder the threads work in, which file paths in a thread are relative to: `--project <path>`, else
/// `KRATOS_PROJECT`, else the folder Kratos was started in.
fn project(args: &[OsString]) -> PathBuf {
    flag(args, "--project")
        .or_else(|| env::var_os("KRATOS_PROJECT"))
        .map(PathBuf::from)
        .or_else(|| env::current_dir().ok())
        .unwrap_or_default()
}

/// The panel's wallpaper, from the picture `--wallpaper <path>` or else `KRATOS_WALLPAPER` names, or else the one picked
/// in Settings last time. A picture that cannot be read leaves the panel plain: the wallpaper never stops the app from
/// opening.
fn load_wallpaper(args: &[OsString], saved: Option<&Path>) -> Option<(Wallpaper, PathBuf)> {
    let path = flag(args, "--wallpaper")
        .or_else(|| env::var_os("KRATOS_WALLPAPER"))
        .map(PathBuf::from)
        .or_else(|| saved.map(Path::to_path_buf))?;
    let picture = wallpaper::load(&path)
        .inspect_err(|error| {
            eprintln!(
                "kratos: no wallpaper, {} could not be read: {error}",
                path.display()
            )
        })
        .ok()?;
    Some((picture, path))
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
