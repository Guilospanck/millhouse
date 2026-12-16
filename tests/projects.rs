//! The `Projects` service: create and add, with a fake `gh` program.

use millhouse::agent_setup::AgentSetup;
use millhouse::config::Config;
use millhouse::gh::Gh;
use millhouse::projects::{
    ExistingProject, NewProject, PROJECTS_DIR, ProjectError, Projects, Visibility, read_project,
};
use millhouse::store::{Filter, NewTicket, Store};
use millhouse::ticket::{Context, Status};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tempfile::TempDir;
use tokio::sync::broadcast;

const BOTH: &str = r#"
tickets_dir = "/unused"
[contexts.personal]
repo_url_template = "https://github.com/acme/{project}.git"
[contexts.work]
repo_url_template = "https://git.example.com/{project}.git"
"#;

const PERSONAL_ONLY: &str = r#"
tickets_dir = "/unused"
[contexts.personal]
repo_url_template = "https://github.com/acme/{project}.git"
"#;

struct T {
    h: TempDir,
    dir: PathBuf,
    store: Store,
    p: Projects,
    changes: broadcast::Receiver<()>,
}

impl T {
    fn path(&self) -> &Path {
        self.h.path()
    }

    /// Replace the fake `gh` body.
    fn gh(&self, body: &str) {
        write_gh(self.h.path(), body);
    }

    fn args(&self) -> Vec<String> {
        std::fs::read_to_string(self.path().join("gh-args"))
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect()
    }

    fn gh_called(&self) -> bool {
        self.path().join("gh-args").exists()
    }

    fn tickets(&self) -> usize {
        self.store.list(&Filter::default()).len()
    }
}

fn write_gh(dir: &Path, body: &str) {
    let p = dir.join("gh");
    std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn record(dir: &Path) -> String {
    format!(
        "for a in \"$@\"; do echo \"$a\" >> '{}/gh-args'; done",
        dir.display()
    )
}

fn setup_with(cfg: &str, body: impl FnOnce(&Path) -> String) -> T {
    setup_full(cfg, body, None)
}

fn setup_full(cfg: &str, body: impl FnOnce(&Path) -> String, sync: Option<AgentSetup>) -> T {
    setup_store(cfg, body, sync, false)
}

/// As `setup_full`; with `projects`, the store knows the projects directory (as the
/// server's does), so it sees removal markers.
fn setup_store(
    cfg: &str,
    body: impl FnOnce(&Path) -> String,
    sync: Option<AgentSetup>,
    projects: bool,
) -> T {
    let h = tempfile::tempdir().unwrap();
    let mut store = Store::open(
        h.path().join("tickets"),
        h.path().join("ticket-numbers.toml"),
        1024,
    )
    .unwrap();
    if projects {
        store = store.with_projects_dir(h.path().join(PROJECTS_DIR));
    }
    let cfg: Config = toml::from_str(cfg).unwrap();
    write_gh(h.path(), &body(h.path()));
    let gh = Gh {
        program: h.path().join("gh"),
        create_limit: Duration::from_secs(2),
        view_limit: Duration::from_secs(2),
    };
    let (tx, rx) = broadcast::channel(16);
    let mut p = Projects::new(h.path(), store.clone(), &cfg, gh, tx);
    if let Some(a) = sync {
        p = p.with_agent_setup(a);
    }
    T {
        dir: h.path().join(PROJECTS_DIR),
        h,
        store,
        p,
        changes: rx,
    }
}

/// Fake `gh` that records its argv and exits 0.
fn setup() -> T {
    setup_with(BOTH, record)
}

fn new(name: &str, context: Context, description: &str) -> NewProject {
    NewProject {
        name: name.into(),
        context,
        description: description.into(),
        visibility: Visibility::default(),
        toolchains: None,
        repo_url_template: None,
    }
}

fn existing(name: &str, context: Context, repo_url: Option<&str>) -> ExistingProject {
    ExistingProject {
        name: name.into(),
        context,
        repo_url: repo_url.map(str::to_string),
        description: None,
        toolchains: None,
        repo_url_template: None,
    }
}

/// Register `name` in `context`, as a project file.
fn register(t: &T, name: &str, context: Context) {
    millhouse::projects::write_project(
        &t.dir,
        name,
        &millhouse::projects::ProjectFile {
            context,
            repo_url: None,
            description: None,
            created_at: time::OffsetDateTime::now_utc(),
            image: None,
            ignored: vec![],
            toolchains: vec![],
        },
    )
    .unwrap();
}

fn ticket(store: &Store, project: &str) {
    store
        .create(
            NewTicket {
                title: "t".into(),
                project: project.into(),
                tags: vec![],
                description: String::new(),
                priority: None,
            },
            "me",
        )
        .unwrap();
}

fn invalid(r: Result<impl std::fmt::Debug, ProjectError>) -> String {
    match r {
        Err(ProjectError::Invalid(m)) => m,
        other => panic!("expected Invalid, got {other:?}"),
    }
}

fn exists(r: Result<impl std::fmt::Debug, ProjectError>) -> String {
    match r {
        Err(ProjectError::Exists(m)) => m,
        other => panic!("expected Exists, got {other:?}"),
    }
}

#[tokio::test]
async fn create_makes_repo_file_and_queued_setup_ticket() {
    let mut t = setup();
    let c =
        t.p.create(
            new("foo", Context::Personal, "A CLI\nwith details"),
            "owner",
        )
        .await
        .unwrap();
    assert_eq!(
        t.args(),
        [
            "repo",
            "create",
            "acme/foo",
            "--private",
            "--add-readme",
            "--description",
            "A CLI"
        ]
    );
    assert_eq!(c.repo_url, "https://github.com/acme/foo.git");
    assert_eq!(c.clone_command, "gh repo clone acme/foo");
    let tk = t.store.get(&c.ticket_id).unwrap();
    assert_eq!(
        (tk.title.as_deref(), tk.project.as_deref(), tk.status),
        (Some("Set up the project"), Some("foo"), Status::Queued)
    );
    assert_eq!(tk.tags, ["setup"]);
    assert_eq!(tk.description, "A CLI\nwith details");
    let f = read_project(&t.dir, "foo").unwrap().unwrap();
    assert_eq!(f.context, Context::Personal);
    assert_eq!(f.description.as_deref(), Some("A CLI\nwith details"));
    assert_eq!(c.project.name, "foo");
    assert_eq!(c.project.context, Some(Context::Personal));
    assert_eq!(
        c.project.repo_url.as_deref(),
        Some("https://github.com/acme/foo.git")
    );
    assert_eq!(c.project.counts.queued, 1);
    assert!(t.changes.try_recv().is_ok(), "a change was announced");
}

#[tokio::test]
async fn public_visibility_passes_public() {
    let t = setup();
    let mut n = new("foo", Context::Personal, "d");
    n.visibility = Visibility::Public;
    t.p.create(n, "owner").await.unwrap();
    assert_eq!(t.args()[3], "--public");
}

#[tokio::test]
async fn visibility_deserializes_lowercase_and_defaults_private() {
    let n: NewProject =
        serde_json::from_str(r#"{"name":"a","context":"personal","description":"d"}"#).unwrap();
    assert_eq!(n.visibility, Visibility::Private);
    let n: NewProject = serde_json::from_str(
        r#"{"name":"a","context":"work","description":"d","visibility":"public"}"#,
    )
    .unwrap();
    assert_eq!(n.visibility, Visibility::Public);
    assert!(
        serde_json::from_str::<NewProject>(
            r#"{"name":"a","context":"work","description":"d","extra":1}"#
        )
        .is_err()
    );
}

#[tokio::test]
async fn name_collision_in_any_case_is_refused_before_gh() {
    let t = setup();
    millhouse::projects::write_project(
        &t.dir,
        "Foo",
        &millhouse::projects::ProjectFile {
            context: Context::Personal,
            repo_url: None,
            description: None,
            created_at: time::OffsetDateTime::now_utc(),
            image: None,
            ignored: vec![],
            toolchains: vec![],
        },
    )
    .unwrap();
    let e = exists(t.p.create(new("foo", Context::Personal, "d"), "o").await);
    assert!(e.contains("Foo"), "{e}");
    assert!(!t.gh_called());
}

#[tokio::test]
async fn invalid_name_or_description_is_refused() {
    let t = setup();
    invalid(t.p.create(new(".x", Context::Personal, "d"), "o").await);
    invalid(t.p.create(new("a", Context::Personal, ""), "o").await);
    invalid(t.p.create(new("a", Context::Personal, "   "), "o").await);
    invalid(
        t.p.create(new("a", Context::Personal, &"é".repeat(4001)), "o")
            .await,
    );
    assert!(!t.gh_called());
    t.p.create(new("a", Context::Personal, &"é".repeat(4000)), "o")
        .await
        .unwrap();
}

#[tokio::test]
async fn template_of_another_shape_cannot_create() {
    let t = setup();
    let e = invalid(t.p.create(new("foo", Context::Work, "d"), "o").await);
    assert!(e.contains("add it as an existing project"), "{e}");
    assert!(!t.gh_called());
}

#[tokio::test]
async fn gh_failure_registers_nothing() {
    let t = setup_with(BOTH, |_| "echo 'gh: not logged in' >&2; exit 4".into());
    match t.p.create(new("foo", Context::Personal, "d"), "o").await {
        Err(ProjectError::Gh(m)) => assert_eq!(m, "gh: not logged in"),
        other => panic!("expected Gh, got {other:?}"),
    }
    assert_eq!(read_project(&t.dir, "foo").unwrap(), None);
    assert_eq!(t.tickets(), 0);
}

#[tokio::test]
async fn a_hanging_gh_is_bounded_by_the_limit_and_frees_the_lock() {
    let t = setup_with(BOTH, |_| "exec sleep 30".into());
    let r = tokio::time::timeout(
        Duration::from_secs(6),
        t.p.create(new("foo", Context::Personal, "d"), "o"),
    )
    .await
    .expect("answered within 6 s");
    assert!(matches!(r, Err(ProjectError::Gh(_))), "{r:?}");
    t.gh(&record(t.path()));
    t.p.create(new("bar", Context::Personal, "d"), "o")
        .await
        .unwrap();
}

#[tokio::test]
async fn failure_after_repo_exists_says_what_exists() {
    let t = setup_with(BOTH, |h| {
        // A projects folder that cannot be written to.
        format!(
            "mkdir -p '{0}/{PROJECTS_DIR}' && chmod 500 '{0}/{PROJECTS_DIR}'",
            h.display()
        )
    });
    let m = match t.p.create(new("foo", Context::Personal, "d"), "o").await {
        Err(ProjectError::Partial(m)) => m,
        other => panic!("expected Partial, got {other:?}"),
    };
    assert!(m.contains("acme/foo"), "{m}");
    assert!(m.contains("add it as an existing project"), "{m}");
    assert!(!m.contains(&t.path().display().to_string()), "{m}");
    assert_eq!(t.tickets(), 0);
    std::fs::set_permissions(&t.dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    t.gh(&record(t.path()));
    t.p.add(existing("foo", Context::Personal, None))
        .await
        .unwrap();
    assert!(read_project(&t.dir, "foo").unwrap().is_some());
}

#[tokio::test]
async fn ticket_failure_after_registering_names_what_exists() {
    let t = setup();
    let tickets = t.path().join("tickets");
    std::fs::set_permissions(&tickets, std::fs::Permissions::from_mode(0o500)).unwrap();
    let r = t.p.create(new("foo", Context::Personal, "d"), "o").await;
    std::fs::set_permissions(&tickets, std::fs::Permissions::from_mode(0o700)).unwrap();
    let m = match r {
        Err(ProjectError::Partial(m)) => m,
        other => panic!("expected Partial, got {other:?}"),
    };
    assert!(m.contains("project foo"), "{m}");
    assert!(m.contains("acme/foo"), "{m}");
    assert!(m.contains("first ticket was not created"), "{m}");
    assert!(!m.contains(&t.path().display().to_string()), "{m}");
    assert!(read_project(&t.dir, "foo").unwrap().is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_creates_of_one_name_run_gh_once() {
    let t = setup_with(BOTH, |h| {
        format!("echo x >> '{}/calls'; sleep 1", h.display())
    });
    let (a, b) = (t.p.clone(), t.p.clone());
    let ja = tokio::spawn(async move { a.create(new("foo", Context::Personal, "d"), "o").await });
    let jb = tokio::spawn(async move { b.create(new("foo", Context::Personal, "d"), "o").await });
    let (ra, rb) = (ja.await.unwrap(), jb.await.unwrap());
    let oks = [&ra, &rb].iter().filter(|r| r.is_ok()).count();
    let ex = [&ra, &rb]
        .iter()
        .filter(|r| matches!(r, Err(ProjectError::Exists(_))))
        .count();
    assert_eq!((oks, ex), (1, 1), "{ra:?} {rb:?}");
    let calls = std::fs::read_to_string(t.path().join("calls")).unwrap();
    assert_eq!(calls.lines().count(), 1);
}

#[tokio::test]
async fn add_checks_github_with_gh_repo_view() {
    let t = setup();
    let a =
        t.p.add(existing("bar", Context::Personal, None))
            .await
            .unwrap();
    assert_eq!(
        &t.args()[..5],
        ["repo", "view", "acme/bar", "--json", "name"]
    );
    // the fake `gh api` prints nothing: detection waits for the first run
    assert_eq!(
        a.note.as_deref(),
        Some("toolchains are found at the first run")
    );
    assert_eq!(
        a.project.repo_url.as_deref(),
        Some("https://github.com/acme/bar.git")
    );
    std::fs::remove_file(t.path().join("gh-args")).unwrap();
    t.p.add(existing(
        "baz",
        Context::Personal,
        Some("https://github.com/x/y.git"),
    ))
    .await
    .unwrap();
    assert_eq!(&t.args()[..5], ["repo", "view", "x/y", "--json", "name"]);
    let f = read_project(&t.dir, "baz").unwrap().unwrap();
    assert_eq!(f.repo_url.as_deref(), Some("https://github.com/x/y.git"));
}

#[tokio::test]
async fn add_failure_refuses_with_gh_message() {
    let t = setup_with(BOTH, |_| {
        "echo 'GraphQL: Could not resolve to a Repository' >&2; exit 1".into()
    });
    match t.p.add(existing("bar", Context::Personal, None)).await {
        Err(ProjectError::Gh(m)) => assert_eq!(m, "GraphQL: Could not resolve to a Repository"),
        other => panic!("expected Gh, got {other:?}"),
    }
    assert_eq!(read_project(&t.dir, "bar").unwrap(), None);
}

#[tokio::test]
async fn add_off_github_skips_the_check_with_a_note() {
    let t = setup();
    let a =
        t.p.add(existing(
            "z",
            Context::Personal,
            Some("https://git.example.com/z.git"),
        ))
        .await
        .unwrap();
    assert!(a.note.is_some());
    assert!(!t.gh_called());
    let a = t.p.add(existing("w", Context::Work, None)).await.unwrap();
    assert!(a.note.is_some());
    assert!(!t.gh_called());
    assert_eq!(
        a.project.repo_url.as_deref(),
        Some("https://git.example.com/w.git")
    );
}

#[tokio::test]
async fn add_bad_repo_url_is_refused() {
    let t = setup();
    for u in [
        "ext::sh -c x",
        "https://a b",
        "file:///etc",
        "https://github.com/a/b/c",
    ] {
        invalid(t.p.add(existing("foo", Context::Personal, Some(u))).await);
    }
    assert!(!t.gh_called());
}

#[tokio::test]
async fn add_description_is_checked() {
    let t = setup();
    let mut e = existing("foo", Context::Personal, None);
    e.description = Some("x".repeat(4001));
    invalid(t.p.add(e).await);
    let mut e = existing("foo", Context::Personal, None);
    e.description = Some("about foo".into());
    let a = t.p.add(e).await.unwrap();
    assert_eq!(a.project.description.as_deref(), Some("about foo"));
}

#[tokio::test]
async fn add_refuses_a_name_taken_in_any_case() {
    let t = setup();
    t.p.add(existing("old", Context::Personal, None))
        .await
        .unwrap();
    exists(t.p.add(existing("old", Context::Personal, None)).await);
    let m = exists(t.p.add(existing("OLD", Context::Personal, None)).await);
    assert!(m.contains("old"), "{m}");
}

#[tokio::test]
async fn unconfigured_context_is_refused() {
    let t = setup_with(PERSONAL_ONLY, record);
    let e = invalid(t.p.create(new("foo", Context::Work, "d"), "o").await);
    let home = t.h.path().join("config.toml");
    let want = format!(
        "this computer's config has no [contexts.work]; it needs repo_url_template (for example \"https://github.com/<owner>/{{project}}.git\"): add it with `millhouse context add work --repo-url-template <url>`, in the new project form, or in {} (see README \"Contexts\") or pick personal",
        home.display()
    );
    assert_eq!(e, want);
    let e = invalid(t.p.add(existing("foo", Context::Work, None)).await);
    assert_eq!(e, want);
    assert!(!t.gh_called());
}

#[tokio::test]
async fn an_added_context_is_used_at_once_and_written_to_the_config() {
    let t = setup_with(PERSONAL_ONLY, record);
    std::fs::write(
        t.h.path().join("config.toml"),
        format!("# mine{PERSONAL_ONLY}"),
    )
    .unwrap();
    let info = t.p.contexts_info().await;
    assert_eq!(info.contexts, ["personal"]);
    assert_eq!(info.available, ["work"]);
    assert!(info.default_template.starts_with("https://github.com/"));
    assert!(info.config_path.ends_with("config.toml"));
    invalid(t.p.add(existing("foo", Context::Work, None)).await);
    t.p.add_context("work", "https://github.com/acme/{project}.git")
        .unwrap();
    let a = t.p.add(existing("foo", Context::Work, None)).await.unwrap();
    assert_eq!(a.project.name, "foo");
    let text = std::fs::read_to_string(t.h.path().join("config.toml")).unwrap();
    assert!(text.starts_with("# mine\ntickets_dir"), "{text}");
    assert!(text.contains("[contexts.work]"), "{text}");
    let info = t.p.contexts_info().await;
    assert_eq!(info.contexts, ["personal", "work"]);
    assert!(info.available.is_empty());
    // twice is refused and the file is not touched again
    let before = text.clone();
    assert!(matches!(
        t.p.add_context("work", "https://github.com/acme/{project}.git"),
        Err(millhouse::projects::ProjectError::Exists(_))
    ));
    assert_eq!(
        std::fs::read_to_string(t.h.path().join("config.toml")).unwrap(),
        before
    );
    // a bad value is refused and nothing is written
    assert!(t.p.add_context("personal", "nope").is_err());
}

/// A fake `osh` that logs `start <sandbox>` / `end <sandbox>` around a pause and reports
/// two applied items.
fn fake_osh(dir: &Path) -> AgentSetup {
    let p = dir.join("osh");
    let log = dir.join("osh-log");
    std::fs::write(
        &p,
        format!(
            "#!/bin/sh\necho \"start $3\" >> '{0}'\nsleep 0.3\necho \"end $3\" >> '{0}'\n\
             echo '{{\"status\":\"applied\",\"applied\":[\"a\",\"b\"]}}'",
            log.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    AgentSetup::new(p, Duration::from_secs(10), dir.join("cwd"))
}

/// The fake osh's folder (its log is `osh-log`) lives as long as the returned handle.
fn refresh_setup() -> (T, AgentSetup, TempDir) {
    let d = tempfile::tempdir().unwrap();
    let a = fake_osh(d.path());
    (setup_full(BOTH, record, Some(a.clone())), a, d)
}

fn names(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[tokio::test]
async fn refresh_runs_only_the_sandbox_of_the_project_context() {
    let (t, _a, _d) = refresh_setup();
    register(&t, "foo", Context::Personal);
    let rows =
        t.p.refresh_agent_setup("foo", &names(&["mh-p-foo", "mh-w-foo", "other"]))
            .await
            .unwrap();
    let got: Vec<_> = rows
        .iter()
        .map(|r| (r.sandbox.as_str(), r.context.as_str(), r.message.as_str()))
        .collect();
    assert_eq!(
        got,
        [("mh-p-foo", "personal", "agent setup applied (2 items)")]
    );
}

#[tokio::test]
async fn refresh_skips_a_project_without_a_sandbox() {
    let (t, _a, _d) = refresh_setup();
    register(&t, "foo", Context::Work);
    // The sandbox of the other context is not the project's.
    assert!(
        t.p.refresh_agent_setup("foo", &names(&["mh-p-foo"]))
            .await
            .unwrap()
            .is_empty()
    );
    let rows =
        t.p.refresh_agent_setup("foo", &names(&["mh-w-foo"]))
            .await
            .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].sandbox, "mh-w-foo");
    assert_eq!(rows[0].context, "work");
}

#[tokio::test]
async fn refresh_when_sync_is_off_is_invalid() {
    let t = setup();
    ticket(&t.store, "foo");
    let e = invalid(t.p.refresh_agent_setup("foo", &names(&["mh-p-foo"])).await);
    assert_eq!(e, "agent setup sync is turned off ([osh] agent_sync)");
}

#[tokio::test]
async fn refresh_unknown_project_is_not_found() {
    let (t, _a, _d) = refresh_setup();
    // A name only a ticket uses is not a project.
    ticket(&t.store, "nope");
    match t
        .p
        .refresh_agent_setup("nope", &names(&["mh-p-nope"]))
        .await
    {
        Err(ProjectError::NotFound(m)) => assert!(m.contains("nope"), "{m}"),
        other => panic!("expected NotFound, got {other:?}"),
    }
}

#[tokio::test]
async fn refresh_while_creating_waits() {
    let (t, a, d) = refresh_setup();
    register(&t, "foo", Context::Personal);
    // The runner's sync of a sandbox just created holds the per-sandbox lock.
    let creating = tokio::spawn({
        let a = a.clone();
        async move { a.sync("mh-p-foo").await }
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    let rows =
        t.p.refresh_agent_setup("foo", &names(&["mh-p-foo"]))
            .await
            .unwrap();
    creating.await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        std::fs::read_to_string(d.path().join("osh-log")).unwrap(),
        "start mh-p-foo\nend mh-p-foo\nstart mh-p-foo\nend mh-p-foo\n"
    );
}

#[tokio::test]
async fn create_queues_its_ticket_when_the_store_requires_registered_projects() {
    // As the server runs it: the store refuses a ticket of a project with no file, so the
    // file must be written before the first ticket.
    let h = tempfile::tempdir().unwrap();
    let store = Store::open(
        h.path().join("tickets"),
        h.path().join("ticket-numbers.toml"),
        1024,
    )
    .unwrap()
    .with_projects_dir(h.path().join(PROJECTS_DIR));
    let cfg: Config = toml::from_str(BOTH).unwrap();
    write_gh(h.path(), &record(h.path()));
    let gh = Gh {
        program: h.path().join("gh"),
        create_limit: Duration::from_secs(2),
        view_limit: Duration::from_secs(2),
    };
    let (tx, _rx) = broadcast::channel(16);
    let p = Projects::new(h.path(), store.clone(), &cfg, gh, tx);
    let c = p
        .create(new("foo", Context::Personal, "d"), "o")
        .await
        .unwrap();
    let tk = store.get(&c.ticket_id).unwrap();
    assert_eq!(tk.status, Status::Queued);
    assert_eq!(store.project_context("foo"), Some(Context::Personal));
}

#[tokio::test]
async fn removal_preview_lists_and_gives_a_code() {
    let t = setup();
    register(&t, "bob", Context::Personal);
    ticket(&t.store, "bob");
    ticket(&t.store, "bob");
    let p = t.p.removal_preview("bob").await.unwrap();
    assert_eq!(p.project, "bob");
    assert_eq!(p.context, Context::Personal);
    assert_eq!(p.tickets, 2);
    assert_eq!(p.running, 0);
    assert_eq!(p.sandbox, "mh-p-bob");
    assert_eq!(p.confirm_code.len(), 8);
    assert_eq!(
        p.repo_url.as_deref(),
        Some("https://github.com/acme/bob.git")
    );
    assert_eq!(p.deletes[0], "2 tickets and their attachments");
    assert_eq!(
        p.keeps[0],
        "the GitHub repo https://github.com/acme/bob.git"
    );
    assert_eq!(
        p.keeps.last().unwrap(),
        "the ticket number counter (a new bob project continues at T-0003)"
    );
    assert_eq!(p.unfinished, None);
    let again = t.p.removal_preview("bob").await.unwrap();
    assert_ne!(again.confirm_code, p.confirm_code);
    assert!(matches!(
        t.p.removal_preview("nope").await,
        Err(ProjectError::NotFound(m)) if m == "no project nope"
    ));
    let j = serde_json::to_value(&p).unwrap();
    assert!(j.get("unfinished").is_none(), "{j}");
}

#[tokio::test]
async fn removal_preview_of_a_marked_project_says_it_did_not_finish() {
    use millhouse::projects::{RemovalStep, RemovingMark, write_removing};
    let t = setup();
    register(&t, "bob", Context::Personal);
    let mark = |error: Option<&str>| RemovingMark {
        step: RemovalStep::Sandbox,
        error: error.map(str::to_string),
        started_at: time::OffsetDateTime::now_utc(),
    };
    write_removing(&t.dir, "bob", &mark(Some("osh refused: busy"))).unwrap();
    let p = t.p.removal_preview("bob").await.unwrap();
    assert_eq!(
        p.unfinished.as_deref(),
        Some("a removal was started and did not finish: osh refused: busy")
    );
    write_removing(&t.dir, "bob", &mark(None)).unwrap();
    let p = t.p.removal_preview("bob").await.unwrap();
    assert_eq!(
        p.unfinished.as_deref(),
        Some("a removal was started and did not finish: it stopped while deleting the sandbox")
    );
}

#[tokio::test]
async fn removal_preview_names_a_project_sharing_the_sandbox() {
    let t = setup();
    register(&t, "a.b", Context::Personal);
    register(&t, "a_b", Context::Personal);
    let p = t.p.removal_preview("a.b").await.unwrap();
    assert!(
        p.keeps
            .iter()
            .any(|l| l == "the sandbox mh-p-a-b is kept: project a_b uses it too"),
        "{:?}",
        p.keeps
    );
    assert!(
        !p.deletes.iter().any(|l| l.contains("sandbox")),
        "{:?}",
        p.deletes
    );
}

#[tokio::test]
async fn removal_preview_never_lists_the_fallback_secret_of_a_repo_off_github() {
    use millhouse::github_token::{BoxFut, GithubTokens, TokenCheck, TokenStore};
    struct Stored;
    impl TokenStore for Stored {
        fn set(&self, _: &str, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn names(&self) -> Result<Vec<String>, String> {
            Ok(vec!["MILLHOUSE_GITHUB_TOKEN".into()])
        }
        fn remove(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
    }
    struct Check;
    impl TokenCheck for Check {
        fn check<'a>(
            &'a self,
            _: &'a str,
            _: &'a str,
            _: &'a str,
        ) -> BoxFut<'a, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }
    }
    let guard = |p: millhouse::projects::Projects| {
        p.with_github_tokens(GithubTokens {
            store: std::sync::Arc::new(Stored),
            check: std::sync::Arc::new(Check),
            grant: std::sync::Arc::new(|_, _, _| Box::pin(async { Ok(()) })),
        })
    };
    let t = setup();
    // `app` is off github.com (the work template), so it uses the fallback secret;
    // `millhouse` is on it and its secret is the fallback name too.
    register(&t, "app", Context::Work);
    register(&t, "millhouse", Context::Personal);
    let p = guard(t.p);

    let off = p.removal_preview("app").await.unwrap();
    assert!(
        !off.deletes.iter().any(|l| l.contains("GitHub token")),
        "{:?}",
        off.deletes
    );
    assert_eq!(
        off.keeps,
        [
            "the repo https://git.example.com/app.git",
            "the ticket number counter (a new app project continues at T-0001)",
        ]
    );

    let on = p.removal_preview("millhouse").await.unwrap();
    assert!(
        !on.deletes.iter().any(|l| l.contains("GitHub token")),
        "app still uses it: {:?}",
        on.deletes
    );
    assert!(
        on.keeps.contains(
            &"osh's copy of the GitHub token MILLHOUSE_GITHUB_TOKEN is kept: project app uses it too"
                .to_string()
        ),
        "{:?}",
        on.keeps
    );

    // With no project off github.com, nothing else uses it and it is removed.
    let t = setup();
    register(&t, "millhouse", Context::Personal);
    let alone = guard(t.p).removal_preview("millhouse").await.unwrap();
    assert!(
        alone
            .deletes
            .contains(&"osh's copy of the GitHub token MILLHOUSE_GITHUB_TOKEN".to_string()),
        "{:?}",
        alone.deletes
    );
    assert!(
        alone.keeps.iter().any(|l| l.contains("revoke it")),
        "{:?}",
        alone.keeps
    );
}

// ---- removal ----

use millhouse::github_token::{BoxFut, GithubTokens, StoredToken, TokenCheck, TokenStore};
use millhouse::projects::{CODE_REFUSED, RemovalStep, Removed, read_removing, removing_path};
use millhouse::runner_state::{RunnerStatus, Teardown};
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;

type OnNames = Box<dyn Fn() + Send>;

/// The test runner's teardown hook: records each call, answers per variant, and can hold
/// `Stop` until told.
#[derive(Clone, Default)]
struct Hooks {
    calls: Arc<Mutex<Vec<Teardown>>>,
    answers: Arc<Mutex<std::collections::HashMap<&'static str, Result<(), String>>>>,
    hold_stop: Arc<Mutex<Option<Arc<Notify>>>>,
    removed: Arc<Mutex<Vec<String>>>,
    /// What the token store's `remove` answers (`Ok` when unset).
    secret_answer: Arc<Mutex<Option<String>>>,
    /// Run inside the token store's `names` (which the removal's facts call).
    on_names: Arc<Mutex<Option<OnNames>>>,
}

fn variant(t: &Teardown) -> &'static str {
    match t {
        Teardown::Stop { .. } => "stop",
        Teardown::Sandbox { .. } => "sandbox",
        Teardown::Forget { .. } => "forget",
    }
}

impl Hooks {
    fn calls(&self) -> Vec<Teardown> {
        self.calls.lock().unwrap().clone()
    }
    fn answer(&self, v: &'static str, r: Result<(), String>) {
        self.answers.lock().unwrap().insert(v, r);
    }
    fn hold_stop(&self) -> Arc<Notify> {
        let n = Arc::new(Notify::new());
        *self.hold_stop.lock().unwrap() = Some(n.clone());
        n
    }
    fn removed(&self) -> Vec<String> {
        self.removed.lock().unwrap().clone()
    }
}

struct RecStore(Hooks);
impl TokenStore for RecStore {
    fn set(&self, _: &str, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn names(&self) -> Result<Vec<String>, String> {
        if let Some(f) = self.0.on_names.lock().unwrap().as_ref() {
            f();
        }
        Ok(vec!["BOB_GITHUB_TOKEN".into()])
    }
    fn remove(&self, name: &str) -> Result<(), String> {
        if let Some(e) = self.0.secret_answer.lock().unwrap().clone() {
            return Err(e);
        }
        self.0.removed.lock().unwrap().push(name.to_string());
        Ok(())
    }
}

struct NoCheck;
impl TokenCheck for NoCheck {
    fn check<'a>(&'a self, _: &'a str, _: &'a str, _: &'a str) -> BoxFut<'a, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
}

/// A `Projects` with a runner status (with a teardown hook when `hook`) and GitHub tokens.
fn removal_setup(hook: bool) -> (T, Hooks) {
    let T {
        h,
        dir,
        store,
        p,
        changes,
    } = setup_store(BOTH, record, None, true);
    let hooks = Hooks::default();
    let status = RunnerStatus::default();
    if hook {
        let hk = hooks.clone();
        status.set_project_teardown(Some(Arc::new(move |t: Teardown| {
            let hk = hk.clone();
            Box::pin(async move {
                let v = variant(&t);
                hk.calls.lock().unwrap().push(t);
                let hold = hk.hold_stop.lock().unwrap().clone();
                if let (Some(n), "stop") = (hold, v) {
                    n.notified().await;
                }
                hk.answers.lock().unwrap().get(v).cloned().unwrap_or(Ok(()))
            })
        })));
    }
    let p = p.with_runner(status).with_github_tokens(GithubTokens {
        store: Arc::new(RecStore(hooks.clone())),
        check: Arc::new(NoCheck),
        grant: Arc::new(|_, _, _| Box::pin(async { Ok(()) })),
    });
    (
        T {
            h,
            dir,
            store,
            p,
            changes,
        },
        hooks,
    )
}

/// `bob` (personal, github.com/acme/bob) with 2 tickets, a saved run and a token record.
fn bob(t: &T) {
    register(t, "bob", Context::Personal);
    ticket(&t.store, "bob");
    ticket(&t.store, "bob");
    std::fs::create_dir_all(t.path().join("runs/bob-T-0001")).unwrap();
    millhouse::github_token::record_stored(
        t.path(),
        StoredToken {
            project: "bob".into(),
            secret: "BOB_GITHUB_TOKEN".into(),
            stored_at: time::OffsetDateTime::now_utc(),
        },
    )
    .unwrap();
}

async fn code(t: &T, name: &str) -> String {
    t.p.removal_preview(name).await.unwrap().confirm_code
}

fn failed(r: Result<Removed, ProjectError>) -> (RemovalStep, String) {
    match r {
        Err(ProjectError::RemoveFailed { step, reason }) => (step, reason),
        other => panic!("expected RemoveFailed, got {other:?}"),
    }
}

fn bob_gone(t: &T) {
    assert!(!t.path().join("tickets/bob").exists());
    assert!(!t.path().join("runs/bob-T-0001").exists());
    assert!(!t.dir.join("bob.toml").exists());
    assert!(!removing_path(&t.dir, "bob").exists());
}

async fn eventually(what: &str, mut f: impl AsyncFnMut() -> bool) {
    for _ in 0..500 {
        if f().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting for {what}");
}

#[tokio::test]
async fn remove_runs_the_steps_in_order_and_deletes_the_data() {
    let (mut t, hooks) = removal_setup(true);
    bob(&t);
    let preview = t.p.removal_preview("bob").await.unwrap();
    while t.changes.try_recv().is_ok() {}
    let r =
        t.p.remove("bob", "bob", &preview.confirm_code)
            .await
            .unwrap();
    assert_eq!(r.project, "bob");
    assert_eq!(r.done, preview.deletes);
    assert_eq!(
        hooks.calls(),
        [
            Teardown::Stop {
                project: "bob".into()
            },
            Teardown::Sandbox {
                project: "bob".into(),
                sandbox: "mh-p-bob".into(),
                shared: false,
                tickets: vec!["bob/T-0001".into(), "bob/T-0002".into()],
            },
            Teardown::Forget {
                project: "bob".into(),
                sandbox: "mh-p-bob".into(),
                shared: false,
            },
        ]
    );
    assert_eq!(hooks.removed(), ["BOB_GITHUB_TOKEN"]);
    bob_gone(&t);
    let counters = std::fs::read_to_string(t.path().join("ticket-numbers.toml")).unwrap();
    assert!(counters.contains("bob = 3"), "{counters}");
    assert!(
        !millhouse::github_token::read_stored(t.path())
            .iter()
            .any(|s| s.project == "bob")
    );
    assert!(t.changes.try_recv().is_ok());
    assert!(!t.p.list().await.iter().any(|e| e.name == "bob"));
}

#[tokio::test]
async fn wrong_reused_and_expired_codes_and_confirm_are_refused() {
    let (t, hooks) = removal_setup(true);
    bob(&t);
    let c = code(&t, "bob").await;
    let m = invalid(t.p.remove("bob", "Bob", &c).await);
    assert!(
        m.contains("confirm must be exactly the project name bob"),
        "{m}"
    );
    assert_eq!(invalid(t.p.remove("bob", "bob", &c).await), CODE_REFUSED);
    let c = code(&t, "bob").await;
    let wrong = if c == "00000000" {
        "00000001"
    } else {
        "00000000"
    };
    assert_eq!(invalid(t.p.remove("bob", "bob", wrong).await), CODE_REFUSED);
    assert_eq!(invalid(t.p.remove("bob", "bob", &c).await), CODE_REFUSED);
    assert!(hooks.calls().is_empty());
    assert!(!removing_path(&t.dir, "bob").exists());
    assert!(t.dir.join("bob.toml").exists());
    assert!(matches!(
        t.p.remove("nope", "nope", "00000000").await,
        Err(ProjectError::NotFound(_))
    ));
}

#[tokio::test]
async fn a_failed_sandbox_step_keeps_files_and_the_mark_and_a_rerun_finishes() {
    let (t, hooks) = removal_setup(true);
    bob(&t);
    hooks.answer("sandbox", Err("osh refused: busy".into()));
    let c = code(&t, "bob").await;
    let r = t.p.remove("bob", "bob", &c).await;
    let shown = r.as_ref().unwrap_err().to_string();
    assert_eq!(
        shown,
        "deleting the sandbox failed: osh refused: busy; the project stays marked as being \
         removed; run the removal again"
    );
    let (step, reason) = failed(r);
    assert_eq!(step, RemovalStep::Sandbox);
    assert!(reason.contains("busy"), "{reason}");
    assert!(t.dir.join("bob.toml").exists());
    assert!(t.path().join("tickets/bob").exists());
    let mark = read_removing(&t.dir, "bob").unwrap();
    assert_eq!(mark.step, RemovalStep::Sandbox);
    assert_eq!(mark.error.as_deref(), Some(reason.as_str()));
    let l = t.p.list().await;
    assert!(
        l.iter()
            .find(|e| e.name == "bob")
            .unwrap()
            .removing
            .is_some()
    );
    assert!(hooks.removed().is_empty());
    let e = t
        .store
        .create(
            NewTicket {
                title: "t".into(),
                project: "bob".into(),
                tags: vec![],
                description: String::new(),
                priority: None,
            },
            "me",
        )
        .unwrap_err();
    assert!(
        e.to_string().contains("project bob is being removed"),
        "{e}"
    );

    hooks.answer("sandbox", Ok(()));
    let p = t.p.removal_preview("bob").await.unwrap();
    assert!(
        p.unfinished
            .as_deref()
            .unwrap()
            .starts_with("a removal was started and did not finish: "),
        "{:?}",
        p.unfinished
    );
    t.p.remove("bob", "bob", &p.confirm_code).await.unwrap();
    bob_gone(&t);
}

#[tokio::test]
async fn a_failure_inside_file_deletion_names_what_is_left() {
    let (t, _hooks) = removal_setup(true);
    bob(&t);
    let tickets = t.path().join("tickets");
    std::fs::set_permissions(&tickets, std::fs::Permissions::from_mode(0o500)).unwrap();
    let c = code(&t, "bob").await;
    let r = t.p.remove("bob", "bob", &c).await;
    std::fs::set_permissions(&tickets, std::fs::Permissions::from_mode(0o700)).unwrap();
    let (step, reason) = failed(r);
    assert_eq!(step, RemovalStep::Files);
    assert!(reason.contains("tickets/bob"), "{reason}");
    let root = t.path().to_str().unwrap();
    assert!(!reason.contains(root), "{reason}");
    assert!(t.dir.join("bob.toml").exists());
    assert_eq!(
        read_removing(&t.dir, "bob").unwrap().step,
        RemovalStep::Files
    );
    let c = code(&t, "bob").await;
    t.p.remove("bob", "bob", &c).await.unwrap();
    bob_gone(&t);
}

#[tokio::test]
async fn runner_off_fails_at_stop() {
    let (t, hooks) = removal_setup(false);
    bob(&t);
    let c = code(&t, "bob").await;
    let (step, reason) = failed(t.p.remove("bob", "bob", &c).await);
    assert_eq!(step, RemovalStep::StopRuns);
    assert!(reason.contains("the runner is not running"), "{reason}");
    assert!(t.dir.join("bob.toml").exists());
    assert!(t.path().join("tickets/bob").exists());
    assert!(t.path().join("runs/bob-T-0001").exists());
    assert!(hooks.removed().is_empty());
    let mark = read_removing(&t.dir, "bob").unwrap();
    assert_eq!(mark.step, RemovalStep::StopRuns);
    assert_eq!(mark.error.as_deref(), Some(reason.as_str()));
}

#[tokio::test]
async fn shared_sandbox_and_secret_are_kept() {
    let (t, hooks) = removal_setup(true);
    register(&t, "a.b", Context::Personal);
    register(&t, "a_b", Context::Personal);
    ticket(&t.store, "a.b");
    ticket(&t.store, "a_b");
    let c = code(&t, "a.b").await;
    t.p.remove("a.b", "a.b", &c).await.unwrap();
    let calls = hooks.calls();
    assert_eq!(
        calls[1],
        Teardown::Sandbox {
            project: "a.b".into(),
            sandbox: "mh-p-a-b".into(),
            shared: true,
            tickets: vec!["a.b/T-0001".into()],
        }
    );
    assert_eq!(
        calls[2],
        Teardown::Forget {
            project: "a.b".into(),
            sandbox: "mh-p-a-b".into(),
            shared: true,
        }
    );
    assert!(t.dir.join("a_b.toml").exists());

    for n in ["x1", "x2"] {
        millhouse::projects::write_project(
            &t.dir,
            n,
            &millhouse::projects::ProjectFile {
                context: Context::Personal,
                repo_url: Some("https://github.com/acme/shared.git".into()),
                description: None,
                created_at: time::OffsetDateTime::now_utc(),
                image: None,
                ignored: vec![],
                toolchains: vec![],
            },
        )
        .unwrap();
    }
    let c = code(&t, "x1").await;
    t.p.remove("x1", "x1", &c).await.unwrap();
    assert!(hooks.removed().is_empty(), "{:?}", hooks.removed());
    assert!(t.dir.join("x2.toml").exists());
    assert!(!t.dir.join("x1.toml").exists());
}

#[tokio::test]
async fn concurrent_removal_is_refused() {
    let (t, hooks) = removal_setup(true);
    bob(&t);
    let go = hooks.hold_stop();
    let c = code(&t, "bob").await;
    let p = t.p.clone();
    let first = tokio::spawn(async move { p.remove("bob", "bob", &c).await });
    // Wait on the hook, not on previews: a preview replaces bob's confirm code, so one
    // taken before the first removal has checked its code would refuse that removal.
    eventually("the first removal held at stopping agents", async || {
        hooks
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|t| variant(t) == "stop")
    })
    .await;
    let preview = t.p.removal_preview("bob").await.unwrap();
    assert_eq!(
        preview.unfinished.as_deref(),
        Some("a removal of bob is running now: stopping agents")
    );
    let c2 = preview.confirm_code;
    assert!(matches!(
        t.p.remove("bob", "bob", &c2).await,
        Err(ProjectError::Removing(_))
    ));
    go.notify_one();
    first.await.unwrap().unwrap();
    bob_gone(&t);
}

#[tokio::test]
async fn readding_the_name_continues_the_numbers() {
    let (t, _hooks) = removal_setup(true);
    bob(&t);
    let c = code(&t, "bob").await;
    t.p.remove("bob", "bob", &c).await.unwrap();
    t.p.add(existing("bob", Context::Personal, None))
        .await
        .unwrap();
    let l = t.p.list().await;
    assert_eq!(l.iter().find(|e| e.name == "bob").unwrap().removing, None);
    let tk = t
        .store
        .create(
            NewTicket {
                title: "t".into(),
                project: "bob".into(),
                tags: vec![],
                description: String::new(),
                priority: None,
            },
            "me",
        )
        .unwrap();
    assert_eq!(tk.id, "bob/T-0003");
    let runs: Vec<_> = std::fs::read_dir(t.path().join("runs"))
        .map(|rd| {
            rd.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n.starts_with("bob-"))
                .collect()
        })
        .unwrap_or_default();
    assert!(runs.is_empty(), "{runs:?}");
}

#[tokio::test]
async fn a_dropped_request_still_finishes() {
    let (t, hooks) = removal_setup(true);
    bob(&t);
    let go = hooks.hold_stop();
    let c = code(&t, "bob").await;
    let marker = removing_path(&t.dir, "bob");
    {
        let fut = t.p.remove("bob", "bob", &c);
        tokio::select! {
            r = fut => panic!("finished while held: {r:?}"),
            () = eventually("the marker", async || marker.exists()) => {}
        }
    }
    go.notify_one();
    let toml = t.dir.join("bob.toml");
    eventually("bob.toml to go", async || !toml.exists()).await;
}

fn new_ticket(store: &Store, project: &str) -> Result<String, String> {
    store
        .create(
            NewTicket {
                title: "t".into(),
                project: project.into(),
                tags: vec![],
                description: String::new(),
                priority: None,
            },
            "me",
        )
        .map(|t| t.id)
        .map_err(|e| e.to_string())
}

fn sandbox_tickets(hooks: &Hooks) -> Vec<String> {
    hooks
        .calls()
        .into_iter()
        .find_map(|c| match c {
            Teardown::Sandbox { tickets, .. } => Some(tickets),
            _ => None,
        })
        .expect("a Sandbox call")
}

#[tokio::test]
async fn a_ticket_created_as_the_removal_starts_is_refused_or_cleaned() {
    let (t, hooks) = removal_setup(true);
    bob(&t);
    // The removal reads its ticket ids in `facts`, which asks the token store for its
    // names: create a ticket there, as a client racing the removal would.
    let c = code(&t, "bob").await;
    let made: Arc<Mutex<Option<Result<String, String>>>> = Arc::default();
    let (store, out) = (t.store.clone(), made.clone());
    *hooks.on_names.lock().unwrap() = Some(Box::new(move || {
        let mut out = out.lock().unwrap();
        if out.is_none() {
            *out = Some(new_ticket(&store, "bob"));
        }
    }));
    t.p.remove("bob", "bob", &c).await.unwrap();
    match made.lock().unwrap().clone().expect("names was called") {
        Err(e) => assert!(e.contains("project bob is being removed"), "{e}"),
        Ok(id) => assert!(sandbox_tickets(&hooks).contains(&id), "{id} left out"),
    }
    assert_eq!(sandbox_tickets(&hooks), ["bob/T-0001", "bob/T-0002"]);
}

#[tokio::test]
async fn a_done_ticket_without_a_run_is_cleaned_from_the_sandbox() {
    let (t, hooks) = removal_setup(true);
    bob(&t);
    t.store
        .set_status("bob/T-0002", Status::Done, None, "me")
        .unwrap();
    let c = code(&t, "bob").await;
    t.p.remove("bob", "bob", &c).await.unwrap();
    assert_eq!(sandbox_tickets(&hooks), ["bob/T-0001", "bob/T-0002"]);
}

#[tokio::test]
async fn a_failed_secret_step_keeps_files_and_the_mark() {
    let (t, hooks) = removal_setup(true);
    bob(&t);
    *hooks.secret_answer.lock().unwrap() = Some("osh is down".into());
    let c = code(&t, "bob").await;
    let (step, reason) = failed(t.p.remove("bob", "bob", &c).await);
    assert_eq!(step, RemovalStep::Secret);
    assert!(reason.contains("osh is down"), "{reason}");
    assert!(t.dir.join("bob.toml").exists());
    assert!(t.path().join("tickets/bob").exists());
    assert!(t.path().join("runs/bob-T-0001").exists());
    assert!(
        millhouse::github_token::read_stored(t.path())
            .iter()
            .any(|s| s.project == "bob")
    );
    assert!(
        !hooks
            .calls()
            .iter()
            .any(|c| matches!(c, Teardown::Forget { .. }))
    );
    let mark = read_removing(&t.dir, "bob").unwrap();
    assert_eq!(mark.step, RemovalStep::Secret);
    assert_eq!(mark.error.as_deref(), Some(reason.as_str()));
}

#[tokio::test]
async fn runs_that_do_not_stop_in_time_stop_the_removal() {
    let (t, hooks) = removal_setup(true);
    bob(&t);
    // `Runner::stop_project`'s answer at PROJECT_STOP_WAIT (tests/runner.rs
    // stop_project_times_out_naming_the_runs).
    hooks.answer(
        "stop",
        Err("1 run(s) of bob still going after 60 s: bob/T-0001".into()),
    );
    let c = code(&t, "bob").await;
    let (step, reason) = failed(t.p.remove("bob", "bob", &c).await);
    assert_eq!(step, RemovalStep::StopRuns);
    assert!(reason.contains("still going"), "{reason}");
    assert_eq!(hooks.calls().len(), 1, "{:?}", hooks.calls());
    assert!(hooks.removed().is_empty());
    assert!(t.dir.join("bob.toml").exists());
    assert!(t.path().join("tickets/bob").exists());
    assert!(t.path().join("runs/bob-T-0001").exists());
    assert_eq!(
        read_removing(&t.dir, "bob").unwrap().step,
        RemovalStep::StopRuns
    );
}

#[tokio::test]
async fn a_marker_left_after_the_project_file_went_is_repaired() {
    use millhouse::projects::{RemovingMark, write_removing};
    let leftover = |t: &T| {
        write_removing(
            &t.dir,
            "bob",
            &RemovingMark {
                step: RemovalStep::Files,
                error: None,
                started_at: time::OffsetDateTime::now_utc(),
            },
        )
        .unwrap();
    };
    // A rerun of the removal finishes it.
    let (t, hooks) = removal_setup(true);
    leftover(&t);
    let r = t.p.remove("bob", "bob", "").await.unwrap();
    assert!(r.done.is_empty());
    assert!(!removing_path(&t.dir, "bob").exists());
    assert!(hooks.calls().is_empty());
    assert!(matches!(
        t.p.remove("bob", "bob", "").await,
        Err(ProjectError::NotFound(_))
    ));

    // Re-adding the name clears it too.
    let (t, _hooks) = removal_setup(true);
    leftover(&t);
    assert!(new_ticket(&t.store, "bob").is_err());
    t.p.add(existing("bob", Context::Personal, None))
        .await
        .unwrap();
    assert!(!removing_path(&t.dir, "bob").exists());
    let l = t.p.list().await;
    assert_eq!(l.iter().find(|e| e.name == "bob").unwrap().removing, None);
    assert_eq!(new_ticket(&t.store, "bob").unwrap(), "bob/T-0001");
}

#[tokio::test]
async fn the_leftover_repair_never_touches_a_registered_project_in_another_case() {
    // After a failed removal of bob: `Bob` is not a leftover.
    let (t, hooks) = removal_setup(true);
    bob(&t);
    hooks.answer("sandbox", Err("osh refused: busy".into()));
    let c = code(&t, "bob").await;
    failed(t.p.remove("bob", "bob", &c).await);
    let marked = || read_removing(&t.dir, "bob");
    let before = marked().unwrap();
    assert!(matches!(
        t.p.remove("Bob", "Bob", "").await,
        Err(ProjectError::NotFound(_))
    ));
    assert_eq!(marked(), Some(before));
    assert!(t.dir.join("bob.toml").exists());

    // While a removal of bob is running.
    let (t, hooks) = removal_setup(true);
    bob(&t);
    let go = hooks.hold_stop();
    let c = code(&t, "bob").await;
    let p = t.p.clone();
    let first = tokio::spawn(async move { p.remove("bob", "bob", &c).await });
    let marker = removing_path(&t.dir, "bob");
    eventually("the marker", async || marker.exists()).await;
    let r = t.p.remove("Bob", "Bob", "").await;
    assert!(
        matches!(
            r,
            Err(ProjectError::NotFound(_) | ProjectError::Removing(_))
        ),
        "{r:?}"
    );
    assert!(marker.exists());
    assert_eq!(
        read_removing(&t.dir, "bob").unwrap().step,
        RemovalStep::StopRuns
    );
    go.notify_one();
    first.await.unwrap().unwrap();
    bob_gone(&t);
}

#[tokio::test]
async fn a_removal_that_cannot_read_the_project_records_why() {
    let (t, hooks) = removal_setup(true);
    bob(&t);
    let c = code(&t, "bob").await;
    std::fs::write(t.path().join("ticket-numbers.toml"), "not = [toml").unwrap();
    let (step, reason) = failed(t.p.remove("bob", "bob", &c).await);
    assert_eq!(step, RemovalStep::StopRuns);
    assert_eq!(reason, "could not read the project's tickets and files");
    let mark = read_removing(&t.dir, "bob").unwrap();
    assert_eq!(mark.error.as_deref(), Some(reason.as_str()));
    assert!(hooks.calls().is_empty());
    assert!(t.dir.join("bob.toml").exists());
}

#[tokio::test]
async fn an_unparsable_project_file_is_named_in_the_removal_error() {
    let t = setup();
    register(&t, "bob", Context::Personal);
    std::fs::write(t.dir.join("bob.toml"), "context = \"personal\"\ntypo = 1\n").unwrap();
    let e = t.p.removal_preview("bob").await.unwrap_err();
    assert!(matches!(e, ProjectError::Unreadable(_)), "{e:?}");
    let m = e.to_string();
    assert!(
        m.starts_with("project file projects/bob.toml cannot be read: "),
        "{m}"
    );
    assert!(!m.contains(t.path().to_str().unwrap()), "{m}");
}

/// Fake `gh` that records its argv and answers `gh api` with `tree`.
fn tree_gh(dir: &Path, tree: &str) -> String {
    format!(
        "{}\nif [ \"$1\" = api ]; then echo '{tree}'; fi",
        record(dir)
    )
}

#[tokio::test]
async fn add_detects_toolchains_from_the_default_branchs_files() {
    let t = setup_with(BOTH, |h| {
        tree_gh(
            h,
            r#"{"truncated":false,"paths":["build.zig","build.zig.zon","web/package.json","Makefile"]}"#,
        )
    });
    let a =
        t.p.add(existing("bar", Context::Personal, None))
            .await
            .unwrap();
    let args = t.args();
    assert_eq!(&args[..5], ["repo", "view", "acme/bar", "--json", "name"]);
    assert_eq!(args[5], "api");
    assert_eq!(args[6], "repos/acme/bar/git/trees/HEAD?recursive=1");
    assert!(a.note.is_none(), "{:?}", a.note);
    let f = read_project(&t.dir, "bar").unwrap().unwrap();
    let ids: Vec<_> = f.toolchains.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(ids, ["zig", "node"]);
    assert_eq!(f.toolchains[0].found_in, ["build.zig", "build.zig.zon"]);
    assert_eq!(f.toolchains[1].found_in, ["web/package.json"]);
    let shown: Vec<_> = a.project.toolchains.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(shown, ["zig", "node"]);
}

#[tokio::test]
async fn a_failed_or_truncated_tree_adds_the_project_and_says_detection_waits() {
    for body in [
        "if [ \"$1\" = api ]; then exit 1; fi",
        "if [ \"$1\" = api ]; then echo '{\"truncated\":true,\"paths\":[\"go.mod\"]}'; fi",
        "if [ \"$1\" = api ]; then echo 'not json'; fi",
    ] {
        let t = setup_with(BOTH, |_| body.to_string());
        let a =
            t.p.add(existing("bar", Context::Personal, None))
                .await
                .unwrap();
        assert_eq!(
            a.note.as_deref(),
            Some("toolchains are found at the first run")
        );
        assert!(
            read_project(&t.dir, "bar")
                .unwrap()
                .unwrap()
                .toolchains
                .is_empty()
        );
    }
}

#[tokio::test]
async fn a_repository_off_github_is_detected_at_the_first_run() {
    let t = setup();
    let a = t.p.add(existing("bar", Context::Work, None)).await.unwrap();
    let note = a.note.unwrap();
    assert!(note.contains("without checking"), "{note}");
    assert!(
        note.ends_with("toolchains are found at the first run"),
        "{note}"
    );
    assert!(!t.gh_called());
}

#[tokio::test]
async fn given_toolchains_skip_detection_and_are_the_owners() {
    let t = setup();
    let mut e = existing("bar", Context::Personal, None);
    e.toolchains = Some(vec!["rust".into(), "go".into()]);
    let a = t.p.add(e).await.unwrap();
    assert!(a.note.is_none());
    assert_eq!(t.args(), ["repo", "view", "acme/bar", "--json", "name"]);
    let f = read_project(&t.dir, "bar").unwrap().unwrap();
    let got: Vec<_> = f
        .toolchains
        .iter()
        .map(|t| (t.id.as_str(), t.source))
        .collect();
    use millhouse::toolchains::Source::Owner;
    assert_eq!(got, [("go", Owner), ("rust", Owner)]);
}

#[tokio::test]
async fn an_unknown_toolchain_refuses_add_and_create_before_gh() {
    let t = setup();
    let mut e = existing("bar", Context::Personal, None);
    e.toolchains = Some(vec!["cobol".into()]);
    assert!(matches!(t.p.add(e).await, Err(ProjectError::Invalid(m)) if m.contains("cobol")));
    let mut n = new("baz", Context::Personal, "d");
    n.toolchains = Some(vec!["cobol".into()]);
    assert!(matches!(
        t.p.create(n, "o").await,
        Err(ProjectError::Invalid(_))
    ));
    assert!(!t.gh_called());
}

#[tokio::test]
async fn create_records_the_chosen_toolchains() {
    let t = setup();
    let mut n = new("baz", Context::Personal, "d");
    n.toolchains = Some(vec!["zig".into()]);
    t.p.create(n, "o").await.unwrap();
    let f = read_project(&t.dir, "baz").unwrap().unwrap();
    assert_eq!(f.toolchains.len(), 1);
    assert_eq!(f.toolchains[0].id, "zig");
}

#[tokio::test]
async fn set_toolchains_edits_the_list_and_remembers_what_was_removed() {
    let t = setup_with(BOTH, |h| {
        tree_gh(
            h,
            r#"{"truncated":false,"paths":["go.mod","package.json"]}"#,
        )
    });
    t.p.add(existing("bar", Context::Personal, None))
        .await
        .unwrap();
    let r =
        t.p.set_toolchains("bar", &["go".into(), "rust".into()])
            .await
            .unwrap();
    assert_eq!(r.change.removed, ["node"]);
    assert_eq!(r.change.added, ["rust"]);
    assert_eq!(r.change.needs_image, ["rust"]);
    let f = read_project(&t.dir, "bar").unwrap().unwrap();
    assert_eq!(f.ignored, ["node"]);
    assert_eq!(
        f.toolchains[0].source,
        millhouse::toolchains::Source::Detected
    );
    // the file reads back with `ignored` before the tables
    let text = std::fs::read_to_string(t.dir.join("bar.toml")).unwrap();
    assert!(
        text.find("ignored").unwrap() < text.find("[[toolchains]]").unwrap(),
        "{text}"
    );
    let info = t.p.toolchains("bar").await.unwrap();
    assert_eq!(info.toolchains.len(), 2);
    assert_eq!(info.catalog.len(), 6);
    assert_eq!(info.context_image.as_deref(), Some("claude-code:latest"));
    // list shows them too
    let e =
        t.p.list()
            .await
            .into_iter()
            .find(|e| e.name == "bar")
            .unwrap();
    assert_eq!(e.toolchains.len(), 2);
}

#[tokio::test]
async fn the_toolchains_say_when_an_image_is_needed_and_no_container_runtime_answers() {
    use millhouse::runtime_hint::{RuntimeProbe, RuntimeState};
    let t = setup_with(BOTH, record);
    t.p.clone()
        .with_runtime_probe(RuntimeProbe::fixed(RuntimeState::NotRunning));
    t.p.add(existing("bar", Context::Personal, None))
        .await
        .unwrap();
    let r = t.p.set_toolchains("bar", &["go".into()]).await.unwrap();
    assert_eq!(r.info.runtime_note, None, "go needs no image");
    let r =
        t.p.set_toolchains("bar", &["go".into(), "rust".into()])
            .await
            .unwrap();
    let note = r.info.runtime_note.unwrap();
    assert!(
        note.starts_with(
            "image builds need Docker or Podman running on this computer; it is not (start it: "
        ),
        "{note}"
    );
    let info = t.p.toolchains("bar").await.unwrap();
    assert_eq!(info.runtime_note.as_deref(), Some(note.as_str()));
    let v = serde_json::to_value(&info).unwrap();
    assert_eq!(v["runtime_note"], note);
}

#[tokio::test]
async fn no_note_when_a_runtime_answers_or_nothing_is_known() {
    use millhouse::runtime_hint::{RuntimeProbe, RuntimeState};
    for state in [
        RuntimeState::Running("docker".into()),
        RuntimeState::Unknown,
    ] {
        let t = setup_with(BOTH, record);
        t.p.clone().with_runtime_probe(RuntimeProbe::fixed(state));
        t.p.add(existing("bar", Context::Personal, None))
            .await
            .unwrap();
        let r = t.p.set_toolchains("bar", &["rust".into()]).await.unwrap();
        assert_eq!(r.info.runtime_note, None);
    }
    // not wired at all
    let t = setup_with(BOTH, record);
    t.p.add(existing("bar", Context::Personal, None))
        .await
        .unwrap();
    let r = t.p.set_toolchains("bar", &["rust".into()]).await.unwrap();
    assert_eq!(
        serde_json::to_value(&r.info).unwrap().get("runtime_note"),
        None
    );
}

#[tokio::test]
async fn set_toolchains_refuses_unknown_ids_unknown_projects_and_removal() {
    let t = setup();
    register(&t, "foo", Context::Personal);
    assert!(matches!(
        t.p.set_toolchains("foo", &["cobol".into()]).await,
        Err(ProjectError::Invalid(_))
    ));
    assert!(matches!(
        t.p.set_toolchains("nope", &[]).await,
        Err(ProjectError::NotFound(_))
    ));
    assert!(matches!(
        t.p.toolchains("../x").await,
        Err(ProjectError::NotFound(_))
    ));
    std::fs::write(
        t.dir.join("foo.removing"),
        "step = \"sandbox\"\nstarted_at = \"2026-01-01T00:00:00Z\"\n",
    )
    .unwrap();
    assert!(matches!(
        t.p.set_toolchains("foo", &["go".into()]).await,
        Err(ProjectError::Removing(_))
    ));
}

/// A move marker (`build and move`) for sandbox `sandbox` of `project` in `t`'s home.
fn moving(t: &T, project: &str, sandbox: &str) {
    use millhouse::runner::migration::{MoveMarker, MoveStep, write_marker};
    write_marker(
        t.path(),
        &MoveMarker {
            sandbox: sandbox.into(),
            project: project.into(),
            projects: vec![project.into()],
            context: Context::Personal,
            image: "mh-tc-1".into(),
            tag: "mh-tc-1:latest".into(),
            dockerfile: "FROM a\n".into(),
            verify: vec![],
            ids: vec!["rust".into()],
            step: MoveStep::Exported,
            parked: vec![],
            archive: Some("/osh/transfers/a.tar".into()),
            manifest: Some("a".repeat(64)),
            files: None,
            bytes: None,
            create_sent: false,
            error: None,
            started_at: time::OffsetDateTime::UNIX_EPOCH,
        },
    )
    .unwrap();
}

#[tokio::test]
async fn a_project_whose_sandbox_is_being_moved_cannot_be_removed() {
    let (t, hooks) = removal_setup(true);
    bob(&t);
    let code = code(&t, "bob").await;
    moving(&t, "bob", "mh-p-bob");
    match t.p.removal_preview("bob").await {
        Err(ProjectError::Busy(m)) => assert!(m.contains("being moved"), "{m}"),
        other => panic!("{other:?}"),
    }
    match t.p.remove("bob", "bob", &code).await {
        Err(ProjectError::Busy(m)) => assert!(m.contains("mh-p-bob"), "{m}"),
        other => panic!("{other:?}"),
    }
    // Nothing began: no marker, no teardown, the files stay.
    assert!(!removing_path(&t.dir, "bob").exists());
    assert!(hooks.calls().is_empty());
    assert!(t.dir.join("bob.toml").exists());
}

#[tokio::test]
async fn the_agent_setup_refresh_skips_a_sandbox_being_moved() {
    let (t, _a, _d) = refresh_setup();
    register(&t, "foo", Context::Personal);
    moving(&t, "foo", "mh-p-foo");
    match t.p.refresh_agent_setup("foo", &names(&["mh-p-foo"])).await {
        Err(ProjectError::Busy(m)) => assert!(m.contains("the sandbox is being moved"), "{m}"),
        other => panic!("{other:?}"),
    }
}
