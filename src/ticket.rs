//! Ticket model and its Markdown file format (TOML front matter between `+++` lines).

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Context {
    Personal,
    Work,
}

#[derive(
    Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default, schemars::JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum Priority {
    Urgent,
    High,
    #[default]
    Normal,
    Low,
}

#[derive(
    Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    #[default]
    Backlog,
    Queued,
    Working,
    NeedsYou,
    InReview,
    Blocked,
    Done,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Attachment {
    pub name: String,
    pub media_type: String,
    pub size: u64,
    pub added_by: String,
    #[serde(with = "time::serde::rfc3339")]
    pub added_at: OffsetDateTime,
}

/// A question an agent stopped to ask the owner. Set with the status `needs_you`; cleared
/// when the owner answers or the ticket moves to another status.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Question {
    pub text: String,
    #[serde(default)]
    pub choices: Vec<String>,
    /// The playbook step that asked.
    pub step: String,
    #[serde(with = "time::serde::rfc3339")]
    pub asked_at: OffsetDateTime,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct HistoryEntry {
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
    pub actor: String,
    pub text: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Ticket {
    /// Taken from the file name; never stored in the file (see `FrontMatter`).
    pub id: String,
    pub title: Option<String>,
    /// The folder the file lives in; never stored in the file. `parse` leaves it `None`.
    pub project: Option<String>,
    pub tags: Vec<String>,
    pub priority: Priority,
    pub status: Status,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    pub attachments: Vec<Attachment>,
    pub history: Vec<HistoryEntry>,
    /// Markdown body; not part of the front matter (see `FrontMatter`).
    pub description: String,
    /// Pull request opened for this ticket; omitted from the file and JSON when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr_url: Option<String>,
    /// The open question while the status is `needs_you`; omitted when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question: Option<Question>,
    /// Why the ticket is blocked, when a client can act on it (`github_token`); set with
    /// the blocked status, cleared by any other status; omitted when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_kind: Option<String>,
    /// Front matter keys this version does not know (an owner's own key, a typo). Kept
    /// so a store write never drops them; not part of the API JSON.
    #[serde(skip)]
    pub extra: toml::Table,
}

/// Front matter as written in the file. Lenient: everything may be absent. There is no
/// `project` key: the folder is the project (the store sets `Ticket::project`), so a
/// hand-written `project` line is an unknown key, kept in `extra`.
#[derive(Serialize, Deserialize)]
struct FrontMatter {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    tags: Vec<String>,
    #[serde(default)]
    priority: Priority,
    #[serde(default)]
    status: Status,
    #[serde(default = "epoch", with = "time::serde::rfc3339")]
    created_at: OffsetDateTime,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    attachments: Vec<Attachment>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    history: Vec<HistoryEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pr_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    question: Option<Question>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    blocked_kind: Option<String>,
    /// Every other key, written back unchanged.
    #[serde(flatten)]
    extra: toml::Table,
}

fn epoch() -> OffsetDateTime {
    OffsetDateTime::UNIX_EPOCH
}

const FENCE: &str = "+++";

/// A line that `parse` would, or nearly would, take as the closing fence. Stricter than
/// `parse` (which only strips `\r`): any trailing whitespace is ignored.
fn is_fence_line(line: &str) -> bool {
    line.trim_end() == FENCE
}

/// Make multi-line text safe to store in the front matter: every line that is a fence
/// line gets a single leading space, so it can no longer close the front matter. Other
/// lines are unchanged. Used for history text (comments and notes are multi-line by
/// design); `Ticket::render` refuses anything that slips past.
pub fn neutralise_fence_lines(text: &str) -> String {
    text.split('\n')
        .map(|l| {
            if is_fence_line(l) {
                format!(" {l}")
            } else {
                l.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

impl Ticket {
    /// The history entry that blocked the ticket: the latest status change to blocked, or the
    /// latest hand edit that changed the status; else the latest entry.
    pub fn blocked_reason(&self) -> String {
        let blocks = |h: &&HistoryEntry| {
            let set = h.text.starts_with("set status ")
                && h.text
                    .lines()
                    .next()
                    .is_some_and(|l| l.contains("→ blocked"));
            let by_hand = h.actor == crate::store::HAND_EDIT
                && h.text.strip_prefix("edited by hand: ").is_some_and(|rest| {
                    let fields = rest.split(';').next().unwrap_or_default();
                    fields.split(", ").any(|f| f == "status")
                });
            set || by_hand
        };
        self.history
            .iter()
            .rev()
            .find(blocks)
            .or(self.history.last())
            .map(|h| h.text.clone())
            .unwrap_or_default()
    }

    /// Parse a ticket file. Only syntactically broken front matter is an error;
    /// missing required fields are reported by [`Ticket::problems`].
    pub fn parse(id: &str, text: &str) -> Result<Ticket, String> {
        let rest = text
            .strip_prefix("+++\n")
            .or_else(|| text.strip_prefix("+++\r\n"))
            .ok_or("missing opening +++ line")?;
        let mut offset = 0;
        let mut close = None;
        for line in rest.split_inclusive('\n') {
            if line.trim_end_matches(['\r', '\n']) == FENCE {
                close = Some((offset, offset + line.len()));
                break;
            }
            offset += line.len();
        }
        let (fm_end, body_start) = close.ok_or("missing closing +++ line")?;
        let mut fm: FrontMatter =
            toml::from_str(&rest[..fm_end]).map_err(|e| format!("invalid front matter: {e}"))?;
        // A ticket's context comes from its project; a stray `context` key (an old file, a
        // hand edit) is ignored and never written back.
        fm.extra.remove("context");
        Ok(Ticket {
            id: id.to_string(),
            title: fm.title,
            project: None,
            tags: fm.tags,
            priority: fm.priority,
            status: fm.status,
            created_at: fm.created_at,
            attachments: fm.attachments,
            history: fm.history,
            description: rest[body_start..].to_string(),
            pr_url: fm.pr_url,
            question: fm.question,
            blocked_kind: fm.blocked_kind,
            extra: fm.extra,
        })
    }

    /// Render to the file format; `parse(id, &t.render()?)` returns `t` but for
    /// `project`, which is not written.
    ///
    /// `parse` ends the front matter at the first `+++` line, and TOML writes a string
    /// containing newlines as a multi-line `"""` string whose lines appear verbatim. A
    /// value with a `+++` line would therefore cut the front matter short and leave the
    /// file unparseable. Rather than write such a file, this returns an error. The store
    /// rejects newlines in single-line fields and neutralises multi-line history text
    /// with [`neutralise_fence_lines`], so this error only fires on a value built some
    /// other way (for example a hand-edited actor name).
    pub fn render(&self) -> Result<String, String> {
        let fm = FrontMatter {
            title: self.title.clone(),
            tags: self.tags.clone(),
            priority: self.priority,
            status: self.status,
            created_at: self.created_at,
            attachments: self.attachments.clone(),
            history: self.history.clone(),
            pr_url: self.pr_url.clone(),
            question: self.question.clone(),
            blocked_kind: self.blocked_kind.clone(),
            extra: self.extra.clone(),
        };
        let toml = toml::to_string(&fm).map_err(|e| format!("front matter: {e}"))?;
        if toml.lines().any(is_fence_line) {
            return Err(format!(
                "a front matter value contains a line equal to {FENCE}"
            ));
        }
        Ok(format!("{FENCE}\n{toml}{FENCE}\n{}", self.description))
    }

    /// One entry per missing or empty required field.
    pub fn problems(&self) -> Vec<String> {
        let blank = |o: &Option<String>| o.as_deref().is_none_or(|s| s.trim().is_empty());
        let mut out = Vec::new();
        if blank(&self.title) {
            out.push("missing title".to_string());
        }
        if blank(&self.project) {
            out.push("missing project".to_string());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    fn full() -> Ticket {
        Ticket {
            id: "abc".into(),
            title: Some("Fix login".into()),
            // Not part of the file: a parsed ticket has none.
            project: None,
            tags: vec!["bug".into(), "auth".into()],
            priority: Priority::High,
            status: Status::InReview,
            created_at: datetime!(2026-11-13 10:00:00 UTC),
            attachments: vec![Attachment {
                name: "log.txt".into(),
                media_type: "text/plain".into(),
                size: 42,
                added_by: "agent".into(),
                added_at: datetime!(2026-11-13 11:00:00 UTC),
            }],
            history: vec![HistoryEntry {
                at: datetime!(2026-11-13 12:00:00 UTC),
                actor: "me".into(),
                text: "started".into(),
            }],
            description: "line one\n\nline three\n".into(),
            pr_url: None,
            question: None,
            blocked_kind: None,
            extra: toml::Table::new(),
        }
    }

    #[test]
    fn needs_you_round_trips_as_snake_case() {
        let mut t = full();
        t.status = Status::NeedsYou;
        t.question = Some(Question {
            text: "Which one?".into(),
            choices: vec!["a".into(), "b".into()],
            step: "agent".into(),
            asked_at: datetime!(2026-11-20 09:00:00 UTC),
        });
        let out = t.render().unwrap();
        assert!(out.contains("status = \"needs_you\""), "{out}");
        assert_eq!(Ticket::parse("abc", &out).unwrap(), t);
        t.question = None;
        assert!(!t.render().unwrap().contains("question"));
    }

    #[test]
    fn pr_url_round_trips_and_is_omitted_when_none() {
        let mut t = full();
        let out = t.render().unwrap();
        assert!(!out.contains("pr_url"), "{out}");
        t.pr_url = Some("https://github.com/o/r/pull/1".into());
        let out = t.render().unwrap();
        assert!(
            out.contains("pr_url = \"https://github.com/o/r/pull/1\""),
            "{out}"
        );
        assert_eq!(Ticket::parse("abc", &out).unwrap(), t);
        assert!(t.extra.is_empty());
    }

    #[test]
    fn render_then_parse_round_trips() {
        let t = full();
        let parsed = Ticket::parse("abc", &t.render().unwrap()).unwrap();
        assert_eq!(parsed, t);
    }

    /// No line between the fences may be a fence line, whatever the field contents.
    fn front_matter_has_bare_fence(text: &str) -> bool {
        let inner = &text[FENCE.len() + 1..];
        let end = inner.rfind(&format!("\n{FENCE}\n")).unwrap();
        inner[..end].lines().any(|l| l.trim_end() == FENCE)
    }

    #[test]
    fn render_never_writes_a_bare_fence_line_in_front_matter() {
        let values = [
            "a\n+++\nb",
            "+++",
            "+++\n",
            "\n+++",
            "a\n+++\r\nb",
            "a\n+++  \nb",
            "a\r\n+++\r\nb",
            "a\n+++\tb",
            "'''\n+++\n'''",
            "\"\"\"\n+++\n\"\"\"",
        ];
        let setters: [fn(&mut Ticket, &str); 5] = [
            |t, v| t.history[0].text = v.into(),
            |t, v| t.history[0].actor = v.into(),
            |t, v| t.title = Some(v.into()),
            |t, v| t.tags = vec![v.into()],
            |t, v| t.attachments[0].added_by = v.into(),
        ];
        for v in values {
            for (i, set) in setters.iter().enumerate() {
                let mut t = full();
                set(&mut t, v);
                if let Ok(text) = t.render() {
                    assert!(
                        !front_matter_has_bare_fence(&text),
                        "field {i} {v:?}: {text}"
                    );
                    assert_eq!(Ticket::parse("abc", &text).unwrap(), t, "field {i} {v:?}");
                }
            }
        }
        // The reviewer's case is refused outright.
        let mut t = full();
        t.history[0].text = "a\n+++\nb".into();
        assert!(t.render().is_err());
        // A neutralised value renders, has no bare fence and round-trips.
        let mut t = full();
        t.history[0].text = neutralise_fence_lines("a\n+++\nb");
        let text = t.render().unwrap();
        assert!(!front_matter_has_bare_fence(&text));
        assert_eq!(Ticket::parse("abc", &text).unwrap(), t);
        // The description body may contain fence lines; it is outside the front matter.
        let mut t = full();
        t.description = "x\n+++\ny\n".into();
        assert_eq!(Ticket::parse("abc", &t.render().unwrap()).unwrap(), t);
    }

    #[test]
    fn neutralise_prefixes_only_fence_lines() {
        assert_eq!(neutralise_fence_lines("a\n+++\nb"), "a\n +++\nb");
        assert_eq!(neutralise_fence_lines("+++"), " +++");
        assert_eq!(neutralise_fence_lines("+++ \r\nx"), " +++ \r\nx");
        assert_eq!(neutralise_fence_lines("a +++\n++++\n"), "a +++\n++++\n");
    }

    #[test]
    fn parse_defaults_priority_normal_and_status_backlog() {
        let text = "+++\ntitle = \"T\"\ncreated_at = \"2026-11-13T10:00:00Z\"\n+++\nbody\n";
        let mut t = Ticket::parse("x", text).unwrap();
        assert_eq!(t.priority, Priority::Normal);
        assert_eq!(t.status, Status::Backlog);
        t.project = Some("p".into());
        assert!(t.problems().is_empty());
    }

    #[test]
    fn a_stray_context_key_is_ignored_and_not_written_back() {
        let text = "+++\ntitle = \"T\"\ncontext = \"personal\"\ncreated_at = \"2026-11-13T10:00:00Z\"\n+++\nbody\n";
        let t = Ticket::parse("x", text).unwrap();
        assert!(t.extra.is_empty());
        let out = t.render().unwrap();
        assert!(!out.contains("context"), "{out}");
        // Even a malformed value is no error.
        let text = "+++\ntitle = \"T\"\ncontext = 7\n+++\n";
        assert!(Ticket::parse("x", text).is_ok());
    }

    #[test]
    fn missing_required_fields_are_reported() {
        let text = "+++\ntitle = \"T\"\ncreated_at = \"2026-11-13T10:00:00Z\"\n+++\n";
        let t = Ticket::parse("x", text).unwrap();
        assert_eq!(t.problems(), vec!["missing project"]);
    }

    #[test]
    fn empty_title_counts_as_missing() {
        let text = "+++\ntitle = \"  \"\ncreated_at = \"2026-11-13T10:00:00Z\"\n+++\n";
        let mut t = Ticket::parse("x", text).unwrap();
        t.project = Some("p".into());
        assert_eq!(t.problems(), vec!["missing title"]);
    }

    #[test]
    fn unknown_front_matter_keys_round_trip() {
        let text = "+++\ntitle = \"T\"\nnotes = \"keep me\"\npriorty = \"high\"\n[extra_table]\nk = 1\n+++\nbody\n";
        let t = Ticket::parse("x", text).unwrap();
        let out = t.render().unwrap();
        assert!(out.contains("notes = \"keep me\""), "{out}");
        assert!(out.contains("priorty = \"high\""), "{out}");
        assert!(out.contains("[extra_table]"), "{out}");
        assert_eq!(Ticket::parse("x", &out).unwrap(), t);
        // Unknown keys never count as problems.
        assert_eq!(t.problems(), vec!["missing project"]);
        // A known key keeps its meaning.
        assert_eq!(t.priority, Priority::Normal);
    }

    #[test]
    fn render_has_no_project_line() {
        let mut t = full();
        t.project = Some("web".into());
        let out = t.render().unwrap();
        assert!(!out.contains("project"), "{out}");
        t.project = None;
        assert_eq!(Ticket::parse("abc", &out).unwrap(), t);
    }

    #[test]
    fn a_project_line_is_kept_as_an_unknown_key() {
        let text = "+++\ntitle = \"T\"\nproject = \"x\"\n+++\nbody\n";
        let t = Ticket::parse("x", text).unwrap();
        assert_eq!(t.project, None);
        assert_eq!(t.extra.get("project"), Some(&toml::Value::from("x")));
        let out = t.render().unwrap();
        assert!(out.contains("project = \"x\""), "{out}");
    }

    #[test]
    fn broken_front_matter_is_an_error() {
        assert!(Ticket::parse("x", "+++\ntitle = \n+++\n").is_err());
        assert!(Ticket::parse("x", "no front matter").is_err());
    }
}
