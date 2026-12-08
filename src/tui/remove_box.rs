//! The remove-project popup: its state and keys. No drawing, no I/O.

use super::input::typable;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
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
    pub typed: String,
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
            typed: String::new(),
            wrong: false,
            state: RemoveState::Asking,
        })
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
            KeyCode::Backspace => {
                self.typed.pop();
                self.wrong = false;
            }
            KeyCode::Char(c)
                if !k.modifiers.contains(KeyModifiers::CONTROL)
                    && typable(c)
                    && self.typed.chars().count() < MAX_TYPED =>
            {
                self.typed.push(c);
                self.wrong = false;
            }
            _ => {}
        }
        RemoveOut::None
    }
}
