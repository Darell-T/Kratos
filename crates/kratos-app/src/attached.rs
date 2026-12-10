//! What goes along with a message: files picked from disk, named by their full path, and lines added from the code
//! sheet, named as `path:first-last`. A chip shows only the last part. The agent gets every reference whole, after the
//! message, so it reads the files itself instead of Kratos pasting them in.

use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

use gpui::{ClipboardEntry, ClipboardItem, Image, SharedString};
use kratos_protocol::{HOME_VAR, engine_home};

use crate::file_icon::FileIcon;

/// What a paste attaches: files copied in the system's file manager, or a picture. A clipboard that also holds text
/// pastes the text instead, since programs such as Office put a picture of copied text beside it.
pub(crate) enum Pasted {
    Files(Vec<PathBuf>),
    Picture(Image),
}

impl Pasted {
    pub(crate) fn from(item: &ClipboardItem) -> Option<Self> {
        let entries = item.entries();
        if entries
            .iter()
            .any(|entry| matches!(entry, ClipboardEntry::String(_)))
        {
            return None;
        }
        entries.iter().find_map(|entry| match entry {
            ClipboardEntry::ExternalPaths(paths) => Some(Self::Files(paths.paths().to_vec())),
            ClipboardEntry::Image(image) => Some(Self::Picture(image.clone())),
            ClipboardEntry::String(_) => None,
        })
    }
}

/// Where pasted pictures are kept: `pastes` in Kratos's data folder.
pub(crate) fn pastes() -> Option<PathBuf> {
    engine_home(env::var_os(HOME_VAR), env::home_dir().as_deref()).map(|home| home.join("pastes"))
}

/// Writes a pasted picture into `folder`, named by its content so pasting it twice keeps one copy.
pub(crate) fn save(image: &Image, folder: &Path) -> io::Result<PathBuf> {
    fs::create_dir_all(folder)?;
    let path = folder.join(format!(
        "pasted-{:016x}.{}",
        image.id,
        image.format.extension()
    ));
    fs::write(&path, &image.bytes)?;
    Ok(path)
}

/// A file on disk as a reference.
pub(crate) fn file(path: &Path) -> SharedString {
    path.to_string_lossy().into_owned().into()
}

/// What a chip says for `reference`: the file's name, and its lines if it has some.
pub(crate) fn label(reference: &str) -> SharedString {
    reference
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(reference)
        .to_owned()
        .into()
}

/// The icon of the file a chip names, whatever lines follow its name.
pub(crate) fn icon(label: &str) -> FileIcon {
    FileIcon::file(label.split(':').next().unwrap_or(label))
}

/// A reference to lines `first` to `last` of the project file at `path`.
pub(crate) fn lines(path: &str, first: u32, last: u32) -> SharedString {
    if first == last {
        format!("{path}:{first}").into()
    } else {
        format!("{path}:{first}-{last}").into()
    }
}

/// The message as the agent gets it: what the user wrote, then what they attached.
pub(crate) fn prompt(text: &str, references: &[SharedString]) -> String {
    if references.is_empty() {
        return text.to_owned();
    }
    let listed: Vec<String> = references
        .iter()
        .map(|reference| format!("- {reference}"))
        .collect();
    let attached = format!("Attached:\n{}", listed.join("\n"));
    if text.is_empty() {
        attached
    } else {
        format!("{text}\n\n{attached}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chip_names_the_file_and_its_lines() {
        assert_eq!(
            label("crates/kratos-app/src/sheet.rs:160-172"),
            "sheet.rs:160-172"
        );
        assert_eq!(label(r"C:\Users\me\notes.txt"), "notes.txt");
        assert_eq!(lines("src/main.rs", 4, 4), "src/main.rs:4");
        assert_eq!(lines("src/main.rs", 4, 9), "src/main.rs:4-9");
    }

    #[test]
    fn a_paste_attaches_files_or_a_picture_unless_it_also_holds_text() {
        let picture = Image::from_bytes(gpui::ImageFormat::Png, vec![1, 2, 3]);
        let alone = ClipboardItem::new_image(&picture);
        assert!(matches!(Pasted::from(&alone), Some(Pasted::Picture(_))));
        let with_text = ClipboardItem {
            entries: vec![
                ClipboardEntry::String(gpui::ClipboardString::new("copied words".into())),
                ClipboardEntry::Image(picture.clone()),
            ],
        };
        assert!(Pasted::from(&with_text).is_none(), "the text pastes");
        let files = ClipboardItem {
            entries: vec![ClipboardEntry::ExternalPaths(gpui::ExternalPaths(
                vec![PathBuf::from("notes.txt")].into(),
            ))],
        };
        assert!(
            matches!(Pasted::from(&files), Some(Pasted::Files(paths)) if paths == [PathBuf::from("notes.txt")])
        );

        let folder = tempfile::tempdir().unwrap();
        let saved = save(&picture, folder.path()).unwrap();
        assert_eq!(fs::read(&saved).unwrap(), [1, 2, 3]);
        assert_eq!(saved.extension().unwrap(), "png");
        assert_eq!(save(&picture, folder.path()).unwrap(), saved, "one copy");
    }

    #[test]
    fn the_agent_gets_the_message_then_every_reference_whole() {
        let references = [lines("src/sheet.rs", 160, 172)];
        assert_eq!(
            prompt("Why does this wrap?", &references),
            "Why does this wrap?\n\nAttached:\n- src/sheet.rs:160-172"
        );
        assert_eq!(prompt("", &references), "Attached:\n- src/sheet.rs:160-172");
        assert_eq!(prompt("Hello", &[]), "Hello");
    }
}
