//! The GitHub token dialog: its state and the masked field. No drawing, no I/O.
//!
//! The token is typed or pasted into a [`Masked`] field that never shows it, and it is
//! zeroed when the box is cancelled, sent or dropped. Nothing here prints it: `Debug` of
//! the field and of [`Secret`] show no text.

use super::forms::FormOut;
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
    // keep the buffer: the field never reallocates
    bytes.clear();
    *s = String::from_utf8(bytes).unwrap_or_default();
}

/// The most bytes a token field holds; its buffer is made at this size, so it never grows
/// (a growth would leave a copy of the token behind).
pub const MAX_TOKEN: usize = 512;

/// A token on its way to the server: it shows nothing in `Debug` and is zeroed when dropped.
#[derive(Clone, PartialEq)]
pub struct Secret(String);

impl Secret {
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
pub struct Masked {
    text: String,
    /// Input was turned down for length since the last [`Masked::take_refused`].
    refused: bool,
}

impl Default for Masked {
    fn default() -> Masked {
        Masked {
            text: String::with_capacity(MAX_TOKEN),
            refused: false,
        }
    }
}

impl Masked {
    pub fn capacity(&self) -> usize {
        self.text.capacity()
    }
    /// True once after input was refused for being too long.
    pub fn take_refused(&mut self) -> bool {
        std::mem::take(&mut self.refused)
    }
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
    /// Pasted text replaces what the field holds (a paste is the whole token); its control
    /// characters (the line break a copy often ends with) are left out. Text that would pass
    /// [`MAX_TOKEN`] bytes is refused and the field is left empty.
    pub fn paste(&mut self, text: &str) {
        let keep = |c: &char| !c.is_control() && typable(*c);
        let add: usize = text.chars().filter(keep).map(char::len_utf8).sum();
        self.clear();
        if add > MAX_TOKEN {
            self.refused = true;
            return;
        }
        self.text.extend(text.chars().filter(keep));
    }
    /// A key. The field takes no typing (only a paste fills it, so a stray key can never end up
    /// in the token): `esc` zeroes it and cancels, `enter` submits, `backspace` clears it.
    pub fn key(&mut self, k: KeyEvent) -> FormOut {
        match k.code {
            KeyCode::Esc => {
                self.clear();
                FormOut::Cancel
            }
            KeyCode::Enter => FormOut::Submit,
            KeyCode::Backspace => {
                self.clear();
                FormOut::None
            }
            _ => FormOut::None,
        }
    }
    /// Take the text out as a [`Secret`], leaving the field empty.
    pub fn take(&mut self) -> Secret {
        Secret(std::mem::replace(
            &mut self.text,
            String::with_capacity(MAX_TOKEN),
        ))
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

/// The hint of a project row whose `t` opens the token box, if it does.
pub fn project_hint(app: &App, project: &str) -> Option<&'static str> {
    Some(match TokenBox::for_project(app, project)?.why {
        TokenWhy::Missing => "t: set the GitHub token",
        TokenWhy::Fine { .. } => return None,
        _ => "t: renew the GitHub token",
    })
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
    /// The stored token is fine: it expires in this many days (more than 7).
    Fine { days_left: i64 },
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

    /// The box for a project row, whatever the token's age. `None` for a project that is
    /// not on GitHub or has no `github_token` entry.
    pub fn for_project(app: &App, project: &str) -> Option<TokenBox> {
        let entry = app
            .projects
            .iter()
            .find(|p| p.get("name").and_then(Value::as_str) == Some(project))?;
        let (owner, repo) = crate::gh::github_slug(entry.get("repo_url")?.as_str()?)?;
        let info = entry.get("github_token")?;
        let link = info.get("link")?.as_str()?.to_string();
        let why = match info.get("days_left").and_then(Value::as_i64) {
            None => TokenWhy::Missing,
            Some(d) if d <= 7 => TokenWhy::Expiring(d),
            Some(d) => TokenWhy::Fine { days_left: d },
        };
        Some(TokenBox {
            project: project.to_string(),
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
            TokenWhy::Fine { days_left } => format!(
                "token stored {} days ago, expires in {days_left} days",
                30 - days_left
            ),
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

    fn app_with(entry: Value) -> App {
        let mut a = App::new();
        a.set_projects(vec![entry]);
        a
    }

    fn gh(token: Value) -> Value {
        serde_json::json!({"name": "p", "repo_url": "https://github.com/acme/widgets.git",
            "github_token": token})
    }

    #[test]
    fn a_project_box_opens_for_any_token_age() {
        let a = app_with(gh(serde_json::json!({"link": "l", "days_left": 18})));
        let b = TokenBox::for_project(&a, "p").unwrap();
        assert_eq!(b.why, TokenWhy::Fine { days_left: 18 });
        assert_eq!(b.why_line(), "token stored 12 days ago, expires in 18 days");
        let a = app_with(gh(serde_json::json!({"link": "l", "days_left": 5})));
        assert_eq!(
            TokenBox::for_project(&a, "p").unwrap().why,
            TokenWhy::Expiring(5)
        );
        let a = app_with(gh(serde_json::json!({"link": "l", "days_left": null})));
        assert_eq!(
            TokenBox::for_project(&a, "p").unwrap().why,
            TokenWhy::Missing
        );
        let a = app_with(
            serde_json::json!({"name": "p", "repo_url": "git@gitlab.com:a/b.git",
            "github_token": {"link": "l", "days_left": 18}}),
        );
        assert!(TokenBox::for_project(&a, "p").is_none());
    }

    #[test]
    fn typing_is_ignored_only_a_paste_fills_the_field() {
        let mut f = Masked::default();
        for c in ['o', 'x', '1'] {
            assert_eq!(f.key(key(KeyCode::Char(c))), FormOut::None);
        }
        assert!(f.is_empty());
        f.paste("tok-test\n");
        f.key(key(KeyCode::Char('o')));
        assert_eq!(f.len(), 8);
    }

    #[test]
    fn a_paste_replaces_what_is_there() {
        let mut f = Masked::default();
        f.paste("tok-old");
        f.paste("tok-new");
        assert_eq!(f.take().expose(), "tok-new");
    }

    #[test]
    fn backspace_clears_the_whole_field() {
        let mut f = Masked::default();
        f.paste("tok-test");
        assert_eq!(f.key(key(KeyCode::Backspace)), FormOut::None);
        assert!(f.is_empty());
    }

    #[test]
    fn esc_zeroes_and_closes() {
        let mut f = Masked::default();
        f.paste("tok-test\n");
        assert_eq!(f.len(), 8);
        assert_eq!(f.key(key(KeyCode::Esc)), FormOut::Cancel);
        assert!(f.is_empty());
        assert!(!format!("{f:?}").contains("tok"));
    }

    #[test]
    fn the_field_never_reallocates_and_refuses_too_much() {
        let mut f = Masked::default();
        let cap = f.capacity();
        assert!(cap >= MAX_TOKEN);
        f.paste(&"a".repeat(400));
        assert_eq!((f.len(), f.capacity()), (400, cap));
        f.paste(&"b".repeat(600));
        assert!(f.take_refused());
        assert!(f.is_empty(), "a refused paste leaves the field empty");
        f.paste(&"d".repeat(512));
        assert_eq!((f.len(), f.capacity()), (512, cap));
        f.clear();
        assert_eq!(f.capacity(), cap);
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
