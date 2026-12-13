use std::{
    collections::BTreeMap,
    env, fs, io,
    path::{Path, PathBuf},
};

use gpui::{Bounds, Pixels, WindowBounds, point, px, size};
use kratos_protocol::{HOME_VAR, engine_home};
use serde::{Deserialize, Deserializer, Serialize, Serializer, ser::SerializeStruct as _};

use crate::{
    access::Access,
    effort::{self, Colors, Effort},
    provider::{AgentColors, Model, Provider},
    session, sheet, terminal_panel,
    theme::Glass,
    themes::{Mode, ThemeChoice},
    threads::ThreadDefaults,
    wallpaper::WallpaperSettings,
};

const FILE_NAME: &str = "app-settings.json";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Saved {
    #[serde(flatten)]
    pub(crate) defaults: ThreadDefaults,
    #[serde(rename = "effortColors", with = "serde_colors")]
    pub(crate) colors: Colors,
    #[serde(with = "serde_agent_colors")]
    pub(crate) agent_colors: AgentColors,
    #[serde(with = "serde_favorites")]
    pub(crate) favorites: Vec<Model>,
    pub(crate) wallpaper: Option<PathBuf>,
    #[serde(
        rename = "wallpaperLook",
        deserialize_with = "deserialize_wallpaper_look"
    )]
    pub(crate) wallpaper_settings: WallpaperSettings,
    pub(crate) shell: Option<String>,
    #[serde(flatten)]
    pub(crate) layout: Layout,
    #[serde(flatten)]
    pub(crate) theme: ThemeChoice,
    pub(crate) window: Option<WindowPlace>,
    #[serde(rename = "threads")]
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

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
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
    match serde_json::from_str::<Saved>(&text) {
        Ok(saved) => saved,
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
    let text = serde_json::to_string_pretty(saved).map_err(io::Error::other)?;
    write_atomic(path, text)
}

pub(crate) fn write_atomic(path: &Path, contents: impl AsRef<[u8]>) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temp_path = path.with_extension("json.next");
    fs::write(&temp_path, contents)?;
    match fs::rename(&temp_path, path) {
        Ok(()) => Ok(()),
        Err(_) if path.exists() => {
            fs::remove_file(path)?;
            fs::rename(&temp_path, path)
        }
        Err(error) => Err(error),
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct ModelRef {
    subscription: String,
    name: String,
}

impl ModelRef {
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

impl Serialize for ThreadDefaults {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut state = serializer.serialize_struct("ThreadDefaults", 4)?;
        state.serialize_field("model", &ModelRef::from_model(self.model))?;
        state.serialize_field("effort", self.effort().name())?;
        state.serialize_field("access", self.access.name())?;
        state.serialize_field("plan", &self.plan)?;
        state.end()
    }
}

impl<'de> Deserialize<'de> for ThreadDefaults {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Default, Deserialize)]
        #[serde(default, rename_all = "camelCase")]
        struct Wire {
            #[serde(deserialize_with = "deserialize_model")]
            model: Model,
            #[serde(deserialize_with = "deserialize_effort")]
            effort: Effort,
            #[serde(deserialize_with = "deserialize_access")]
            access: Access,
            plan: bool,
        }

        let wire = Wire::deserialize(deserializer)?;
        Ok(Self::new(wire.model, wire.effort, wire.access, wire.plan))
    }
}

impl Serialize for ThemeChoice {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut state = serializer.serialize_struct("ThemeChoice", 4)?;
        state.serialize_field("themeMode", self.mode.name())?;
        state.serialize_field("lightTheme", self.light.as_ref())?;
        state.serialize_field("darkTheme", self.dark.as_ref())?;
        state.serialize_field("windowGlass", self.glass.name())?;
        state.end()
    }
}

impl<'de> Deserialize<'de> for ThemeChoice {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(default, rename_all = "camelCase")]
        struct Wire {
            #[serde(deserialize_with = "deserialize_mode")]
            theme_mode: Mode,
            light_theme: String,
            dark_theme: String,
            #[serde(deserialize_with = "deserialize_glass")]
            window_glass: Glass,
        }

        impl Default for Wire {
            fn default() -> Self {
                let theme = ThemeChoice::default();
                Self {
                    theme_mode: theme.mode,
                    light_theme: theme.light.to_string(),
                    dark_theme: theme.dark.to_string(),
                    window_glass: theme.glass,
                }
            }
        }

        let wire = Wire::deserialize(deserializer)?;
        Ok(Self {
            mode: wire.theme_mode,
            light: wire.light_theme.into(),
            dark: wire.dark_theme.into(),
            glass: wire.window_glass,
        })
    }
}

fn deserialize_named<'de, T: Copy + Default, D: Deserializer<'de>>(
    items: &[T],
    label_of: fn(T) -> &'static str,
    deserializer: D,
) -> Result<T, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?
        .and_then(|name| find_by_name(items, &name, label_of))
        .unwrap_or_default())
}

fn deserialize_model<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Model, D::Error> {
    Ok(Option::<ModelRef>::deserialize(deserializer)?
        .and_then(ModelRef::resolve)
        .unwrap_or_default())
}

fn deserialize_effort<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Effort, D::Error> {
    deserialize_named(&Effort::ALL, Effort::name, deserializer)
}

fn deserialize_mode<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Mode, D::Error> {
    deserialize_named(&Mode::ALL, Mode::name, deserializer)
}

fn deserialize_glass<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Glass, D::Error> {
    deserialize_named(&Glass::ALL, Glass::name, deserializer)
}

fn deserialize_access<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Access, D::Error> {
    let mapped = Option::<String>::deserialize(deserializer)?.map(|name| {
        if name == "Yolo" {
            Access::Full.name().to_owned()
        } else {
            name
        }
    });
    Ok(mapped
        .and_then(|name| find_by_name(&Access::ALL, &name, Access::name))
        .unwrap_or_default())
}

fn deserialize_wallpaper_look<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<WallpaperSettings, D::Error> {
    Ok(Option::<WallpaperSettings>::deserialize(deserializer)?
        .map(WallpaperSettings::clamped)
        .unwrap_or_default())
}

fn format_hex(color: u32) -> String {
    format!("#{color:06X}")
}

mod serde_colors {
    use super::*;

    #[derive(Serialize, Deserialize)]
    struct Wire {
        levels: Vec<String>,
        spark: String,
    }

    pub(super) fn serialize<S: Serializer>(
        colors: &Colors,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        Wire {
            levels: colors.levels.map(format_hex).to_vec(),
            spark: format_hex(colors.spark),
        }
        .serialize(serializer)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Colors, D::Error> {
        let Some(wire) = Option::<Wire>::deserialize(deserializer)? else {
            return Ok(Colors::default());
        };
        let levels = wire
            .levels
            .iter()
            .map(|text| effort::parse_hex(text))
            .collect::<Option<Vec<u32>>>()
            .and_then(|list| list.try_into().ok());
        Ok(match (levels, effort::parse_hex(&wire.spark)) {
            (Some(levels), Some(spark)) => Colors { levels, spark },
            _ => Colors::default(),
        })
    }
}

mod serde_agent_colors {
    use super::*;

    pub(super) fn serialize<S: Serializer>(
        colors: &AgentColors,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let map: BTreeMap<&str, String> = Provider::ALL
            .iter()
            .map(|provider| (provider.name(), format_hex(colors.get(*provider))))
            .collect();
        map.serialize(serializer)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<AgentColors, D::Error> {
        let entries =
            Option::<BTreeMap<String, String>>::deserialize(deserializer)?.unwrap_or_default();
        let mut colors = AgentColors::default();
        for provider in Provider::ALL {
            if let Some(color) = entries
                .get(provider.name())
                .and_then(|text| effort::parse_hex(text))
            {
                colors.set(provider, color);
            }
        }
        Ok(colors)
    }
}

mod serde_favorites {
    use super::*;

    pub(super) fn serialize<S: Serializer>(
        favorites: &[Model],
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let refs: Vec<ModelRef> = favorites
            .iter()
            .copied()
            .map(ModelRef::from_model)
            .collect();
        refs.serialize(serializer)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Vec<Model>, D::Error> {
        let refs = Option::<Vec<ModelRef>>::deserialize(deserializer)?.unwrap_or_default();
        Ok(refs.into_iter().filter_map(ModelRef::resolve).collect())
    }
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
            defaults: ThreadDefaults::new(
                Provider::OpenAi.models()[2],
                Effort::Ultra,
                Access::Full,
                true,
            ),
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
        let saved: Saved = serde_json::from_str(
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
        assert_eq!(saved.defaults.model, Model::default());
        assert_eq!(saved.defaults.effort(), Effort::Ultrathink);
        assert_eq!(saved.defaults.access, Access::Full);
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
        let saved: Saved =
            serde_json::from_str(r#"{ "wallpaperLook": { "blur": 99, "brightness": 10 } }"#)
                .unwrap();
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
        let saved: Saved = serde_json::from_str(
            r#"{ "model": { "subscription": "Grok Build", "name": "Grok 4.7" }, "effort": "Ultracode" }"#,
        )
        .unwrap();
        assert_eq!(saved.defaults.effort(), Effort::ExtraHigh);
    }
}
