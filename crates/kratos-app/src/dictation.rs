//! Speaking a message instead of typing it, through the operating system's own voice typing.

/// Whether Kratos can start this operating system's voice typing. Only Windows for now: its voice typing opens with
/// a key press, where macOS and Linux need more than that.
pub(crate) const AVAILABLE: bool = cfg!(windows);

/// Opens voice typing for the text box that has focus, by pressing Win+H: the same as the user pressing it.
#[cfg(windows)]
pub(crate) fn start() {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput, VK_H, VK_LWIN,
    };

    let key = |key, up| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: key,
                wScan: 0,
                dwFlags: if up { KEYEVENTF_KEYUP } else { 0 },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let presses = [
        key(VK_LWIN, false),
        key(VK_H, false),
        key(VK_H, true),
        key(VK_LWIN, true),
    ];
    #[allow(unsafe_code, reason = "SendInput has no safe wrapper")]
    // SAFETY: the pointer and count describe `presses`, which outlives the call, and the size is that of one INPUT.
    unsafe {
        SendInput(
            presses.len() as u32,
            presses.as_ptr(),
            size_of::<INPUT>() as i32,
        );
    }
}

#[cfg(not(windows))]
pub(crate) fn start() {}
