//! Copying text to the owner's clipboard, also over ssh: the text goes to the terminal as an
//! OSC 52 sequence (the terminal on the owner's side sets its clipboard), wrapped for tmux
//! when `TMUX` is set, and `pbcopy` runs too when the app is on a local Mac. Only links and
//! commands go through here, never a secret.

use base64::Engine;
use std::io::Write;

/// The most text one copy takes (bytes); more is refused.
pub const MAX_COPY: usize = 8 * 1024;

/// The OSC 52 bytes that put `text` on the clipboard of the terminal that shows them, or
/// `None` when `text` is over [`MAX_COPY`]. With `tmux` the sequence is wrapped for tmux's
/// passthrough (`ESC P tmux; ... ESC \`, each `ESC` inside doubled).
pub fn osc52(text: &str, tmux: bool) -> Option<Vec<u8>> {
    if text.len() > MAX_COPY {
        return None;
    }
    let b64 = base64::engine::general_purpose::STANDARD.encode(text);
    let osc = format!("\x1b]52;c;{b64}\x07");
    Some(if tmux {
        format!("\x1bPtmux;{}\x1b\\", osc.replace('\x1b', "\x1b\x1b")).into_bytes()
    } else {
        osc.into_bytes()
    })
}

fn set(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|v| !v.is_empty())
}

/// Whether the app runs in an ssh session (`SSH_CONNECTION` or `SSH_TTY` set).
pub fn over_ssh() -> bool {
    set("SSH_CONNECTION") || set("SSH_TTY")
}

/// Whether `pbcopy` also gets the text: a local Mac, not an ssh session.
pub fn uses_pbcopy() -> bool {
    cfg!(target_os = "macos") && !over_ssh()
}

/// The toast after a copy: OSC 52 gives no answer, so only `pbcopy` says `copied` for sure.
pub fn done_word() -> &'static str {
    if uses_pbcopy() {
        "copied"
    } else {
        "copied (if your terminal allows it)"
    }
}

/// This computer's name in an ssh session (for `o opens it on <name>`), else `None`.
pub fn ssh_host() -> Option<&'static str> {
    static HOST: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    if !over_ssh() {
        return None;
    }
    Some(HOST.get_or_init(|| {
        std::process::Command::new("hostname")
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .ok()
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| std::env::var("HOSTNAME").ok().filter(|s| !s.is_empty()))
            .unwrap_or_else(|| "the far computer".into())
    }))
}

/// Write the OSC 52 sequence for `text` to `out` (the terminal writer, between two frames).
/// A text over [`MAX_COPY`] writes nothing and gives an error.
pub fn write_osc52<W: Write>(out: &mut W, text: &str) -> std::io::Result<()> {
    let bytes = osc52(text, set("TMUX")).ok_or_else(|| std::io::Error::other("too long"))?;
    out.write_all(&bytes)?;
    out.flush()
}

/// `pbcopy` with `text` on its stdin (blocking: call it off the UI loop).
pub fn pbcopy(text: &str) {
    let Ok(mut child) = std::process::Command::new("pbcopy")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    else {
        return;
    };
    if let Some(mut i) = child.stdin.take() {
        let _ = i.write_all(text.as_bytes());
    }
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn osc52_is_base64_between_the_markers() {
        assert_eq!(osc52("hi", false).unwrap(), b"\x1b]52;c;aGk=\x07".to_vec());
    }

    #[test]
    fn tmux_wraps_it_with_the_escape_doubled() {
        assert_eq!(
            osc52("hi", true).unwrap(),
            b"\x1bPtmux;\x1b\x1b]52;c;aGk=\x07\x1b\\".to_vec()
        );
    }

    #[test]
    fn more_than_the_limit_is_refused() {
        assert!(osc52(&"a".repeat(MAX_COPY), false).is_some());
        assert!(osc52(&"a".repeat(MAX_COPY + 1), false).is_none());
        let mut v = vec![];
        assert!(write_osc52(&mut v, &"a".repeat(MAX_COPY + 1)).is_err());
        assert!(v.is_empty());
    }

    #[test]
    fn write_osc52_writes_the_sequence() {
        let mut v = vec![];
        write_osc52(&mut v, "hi").unwrap();
        assert!(v.windows(5).any(|w| w == b"aGk=\x07") || v.ends_with(b"\x1b\\"));
    }
}
