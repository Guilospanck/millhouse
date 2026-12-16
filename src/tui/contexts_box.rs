//! The contexts view (jump box: `contexts`): a list of the computer's contexts, `enter` opens
//! one as a details view with a row per setting (the editable ones edited in place), `e`
//! edits its whole table in the owner's editor, `a` adds a missing context, `x` removes one
//! no project uses. No drawing, no I/O. Mirrored by `web/src/lib/contexts.ts`.

use super::actions::clean;
use super::line_input::LineInput;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde_json::{Value, json};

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

/// The settings the details view edits in place, in the order it lists them: the key in
/// the table, the label, and what to type.
pub const FIELDS: [(&str, &str, &str); 5] = [
    (
        "repo_url_template",
        "code from",
        "a clone URL with {project} in it",
    ),
    ("image", "agent runs in", "the sandbox image"),
    ("providers", "agent login", "comma separated, at least one"),
    (
        "toolchains",
        "languages",
        "comma separated; empty for osh's defaults",
    ),
    (
        "stage_max_secs",
        "time limit",
        "whole seconds per step; empty for no limit",
    ),
];

/// The one-line explanation of what a context is.
pub const TITLE_NOTE: &str = "shared settings for a group of projects";
/// The two lines under the details: when a change applies.
pub const APPLIES_NOW: &str = "Changes apply to work that starts after you save.";
pub const APPLIES_KEEP: &str = "Projects that already have a sandbox keep their old one.";

impl Row {
    /// How the details view shows setting `i` of [`FIELDS`].
    pub fn shown(&self, i: usize) -> String {
        let list = |v: &[String], none: &str| {
            if v.is_empty() {
                none.to_string()
            } else {
                v.join(", ")
            }
        };
        match i {
            0 => self.repo_url_template.clone(),
            1 => self.image.clone(),
            2 => list(&self.providers, "none"),
            3 => list(&self.toolchains, "osh's defaults"),
            _ => self
                .stage_max_secs
                .map_or("none".to_string(), |s| format!("{s} s per step")),
        }
    }

    /// The text setting `i` starts from when it is edited.
    pub fn input_text(&self, i: usize) -> String {
        match i {
            0 => self.repo_url_template.clone(),
            1 => self.image.clone(),
            2 => self.providers.join(", "),
            3 => self.toolchains.join(", "),
            _ => self
                .stage_max_secs
                .map(|s| s.to_string())
                .unwrap_or_default(),
        }
    }

    /// The projects using it, as the list says it.
    pub fn used_short(&self) -> String {
        match self.projects.len() {
            0 => "(no project)".to_string(),
            1 => "used by: 1 project".to_string(),
            n => format!("used by: {n} projects"),
        }
    }

    /// The project names, as the details view says it.
    pub fn used_by(&self) -> String {
        if self.projects.is_empty() {
            "(no project)".to_string()
        } else {
            self.projects.join(", ")
        }
    }
}

/// The JSON value of what was typed for setting `i`, or what is wrong with it.
pub fn field_value(i: usize, typed: &str) -> Result<Value, String> {
    let t = typed.trim();
    let list = || -> Vec<&str> {
        t.split(',')
            .map(str::trim)
            .filter(|x| !x.is_empty())
            .collect()
    };
    match i {
        0 | 1 => Ok(json!(t)),
        2 | 3 => Ok(json!(list())),
        _ if t.is_empty() || t == "none" => Ok(Value::Null),
        _ => t
            .parse::<u64>()
            .map(|n| json!(n))
            .map_err(|_| "a whole number of seconds, or empty for no limit".to_string()),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Phase {
    Viewing,
    /// A setting being typed in place; `error` is the server's reason for the last try.
    Editing {
        input: LineInput,
        error: Option<String>,
    },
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
    /// `enter` on a setting being edited in place.
    SaveField {
        name: String,
        field: &'static str,
        value: Value,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct ContextsBox {
    pub rows: Vec<Row>,
    /// The selected context.
    pub cursor: usize,
    /// Whether the details of the selected context are open (else the list is).
    pub details: bool,
    /// The selected setting of [`FIELDS`] in the details.
    pub field: usize,
    /// The contexts the computer could still add.
    pub available: Vec<String>,
    pub default_template: String,
    pub config_path: String,
    /// What a change means for running work, from the server.
    pub applies: String,
    pub phase: Phase,
    /// The last answer or refusal, shown under the list.
    pub message: Option<String>,
    /// What was typed when a save went out: it comes back if the server refuses it.
    pub last_input: Option<LineInput>,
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
            details: false,
            field: 0,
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
            last_input: None,
        })
    }

    /// Takes the fresh list `new`, keeping the cursor on the same context (and its open
    /// details and selected setting) and the message.
    pub fn refresh(&mut self, new: ContextsBox, message: Option<String>) {
        let on = self.selected().map(|r| r.name.clone());
        let found = on.and_then(|n| new.rows.iter().position(|r| r.name == n));
        *self = ContextsBox {
            cursor: found.unwrap_or(0),
            details: self.details && found.is_some(),
            field: self.field,
            message,
            ..new
        };
    }

    pub fn selected(&self) -> Option<&Row> {
        self.rows.get(self.cursor)
    }

    /// Whether `x` removes the selected context: not the only one, not one a project uses.
    pub fn can_remove(&self) -> bool {
        self.rows.len() >= 2 && self.selected().is_some_and(|r| r.projects.is_empty())
    }

    /// Whether `a` adds a context.
    pub fn can_add(&self) -> bool {
        !self.available.is_empty()
    }

    /// The key line for the state the box is in: only keys that work now.
    pub fn hint(&self) -> String {
        let mut h: Vec<&str> = vec![];
        match &self.phase {
            Phase::Editing { .. } => return "enter saves · esc cancels".into(),
            Phase::Adding { .. } => return "enter adds it · esc cancels".into(),
            Phase::ConfirmRemove(_) => return "y removes it · any other key cancels".into(),
            Phase::Waiting(_) => return "esc closes".into(),
            Phase::Viewing => {}
        }
        if self.details {
            h.push("j/k move");
            h.push("enter edits");
            h.push("e edit as text");
            if self.can_remove() {
                h.push("x remove");
            }
            h.push("esc back");
        } else {
            if self.rows.len() >= 2 {
                h.push("j/k move");
            }
            if !self.rows.is_empty() {
                h.push("enter opens");
                h.push("e edit as text");
            }
            if self.can_add() {
                h.push("a add");
            }
            if self.can_remove() {
                h.push("x remove");
            }
            h.push("esc closes");
        }
        h.join(" · ")
    }

    pub fn key(&mut self, k: KeyEvent) -> Out {
        if k.modifiers.contains(KeyModifiers::CONTROL)
            && !matches!(self.phase, Phase::Adding { .. } | Phase::Editing { .. })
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
            Phase::Editing { input, error } => {
                match k.code {
                    KeyCode::Esc => self.phase = Phase::Viewing,
                    KeyCode::Enter => {
                        let Some(r) = self.rows.get(self.cursor) else {
                            self.phase = Phase::Viewing;
                            return Out::None;
                        };
                        if input.as_str().trim() == r.input_text(self.field) {
                            self.phase = Phase::Viewing;
                            return Out::None;
                        }
                        match field_value(self.field, input.as_str()) {
                            Ok(value) => {
                                let name = r.name.clone();
                                self.last_input = Some(input.clone());
                                self.phase = Phase::Waiting("saving…".into());
                                return Out::SaveField {
                                    name,
                                    field: FIELDS[self.field].0,
                                    value,
                                };
                            }
                            Err(e) => *error = Some(e),
                        }
                    }
                    _ => {
                        input.key(k);
                    }
                }
                return Out::None;
            }
            Phase::Viewing => {}
        }
        self.message = None;
        let last = if self.details {
            FIELDS.len() - 1
        } else {
            self.rows.len().saturating_sub(1)
        };
        let at = if self.details {
            &mut self.field
        } else {
            &mut self.cursor
        };
        match k.code {
            KeyCode::Esc | KeyCode::Char('q') if self.details => self.details = false,
            KeyCode::Esc | KeyCode::Char('q') => return Out::Close,
            KeyCode::Down | KeyCode::Char('j') => *at = (*at + 1).min(last),
            KeyCode::Up | KeyCode::Char('k') => *at = at.saturating_sub(1),
            KeyCode::Enter if self.details => {
                if let Some(r) = self.rows.get(self.cursor) {
                    self.phase = Phase::Editing {
                        input: LineInput::from(r.input_text(self.field).as_str()),
                        error: None,
                    };
                }
            }
            KeyCode::Enter if !self.rows.is_empty() => {
                self.details = true;
                self.field = 0;
            }
            KeyCode::Char('e') => {
                if let Some(r) = self.selected() {
                    return Out::Edit(r.name.clone());
                }
            }
            KeyCode::Char('a') if !self.details && self.can_add() => {
                self.phase = Phase::Adding {
                    name: self.available[0].clone(),
                    field: LineInput::from(self.default_template.as_str()),
                }
            }
            KeyCode::Char('x') if self.can_remove() => {
                if let Some(r) = self.selected() {
                    self.phase = Phase::ConfirmRemove(r.name.clone());
                }
            }
            _ => {}
        }
        Out::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn key(c: KeyCode) -> KeyEvent {
        KeyEvent::new(c, KeyModifiers::NONE)
    }

    fn typed(b: &mut ContextsBox, s: &str) {
        for c in s.chars() {
            b.key(key(KeyCode::Char(c)));
        }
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
                 "providers": ["a", "b"], "toolchains": ["go"], "stage_max_secs": 900, "projects": []},
            ],
        }))
        .unwrap()
    }

    fn one() -> ContextsBox {
        let mut b = sample();
        b.rows.truncate(1);
        b.rows[0].projects.clear();
        b.available = vec!["work".into()];
        b
    }

    #[test]
    fn rows_say_what_each_setting_is_and_who_uses_the_context() {
        let b = sample();
        assert_eq!(b.rows.len(), 2);
        assert_eq!(b.rows[0].used_short(), "used by: 2 projects");
        assert_eq!(b.rows[1].used_short(), "(no project)");
        assert_eq!(b.rows[0].used_by(), "app, lib");
        assert_eq!(b.rows[0].shown(3), "osh's defaults");
        assert_eq!(b.rows[0].shown(4), "none");
        assert_eq!(b.rows[1].shown(2), "a, b");
        assert_eq!(b.rows[1].shown(4), "900 s per step");
        assert_eq!(b.rows[1].input_text(2), "a, b");
        assert_eq!(b.rows[1].input_text(4), "900");
        assert!(ContextsBox::from_value(&json!({"contexts": []})).is_none());
    }

    #[test]
    fn the_list_shows_j_k_only_with_two_contexts_and_enter_opens_the_details() {
        let mut b = sample();
        assert_eq!(
            b.hint(),
            "j/k move · enter opens · e edit as text · esc closes"
        );
        b.key(key(KeyCode::Char('j')));
        b.key(key(KeyCode::Char('j')));
        assert_eq!(b.cursor, 1);
        b.key(key(KeyCode::Up));
        assert_eq!(b.cursor, 0);
        b.key(key(KeyCode::Enter));
        assert!(b.details);
        assert_eq!(b.rows[b.cursor].name, "personal");
        // a single context: no j/k in the hint
        let mut b = one();
        assert_eq!(
            b.hint(),
            "enter opens · e edit as text · a add · esc closes"
        );
        assert_eq!(b.key(key(KeyCode::Esc)), Out::Close);
    }

    #[test]
    fn the_details_move_field_by_field_over_the_editable_ones_and_esc_goes_back() {
        let mut b = sample();
        b.key(key(KeyCode::Enter));
        assert_eq!((b.details, b.field), (true, 0));
        for _ in 0..9 {
            b.key(key(KeyCode::Char('j')));
        }
        assert_eq!(b.field, FIELDS.len() - 1);
        b.key(key(KeyCode::Up));
        assert_eq!(b.field, 3);
        assert_eq!(b.key(key(KeyCode::Esc)), Out::None);
        assert!(!b.details);
        assert_eq!(b.key(key(KeyCode::Esc)), Out::Close);
        // `e` opens the whole table from both
        b.key(key(KeyCode::Enter));
        assert_eq!(b.key(key(KeyCode::Char('e'))), Out::Edit("personal".into()));
    }

    #[test]
    fn a_field_is_typed_in_place_and_enter_saves_it() {
        let mut b = sample();
        b.key(key(KeyCode::Char('j')));
        b.key(key(KeyCode::Enter));
        b.key(key(KeyCode::Char('j')));
        b.key(key(KeyCode::Enter));
        let Phase::Editing { input, error: None } = &b.phase else {
            panic!("{:?}", b.phase)
        };
        assert_eq!(input, "i");
        assert_eq!(b.hint(), "enter saves · esc cancels");
        typed(&mut b, "mg");
        assert_eq!(
            b.key(key(KeyCode::Enter)),
            Out::SaveField {
                name: "work".into(),
                field: "image",
                value: json!("img")
            }
        );
        assert!(matches!(b.phase, Phase::Waiting(_)));
        assert_eq!(b.last_input.as_ref().map(|i| i.as_str()), Some("img"));
    }

    #[test]
    fn lists_and_the_limit_are_typed_as_text_and_sent_as_values() {
        assert_eq!(field_value(2, " a, b ,,c"), Ok(json!(["a", "b", "c"])));
        assert_eq!(field_value(3, ""), Ok(json!([])));
        assert_eq!(field_value(4, "90"), Ok(json!(90)));
        assert_eq!(field_value(4, ""), Ok(Value::Null));
        assert!(field_value(4, "ten").is_err());
        let mut b = sample();
        b.key(key(KeyCode::Char('j')));
        b.key(key(KeyCode::Enter));
        for _ in 0..4 {
            b.key(key(KeyCode::Char('j')));
        }
        b.key(key(KeyCode::Enter));
        typed(&mut b, "x");
        // 900x is no number: it stays in the field with the reason
        assert_eq!(b.key(key(KeyCode::Enter)), Out::None);
        assert!(matches!(&b.phase, Phase::Editing { input, error: Some(e) }
            if input == "900x" && e.contains("whole number")));
    }

    #[test]
    fn esc_cancels_and_an_unchanged_value_saves_nothing() {
        let mut b = sample();
        b.key(key(KeyCode::Enter));
        b.key(key(KeyCode::Enter));
        typed(&mut b, "zz");
        assert_eq!(b.key(key(KeyCode::Esc)), Out::None);
        assert_eq!(b.phase, Phase::Viewing);
        assert!(b.details);
        b.key(key(KeyCode::Enter));
        assert_eq!(b.key(key(KeyCode::Enter)), Out::None);
        assert_eq!(b.phase, Phase::Viewing);
    }

    #[test]
    fn x_is_offered_only_for_an_unused_context_when_there_are_two() {
        let mut b = sample();
        // personal is used: no x in the hint, and the key does nothing
        assert!(!b.hint().contains("x remove"));
        b.key(key(KeyCode::Char('x')));
        assert_eq!(b.phase, Phase::Viewing);
        b.key(key(KeyCode::Enter));
        assert!(!b.hint().contains("x remove"));
        b.key(key(KeyCode::Esc));
        b.key(key(KeyCode::Char('j')));
        assert!(b.hint().contains("x remove"));
        b.key(key(KeyCode::Char('x')));
        assert_eq!(b.phase, Phase::ConfirmRemove("work".into()));
        assert_eq!(b.key(key(KeyCode::Char('n'))), Out::None);
        assert_eq!(b.phase, Phase::Viewing);
        b.key(key(KeyCode::Char('x')));
        assert_eq!(b.key(key(KeyCode::Char('y'))), Out::Remove("work".into()));
        // from the details too
        let mut b = sample();
        b.key(key(KeyCode::Char('j')));
        b.key(key(KeyCode::Enter));
        assert!(b.hint().contains("x remove"));
        b.key(key(KeyCode::Char('x')));
        assert_eq!(b.phase, Phase::ConfirmRemove("work".into()));
        // the only context: hidden even when unused
        let mut b = one();
        assert!(!b.hint().contains("x remove"));
        b.key(key(KeyCode::Char('x')));
        assert_eq!(b.phase, Phase::Viewing);
    }

    #[test]
    fn a_is_offered_only_when_a_context_is_missing() {
        let mut b = sample();
        assert!(!b.hint().contains("a add"));
        b.key(key(KeyCode::Char('a')));
        assert_eq!(b.phase, Phase::Viewing);
        let mut b = one();
        assert!(b.hint().contains("a add"));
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
        let mut b = one();
        b.key(key(KeyCode::Char('a')));
        assert_eq!(b.key(key(KeyCode::Esc)), Out::None);
        assert_eq!(b.phase, Phase::Viewing);
    }

    #[test]
    fn a_fresh_list_keeps_the_cursor_the_open_details_and_the_field() {
        let mut b = sample();
        b.key(key(KeyCode::Char('j')));
        b.key(key(KeyCode::Enter));
        b.key(key(KeyCode::Char('j')));
        let new = sample();
        b.refresh(new, Some("saved".into()));
        assert_eq!((b.cursor, b.details, b.field), (1, true, 1));
        assert_eq!(b.message.as_deref(), Some("saved"));
        let mut new = sample();
        new.rows.remove(1);
        b.refresh(new, None);
        assert_eq!((b.cursor, b.details), (0, false));
    }
}
