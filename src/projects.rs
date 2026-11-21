//! Registered projects: one `<name>.toml` file per project in the projects directory, plus
//! the unregistered project names that only tickets mention.

use crate::config::ContextConfig;
use crate::store::TicketEntry;
use crate::ticket::{Context, Status, Ticket};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::Path;
use time::OffsetDateTime;

pub const PROJECTS_DIR: &str = "projects";
pub const DESCRIPTION_MAX_CHARS: usize = 4000;

const REPO_URL_MAX_CHARS: usize = 500;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectFile {
    pub context: Context,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

/// 1 to 100 characters of `[A-Za-z0-9._-]`, not starting with `.` or `-`.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 100
        && !name.starts_with(['.', '-'])
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

pub fn check_repo_url(url: &str) -> Result<(), String> {
    if url.chars().count() > REPO_URL_MAX_CHARS {
        return Err(format!(
            "repo_url must be at most {REPO_URL_MAX_CHARS} characters"
        ));
    }
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("repo_url must not contain whitespace or control characters".into());
    }
    if !["https://", "ssh://", "git@"]
        .iter()
        .any(|p| url.starts_with(p))
    {
        return Err("repo_url must start with https://, ssh:// or git@".into());
    }
    Ok(())
}

/// Stems of the `<stem>.toml` files in `dir` (a missing directory has none).
fn stems(dir: &Path) -> io::Result<Vec<String>> {
    let rd = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(e),
    };
    let mut out = vec![];
    for e in rd {
        let name = e?.file_name().to_string_lossy().into_owned();
        if let Some(stem) = name.strip_suffix(".toml")
            && valid_name(stem)
        {
            out.push(stem.to_string());
        }
    }
    Ok(out)
}

pub fn read_project(dir: &Path, name: &str) -> Result<Option<ProjectFile>, String> {
    if !valid_name(name) {
        return Ok(None);
    }
    let found = stems(dir).map_err(|e| format!("project {name}: {e}"))?;
    if !found.iter().any(|s| s == name) {
        return Ok(None);
    }
    let text = fs::read_to_string(dir.join(format!("{name}.toml")))
        .map_err(|e| format!("project {name}: {e}"))?;
    toml::from_str(&text)
        .map(Some)
        .map_err(|e| format!("project {name}: {e}"))
}

pub fn write_project(dir: &Path, name: &str, p: &ProjectFile) -> io::Result<()> {
    if !valid_name(name) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid project name",
        ));
    }
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let text = toml::to_string(p).map_err(io::Error::other)?;
    let tmp = dir.join(format!("{name}.toml.tmp"));
    match fs::remove_file(&tmp) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let result = (|| {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
        fs::rename(&tmp, dir.join(format!("{name}.toml")))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

fn ok_tickets(tickets: &[TicketEntry]) -> impl Iterator<Item = &Ticket> {
    tickets.iter().filter_map(|e| match e {
        TicketEntry::Ok { ticket, .. } => Some(ticket),
        TicketEntry::Broken { .. } => None,
    })
}

fn ticket_project(t: &Ticket) -> Option<&str> {
    t.project.as_deref().filter(|p| !p.trim().is_empty())
}

/// The existing spelling that equals `name` ignoring ASCII case, whether a project file or
/// a ticket's project.
pub fn name_taken(
    dir: &Path,
    tickets: &[TicketEntry],
    name: &str,
) -> Result<Option<String>, String> {
    let files = stems(dir).map_err(|e| format!("projects directory: {e}"))?;
    let mut found = files.into_iter().find(|s| s.eq_ignore_ascii_case(name));
    if found.is_none() {
        found = ok_tickets(tickets)
            .filter_map(ticket_project)
            .find(|p| p.eq_ignore_ascii_case(name))
            .map(str::to_string);
    }
    Ok(found)
}

#[derive(Serialize, Default, Debug, Clone, PartialEq, Eq)]
pub struct StatusCounts {
    pub backlog: usize,
    pub queued: usize,
    pub working: usize,
    pub needs_you: usize,
    pub in_review: usize,
    pub blocked: usize,
    pub done: usize,
}

impl StatusCounts {
    fn add(&mut self, s: Status) {
        let c = match s {
            Status::Backlog => &mut self.backlog,
            Status::Queued => &mut self.queued,
            Status::Working => &mut self.working,
            Status::NeedsYou => &mut self.needs_you,
            Status::InReview => &mut self.in_review,
            Status::Blocked => &mut self.blocked,
            Status::Done => &mut self.done,
        };
        *c += 1;
    }
}

#[derive(Serialize, Debug, Clone)]
pub struct ProjectEntry {
    pub name: String,
    pub registered: bool,
    pub context: Option<Context>,
    pub repo_url: Option<String>,
    pub description: Option<String>,
    pub counts: StatusCounts,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

fn context_key(c: Context) -> &'static str {
    match c {
        Context::Personal => "personal",
        Context::Work => "work",
    }
}

fn template_url(
    contexts: &BTreeMap<String, ContextConfig>,
    c: Context,
    name: &str,
) -> Option<String> {
    contexts.get(context_key(c)).map(|cfg| cfg.repo_url(name))
}

/// Ticket ids are `T-<number>`; a longer id is a larger number.
fn id_order(a: &str, b: &str) -> std::cmp::Ordering {
    (a.len(), a).cmp(&(b.len(), b))
}

pub fn list(
    dir: &Path,
    tickets: &[TicketEntry],
    contexts: &BTreeMap<String, ContextConfig>,
) -> Vec<ProjectEntry> {
    let mut counts: BTreeMap<&str, StatusCounts> = BTreeMap::new();
    let mut newest: BTreeMap<&str, &Ticket> = BTreeMap::new();
    for t in ok_tickets(tickets) {
        let Some(p) = ticket_project(t) else { continue };
        counts.entry(p).or_default().add(t.status);
        let newer = newest.get(p).is_none_or(|n| {
            t.created_at
                .cmp(&n.created_at)
                .then_with(|| id_order(&t.id, &n.id))
                .is_gt()
        });
        if newer {
            newest.insert(p, t);
        }
    }

    let mut registered: BTreeSet<String> = BTreeSet::new();
    let mut out = vec![];
    for name in stems(dir).unwrap_or_default() {
        registered.insert(name.clone());
        let c = counts.get(name.as_str()).cloned().unwrap_or_default();
        out.push(match read_project(dir, &name) {
            Ok(Some(f)) => ProjectEntry {
                registered: true,
                context: Some(f.context),
                repo_url: f
                    .repo_url
                    .or_else(|| template_url(contexts, f.context, &name)),
                description: f.description,
                counts: c,
                problem: None,
                name,
            },
            Ok(None) => continue,
            Err(problem) => ProjectEntry {
                registered: true,
                context: None,
                repo_url: None,
                description: None,
                counts: c,
                problem: Some(problem),
                name,
            },
        });
    }
    for (name, t) in &newest {
        if registered.contains(*name) {
            continue;
        }
        out.push(ProjectEntry {
            name: name.to_string(),
            registered: false,
            context: t.context,
            repo_url: t.context.and_then(|c| template_url(contexts, c, name)),
            description: None,
            counts: counts.get(name).cloned().unwrap_or_default(),
            problem: None,
        });
    }
    out.sort_by(|a, b| {
        b.counts
            .needs_you
            .cmp(&a.counts.needs_you)
            .then(b.counts.blocked.cmp(&a.counts.blocked))
            .then(a.name.cmp(&b.name))
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{NewTicket, Store};
    use std::os::unix::fs::PermissionsExt;
    use time::macros::datetime;

    fn pf() -> ProjectFile {
        ProjectFile {
            context: Context::Work,
            repo_url: Some("https://example.com/x.git".into()),
            description: Some("d".into()),
            created_at: datetime!(2026-11-21 10:00:00 UTC),
        }
    }

    fn store() -> (tempfile::TempDir, Store) {
        let d = tempfile::tempdir().unwrap();
        let s = Store::open(d.path().join("tickets"), 1000).unwrap();
        (d, s)
    }

    fn add(s: &Store, project: &str, ctx: Context) -> Ticket {
        s.create(
            NewTicket {
                title: "t".into(),
                project: project.into(),
                context: ctx,
                tags: vec![],
                description: String::new(),
                priority: None,
            },
            "me",
        )
        .unwrap()
    }

    fn tickets(s: &Store) -> Vec<TicketEntry> {
        s.list(&crate::store::Filter::default())
    }

    fn contexts() -> BTreeMap<String, ContextConfig> {
        BTreeMap::from([(
            "personal".to_string(),
            toml::from_str("repo_url_template = \"https://github.com/Guilospanck/{project}.git\"")
                .unwrap(),
        )])
    }

    #[test]
    fn names_follow_the_rules() {
        for ok in ["a", "foo-bar", "Foo_1.2", &"x".repeat(100)] {
            assert!(valid_name(ok), "{ok}");
        }
        for bad in ["", ".x", "-x", "a/b", "../c", "a b", "é", &"x".repeat(101)] {
            assert!(!valid_name(bad), "{bad}");
        }
    }

    #[test]
    fn repo_urls_are_checked() {
        assert!(check_repo_url("https://h/x.git").is_ok());
        assert!(check_repo_url("ssh://h/x").is_ok());
        assert!(check_repo_url("git@h:x.git").is_ok());
        assert!(check_repo_url("http://h/x").is_err());
        assert!(check_repo_url("https://h/a b").is_err());
        assert!(check_repo_url("https://h/a\nb").is_err());
        assert!(check_repo_url(&format!("https://{}", "x".repeat(500))).is_err());
    }

    #[test]
    fn write_then_read_round_trips_with_modes() {
        let h = tempfile::tempdir().unwrap();
        let dir = h.path().join(PROJECTS_DIR);
        write_project(&dir, "foo", &pf()).unwrap();
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&dir.join("foo.toml")), 0o600);
        assert_eq!(read_project(&dir, "foo").unwrap(), Some(pf()));
        assert!(!dir.join("foo.toml.tmp").exists());
    }

    #[test]
    fn read_project_refuses_invalid_names() {
        let h = tempfile::tempdir().unwrap();
        fs::write(h.path().join("config.toml"), "context = \"work\"\n").unwrap();
        let dir = h.path().join(PROJECTS_DIR);
        fs::create_dir(&dir).unwrap();
        assert_eq!(read_project(&dir, "../config"), Ok(None));
    }

    #[test]
    fn read_project_matches_the_exact_stem() {
        let h = tempfile::tempdir().unwrap();
        write_project(h.path(), "foo", &pf()).unwrap();
        assert_eq!(read_project(h.path(), "Foo"), Ok(None));
        assert!(read_project(h.path(), "foo").unwrap().is_some());
    }

    #[test]
    fn read_project_names_a_broken_file() {
        let h = tempfile::tempdir().unwrap();
        fs::write(
            h.path().join("foo.toml"),
            "context = \"personal\"\ntypo = 1\n",
        )
        .unwrap();
        let e = read_project(h.path(), "foo").unwrap_err();
        assert!(e.starts_with("project foo: "), "{e}");
    }

    #[test]
    fn name_taken_finds_any_case_in_files_and_tickets() {
        let h = tempfile::tempdir().unwrap();
        write_project(h.path(), "Alpha", &pf()).unwrap();
        let (_d, s) = store();
        add(&s, "beta", Context::Work);
        let t = tickets(&s);
        assert_eq!(
            name_taken(h.path(), &t, "ALPHA").unwrap(),
            Some("Alpha".into())
        );
        assert_eq!(
            name_taken(h.path(), &t, "Beta").unwrap(),
            Some("beta".into())
        );
        assert_eq!(name_taken(h.path(), &t, "gamma").unwrap(), None);
    }

    #[test]
    fn list_adds_unregistered_ticket_projects_with_newest_context() {
        let h = tempfile::tempdir().unwrap();
        let (_d, s) = store();
        add(&s, "x", Context::Personal);
        add(&s, "x", Context::Work);
        let l = list(h.path(), &tickets(&s), &contexts());
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].name, "x");
        assert!(!l[0].registered);
        assert_eq!(l[0].context, Some(Context::Work));
    }

    #[test]
    fn list_keeps_case_variants_of_unregistered_names_apart() {
        let h = tempfile::tempdir().unwrap();
        let (_d, s) = store();
        add(&s, "foo", Context::Personal);
        add(&s, "Foo", Context::Personal);
        assert_eq!(list(h.path(), &tickets(&s), &contexts()).len(), 2);
    }

    #[test]
    fn list_counts_and_sorts_needs_you_then_blocked_then_name() {
        let h = tempfile::tempdir().unwrap();
        let (_d, s) = store();
        let a = add(&s, "a", Context::Personal);
        s.set_status(&a.id, Status::Done, None, "me").unwrap();
        let b = add(&s, "b", Context::Personal);
        s.set_status(&b.id, Status::Blocked, None, "me").unwrap();
        let c = add(&s, "c", Context::Personal);
        s.set_status(&c.id, Status::Working, None, "runner")
            .unwrap();
        let q = crate::ticket::Question {
            text: "?".into(),
            choices: vec![],
            step: "agent".into(),
            asked_at: OffsetDateTime::now_utc(),
        };
        s.ask_if(&c.id, Status::Working, q, "runner").unwrap();
        for n in ["a", "b", "c", "d"] {
            let mut f = pf();
            f.context = Context::Personal;
            write_project(h.path(), n, &f).unwrap();
        }
        let l = list(h.path(), &tickets(&s), &contexts());
        let names: Vec<_> = l.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["c", "b", "a", "d"]);
        assert_eq!(l[1].counts.blocked, 1);
        assert_eq!(l[0].counts.needs_you, 1);
    }

    #[test]
    fn registered_repo_url_overrides_the_template() {
        let h = tempfile::tempdir().unwrap();
        let mut f = pf();
        f.context = Context::Personal;
        write_project(h.path(), "foo", &f).unwrap();
        f.repo_url = None;
        write_project(h.path(), "bar", &f).unwrap();
        let l = list(h.path(), &[], &contexts());
        let url = |n: &str| l.iter().find(|e| e.name == n).unwrap().repo_url.clone();
        assert_eq!(url("foo").as_deref(), Some("https://example.com/x.git"));
        assert_eq!(
            url("bar").as_deref(),
            Some("https://github.com/Guilospanck/bar.git")
        );
    }

    #[test]
    fn broken_file_is_listed_with_its_problem() {
        let h = tempfile::tempdir().unwrap();
        fs::write(
            h.path().join("foo.toml"),
            "context = \"personal\"\ntypo = 1\n",
        )
        .unwrap();
        let l = list(h.path(), &[], &contexts());
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].name, "foo");
        assert!(l[0].registered);
        assert_eq!(l[0].context, None);
        assert!(l[0].problem.as_ref().unwrap().starts_with("project foo:"));
    }
}
