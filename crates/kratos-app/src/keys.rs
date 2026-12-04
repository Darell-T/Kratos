//! The window's keyboard shortcuts: the actions they run, the keys bound to them, and the names shown for them.

use gpui::{App, KeyBinding, actions};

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
    ]
);

/// Each shortcut: its keys as GPUI reads them, then as people read them, and what it does. "secondary" is Cmd on a
/// Mac and Ctrl elsewhere.
pub(crate) const SHORTCUTS: [(&str, &str, &str); 11] = [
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
];

/// Keys the composer reads itself rather than through a binding, since its text box would take them first.
pub(crate) const COMPOSER_SHORTCUTS: [(&str, &str); 1] =
    [("Shift Tab", "Turn plan mode on or off, in the composer")];

pub(crate) fn bind(cx: &mut App) {
    let [
        n,
        t,
        w,
        k,
        b,
        terminal,
        details,
        back,
        forward,
        settings,
        changes,
    ] = SHORTCUTS.map(|(keys, ..)| keys);
    cx.bind_keys([
        KeyBinding::new(n, NewThread, context(n)),
        KeyBinding::new(t, NewTab, context(t)),
        KeyBinding::new(w, CloseTab, context(w)),
        KeyBinding::new(k, OpenPalette, context(k)),
        KeyBinding::new(b, ToggleSidebar, context(b)),
        KeyBinding::new(terminal, ToggleTerminal, None),
        KeyBinding::new(details, ToggleDetails, context(details)),
        KeyBinding::new(back, GoBack, context(back)),
        KeyBinding::new(forward, GoForward, context(forward)),
        KeyBinding::new(settings, OpenSettings, context(settings)),
        KeyBinding::new(changes, ViewChanges, context(changes)),
    ]);
}

/// Where a shortcut works. Shells read Ctrl and Alt keys (Ctrl+W deletes a word, Alt+Left moves back one), so a
/// shortcut on those keys leaves the terminal alone. A Mac's Cmd keys never reach a shell, so they work there too.
fn context(keys: &str) -> Option<&'static str> {
    let shell_reads =
        keys.starts_with("alt") || (keys.starts_with("secondary") && !cfg!(target_os = "macos"));
    shell_reads.then_some("!Terminal")
}

/// The name people read for the shortcut that does `what`, with the Mac's ⌘ where it applies.
pub(crate) fn label(what: &str) -> &'static str {
    let found = SHORTCUTS
        .iter()
        .find(|(_, _, does)| *does == what)
        .map_or("", |(_, shown, _)| *shown);
    if cfg!(target_os = "macos") {
        match found {
            "Ctrl N" => "⌘N",
            "Ctrl T" => "⌘T",
            "Ctrl W" => "⌘W",
            "Ctrl K" => "⌘K",
            "Ctrl B" => "⌘B",
            "Ctrl ," => "⌘,",
            other => other,
        }
    } else {
        found
    }
}
