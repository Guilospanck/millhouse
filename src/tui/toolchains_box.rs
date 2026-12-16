//! The toolchains box (`T` on a project): one row per catalog entry with a checkbox, its
//! state and where it was found. No drawing, no I/O. Mirrored by `web/src/lib/toolchains.ts`.

use super::actions::clean;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde_json::Value;

/// What the box is doing.
#[derive(Debug, Clone, PartialEq)]
pub enum Phase {
    Editing,
    /// The new list is on its way.
    Saving,
    /// Saved: the lines say what happens and when; any key closes.
    Saved(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Out {
    None,
    Close,
    /// `enter`: save these ids.
    Save(Vec<String>),
    /// `b`: open the image box of the project.
    Image,
}

/// The key line while editing.
pub const HINT: &str = "j/k move · space toggles · enter saves · b new image · esc cancels";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub id: String,
    pub label: String,
    pub selected: bool,
    pub source: Option<String>,
    pub found_in: Vec<String>,
    /// `home`, `needs_image`, ... for a toolchain of the project.
    pub state: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolchainsBox {
    pub project: String,
    pub rows: Vec<Row>,
    pub cursor: usize,
    pub image: Option<String>,
    pub context_image: Option<String>,
    /// Advice from the server: image builds need Docker or Podman and none answers.
    pub note: Option<String>,
    pub phase: Phase,
    /// Why the last save did not go through; the edits stay.
    pub error: Option<String>,
}

fn strs(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| a.iter().filter_map(Value::as_str).map(clean).collect())
        .unwrap_or_default()
}

/// What a state means for the owner.
pub fn state_text(state: &str) -> &'static str {
    match state {
        "ready" => "ready",
        "home" => "installs at the next run",
        "needs_image" => "needs a new image",
        "suggested" => "suggested: found in a subfolder; needs a new image",
        _ => "not checked yet",
    }
}

impl ToolchainsBox {
    /// The box for `GET /api/projects/{name}/toolchains`; `None` without the project or the
    /// catalog.
    pub fn from_info(v: &Value) -> Option<ToolchainsBox> {
        let project = v["project"].as_str()?.to_string();
        let catalog = v["catalog"].as_array()?;
        let mine = v["toolchains"].as_array().cloned().unwrap_or_default();
        let rows = catalog
            .iter()
            .filter_map(|c| {
                let id = c["id"].as_str()?;
                let own = mine.iter().find(|t| t["id"].as_str() == Some(id));
                Some(Row {
                    id: id.to_string(),
                    label: clean(c["label"].as_str().unwrap_or(id)),
                    selected: own.is_some(),
                    source: own.and_then(|t| t["source"].as_str()).map(clean),
                    found_in: own.map(|t| strs(&t["found_in"])).unwrap_or_default(),
                    state: own.and_then(|t| t["state"].as_str()).map(clean),
                })
            })
            .collect::<Vec<_>>();
        if rows.is_empty() {
            return None;
        }
        Some(ToolchainsBox {
            project,
            rows,
            cursor: 0,
            image: v["image"].as_str().map(clean),
            context_image: v["context_image"].as_str().map(clean),
            note: v["runtime_note"]
                .as_str()
                .map(crate::tui::actions::clean_lines)
                .filter(|n| !n.is_empty()),
            phase: Phase::Editing,
            error: None,
        })
    }

    /// The ids checked now, in catalog order.
    pub fn selected(&self) -> Vec<String> {
        self.rows
            .iter()
            .filter(|r| r.selected)
            .map(|r| r.id.clone())
            .collect()
    }

    pub fn key(&mut self, k: KeyEvent) -> Out {
        match self.phase {
            Phase::Saving => {
                return if k.code == KeyCode::Esc {
                    Out::Close
                } else {
                    Out::None
                };
            }
            Phase::Saved(_) if k.code == KeyCode::Char('b') => return Out::Image,
            Phase::Saved(_) => return Out::Close,
            Phase::Editing => {}
        }
        if k.modifiers.contains(KeyModifiers::CONTROL) {
            return Out::None;
        }
        let last = self.rows.len() - 1;
        match k.code {
            KeyCode::Esc => return Out::Close,
            KeyCode::Char('b') => return Out::Image,
            KeyCode::Enter => {
                self.error = None;
                return Out::Save(self.selected());
            }
            KeyCode::Down | KeyCode::Char('j') => self.cursor = (self.cursor + 1).min(last),
            KeyCode::Up | KeyCode::Char('k') => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Char(' ') => {
                let r = &mut self.rows[self.cursor];
                r.selected = !r.selected;
            }
            _ => {}
        }
        Out::None
    }
}

/// One row as it is shown: `[x] Go   installs at the next run   found in go.mod`.
pub fn row_text(r: &Row) -> String {
    let mark = if r.selected { "[x]" } else { "[ ]" };
    let mut s = format!("{mark} {:<8}", r.label);
    if r.selected {
        let state = r.state.as_deref().map_or("will be added", state_text);
        s.push_str(&format!(" {state}"));
        match (r.source.as_deref(), r.found_in.is_empty()) {
            (Some("detected"), false) => {
                s.push_str(&format!(" · found in {}", r.found_in.join(", ")))
            }
            (Some("owner"), _) => s.push_str(" · set by you"),
            _ => {}
        }
    }
    s.trim_end().to_string()
}

/// What a saved change does and when, from the answer of `PUT .../toolchains`.
pub fn saved_lines(v: &Value) -> Vec<String> {
    let ids = |k: &str| strs(&v[k]);
    let mut out = vec![];
    let next = ids("next_run");
    if !next.is_empty() {
        out.push(format!("installs {} at the next run", next.join(", ")));
    }
    for id in ids("needs_image") {
        out.push(format!("{id} needs a new image: b to build it"));
    }
    let removed = ids("removed");
    if !removed.is_empty() {
        out.push(format!(
            "removed {} (nothing is uninstalled)",
            removed.join(", ")
        ));
    }
    if out.is_empty() {
        out.push("nothing changed".into());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn key(c: KeyCode) -> KeyEvent {
        KeyEvent::new(c, KeyModifiers::NONE)
    }

    fn info() -> Value {
        json!({
            "project": "bob",
            "toolchains": [
                {"id": "zig", "source": "detected", "found_in": ["build.zig.zon"], "state": "home"},
                {"id": "go", "source": "owner", "state": "home"},
            ],
            "catalog": [
                {"id": "go", "label": "Go", "install": "home"},
                {"id": "zig", "label": "Zig", "install": "home"},
                {"id": "node", "label": "Node", "install": "home"},
                {"id": "rust", "label": "Rust", "install": "image"},
            ],
            "context_image": "claude-code:latest",
        })
    }

    #[test]
    fn rows_follow_the_catalog_and_check_the_projects_own() {
        let b = ToolchainsBox::from_info(&info()).unwrap();
        assert_eq!(b.selected(), ["go", "zig"]);
        assert_eq!(b.rows.len(), 4);
        assert_eq!(b.context_image.as_deref(), Some("claude-code:latest"));
        assert_eq!(b.image, None);
        assert!(ToolchainsBox::from_info(&json!({"project": "x"})).is_none());
        assert!(ToolchainsBox::from_info(&json!({"project": "x", "catalog": []})).is_none());
    }

    #[test]
    fn the_runtime_note_comes_from_the_server_and_is_not_made_up() {
        let mut v = info();
        assert_eq!(ToolchainsBox::from_info(&v).unwrap().note, None);
        v["runtime_note"] = json!(
            "image builds need Docker or Podman running on this computer; it is not running\nstart it:\n`x` (y)"
        );
        assert_eq!(
            ToolchainsBox::from_info(&v).unwrap().note.as_deref(),
            Some(
                "image builds need Docker or Podman running on this computer; it is not running\nstart it:\n`x` (y)"
            )
        );
    }

    #[test]
    fn rows_say_state_and_where_found() {
        let b = ToolchainsBox::from_info(&info()).unwrap();
        assert_eq!(
            row_text(&b.rows[0]),
            "[x] Go       installs at the next run · set by you"
        );
        assert_eq!(
            row_text(&b.rows[1]),
            "[x] Zig      installs at the next run · found in build.zig.zon"
        );
        assert_eq!(row_text(&b.rows[2]), "[ ] Node");
    }

    #[test]
    fn keys_move_toggle_save_and_cancel() {
        let mut b = ToolchainsBox::from_info(&info()).unwrap();
        b.key(key(KeyCode::Char('j')));
        b.key(key(KeyCode::Char('j')));
        assert_eq!(b.cursor, 2);
        b.key(key(KeyCode::Char(' ')));
        assert_eq!(b.selected(), ["go", "zig", "node"]);
        b.key(key(KeyCode::Char(' ')));
        b.key(key(KeyCode::Down));
        b.key(key(KeyCode::Down));
        assert_eq!(b.cursor, 3, "stops at the last row");
        b.key(key(KeyCode::Up));
        b.key(key(KeyCode::Char('k')));
        b.key(key(KeyCode::Char('k')));
        b.key(key(KeyCode::Char('k')));
        assert_eq!(b.cursor, 0);
        b.key(key(KeyCode::Char(' ')));
        assert_eq!(b.selected(), ["zig"]);
        assert_eq!(b.key(key(KeyCode::Enter)), Out::Save(vec!["zig".into()]));
        assert_eq!(b.key(key(KeyCode::Esc)), Out::Close);
    }

    #[test]
    fn while_saving_only_esc_acts_and_a_saved_box_closes_on_any_key() {
        let mut b = ToolchainsBox::from_info(&info()).unwrap();
        b.phase = Phase::Saving;
        assert_eq!(b.key(key(KeyCode::Enter)), Out::None);
        assert_eq!(b.key(key(KeyCode::Char(' '))), Out::None);
        assert_eq!(b.key(key(KeyCode::Esc)), Out::Close);
        b.phase = Phase::Saved(vec![]);
        assert_eq!(b.key(key(KeyCode::Char('x'))), Out::Close);
    }

    #[test]
    fn b_opens_the_image_box_while_editing_and_once_saved() {
        let mut b = ToolchainsBox::from_info(&info()).unwrap();
        assert_eq!(b.key(key(KeyCode::Char('b'))), Out::Image);
        b.phase = Phase::Saved(vec![]);
        assert_eq!(b.key(key(KeyCode::Char('b'))), Out::Image);
        b.phase = Phase::Saving;
        assert_eq!(b.key(key(KeyCode::Char('b'))), Out::None);
        assert_eq!(
            HINT,
            "j/k move · space toggles · enter saves · b new image · esc cancels"
        );
    }

    #[test]
    fn a_save_says_what_happens_and_when() {
        let v = json!({"next_run": ["go", "zig"], "needs_image": ["rust"], "removed": ["node"]});
        assert_eq!(
            saved_lines(&v),
            [
                "installs go, zig at the next run",
                "rust needs a new image: b to build it",
                "removed node (nothing is uninstalled)",
            ]
        );
        assert_eq!(saved_lines(&json!({})), ["nothing changed"]);
    }

    #[test]
    fn server_text_is_cleaned() {
        let mut v = info();
        v["catalog"][0]["label"] = json!("G\u{1b}[31mo");
        let b = ToolchainsBox::from_info(&v).unwrap();
        assert!(!b.rows[0].label.contains('\u{1b}'));
    }
}
