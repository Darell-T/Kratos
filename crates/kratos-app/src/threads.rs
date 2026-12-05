//! The threads the window knows, and the tabs that show them. Each tab keeps its own history of places, so back and
//! forward work the way they do in a browser.

use gpui::SharedString;

use crate::{
    access::Access,
    agent::{self, Status, Turn},
    diff::Diff,
    effort::Effort,
    provider::Model,
};

pub(crate) type ThreadId = u32;

/// One entry of a thread's transcript.
pub(crate) enum Entry {
    You {
        text: SharedString,
        /// The files sent with the message, by name.
        files: Vec<SharedString>,
    },
    Agent(Turn),
}

pub(crate) struct Thread {
    pub(crate) id: ThreadId,
    pub(crate) title: SharedString,
    pub(crate) entries: Vec<Entry>,
    /// The model it runs on, and through it the subscription that pays.
    pub(crate) model: Model,
    pub(crate) effort: Effort,
    pub(crate) access: Access,
    /// Whether the agent plans first and waits for a go-ahead before changing anything.
    pub(crate) plan: bool,
    pub(crate) pinned: bool,
    /// How long ago it was last active, until the engine reports real times.
    pub(crate) when: &'static str,
    /// Messages sent while the agent worked, with their files, which go once its turn ends.
    pub(crate) queued: Vec<(SharedString, Vec<SharedString>)>,
    /// The message being edited, which sending replaces along with everything after it.
    pub(crate) editing: Option<usize>,
    /// Commands always allowed in this thread.
    pub(crate) allowed: Vec<SharedString>,
    /// The engine's thread, once the engine runs this one.
    pub(crate) engine: Option<kratos_protocol::ThreadId>,
}

impl Thread {
    pub(crate) fn new(id: ThreadId, title: SharedString, model: Model) -> Self {
        Self {
            id,
            title,
            entries: Vec::new(),
            model,
            effort: Effort::default(),
            access: Access::default(),
            plan: false,
            pinned: false,
            when: "now",
            queued: Vec::new(),
            editing: None,
            allowed: Vec::new(),
            engine: None,
        }
    }

    fn turns(&self) -> impl Iterator<Item = &Turn> {
        self.entries.iter().filter_map(|entry| match entry {
            Entry::Agent(turn) => Some(turn),
            Entry::You { .. } => None,
        })
    }

    /// The newest turn, if the agent has answered at all.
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

    /// Whether the thread waits on you to answer a command.
    pub(crate) fn needs_you(&self) -> bool {
        self.status() == Status::Waiting
    }

    /// Whether the agent is busy: working, or waiting on you mid-turn. A message sent now is queued.
    pub(crate) fn is_busy(&self) -> bool {
        matches!(self.status(), Status::Working | Status::Waiting)
    }

    /// A new turn for this thread, which asks to run commands as its access says.
    pub(crate) fn turn(&self, steps: &'static [agent::Step]) -> Turn {
        let mut turn = Turn::new(steps);
        turn.allow_all = self.access == Access::Yolo;
        turn.allowed = self.allowed.clone();
        turn
    }

    /// Moves every working turn on one tick. Says whether any is still working.
    pub(crate) fn advance(&mut self) -> bool {
        self.entries
            .iter_mut()
            .fold(false, |working, entry| match entry {
                Entry::Agent(turn) => turn.advance() | working,
                Entry::You { .. } => working,
            })
    }

    /// The files the thread changed, each with its latest diff, in the order they were first changed.
    pub(crate) fn changes(&self) -> Vec<&'static Diff> {
        let mut changes: Vec<&'static Diff> = Vec::new();
        for diff in self.turns().flat_map(Turn::edits) {
            match changes.iter_mut().find(|known| known.path == diff.path) {
                Some(known) => *known = diff,
                None => changes.push(diff),
            }
        }
        changes
    }
}

/// The sample threads in the sidebar until the engine lists real ones: what each was asked, and how its turn stands.
pub(crate) fn samples() -> Vec<Thread> {
    let sample = |id, title: &'static str, ask: &'static str, steps, when| {
        let mut thread = Thread::new(id, title.into(), Model::default());
        thread.when = when;
        thread.entries.push(Entry::You {
            text: ask.into(),
            files: Vec::new(),
        });
        thread.entries.push(Entry::Agent(Turn::finished(steps)));
        thread
    };
    let mut threads = vec![
        sample(
            0,
            "GPUI window demo",
            "Make the window demo open at the right size.",
            agent::SHORT,
            "now",
        ),
        sample(
            1,
            "R5 thread folders",
            "Build the thread folders from R5.",
            agent::SHORT,
            "4m",
        ),
        sample(
            2,
            "Grok ACP check",
            "Check that Grok's ACP handshake works.",
            agent::SHORT,
            "2h",
        ),
        sample(
            3,
            "Wallpaper under the window",
            "Put the wallpaper under the window.",
            agent::SHORT,
            "1d",
        ),
        sample(
            4,
            "LSP code view spike",
            "Try an LSP-backed code view.",
            agent::SHORT,
            "3d",
        ),
    ];
    // One thread is still working, and one waits on you to allow a push.
    threads[1].entries[1] = Entry::Agent(threads[1].turn(agent::LONG));
    let mut asking = threads[2].turn(agent::ASKING);
    while asking.advance() {}
    threads[2].entries[1] = Entry::Agent(asking);
    threads[3].pinned = true;
    threads
}

/// What a tab shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Place {
    /// The composer that starts a new thread.
    Home,
    Thread(ThreadId),
    Settings,
    PullRequests,
    /// One pull request, by its number.
    PullRequest(u32),
}

/// A tab and the places it has been.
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

    /// Goes to `place`, dropping the places ahead of this one. Going where the tab already is changes nothing.
    pub(crate) fn go(&mut self, place: Place) {
        if self.place() == place {
            return;
        }
        self.history.truncate(self.at + 1);
        self.history.push(place);
        self.at += 1;
    }

    /// Shows the place this one replaced in the tab, such as a thread started from home.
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

    /// Forgets a thread that was deleted: its places leave the history, and a tab with nothing left goes home.
    pub(crate) fn forget(&mut self, id: ThreadId) {
        let mut kept: Vec<Place> = Vec::new();
        let mut at = 0;
        for (index, &place) in self.history.iter().enumerate() {
            // Places on either side of a removed one may now sit next to each other twice over.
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
    use super::*;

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
        let threads = samples();
        assert!(threads[1].is_working());
        assert!(threads[2].needs_you());
        assert!(threads[2].is_busy());
        assert!(!threads[0].is_busy());
    }
}
