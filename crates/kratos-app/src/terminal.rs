//! A terminal: a shell running in a pseudo-terminal (ConPTY on Windows), whose output alacritty's emulator reads into
//! a grid of cells. This module finds the shells installed here, starts one, turns keys into the bytes a shell
//! expects, and says what color each cell is. The terminal panel draws the grid.

use std::{
    borrow::Cow,
    collections::HashMap,
    env,
    ffi::OsString,
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

use alacritty_terminal::{
    Term,
    event::{Event, EventListener, WindowSize},
    event_loop::{EventLoop, EventLoopSender, Msg},
    grid::Dimensions,
    sync::FairMutex,
    term::{self, Config, TermMode},
    tty,
    vte::ansi::{Color, NamedColor, Rgb},
};
use gpui::{Hsla, Keystroke, Rgba};

/// A shell the panel can start: its name in the panel, and the program and arguments that start it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ShellKind {
    pub(crate) name: &'static str,
    program: PathBuf,
    args: Vec<&'static str>,
}

/// Where to look for shells, so the search can be tested with made-up places.
struct Places {
    path: Option<OsString>,
    system_root: Option<PathBuf>,
    program_files: Vec<PathBuf>,
    login_shell: Option<PathBuf>,
}

/// The shells installed here, the one a new terminal starts first.
pub(crate) fn shells() -> Vec<ShellKind> {
    let places = Places {
        path: env::var_os("PATH"),
        system_root: env::var_os("SystemRoot").map(PathBuf::from),
        program_files: ["ProgramFiles", "ProgramW6432", "LOCALAPPDATA"]
            .into_iter()
            .filter_map(|name| {
                let dir = PathBuf::from(env::var_os(name)?);
                Some(if name == "LOCALAPPDATA" {
                    dir.join("Programs")
                } else {
                    dir
                })
            })
            .collect(),
        login_shell: env::var_os("SHELL").map(PathBuf::from),
    };
    if cfg!(windows) {
        places.windows(|path| path.is_file())
    } else {
        places.unix(|path| path.is_file())
    }
}

impl Places {
    fn on_path(&self, program: &str, exists: &impl Fn(&Path) -> bool) -> Option<PathBuf> {
        self.path
            .iter()
            .flat_map(env::split_paths)
            .map(|dir| dir.join(program))
            .find(|path| exists(path))
    }

    fn windows(&self, exists: impl Fn(&Path) -> bool) -> Vec<ShellKind> {
        let system = self.system_root.as_ref().map(|root| root.join("System32"));
        let in_programs = |relative: &str| {
            self.program_files
                .iter()
                .map(|dir| dir.join(relative))
                .find(|path| exists(path))
        };
        let pwsh = self
            .on_path("pwsh.exe", &exists)
            .or_else(|| in_programs(r"PowerShell\7\pwsh.exe"));
        let windows_powershell = system
            .as_ref()
            .map(|dir| dir.join(r"WindowsPowerShell\v1.0\powershell.exe"))
            .filter(|path| exists(path));
        // Git for Windows puts git.exe in its cmd folder and Bash in its bin folder.
        let git_bash = in_programs(r"Git\bin\bash.exe").or_else(|| {
            let git = self.on_path("git.exe", &exists)?;
            let bash = git.parent()?.parent()?.join(r"bin\bash.exe");
            exists(&bash).then_some(bash)
        });
        let wsl = system
            .as_ref()
            .map(|dir| dir.join("wsl.exe"))
            .filter(|path| exists(path));
        let cmd = system
            .as_ref()
            .map(|dir| dir.join("cmd.exe"))
            .filter(|path| exists(path));
        [
            pwsh.map(|program| shell("PowerShell", program, &["-NoLogo"])),
            windows_powershell.map(|program| shell("Windows PowerShell", program, &["-NoLogo"])),
            git_bash.map(|program| shell("Git Bash", program, &["--login", "-i"])),
            wsl.map(|program| shell("WSL", program, &[])),
            cmd.map(|program| shell("Command Prompt", program, &[])),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    fn unix(&self, exists: impl Fn(&Path) -> bool) -> Vec<ShellKind> {
        let mut found: Vec<ShellKind> = Vec::new();
        let login = self
            .login_shell
            .iter()
            .filter(|&path| exists(path))
            .cloned();
        let known = ["zsh", "bash", "fish"]
            .into_iter()
            .filter_map(|name| self.on_path(name, &exists));
        for program in login.chain(known) {
            let Some(name) = unix_name(&program) else {
                continue;
            };
            if found.iter().all(|shell| shell.name != name) {
                found.push(shell(name, program, &["-l"]));
            }
        }
        found
    }
}

fn shell(name: &'static str, program: PathBuf, args: &[&'static str]) -> ShellKind {
    ShellKind {
        name,
        program,
        args: args.to_vec(),
    }
}

fn unix_name(program: &Path) -> Option<&'static str> {
    match program.file_name()?.to_str()? {
        "zsh" => Some("zsh"),
        "bash" => Some("bash"),
        "fish" => Some("fish"),
        "sh" => Some("sh"),
        _ => None,
    }
}

/// The grid's size in cells, and one cell's size in whole pixels, which some programs ask for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GridSize {
    pub(crate) columns: u16,
    pub(crate) lines: u16,
    pub(crate) cell_width: u16,
    pub(crate) cell_height: u16,
}

impl GridSize {
    fn window(self) -> WindowSize {
        WindowSize {
            num_lines: self.lines,
            num_cols: self.columns,
            cell_width: self.cell_width,
            cell_height: self.cell_height,
        }
    }
}

impl Dimensions for GridSize {
    fn total_lines(&self) -> usize {
        self.screen_lines()
    }

    fn screen_lines(&self) -> usize {
        usize::from(self.lines)
    }

    fn columns(&self) -> usize {
        usize::from(self.columns)
    }
}

/// Hands the emulator's events to the window, which waits on the other end of the channel.
#[derive(Clone)]
pub(crate) struct Listener(async_channel::Sender<Event>);

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        // The window only stops listening once the terminal is gone, so a failed send has no one to tell.
        self.0.try_send(event).ok();
    }
}

/// A running shell: the emulator's grid, shared with the thread that reads the shell's output, and the line to the
/// shell's input.
pub(crate) struct Session {
    pub(crate) term: Arc<FairMutex<Term<Listener>>>,
    input: EventLoopSender,
    size: GridSize,
}

impl Session {
    /// Starts `kind` in `folder`. Its events, such as new output, arrive on the returned channel.
    pub(crate) fn start(
        kind: &ShellKind,
        folder: &Path,
        size: GridSize,
    ) -> io::Result<(Self, async_channel::Receiver<Event>)> {
        let options = tty::Options {
            shell: Some(tty::Shell::new(
                kind.program.to_string_lossy().into_owned(),
                kind.args.iter().map(|arg| (*arg).to_owned()).collect(),
            )),
            working_directory: Some(folder.to_owned()),
            drain_on_exit: true,
            env: HashMap::from([
                ("TERM".to_owned(), "xterm-256color".to_owned()),
                ("COLORTERM".to_owned(), "truecolor".to_owned()),
                ("TERM_PROGRAM".to_owned(), "Kratos".to_owned()),
            ]),
            #[cfg(windows)]
            escape_args: true,
        };
        let pty = tty::new(&options, size.window(), 0)?;
        let (sender, events) = async_channel::unbounded();
        let listener = Listener(sender);
        let term = Arc::new(FairMutex::new(Term::new(
            Config::default(),
            &size,
            listener.clone(),
        )));
        let event_loop = EventLoop::new(term.clone(), listener, pty, true, false)?;
        let input = event_loop.channel();
        event_loop.spawn();
        Ok((Self { term, input, size }, events))
    }

    /// Sends bytes to the shell as if typed.
    pub(crate) fn write(&self, bytes: impl Into<Cow<'static, [u8]>>) {
        // Fails only once the shell has exited, when there is nothing left to type into.
        self.input.send(Msg::Input(bytes.into())).ok();
    }

    /// Fits the grid and the shell to `size`, if it changed.
    pub(crate) fn resize(&mut self, size: GridSize) {
        if size == self.size || size.columns == 0 || size.lines == 0 {
            return;
        }
        self.size = size;
        self.term.lock().resize(size);
        self.input.send(Msg::Resize(size.window())).ok();
    }

    /// Pastes `text`, marked as a paste when the shell asked for that, so it is not run line by line.
    pub(crate) fn paste(&self, text: &str) {
        let text = text.replace("\r\n", "\r").replace('\n', "\r");
        let bracketed = self.term.lock().mode().contains(TermMode::BRACKETED_PASTE);
        let bytes = if bracketed {
            format!("\x1b[200~{}\x1b[201~", text.replace('\x1b', ""))
        } else {
            text
        };
        self.write(bytes.into_bytes());
    }

    /// Answers what the emulator asks the window for: replies the shell is waiting on.
    pub(crate) fn answer(&self, event: &Event, ansi: &[Hsla; 16]) {
        match event {
            Event::PtyWrite(text) => self.write(text.clone().into_bytes()),
            Event::TextAreaSizeRequest(format) => {
                self.write(format(self.size.window()).into_bytes())
            }
            Event::ColorRequest(index, format) => {
                let colors = *self.term.lock().colors();
                let rgba = Rgba::from(color(Color::Indexed(*index as u8), &colors, ansi));
                let channel = |value: f32| (value * 255.).round() as u8;
                let rgb = Rgb {
                    r: channel(rgba.r),
                    g: channel(rgba.g),
                    b: channel(rgba.b),
                };
                self.write(format(rgb).into_bytes());
            }
            _ => {}
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.input.send(Msg::Shutdown).ok();
    }
}

/// The color a cell's foreground or background is drawn in, from the shell's own colors where it set them and the
/// theme's sixteen otherwise.
pub(crate) fn color(color: Color, colors: &term::color::Colors, ansi: &[Hsla; 16]) -> Hsla {
    match color {
        Color::Spec(rgb) => from_rgb(rgb),
        Color::Indexed(index) => colors[usize::from(index)]
            .map(from_rgb)
            .unwrap_or_else(|| indexed(index, ansi)),
        Color::Named(named) => colors[named]
            .map(from_rgb)
            .unwrap_or_else(|| named_color(named, ansi)),
    }
}

fn from_rgb(rgb: Rgb) -> Hsla {
    Rgba {
        r: f32::from(rgb.r) / 255.,
        g: f32::from(rgb.g) / 255.,
        b: f32::from(rgb.b) / 255.,
        a: 1.,
    }
    .into()
}

/// The 256-color palette: the sixteen, a 6×6×6 color cube, then 24 grays.
fn indexed(index: u8, ansi: &[Hsla; 16]) -> Hsla {
    match index {
        0..16 => ansi[usize::from(index)],
        16..232 => {
            let level = |step: u8| if step == 0 { 0 } else { 55 + step * 40 };
            let cube = index - 16;
            from_rgb(Rgb {
                r: level(cube / 36),
                g: level(cube / 6 % 6),
                b: level(cube % 6),
            })
        }
        _ => {
            let gray = 8 + (index - 232) * 10;
            from_rgb(Rgb {
                r: gray,
                g: gray,
                b: gray,
            })
        }
    }
}

fn named_color(named: NamedColor, ansi: &[Hsla; 16]) -> Hsla {
    let index = named as usize;
    match named {
        NamedColor::Foreground | NamedColor::BrightForeground | NamedColor::Cursor => {
            crate::theme::text().into()
        }
        NamedColor::DimForeground => crate::theme::text_muted().into(),
        NamedColor::Background => gpui::transparent_black(),
        _ if index < 16 => ansi[index],
        // The dim eight follow the cursor in the list and are the normal eight, faded.
        _ => ansi[index - NamedColor::DimBlack as usize].opacity(0.7),
    }
}

/// What a key pressed in the terminal does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Press {
    /// Ctrl+` belongs to the window, which shows and hides the terminal.
    Window,
    /// Ctrl+Shift+C always; Ctrl+C only while text is selected, since otherwise it interrupts the shell.
    Copy,
    /// Ctrl+V or Shift+Insert.
    Paste,
    /// Ctrl+Shift+F opens the search. Plain Ctrl+F stays with the shell, where it moves the cursor forward.
    Find,
    /// A character typed with no Ctrl or Alt. It reaches the shell through the window's text input, where an input
    /// method can first compose it, as Chinese, Japanese and Korean typing needs.
    Text,
    /// Everything else goes to the shell.
    Shell,
}

impl Press {
    pub(crate) fn of(keystroke: &Keystroke, selected: bool) -> Self {
        let held = &keystroke.modifiers;
        match (keystroke.key.as_str(), held.control, held.shift) {
            ("`", true, _) => Self::Window,
            ("c", true, true) => Self::Copy,
            ("c", true, false) if selected => Self::Copy,
            ("v", true, _) | ("insert", _, true) => Self::Paste,
            ("f", true, true) => Self::Find,
            _ if typed(keystroke) => Self::Text,
            _ => Self::Shell,
        }
    }
}

/// Whether `keystroke` types a character. Enter and Tab carry one on some systems but stay keys, since a shell wants
/// the key's own code for them.
fn typed(keystroke: &Keystroke) -> bool {
    let held = &keystroke.modifiers;
    let text = keystroke.key_char.as_deref().unwrap_or_default();
    !text.is_empty()
        && !text.chars().any(char::is_control)
        && !(held.control || held.alt || held.platform)
}

/// The bytes a keystroke sends to the shell, or `None` when the terminal leaves the key to the window.
pub(crate) fn encode(keystroke: &Keystroke, mode: TermMode) -> Option<Cow<'static, [u8]>> {
    let modifiers = &keystroke.modifiers;
    if modifiers.platform {
        return None;
    }
    if let Some(bytes) = named_key(keystroke, mode) {
        return Some(bytes);
    }
    if modifiers.control {
        let byte = control_byte(&keystroke.key)?;
        return Some(with_alt(vec![byte], modifiers.alt));
    }
    let text = keystroke.key_char.as_ref()?;
    Some(with_alt(text.as_bytes().to_vec(), modifiers.alt))
}

fn with_alt(mut bytes: Vec<u8>, alt: bool) -> Cow<'static, [u8]> {
    if alt {
        bytes.insert(0, 0x1b);
    }
    bytes.into()
}

/// The xterm modifier number for keys that take one: 1 plus shift 1, alt 2 and control 4.
fn modifier_code(keystroke: &Keystroke) -> u8 {
    let modifiers = &keystroke.modifiers;
    1 + u8::from(modifiers.shift) + 2 * u8::from(modifiers.alt) + 4 * u8::from(modifiers.control)
}

fn named_key(keystroke: &Keystroke, mode: TermMode) -> Option<Cow<'static, [u8]>> {
    let modifiers = &keystroke.modifiers;
    let code = modifier_code(keystroke);
    let app_cursor = mode.contains(TermMode::APP_CURSOR);
    let text: Cow<'static, str> = match keystroke.key.as_str() {
        "enter" => (if modifiers.alt { "\x1b\r" } else { "\r" }).into(),
        "backspace" if modifiers.control => "\x08".into(),
        "backspace" if modifiers.alt => "\x1b\x7f".into(),
        "backspace" => "\x7f".into(),
        "tab" if modifiers.shift => "\x1b[Z".into(),
        "tab" => "\t".into(),
        "escape" => "\x1b".into(),
        "space" if modifiers.control => "\x00".into(),
        key @ ("up" | "down" | "right" | "left" | "home" | "end") => {
            let letter = match key {
                "up" => 'A',
                "down" => 'B',
                "right" => 'C',
                "left" => 'D',
                "home" => 'H',
                _ => 'F',
            };
            if code > 1 {
                format!("\x1b[1;{code}{letter}").into()
            } else if app_cursor {
                format!("\x1bO{letter}").into()
            } else {
                format!("\x1b[{letter}").into()
            }
        }
        key @ ("insert" | "delete" | "pageup" | "pagedown") => {
            let number = match key {
                "insert" => 2,
                "delete" => 3,
                "pageup" => 5,
                _ => 6,
            };
            if code > 1 {
                format!("\x1b[{number};{code}~").into()
            } else {
                format!("\x1b[{number}~").into()
            }
        }
        key => return function_key(key, code),
    };
    Some(Cow::Owned(text.into_owned().into_bytes()))
}

fn function_key(key: &str, code: u8) -> Option<Cow<'static, [u8]>> {
    let number: u8 = key.strip_prefix('f')?.parse().ok()?;
    let text = match number {
        1..=4 => {
            let letter = char::from(b'P' + number - 1);
            if code > 1 {
                format!("\x1b[1;{code}{letter}")
            } else {
                format!("\x1bO{letter}")
            }
        }
        5..=12 => {
            let id = [15, 17, 18, 19, 20, 21, 23, 24][usize::from(number - 5)];
            if code > 1 {
                format!("\x1b[{id};{code}~")
            } else {
                format!("\x1b[{id}~")
            }
        }
        _ => return None,
    };
    Some(Cow::Owned(text.into_bytes()))
}

/// The control character Ctrl and `key` make: Ctrl+A is 1 through Ctrl+Z at 26, and a few marks reach the rest.
fn control_byte(key: &str) -> Option<u8> {
    let mut chars = key.chars();
    let (Some(only), None) = (chars.next(), chars.next()) else {
        return None;
    };
    match only.to_ascii_lowercase() {
        letter @ 'a'..='z' => Some(letter as u8 - b'a' + 1),
        '@' | '2' => Some(0),
        '[' | '3' => Some(0x1b),
        '\\' | '4' => Some(0x1c),
        ']' | '5' => Some(0x1d),
        '^' | '6' => Some(0x1e),
        '_' | '-' | '7' => Some(0x1f),
        '8' | '?' => Some(0x7f),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(text: &str) -> Keystroke {
        Keystroke::parse(text).expect("a valid keystroke")
    }

    fn sent(text: &str, mode: TermMode) -> Option<Vec<u8>> {
        encode(&key(text), mode).map(Cow::into_owned)
    }

    #[test]
    fn ctrl_c_copies_only_a_selection_and_otherwise_interrupts_the_shell() {
        let pressed = |text: &str, selected| Press::of(&Keystroke::parse(text).unwrap(), selected);
        assert_eq!(pressed("ctrl-c", false), Press::Shell);
        assert_eq!(pressed("ctrl-c", true), Press::Copy);
        assert_eq!(pressed("ctrl-shift-c", false), Press::Copy);
        assert_eq!(pressed("ctrl-v", false), Press::Paste);
        assert_eq!(pressed("shift-insert", false), Press::Paste);
        assert_eq!(pressed("ctrl-`", false), Press::Window);
        assert_eq!(pressed("ctrl-shift-f", false), Press::Find);
        assert_eq!(pressed("ctrl-f", false), Press::Shell);
        assert_eq!(pressed("v", false), Press::Shell);
        let mut typed = key("v");
        typed.key_char = Some("v".into());
        assert_eq!(Press::of(&typed, false), Press::Text);
        typed.modifiers.alt = true;
        assert_eq!(Press::of(&typed, false), Press::Shell, "Alt+v sends ESC v");
        let mut enter = key("enter");
        enter.key_char = Some(
            "
"
            .into(),
        );
        assert_eq!(
            Press::of(&enter, false),
            Press::Shell,
            "Enter sends its key code"
        );
    }

    #[test]
    fn typing_sends_the_characters_and_control_letters_send_control_codes() {
        let mut typed = key("a");
        typed.key_char = Some("a".into());
        assert_eq!(encode(&typed, TermMode::NONE).as_deref(), Some(&b"a"[..]));
        assert_eq!(sent("ctrl-c", TermMode::NONE), Some(vec![3]));
        assert_eq!(sent("ctrl-z", TermMode::NONE), Some(vec![26]));
        assert_eq!(sent("ctrl-alt-a", TermMode::NONE), Some(vec![0x1b, 1]));
        assert_eq!(sent("enter", TermMode::NONE), Some(b"\r".to_vec()));
        assert_eq!(sent("backspace", TermMode::NONE), Some(vec![0x7f]));
    }

    #[test]
    fn arrows_follow_the_cursor_mode_and_carry_modifiers() {
        assert_eq!(sent("up", TermMode::NONE), Some(b"\x1b[A".to_vec()));
        assert_eq!(sent("up", TermMode::APP_CURSOR), Some(b"\x1bOA".to_vec()));
        assert_eq!(
            sent("ctrl-left", TermMode::NONE),
            Some(b"\x1b[1;5D".to_vec())
        );
        assert_eq!(sent("delete", TermMode::NONE), Some(b"\x1b[3~".to_vec()));
        assert_eq!(sent("f5", TermMode::NONE), Some(b"\x1b[15~".to_vec()));
        assert_eq!(sent("f1", TermMode::NONE), Some(b"\x1bOP".to_vec()));
    }

    #[test]
    fn keys_with_the_platform_key_stay_with_the_window() {
        assert_eq!(sent("cmd-c", TermMode::NONE), None);
    }

    // The test uses Windows paths. On Unix the drive letter's colon would split PATH.
    #[cfg(windows)]
    #[test]
    fn the_shells_found_on_windows_come_in_order_and_skip_what_is_missing() {
        let places = Places {
            path: Some(env::join_paths([Path::new(r"C:\Git\cmd")]).unwrap()),
            system_root: Some(PathBuf::from(r"C:\Windows")),
            program_files: vec![PathBuf::from(r"C:\Program Files")],
            login_shell: None,
        };
        let installed = [
            r"C:\Git\cmd\git.exe",
            r"C:\Git\bin\bash.exe",
            r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
            r"C:\Windows\System32\cmd.exe",
        ];
        let found = places.windows(|path| installed.iter().any(|each| Path::new(each) == path));
        let names: Vec<_> = found.iter().map(|shell| shell.name).collect();
        assert_eq!(names, ["Windows PowerShell", "Git Bash", "Command Prompt"]);
        assert_eq!(found[1].program, PathBuf::from(r"C:\Git\bin\bash.exe"));
    }

    #[test]
    fn the_login_shell_comes_first_on_unix_and_is_not_listed_twice() {
        let places = Places {
            path: Some(env::join_paths([Path::new("/bin")]).unwrap()),
            system_root: None,
            program_files: Vec::new(),
            login_shell: Some(PathBuf::from("/bin/zsh")),
        };
        let found =
            places.unix(|path| path == Path::new("/bin/zsh") || path == Path::new("/bin/bash"));
        let names: Vec<_> = found.iter().map(|shell| shell.name).collect();
        assert_eq!(names, ["zsh", "bash"]);
    }

    #[test]
    fn the_256_colors_are_the_theme_then_a_cube_then_grays() {
        let ansi = crate::code::CodeStyle::kratos(crate::theme::Appearance::Dark).ansi;
        assert_eq!(indexed(3, &ansi), ansi[3]);
        assert_eq!(
            Rgba::from(indexed(16, &ansi)),
            Rgba::from(from_rgb(Rgb { r: 0, g: 0, b: 0 }))
        );
        assert_eq!(
            Rgba::from(indexed(231, &ansi)),
            Rgba::from(from_rgb(Rgb {
                r: 255,
                g: 255,
                b: 255
            }))
        );
        assert_eq!(
            Rgba::from(indexed(232, &ansi)),
            Rgba::from(from_rgb(Rgb { r: 8, g: 8, b: 8 }))
        );
    }
}
