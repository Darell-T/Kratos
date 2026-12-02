//! Colored icons for files and folders in the file tree, picked by a file's extension, from the Material Icon Theme
//! (see assets/icons/files/LICENSE). Unlike the line icons, they keep their own colors, so they draw as images.

use gpui::{Img, Styled, img, px};

/// A file or folder icon: the path GPUI asks for it by, and its SVG.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FileIcon {
    pub(crate) path: &'static str,
    pub(crate) bytes: &'static [u8],
}

impl FileIcon {
    const RUST: Self = Self {
        path: "icons/files/rust.svg",
        bytes: include_bytes!("../assets/icons/files/rust.svg"),
    };
    const TYPESCRIPT: Self = Self {
        path: "icons/files/typescript.svg",
        bytes: include_bytes!("../assets/icons/files/typescript.svg"),
    };
    const REACT_TS: Self = Self {
        path: "icons/files/react_ts.svg",
        bytes: include_bytes!("../assets/icons/files/react_ts.svg"),
    };
    const JAVASCRIPT: Self = Self {
        path: "icons/files/javascript.svg",
        bytes: include_bytes!("../assets/icons/files/javascript.svg"),
    };
    const REACT: Self = Self {
        path: "icons/files/react.svg",
        bytes: include_bytes!("../assets/icons/files/react.svg"),
    };
    const JSON: Self = Self {
        path: "icons/files/json.svg",
        bytes: include_bytes!("../assets/icons/files/json.svg"),
    };
    const TOML: Self = Self {
        path: "icons/files/toml.svg",
        bytes: include_bytes!("../assets/icons/files/toml.svg"),
    };
    const MARKDOWN: Self = Self {
        path: "icons/files/markdown.svg",
        bytes: include_bytes!("../assets/icons/files/markdown.svg"),
    };
    const PYTHON: Self = Self {
        path: "icons/files/python.svg",
        bytes: include_bytes!("../assets/icons/files/python.svg"),
    };
    const HTML: Self = Self {
        path: "icons/files/html.svg",
        bytes: include_bytes!("../assets/icons/files/html.svg"),
    };
    const CSS: Self = Self {
        path: "icons/files/css.svg",
        bytes: include_bytes!("../assets/icons/files/css.svg"),
    };
    const YAML: Self = Self {
        path: "icons/files/yaml.svg",
        bytes: include_bytes!("../assets/icons/files/yaml.svg"),
    };
    const GO: Self = Self {
        path: "icons/files/go.svg",
        bytes: include_bytes!("../assets/icons/files/go.svg"),
    };
    const C: Self = Self {
        path: "icons/files/c.svg",
        bytes: include_bytes!("../assets/icons/files/c.svg"),
    };
    const CPP: Self = Self {
        path: "icons/files/cpp.svg",
        bytes: include_bytes!("../assets/icons/files/cpp.svg"),
    };
    const JAVA: Self = Self {
        path: "icons/files/java.svg",
        bytes: include_bytes!("../assets/icons/files/java.svg"),
    };
    const KOTLIN: Self = Self {
        path: "icons/files/kotlin.svg",
        bytes: include_bytes!("../assets/icons/files/kotlin.svg"),
    };
    const SWIFT: Self = Self {
        path: "icons/files/swift.svg",
        bytes: include_bytes!("../assets/icons/files/swift.svg"),
    };
    const LUA: Self = Self {
        path: "icons/files/lua.svg",
        bytes: include_bytes!("../assets/icons/files/lua.svg"),
    };
    const RUBY: Self = Self {
        path: "icons/files/ruby.svg",
        bytes: include_bytes!("../assets/icons/files/ruby.svg"),
    };
    const PHP: Self = Self {
        path: "icons/files/php.svg",
        bytes: include_bytes!("../assets/icons/files/php.svg"),
    };
    const VUE: Self = Self {
        path: "icons/files/vue.svg",
        bytes: include_bytes!("../assets/icons/files/vue.svg"),
    };
    const SVELTE: Self = Self {
        path: "icons/files/svelte.svg",
        bytes: include_bytes!("../assets/icons/files/svelte.svg"),
    };
    const SVG: Self = Self {
        path: "icons/files/svg.svg",
        bytes: include_bytes!("../assets/icons/files/svg.svg"),
    };
    const IMAGE: Self = Self {
        path: "icons/files/image.svg",
        bytes: include_bytes!("../assets/icons/files/image.svg"),
    };
    const LOCK: Self = Self {
        path: "icons/files/lock.svg",
        bytes: include_bytes!("../assets/icons/files/lock.svg"),
    };
    const CONSOLE: Self = Self {
        path: "icons/files/console.svg",
        bytes: include_bytes!("../assets/icons/files/console.svg"),
    };
    const DOCUMENT: Self = Self {
        path: "icons/files/document.svg",
        bytes: include_bytes!("../assets/icons/files/document.svg"),
    };
    const FOLDER: Self = Self {
        path: "icons/files/folder.svg",
        bytes: include_bytes!("../assets/icons/files/folder.svg"),
    };
    const FOLDER_OPEN: Self = Self {
        path: "icons/files/folder-open.svg",
        bytes: include_bytes!("../assets/icons/files/folder-open.svg"),
    };
    const FOLDER_SRC: Self = Self {
        path: "icons/files/folder-src.svg",
        bytes: include_bytes!("../assets/icons/files/folder-src.svg"),
    };
    const FOLDER_SRC_OPEN: Self = Self {
        path: "icons/files/folder-src-open.svg",
        bytes: include_bytes!("../assets/icons/files/folder-src-open.svg"),
    };

    pub(crate) const ALL: [Self; 32] = [
        Self::RUST,
        Self::TYPESCRIPT,
        Self::REACT_TS,
        Self::JAVASCRIPT,
        Self::REACT,
        Self::JSON,
        Self::TOML,
        Self::MARKDOWN,
        Self::PYTHON,
        Self::HTML,
        Self::CSS,
        Self::YAML,
        Self::GO,
        Self::C,
        Self::CPP,
        Self::JAVA,
        Self::KOTLIN,
        Self::SWIFT,
        Self::LUA,
        Self::RUBY,
        Self::PHP,
        Self::VUE,
        Self::SVELTE,
        Self::SVG,
        Self::IMAGE,
        Self::LOCK,
        Self::CONSOLE,
        Self::DOCUMENT,
        Self::FOLDER,
        Self::FOLDER_OPEN,
        Self::FOLDER_SRC,
        Self::FOLDER_SRC_OPEN,
    ];

    /// The icon for a file called `name`: by its extension, or a plain page.
    pub(crate) fn file(name: &str) -> Self {
        let extension = name.rsplit_once('.').map_or("", |(_, extension)| extension);
        EXTENSIONS
            .iter()
            .find(|(extensions, _)| extensions.contains(&extension))
            .map_or(Self::DOCUMENT, |&(_, icon)| icon)
    }

    /// The icon for a folder called `name`, open or closed. Source folders get their own.
    pub(crate) fn folder(name: &str, open: bool) -> Self {
        match (name == "src", open) {
            (true, false) => Self::FOLDER_SRC,
            (true, true) => Self::FOLDER_SRC_OPEN,
            (false, false) => Self::FOLDER,
            (false, true) => Self::FOLDER_OPEN,
        }
    }

    pub(crate) fn render(self, size: f32) -> Img {
        img(self.path).size(px(size)).flex_none()
    }
}

/// Which extensions each icon is for.
const EXTENSIONS: &[(&[&str], FileIcon)] = &[
    (&["rs"], FileIcon::RUST),
    (&["ts", "mts", "cts"], FileIcon::TYPESCRIPT),
    (&["tsx"], FileIcon::REACT_TS),
    (&["js", "mjs", "cjs"], FileIcon::JAVASCRIPT),
    (&["jsx"], FileIcon::REACT),
    (&["json", "jsonc"], FileIcon::JSON),
    (&["toml"], FileIcon::TOML),
    (&["md", "mdx"], FileIcon::MARKDOWN),
    (&["py", "pyi"], FileIcon::PYTHON),
    (&["html", "htm"], FileIcon::HTML),
    (&["css", "scss"], FileIcon::CSS),
    (&["yml", "yaml"], FileIcon::YAML),
    (&["go"], FileIcon::GO),
    (&["c", "h"], FileIcon::C),
    (&["cpp", "cc", "hpp"], FileIcon::CPP),
    (&["java"], FileIcon::JAVA),
    (&["kt", "kts"], FileIcon::KOTLIN),
    (&["swift"], FileIcon::SWIFT),
    (&["lua"], FileIcon::LUA),
    (&["rb"], FileIcon::RUBY),
    (&["php"], FileIcon::PHP),
    (&["vue"], FileIcon::VUE),
    (&["svelte"], FileIcon::SVELTE),
    (&["svg"], FileIcon::SVG),
    (
        &["png", "jpg", "jpeg", "gif", "webp", "ico"],
        FileIcon::IMAGE,
    ),
    (&["lock"], FileIcon::LOCK),
    (
        &["sh", "bash", "zsh", "ps1", "bat", "cmd"],
        FileIcon::CONSOLE,
    ),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_gets_the_icon_for_its_extension() {
        assert_eq!(FileIcon::file("main.rs"), FileIcon::RUST);
        assert_eq!(FileIcon::file("App.tsx"), FileIcon::REACT_TS);
        assert_eq!(FileIcon::file("Cargo.toml"), FileIcon::TOML);
        assert_eq!(FileIcon::file("LICENSE"), FileIcon::DOCUMENT);
        assert_eq!(FileIcon::file("notes.xyz"), FileIcon::DOCUMENT);
    }

    #[test]
    fn source_folders_get_their_own_icon() {
        assert_eq!(FileIcon::folder("src", true), FileIcon::FOLDER_SRC_OPEN);
        assert_eq!(FileIcon::folder("assets", false), FileIcon::FOLDER);
    }
}
