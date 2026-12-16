//! The remove-project popup: its state and keys. No drawing, no I/O.

use super::line_input::LineInput;
use crossterm::event::{KeyCode, KeyEvent};
use serde_json::Value;

/// The most characters the typed name holds.
const MAX_TYPED: usize = 100;

#[derive(Debug, Clone, PartialEq)]
pub enum RemoveState {
    /// Waiting for the name to be typed.
    Asking,
    /// The removal runs on the server.
    Removing,
    /// The removal failed; the text names the step.
    Failed(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoveOut {
    None,
    Cancel,
    Confirm,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RemoveBox {
    pub project: String,
    pub code: String,
    pub deletes: Vec<String>,
    pub keeps: Vec<String>,
    pub unfinished: Option<String>,
    pub typed: LineInput,
    pub wrong: bool,
    pub state: RemoveState,
}

fn lines(v: &Value, key: &str) -> Vec<String> {
    v[key]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(super::actions::clean)
                .collect()
        })
        .unwrap_or_default()
}

impl RemoveBox {
    /// The box for a removal preview; `None` without the project or the confirm code.
    pub fn from_preview(v: &Value) -> Option<RemoveBox> {
        let project = v["project"].as_str()?.to_string();
        let code = v["confirm_code"].as_str()?.to_string();
        Some(RemoveBox {
            project,
            code,
            deletes: lines(v, "deletes"),
            keeps: lines(v, "keeps"),
            unfinished: v["unfinished"].as_str().map(super::actions::clean),
            typed: LineInput::new(),
            wrong: false,
            state: RemoveState::Asking,
        })
    }

    /// The key line while asking: `enter removes` shows once the name is typed.
    pub fn hint(&self) -> &'static str {
        if self.typed == self.project {
            "enter removes · esc cancels"
        } else {
            "type the project's name · esc cancels"
        }
    }

    pub fn key(&mut self, k: KeyEvent) -> RemoveOut {
        match &self.state {
            RemoveState::Failed(_) => return RemoveOut::Cancel,
            RemoveState::Removing => {
                return if k.code == KeyCode::Esc {
                    RemoveOut::Cancel
                } else {
                    RemoveOut::None
                };
            }
            RemoveState::Asking => {}
        }
        match k.code {
            KeyCode::Esc => return RemoveOut::Cancel,
            KeyCode::Enter => {
                if self.typed == self.project {
                    return RemoveOut::Confirm;
                }
                self.wrong = true;
            }
            _ => {
                // one more character fits only below the cap
                let before = self.typed.clone();
                if self.typed.key(k) {
                    if self.typed.chars().count() > MAX_TYPED {
                        self.typed = before;
                    }
                    self.wrong = false;
                }
            }
        }
        RemoveOut::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyModifiers;

    fn key(c: KeyCode) -> KeyEvent {
        KeyEvent::new(c, KeyModifiers::NONE)
    }

    fn open() -> RemoveBox {
        RemoveBox::from_preview(&serde_json::json!({"project": "bob", "confirm_code": "c1"}))
            .unwrap()
    }

    #[test]
    fn the_typed_name_inserts_at_the_cursor_and_confirms_when_exact() {
        let mut b = open();
        for c in "bb".chars() {
            b.key(key(KeyCode::Char(c)));
        }
        assert!(!b.hint().contains("enter removes"));
        b.key(key(KeyCode::Left));
        b.key(key(KeyCode::Char('o')));
        assert_eq!(b.typed, "bob");
        assert!(b.hint().contains("enter removes"));
        assert_eq!(b.key(key(KeyCode::Enter)), RemoveOut::Confirm);
        b.key(key(KeyCode::Home));
        b.key(key(KeyCode::Delete));
        assert_eq!(b.key(key(KeyCode::Enter)), RemoveOut::None);
        assert!(b.wrong);
        b.key(key(KeyCode::Char('x')));
        assert!(!b.wrong);
    }

    #[test]
    fn the_typed_name_stops_at_the_cap() {
        let mut b = open();
        for _ in 0..MAX_TYPED + 5 {
            b.key(key(KeyCode::Char('a')));
        }
        assert_eq!(b.typed.chars().count(), MAX_TYPED);
    }
}
