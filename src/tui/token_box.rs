//! The GitHub token dialog: its state and the masked field. No drawing, no I/O.
//!
//! The token is typed or pasted into a [`Masked`] field that never shows it, and it is
//! zeroed when the box is cancelled, sent or dropped. Nothing here prints it: `Debug` of
//! the field and of [`Secret`] show no text.

use super::forms::{FormOut, type_text};
use super::input::typable;
use super::state::App;
use crate::github_token::GITHUB_TOKEN_KIND;
use crate::ticket::{Status, Ticket};
use crossterm::event::{KeyCode, KeyEvent};
use serde_json::Value;

/// Overwrite the bytes of `s` with zeros, then empty it.
fn zero(s: &mut String) {
    let mut bytes = std::mem::take(s).into_bytes();
    bytes.fill(0);
    std::hint::black_box(&bytes);
}

/// A token on its way to the server: it shows nothing in `Debug` and is zeroed when dropped.
#[derive(Clone, PartialEq)]
pub struct Secret(String);

impl Secret {
    pub fn new(text: String) -> Secret {
        Secret(text)
    }
    /// The text, for the one request that sends it.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(..)")
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        zero(&mut self.0);
    }
}

/// The text field of the dialog: typed characters and a bracketed paste go in, a `•` is
/// drawn for each, `esc` zeroes it and cancels, `enter` submits.
#[derive(Default)]
pub struct Masked {
    text: String,
}

impl Masked {
    pub fn len(&self) -> usize {
        self.text.chars().count()
    }
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }
    /// What the field shows: one `•` per character, at most `max`.
    pub fn dots(&self, max: usize) -> String {
        "•".repeat(self.len().min(max))
    }
    /// Pasted text: its control characters (the line break a copy often ends with) are left out.
    pub fn paste(&mut self, text: &str) {
        self.text
            .extend(text.chars().filter(|c| !c.is_control() && typable(*c)));
    }
    /// A key: text goes in, `esc` zeroes the field and cancels, `enter` submits.
    pub fn key(&mut self, k: KeyEvent) -> FormOut {
        match k.code {
            KeyCode::Esc => {
                self.clear();
                FormOut::Cancel
            }
            KeyCode::Enter => FormOut::Submit,
            _ => {
                type_text(&mut self.text, k);
                FormOut::None
            }
        }
    }
    /// Take the text out as a [`Secret`], leaving the field empty.
    pub fn take(&mut self) -> Secret {
        Secret(std::mem::take(&mut self.text))
    }
    pub fn clear(&mut self) {
        zero(&mut self.text);
    }
}

impl Drop for Masked {
    fn drop(&mut self) {
        self.clear();
    }
}

impl std::fmt::Debug for Masked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Masked({} chars)", self.len())
    }
}

/// Why the dialog is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenWhy {
    /// GitHub turned the stored token down.
    Refused,
    /// No token is stored for the repo.
    Missing,
    /// The stored token expires in this many days (or has).
    Expiring(i64),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenState {
    Idle,
    /// The server is checking and storing the token.
    Checking,
    Failed(String),
}

pub struct TokenBox {
    pub project: String,
    pub owner_repo: String,
    /// GitHub's pre-filled token page.
    pub link: String,
    pub why: TokenWhy,
    pub field: Masked,
    pub state: TokenState,
}

impl TokenBox {
    /// The box for a ticket blocked on the token, from the project's `github_token` entry.
    /// `None` when the ticket is not blocked on it or the project has no GitHub repo.
    pub fn for_ticket(app: &App, t: &Ticket) -> Option<TokenBox> {
        if t.status != Status::Blocked || t.blocked_kind.as_deref() != Some(GITHUB_TOKEN_KIND) {
            return None;
        }
        let project = t.project.clone()?;
        let entry = app
            .projects
            .iter()
            .find(|p| p.get("name").and_then(Value::as_str) == Some(project.as_str()))?;
        let (owner, repo) = crate::gh::github_slug(entry.get("repo_url")?.as_str()?)?;
        let info = entry.get("github_token")?;
        let link = info.get("link")?.as_str()?.to_string();
        let days = info.get("days_left").and_then(Value::as_i64);
        let missing = super::view::blocked_text(t).starts_with("no GitHub token");
        let why = match days {
            _ if missing => TokenWhy::Missing,
            Some(d) if d <= 7 => TokenWhy::Expiring(d),
            _ => TokenWhy::Refused,
        };
        Some(TokenBox {
            project,
            owner_repo: format!("{owner}/{repo}"),
            link,
            why,
            field: Masked::default(),
            state: TokenState::Idle,
        })
    }

    pub fn title(&self) -> String {
        format!("GitHub token for {}", self.owner_repo)
    }

    pub fn why_line(&self) -> String {
        match self.why {
            TokenWhy::Refused => "GitHub refused the stored token".into(),
            TokenWhy::Missing => "no token is stored for this repo yet".into(),
            TokenWhy::Expiring(d) if d <= 0 => "the stored token has expired".into(),
            TokenWhy::Expiring(d) => format!("the stored token expires in {d} days"),
        }
    }

    /// The steps, as the owner reads them (exact copy).
    pub fn steps(&self) -> [String; 4] {
        [
            "1. o: open GitHub's page (filled in: 30 days, Contents, Pull requests and Workflows read and write)".into(),
            format!(
                "2. under Repository access pick Only select repositories and choose {}",
                self.owner_repo
            ),
            "3. create it and copy it".into(),
            "4. paste it here and press enter".into(),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyEventKind, KeyEventState, KeyModifiers};

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        }
    }

    #[test]
    fn esc_zeroes_and_closes() {
        let mut f = Masked::default();
        f.paste("tok-test\n");
        f.key(key(KeyCode::Char('x')));
        assert_eq!(f.len(), 9);
        assert_eq!(f.key(key(KeyCode::Esc)), FormOut::Cancel);
        assert!(f.is_empty());
        assert!(!format!("{f:?}").contains("tok"));
    }

    #[test]
    fn enter_submits_and_take_empties() {
        let mut f = Masked::default();
        f.paste("tok-test");
        assert_eq!(f.key(key(KeyCode::Enter)), FormOut::Submit);
        let s = f.take();
        assert_eq!(s.expose(), "tok-test");
        assert_eq!(format!("{s:?}"), "Secret(..)");
        assert!(f.is_empty());
    }
}
