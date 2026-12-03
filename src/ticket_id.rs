//! Full ticket names: `<project>/T-<n>`, plus the flat and branch forms.

use std::fmt;
use std::str::FromStr;

use crate::projects::valid_name;

/// Longest flat form: 2 x 100 (every project character escaped) + `-T-` + 20 digits.
pub const FLAT_MAX: usize = 223;

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TicketId {
    pub project: String,
    pub number: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TicketIdError {
    Bare(String),
    BadProject(String),
    BadNumber(String),
}

impl fmt::Display for TicketIdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TicketIdError::Bare(s) => write!(f, "give the project too: <project>/{s}"),
            TicketIdError::BadProject(p) => write!(f, "bad project name: {p:?}"),
            TicketIdError::BadNumber(s) => write!(f, "not a ticket id: {s}"),
        }
    }
}

impl std::error::Error for TicketIdError {}

/// The number of a canonical short id (`T-` and 4 or more digits, no extra
/// leading zeros, at least 1). `T-1`, `T-00001` and `T-0000` are not canonical.
pub fn short_number(s: &str) -> Option<u64> {
    let digits = s.strip_prefix("T-")?;
    if digits.len() < 4 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if digits.len() > 4 && digits.starts_with('0') {
        return None;
    }
    digits.parse::<u64>().ok().filter(|n| *n >= 1)
}

impl TicketId {
    pub fn new(project: &str, number: u64) -> Result<TicketId, TicketIdError> {
        if !valid_name(project) {
            return Err(TicketIdError::BadProject(project.to_string()));
        }
        if number < 1 {
            return Err(TicketIdError::BadNumber(format!("T-{number:04}")));
        }
        Ok(TicketId {
            project: project.to_string(),
            number,
        })
    }

    /// From the two parts of an HTTP path.
    pub fn from_parts(project: &str, short: &str) -> Result<TicketId, TicketIdError> {
        let number =
            short_number(short).ok_or_else(|| TicketIdError::BadNumber(short.to_string()))?;
        TicketId::new(project, number)
    }

    pub fn short(&self) -> String {
        format!("T-{:04}", self.number)
    }

    /// Safe for file names and tmux names: `_` becomes `__`, `.` becomes `_d`.
    pub fn flat(&self) -> String {
        let mut out = String::with_capacity(self.project.len() * 2 + 24);
        for c in self.project.chars() {
            match c {
                '_' => out.push_str("__"),
                '.' => out.push_str("_d"),
                c => out.push(c),
            }
        }
        out.push('-');
        out.push_str(&self.short());
        out
    }

    pub fn from_flat(s: &str) -> Option<TicketId> {
        let (enc, short) = s.rsplit_once("-T-")?;
        let number = short_number(&format!("T-{short}"))?;
        let mut project = String::with_capacity(enc.len());
        let mut chars = enc.chars();
        while let Some(c) = chars.next() {
            if c == '_' {
                match chars.next()? {
                    '_' => project.push('_'),
                    'd' => project.push('.'),
                    _ => return None,
                }
            } else {
                project.push(c);
            }
        }
        TicketId::new(&project, number).ok()
    }

    pub fn branch(&self) -> String {
        format!("millhouse/{}/{}", self.project, self.short())
    }

    pub fn api_path(&self) -> String {
        format!("/api/tickets/{}/{}", self.project, self.short())
    }
}

impl fmt::Display for TicketId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.project, self.short())
    }
}

impl FromStr for TicketId {
    type Err = TicketIdError;

    fn from_str(s: &str) -> Result<TicketId, TicketIdError> {
        match s.split_once('/') {
            None if short_number(s).is_some() => Err(TicketIdError::Bare(s.to_string())),
            None => Err(TicketIdError::BadNumber(s.to_string())),
            Some((project, short)) => TicketId::from_parts(project, short),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn parses_and_displays() {
        let id: TicketId = "bob/T-0001".parse().unwrap();
        assert_eq!(id.project, "bob");
        assert_eq!(id.number, 1);
        assert_eq!(id.to_string(), "bob/T-0001");
        assert_eq!(id.short(), "T-0001");
        assert_eq!(id.branch(), "millhouse/bob/T-0001");
        assert_eq!(id.api_path(), "/api/tickets/bob/T-0001");
        let big: TicketId = "bob/T-12345".parse().unwrap();
        assert_eq!(big.number, 12345);
        assert_eq!(big.to_string(), "bob/T-12345");
    }

    #[test]
    fn refuses_non_canonical_and_bad_input() {
        for s in [
            "bob/T-1",
            "bob/T-00001",
            "bob/T-",
            "bob/T-0001x",
            "bob/x",
            "/T-0001",
            "../T-0001",
            ".x/T-0001",
            "a/b/T-0001",
            "bob/T-0000",
        ] {
            assert!(s.parse::<TicketId>().is_err(), "{s} should be refused");
        }
    }

    #[test]
    fn bare_id_asks_for_the_project() {
        assert_eq!(
            "T-0001".parse::<TicketId>().unwrap_err().to_string(),
            "give the project too: <project>/T-0001"
        );
    }

    #[test]
    fn flat_form_round_trips_every_allowed_character() {
        let mut projects: Vec<String> = Vec::new();
        for c in (b'A'..=b'Z')
            .chain(b'a'..=b'z')
            .chain(b'0'..=b'9')
            .chain(*b"._-")
        {
            let c = c as char;
            for p in [format!("a{c}"), format!("a{c}{c}b")] {
                if valid_name(&p) {
                    projects.push(p);
                }
            }
        }
        for p in ["a-T-1", "_", "a_d", "a.d", "x__", "a-T-0002-T-3"] {
            projects.push(p.to_string());
        }
        // "_" alone is valid; the others are checked by valid_name too.
        let mut ids = Vec::new();
        for p in &projects {
            for n in [1u64, 10000, u64::MAX] {
                ids.push(TicketId::new(p, n).unwrap());
            }
        }
        let mut flats = HashSet::new();
        for id in &ids {
            let flat = id.flat();
            assert_eq!(TicketId::from_flat(&flat).as_ref(), Some(id), "{flat}");
            assert!(
                flat.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'),
                "{flat}"
            );
            assert!(!flat.starts_with('-'), "{flat}");
            assert!(flat.len() <= FLAT_MAX, "{flat}");
            flats.insert(flat);
        }
        assert_eq!(flats.len(), ids.len());
        assert_eq!(TicketId::from_flat("a-T-1"), None);
        assert_eq!(TicketId::from_flat("a_x-T-0001"), None);
        assert_eq!(TicketId::from_flat("-T-0001"), None);
    }

    #[test]
    fn flat_max_holds_for_the_longest_project() {
        let id = TicketId::new(&"_".repeat(100), u64::MAX).unwrap();
        assert_eq!(id.flat().len(), FLAT_MAX);
    }

    #[test]
    fn flat_examples() {
        let f = |p: &str, n| TicketId::new(p, n).unwrap().flat();
        assert_eq!(f("bob", 1), "bob-T-0001");
        assert_eq!(f("my.app", 2), "my_dapp-T-0002");
        assert_eq!(f("a_b", 3), "a__b-T-0003");
    }
}
