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
    wallpaper::WallpaperSettings,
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
    pub(crate) wallpaper_settings: WallpaperSettings,
    pub(crate) shell: Option<String>,
    pub(crate) layout: Layout,
    pub(crate) theme: ThemeChoice,
    pub(crate) window: Option<WindowPlace>,
    pub(crate) looks: BTreeMap<String, Look>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Look {
    pub(crate) title: Option<String>,
    pub(crate) pinned: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WindowPlace {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    maximized: bool,
}

impl WindowPlace {
    const MIN_VISIBLE_PX: f32 = 120.;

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

    pub(crate) fn on(self, screens: &[Bounds<Pixels>]) -> Option<WindowBounds> {
        let restore = Bounds::new(
            point(px(self.x), px(self.y)),
            size(px(self.width), px(self.height)),
        );
        let visible = screens.iter().any(|screen| {
            let intersection = screen.intersect(&restore).size;
            f32::from(intersection.width) >= Self::MIN_VISIBLE_PX
                && f32::from(intersection.height) >= Self::MIN_VISIBLE_PX
        });
        visible.then_some(if self.maximized {
            WindowBounds::Maximized(restore)
        } else {
            WindowBounds::Windowed(restore)
        })
    }
}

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

pub(crate) fn path() -> Option<PathBuf> {
    engine_home(env::var_os(HOME_VAR), env::home_dir().as_deref()).map(|home| home.join(FILE_NAME))
}

pub(crate) fn load(path: &Path) -> Saved {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Saved::default(),
        Err(error) => {
            eprintln!("kratos: settings not read from {}: {error}", path.display());
            return Saved::default();
        }
    };
    match serde_json::from_str::<SettingsFile>(&text) {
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

pub(crate) fn store(path: &Path, saved: &Saved) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let text =
        serde_json::to_string_pretty(&SettingsFile::from_saved(saved)).map_err(io::Error::other)?;
    let temp_path = path.with_extension("json.next");
    fs::write(&temp_path, text)?;
    fs::rename(temp_path, path)
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct SettingsFile {
    model: Option<ModelName>,
    effort: Option<String>,
    access: Option<String>,
    plan: bool,
    effort_colors: Option<FileColors>,
    agent_colors: BTreeMap<String, String>,
    favorites: Vec<ModelName>,
    wallpaper: Option<PathBuf>,
    wallpaper_look: Option<WallpaperSettings>,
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
    threads: BTreeMap<String, Look>,
}

#[derive(Debug, Serialize, Deserialize)]
struct ModelName {
    subscription: String,
    name: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct FileColors {
    levels: Vec<String>,
    spark: String,
}

impl SettingsFile {
    fn from_saved(saved: &Saved) -> Self {
        let format_hex = |color: u32| format!("#{color:06X}");
        Self {
            model: Some(ModelName::from_model(saved.model)),
            effort: Some(saved.effort.name().to_owned()),
            access: Some(saved.access.name().to_owned()),
            plan: saved.plan,
            effort_colors: Some(FileColors {
                levels: saved.colors.levels.map(format_hex).to_vec(),
                spark: format_hex(saved.colors.spark),
            }),
            agent_colors: Provider::ALL
                .iter()
                .map(|provider| {
                    let color = saved.agent_colors.get(*provider);
                    (provider.name().to_owned(), format_hex(color))
                })
                .collect(),
            favorites: saved
                .favorites
                .iter()
                .copied()
                .map(ModelName::from_model)
                .collect(),
            wallpaper: saved.wallpaper.clone(),
            wallpaper_look: Some(saved.wallpaper_settings),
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
            threads: saved.looks.clone(),
        }
    }

    fn into_saved(self) -> Saved {
        let default_layout = Layout::default();
        let theme = parse_theme_choice(
            self.theme_mode.as_deref(),
            self.light_theme,
            self.dark_theme,
            self.window_glass.as_deref(),
        );
        let model = self.model.and_then(ModelName::resolve).unwrap_or_default();
        let effort = self
            .effort
            .and_then(|name| find_by_name(&Effort::ALL, &name, Effort::name))
            .unwrap_or_default();
        Saved {
            model,
            effort: effort.within(model),
            access: self
                .access
                .map(|name| {
                    if name == "Yolo" {
                        Access::Full.name().to_owned()
                    } else {
                        name
                    }
                })
                .and_then(|name| find_by_name(&Access::ALL, &name, Access::name))
                .unwrap_or_default(),
            plan: self.plan,
            colors: self
                .effort_colors
                .and_then(FileColors::parse)
                .unwrap_or_default(),
            agent_colors: parse_agent_colors(&self.agent_colors),
            favorites: self
                .favorites
                .into_iter()
                .filter_map(ModelName::resolve)
                .collect(),
            wallpaper: self.wallpaper,
            wallpaper_settings: self
                .wallpaper_look
                .map(WallpaperSettings::clamped)
                .unwrap_or_default(),
            shell: self.shell,
            layout: Layout {
                sidebar_open: self.sidebar_open.unwrap_or(default_layout.sidebar_open),
                card_width: self.card_width.unwrap_or(default_layout.card_width),
                column_width: self.column_width.unwrap_or(default_layout.column_width),
                terminal_width: self.terminal_width.unwrap_or(default_layout.terminal_width),
                terminal_height: self
                    .terminal_height
                    .unwrap_or(default_layout.terminal_height),
            },
            theme,
            window: self.window,
            looks: self.threads,
        }
    }
}

fn parse_theme_choice(
    mode: Option<&str>,
    light: Option<String>,
    dark: Option<String>,
    glass: Option<&str>,
) -> ThemeChoice {
    let default = ThemeChoice::default();
    ThemeChoice {
        mode: mode
            .and_then(|name| find_by_name(&Mode::ALL, name, Mode::name))
            .unwrap_or(default.mode),
        light: light.map_or(default.light, Into::into),
        dark: dark.map_or(default.dark, Into::into),
        glass: glass
            .and_then(|name| find_by_name(&Glass::ALL, name, Glass::name))
            .unwrap_or(default.glass),
    }
}

impl ModelName {
    fn from_model(model: Model) -> Self {
        Self {
            subscription: model.subscription.name().to_owned(),
            name: model.name.to_owned(),
        }
    }

    fn resolve(self) -> Option<Model> {
        let subscription = find_by_name(&Provider::ALL, &self.subscription, Provider::name)?;
        subscription
            .models()
            .iter()
            .find(|model| model.name == self.name)
            .copied()
    }
}

impl FileColors {
    fn parse(self) -> Option<Colors> {
        let parse_list = |list: &[String]| -> Option<Vec<u32>> {
            list.iter().map(|text| effort::parse_hex(text)).collect()
        };
        Some(Colors {
            levels: parse_list(&self.levels)?.try_into().ok()?,
            spark: effort::parse_hex(&self.spark)?,
        })
    }
}

fn parse_agent_colors(entries: &BTreeMap<String, String>) -> AgentColors {
    let mut colors = AgentColors::default();
    for provider in Provider::ALL {
        if let Some(color) = entries
            .get(provider.name())
            .and_then(|text| effort::parse_hex(text))
        {
            colors.set(provider, color);
        }
    }
    colors
}

fn find_by_name<T: Copy>(items: &[T], name: &str, label_of: fn(T) -> &'static str) -> Option<T> {
    items.iter().copied().find(|item| label_of(*item) == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_saved() -> Saved {
        let mut colors = Colors::default();
        colors.levels[2] = 0x123456;
        let mut agent_colors = AgentColors::default();
        agent_colors.set(Provider::GrokBuild, 0x123ABC);
        Saved {
            model: Provider::OpenAi.models()[2],
            effort: Effort::Ultra,
            access: Access::Full,
            plan: true,
            colors,
            agent_colors,
            favorites: vec![
                Provider::Claude.models()[1],
                Provider::GrokBuild.models()[0],
            ],
            wallpaper: Some(PathBuf::from("pictures/wall.jpg")),
            wallpaper_settings: WallpaperSettings {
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
            looks: BTreeMap::from([(
                "thread-1".to_owned(),
                Look {
                    title: Some("Renamed".to_owned()),
                    pinned: true,
                },
            )]),
        }
    }

    #[test]
    fn store_and_load_round_trip() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("nested").join(FILE_NAME);
        store(&path, &sample_saved()).unwrap();
        assert_eq!(load(&path), sample_saved());
        store(&path, &Saved::default()).unwrap();
        assert_eq!(load(&path), Saved::default());
        assert!(!path.with_extension("json.next").exists());
    }

    #[test]
    fn missing_or_malformed_file_returns_defaults() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join(FILE_NAME);
        assert_eq!(load(&path), Saved::default());
        fs::write(&path, "{ not json").unwrap();
        assert_eq!(load(&path), Saved::default());
    }

    #[test]
    fn unknown_names_fall_back_per_field() {
        let file: SettingsFile = serde_json::from_str(
            r##"{
                "model": { "subscription": "Grok Build", "name": "Grok 9" },
                "effort": "Ultrathink",
                "access": "Yolo",
                "effortColors": { "levels": ["#000000"], "lobes": [], "spark": "#FFFFFF" },
                "agentColors": { "Claude": "orange", "Grok Build": "#00ff00", "Cursor": "#123456" },
                "favorites": [{ "subscription": "Claude", "name": "Opus 5.5" }, { "subscription": "Gone", "name": "X" }],
                "cardWidth": 300
            }"##,
        )
        .unwrap();
        let saved = file.into_saved();
        assert_eq!(saved.model, Model::default());
        assert_eq!(saved.effort, Effort::Ultrathink);
        assert_eq!(saved.access, Access::Full);
        assert_eq!(saved.colors, Colors::default());
        assert_eq!(
            saved.agent_colors.get(Provider::Claude),
            Provider::Claude.color()
        );
        assert_eq!(saved.agent_colors.get(Provider::GrokBuild), 0x00FF00);
        assert_eq!(
            saved.agent_colors.get(Provider::OpenAi),
            Provider::OpenAi.color()
        );
        assert_eq!(saved.favorites, [Provider::Claude.models()[0]]);
        assert_eq!(saved.layout.card_width, 300.);
        assert_eq!(saved.layout.terminal_height, terminal_panel::HEIGHT);
        assert_eq!(saved.wallpaper_settings, WallpaperSettings::default());
    }

    #[test]
    fn partial_wallpaper_look_keeps_defaults_and_clamps_out_of_range_values() {
        let file: SettingsFile =
            serde_json::from_str(r#"{ "wallpaperLook": { "blur": 99, "brightness": 10 } }"#)
                .unwrap();
        let saved = file.into_saved();
        assert_eq!(
            saved.wallpaper_settings,
            WallpaperSettings {
                dither: true,
                brightness: 50,
                blur: 20,
                fade: 48,
                dim: 32,
            }
        );
    }

    #[test]
    fn window_restores_only_when_visible_on_an_active_screen() {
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
        assert_eq!(place(-1500., false).on(&[screen]), None);
        assert_eq!(place(1850., false).on(&[screen]), None);
        assert_eq!(
            WindowPlace::of(WindowBounds::Maximized(restore)),
            place(-1500., true)
        );
    }

    #[test]
    fn ultra_effort_on_unsupported_model_falls_back_to_highest_offered() {
        let file: SettingsFile = serde_json::from_str(
            r#"{ "model": { "subscription": "Grok Build", "name": "Grok 4.7" }, "effort": "Ultracode" }"#,
        )
        .unwrap();
        assert_eq!(file.into_saved().effort, Effort::ExtraHigh);
    }
}
