//! The add computer form and the remove computer box: their fields, keys and states. No
//! drawing, no I/O; the check and the file change run as jobs (`crate::computers`).

use super::forms::{FormOut, type_text};
use super::line_input::LineInput;
use crate::computers::check::Check;
use crate::computers::file::NewComputer;
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use std::cell::Cell;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompField {
    Name,
    Ssh,
    Millhouse,
    Osh,
    Claude,
}

pub const COMP_FIELDS: [CompField; 5] = [
    CompField::Name,
    CompField::Ssh,
    CompField::Millhouse,
    CompField::Osh,
    CompField::Claude,
];

#[derive(Debug, Clone, PartialEq)]
pub enum CompState {
    Editing,
    /// The check runs over ssh.
    Checking,
    /// What the check found, and whether the computer was saved.
    Checked {
        check: Check,
        saved: bool,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct ComputerForm {
    pub name: LineInput,
    pub ssh: LineInput,
    pub millhouse: LineInput,
    pub osh: LineInput,
    pub claude: LineInput,
    pub focus: CompField,
    pub error: Option<String>,
    pub state: CompState,
    /// The ssh setup guide (`ctrl-g`) is shown over the form, scrolled by this many rows;
    /// `esc` or `ctrl-g` goes back to the form as it was.
    pub guide: Option<usize>,
    /// The last scroll that still fills the guide's box: the drawing knows the width and
    /// height, so it sets this and the keys stop there.
    pub guide_max: Cell<usize>,
}

/// What a key in the form asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompOut {
    None,
    Cancel,
    /// Check, then save if the check passes (or `anyway`).
    Submit {
        anyway: bool,
    },
    /// Show the saved computer's board.
    Show(String),
}

impl Default for ComputerForm {
    fn default() -> Self {
        ComputerForm::new()
    }
}

impl ComputerForm {
    pub fn new() -> ComputerForm {
        ComputerForm {
            name: LineInput::new(),
            ssh: LineInput::new(),
            millhouse: LineInput::new(),
            osh: LineInput::new(),
            claude: LineInput::new(),
            focus: CompField::Name,
            error: None,
            state: CompState::Editing,
            guide: None,
            guide_max: Cell::new(usize::MAX),
        }
    }

    /// The entry the form gives; empty programs are left to the defaults.
    pub fn new_computer(&self) -> NewComputer {
        let opt = |s: &str| Some(s.trim().to_string()).filter(|s| !s.is_empty());
        NewComputer {
            name: self.name.trim().to_string(),
            ssh: self.ssh.trim().to_string(),
            millhouse: opt(&self.millhouse),
            osh: opt(&self.osh),
            claude: opt(&self.claude),
        }
    }

    fn field(&mut self) -> &mut LineInput {
        match self.focus {
            CompField::Name => &mut self.name,
            CompField::Ssh => &mut self.ssh,
            CompField::Millhouse => &mut self.millhouse,
            CompField::Osh => &mut self.osh,
            CompField::Claude => &mut self.claude,
        }
    }

    pub fn key(&mut self, k: KeyEvent) -> CompOut {
        if k.kind == KeyEventKind::Release {
            return CompOut::None;
        }
        let ctrl_g = k.modifiers == KeyModifiers::CONTROL && k.code == KeyCode::Char('g');
        if let Some(at) = self.guide {
            let at = at.min(self.guide_max.get());
            match k.code {
                KeyCode::Esc | KeyCode::Char('q') => self.guide = None,
                _ if ctrl_g => self.guide = None,
                KeyCode::Char('j') | KeyCode::Down => {
                    self.guide = Some((at + 1).min(self.guide_max.get()))
                }
                KeyCode::Char('k') | KeyCode::Up => self.guide = Some(at.saturating_sub(1)),
                _ => {}
            }
            return CompOut::None;
        }
        if ctrl_g {
            self.guide = Some(0);
            return CompOut::None;
        }
        match &self.state {
            // Only `esc` while the check runs (its answer is then flashed).
            CompState::Checking => {
                if k.code == KeyCode::Esc {
                    CompOut::Cancel
                } else {
                    CompOut::None
                }
            }
            CompState::Checked { saved: true, .. } => match k.code {
                KeyCode::Enter => CompOut::Show(self.name.trim().to_string()),
                KeyCode::Esc => CompOut::Cancel,
                _ => CompOut::None,
            },
            CompState::Checked { saved: false, .. } => match k.code {
                KeyCode::Esc => CompOut::Cancel,
                KeyCode::Char('a') if k.modifiers.is_empty() => CompOut::Submit { anyway: true },
                KeyCode::Char('r') if k.modifiers.is_empty() => CompOut::Submit { anyway: false },
                KeyCode::Char('e') | KeyCode::Backspace => {
                    self.state = CompState::Editing;
                    CompOut::None
                }
                _ => CompOut::None,
            },
            CompState::Editing => {
                if k.modifiers == KeyModifiers::CONTROL && k.code == KeyCode::Char('s') {
                    return CompOut::Submit { anyway: false };
                }
                let at = COMP_FIELDS
                    .iter()
                    .position(|f| *f == self.focus)
                    .unwrap_or(0);
                let n = COMP_FIELDS.len();
                match k.code {
                    KeyCode::Tab | KeyCode::Down => self.focus = COMP_FIELDS[(at + 1) % n],
                    KeyCode::BackTab | KeyCode::Up => self.focus = COMP_FIELDS[(at + n - 1) % n],
                    KeyCode::Esc => return CompOut::Cancel,
                    KeyCode::Enter => return CompOut::Submit { anyway: false },
                    _ => {
                        if type_text(self.field(), k) {
                            self.error = None;
                        }
                    }
                }
                CompOut::None
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum RemoveCompState {
    Asking,
    Removing,
    Failed(String),
}

/// "Remove <name> from the list?": `y` removes, `esc` (or `n`) closes.
#[derive(Debug, Clone, PartialEq)]
pub struct RemoveComputerBox {
    pub name: String,
    pub state: RemoveCompState,
}

impl RemoveComputerBox {
    pub fn new(name: &str) -> RemoveComputerBox {
        RemoveComputerBox {
            name: name.to_string(),
            state: RemoveCompState::Asking,
        }
    }

    /// `Submit` is the yes.
    pub fn key(&mut self, k: KeyEvent) -> FormOut {
        if k.kind == KeyEventKind::Release || self.state == RemoveCompState::Removing {
            return if k.code == KeyCode::Esc {
                FormOut::Cancel
            } else {
                FormOut::None
            };
        }
        match k.code {
            KeyCode::Char('y') | KeyCode::Char('Y') => FormOut::Submit,
            KeyCode::Esc | KeyCode::Char('n') => FormOut::Cancel,
            _ => FormOut::None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(c: KeyCode) -> KeyEvent {
        KeyEvent::new(c, KeyModifiers::NONE)
    }

    fn typed(f: &mut ComputerForm, s: &str) {
        for c in s.chars() {
            f.key(key(KeyCode::Char(c)));
        }
    }

    #[test]
    fn fields_take_text_in_order() {
        let mut f = ComputerForm::new();
        typed(&mut f, "mini");
        f.key(key(KeyCode::Tab));
        typed(&mut f, "me@mini");
        f.key(key(KeyCode::Tab));
        f.key(key(KeyCode::Tab));
        typed(&mut f, " /opt/osh ");
        assert_eq!(
            f.new_computer(),
            NewComputer {
                name: "mini".into(),
                ssh: "me@mini".into(),
                millhouse: None,
                osh: Some("/opt/osh".into()),
                claude: None,
            }
        );
        f.key(key(KeyCode::BackTab));
        assert_eq!(f.focus, CompField::Millhouse);
        assert_eq!(
            f.key(key(KeyCode::Enter)),
            CompOut::Submit { anyway: false }
        );
        assert_eq!(f.key(key(KeyCode::Esc)), CompOut::Cancel);
    }

    #[test]
    fn every_field_inserts_at_the_cursor() {
        let mut f = ComputerForm::new();
        typed(&mut f, "mni");
        f.key(key(KeyCode::Left));
        f.key(key(KeyCode::Left));
        typed(&mut f, "i");
        assert_eq!(f.name, "mini");
        f.key(key(KeyCode::Tab));
        f.key(key(KeyCode::Tab));
        f.key(key(KeyCode::Tab));
        typed(&mut f, "/opt/sh");
        f.key(key(KeyCode::Left));
        f.key(key(KeyCode::Left));
        typed(&mut f, "o");
        assert_eq!(f.osh, "/opt/osh");
        f.key(key(KeyCode::Home));
        f.key(key(KeyCode::Delete));
        assert_eq!(f.osh, "opt/osh");
    }

    fn checked(saved: bool) -> ComputerForm {
        let mut f = ComputerForm::new();
        typed(&mut f, "mini");
        f.state = CompState::Checked {
            check: Check {
                ok: saved,
                steps: vec![],
                advice: None,
            },
            saved,
        };
        f
    }

    #[test]
    fn a_failed_check_offers_save_anyway_check_again_and_edit() {
        let mut f = checked(false);
        assert_eq!(
            f.key(key(KeyCode::Char('a'))),
            CompOut::Submit { anyway: true }
        );
        assert_eq!(
            f.key(key(KeyCode::Char('r'))),
            CompOut::Submit { anyway: false }
        );
        assert_eq!(f.key(key(KeyCode::Enter)), CompOut::None);
        assert_eq!(f.key(key(KeyCode::Char('e'))), CompOut::None);
        assert_eq!(f.state, CompState::Editing);
        // back in the fields, `a` is text again
        f.key(key(KeyCode::Char('a')));
        assert_eq!(f.name, "minia");
    }

    #[test]
    fn a_saved_computer_can_be_shown() {
        let mut f = checked(true);
        assert_eq!(f.key(key(KeyCode::Enter)), CompOut::Show("mini".into()));
        assert_eq!(f.key(key(KeyCode::Esc)), CompOut::Cancel);
    }

    #[test]
    fn while_checking_only_esc_counts() {
        let mut f = ComputerForm::new();
        f.state = CompState::Checking;
        assert_eq!(f.key(key(KeyCode::Char('x'))), CompOut::None);
        assert_eq!(f.name, "");
        assert_eq!(f.key(key(KeyCode::Enter)), CompOut::None);
        assert_eq!(f.key(key(KeyCode::Esc)), CompOut::Cancel);
    }

    #[test]
    fn ctrl_g_shows_the_guide_and_esc_goes_back_to_the_form() {
        let ctrl_g = KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL);
        let mut f = ComputerForm::new();
        typed(&mut f, "mini");
        assert_eq!(f.key(ctrl_g), CompOut::None);
        assert_eq!(f.guide, Some(0));
        // in the guide, keys scroll and type nothing
        f.key(key(KeyCode::Char('j')));
        f.key(key(KeyCode::Char('j')));
        f.key(key(KeyCode::Char('k')));
        assert_eq!(f.guide, Some(1));
        assert_eq!(f.name, "mini");
        // esc leaves the guide, not the form
        assert_eq!(f.key(key(KeyCode::Esc)), CompOut::None);
        assert_eq!(f.guide, None);
        typed(&mut f, "2");
        assert_eq!(f.name, "mini2");
        // ctrl-g closes it too, and works after a failed check
        let mut f = checked(false);
        f.key(ctrl_g);
        assert_eq!(f.guide, Some(0));
        f.key(ctrl_g);
        assert_eq!(f.guide, None);
        assert_eq!(f.key(key(KeyCode::Char('e'))), CompOut::None);
        assert_eq!(f.state, CompState::Editing);
    }

    #[test]
    fn the_remove_box_wants_a_y() {
        let mut b = RemoveComputerBox::new("mini");
        assert_eq!(b.key(key(KeyCode::Enter)), FormOut::None);
        assert_eq!(b.key(key(KeyCode::Char('y'))), FormOut::Submit);
        assert_eq!(b.key(key(KeyCode::Char('n'))), FormOut::Cancel);
        b.state = RemoveCompState::Removing;
        assert_eq!(b.key(key(KeyCode::Char('y'))), FormOut::None);
        assert_eq!(b.key(key(KeyCode::Esc)), FormOut::Cancel);
    }
}
