//! Speech to text with whisper.cpp, on this computer: its server when the model is loaded
//! (`super::server`), else one `whisper-cli` for each utterance.

use super::record::RATE;
use super::server::Server;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

const LIMIT: Duration = Duration::from_secs(60);
/// Whisper reads at most 224 tokens of hint.
const MAX_HINT: usize = 600;

pub struct Whisper {
    pub program: PathBuf,
    pub model: PathBuf,
    pub language: String,
    pub server: Option<Server>,
}

/// `samples` (mono, [`RATE`]) as a WAV file.
pub fn wav(samples: &[i16]) -> Vec<u8> {
    let bytes = (samples.len() * 2) as u32;
    let mut v = Vec::with_capacity(44 + samples.len() * 2);
    v.extend(b"RIFF");
    v.extend((36 + bytes).to_le_bytes());
    v.extend(b"WAVEfmt ");
    v.extend(16u32.to_le_bytes());
    v.extend(1u16.to_le_bytes());
    v.extend(1u16.to_le_bytes());
    v.extend(RATE.to_le_bytes());
    v.extend((RATE * 2).to_le_bytes());
    v.extend(2u16.to_le_bytes());
    v.extend(16u16.to_le_bytes());
    v.extend(b"data");
    v.extend(bytes.to_le_bytes());
    for s in samples {
        v.extend(s.to_le_bytes());
    }
    v
}

/// What was said, without Whisper's marks for noise; `None` when that is nothing.
pub fn said(raw: &str) -> Option<String> {
    let mut out = String::new();
    let mut depth = 0usize;
    for c in raw.chars() {
        match c {
            '[' | '(' | '*' if depth == 0 => depth = 1,
            ']' | ')' | '*' if depth > 0 => depth = 0,
            _ if depth > 0 => {}
            c if c.is_control() || c == '♪' => out.push(' '),
            c => out.push(c),
        }
    }
    let text = out.split_whitespace().collect::<Vec<_>>().join(" ");
    let w = super::phrases::words(&text).join(" ");
    // what Whisper writes for silence
    let silence = ["", "you", "thank you", "thanks for watching", "bye"];
    (!silence.contains(&w.as_str())).then_some(text)
}

/// The names Whisper should expect.
pub fn hint(projects: &[String]) -> String {
    let mut s = String::from("millhouse, Claude, ticket T-12, backlog, queue");
    for p in projects {
        if s.len() + p.len() + 2 > MAX_HINT {
            break;
        }
        s.push_str(", ");
        s.push_str(p);
    }
    s.push('.');
    s
}

impl Whisper {
    /// The text of `samples`; `Ok(None)` when nothing was said. The sound's file is gone when
    /// this returns (or is dropped), whatever happened.
    pub async fn text(&self, samples: &[i16], hint: &str) -> Result<Option<String>, String> {
        if let Some(server) = &self.server
            && let Some(raw) = server.text(samples, hint).await
        {
            return Ok(said(&raw));
        }
        let dir = tempfile::Builder::new()
            .prefix("mh-voice-")
            .tempdir()
            .map_err(|e| format!("no temporary folder: {e}"))?;
        let file = dir.path().join("said.wav");
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&file)
            .and_then(|mut f| f.write_all(&wav(samples)))
            .map_err(|e| format!("the sound could not be kept: {e}"))?;
        self.text_of(&file, hint).await
    }

    pub async fn text_of(&self, file: &Path, hint: &str) -> Result<Option<String>, String> {
        let run = tokio::process::Command::new(&self.program)
            .arg("-m")
            .arg(&self.model)
            .args([
                "-np",
                "-nt",
                "-sns",
                "-l",
                &self.language,
                "--prompt",
                hint,
                "-f",
            ])
            .arg(file)
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output();
        let out = tokio::time::timeout(LIMIT, run)
            .await
            .map_err(|_| format!("speech to text took over {} s", LIMIT.as_secs()))?
            .map_err(|e| format!("whisper-cli did not start: {e}"))?;
        if !out.status.success() {
            return Err("whisper-cli failed; run millhouse voice status".into());
        }
        Ok(said(&String::from_utf8_lossy(&out.stdout)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_for_noise_are_nothing_said() {
        for s in [
            "",
            " [BLANK_AUDIO]\n",
            "(music)",
            "*sigh*",
            " Thank you.",
            "♪ ♪",
        ] {
            assert_eq!(said(s), None, "{s}");
        }
        assert_eq!(
            said("\n [noise] Go to\n the board.").as_deref(),
            Some("Go to the board.")
        );
    }

    #[test]
    fn the_wav_is_what_it_says() {
        let w = wav(&[1, -1, 300]);
        assert_eq!(w.len(), 50);
        assert_eq!(&w[24..28], &16_000u32.to_le_bytes());
        assert_eq!(&w[44..46], &1i16.to_le_bytes());
    }

    #[test]
    fn a_hint_stays_short() {
        let many: Vec<String> = (0..500).map(|i| format!("project-{i}")).collect();
        assert!(hint(&many).len() <= MAX_HINT + 1);
    }

    #[tokio::test]
    async fn the_sound_is_deleted_also_when_whisper_fails() {
        let d = tempfile::tempdir().unwrap();
        let seen = d.path().join("seen");
        let prog = d.path().join("whisper");
        std::fs::write(
            &prog,
            format!(
                "#!/bin/sh\nfor a; do f=$a; done\nls -l \"$f\" > '{0}'\necho \"$f\" >> '{0}'\nexit 3\n",
                seen.display()
            ),
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&prog, std::fs::Permissions::from_mode(0o700)).unwrap();
        let w = Whisper {
            program: prog,
            model: "m".into(),
            language: "en".into(),
            server: None,
        };
        assert!(w.text(&[0; 100], "x").await.is_err());
        let seen = std::fs::read_to_string(seen).unwrap();
        assert!(seen.starts_with("-rw-------"), "{seen}");
        let file = seen.lines().last().unwrap();
        assert!(!Path::new(file).exists());
    }
}
