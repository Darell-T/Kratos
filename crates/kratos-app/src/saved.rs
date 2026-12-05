//! What Kratos remembers between launches: what a new thread starts with, the effort meter's colors, the favorite
//! models, the wallpaper, the terminal's default shell, and the window's place and layout. It lives in `app-settings.json` in
//! Kratos's data folder, the engine's `KRATOS_HOME` (`.kratos` in the user's home folder unless set).
//!
//! The file names things by name ("Opus 5.5", "Extra high", "#61AFEF") so a person can read and edit it. A value
//! Kratos no longer knows, or a file it cannot read, falls back to the default rather than stopping the window.

use std::{
    collections::BTreeMap,
    env, fs, io,
    path::{Path, PathBuf},
};

use gpui::{Bounds, Pixels, WindowBounds, point, px, size};
use kratos_protocol::{HOME_VAR, engine_home};
use serde::{Deserialize, Serialize};

use crate::{
    access::Access,
    effort::{self, Colors, Effort},
    provider::{AgentColors, Model, Provider},
    session, sheet, terminal_panel,
    theme::Glass,
    themes::{Mode, ThemeChoice},
    wallpaper::Look,
};

const FILE_NAME: &str = "app-settings.json";

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Saved {
    pub(crate) model: Model,
    pub(crate) effort: Effort,
    pub(crate) access: Access,
    pub(crate) plan: bool,
    pub(crate) colors: Colors,
    pub(crate) agent_colors: AgentColors,
    pub(crate) favorites: Vec<Model>,
    pub(crate) wallpaper: Option<PathBuf>,
    pub(crate) wallpaper_look: Look,
    /// The default shell's name, since which shells exist differs from one machine to the next.
    pub(crate) shell: Option<String>,
    pub(crate) layout: Layout,
    pub(crate) theme: ThemeChoice,
    pub(crate) window: Option<WindowPlace>,
}

/// Where the window was on the screen and how big, in points, and whether it was maximized. A maximized window keeps
/// the size it goes back to.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WindowPlace {
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) width: f32,
    pub(crate) height: f32,
    pub(crate) maximized: bool,
}

impl WindowPlace {
    /// How much of the window must show on some screen to open it where it was, in points each way.
    const SHOWING: f32 = 120.;

    pub(crate) fn of(bounds: WindowBounds) -> Self {
        let (restore, maximized) = match bounds {
            WindowBounds::Windowed(restore) => (restore, false),
            WindowBounds::Maximized(restore) | WindowBounds::Fullscreen(restore) => (restore, true),
        };
        Self {
            x: restore.origin.x.into(),
            y: restore.origin.y.into(),
            width: restore.size.width.into(),
            height: restore.size.height.into(),
            maximized,
        }
    }

    /// The window opened where it was, unless no screen in `screens` would show enough of it, as when the screen it
    /// was on has been unplugged.
    pub(crate) fn on(self, screens: &[Bounds<Pixels>]) -> Option<WindowBounds> {
        let restore = Bounds::new(
            point(px(self.x), px(self.y)),
            size(px(self.width), px(self.height)),
        );
        let shown = screens.iter().any(|screen| {
            let seen = screen.intersect(&restore).size;
            f32::from(seen.width) >= Self::SHOWING && f32::from(seen.height) >= Self::SHOWING
        });
        shown.then_some(if self.maximized {
            WindowBounds::Maximized(restore)
        } else {
            WindowBounds::Windowed(restore)
        })
    }
}

/// The window's panes as the user last left them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Layout {
    pub(crate) sidebar_open: bool,
    pub(crate) card_width: f32,
    pub(crate) column_width: f32,
    pub(crate) terminal_width: f32,
    pub(crate) terminal_height: f32,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            sidebar_open: true,
            card_width: session::WIDTH,
            column_width: sheet::WIDTH,
            terminal_width: terminal_panel::WIDTH,
            terminal_height: terminal_panel::HEIGHT,
        }
    }
}

/// Where the settings file is, or `None` when there is no home folder to put it in.
pub(crate) fn path() -> Option<PathBuf> {
    engine_home(env::var_os(HOME_VAR), env::home_dir().as_deref()).map(|home| home.join(FILE_NAME))
}

/// The settings in the file at `path`. A missing file is a first launch; a broken one is reported and set aside.
pub(crate) fn load(path: &Path) -> Saved {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Saved::default(),
        Err(error) => {
            eprintln!("kratos: settings not read from {}: {error}", path.display());
            return Saved::default();
        }
    };
    match serde_json::from_str::<File>(&text) {
        Ok(file) => file.into_saved(),
        Err(error) => {
            eprintln!(
                "kratos: settings in {} not understood: {error}",
                path.display()
            );
            Saved::default()
        }
    }
}

/// Writes `saved` to `path` whole: to a file beside it first, then into place, so a crash mid-write never leaves half
/// a file.
pub(crate) fn store(path: &Path, saved: &Saved) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let text = serde_json::to_string_pretty(&File::from_saved(saved)).map_err(io::Error::other)?;
    let next = path.with_extension("json.next");
    fs::write(&next, text)?;
    fs::rename(next, path)
}

/// The file as written. Every field is optional, so a file from an older Kratos still reads.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct File {
    model: Option<ModelName>,
    effort: Option<String>,
    access: Option<String>,
    plan: bool,
    effort_colors: Option<FileColors>,
    /// Each company's agent color as hex, by the company's name.
    agent_colors: BTreeMap<String, String>,
    favorites: Vec<ModelName>,
    wallpaper: Option<PathBuf>,
    wallpaper_look: Option<Look>,
    shell: Option<String>,
    sidebar_open: Option<bool>,
    card_width: Option<f32>,
    column_width: Option<f32>,
    terminal_width: Option<f32>,
    terminal_height: Option<f32>,
    theme_mode: Option<String>,
    light_theme: Option<String>,
    dark_theme: Option<String>,
    window_glass: Option<String>,
    window: Option<WindowPlace>,
}

#[derive(Debug, Serialize, Deserialize)]
struct ModelName {
    subscription: String,
    name: String,
}

/// The meter's colors as hex, the levels from Low and the lobes from Frontal.
#[derive(Debug, Serialize, Deserialize)]
struct FileColors {
    levels: Vec<String>,
    lobes: Vec<String>,
    spark: String,
}

impl File {
    fn from_saved(saved: &Saved) -> Self {
        let hex = |color: u32| format!("#{color:06X}");
        Self {
            model: Some(ModelName::of(saved.model)),
            effort: Some(saved.effort.name().to_owned()),
            access: Some(saved.access.name().to_owned()),
            plan: saved.plan,
            effort_colors: Some(FileColors {
                levels: saved.colors.levels.map(hex).to_vec(),
                lobes: saved.colors.lobes.map(hex).to_vec(),
                spark: hex(saved.colors.spark),
            }),
            agent_colors: Provider::ALL
                .iter()
                .map(|provider| {
                    let color = saved.agent_colors.get(*provider);
                    (provider.name().to_owned(), hex(color))
                })
                .collect(),
            favorites: saved.favorites.iter().copied().map(ModelName::of).collect(),
            wallpaper: saved.wallpaper.clone(),
            wallpaper_look: Some(saved.wallpaper_look),
            shell: saved.shell.clone(),
            sidebar_open: Some(saved.layout.sidebar_open),
            card_width: Some(saved.layout.card_width),
            column_width: Some(saved.layout.column_width),
            terminal_width: Some(saved.layout.terminal_width),
            terminal_height: Some(saved.layout.terminal_height),
            theme_mode: Some(saved.theme.mode.name().to_owned()),
            light_theme: Some(saved.theme.light.to_string()),
            dark_theme: Some(saved.theme.dark.to_string()),
            window_glass: Some(saved.theme.glass.name().to_owned()),
            window: saved.window,
        }
    }

    fn into_saved(self) -> Saved {
        let layout = Layout::default();
        let theme = self.theme_choice();
        let model = self.model.and_then(|name| name.find()).unwrap_or_default();
        let effort = self
            .effort
            .and_then(|name| named(&Effort::ALL, &name, Effort::name))
            .unwrap_or_default();
        Saved {
            model,
            effort: effort.within(model),
            access: self
                .access
                .and_then(|name| named(&Access::ALL, &name, Access::name))
                .unwrap_or_default(),
            plan: self.plan,
            colors: self
                .effort_colors
                .and_then(FileColors::parse)
                .unwrap_or_default(),
            agent_colors: agent_colors(&self.agent_colors),
            favorites: self
                .favorites
                .into_iter()
                .filter_map(ModelName::find)
                .collect(),
            wallpaper: self.wallpaper,
            wallpaper_look: self.wallpaper_look.map(Look::clamped).unwrap_or_default(),
            shell: self.shell,
            layout: Layout {
                sidebar_open: self.sidebar_open.unwrap_or(layout.sidebar_open),
                card_width: self.card_width.unwrap_or(layout.card_width),
                column_width: self.column_width.unwrap_or(layout.column_width),
                terminal_width: self.terminal_width.unwrap_or(layout.terminal_width),
                terminal_height: self.terminal_height.unwrap_or(layout.terminal_height),
            },
            theme,
            window: self.window,
        }
    }
}

impl File {
    fn theme_choice(&self) -> ThemeChoice {
        let default = ThemeChoice::default();
        ThemeChoice {
            mode: self
                .theme_mode
                .as_deref()
                .and_then(|name| named(&Mode::ALL, name, Mode::name))
                .unwrap_or(default.mode),
            light: self.light_theme.clone().map_or(default.light, Into::into),
            dark: self.dark_theme.clone().map_or(default.dark, Into::into),
            glass: self
                .window_glass
                .as_deref()
                .and_then(|name| named(&Glass::ALL, name, Glass::name))
                .unwrap_or(default.glass),
        }
    }
}

impl ModelName {
    fn of(model: Model) -> Self {
        Self {
            subscription: model.subscription.name().to_owned(),
            name: model.name.to_owned(),
        }
    }

    /// The model this names, if its subscription still offers it.
    fn find(self) -> Option<Model> {
        let subscription = named(&Provider::ALL, &self.subscription, Provider::name)?;
        subscription
            .models()
            .iter()
            .find(|model| model.name == self.name)
            .copied()
    }
}

impl FileColors {
    /// The colors, if every one of them is there and is a hex color.
    fn parse(self) -> Option<Colors> {
        let all = |list: &[String]| -> Option<Vec<u32>> {
            list.iter().map(|text| effort::parse_hex(text)).collect()
        };
        Some(Colors {
            levels: all(&self.levels)?.try_into().ok()?,
            lobes: all(&self.lobes)?.try_into().ok()?,
            spark: effort::parse_hex(&self.spark)?,
        })
    }
}

/// The agent colors the file names, each company falling back to its own color when the file has none or a color
/// that isn't hex.
fn agent_colors(named: &BTreeMap<String, String>) -> AgentColors {
    let mut colors = AgentColors::default();
    for provider in Provider::ALL {
        if let Some(color) = named
            .get(provider.name())
            .and_then(|text| effort::parse_hex(text))
        {
            colors.set(provider, color);
        }
    }
    colors
}

/// The one of `all` called `name`.
fn named<T: Copy>(all: &[T], name: &str, name_of: fn(T) -> &'static str) -> Option<T> {
    all.iter().copied().find(|each| name_of(*each) == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn changed() -> Saved {
        let mut colors = Colors::default();
        colors.lobes[2] = 0x123456;
        let mut agent_colors = AgentColors::default();
        agent_colors.set(Provider::Grok, 0x123ABC);
        Saved {
            model: Provider::OpenAi.models()[1],
            effort: Effort::Ultracode,
            access: Access::Yolo,
            plan: true,
            colors,
            agent_colors,
            favorites: vec![Provider::Cursor.models()[1], Provider::Grok.models()[0]],
            wallpaper: Some(PathBuf::from("pictures/wall.jpg")),
            wallpaper_look: Look {
                dither: false,
                brightness: 80,
                blur: 6,
                fade: 64,
                dim: 16,
            },
            shell: Some("PowerShell".to_owned()),
            layout: Layout {
                sidebar_open: false,
                card_width: 333.,
                column_width: 777.,
                terminal_width: 444.,
                terminal_height: 222.,
            },
            theme: ThemeChoice {
                mode: Mode::System,
                light: "GitHub Light".into(),
                dark: "Tokyo Night".into(),
                glass: Glass::Solid,
            },
            window: Some(WindowPlace {
                x: 40.,
                y: 30.,
                width: 1200.,
                height: 800.,
                maximized: true,
            }),
        }
    }

    #[test]
    fn what_is_stored_comes_back_the_same() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("nested").join(FILE_NAME);
        store(&path, &changed()).unwrap();
        assert_eq!(load(&path), changed());
        store(&path, &Saved::default()).unwrap();
        assert_eq!(
            load(&path),
            Saved::default(),
            "a second save replaces the first"
        );
        assert!(!path.with_extension("json.next").exists());
    }

    #[test]
    fn a_missing_or_broken_file_gives_the_defaults() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join(FILE_NAME);
        assert_eq!(load(&path), Saved::default());
        fs::write(&path, "{ not json").unwrap();
        assert_eq!(load(&path), Saved::default());
    }

    #[test]
    fn unknown_names_fall_back_one_field_at_a_time() {
        let file: File = serde_json::from_str(
            r##"{
                "model": { "subscription": "Grok", "name": "Grok 9" },
                "effort": "Ultrathink",
                "access": "Yolo",
                "effortColors": { "levels": ["#000000"], "lobes": [], "spark": "#FFFFFF" },
                "agentColors": { "Claude": "orange", "Grok": "#00ff00", "Gone": "#123456" },
                "favorites": [{ "subscription": "Claude", "name": "Opus 5.5" }, { "subscription": "Gone", "name": "X" }],
                "cardWidth": 300
            }"##,
        )
        .unwrap();
        let saved = file.into_saved();
        assert_eq!(saved.model, Model::default(), "a model no longer offered");
        assert_eq!(
            saved.effort,
            Effort::Ultrathink,
            "the default model offers it"
        );
        assert_eq!(saved.access, Access::Yolo);
        assert_eq!(saved.colors, Colors::default(), "too few colors");
        assert_eq!(
            saved.agent_colors.get(Provider::Claude),
            Provider::Claude.color(),
            "a color that isn't hex"
        );
        assert_eq!(saved.agent_colors.get(Provider::Grok), 0x00FF00);
        assert_eq!(
            saved.agent_colors.get(Provider::Cursor),
            Provider::Cursor.color(),
            "a company the file leaves out"
        );
        assert_eq!(saved.favorites, [Provider::Claude.models()[0]]);
        assert_eq!(saved.layout.card_width, 300.);
        assert_eq!(saved.layout.terminal_height, terminal_panel::HEIGHT);
    }

    #[test]
    fn the_window_opens_where_it_was_only_if_a_screen_still_shows_it() {
        let screen = Bounds::new(point(px(0.), px(0.)), size(px(1920.), px(1080.)));
        let left = Bounds::new(point(px(-1920.), px(0.)), size(px(1920.), px(1080.)));
        let place = |x: f32, maximized| WindowPlace {
            x,
            y: 100.,
            width: 1000.,
            height: 700.,
            maximized,
        };
        let restore = Bounds::new(point(px(-1500.), px(100.)), size(px(1000.), px(700.)));
        assert_eq!(
            place(-1500., false).on(&[screen, left]),
            Some(WindowBounds::Windowed(restore))
        );
        assert_eq!(
            place(-1500., true).on(&[screen, left]),
            Some(WindowBounds::Maximized(restore))
        );
        assert_eq!(
            place(-1500., false).on(&[screen]),
            None,
            "its screen is gone"
        );
        assert_eq!(
            place(1850., false).on(&[screen]),
            None,
            "only a sliver would show"
        );
        assert_eq!(
            WindowPlace::of(WindowBounds::Maximized(restore)),
            place(-1500., true)
        );
    }

    #[test]
    fn an_ultra_effort_on_a_model_without_it_comes_back_as_max() {
        let file: File = serde_json::from_str(
            r#"{ "model": { "subscription": "Grok", "name": "Grok 5" }, "effort": "Ultracode" }"#,
        )
        .unwrap();
        assert_eq!(file.into_saved().effort, Effort::Max);
    }
}
