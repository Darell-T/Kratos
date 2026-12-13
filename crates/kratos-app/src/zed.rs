use std::{
    env, fs,
    path::{Path, PathBuf},
};

use gpui::{Hsla, Rgba};
use serde_json::{Map, Value};

use crate::{
    code::{CodeStyle, Paint, Token},
    theme::Appearance,
};

pub(crate) fn code_style(appearance: Appearance) -> CodeStyle {
    let kratos = CodeStyle::kratos(appearance);
    let Some(dirs) = Dirs::find() else {
        return kratos;
    };
    let Some(settings) = read_jsonc(&dirs.config.join("settings.json")) else {
        return kratos;
    };
    let Some(name) = theme_name(&settings, appearance) else {
        return with_buffer_font(kratos, &settings);
    };
    let theme = theme_entries(&dirs).find_map(|entry| match_theme(&entry, &name, appearance));
    match theme {
        Some(theme) => style_from(kratos, &theme, &settings, &name),
        None => with_buffer_font(kratos, &settings),
    }
}

pub(crate) struct Dirs {
    config: PathBuf,
    extensions: PathBuf,
}

impl Dirs {
    pub(crate) fn find() -> Option<Self> {
        let env = |name| env::var_os(name).map(PathBuf::from);
        let (config, data) = if cfg!(windows) {
            let (cfg, data) = env("APPDATA").zip(env("LOCALAPPDATA"))?;
            (cfg.join("Zed"), data.join("Zed"))
        } else if cfg!(target_os = "macos") {
            let home = env("HOME")?;
            (
                home.join(".config/zed"),
                home.join("Library/Application Support/Zed"),
            )
        } else {
            let home = env("HOME");
            let xdg = |name, sub| env(name).or(home.as_ref().map(|h| h.join(sub)));
            let (cfg, data) =
                xdg("XDG_CONFIG_HOME", ".config").zip(xdg("XDG_DATA_HOME", ".local/share"))?;
            (cfg.join("zed"), data.join("zed"))
        };
        Some(Self {
            config,
            extensions: data.join("extensions").join("installed"),
        })
    }
}

pub(crate) fn read_jsonc(path: &Path) -> Option<Value> {
    parse_jsonc(&fs::read_to_string(path).ok()?)
}

pub(crate) fn theme_entries(dirs: &Dirs) -> impl Iterator<Item = Value> {
    theme_files(dirs)
        .filter_map(|path| read_jsonc(&path))
        .flat_map(|file| {
            file.get("themes")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        })
}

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

pub(crate) fn theme_appearance(theme: &Value) -> Option<Appearance> {
    match theme.get("appearance")?.as_str()? {
        "light" => Some(Appearance::Light),
        _ => Some(Appearance::Dark),
    }
}

fn match_theme(theme: &Value, name: &str, appearance: Appearance) -> Option<Value> {
    if theme.get("name").and_then(Value::as_str) != Some(name) {
        return None;
    }
    if theme_appearance(theme)? != appearance {
        return None;
    }
    theme.get("style").cloned()
}

#[cfg(test)]
fn find_theme(file: &Value, name: &str, appearance: Appearance) -> Option<Value> {
    file.get("themes")?
        .as_array()?
        .iter()
        .find_map(|theme| match_theme(theme, name, appearance))
}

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

fn spacing(value: &Value) -> Option<f32> {
    match value.as_str() {
        Some("comfortable") => Some(1.618),
        Some("standard") => Some(1.3),
        _ => value.get("custom")?.as_f64().map(|custom| custom as f32),
    }
}

pub(crate) fn color(value: &Value) -> Option<Hsla> {
    rgba(value).map(Into::into)
}

pub(crate) fn pick_rgba(map: &Map<String, Value>, keys: &[&str], min_alpha: f32) -> Option<Rgba> {
    keys.iter().find_map(|key| {
        let color = rgba(map.get(*key)?)?;
        (color.a >= min_alpha).then_some(color)
    })
}

pub(crate) fn rgba(value: &Value) -> Option<Rgba> {
    let hex = value.as_str()?.strip_prefix('#')?;
    if !matches!(hex.len(), 6 | 8) || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let raw = u32::from_str_radix(hex, 16).ok()?;
    let packed = if hex.len() == 6 {
        (raw << 8) | 0xFF
    } else {
        raw
    };
    Some(gpui::rgba(packed))
}

pub(crate) fn parse_jsonc(text: &str) -> Option<Value> {
    serde_json::from_str(&strip_jsonc(text)).ok()
}

fn strip_jsonc(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(char) = chars.next() {
        let rest = chars.as_str();
        if char == '"' {
            out.push(char);
            copy_string(&mut chars, &mut out);
            continue;
        }
        if char == '/' {
            if rest.starts_with('/') {
                chars = rest[rest.find('\n').unwrap_or(rest.len())..].chars();
                continue;
            }
            if let Some(after_star) = rest.strip_prefix('*') {
                chars = rest[after_star.find("*/").map_or(rest.len(), |end| end + 3)..].chars();
                continue;
            }
        }
        if matches!(char, '}' | ']') {
            let kept = out.trim_end().strip_suffix(',').map_or(out.len(), str::len);
            out.truncate(kept);
        }
        out.push(char);
    }
    out
}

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
    fn a_trailing_comma_before_a_comment_is_taken_out() {
        let text = "{ \"a\": [1, 2, // last\n], \"b\": [3, /* end */ ], \"c\": \"x/y\", }";
        let value = parse_jsonc(text).expect("parses");
        assert_eq!(value["a"], serde_json::json!([1, 2]));
        assert_eq!(value["b"], serde_json::json!([3]));
        assert_eq!(value["c"], "x/y");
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
