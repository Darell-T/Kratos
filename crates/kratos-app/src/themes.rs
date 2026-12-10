//! The themes the user can pick from: Kratos's own, a few popular ones, and every theme installed for VS Code (and the
//! editors built on it) or for Zed. Only the theme files are read; nothing from those editors runs.

use std::{
    env, fs,
    path::{Path, PathBuf},
};

use gpui::{Rgba, SharedString};
use serde_json::{Map, Value};

use crate::{
    theme::{Appearance, Glass, Palette, hex},
    zed,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Source {
    Kratos,
    Popular,
    VsCode,
    Zed,
}

impl Source {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Kratos => "Kratos",
            Self::Popular => "Popular",
            Self::VsCode => "From VS Code",
            Self::Zed => "From Zed",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Theme {
    pub(crate) name: SharedString,
    pub(crate) source: Source,
    pub(crate) palette: Palette,
}

/// Whether the window follows the system's light or dark setting or keeps one of them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Mode {
    System,
    Light,
    #[default]
    Dark,
}

impl Mode {
    pub(crate) const ALL: [Self; 3] = [Self::System, Self::Light, Self::Dark];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }
}

/// The user's theme for each appearance, which appearance is in use, and whether the window is see-through.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ThemeChoice {
    pub(crate) mode: Mode,
    pub(crate) light: SharedString,
    pub(crate) dark: SharedString,
    pub(crate) glass: Glass,
}

impl Default for ThemeChoice {
    fn default() -> Self {
        Self {
            mode: Mode::default(),
            light: KRATOS_LIGHT.into(),
            dark: KRATOS_DARK.into(),
            glass: Glass::default(),
        }
    }
}

impl ThemeChoice {
    pub(crate) fn appearance(&self, system: Appearance) -> Appearance {
        match self.mode {
            Mode::System => system,
            Mode::Light => Appearance::Light,
            Mode::Dark => Appearance::Dark,
        }
    }

    pub(crate) fn name(&self, appearance: Appearance) -> &SharedString {
        match appearance {
            Appearance::Light => &self.light,
            Appearance::Dark => &self.dark,
        }
    }

    /// Makes `theme` the one for its appearance.
    pub(crate) fn choose(&mut self, theme: &Theme) {
        match theme.palette.appearance {
            Appearance::Light => self.light = theme.name.clone(),
            Appearance::Dark => self.dark = theme.name.clone(),
        }
    }
}

const KRATOS_DARK: &str = "Kratos Dark";
const KRATOS_LIGHT: &str = "Kratos Light";

/// Every theme, Kratos's first, then the popular ones, then the installed ones by editor, each group by name. An
/// installed theme replaces a popular one of the same name.
pub(crate) fn all() -> Vec<Theme> {
    let mut themes = built_in();
    for theme in vs_code().into_iter().chain(zed_themes()) {
        match themes.iter_mut().find(|known| known.name == theme.name) {
            Some(known) if known.source == Source::Popular => *known = theme,
            Some(_) => {}
            None => themes.push(theme),
        }
    }
    themes.sort_by_cached_key(|theme| (theme.source, theme.name.to_lowercase()));
    themes
}

/// The theme called `name` for `appearance`, or Kratos's own when it is gone or is for the other appearance.
pub(crate) fn find<'a>(themes: &'a [Theme], name: &str, appearance: Appearance) -> &'a Theme {
    let fallback = match appearance {
        Appearance::Light => KRATOS_LIGHT,
        Appearance::Dark => KRATOS_DARK,
    };
    let of = |wanted: &str| {
        themes
            .iter()
            .find(|theme| theme.name == wanted && theme.palette.appearance == appearance)
    };
    of(name).or_else(|| of(fallback)).unwrap_or(&themes[0])
}

fn built_in() -> Vec<Theme> {
    let popular = |name: &'static str, appearance, colors: [u32; 4]| Theme {
        name: name.into(),
        source: Source::Popular,
        palette: Palette::new(
            appearance,
            hex(colors[0]),
            hex(colors[1]),
            hex(colors[2]),
            hex(colors[3]),
        ),
    };
    use Appearance::{Dark, Light};
    vec![
        Theme {
            name: KRATOS_DARK.into(),
            source: Source::Kratos,
            palette: Palette::KRATOS_DARK,
        },
        Theme {
            name: KRATOS_LIGHT.into(),
            source: Source::Kratos,
            palette: Palette::KRATOS_LIGHT,
        },
        popular(
            "One Dark Pro",
            Dark,
            [0x282C34, 0x21252B, 0xABB2BF, 0x61AFEF],
        ),
        popular(
            "Tokyo Night",
            Dark,
            [0x1A1B26, 0x16161E, 0xA9B1D6, 0x7AA2F7],
        ),
        popular(
            "Catppuccin Mocha",
            Dark,
            [0x1E1E2E, 0x181825, 0xCDD6F4, 0xCBA6F7],
        ),
        popular(
            "GitHub Dark",
            Dark,
            [0x0D1117, 0x010409, 0xE6EDF3, 0x2F81F7],
        ),
        popular("Dracula", Dark, [0x282A36, 0x21222C, 0xF8F8F2, 0xBD93F9]),
        popular("Nord", Dark, [0x2E3440, 0x3B4252, 0xD8DEE9, 0x88C0D0]),
        popular(
            "GitHub Light",
            Light,
            [0xFFFFFF, 0xF6F8FA, 0x1F2328, 0x0969DA],
        ),
        popular(
            "Catppuccin Latte",
            Light,
            [0xEFF1F5, 0xE6E9EF, 0x4C4F69, 0x8839EF],
        ),
        popular("One Light", Light, [0xFAFAFA, 0xF0F0F0, 0x383A42, 0x4078F2]),
        popular(
            "Solarized Light",
            Light,
            [0xFDF6E3, 0xEEE8D5, 0x586E75, 0x268BD2],
        ),
    ]
}

/// The extension folders of VS Code and the editors built on it.
fn vs_code_extension_folders() -> Vec<PathBuf> {
    let Some(home) = env::home_dir() else {
        return Vec::new();
    };
    [".vscode", ".vscode-insiders", ".cursor", ".windsurf"]
        .iter()
        .map(|editor| home.join(editor).join("extensions"))
        .collect()
}

fn vs_code() -> Vec<Theme> {
    vs_code_extension_folders()
        .iter()
        .filter_map(|folder| fs::read_dir(folder).ok())
        .flatten()
        .flatten()
        .flat_map(|extension| extension_themes(&extension.path()))
        .collect()
}

/// The themes one VS Code extension lists in its `package.json`.
fn extension_themes(extension: &Path) -> Vec<Theme> {
    let Some(manifest) = fs::read_to_string(extension.join("package.json"))
        .ok()
        .and_then(|text| zed::parse_jsonc(&text))
    else {
        return Vec::new();
    };
    let Some(entries) = manifest
        .get("contributes")
        .and_then(|contributes| contributes.get("themes"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    entries
        .iter()
        .filter_map(|entry| vs_code_theme(extension, entry))
        .collect()
}

fn vs_code_theme(extension: &Path, entry: &Value) -> Option<Theme> {
    let name = ["label", "id"]
        .iter()
        .filter_map(|key| entry.get(*key)?.as_str())
        .find(|name| !name.starts_with('%'))?;
    let appearance = match entry.get("uiTheme").and_then(Value::as_str) {
        Some("vs" | "hc-light") => Appearance::Light,
        _ => Appearance::Dark,
    };
    let colors = vs_code_colors(&extension.join(entry.get("path")?.as_str()?), 0)?;
    let palette = palette_from(
        appearance,
        |keys| keys.iter().find_map(|key| solid(colors.get(*key)?)),
        VS_CODE_KEYS,
    )?;
    Some(Theme {
        name: name.to_owned().into(),
        source: Source::VsCode,
        palette,
    })
}

/// A VS Code theme file's `colors`, with those of the files it includes underneath.
fn vs_code_colors(path: &Path, depth: usize) -> Option<Map<String, Value>> {
    const MOST_INCLUDES: usize = 4;
    let file = zed::parse_jsonc(&fs::read_to_string(path).ok()?)?;
    let mut colors = file
        .get("include")
        .and_then(Value::as_str)
        .filter(|_| depth < MOST_INCLUDES)
        .and_then(|include| vs_code_colors(&path.parent()?.join(include), depth + 1))
        .unwrap_or_default();
    if let Some(own) = file.get("colors").and_then(Value::as_object) {
        colors.extend(own.clone());
    }
    Some(colors)
}

fn zed_themes() -> Vec<Theme> {
    let Some(dirs) = zed::Dirs::find() else {
        return Vec::new();
    };
    zed::theme_files(&dirs)
        .filter_map(|path| zed::parse_jsonc(&fs::read_to_string(path).ok()?))
        .flat_map(|file| {
            file.get("themes")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        })
        .filter_map(|entry| zed_theme(&entry))
        .collect()
}

fn zed_theme(entry: &Value) -> Option<Theme> {
    let appearance = zed::theme_appearance(entry)?;
    let style = entry.get("style")?;
    let palette = palette_from(
        appearance,
        |keys| keys.iter().find_map(|key| solid(style.get(*key)?)),
        ZED_KEYS,
    )?;
    Some(Theme {
        name: entry.get("name")?.as_str()?.to_owned().into(),
        source: Source::Zed,
        palette,
    })
}

/// Where an editor's theme keeps the window's background, a panel, the text and the accent, best key first.
struct Keys {
    background: &'static [&'static str],
    panel: &'static [&'static str],
    text: &'static [&'static str],
    accent: &'static [&'static str],
}

const VS_CODE_KEYS: Keys = Keys {
    background: &["editor.background"],
    panel: &["sideBar.background", "editor.background"],
    text: &["foreground", "editor.foreground", "sideBar.foreground"],
    accent: &[
        "focusBorder",
        "button.background",
        "textLink.foreground",
        "activityBarBadge.background",
    ],
};

const ZED_KEYS: Keys = Keys {
    background: &["background", "editor.background"],
    panel: &["panel.background", "surface.background", "background"],
    text: &["text", "editor.foreground"],
    accent: &["text.accent", "border.focused", "icon.accent"],
};

fn palette_from(
    appearance: Appearance,
    lookup: impl Fn(&[&str]) -> Option<Rgba>,
    keys: Keys,
) -> Option<Palette> {
    let background = lookup(keys.background)?;
    let text = lookup(keys.text)?;
    Some(Palette::new(
        appearance,
        background,
        lookup(keys.panel).unwrap_or(background),
        text,
        lookup(keys.accent).unwrap_or(text),
    ))
}

/// A theme color that is mostly opaque. A faint one, such as a 10% white border, would not stand for the theme's own.
fn solid(value: &Value) -> Option<Rgba> {
    const LEAST_ALPHA: f32 = 0.5;
    let color = zed::rgba(value)?;
    (color.a >= LEAST_ALPHA).then_some(color)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().expect("has a folder")).expect("folder made");
        fs::write(path, text).expect("written");
    }

    #[test]
    fn a_vs_code_theme_takes_its_colors_through_its_includes() {
        let folder = tempfile::tempdir().expect("temp folder");
        let extension = folder.path().join("night.theme-1.0.0");
        write(
            &extension.join("package.json"),
            r#"{ "contributes": { "themes": [
                { "label": "Night", "uiTheme": "vs-dark", "path": "./themes/night.json" },
                { "label": "%localized%", "uiTheme": "vs", "path": "./themes/missing.json" }
            ] } }"#,
        );
        write(
            &extension.join("themes/base.json"),
            r##"{ "colors": { "editor.background": "#101010", "foreground": "#eeeeee" } }"##,
        );
        write(
            &extension.join("themes/night.json"),
            r##"{
                // VS Code themes may hold comments
                "include": "./base.json",
                "colors": { "sideBar.background": "#202020", "focusBorder": "#ffffff1a", "button.background": "#3366ff" },
            }"##,
        );
        let themes = extension_themes(&extension);
        assert_eq!(themes.len(), 1, "the theme without a file is left out");
        let night = &themes[0];
        assert_eq!(night.name, "Night");
        assert_eq!(night.palette.appearance, Appearance::Dark);
        assert_eq!(night.palette.background, hex(0x101010), "from the include");
        assert_eq!(night.palette.panel, hex(0x202020));
        assert_eq!(
            night.palette.accent,
            hex(0x3366FF),
            "the faint focus border is passed over"
        );
    }

    #[test]
    fn a_zed_theme_reads_its_appearance_and_style() {
        let entry = serde_json::json!({
            "name": "Day", "appearance": "light",
            "style": { "background": "#fafafa", "text": "#111111", "text.accent": "#0969da" }
        });
        let theme = zed_theme(&entry).expect("a theme");
        assert_eq!(theme.palette.appearance, Appearance::Light);
        assert_eq!(
            theme.palette.panel,
            hex(0xFAFAFA),
            "no panel color falls back to the background"
        );
        assert_eq!(theme.palette.accent, hex(0x0969DA));
    }

    #[test]
    fn a_missing_or_mismatched_theme_falls_back_to_kratos() {
        let themes = built_in();
        assert_eq!(find(&themes, "Gone", Appearance::Dark).name, KRATOS_DARK);
        assert_eq!(
            find(&themes, "GitHub Light", Appearance::Dark).name,
            KRATOS_DARK,
            "a light theme is never used in dark mode"
        );
        assert_eq!(
            find(&themes, "GitHub Light", Appearance::Light).name,
            "GitHub Light"
        );
    }

    #[test]
    fn system_mode_follows_the_system_and_the_others_do_not() {
        let mut choice = ThemeChoice {
            mode: Mode::System,
            ..ThemeChoice::default()
        };
        assert_eq!(choice.appearance(Appearance::Light), Appearance::Light);
        choice.mode = Mode::Dark;
        assert_eq!(choice.appearance(Appearance::Light), Appearance::Dark);
    }
}
