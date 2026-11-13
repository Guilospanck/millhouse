//! Ticket model and its Markdown file format (TOML front matter between `+++` lines).

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Context {
    Personal,
    Work,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Priority {
    Urgent,
    High,
    #[default]
    Normal,
    Low,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    #[default]
    Backlog,
    Queued,
    Working,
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

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct HistoryEntry {
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
    pub actor: String,
    pub text: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Ticket {
    /// Taken from the file name; never stored in the file.
    #[serde(skip)]
    pub id: String,
    pub title: Option<String>,
    pub project: Option<String>,
    pub context: Option<Context>,
    pub tags: Vec<String>,
    pub priority: Priority,
    pub status: Status,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    pub attachments: Vec<Attachment>,
    pub history: Vec<HistoryEntry>,
    /// Markdown body; not part of the front matter.
    #[serde(skip)]
    pub description: String,
}

/// Front matter as written in the file. Lenient: everything may be absent.
#[derive(Serialize, Deserialize)]
struct FrontMatter {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    context: Option<Context>,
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
}

fn epoch() -> OffsetDateTime {
    OffsetDateTime::UNIX_EPOCH
}

const FENCE: &str = "+++";

impl Ticket {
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
        let fm: FrontMatter =
            toml::from_str(&rest[..fm_end]).map_err(|e| format!("invalid front matter: {e}"))?;
        Ok(Ticket {
            id: id.to_string(),
            title: fm.title,
            project: fm.project,
            context: fm.context,
            tags: fm.tags,
            priority: fm.priority,
            status: fm.status,
            created_at: fm.created_at,
            attachments: fm.attachments,
            history: fm.history,
            description: rest[body_start..].to_string(),
        })
    }

    /// Render to the file format; `parse(id, &t.render())` returns `t`.
    pub fn render(&self) -> String {
        let fm = FrontMatter {
            title: self.title.clone(),
            project: self.project.clone(),
            context: self.context,
            tags: self.tags.clone(),
            priority: self.priority,
            status: self.status,
            created_at: self.created_at,
            attachments: self.attachments.clone(),
            history: self.history.clone(),
        };
        let toml = toml::to_string(&fm).expect("front matter serializes");
        format!("{FENCE}\n{toml}{FENCE}\n{}", self.description)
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
        if self.context.is_none() {
            out.push("missing context".to_string());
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
            project: Some("web".into()),
            context: Some(Context::Work),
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
        }
    }

    #[test]
    fn render_then_parse_round_trips() {
        let t = full();
        let parsed = Ticket::parse("abc", &t.render()).unwrap();
        assert_eq!(parsed, t);
    }

    #[test]
    fn parse_defaults_priority_normal_and_status_backlog() {
        let text = "+++\ntitle = \"T\"\nproject = \"p\"\ncontext = \"personal\"\ncreated_at = \"2026-11-13T10:00:00Z\"\n+++\nbody\n";
        let t = Ticket::parse("x", text).unwrap();
        assert_eq!(t.priority, Priority::Normal);
        assert_eq!(t.status, Status::Backlog);
        assert_eq!(t.context, Some(Context::Personal));
        assert!(t.problems().is_empty());
    }

    #[test]
    fn missing_required_fields_are_reported() {
        let text = "+++\ntitle = \"T\"\ncreated_at = \"2026-11-13T10:00:00Z\"\n+++\n";
        let t = Ticket::parse("x", text).unwrap();
        assert_eq!(t.problems(), vec!["missing project", "missing context"]);
    }

    #[test]
    fn empty_title_counts_as_missing() {
        let text = "+++\ntitle = \"  \"\nproject = \"p\"\ncontext = \"work\"\ncreated_at = \"2026-11-13T10:00:00Z\"\n+++\n";
        let t = Ticket::parse("x", text).unwrap();
        assert_eq!(t.problems(), vec!["missing title"]);
    }

    #[test]
    fn broken_front_matter_is_an_error() {
        assert!(Ticket::parse("x", "+++\ntitle = \n+++\n").is_err());
        assert!(Ticket::parse("x", "no front matter").is_err());
    }
}
