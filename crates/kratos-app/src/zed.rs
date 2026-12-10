//! The user's Zed look for code: the theme and buffer font chosen in Zed's settings, read from Zed's own files so
//! code in Kratos looks the way it does in their editor. Only the files are read; no Zed code is used. Zed's built-in
//! themes live inside Zed itself, so for those, for a Zed theme of the other appearance, and when Zed is not installed,
//! code keeps Kratos's palette.

use std::{
    env, fs,
    path::{Path, PathBuf},
};

use gpui::{Hsla, Rgba};
use serde_json::Value;

use crate::{
    code::{CodeStyle, Paint, Token},
    theme::Appearance,
};

/// The code style for `appearance`: the user's Zed theme for it where one can be found, in their Zed buffer font, and
/// Kratos's own otherwise.
pub(crate) fn code_style(appearance: Appearance) -> CodeStyle {
    let kratos = CodeStyle::kratos(appearance);
    let Some((dirs, settings)) = Dirs::find().and_then(|dirs| {
        let settings = parse_jsonc(&fs::read_to_string(dirs.config.join("settings.json")).ok()?)?;
        Some((dirs, settings))
    }) else {
        return kratos;
    };
    let Some(name) = theme_name(&settings, appearance) else {
        return with_buffer_font(kratos, &settings);
    };
    let theme = theme_files(&dirs)
        .filter_map(|path| parse_jsonc(&fs::read_to_string(path).ok()?))
        .find_map(|file| find_theme(&file, &name, appearance));
    match theme {
        Some(theme) => style_from(kratos, &theme, &settings, &name),
        None => with_buffer_font(kratos, &settings),
    }
}

/// Where Zed keeps its settings and its installed extensions on this system.
pub(crate) struct Dirs {
    config: PathBuf,
    extensions: PathBuf,
}

impl Dirs {
    pub(crate) fn find() -> Option<Self> {
        let home = || env::var_os("HOME").map(PathBuf::from);
        let (config, data) = if cfg!(windows) {
            (
                PathBuf::from(env::var_os("APPDATA")?).join("Zed"),
                PathBuf::from(env::var_os("LOCALAPPDATA")?).join("Zed"),
            )
        } else if cfg!(target_os = "macos") {
            (
                home()?.join(".config/zed"),
                home()?.join("Library/Application Support/Zed"),
            )
        } else {
            let xdg = |name: &str, fallback: &str| {
                env::var_os(name)
                    .map(PathBuf::from)
                    .or_else(|| home().map(|home| home.join(fallback)))
            };
            (
                xdg("XDG_CONFIG_HOME", ".config")?.join("zed"),
                xdg("XDG_DATA_HOME", ".local/share")?.join("zed"),
            )
        };
        Some(Self {
            config,
            extensions: data.join("extensions").join("installed"),
        })
    }
}

/// Every theme file: the user's own, then each installed extension's.
pub(crate) fn theme_files(dirs: &Dirs) -> impl Iterator<Item = PathBuf> {
    let own = json_files(&dirs.config.join("themes"));
    let extensions = fs::read_dir(&dirs.extensions)
        .into_iter()
        .flatten()
        .flatten()
        .flat_map(|extension| json_files(&extension.path().join("themes")));
    own.chain(extensions)
}

fn json_files(dir: &Path) -> impl Iterator<Item = PathBuf> + use<> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "json")
        })
}

/// The theme the user picked for `appearance`. Zed takes either one name, or a choice for dark and light.
fn theme_name(settings: &Value, appearance: Appearance) -> Option<String> {
    let theme = settings.get("theme")?;
    let key = match appearance {
        Appearance::Light => "light",
        Appearance::Dark => "dark",
    };
    theme
        .as_str()
        .or_else(|| theme.get(key)?.as_str())
        .map(str::to_owned)
}

/// Whether a Zed theme is light or dark.
pub(crate) fn theme_appearance(theme: &Value) -> Option<Appearance> {
    match theme.get("appearance")?.as_str()? {
        "light" => Some(Appearance::Light),
        _ => Some(Appearance::Dark),
    }
}

/// The `style` table of the theme called `name` in one theme file, if it is for `appearance`.
fn find_theme(file: &Value, name: &str, appearance: Appearance) -> Option<Value> {
    let theme = file
        .get("themes")?
        .as_array()?
        .iter()
        .find(|theme| theme.get("name").and_then(Value::as_str) == Some(name))?;
    if theme_appearance(theme)? != appearance {
        return None;
    }
    theme.get("style").cloned()
}

/// `base` in a theme's colors from its `style` table, with the user's overrides for that theme laid over it, and in
/// their buffer font.
fn style_from(base: CodeStyle, theme: &Value, settings: &Value, name: &str) -> CodeStyle {
    let overrides = settings
        .get("theme_overrides")
        .and_then(|overrides| overrides.get(name));
    let lookup = |key: &str| {
        overrides
            .and_then(|overrides| overrides.get(key))
            .or_else(|| theme.get(key))
    };
    let syntax = |name: &str| {
        overrides
            .and_then(|overrides| overrides.get("syntax")?.get(name))
            .or_else(|| theme.get("syntax")?.get(name))
    };
    let defaults = base.clone();
    let mut style = base;
    style.plain = lookup("editor.foreground")
        .and_then(color)
        .unwrap_or(defaults.plain);
    style.line_number = lookup("editor.line_number")
        .and_then(color)
        .unwrap_or(defaults.line_number);
    style.surface = lookup("background").and_then(color);
    for (index, (_, name)) in Token::ALL.into_iter().enumerate() {
        if let Some(entry) = syntax(name) {
            style.tokens[index] = Paint {
                color: entry
                    .get("color")
                    .and_then(color)
                    .unwrap_or(defaults.tokens[index].color),
                italic: entry.get("font_style").and_then(Value::as_str) == Some("italic"),
            };
        }
    }
    for (index, name) in ANSI.into_iter().enumerate() {
        if let Some(paint) = lookup(&format!("terminal.ansi.{name}")).and_then(color) {
            style.ansi[index] = paint;
        }
    }
    with_buffer_font(style, settings)
}

/// The names Zed's themes give the terminal's sixteen colors, in the order `CodeStyle::ansi` keeps them.
const ANSI: [&str; 16] = [
    "black",
    "red",
    "green",
    "yellow",
    "blue",
    "magenta",
    "cyan",
    "white",
    "bright_black",
    "bright_red",
    "bright_green",
    "bright_yellow",
    "bright_blue",
    "bright_magenta",
    "bright_cyan",
    "bright_white",
];

/// `style` in the user's buffer font, size and line height, where their settings name them.
fn with_buffer_font(mut style: CodeStyle, settings: &Value) -> CodeStyle {
    if let Some(font) = settings.get("buffer_font_family").and_then(Value::as_str) {
        style.font = font.to_owned().into();
    }
    if let Some(size) = settings.get("buffer_font_size").and_then(Value::as_f64) {
        style.size = size as f32;
    }
    if let Some(spacing) = settings.get("buffer_line_height").and_then(spacing) {
        style.spacing = spacing;
    }
    style.terminal_font = settings
        .get("terminal")
        .and_then(|terminal| terminal.get("font_family"))
        .and_then(Value::as_str)
        .map_or_else(|| style.font.clone(), |font| font.to_owned().into());
    style
}

/// Zed's `buffer_line_height`: `"comfortable"`, `"standard"`, or `{ "custom": 1.5 }`.
fn spacing(value: &Value) -> Option<f32> {
    match value.as_str() {
        Some("comfortable") => Some(1.618),
        Some("standard") => Some(1.3),
        _ => value.get("custom")?.as_f64().map(|custom| custom as f32),
    }
}

/// A theme color, `#rrggbb` or `#rrggbbaa`.
pub(crate) fn color(value: &Value) -> Option<Hsla> {
    rgba(value).map(Into::into)
}

/// A theme color, `#rrggbb` or `#rrggbbaa`, kept exact.
pub(crate) fn rgba(value: &Value) -> Option<Rgba> {
    let hex = value.as_str()?.strip_prefix('#')?;
    let channel = |index: usize| {
        let pair = hex.get(index * 2..index * 2 + 2)?;
        Some(f32::from(u8::from_str_radix(pair, 16).ok()?) / 255.)
    };
    let alpha = match hex.len() {
        6 => 1.,
        8 => channel(3)?,
        _ => return None,
    };
    Some(Rgba {
        r: channel(0)?,
        g: channel(1)?,
        b: channel(2)?,
        a: alpha,
    })
}

/// Parses Zed's settings format: JSON that may hold comments and trailing commas.
pub(crate) fn parse_jsonc(text: &str) -> Option<Value> {
    serde_json::from_str(&strip_jsonc(text)).ok()
}

/// `text` with its comments and its trailing commas taken out, leaving strings as they are.
fn strip_jsonc(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(char) = chars.next() {
        let next = chars.peek().copied();
        match (char, next) {
            ('"', _) => {
                out.push(char);
                copy_string(&mut chars, &mut out);
            }
            ('/', Some('/')) => while chars.next_if(|&next| next != '\n').is_some() {},
            ('/', Some('*')) => {
                chars.next();
                while let Some(next) = chars.next() {
                    if next == '*' && chars.next_if_eq(&'/').is_some() {
                        break;
                    }
                }
            }
            (',', _) if closes_next(chars.clone()) => {}
            _ => out.push(char),
        }
    }
    out
}

/// Copies the rest of a string, through its closing quote, keeping escaped quotes inside it.
fn copy_string(chars: &mut impl Iterator<Item = char>, out: &mut String) {
    while let Some(char) = chars.next() {
        out.push(char);
        match char {
            '\\' => out.extend(chars.next()),
            '"' => break,
            _ => {}
        }
    }
}

/// Whether the next thing after a comma, past spaces and comments, closes an object or a list.
fn closes_next(rest: impl Iterator<Item = char>) -> bool {
    let rest: String = rest.collect();
    let after = strip_leading_comments(&rest);
    after.starts_with('}') || after.starts_with(']')
}

fn strip_leading_comments(mut text: &str) -> &str {
    loop {
        text = text.trim_start();
        if let Some(rest) = text.strip_prefix("//") {
            text = rest.split_once('\n').map_or("", |(_, rest)| rest);
        } else if let Some(rest) = text.strip_prefix("/*") {
            text = rest.split_once("*/").map_or("", |(_, rest)| rest);
        } else {
            return text;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comments_and_trailing_commas_are_taken_out() {
        let text = r#"{
            // the theme
            "theme": "Prism", /* chosen */
            "url": "http://example.com", // a // inside a string stays
            "list": [1, 2,],
        }"#;
        let value = parse_jsonc(text).expect("parses");
        assert_eq!(value["theme"], "Prism");
        assert_eq!(value["url"], "http://example.com");
        assert_eq!(value["list"], serde_json::json!([1, 2]));
    }

    #[test]
    fn the_theme_can_be_a_name_or_a_dark_and_light_choice() {
        assert_eq!(
            theme_name(&serde_json::json!({ "theme": "Prism" }), Appearance::Light).as_deref(),
            Some("Prism")
        );
        let choice =
            serde_json::json!({ "theme": { "mode": "system", "dark": "Night", "light": "Day" } });
        assert_eq!(
            theme_name(&choice, Appearance::Dark).as_deref(),
            Some("Night")
        );
        assert_eq!(
            theme_name(&choice, Appearance::Light).as_deref(),
            Some("Day")
        );
    }

    #[test]
    fn a_zed_theme_colors_code_only_on_its_own_appearance() {
        let file = serde_json::json!({ "themes": [
            { "name": "Prism", "appearance": "dark", "style": { "editor.foreground": "#f7f1ff" } }
        ] });
        assert!(find_theme(&file, "Prism", Appearance::Dark).is_some());
        assert_eq!(find_theme(&file, "Prism", Appearance::Light), None);
    }

    #[test]
    fn the_users_overrides_win_over_the_theme() {
        let file = serde_json::json!({ "themes": [
            { "name": "Other", "appearance": "dark", "style": {} },
            { "name": "Prism", "appearance": "dark", "style": {
                "editor.foreground": "#f7f1ff",
                "syntax": {
                    "keyword": { "color": "#fc618d" },
                    "comment": { "color": "#69676c", "font_style": "italic" }
                }
            } }
        ] });
        let settings = serde_json::json!({
            "buffer_font_family": "Geist Mono",
            "buffer_font_size": 14,
            "theme_overrides": { "Prism": { "editor.foreground": "#ffffff" } }
        });
        let theme = find_theme(&file, "Prism", Appearance::Dark).expect("found");
        let kratos = CodeStyle::kratos(Appearance::Dark);
        let style = style_from(kratos.clone(), &theme, &settings, "Prism");
        assert_eq!(style.plain, Hsla::white(), "the override wins");
        assert_eq!(
            style.paint(Token::Keyword).color,
            color(&"#fc618d".into()).unwrap()
        );
        assert!(style.paint(Token::Comment).italic);
        assert_eq!(style.font.as_ref(), "Geist Mono");
        assert_eq!(
            style.paint(Token::Type),
            kratos.paint(Token::Type),
            "a token the theme leaves out keeps Kratos's color"
        );
    }

    #[test]
    fn colors_read_with_and_without_alpha() {
        let half = color(&"#ff000080".into()).unwrap();
        assert!((half.a - 128. / 255.).abs() < 1e-3);
        assert_eq!(color(&"#ffffff".into()), Some(Hsla::white()));
        assert_eq!(color(&"red".into()), None);
    }
}
