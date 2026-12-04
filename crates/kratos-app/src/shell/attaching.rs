//! Files the user sends with a message: picked from a dialog, dropped on the composer, or pasted. A pasted picture is
//! saved in Kratos's data folder first, so the agent has a file to read.

use std::path::PathBuf;

use gpui::{Context, PathPromptOptions};

use super::Shell;
use crate::attached::{self, Pasted};

impl Shell {
    /// Asks the system for files to send with the next message.
    pub(super) fn attach(&mut self, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach".into()),
        });
        cx.spawn(async move |shell, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await {
                shell
                    .update(cx, |shell, cx| shell.take_paths(&paths, cx))
                    .ok();
            }
        })
        .detach();
    }

    pub(super) fn take_paths(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        self.attachments
            .extend(paths.iter().map(|path| attached::file(path)));
        cx.notify();
    }

    /// Attaches the files or the picture on the clipboard. Says whether it did, so text pastes as text.
    pub(super) fn paste_files(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(pasted) = cx.read_from_clipboard().as_ref().and_then(Pasted::from) else {
            return false;
        };
        match pasted {
            Pasted::Files(paths) => self.take_paths(&paths, cx),
            Pasted::Picture(image) => {
                let saved = attached::pastes()
                    .ok_or_else(|| std::io::Error::other("no home folder"))
                    .and_then(|folder| attached::save(&image, &folder));
                match saved {
                    Ok(path) => self.take_paths(&[path], cx),
                    Err(error) => {
                        eprintln!("kratos: the pasted picture was not saved: {error}");
                        return false;
                    }
                }
            }
        }
        true
    }
}
