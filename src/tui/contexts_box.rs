//! The contexts view (jump box: `contexts`): each context of the computer's config with its
//! settings and the projects using it; `e` edits one's table in the owner's editor, `a`
//! adds a missing one, `x` removes one no project uses. No drawing, no I/O. Mirrored by
//! `web/src/lib/contexts.ts`.

use super::actions::clean;
use super::line_input::LineInput;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde_json::Value;

/// One context, as `GET /api/contexts` lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub name: String,
    pub repo_url_template: String,
    pub image: String,
    pub providers: Vec<String>,
    pub toolchains: Vec<String>,
    pub stage_max_secs: Option<u64>,
    /// The projects whose context it is.
    pub projects: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Phase {
    Viewing,
    /// Asking for the clone URL of a context the config lacks.
    Adding {
        name: String,
        field: LineInput,
    },
    /// "Remove this context?"
    ConfirmRemove(String),
    /// A request is out; only `esc` leaves.
    Waiting(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Out {
    None,
    Close,
    /// `e`: edit this context's table.
    Edit(String),
    /// `enter` in the add field.
    Add {
        name: String,
        template: String,
    },
    /// `y` on the removal question.
    Remove(String),
}

/// The key line while viewing.
pub const HINT: &str = "j/k move · e edit · a add · x remove · esc closes";

#[derive(Debug, Clone, PartialEq)]
pub struct ContextsBox {
    pub rows: Vec<Row>,
    pub cursor: usize,
    /// The contexts the computer could still add.
    pub available: Vec<String>,
    pub default_template: String,
    pub config_path: String,
    /// What a change means for running work, from the server.
    pub applies: String,
    pub phase: Phase,
    /// The last answer or refusal, shown under the list.
    pub message: Option<String>,
}

fn strs(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| a.iter().filter_map(Value::as_str).map(clean).collect())
        .unwrap_or_default()
}

impl ContextsBox {
    /// The box for `GET /api/contexts`; `None` when the answer lacks the details.
    pub fn from_value(v: &Value) -> Option<ContextsBox> {
        let rows = v
            .get("details")?
            .as_array()?
            .iter()
            .filter_map(|d| {
                Some(Row {
                    name: clean(d["name"].as_str()?),
                    repo_url_template: clean(d["repo_url_template"].as_str()?),
                    image: clean(d["image"].as_str()?),
                    providers: strs(&d["providers"]),
                    toolchains: strs(&d["toolchains"]),
                    stage_max_secs: d["stage_max_secs"].as_u64(),
                    projects: strs(&d["projects"]),
                })
            })
            .collect();
        Some(ContextsBox {
            rows,
            cursor: 0,
            available: strs(v.get("available")?),
            default_template: clean(v.get("default_template")?.as_str()?),
            config_path: clean(v.get("config_path")?.as_str()?),
            applies: v
                .get("applies")
                .and_then(Value::as_str)
                .map(clean)
                .unwrap_or_default(),
            phase: Phase::Viewing,
            message: None,
        })
    }

    /// Takes the fresh list `new`, keeping the cursor on the same context and the message.
    pub fn refresh(&mut self, new: ContextsBox, message: Option<String>) {
        let on = self.selected().map(|r| r.name.clone());
        *self = ContextsBox {
            cursor: on
                .and_then(|n| new.rows.iter().position(|r| r.name == n))
                .unwrap_or(0),
            message,
            ..new
        };
    }

    pub fn selected(&self) -> Option<&Row> {
        self.rows.get(self.cursor)
    }

    pub fn key(&mut self, k: KeyEvent) -> Out {
        if k.modifiers.contains(KeyModifiers::CONTROL)
            && !matches!(self.phase, Phase::Adding { .. })
        {
            return Out::None;
        }
        match &mut self.phase {
            Phase::Waiting(_) => {
                return if k.code == KeyCode::Esc {
                    Out::Close
                } else {
                    Out::None
                };
            }
            Phase::ConfirmRemove(name) => {
                let name = name.clone();
                self.phase = Phase::Viewing;
                return if k.code == KeyCode::Char('y') {
                    Out::Remove(name)
                } else {
                    Out::None
                };
            }
            Phase::Adding { name, field } => {
                match k.code {
                    KeyCode::Esc => self.phase = Phase::Viewing,
                    KeyCode::Enter => {
                        let (name, template) = (name.clone(), field.as_str().trim().to_string());
                        return Out::Add { name, template };
                    }
                    _ => {
                        field.key(k);
                    }
                }
                return Out::None;
            }
            Phase::Viewing => {}
        }
        self.message = None;
        let last = self.rows.len().saturating_sub(1);
        match k.code {
            KeyCode::Esc | KeyCode::Char('q') => return Out::Close,
            KeyCode::Down | KeyCode::Char('j') => self.cursor = (self.cursor + 1).min(last),
            KeyCode::Up | KeyCode::Char('k') => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Char('e') | KeyCode::Enter => match self.selected() {
                Some(r) => return Out::Edit(r.name.clone()),
                None => self.message = Some("there is no context to edit: a adds one".into()),
            },
            KeyCode::Char('a') => match self.available.first() {
                Some(n) => {
                    self.phase = Phase::Adding {
                        name: n.clone(),
                        field: LineInput::from(self.default_template.as_str()),
                    }
                }
                None => self.message = Some("personal and work are both in the config".into()),
            },
            KeyCode::Char('x') => {
                if let Some(r) = self.selected() {
                    if r.projects.is_empty() {
                        self.phase = Phase::ConfirmRemove(r.name.clone());
                    } else {
                        self.message = Some(format!(
                            "[contexts.{}] is used by {}: move or remove them first",
                            r.name,
                            r.projects.join(", ")
                        ));
                    }
                }
            }
            _ => {}
        }
        Out::None
    }
}

/// The settings of a row, one per line, as they are shown under its name.
pub fn detail_lines(r: &Row) -> Vec<String> {
    let list = |v: &[String], none: &str| {
        if v.is_empty() {
            none.to_string()
        } else {
            v.join(", ")
        }
    };
    vec![
        format!("clone URL: {}", r.repo_url_template),
        format!("image: {}", r.image),
        format!("providers: {}", list(&r.providers, "none")),
        format!("toolchains: {}", list(&r.toolchains, "osh's defaults")),
        format!(
            "stage limit: {}",
            r.stage_max_secs
                .map_or("none".to_string(), |s| format!("{s} s"))
        ),
        if r.projects.is_empty() {
            "used by: no project".to_string()
        } else {
            format!("used by: {}", r.projects.join(", "))
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn key(c: KeyCode) -> KeyEvent {
        KeyEvent::new(c, KeyModifiers::NONE)
    }

    fn sample() -> ContextsBox {
        ContextsBox::from_value(&json!({
            "contexts": ["personal", "work"], "available": [],
            "config_path": "/h/config.toml",
            "default_template": "https://github.com/me/{project}.git",
            "applies": "next run",
            "details": [
                {"name": "personal", "repo_url_template": "https://github.com/me/{project}.git",
                 "image": "claude-code:latest", "providers": ["claude-code"], "toolchains": [],
                 "stage_max_secs": null, "projects": ["app", "lib"]},
                {"name": "work", "repo_url_template": "git@x:o/{project}.git", "image": "i",
                 "providers": [], "toolchains": ["go"], "stage_max_secs": 900, "projects": []},
            ],
        }))
        .unwrap()
    }

    #[test]
    fn rows_come_from_the_details_and_show_every_setting() {
        let b = sample();
        assert_eq!(b.rows.len(), 2);
        assert_eq!(b.applies, "next run");
        let l = detail_lines(&b.rows[0]);
        assert_eq!(l[2], "providers: claude-code");
        assert_eq!(l[3], "toolchains: osh's defaults");
        assert_eq!(l[4], "stage limit: none");
        assert_eq!(l[5], "used by: app, lib");
        let l = detail_lines(&b.rows[1]);
        assert_eq!(l[3], "toolchains: go");
        assert_eq!(l[4], "stage limit: 900 s");
        assert_eq!(l[5], "used by: no project");
        assert!(ContextsBox::from_value(&json!({"contexts": []})).is_none());
    }

    #[test]
    fn e_edits_the_selected_one_and_j_k_move() {
        let mut b = sample();
        assert_eq!(b.key(key(KeyCode::Char('e'))), Out::Edit("personal".into()));
        b.key(key(KeyCode::Char('j')));
        b.key(key(KeyCode::Char('j')));
        assert_eq!(b.cursor, 1);
        assert_eq!(b.key(key(KeyCode::Enter)), Out::Edit("work".into()));
        b.key(key(KeyCode::Char('k')));
        assert_eq!(b.cursor, 0);
        assert_eq!(b.key(key(KeyCode::Esc)), Out::Close);
    }

    #[test]
    fn removal_asks_first_and_names_the_projects_that_use_it() {
        let mut b = sample();
        b.key(key(KeyCode::Char('x')));
        assert_eq!(b.phase, Phase::Viewing);
        let m = b.message.clone().unwrap();
        assert!(m.contains("used by app, lib"), "{m}");
        b.key(key(KeyCode::Char('j')));
        b.key(key(KeyCode::Char('x')));
        assert_eq!(b.phase, Phase::ConfirmRemove("work".into()));
        assert_eq!(b.key(key(KeyCode::Char('n'))), Out::None);
        assert_eq!(b.phase, Phase::Viewing);
        b.key(key(KeyCode::Char('x')));
        assert_eq!(b.key(key(KeyCode::Char('y'))), Out::Remove("work".into()));
    }

    #[test]
    fn a_adds_a_missing_context_with_the_url_prefilled() {
        let mut b = sample();
        b.key(key(KeyCode::Char('a')));
        assert_eq!(
            b.message.as_deref(),
            Some("personal and work are both in the config")
        );
        b.available = vec!["work".into()];
        b.key(key(KeyCode::Char('a')));
        assert!(matches!(&b.phase, Phase::Adding { name, field }
            if name == "work" && field == "https://github.com/me/{project}.git"));
        b.key(key(KeyCode::Char('x')));
        match b.key(key(KeyCode::Enter)) {
            Out::Add { name, template } => {
                assert_eq!(name, "work");
                assert_eq!(template, "https://github.com/me/{project}.gitx");
            }
            o => panic!("{o:?}"),
        }
        let mut b = sample();
        b.available = vec!["work".into()];
        b.key(key(KeyCode::Char('a')));
        assert_eq!(b.key(key(KeyCode::Esc)), Out::None);
        assert_eq!(b.phase, Phase::Viewing);
    }

    #[test]
    fn a_fresh_list_keeps_the_cursor_on_the_same_context() {
        let mut b = sample();
        b.key(key(KeyCode::Char('j')));
        let mut new = sample();
        new.rows.remove(0);
        b.refresh(new, Some("saved".into()));
        assert_eq!((b.cursor, b.message.as_deref()), (0, Some("saved")));
        assert_eq!(b.rows[0].name, "work");
    }
}
