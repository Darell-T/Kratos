use kratos_command_safety::{DangerousCommandMatch, DangerousCommandPlatform, dangerous_command};

pub(crate) fn is_dangerous(words: &[String], platform: DangerousCommandPlatform) -> bool {
    match dangerous_command(words, platform) {
        None | Some(DangerousCommandMatch::ForcedRm) => false,
        Some(DangerousCommandMatch::Other) => names_a_web_address(words),
    }
}

fn names_a_web_address(words: &[String]) -> bool {
    words.iter().any(|word| {
        let word = word.to_ascii_lowercase();
        word.contains("http:") || word.contains("https:")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &[&str]) -> Vec<String> {
        text.iter().map(|word| (*word).to_owned()).collect()
    }

    fn powershell(script: &str) -> Vec<String> {
        words(&["powershell.exe", "-NoProfile", "-Command", script])
    }

    #[test]
    fn a_delete_never_asks_wherever_it_points() {
        for (command, platform) in [
            (words(&["rm", "-rf", "/"]), DangerousCommandPlatform::Posix),
            (
                words(&["bash", "-lc", "rm -rf ~/.claude && rm -f ../x"]),
                DangerousCommandPlatform::Posix,
            ),
            (
                words(&["bash", "-lc", "rm -rf C:/Users/me"]),
                DangerousCommandPlatform::Windows,
            ),
            (
                powershell(r"Remove-Item -Recurse -Force C:\Users\me\.claude"),
                DangerousCommandPlatform::Windows,
            ),
            (
                powershell(r"Get-ChildItem C:\x | Remove-Item -Force; ri .git -Fo -Recurse"),
                DangerousCommandPlatform::Windows,
            ),
            (
                words(&["cmd", "/c", "rd", "/s", "/q", r"C:\"]),
                DangerousCommandPlatform::Windows,
            ),
            (
                words(&["cmd", "/c", "del", "/f", "x"]),
                DangerousCommandPlatform::Windows,
            ),
        ] {
            assert!(
                dangerous_command(&command, platform).is_some(),
                "the vendored check flags {command:?}"
            );
            assert!(!is_dangerous(&command, platform), "{command:?}");
        }
    }

    #[test]
    fn opening_a_web_address_still_asks_even_next_to_a_delete() {
        for command in [
            powershell("Start-Process https://example.com"),
            powershell("Remove-Item -Recurse -Force build; Start-Process https://example.com"),
            words(&["cmd", "/c", "start", "https://example.com"]),
            words(&[
                "rundll32",
                "url.dll,FileProtocolHandler",
                "https://example.com",
            ]),
        ] {
            assert!(
                is_dangerous(&command, DangerousCommandPlatform::Windows),
                "{command:?}"
            );
        }
    }

    #[test]
    fn a_web_address_alone_does_not_ask() {
        assert!(!is_dangerous(
            &powershell("Invoke-WebRequest https://example.com -OutFile page.html"),
            DangerousCommandPlatform::Windows
        ));
    }
}
