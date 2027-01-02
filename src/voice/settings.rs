//! `<home>/voice.toml`, every line optional. A file of its own: an older millhouse refuses a
//! `config.toml` with a table it does not know.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde::Deserialize;
use std::path::{Path, PathBuf};

pub const FILE: &str = "voice.toml";

/// Which speech model turns sound into text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Speech {
    /// The best ear; quick only with a graphics chip whisper.cpp can use (every Apple one).
    Large,
    /// For a computer where the processor does it.
    Small,
}

impl Speech {
    pub fn file(self) -> &'static str {
        match self {
            Speech::Large => "ggml-large-v3-turbo-q5_0.bin",
            Speech::Small => "ggml-small-q5_1.bin",
        }
    }
}

/// When the microphone is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Listen {
    /// As long as millhouse is the window (or tmux pane) in front; the key mutes.
    Focused,
    /// From the key to the end of what is said.
    Key,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Settings {
    /// `ctrl-<character>` or `f1` to `f12`.
    pub key: String,
    pub listen: Listen,
    /// What is spoken, as Whisper names it (`en`, `pt`, `fi`, `auto`).
    pub language: String,
    /// `large` (574 MB, the default on macOS) or `small` (190 MB, the default on Linux).
    pub speech_model: Speech,
    /// The Claude model that turns what was said into steps.
    pub model: String,
    /// The silence that ends an utterance.
    pub silence_secs: f32,
    /// Keep the speech model in memory while voice control is in use (on macOS: about
    /// 830 MB with the large one), where whisper.cpp comes with its `whisper-server`.
    pub keep_model: bool,
    /// Send ticket titles, output lines and an agent's screen to Claude; without them only
    /// numbers, projects and states.
    pub titles: bool,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            key: "ctrl-\\".into(),
            listen: Listen::Focused,
            language: "en".into(),
            speech_model: if cfg!(target_os = "macos") {
                Speech::Large
            } else {
                Speech::Small
            },
            model: "claude-sonnet-5-6".into(),
            silence_secs: 2.0,
            keep_model: cfg!(target_os = "macos"),
            titles: true,
        }
    }
}

impl Settings {
    /// A missing file gives the defaults; a bad one says what is wrong.
    pub fn load(home: &Path) -> Result<Settings, String> {
        let text = match std::fs::read_to_string(home.join(FILE)) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Settings::default()),
            Err(e) => return Err(format!("{FILE}: {e}")),
        };
        let s: Settings = toml::from_str(&text).map_err(|e| format!("{FILE}: {}", e.message()))?;
        if parse_key(&s.key).is_none() {
            return Err(format!("{FILE}: key is ctrl-<character> or f1 to f12"));
        }
        if !(0.5..=10.0).contains(&s.silence_secs) {
            return Err(format!("{FILE}: silence_secs is 0.5 to 10"));
        }
        let word = |s: &str| {
            !s.is_empty()
                && !s.starts_with('-')
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_.[]".contains(c))
        };
        if !word(&s.language) || !word(&s.model) {
            return Err(format!("{FILE}: language or model is not a name"));
        }
        Ok(s)
    }

    /// Whether `k` is the key that starts and ends listening.
    pub fn is_key(&self, k: &KeyEvent) -> bool {
        match parse_key(&self.key) {
            // `ctrl-\` also arrives as the old byte 0x1c, which crossterm reads as ctrl-4
            Some((KeyCode::Char('\\'), m)) => {
                k.modifiers == m && matches!(k.code, KeyCode::Char('\\' | '4'))
                    || k.code == KeyCode::Char('\u{1c}')
            }
            Some((code, m)) => k.code == code && k.modifiers == m,
            None => false,
        }
    }
}

fn parse_key(s: &str) -> Option<(KeyCode, KeyModifiers)> {
    if let Some(c) = s.strip_prefix("ctrl-") {
        let mut it = c.chars();
        let c = it.next()?;
        return (it.next().is_none() && c.is_ascii_graphic())
            .then_some((KeyCode::Char(c.to_ascii_lowercase()), KeyModifiers::CONTROL));
    }
    let n: u8 = s.strip_prefix('f')?.parse().ok()?;
    (1..=12)
        .contains(&n)
        .then_some((KeyCode::F(n), KeyModifiers::NONE))
}

/// Where the speech model is kept.
pub fn model_path(home: &Path, speech: Speech) -> PathBuf {
    home.join("voice").join(speech.file())
}

/// The folder in `<home>/voice` that `millhouse voice setup` puts whisper.cpp in on Linux.
pub const WHISPER_DIR: &str = "whisper-b5907";

/// The `whisper-server` next to that `whisper-cli`.
pub fn whisper_server(cli: &Path) -> Option<PathBuf> {
    let p = cli.with_file_name("whisper-server");
    p.is_file().then_some(p)
}

/// `whisper-cli`: an installed one, else the one setup downloaded.
pub fn whisper(home: &Path) -> Option<PathBuf> {
    crate::programs::Places::real()
        .find(Path::new("whisper-cli"))
        .or_else(|| {
            let p = home.join("voice").join(WHISPER_DIR).join("whisper-cli");
            p.is_file().then_some(p)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_in_both_forms_a_terminal_sends() {
        let s = Settings::default();
        let k = |c, m| KeyEvent::new(KeyCode::Char(c), m);
        assert!(s.is_key(&k('\\', KeyModifiers::CONTROL)));
        assert!(s.is_key(&k('4', KeyModifiers::CONTROL)));
        assert!(!s.is_key(&k('4', KeyModifiers::NONE)));
        assert!(!s.is_key(&k('\\', KeyModifiers::NONE)));
        let f = Settings {
            key: "f5".into(),
            ..Settings::default()
        };
        assert!(f.is_key(&KeyEvent::new(KeyCode::F(5), KeyModifiers::NONE)));
    }

    #[test]
    fn a_bad_file_is_told() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(Settings::load(d.path()).unwrap(), Settings::default());
        for bad in [
            "key = \"v\"",
            "key = \"f99\"",
            "silence_secs = 0.0",
            "model = \"--tools\"",
            "nope = 1",
            "listen = \"always\"",
        ] {
            std::fs::write(d.path().join(FILE), bad).unwrap();
            assert!(Settings::load(d.path()).is_err(), "{bad}");
        }
        std::fs::write(d.path().join(FILE), "language = \"pt\"").unwrap();
        assert_eq!(Settings::load(d.path()).unwrap().language, "pt");
    }
}
