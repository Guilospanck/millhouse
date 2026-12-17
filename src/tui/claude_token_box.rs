//! The Claude token box (`A`): the agents' Claude token, its last check, and a masked field
//! for a new one from `claude setup-token`. Its state and keys; no drawing, no I/O.
//!
//! The token is pasted into a [`Masked`] field that never shows it; it is zeroed when the
//! box is cancelled, sent or dropped. A token is pasted only on this Mac's own board: a
//! remote computer's token is pasted on that computer (the server there takes it, the
//! board proxy never carries one).

use super::forms::FormOut;
use super::secret_field::{Masked, Secret};
use super::state::App;
use crate::claude_login::CLAUDE_PROVIDER;
use crate::computers::this_computer;
use crossterm::event::{KeyCode, KeyEvent};
use serde_json::Value;

/// What `c` copies to the clipboard.
pub const SETUP_COMMAND: &str = "claude setup-token";
/// How to get a token (exact copy, the web box says the same).
pub const HOW: &str = "On this computer run claude setup-token, then paste the token it prints.";
/// The state line while the token is stored or checked.
pub const CHECKING: &str = "checking the token…";
/// After a stored token passed its check.
pub const STORED: &str = "token stored · agents go on";
/// Said after a pre-check that could not tell.
pub const NOT_STORED: &str = "nothing stored";
/// The key line while a request runs: only `esc` works.
pub const CHECKING_KEYS: &str = "esc closes (the check goes on)";
/// The server's status when its pre-check of a pasted token could not tell (nothing
/// stored; the owner may store it anyway).
pub const UNCHECKED_STATUS: u16 = 424;

/// The answer [`ClaudeTokenBox::done`] reads as a pre-check that could not tell, from the
/// server's error text.
pub fn unchecked_answer(message: &str) -> Value {
    serde_json::json!({ "precheck": "unchecked", "error": message })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClaudeTokenState {
    Idle,
    /// The server is storing and checking the token, or checking it again (`r`).
    Checking,
    /// What the last request found (`token stored · agents go on`, or a check's answer).
    Done(String),
    /// A refusal or an error (the field is cleared, the box stays).
    Failed(String),
    /// The pre-check could not tell (no `claude` here, offline, a timeout): nothing was
    /// stored; `y` stores the token kept in `pending` anyway.
    Unchecked(String),
}

/// What a key in the box asks for.
#[derive(Debug, PartialEq)]
pub enum BoxOut {
    Stay,
    Close,
    /// `c`: copy [`SETUP_COMMAND`] to the clipboard.
    Copy,
    /// `r`: check the token again.
    Check,
    /// `enter` with a token: pre-check it, store it, then check it.
    Send(Secret),
    /// `y` after a pre-check that could not tell: store it without one, then check it.
    StoreAnyway(Secret),
}

pub struct ClaudeTokenBox {
    pub provider: String,
    /// The board's computer: a token is pasted only when it is this Mac.
    pub computer: String,
    pub field: Masked,
    pub state: ClaudeTokenState,
    /// A copy of the token sent, kept until the answer: only a pre-check that could not
    /// tell keeps it longer (for `y`). Zeroed when dropped.
    pending: Option<Secret>,
}

/// The runner status's entry of `provider` (`claude_tokens`).
fn health<'a>(app: &'a App, provider: &str) -> Option<&'a Value> {
    app.runner.as_ref()?.get("claude_tokens")?.get(provider)
}

impl ClaudeTokenBox {
    /// The box of the board's computer: its first provider warned of, else `claude-code`.
    pub fn open(app: &App) -> ClaudeTokenBox {
        let provider = app
            .runner
            .as_ref()
            .and_then(|r| r.get("claude_tokens"))
            .and_then(Value::as_object)
            .and_then(|m| {
                m.iter()
                    .find(|(_, h)| crate::tui::toasts::claude_token_warns(h))
                    .map(|(n, _)| n.clone())
            })
            .unwrap_or_else(|| CLAUDE_PROVIDER.to_string());
        ClaudeTokenBox {
            provider,
            computer: app.computer.clone(),
            field: Masked::default(),
            state: ClaudeTokenState::Idle,
            pending: None,
        }
    }

    /// Whether a token can be pasted here (this Mac's own board).
    pub fn local(&self) -> bool {
        self.computer == this_computer()
    }

    /// The token's state as the last check found it: `ok`, `bad`, `unknown`, or
    /// `not checked yet`.
    pub fn state_word(&self, app: &App) -> String {
        match health(app, &self.provider).and_then(|h| h.get("state")?.as_str()) {
            Some(s) => s.to_string(),
            None => "not checked yet".into(),
        }
    }

    /// The reason of the last check, if one finished.
    pub fn reason(&self, app: &App) -> Option<String> {
        let h = health(app, &self.provider)?;
        h.get("checked_at")?.as_str()?;
        h.get("reason")
            .and_then(Value::as_str)
            .filter(|r| !r.is_empty())
            .map(String::from)
    }

    /// When the last check finished (RFC 3339), if one did.
    pub fn checked_at(&self, app: &App) -> Option<String> {
        health(app, &self.provider)?
            .get("checked_at")?
            .as_str()
            .map(String::from)
    }

    /// The line under the state when no token can be pasted here.
    pub fn elsewhere(&self) -> String {
        format!(
            "This is {}'s board: paste its token on {} (its terminal app or web page).",
            self.computer, self.computer
        )
    }

    /// A key. Typing never reaches the field (only a paste fills it), so `c` and `r` are
    /// free: `c` copies the setup command, `r` checks again.
    pub fn key(&mut self, k: KeyEvent) -> BoxOut {
        if self.state == ClaudeTokenState::Checking {
            // The request runs on; only `esc` closes (its answer is then flashed).
            return if k.code == KeyCode::Esc {
                self.field.clear();
                self.pending = None;
                BoxOut::Close
            } else {
                BoxOut::Stay
            };
        }
        if k.modifiers.is_empty()
            && k.code == KeyCode::Char('y')
            && matches!(self.state, ClaudeTokenState::Unchecked(_))
            && let Some(t) = self.pending.take()
        {
            self.state = ClaudeTokenState::Checking;
            return BoxOut::StoreAnyway(t);
        }
        // Any other key leaves the offer to store unchecked.
        self.pending = None;
        if matches!(self.state, ClaudeTokenState::Unchecked(_)) && k.code != KeyCode::Esc {
            self.state = ClaudeTokenState::Idle;
        }
        if k.modifiers.is_empty() {
            match k.code {
                // the setup command is copied on this Mac's board only, as in the web box
                KeyCode::Char('c') if self.local() => return BoxOut::Copy,
                KeyCode::Char('r') => {
                    self.state = ClaudeTokenState::Checking;
                    return BoxOut::Check;
                }
                _ => {}
            }
        }
        match self.field.key(k) {
            FormOut::Cancel => BoxOut::Close,
            FormOut::Submit if !self.local() => {
                self.field.clear();
                self.state = ClaudeTokenState::Failed(self.elsewhere());
                BoxOut::Stay
            }
            FormOut::Submit if self.field.is_empty() => {
                self.state = ClaudeTokenState::Failed("paste the token first".into());
                BoxOut::Stay
            }
            FormOut::Submit => {
                self.state = ClaudeTokenState::Checking;
                let t = self.field.take();
                self.pending = Some(t.copy());
                BoxOut::Send(t)
            }
            FormOut::None => {
                if matches!(self.state, ClaudeTokenState::Failed(_)) {
                    self.state = ClaudeTokenState::Idle;
                }
                BoxOut::Stay
            }
        }
    }

    /// The key line: the keys that work in this state. `enter stores` shows once a token
    /// is pasted, `y stores it anyway` after a pre-check that could not tell.
    pub fn hint(&self) -> String {
        if self.state == ClaudeTokenState::Checking {
            return CHECKING_KEYS.into();
        }
        if !self.local() {
            return "r checks again · esc closes".into();
        }
        let mut h = String::new();
        if self.pending.is_some() && matches!(self.state, ClaudeTokenState::Unchecked(_)) {
            h.push_str("y stores it anyway · ");
        }
        h.push_str("c copies claude setup-token · r checks again · paste only (typing is off)");
        if !self.field.is_empty() {
            h.push_str(" · backspace clears · enter stores");
        }
        h.push_str(" · esc closes");
        h
    }

    /// A paste: it fills the field on this Mac's board only. True when it was too long.
    pub fn paste(&mut self, text: &str) -> bool {
        if self.state == ClaudeTokenState::Checking {
            return false;
        }
        if !self.local() {
            self.state = ClaudeTokenState::Failed(self.elsewhere());
            return false;
        }
        self.pending = None;
        self.field.paste_copied(text);
        self.state = ClaudeTokenState::Idle;
        self.field.take_refused()
    }

    /// The answer of a store (`stored`) or a check: the server's `{state, reason}`, its
    /// error (a refusal by the pre-check among them: nothing stored), or
    /// [`unchecked_answer`] (the copy of the token is kept for `y`).
    pub fn done(&mut self, stored: bool, r: Result<Value, String>) {
        self.field.clear();
        let unchecked = r
            .as_ref()
            .ok()
            .filter(|v| v.get("precheck").and_then(Value::as_str) == Some("unchecked"))
            .map(|v| {
                v.get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string()
            });
        if unchecked.is_none() {
            self.pending = None;
        }
        self.state = match r {
            _ if unchecked.is_some() => ClaudeTokenState::Unchecked(format!(
                "{} · {NOT_STORED}",
                unchecked.unwrap_or_default()
            )),
            Err(e) => ClaudeTokenState::Failed(e),
            Ok(v) => {
                let state = v.get("state").and_then(Value::as_str).unwrap_or("unknown");
                let reason = v.get("reason").and_then(Value::as_str).unwrap_or("");
                match (stored, state) {
                    (true, "ok") => ClaudeTokenState::Done(STORED.into()),
                    (true, "bad") => ClaudeTokenState::Failed(format!(
                        "token stored, but Claude does not accept it: {reason}"
                    )),
                    (true, _) => ClaudeTokenState::Done(format!(
                        "token stored · the check could not tell: {reason}"
                    )),
                    (false, "ok") => ClaudeTokenState::Done("ok · agents go on".into()),
                    (false, s) => ClaudeTokenState::Done(format!("{s}: {reason}")),
                }
            }
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyEventKind, KeyEventState, KeyModifiers};
    use serde_json::json;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        }
    }

    fn app(tokens: Value) -> App {
        let mut a = App::new();
        a.set_runner(json!({ "claude_tokens": tokens }));
        a
    }

    #[test]
    fn it_shows_the_provider_its_state_reason_and_time() {
        let a = app(
            json!({"claude-code": {"state": "bad", "checked_at": "2026-12-14T10:00:00Z",
            "reason": "401 OAuth access token is invalid", "warn": true}}),
        );
        let b = ClaudeTokenBox::open(&a);
        assert_eq!(b.provider, "claude-code");
        assert_eq!(b.state_word(&a), "bad");
        assert_eq!(
            b.reason(&a).as_deref(),
            Some("401 OAuth access token is invalid")
        );
        assert_eq!(b.checked_at(&a).as_deref(), Some("2026-12-14T10:00:00Z"));
        let a = App::new();
        let b = ClaudeTokenBox::open(&a);
        assert_eq!(b.state_word(&a), "not checked yet");
        assert_eq!(b.reason(&a), None);
        // A warned provider of another name comes first.
        let a = app(
            json!({"claude-code": {"state": "ok", "checked_at": null, "reason": ""},
            "claude-work": {"state": "unknown", "checked_at": null, "reason": "", "warn": true}}),
        );
        assert_eq!(ClaudeTokenBox::open(&a).provider, "claude-work");
    }

    #[test]
    fn c_copies_r_checks_and_typing_never_reaches_the_field() {
        let a = App::new();
        let mut b = ClaudeTokenBox::open(&a);
        assert_eq!(b.key(key(KeyCode::Char('x'))), BoxOut::Stay);
        assert!(b.field.is_empty());
        assert_eq!(b.key(key(KeyCode::Char('c'))), BoxOut::Copy);
        assert_eq!(b.key(key(KeyCode::Char('r'))), BoxOut::Check);
        assert_eq!(b.state, ClaudeTokenState::Checking);
        // While it runs only `esc` does something.
        assert_eq!(b.key(key(KeyCode::Char('r'))), BoxOut::Stay);
        assert!(!b.paste("tok-test"));
        assert!(b.field.is_empty());
        b.done(false, Ok(json!({"state": "ok", "reason": "OK"})));
        assert_eq!(b.state, ClaudeTokenState::Done("ok · agents go on".into()));
    }

    #[test]
    fn enter_sends_the_pasted_token_and_clears_the_field() {
        let a = App::new();
        let mut b = ClaudeTokenBox::open(&a);
        assert_eq!(b.key(key(KeyCode::Enter)), BoxOut::Stay);
        assert_eq!(
            b.state,
            ClaudeTokenState::Failed("paste the token first".into())
        );
        assert!(!b.paste("tok-test\n"));
        assert_eq!(b.state, ClaudeTokenState::Idle);
        let BoxOut::Send(s) = b.key(key(KeyCode::Enter)) else {
            panic!("not sent")
        };
        assert_eq!(s.expose(), "tok-test");
        assert!(b.field.is_empty());
        assert_eq!(b.state, ClaudeTokenState::Checking);
        b.done(true, Ok(json!({"state": "ok", "reason": "OK"})));
        assert_eq!(b.state, ClaudeTokenState::Done(STORED.into()));
        b.done(true, Ok(json!({"state": "bad", "reason": "401"})));
        assert_eq!(
            b.state,
            ClaudeTokenState::Failed("token stored, but Claude does not accept it: 401".into())
        );
        b.paste("tok-test");
        b.done(true, Err("osh refused it".into()));
        assert_eq!(b.state, ClaudeTokenState::Failed("osh refused it".into()));
        assert!(b.field.is_empty(), "an error clears the field");
    }

    #[test]
    fn a_check_that_could_not_tell_keeps_the_token_for_y_only() {
        let a = App::new();
        let mut b = ClaudeTokenBox::open(&a);
        b.paste("tok-test");
        let BoxOut::Send(_) = b.key(key(KeyCode::Enter)) else {
            panic!("not sent")
        };
        assert_eq!(b.hint(), CHECKING_KEYS);
        b.done(
            true,
            Ok(unchecked_answer("could not check the token: offline")),
        );
        assert_eq!(
            b.state,
            ClaudeTokenState::Unchecked(
                "could not check the token: offline · nothing stored".into()
            )
        );
        assert!(
            b.hint().starts_with("y stores it anyway · "),
            "{}",
            b.hint()
        );
        let BoxOut::StoreAnyway(s) = b.key(key(KeyCode::Char('y'))) else {
            panic!("not stored anyway")
        };
        assert_eq!(s.expose(), "tok-test");
        assert_eq!(b.state, ClaudeTokenState::Checking);
        // The answer drops the copy: a second `y` stores nothing.
        b.done(true, Ok(json!({"state": "ok", "reason": "OK"})));
        assert_eq!(b.key(key(KeyCode::Char('y'))), BoxOut::Stay);
        // A refusal keeps no copy and offers no `y`.
        b.paste("tok-test");
        b.key(key(KeyCode::Enter));
        b.done(true, Err("this token was refused by Claude: 401".into()));
        assert!(!b.hint().contains("y stores"), "{}", b.hint());
        assert_eq!(b.key(key(KeyCode::Char('y'))), BoxOut::Stay);
        // A new paste drops the offer too.
        b.paste("tok-test");
        b.key(key(KeyCode::Enter));
        b.done(
            true,
            Ok(unchecked_answer("could not check the token: offline")),
        );
        b.paste("tok-new");
        assert_eq!(b.state, ClaudeTokenState::Idle);
        assert!(!b.hint().contains("y stores"), "{}", b.hint());
    }

    #[test]
    fn a_copy_off_a_wrapped_screen_pastes_as_one_token() {
        for text in ["pot\nat\no", "pot at o"] {
            let a = App::new();
            let mut b = ClaudeTokenBox::open(&a);
            assert!(!b.paste(text));
            let BoxOut::Send(s) = b.key(key(KeyCode::Enter)) else {
                panic!("not sent")
            };
            assert_eq!(s.expose(), "potato");
        }
    }

    #[test]
    fn esc_zeroes_and_closes_and_a_long_paste_is_refused() {
        let a = App::new();
        let mut b = ClaudeTokenBox::open(&a);
        b.paste("tok-test");
        assert_eq!(b.key(key(KeyCode::Esc)), BoxOut::Close);
        assert!(b.field.is_empty());
        assert!(b.paste(&"a".repeat(600)));
        assert!(b.field.is_empty());
    }

    #[test]
    fn a_remote_board_takes_no_token() {
        let mut a = App::new();
        a.computer = "mini".into();
        let mut b = ClaudeTokenBox::open(&a);
        assert!(!b.local());
        assert!(!b.paste("tok-test"));
        assert!(b.field.is_empty());
        assert_eq!(b.state, ClaudeTokenState::Failed(b.elsewhere()));
        assert!(b.elsewhere().contains("paste its token on mini"));
        // `r` still checks it (the check goes through the board proxy).
        assert_eq!(b.key(key(KeyCode::Char('r'))), BoxOut::Check);
    }

    #[test]
    fn c_copies_only_on_this_macs_board_and_the_hints_say_so() {
        let mut a = App::new();
        a.computer = "mini".into();
        let mut b = ClaudeTokenBox::open(&a);
        b.state = ClaudeTokenState::Idle;
        assert_eq!(b.key(key(KeyCode::Char('c'))), BoxOut::Stay);
        assert_eq!(b.hint(), "r checks again · esc closes");
        assert!(!b.hint().contains("claude setup-token"));
        let a = App::new();
        assert!(
            ClaudeTokenBox::open(&a)
                .hint()
                .contains("c copies claude setup-token")
        );
    }

    #[test]
    fn enter_stores_is_in_the_hint_only_once_a_token_is_pasted() {
        let a = App::new();
        let mut b = ClaudeTokenBox::open(&a);
        assert!(!b.hint().contains("enter stores"), "{}", b.hint());
        assert!(b.hint().contains("r checks again") && b.hint().contains("esc closes"));
        b.paste("tok-test");
        assert!(b.hint().contains("enter stores"), "{}", b.hint());
        b.key(key(KeyCode::Backspace));
        assert!(!b.hint().contains("enter stores"), "{}", b.hint());
    }
}
