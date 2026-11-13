//! Folder-backed ticket store: one Markdown file per ticket, written only by this process.

use crate::ticket::{Context, HistoryEntry, Priority, Status, Ticket};
use serde::Serialize;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use time::OffsetDateTime;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreError {
    NotFound(String),
    Invalid(String),
    TooLarge,
    Io(String),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StoreError::NotFound(id) => write!(f, "ticket not found: {id}"),
            StoreError::Invalid(m) => write!(f, "invalid: {m}"),
            StoreError::TooLarge => write!(f, "attachment too large"),
            StoreError::Io(m) => write!(f, "io error: {m}"),
        }
    }
}

impl std::error::Error for StoreError {}

impl From<io::Error> for StoreError {
    fn from(e: io::Error) -> Self {
        StoreError::Io(e.to_string())
    }
}

pub type Result<T> = std::result::Result<T, StoreError>;

#[derive(Debug, Clone)]
pub struct NewTicket {
    pub title: String,
    pub project: String,
    pub context: Context,
    pub tags: Vec<String>,
    pub description: String,
    pub priority: Option<Priority>,
}

#[derive(Debug, Clone, Default)]
pub struct TicketPatch {
    pub title: Option<String>,
    pub project: Option<String>,
    pub context: Option<Context>,
    pub tags: Option<Vec<String>>,
    pub description: Option<String>,
    pub priority: Option<Priority>,
}

#[derive(Debug, Clone, Default)]
pub struct Filter {
    pub project: Option<String>,
    pub context: Option<Context>,
    pub tag: Option<String>,
    pub status: Option<Status>,
    pub priority: Option<Priority>,
}

impl Filter {
    fn is_empty(&self) -> bool {
        self.project.is_none()
            && self.context.is_none()
            && self.tag.is_none()
            && self.status.is_none()
            && self.priority.is_none()
    }

    fn matches(&self, t: &Ticket) -> bool {
        self.project.as_ref().is_none_or(|p| t.project.as_ref() == Some(p))
            && self.context.is_none_or(|c| t.context == Some(c))
            && self.tag.as_ref().is_none_or(|g| t.tags.contains(g))
            && self.status.is_none_or(|s| t.status == s)
            && self.priority.is_none_or(|p| t.priority == p)
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TicketEntry {
    Ok { ticket: Ticket, problems: Vec<String> },
    Broken { id: String, error: String },
}

/// State guarded by the write lock. Later tasks add fields here.
struct Locked {}

struct Inner {
    dir: PathBuf,
    max_attachment_bytes: u64,
    lock: Mutex<Locked>,
}

#[derive(Clone)]
pub struct Store {
    inner: Arc<Inner>,
}

fn status_name(s: Status) -> &'static str {
    match s {
        Status::Backlog => "backlog",
        Status::Queued => "queued",
        Status::Working => "working",
        Status::InReview => "in_review",
        Status::Blocked => "blocked",
        Status::Done => "done",
    }
}

fn clean_tags(tags: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in tags {
        let t = t.trim().to_string();
        if !t.is_empty() && !out.contains(&t) {
            out.push(t);
        }
    }
    out
}

fn ticket_number(file_name: &str) -> Option<u64> {
    file_name.strip_suffix(".md")?.strip_prefix("T-")?.parse().ok()
}

impl Store {
    pub fn open(dir: PathBuf, max_attachment_bytes: u64) -> io::Result<Store> {
        fs::create_dir_all(&dir)?;
        Ok(Store {
            inner: Arc::new(Inner { dir, max_attachment_bytes, lock: Mutex::new(Locked {}) }),
        })
    }

    pub fn dir(&self) -> &Path {
        &self.inner.dir
    }

    pub fn max_attachment_bytes(&self) -> u64 {
        self.inner.max_attachment_bytes
    }

    fn lock(&self) -> MutexGuard<'_, Locked> {
        self.inner.lock.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn path(&self, id: &str) -> Result<PathBuf> {
        let ok = id.strip_prefix("T-").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        if !ok {
            return Err(StoreError::NotFound(id.to_string()));
        }
        Ok(self.inner.dir.join(format!("{id}.md")))
    }

    fn read(&self, id: &str) -> Result<Ticket> {
        let path = self.path(id)?;
        let text = match fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Err(StoreError::NotFound(id.to_string()));
            }
            Err(e) => return Err(e.into()),
        };
        Ticket::parse(id, &text).map_err(|e| StoreError::Invalid(format!("{id}: {e}")))
    }

    /// Caller must hold the write lock.
    fn write(&self, t: &mut Ticket) -> Result<()> {
        if t.created_at == OffsetDateTime::UNIX_EPOCH {
            t.created_at = OffsetDateTime::now_utc();
        }
        let path = self.path(&t.id)?;
        let tmp = self.inner.dir.join(format!(".{}.tmp", t.id));
        fs::write(&tmp, t.render())?;
        if let Err(e) = fs::rename(&tmp, &path) {
            let _ = fs::remove_file(&tmp);
            return Err(e.into());
        }
        Ok(())
    }

    fn note(t: &mut Ticket, actor: &str, text: String) {
        t.history.push(HistoryEntry { at: OffsetDateTime::now_utc(), actor: actor.to_string(), text });
    }

    pub fn create(&self, n: NewTicket, actor: &str) -> Result<Ticket> {
        if n.title.trim().is_empty() {
            return Err(StoreError::Invalid("title must not be empty".into()));
        }
        if n.project.trim().is_empty() {
            return Err(StoreError::Invalid("project must not be empty".into()));
        }
        let _g = self.lock();
        let mut max = 0;
        for e in fs::read_dir(&self.inner.dir)? {
            if let Some(num) = ticket_number(&e?.file_name().to_string_lossy()) {
                max = max.max(num);
            }
        }
        let mut t = Ticket {
            id: format!("T-{:04}", max + 1),
            title: Some(n.title),
            project: Some(n.project),
            context: Some(n.context),
            tags: clean_tags(n.tags),
            priority: n.priority.unwrap_or_default(),
            status: Status::Backlog,
            created_at: OffsetDateTime::now_utc(),
            attachments: vec![],
            history: vec![],
            description: n.description,
        };
        Self::note(&mut t, actor, "created".into());
        self.write(&mut t)?;
        Ok(t)
    }

    pub fn get(&self, id: &str) -> Result<Ticket> {
        self.read(id)
    }

    pub fn list(&self, f: &Filter) -> Vec<TicketEntry> {
        let mut ids: Vec<(u64, String)> = match fs::read_dir(&self.inner.dir) {
            Ok(rd) => rd
                .filter_map(|e| e.ok())
                .filter_map(|e| {
                    let name = e.file_name().to_string_lossy().into_owned();
                    ticket_number(&name).map(|n| (n, name.trim_end_matches(".md").to_string()))
                })
                .collect(),
            Err(_) => vec![],
        };
        ids.sort();
        let mut out = Vec::new();
        for (_, id) in ids {
            match self.read(&id) {
                Ok(t) => {
                    if f.matches(&t) {
                        let problems = t.problems();
                        out.push(TicketEntry::Ok { ticket: t, problems });
                    }
                }
                Err(e) => {
                    if f.is_empty() {
                        out.push(TicketEntry::Broken { id, error: e.to_string() });
                    }
                }
            }
        }
        out
    }

    pub fn update(&self, id: &str, p: TicketPatch, actor: &str) -> Result<Ticket> {
        let _g = self.lock();
        let mut t = self.read(id)?;
        let mut changed: Vec<&str> = Vec::new();
        if let Some(v) = p.title {
            if v.trim().is_empty() {
                return Err(StoreError::Invalid("title must not be empty".into()));
            }
            t.title = Some(v);
            changed.push("title");
        }
        if let Some(v) = p.project {
            if v.trim().is_empty() {
                return Err(StoreError::Invalid("project must not be empty".into()));
            }
            t.project = Some(v);
            changed.push("project");
        }
        if let Some(v) = p.context {
            t.context = Some(v);
            changed.push("context");
        }
        if let Some(v) = p.tags {
            t.tags = clean_tags(v);
            changed.push("tags");
        }
        if let Some(v) = p.description {
            t.description = v;
            changed.push("description");
        }
        if let Some(v) = p.priority {
            t.priority = v;
            changed.push("priority");
        }
        if changed.is_empty() {
            return Ok(t);
        }
        Self::note(&mut t, actor, format!("updated {}", changed.join(", ")));
        self.write(&mut t)?;
        Ok(t)
    }

    pub fn set_status(&self, id: &str, status: Status, note: Option<&str>, actor: &str) -> Result<Ticket> {
        let _g = self.lock();
        self.set_status_locked(id, status, note, actor)
    }

    fn set_status_locked(&self, id: &str, status: Status, note: Option<&str>, actor: &str) -> Result<Ticket> {
        let mut t = self.read(id)?;
        if status == Status::Queued {
            let problems = t.problems();
            if !problems.is_empty() {
                return Err(StoreError::Invalid(format!("cannot queue: {}", problems.join(", "))));
            }
        }
        let mut text = format!("set status {} → {}", status_name(t.status), status_name(status));
        if let Some(n) = note.map(str::trim).filter(|n| !n.is_empty()) {
            text.push_str(": ");
            text.push_str(n);
        }
        t.status = status;
        Self::note(&mut t, actor, text);
        self.write(&mut t)?;
        Ok(t)
    }

    pub fn queue(&self, id: &str, actor: &str) -> Result<Ticket> {
        self.set_status(id, Status::Queued, None, actor)
    }

    pub fn unqueue(&self, id: &str, actor: &str) -> Result<Ticket> {
        let _g = self.lock();
        let t = self.read(id)?;
        if t.status != Status::Queued {
            return Err(StoreError::Invalid(format!("{id} is not queued")));
        }
        self.set_status_locked(id, Status::Backlog, None, actor)
    }

    pub fn comment(&self, id: &str, text: &str, actor: &str) -> Result<Ticket> {
        if text.trim().is_empty() {
            return Err(StoreError::Invalid("comment must not be empty".into()));
        }
        let _g = self.lock();
        let mut t = self.read(id)?;
        Self::note(&mut t, actor, format!("comment: {text}"));
        self.write(&mut t)?;
        Ok(t)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn new(title: &str) -> NewTicket {
        NewTicket {
            title: title.into(),
            project: "web".into(),
            context: Context::Work,
            tags: vec![],
            description: "desc\n".into(),
            priority: None,
        }
    }

    fn store() -> (tempfile::TempDir, Store) {
        let d = tempfile::tempdir().unwrap();
        let s = Store::open(d.path().join("tickets"), 1000).unwrap();
        (d, s)
    }

    #[test]
    fn create_assigns_sequential_ids_and_writes_file() {
        let (_d, s) = store();
        let a = s.create(new("a"), "me").unwrap();
        let b = s.create(new("b"), "me").unwrap();
        assert_eq!(a.id, "T-0001");
        assert_eq!(b.id, "T-0002");
        assert!(s.dir().join("T-0001.md").exists());
        assert_eq!(a.status, Status::Backlog);
        assert_eq!(a.priority, Priority::Normal);
        assert_eq!(a.history[0].text, "created");
        assert_eq!(a.history[0].actor, "me");
        assert_eq!(s.get("T-0002").unwrap(), b);
        assert_eq!(s.max_attachment_bytes(), 1000);
    }

    #[test]
    fn create_rejects_empty_title() {
        let (_d, s) = store();
        assert!(matches!(s.create(new("  "), "me"), Err(StoreError::Invalid(_))));
        let mut n = new("x");
        n.project = "".into();
        assert!(matches!(s.create(n, "me"), Err(StoreError::Invalid(_))));
    }

    #[test]
    fn concurrent_creates_get_distinct_ids() {
        let (_d, s) = store();
        let hs: Vec<_> = (0..8)
            .map(|i| {
                let s = s.clone();
                std::thread::spawn(move || s.create(new(&format!("t{i}")), "me").unwrap().id)
            })
            .collect();
        let mut ids: Vec<String> = hs.into_iter().map(|h| h.join().unwrap()).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), 8);
    }

    #[test]
    fn update_changes_only_given_fields_and_logs_history() {
        let (_d, s) = store();
        let t = s.create(new("a"), "me").unwrap();
        let u = s
            .update(
                &t.id,
                TicketPatch {
                    title: Some("b".into()),
                    tags: Some(vec!["x".into()]),
                    ..Default::default()
                },
                "agent",
            )
            .unwrap();
        assert_eq!(u.title.as_deref(), Some("b"));
        assert_eq!(u.project, t.project);
        assert_eq!(u.description, t.description);
        assert_eq!(u.tags, vec!["x"]);
        let last = u.history.last().unwrap();
        assert_eq!(last.text, "updated title, tags");
        assert_eq!(last.actor, "agent");
    }

    #[test]
    fn tags_are_trimmed_and_deduplicated() {
        let (_d, s) = store();
        let mut n = new("a");
        n.tags = vec![" x ".into(), "".into(), "y".into(), "x".into(), "  ".into()];
        let t = s.create(n, "me").unwrap();
        assert_eq!(t.tags, vec!["x", "y"]);
    }

    #[test]
    fn queue_refused_when_required_field_missing() {
        let (_d, s) = store();
        fs::write(
            s.dir().join("T-0005.md"),
            "+++\ntitle = \"t\"\ncontext = \"work\"\n+++\nbody\n",
        )
        .unwrap();
        assert!(matches!(s.queue("T-0005", "me"), Err(StoreError::Invalid(_))));
        assert!(matches!(
            s.set_status("T-0005", Status::Queued, None, "me"),
            Err(StoreError::Invalid(_))
        ));
        assert_eq!(s.get("T-0005").unwrap().status, Status::Backlog);
    }

    #[test]
    fn unqueue_returns_to_backlog() {
        let (_d, s) = store();
        let t = s.create(new("a"), "me").unwrap();
        assert!(matches!(s.unqueue(&t.id, "me"), Err(StoreError::Invalid(_))));
        let q = s.queue(&t.id, "me").unwrap();
        assert_eq!(q.status, Status::Queued);
        assert_eq!(q.history.last().unwrap().text, "set status backlog → queued");
        let b = s.unqueue(&t.id, "me").unwrap();
        assert_eq!(b.status, Status::Backlog);
    }

    #[test]
    fn set_status_blocked_records_note() {
        let (_d, s) = store();
        let t = s.create(new("a"), "me").unwrap();
        let b = s
            .set_status(&t.id, Status::Blocked, Some("need key"), "agent")
            .unwrap();
        assert_eq!(b.status, Status::Blocked);
        assert_eq!(
            b.history.last().unwrap().text,
            "set status backlog → blocked: need key"
        );
    }

    #[test]
    fn comment_appends_history() {
        let (_d, s) = store();
        let t = s.create(new("a"), "me").unwrap();
        let c = s.comment(&t.id, "hello", "me").unwrap();
        assert_eq!(c.history.last().unwrap().text, "comment: hello");
        assert!(matches!(s.comment("T-9999", "x", "me"), Err(StoreError::NotFound(_))));
    }

    #[test]
    fn epoch_created_at_is_replaced_on_write() {
        let (_d, s) = store();
        fs::write(
            s.dir().join("T-0003.md"),
            "+++\ntitle = \"t\"\nproject = \"p\"\ncontext = \"work\"\n+++\n",
        )
        .unwrap();
        assert_eq!(s.get("T-0003").unwrap().created_at, OffsetDateTime::UNIX_EPOCH);
        let t = s.comment("T-0003", "hi", "me").unwrap();
        assert!(t.created_at > OffsetDateTime::UNIX_EPOCH);
        assert_eq!(s.get("T-0003").unwrap().created_at, t.created_at);
    }

    #[test]
    fn list_filters_by_each_field() {
        let (_d, s) = store();
        let mut a = new("a");
        a.tags = vec!["bug".into()];
        a.priority = Some(Priority::High);
        s.create(a, "me").unwrap();
        let mut b = new("b");
        b.project = "api".into();
        b.context = Context::Personal;
        s.create(b, "me").unwrap();
        s.queue("T-0002", "me").unwrap();
        let ids = |f: Filter| -> Vec<String> {
            s.list(&f)
                .into_iter()
                .map(|e| match e {
                    TicketEntry::Ok { ticket, .. } => ticket.id,
                    TicketEntry::Broken { id, .. } => id,
                })
                .collect()
        };
        assert_eq!(ids(Filter::default()), vec!["T-0001", "T-0002"]);
        assert_eq!(ids(Filter { project: Some("api".into()), ..Default::default() }), vec!["T-0002"]);
        assert_eq!(ids(Filter { context: Some(Context::Work), ..Default::default() }), vec!["T-0001"]);
        assert_eq!(ids(Filter { tag: Some("bug".into()), ..Default::default() }), vec!["T-0001"]);
        assert_eq!(ids(Filter { status: Some(Status::Queued), ..Default::default() }), vec!["T-0002"]);
        assert_eq!(ids(Filter { priority: Some(Priority::High), ..Default::default() }), vec!["T-0001"]);
    }

    #[test]
    fn list_reports_broken_file_without_failing() {
        let (_d, s) = store();
        s.create(new("a"), "me").unwrap();
        fs::write(s.dir().join("T-0002.md"), "+++\ngarbage").unwrap();
        let l = s.list(&Filter::default());
        assert_eq!(l.len(), 2);
        assert!(matches!(&l[1], TicketEntry::Broken { id, .. } if id == "T-0002"));
        let l = s.list(&Filter { project: Some("web".into()), ..Default::default() });
        assert_eq!(l.len(), 1);
        let j = serde_json::to_value(&s.list(&Filter::default())[1]).unwrap();
        assert_eq!(j["kind"], "broken");
    }

    #[test]
    fn hand_edited_file_with_problems_is_listed_with_them() {
        let (_d, s) = store();
        fs::write(s.dir().join("T-0001.md"), "+++\ntitle = \"t\"\n+++\n").unwrap();
        match &s.list(&Filter::default())[0] {
            TicketEntry::Ok { problems, .. } => assert_eq!(problems.len(), 2),
            _ => panic!("expected ok"),
        }
        let j = serde_json::to_value(&s.list(&Filter::default())[0]).unwrap();
        assert_eq!(j["kind"], "ok");
    }
}
