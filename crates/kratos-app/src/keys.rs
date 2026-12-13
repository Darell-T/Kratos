use gpui::{App, KeyBinding, actions};

use crate::{assets::Icon, palette};

actions!(
    kratos,
    [
        NewThread,
        NewTab,
        CloseTab,
        OpenPalette,
        ToggleSidebar,
        ToggleTerminal,
        ToggleDetails,
        GoBack,
        GoForward,
        OpenSettings,
        ViewChanges,
        FocusNext,
        FocusPrevious,
        ToggleFullscreen,
    ]
);

pub(crate) const SHORTCUTS: [(&str, &str, &str); 12] = [
    ("secondary-n", "Ctrl N", "New thread"),
    ("secondary-t", "Ctrl T", "New tab"),
    ("secondary-w", "Ctrl W", "Close tab"),
    ("secondary-k", "Ctrl K", "Search threads, files and actions"),
    ("secondary-b", "Ctrl B", "Show or hide the sidebar"),
    ("ctrl-`", "Ctrl `", "Show or hide the terminal"),
    (
        "secondary-alt-b",
        "Ctrl Alt B",
        "Show or hide the session card",
    ),
    ("alt-left", "Alt ←", "Back"),
    ("alt-right", "Alt →", "Forward"),
    ("secondary-,", "Ctrl ,", "Settings"),
    (
        "secondary-shift-g",
        "Ctrl Shift G",
        "Review and commit changes",
    ),
    ("f11", "F11", "Full screen"),
];

pub(crate) const COMPOSER_SHORTCUTS: [(&str, &str); 1] =
    [("Shift Tab", "Turn plan mode on or off, in the composer")];

pub(crate) fn bind(cx: &mut App) {
    let [
        new_thread,
        new_tab,
        close_tab,
        open_palette,
        toggle_sidebar,
        toggle_terminal,
        toggle_details,
        go_back,
        go_forward,
        open_settings,
        view_changes,
        toggle_fullscreen,
    ] = SHORTCUTS.map(|(binding, ..)| binding);
    cx.bind_keys([
        KeyBinding::new(new_thread, NewThread, binding_context(new_thread)),
        KeyBinding::new(new_tab, NewTab, binding_context(new_tab)),
        KeyBinding::new(close_tab, CloseTab, binding_context(close_tab)),
        KeyBinding::new(open_palette, OpenPalette, binding_context(open_palette)),
        KeyBinding::new(
            toggle_sidebar,
            ToggleSidebar,
            binding_context(toggle_sidebar),
        ),
        KeyBinding::new(toggle_terminal, ToggleTerminal, None),
        KeyBinding::new(
            toggle_details,
            ToggleDetails,
            binding_context(toggle_details),
        ),
        KeyBinding::new(go_back, GoBack, binding_context(go_back)),
        KeyBinding::new(go_forward, GoForward, binding_context(go_forward)),
        KeyBinding::new(open_settings, OpenSettings, binding_context(open_settings)),
        KeyBinding::new(view_changes, ViewChanges, binding_context(view_changes)),
        KeyBinding::new(toggle_fullscreen, ToggleFullscreen, None),
        KeyBinding::new("tab", FocusNext, Some("!Terminal")),
        KeyBinding::new("shift-tab", FocusPrevious, Some("!Terminal")),
    ]);
}

fn binding_context(keys: &str) -> Option<&'static str> {
    let terminal_uses_key =
        keys.starts_with("alt") || (keys.starts_with("secondary") && !cfg!(target_os = "macos"));
    terminal_uses_key.then_some("!Terminal")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TabCommand {
    New,
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HistoryStep {
    Back,
    Forward,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PaneCommand {
    Sidebar,
    Terminal,
    Details,
    Code,
    Changes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AppCommand {
    NewThread,
    NewTeam,
    OpenPalette,
    Settings,
    Fullscreen,
    Tab(TabCommand),
    History(HistoryStep),
    Pane(PaneCommand),
}

pub(crate) struct PaletteEntry {
    pub(crate) icon: Icon,
    pub(crate) label: &'static str,
    pub(crate) run: palette::Run,
    pub(crate) command: AppCommand,
}

pub(crate) fn palette_entries() -> [PaletteEntry; 9] {
    [
        PaletteEntry {
            icon: Icon::PEN,
            label: "New thread",
            run: palette::Run::NewThread,
            command: AppCommand::NewThread,
        },
        PaletteEntry {
            icon: Icon::PLUS,
            label: "New tab",
            run: palette::Run::NewTab,
            command: AppCommand::Tab(TabCommand::New),
        },
        PaletteEntry {
            icon: Icon::USERS,
            label: "New team",
            run: palette::Run::NewTeam,
            command: AppCommand::NewTeam,
        },
        PaletteEntry {
            icon: Icon::TERMINAL,
            label: "Show or hide the terminal",
            run: palette::Run::ToggleTerminal,
            command: AppCommand::Pane(PaneCommand::Terminal),
        },
        PaletteEntry {
            icon: Icon::PANEL_LEFT,
            label: "Show or hide the sidebar",
            run: palette::Run::ToggleSidebar,
            command: AppCommand::Pane(PaneCommand::Sidebar),
        },
        PaletteEntry {
            icon: Icon::DETAILS,
            label: "Show or hide the session card",
            run: palette::Run::ToggleDetails,
            command: AppCommand::Pane(PaneCommand::Details),
        },
        PaletteEntry {
            icon: Icon::FILE,
            label: "View code",
            run: palette::Run::ViewCode,
            command: AppCommand::Pane(PaneCommand::Code),
        },
        PaletteEntry {
            icon: Icon::BRANCH,
            label: "Review and commit changes",
            run: palette::Run::ViewChanges,
            command: AppCommand::Pane(PaneCommand::Changes),
        },
        PaletteEntry {
            icon: Icon::SETTINGS,
            label: "Settings",
            run: palette::Run::Settings,
            command: AppCommand::Settings,
        },
    ]
}

pub(crate) fn app_command(run: &palette::Run) -> Option<AppCommand> {
    palette_entries()
        .into_iter()
        .find(|entry| &entry.run == run)
        .map(|entry| entry.command)
}

pub(crate) fn label(description: &str) -> &'static str {
    const MAC_LABELS: [(&str, &str); 6] = [
        ("Ctrl N", "⌘N"),
        ("Ctrl T", "⌘T"),
        ("Ctrl W", "⌘W"),
        ("Ctrl K", "⌘K"),
        ("Ctrl B", "⌘B"),
        ("Ctrl ,", "⌘,"),
    ];
    let display = SHORTCUTS
        .iter()
        .find(|(_, _, text)| *text == description)
        .map_or("", |(_, display, _)| *display);
    if !cfg!(target_os = "macos") {
        return display;
    }
    MAC_LABELS
        .iter()
        .find(|(plain, _)| *plain == display)
        .map_or(display, |(_, mac)| *mac)
}

#[cfg(test)]
mod tests {
    use gpui::{KeyContext, Keystroke, TestAppContext};

    use super::*;

    fn binds_action<A: gpui::Action>(
        cx: &mut TestAppContext,
        keys: &str,
        contexts: &[&str],
    ) -> bool {
        cx.update(|cx| {
            bind(cx);
            let stack: Vec<KeyContext> = contexts
                .iter()
                .map(|context| KeyContext::parse(context).expect("valid key context"))
                .collect();
            let keystroke = Keystroke::parse(keys).expect("valid keystroke");
            let (bindings, _) = cx
                .key_bindings()
                .borrow()
                .bindings_for_input(&[keystroke], &stack);
            bindings
                .first()
                .is_some_and(|binding| binding.action().as_any().is::<A>())
        })
    }

    #[gpui::test]
    fn focus_and_fullscreen_bindings_respect_terminal_context(cx: &mut TestAppContext) {
        assert!(binds_action::<FocusNext>(cx, "tab", &["Kratos"]));
        assert!(binds_action::<FocusPrevious>(cx, "shift-tab", &["Kratos"]));
        assert!(!binds_action::<FocusNext>(
            cx,
            "tab",
            &["Kratos", "Terminal"]
        ));
        assert!(binds_action::<ToggleFullscreen>(
            cx,
            "f11",
            &["Kratos", "Terminal"]
        ));
        assert!(!binds_action::<FocusPrevious>(
            cx,
            "shift-tab",
            &["Kratos", "Terminal"]
        ));
    }
}
