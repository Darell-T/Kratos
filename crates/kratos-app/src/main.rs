#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![expect(
    clippy::struct_excessive_bools,
    clippy::fn_params_excessive_bools,
    clippy::unreachable,
    reason = "the app's loose bool and Option state gets its own pass into enums; until then only the engine crates are held to these lints"
)]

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
mod orb;
mod palette;
mod picker;
mod provider;
mod pull_page;
mod pull_side;
mod pulls;
mod pulls_page;
mod ring;
mod sample_data;
mod saved;
mod search;
mod session;
mod settings_page;
mod sheet;
mod shell;
mod sidebar;
mod slider;
mod stir;
mod team;
mod terminal;
mod terminal_panel;
mod theme;
mod themes;
mod thread;
mod threads;
mod title_bar;
mod tree;
mod ui;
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

use crate::{assets::Assets, shell::Shell, wallpaper::Chosen};

fn main() {
    gpui_platform::application()
        .with_assets(Assets)
        .with_http_client(Arc::new(ReqwestClient::new()))
        .run(|cx: &mut App| {
            gpui_base::init(cx);
            keys::bind(cx);
            assets::load_fonts(cx);
            cx.set_hover_fade(motion::HOVER);
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            let settings_path = saved::path();
            let saved = settings_path
                .as_deref()
                .map(saved::load)
                .unwrap_or_default();
            let displays: Vec<_> = cx
                .displays()
                .iter()
                .map(|display| display.bounds())
                .collect();
            let window_bounds = saved
                .window
                .and_then(|place| place.on(&displays))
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
                window_background: WindowBackgroundAppearance::Blurred,
                window_min_size: Some(size(px(720.), px(480.))),
                ..Default::default()
            };
            let args: Vec<OsString> = env::args_os().skip(1).collect();
            let wallpaper = load_wallpaper(&args, saved.wallpaper.as_deref());
            let project = project_dir(&args);
            cx.open_window(options, |window, cx| {
                cx.new(|cx| Shell::new(wallpaper, project, (saved, settings_path), window, cx))
            })
            .expect("open the Kratos window");
            cx.activate(true);
        });
}

fn project_dir(args: &[OsString]) -> PathBuf {
    flag_value(args, "--project")
        .or_else(|| env::var_os("KRATOS_PROJECT"))
        .map(PathBuf::from)
        .or_else(|| env::current_dir().ok())
        .unwrap_or_default()
}

fn load_wallpaper(args: &[OsString], saved: Option<&Path>) -> Chosen {
    let path = flag_value(args, "--wallpaper")
        .or_else(|| env::var_os("KRATOS_WALLPAPER"))
        .map(PathBuf::from)
        .or_else(|| saved.map(Path::to_path_buf));
    let image = path.as_deref().and_then(|path| {
        wallpaper::load(path)
            .inspect_err(|error| {
                eprintln!(
                    "kratos: no wallpaper, {} could not be read: {error}",
                    path.display()
                )
            })
            .ok()
    });
    Chosen { path, image }
}

fn flag_value(args: &[OsString], name: &str) -> Option<OsString> {
    let index = args.iter().position(|arg| arg == name)?;
    args.get(index + 1).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    #[test]
    fn flag_value_returns_following_argument() {
        let given = args(&["--other", "x", "--wallpaper", "a.png"]);
        assert_eq!(flag_value(&given, "--wallpaper"), Some("a.png".into()));
        assert_eq!(flag_value(&given, "--other"), Some("x".into()));
        assert_eq!(flag_value(&args(&["--wallpaper"]), "--wallpaper"), None);
        assert_eq!(flag_value(&args(&[]), "--wallpaper"), None);
    }

    #[test]
    fn a_saved_wallpaper_that_cannot_be_read_stays_chosen() {
        let missing = Path::new("pictures/moved-away.png");
        let chosen = load_wallpaper(&[], Some(missing));
        assert_eq!(chosen.path.as_deref(), Some(missing));
        assert!(chosen.image.is_none());
    }
}
