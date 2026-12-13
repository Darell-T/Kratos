use std::path::PathBuf;

use gpui::Context;

use super::{Shell, settings::PathPick};
use crate::attached::{self, Pasted};

impl Shell {
    pub(super) fn attach(&mut self, cx: &mut Context<Self>) {
        self.pick_paths("Attach", PathPick::Files, cx, |shell, paths, cx| {
            shell.take_paths(&paths, cx);
        });
    }

    pub(super) fn take_paths(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        self.attachments
            .extend(paths.iter().map(|path| attached::file(path)));
        cx.notify();
    }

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
