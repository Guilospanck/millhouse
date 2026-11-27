//! The owner's clipboard, for pasting an image into the agent's session. Claude Code runs
//! in the sandbox and cannot see the Mac's clipboard, so the terminal app reads it.

use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// How long reading the clipboard may take.
const READ_LIMIT: Duration = Duration::from_secs(5);

pub trait Clipboard {
    /// The PNG on the clipboard, if it holds an image. Blocking: call it off the UI loop.
    fn image(&self) -> Option<Vec<u8>>;
}

/// The macOS clipboard, read with `osascript`; nothing anywhere else.
#[derive(Clone, Copy)]
pub struct MacClipboard;

impl Clipboard for MacClipboard {
    fn image(&self) -> Option<Vec<u8>> {
        if !cfg!(target_os = "macos") {
            return None;
        }
        let mut cmd = Command::new("osascript");
        cmd.args(["-e", "the clipboard as «class PNGf»"]);
        decode_png_reply(&run_limited(cmd, READ_LIMIT)?)
    }
}

/// Run `cmd`, kill it after `limit`, and give its output when it exits with success.
fn run_limited(mut cmd: Command, limit: Duration) -> Option<String> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut out = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = out.read_to_string(&mut s);
        s
    });
    let start = Instant::now();
    let ok = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st.success(),
            Ok(None) if start.elapsed() < limit => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break false;
            }
        }
    };
    let text = reader.join().ok()?;
    ok.then_some(text)
}

/// The bytes of osascript's `«data PNGf89504E47…»` reply.
pub fn decode_png_reply(reply: &str) -> Option<Vec<u8>> {
    let hex = reply
        .trim()
        .strip_prefix("«data PNGf")?
        .strip_suffix('»')?
        .as_bytes();
    if hex.is_empty() || hex.len() % 2 != 0 {
        return None;
    }
    let nibble = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    hex.chunks(2)
        .map(|p| Some(nibble(p[0])? << 4 | nibble(p[1])?))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_reply_is_hex_decoded() {
        assert_eq!(
            decode_png_reply("«data PNGf89504E47»\n"),
            Some(vec![0x89, 0x50, 0x4e, 0x47])
        );
        assert_eq!(decode_png_reply("«data PNGf89504E4»"), None, "odd length");
        assert_eq!(decode_png_reply("«data PNGf89ZZ»"), None, "not hex");
        assert_eq!(decode_png_reply("«data PNGf»"), None, "empty");
        assert_eq!(decode_png_reply("plain text"), None);
    }

    #[test]
    fn a_slow_or_failing_command_gives_nothing() {
        let sh = |s: &str| {
            let mut c = Command::new("sh");
            c.args(["-c", s]);
            c
        };
        assert_eq!(
            run_limited(sh("printf hi"), Duration::from_secs(5)).as_deref(),
            Some("hi")
        );
        assert_eq!(
            run_limited(sh("printf hi; exit 1"), Duration::from_secs(5)),
            None
        );
        let t = Instant::now();
        assert_eq!(
            run_limited(sh("sleep 30"), Duration::from_millis(200)),
            None
        );
        assert!(t.elapsed() < Duration::from_secs(5));
    }
}
