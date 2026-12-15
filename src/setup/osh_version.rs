//! The oldest osh millhouse works with, and reading the version of the osh that is there.
//!
//! millhouse uses `osh mcp provider update` and the MCP tools `sandbox_export`,
//! `sandbox_import`, `transfer_remove` and `image_build`; all came with osh 0.9.0.

use super::Shell;
use std::fmt;
use std::path::Path;

/// The oldest osh version millhouse works with.
pub const MIN_OSH: OshVersion = OshVersion(0, 9, 0);

/// An osh version: major, minor, patch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct OshVersion(pub u32, pub u32, pub u32);

impl fmt::Display for OshVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

/// The version in what `osh --version` printed (`osh 0.9.0`). Lenient: the first word
/// that starts like a dotted number (an optional `v`, then at least `major.minor`) is the
/// version, and whatever follows the numbers (`-beta`, a build id) is ignored. `None` when
/// there is no such word.
pub fn parse_osh_version(text: &str) -> Option<OshVersion> {
    text.split_whitespace().find_map(|word| {
        let word = word.strip_prefix(['v', 'V']).unwrap_or(word);
        let end = word
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .unwrap_or(word.len());
        let mut parts = word[..end].split('.');
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next()?.parse().ok()?;
        let patch = match parts.next() {
            Some(p) => p.parse().ok()?,
            None => 0,
        };
        Some(OshVersion(major, minor, patch))
    })
}

/// How the installed osh compares with [`MIN_OSH`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OshAge {
    /// The minimum or newer.
    Current(OshVersion),
    Older(OshVersion),
    /// `osh --version` could not be run or its answer not read. Never blocks; the text
    /// says why.
    Unknown(String),
}

/// [`OshAge`] of a version that was read (or not).
pub fn classify(version: Option<OshVersion>) -> OshAge {
    match version {
        Some(v) if v < MIN_OSH => OshAge::Older(v),
        Some(v) => OshAge::Current(v),
        None => OshAge::Unknown("could not read the version `osh --version` prints".into()),
    }
}

/// Runs `<program> --version` through `shell`.
pub fn osh_age(program: &Path, shell: &dyn Shell) -> OshAge {
    match shell.run(program, &["--version"], false) {
        Err(e) => OshAge::Unknown(format!("could not run `osh --version`: {e}")),
        Ok(o) if o.code != 0 => OshAge::Unknown(format!("`osh --version` exited with {}", o.code)),
        Ok(o) => classify(parse_osh_version(&o.stdout)),
    }
}

/// The step's text for an osh whose version is unknown.
pub fn unknown_note(why: &str) -> String {
    format!("osh's version is unknown ({why}); millhouse needs osh {MIN_OSH} or newer")
}

/// `osh 0.6.0 is older than millhouse needs (0.9.0)`.
pub fn older_text(found: OshVersion) -> String {
    format!("osh {found} is older than millhouse needs ({MIN_OSH})")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::setup::{FakeShell, Output};

    #[test]
    fn versions_are_read_leniently() {
        let v = |s| parse_osh_version(s);
        assert_eq!(v("osh 0.9.0\n"), Some(OshVersion(0, 9, 0)));
        assert_eq!(v("osh v0.6.0"), Some(OshVersion(0, 6, 0)));
        assert_eq!(v("0.10.2-beta.1 (abc123)"), Some(OshVersion(0, 10, 2)));
        assert_eq!(v("osh 1.2"), Some(OshVersion(1, 2, 0)));
        assert_eq!(
            v("oh-my-openshell 2.0.1 build 7"),
            Some(OshVersion(2, 0, 1))
        );
        assert_eq!(v(""), None);
        assert_eq!(v("osh dev"), None);
        assert_eq!(v("osh 7"), None);
    }

    #[test]
    fn versions_compare_by_number_not_text() {
        assert!(OshVersion(0, 10, 0) > OshVersion(0, 9, 0));
        assert!(OshVersion(0, 6, 0) < MIN_OSH);
    }

    #[test]
    fn older_equal_newer_and_unknown() {
        assert_eq!(
            classify(Some(OshVersion(0, 6, 0))),
            OshAge::Older(OshVersion(0, 6, 0))
        );
        assert_eq!(classify(Some(MIN_OSH)), OshAge::Current(MIN_OSH));
        assert_eq!(
            classify(Some(OshVersion(1, 0, 0))),
            OshAge::Current(OshVersion(1, 0, 0))
        );
        assert!(matches!(classify(None), OshAge::Unknown(_)));
    }

    #[test]
    fn the_shell_answer_is_classified() {
        let ask = |reply: Output| {
            let s = FakeShell::new();
            s.script("--version", vec![reply]);
            osh_age(Path::new("osh"), &s)
        };
        let out = |code, text: &str| Output {
            code,
            stdout: text.into(),
            ..Default::default()
        };
        assert_eq!(
            ask(out(0, "osh 0.6.0\n")),
            OshAge::Older(OshVersion(0, 6, 0))
        );
        assert_eq!(ask(out(0, "osh 0.9.0\n")), OshAge::Current(MIN_OSH));
        assert!(matches!(ask(out(0, "hello\n")), OshAge::Unknown(_)));
        assert!(matches!(ask(out(2, "osh 0.1.0\n")), OshAge::Unknown(_)));
    }

    #[test]
    fn a_program_that_cannot_run_is_unknown() {
        struct Gone;
        impl Shell for Gone {
            fn run(&self, _: &Path, _: &[&str], _: bool) -> std::io::Result<Output> {
                Err(std::io::Error::other("nope"))
            }
        }
        let OshAge::Unknown(why) = osh_age(Path::new("osh"), &Gone) else {
            panic!("not unknown")
        };
        assert!(why.contains("nope"), "{why}");
    }

    #[test]
    fn the_texts_name_the_versions() {
        assert_eq!(
            older_text(OshVersion(0, 6, 0)),
            "osh 0.6.0 is older than millhouse needs (0.9.0)"
        );
        assert!(unknown_note("x").contains("0.9.0"));
    }
}
