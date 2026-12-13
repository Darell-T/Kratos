use kratos_protocol::{AgentItem, EditActivity, FileChangeKind, ItemStatus, TurnChanges};

#[derive(Clone, Debug, Default)]
pub(crate) struct ChangesRecorder {
    files: Vec<String>,
    activity: EditActivity,
}

impl ChangesRecorder {
    pub(super) fn record(&mut self, item: &AgentItem) {
        match item {
            AgentItem::FileChanges {
                status: ItemStatus::Completed,
                changes,
                ..
            } => {
                for change in changes {
                    self.edited(&change.path);
                    if let FileChangeKind::Update {
                        move_path: Some(path),
                    } = &change.kind
                    {
                        self.edited(path);
                    }
                }
            }
            AgentItem::Command {
                status: ItemStatus::Completed | ItemStatus::Failed,
                ..
            } => {
                self.activity = EditActivity::RanCommand;
            }
            _ => {}
        }
    }

    fn edited(&mut self, path: &str) {
        if !self.files.iter().any(|file| file == path) {
            self.files.push(path.to_owned());
        }
        self.activity = match self.activity {
            EditActivity::None | EditActivity::EditedOnly => EditActivity::EditedOnly,
            EditActivity::RanCommand | EditActivity::EditedAfterCommand => {
                EditActivity::EditedAfterCommand
            }
        };
    }

    pub(super) fn snapshot(&self) -> TurnChanges {
        self.clone().finish()
    }

    pub(super) fn finish(self) -> TurnChanges {
        TurnChanges {
            files: self.files,
            activity: self.activity,
        }
    }
}

#[cfg(test)]
mod tests {
    use kratos_protocol::{CappedText, FileChange};

    use super::*;

    fn patch(path: &str, move_path: Option<&str>) -> AgentItem {
        AgentItem::FileChanges {
            id: "p".into(),
            status: ItemStatus::Completed,
            changes: vec![FileChange {
                path: path.into(),
                kind: FileChangeKind::Update {
                    move_path: move_path.map(str::to_owned),
                },
                diff: CappedText::new("", 0),
            }],
        }
    }

    #[test]
    fn a_turn_reports_each_edited_file_once_including_a_move_destination() {
        let mut changes = ChangesRecorder::default();
        changes.record(&patch("a.rs", Some("b.rs")));
        changes.record(&patch("a.rs", None));
        changes.record(&AgentItem::Command {
            id: "c".into(),
            command: "cargo test".into(),
            cwd: Some("/w".into()),
            status: ItemStatus::Failed,
            exit_code: None,
            output: CappedText::new("", 0),
        });

        let finished = changes.finish();
        assert_eq!(finished.files, ["a.rs", "b.rs"]);
        assert!(!finished.edited_since_command());
        assert!(finished.ran_command());
    }
}
