use std::path::{Path, PathBuf};

use gpui::SharedString;
use kratos_api_client::Followed;
use kratos_protocol::{MessageInput, ThreadEventBody, TurnOrigin};

use crate::{
    access::Access,
    agent::{Status, Turn},
    attached,
    effort::Effort,
    live::{self, Live},
    provider::Model,
};

pub(crate) type ThreadId = u32;
pub(crate) type QueuedMessage = (SharedString, Vec<SharedString>);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ThreadDefaults {
    pub(crate) model: Model,
    effort: Effort,
    pub(crate) access: Access,
    pub(crate) plan: bool,
}

impl ThreadDefaults {
    pub(crate) fn new(model: Model, effort: Effort, access: Access, plan: bool) -> Self {
        Self {
            model,
            effort: effort.within(model),
            access,
            plan,
        }
    }

    pub(crate) fn effort(self) -> Effort {
        self.effort
    }

    pub(crate) fn set_model(&mut self, model: Model) {
        self.model = model;
        self.effort = self.effort.within(model);
    }

    pub(crate) fn set_effort(&mut self, effort: Effort) {
        self.effort = effort.within(self.model);
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum ProjectPlace {
    #[default]
    LocalCheckout,
    NewWorktree,
    ExistingWorktree {
        path: PathBuf,
        label: SharedString,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum WorkspaceTarget {
    #[default]
    NoProject,
    Project {
        name: SharedString,
        folder: PathBuf,
        place: ProjectPlace,
    },
}

impl WorkspaceTarget {
    pub(crate) fn project_label(&self) -> SharedString {
        match self {
            Self::NoProject => "No project".into(),
            Self::Project { name, .. } => name.clone(),
        }
    }

    pub(crate) fn folder(&self) -> &Path {
        match self {
            Self::NoProject => Path::new(""),
            Self::Project { folder, .. } => folder.as_path(),
        }
    }

    pub(crate) fn worktree_label(&self) -> &'static str {
        match self {
            Self::NoProject
            | Self::Project {
                place: ProjectPlace::LocalCheckout,
                ..
            } => "Local checkout",
            Self::Project {
                place: ProjectPlace::NewWorktree,
                ..
            } => "New worktree",
            Self::Project {
                place: ProjectPlace::ExistingWorktree { .. },
                ..
            } => "Existing worktree",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum ContextLevel {
    #[default]
    Unknown,
    Used(f32),
}

impl ContextLevel {
    pub(crate) fn fraction(self) -> Option<f32> {
        match self {
            Self::Unknown => None,
            Self::Used(used) => Some(used),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum ReplyMode {
    #[default]
    Normal,
    Queue(Vec<QueuedMessage>),
    Editing(usize),
}

impl ReplyMode {
    pub(crate) fn queued(&self) -> &[QueuedMessage] {
        match self {
            Self::Queue(items) => items,
            Self::Normal | Self::Editing(_) => &[],
        }
    }

    pub(crate) fn enqueue(&mut self, item: QueuedMessage) {
        match self {
            Self::Normal => *self = Self::Queue(vec![item]),
            Self::Queue(items) => items.push(item),
            Self::Editing(_) => {}
        }
    }

    pub(crate) fn pop_queued(&mut self, index: usize) -> Option<QueuedMessage> {
        let Self::Queue(items) = self else {
            return None;
        };
        if index >= items.len() {
            return None;
        }
        let item = items.remove(index);
        if items.is_empty() {
            *self = Self::Normal;
        }
        Some(item)
    }

    pub(crate) fn take_editing(&mut self) -> Option<usize> {
        match *self {
            Self::Editing(index) => {
                *self = Self::Normal;
                Some(index)
            }
            Self::Normal | Self::Queue(_) => None,
        }
    }

    pub(crate) fn clear_editing(&mut self) {
        if matches!(self, Self::Editing(_)) {
            *self = Self::Normal;
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ThreadBackend {
    pub(crate) remote: Option<kratos_protocol::ThreadId>,
    pub(crate) unechoed: Unechoed,
}

pub(crate) enum Entry {
    You {
        text: SharedString,
        files: Vec<SharedString>,
    },
    Agent(Turn),
}

pub(crate) struct Thread {
    pub(crate) id: ThreadId,
    pub(crate) title: SharedString,
    pub(crate) entries: Vec<Entry>,
    pub(crate) defaults: ThreadDefaults,
    pub(crate) workspace: WorkspaceTarget,
    pub(crate) context: ContextLevel,
    pub(crate) pinned: bool,
    pub(crate) when: &'static str,
    pub(crate) reply_mode: ReplyMode,
    pub(crate) backend: ThreadBackend,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Unechoed {
    pub(crate) messages: usize,
    pub(crate) turns: usize,
}

impl Thread {
    pub(crate) fn new(id: ThreadId, title: SharedString, model: Model) -> Self {
        Self {
            id,
            title,
            entries: Vec::new(),
            defaults: ThreadDefaults::new(model, Effort::default(), Access::default(), false),
            workspace: WorkspaceTarget::NoProject,
            context: ContextLevel::Unknown,
            pinned: false,
            when: "now",
            reply_mode: ReplyMode::Normal,
            backend: ThreadBackend::default(),
        }
    }

    pub(crate) fn remote(&self) -> Option<&kratos_protocol::ThreadId> {
        self.backend.remote.as_ref()
    }

    pub(crate) fn set_remote(&mut self, id: kratos_protocol::ThreadId) {
        self.backend.remote = Some(id);
    }

    pub(crate) fn sent_to_engine(&mut self) {
        self.backend.unechoed.messages += 1;
        self.backend.unechoed.turns += 1;
    }

    pub(crate) fn send_failed(&mut self, reason: SharedString) {
        self.backend.unechoed = Unechoed::default();
        if let Some(live) = self.running_live() {
            live.fail(reason);
        }
    }

    pub(crate) fn follow(&mut self, followed: Followed) -> bool {
        if let Some(used) = live::context_used(&followed) {
            self.context = ContextLevel::Used(used);
        }
        match &followed {
            Followed::Event(event) => match &event.event {
                ThreadEventBody::MessageQueued { input, .. } => {
                    return self.echo_message(input);
                }
                ThreadEventBody::TurnStarted { origin, .. } => return self.echo_turn(origin),
                _ => {}
            },
            Followed::Live(_) => {}
        }
        self.running_live().is_some_and(|live| live.apply(followed))
    }

    fn echo_message(&mut self, input: &[MessageInput]) -> bool {
        if self.backend.unechoed.messages > 0 {
            self.backend.unechoed.messages -= 1;
            return false;
        }
        let text = input
            .iter()
            .filter_map(|part| match part {
                MessageInput::Text { text } => Some(text.as_str()),
                MessageInput::Image { .. } | MessageInput::File { .. } => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        let files = input
            .iter()
            .filter_map(|part| match part {
                MessageInput::Image { path } | MessageInput::File { path } => {
                    Some(SharedString::from(path.as_str().to_owned()))
                }
                MessageInput::Text { .. } => None,
            })
            .collect();
        self.entries.push(Entry::You {
            text: text.into(),
            files,
        });
        true
    }

    fn echo_turn(&mut self, origin: &TurnOrigin) -> bool {
        if origin.is_messages() && self.backend.unechoed.turns > 0 {
            self.backend.unechoed.turns -= 1;
            return false;
        }
        self.entries.push(Entry::Agent(Turn::live()));
        true
    }

    pub(crate) fn running_live(&mut self) -> Option<&mut Live> {
        self.entries.iter_mut().rev().find_map(|entry| match entry {
            Entry::Agent(turn) if turn.live.end.is_none() => Some(&mut turn.live),
            _ => None,
        })
    }

    pub(crate) fn last_prompt(&self) -> Option<String> {
        self.entries.iter().rev().find_map(|entry| match entry {
            Entry::You { text, files } => Some(attached::prompt(text, files)),
            Entry::Agent(_) => None,
        })
    }

    fn turns(&self) -> impl Iterator<Item = &Turn> {
        self.entries.iter().filter_map(|entry| match entry {
            Entry::Agent(turn) => Some(turn),
            Entry::You { .. } => None,
        })
    }

    pub(crate) fn last_turn(&mut self) -> Option<&mut Turn> {
        self.entries.iter_mut().rev().find_map(|entry| match entry {
            Entry::Agent(turn) => Some(turn),
            Entry::You { .. } => None,
        })
    }

    pub(crate) fn status(&self) -> Status {
        self.turns().last().map_or(Status::Done, Turn::status)
    }

    pub(crate) fn is_working(&self) -> bool {
        self.status() == Status::Working
    }

    pub(crate) fn needs_you(&self) -> bool {
        self.status() == Status::Waiting
    }

    pub(crate) fn question(&self) -> Option<SharedString> {
        self.turns().last().and_then(Turn::question)
    }

    pub(crate) fn is_busy(&self) -> bool {
        matches!(self.status(), Status::Working | Status::Waiting)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Place {
    Home,
    Thread(ThreadId),
    Settings,
    PullRequests,
    PullRequest(u32),
}

#[derive(Debug)]
pub(crate) struct Tab {
    history: Vec<Place>,
    at: usize,
}

impl Tab {
    pub(crate) fn new(place: Place) -> Self {
        Self {
            history: vec![place],
            at: 0,
        }
    }

    pub(crate) fn place(&self) -> Place {
        self.history[self.at]
    }

    pub(crate) fn go(&mut self, place: Place) {
        if self.place() == place {
            return;
        }
        self.history.truncate(self.at + 1);
        self.history.push(place);
        self.at += 1;
    }

    pub(crate) fn replace(&mut self, place: Place) {
        self.history[self.at] = place;
    }

    pub(crate) fn can_go_back(&self) -> bool {
        self.at > 0
    }

    pub(crate) fn can_go_forward(&self) -> bool {
        self.at + 1 < self.history.len()
    }

    pub(crate) fn back(&mut self) {
        if self.can_go_back() {
            self.at -= 1;
        }
    }

    pub(crate) fn forward(&mut self) {
        if self.can_go_forward() {
            self.at += 1;
        }
    }

    pub(crate) fn forget(&mut self, id: ThreadId) {
        let mut kept: Vec<Place> = Vec::new();
        let mut at = 0;
        for (index, &place) in self.history.iter().enumerate() {
            let repeated = kept.last() == Some(&place);
            if place != Place::Thread(id) && !repeated {
                kept.push(place);
            }
            if index <= self.at && !kept.is_empty() {
                at = kept.len() - 1;
            }
        }
        if kept.is_empty() {
            kept.push(Place::Home);
        }
        self.history = kept;
        self.at = at;
    }
}

#[cfg(test)]
mod tests {
    use kratos_protocol::{
        AgentItem, MessageId, MessageOrigin, RequiredText, Seq, ThreadEvent, Timestamp,
        TurnChanges, TurnId, TurnOutcome,
    };

    use super::*;

    fn event(body: ThreadEventBody) -> Followed {
        Followed::Event(ThreadEvent {
            thread_id: kratos_protocol::ThreadId::new("t".into()),
            seq: Seq::new(1),
            at: Timestamp::now().expect("the clock reads"),
            event: body,
        })
    }

    fn queued(text: &str) -> Followed {
        event(ThreadEventBody::MessageQueued {
            message_id: MessageId::new(format!("m-{text}")),
            input: vec![MessageInput::Text {
                text: RequiredText::new(text).expect("not blank"),
            }],
            origin: MessageOrigin::User,
        })
    }

    fn started() -> Followed {
        event(ThreadEventBody::TurnStarted {
            turn_id: TurnId::new("turn".into()),
            origin: TurnOrigin::Messages,
        })
    }

    fn said(text: &str) -> Followed {
        event(ThreadEventBody::ItemCompleted {
            turn_id: TurnId::new("turn".into()),
            item: AgentItem::Message {
                id: format!("i-{text}"),
                text: text.into(),
            },
        })
    }

    fn completed() -> Followed {
        event(ThreadEventBody::TurnCompleted {
            turn_id: TurnId::new("turn".into()),
            outcome: TurnOutcome::Completed,
            changes: TurnChanges::default(),
            context: None,
        })
    }

    fn transcript(thread: &Thread) -> Vec<String> {
        thread
            .entries
            .iter()
            .map(|entry| match entry {
                Entry::You { text, .. } => format!("you: {text}"),
                Entry::Agent(turn) => format!("agent: {}", turn.text()),
            })
            .collect()
    }

    #[test]
    fn a_saved_thread_is_rebuilt_from_its_history_turn_by_turn() {
        let mut thread = Thread::new(0, "Saved".into(), Model::default());
        for followed in [
            queued("first"),
            started(),
            said("one"),
            completed(),
            queued("second"),
            started(),
            said("two"),
        ] {
            thread.follow(followed);
        }
        assert_eq!(
            transcript(&thread),
            ["you: first", "agent: one", "you: second", "agent: two"]
        );
        assert!(thread.is_working(), "the last turn has not finished");
    }

    #[test]
    fn a_message_sent_from_this_window_is_not_shown_twice_when_the_engine_echoes_it() {
        let mut thread = Thread::new(0, "Live".into(), Model::default());
        thread.entries.push(Entry::You {
            text: "hello".into(),
            files: Vec::new(),
        });
        thread.entries.push(Entry::Agent(Turn::live()));
        thread.sent_to_engine();
        for followed in [queued("hello"), started(), said("hi"), completed()] {
            thread.follow(followed);
        }
        assert_eq!(transcript(&thread), ["you: hello", "agent: hi"]);
        thread.follow(queued("from another device"));
        assert_eq!(
            transcript(&thread).last().map(String::as_str),
            Some("you: from another device")
        );
    }

    #[test]
    fn a_failed_send_ends_the_waiting_turn_and_forgets_the_echo() {
        let mut thread = Thread::new(0, "Live".into(), Model::default());
        thread.entries.push(Entry::Agent(Turn::live()));
        thread.sent_to_engine();
        thread.send_failed("engine gone".into());
        assert!(!thread.is_working());
        assert_eq!(thread.backend, ThreadBackend::default());
    }

    #[test]
    fn running_live_returns_the_latest_unfinished_live_turn() {
        let mut thread = Thread::new(0, "Live".into(), Model::default());
        thread.entries.push(Entry::Agent(Turn::live()));
        thread.entries.push(Entry::Agent(Turn::live()));
        thread
            .running_live()
            .unwrap()
            .parts
            .push(live::Part::Trouble("second".into()));
        let first_has_parts = match &thread.entries[0] {
            Entry::Agent(turn) => !turn.live.parts.is_empty(),
            Entry::You { .. } => false,
        };
        assert!(!first_has_parts);
    }

    #[test]
    fn back_and_forward_walk_the_history_and_going_somewhere_new_drops_what_was_ahead() {
        let mut tab = Tab::new(Place::Home);
        tab.go(Place::Thread(1));
        tab.go(Place::Thread(2));
        tab.back();
        assert_eq!(tab.place(), Place::Thread(1));
        assert!(tab.can_go_forward());
        tab.go(Place::Settings);
        assert!(!tab.can_go_forward(), "the thread that was ahead is gone");
        tab.back();
        tab.back();
        assert_eq!(tab.place(), Place::Home);
        assert!(!tab.can_go_back());
    }

    #[test]
    fn a_deleted_thread_leaves_every_history_it_was_in() {
        let mut tab = Tab::new(Place::Home);
        tab.go(Place::Thread(1));
        tab.go(Place::Thread(2));
        tab.forget(2);
        assert_eq!(tab.place(), Place::Thread(1));
        assert!(!tab.can_go_forward());

        let mut only = Tab::new(Place::Thread(3));
        only.forget(3);
        assert_eq!(only.place(), Place::Home);

        let mut behind = Tab::new(Place::Thread(4));
        behind.go(Place::Home);
        behind.forget(4);
        assert_eq!(behind.place(), Place::Home);
        assert!(!behind.can_go_back());
    }

    #[test]
    fn a_thread_busy_with_a_command_to_allow_needs_you() {
        let mut working = Thread::new(0, "Working".into(), Model::default());
        working.entries.push(Entry::Agent(Turn::live()));
        assert!(working.is_working());
        assert!(working.is_busy());

        let mut waiting = Thread::new(1, "Waiting".into(), Model::default());
        let mut turn = Turn::live();
        turn.live.parts.push(live::Part::Ask {
            approval: kratos_protocol::ApprovalId::new("a1".into()),
            command: "git push".into(),
            reason: "Push branch".into(),
            decided: None,
        });
        waiting.entries.push(Entry::Agent(turn));
        assert!(waiting.needs_you());
        assert!(waiting.is_busy());

        let mut done = Thread::new(2, "Done".into(), Model::default());
        let mut finished = Turn::live();
        finished.live.end = Some(crate::live::End::Done);
        done.entries.push(Entry::Agent(finished));
        assert!(!done.is_busy());
    }
}
