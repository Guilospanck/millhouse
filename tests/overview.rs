//! The overview of the other computers, end to end on real ports with no ssh: each remote is
//! a millhouse router (or an older stand-in, or a server that never answers) on a local
//! port, reached through a connector that points each computer name at its own port.

mod common;

use common::remote::{
    Fake, FakeConnector, REMOTE, WAIT, board, hung_server, listen, old_remote, ticket, until,
};
use millhouse::backoff::Backoff;
use millhouse::computers::overview::{LinkState, Overview, Summary};
use millhouse::computers::remotes::{Remotes, Times};
use millhouse::ticket::Status;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::sync::broadcast;

const MINI: &str = "[[computers]]\nname = \"mini\"\nssh = \"me@mini\"\n";

struct Setup {
    home: tempfile::TempDir,
    fake: Arc<Fake>,
    remotes: Remotes,
    overview: Overview,
}

fn times(fetch_limit: Duration) -> Times {
    Times {
        idle: Duration::from_millis(300),
        rebuild_every: Duration::from_millis(50),
        fetch_limit,
        rescan_every: Duration::from_millis(50),
        backoff: Backoff::new(vec![Duration::from_millis(50)]),
    }
}

/// An overview of the computers of `file`, each pointed at `port` unless set otherwise.
fn setup_with(file: &str, port: u16, fetch_limit: Duration) -> Setup {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("computers.toml"), file).unwrap();
    let fake = Fake::new(port);
    let remotes = Remotes::with_times(
        home.path().to_path_buf(),
        Arc::new(FakeConnector(fake.clone())),
        times(fetch_limit),
    );
    let overview = Overview::new(remotes.clone());
    Setup {
        home,
        fake,
        remotes,
        overview,
    }
}

fn setup(port: u16) -> Setup {
    setup_with(MINI, port, Duration::from_millis(300))
}

fn get(o: &Overview, name: &str) -> Option<Summary> {
    o.summaries().into_iter().find(|s| s.name == name)
}

fn connected(o: &Overview, name: &str) -> bool {
    get(o, name).is_some_and(|s| s.state == LinkState::Connected && !s.projects.is_empty())
}

fn project_names(s: &Summary) -> Vec<String> {
    s.projects.iter().map(|p| p.name.clone()).collect()
}

/// Whether `rx` gets `name` within the wait.
async fn announced(rx: &mut broadcast::Receiver<String>, name: &str) -> bool {
    tokio::time::timeout(WAIT, async {
        loop {
            match rx.recv().await {
                Ok(n) if n == name => return true,
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => return false,
            }
        }
    })
    .await
    .unwrap_or(false)
}

/// A port nothing listens on.
async fn dead_port() -> u16 {
    let (l, port) = listen().await;
    drop(l);
    port
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_watcher_opens_no_link() {
    let remote = board(REMOTE, None).await;
    let s = setup(remote.port);
    let all = s.overview.summaries();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].name, "mini");
    assert_eq!(all[0].state, LinkState::Idle);
    assert!(all[0].projects.is_empty() && all[0].agents.is_empty());
    s.overview.rescan();
    assert_eq!(s.overview.watchers(), 0);
    assert_eq!(s.overview.summaries(), all);
    assert_eq!(s.fake.connects.load(Ordering::SeqCst), 0);
    assert_eq!(s.remotes.open_count(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_watcher_brings_a_computer_up_with_its_projects() {
    let remote = board(REMOTE, None).await;
    let s = setup(remote.port);
    let mut rx = s.overview.changes();
    let _w = s.overview.watch();
    assert_eq!(s.overview.watchers(), 1);
    assert!(until(WAIT, || connected(&s.overview, "mini")).await);
    let m = get(&s.overview, "mini").unwrap();
    assert_eq!(project_names(&m), ["web"]);
    assert!(m.seen.is_some());
    assert_eq!(m.why, None);
    assert!(announced(&mut rx, "mini").await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_change_there_rebuilds_the_summary() {
    let remote = board(REMOTE, None).await;
    let s = setup(remote.port);
    let _w = s.overview.watch();
    assert!(until(WAIT, || connected(&s.overview, "mini")).await);
    assert!(get(&s.overview, "mini").unwrap().agents.is_empty());
    let mut rx = s.overview.changes();
    let id = ticket(&remote.store, "Now working");
    remote
        .store
        .set_status(&id, Status::Working, None, "test")
        .unwrap();
    remote.changes.send(()).unwrap();
    assert!(
        until(WAIT, || get(&s.overview, "mini")
            .is_some_and(|m| m.agents.iter().any(|a| a.ticket == id)))
        .await
    );
    let m = get(&s.overview, "mini").unwrap();
    assert_eq!(m.projects[0].working, 1);
    assert_eq!(m.agents[0].title, "Now working");
    assert!(announced(&mut rx, "mini").await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn links_close_idle_after_the_last_watcher_leaves() {
    let remote = board(REMOTE, None).await;
    let s = setup(remote.port);
    let w = s.overview.watch();
    let w2 = s.overview.watch();
    assert_eq!(s.overview.watchers(), 2);
    assert!(until(WAIT, || connected(&s.overview, "mini")).await);
    assert_eq!(s.remotes.open_count(), 1);
    drop(w);
    // Another watcher still keeps it.
    assert_eq!(
        get(&s.overview, "mini").unwrap().state,
        LinkState::Connected
    );
    drop(w2);
    assert_eq!(s.overview.watchers(), 0);
    assert!(
        until(WAIT, || get(&s.overview, "mini")
            .is_some_and(|m| m.state == LinkState::Idle
                && m.projects.is_empty()
                && m.agents.is_empty()))
        .await
    );
    assert!(
        get(&s.overview, "mini").unwrap().seen.is_some(),
        "seen is kept"
    );
    assert!(until(WAIT, || s.remotes.open_count() == 0).await);
    assert!(s.fake.last_closed());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hung_computer_does_not_delay_another() {
    let remote = board(REMOTE, None).await;
    let hung = hung_server().await;
    let file = format!("[[computers]]\nname = \"slow\"\nssh = \"me@slow\"\n\n{MINI}");
    // `slow` is cut off only at the fetch limit, well after `mini` is up, even under a
    // loaded test run
    let s = setup_with(&file, remote.port, Duration::from_secs(3));
    s.fake.set("slow", hung);
    let _w = s.overview.watch();
    let mut slow_then = None;
    assert!(
        until(WAIT, || {
            let all = s.overview.summaries();
            let mini_up = all.iter().any(|m| {
                m.name == "mini" && m.state == LinkState::Connected && !m.projects.is_empty()
            });
            if mini_up {
                slow_then = all.iter().find(|m| m.name == "slow").map(|m| m.state);
            }
            mini_up
        })
        .await
    );
    assert_eq!(slow_then, Some(LinkState::Connecting));
    let names: Vec<String> = s.overview.summaries().into_iter().map(|m| m.name).collect();
    assert_eq!(names, ["slow", "mini"], "computers.toml order");
    assert!(
        until(WAIT, || get(&s.overview, "slow")
            .is_some_and(|m| m.state == LinkState::Off))
        .await
    );
    let slow = get(&s.overview, "slow").unwrap();
    assert!(slow.projects.is_empty());
    assert_eq!(
        get(&s.overview, "mini").unwrap().state,
        LinkState::Connected
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unreachable_computer_is_off_with_its_reason() {
    let s = setup(dead_port().await);
    s.fake.fail_for("mini", Some("ssh needs a key"));
    let _w = s.overview.watch();
    assert!(
        until(WAIT, || get(&s.overview, "mini")
            .is_some_and(|m| m.state == LinkState::Off))
        .await
    );
    let m = get(&s.overview, "mini").unwrap();
    assert_eq!(m.why.as_deref(), Some("ssh needs a key"));
    assert!(m.projects.is_empty() && m.agents.is_empty());
    assert_eq!(m.seen, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_computer_that_goes_away_shows_no_old_projects() {
    let remote = board(REMOTE, None).await;
    let id = ticket(&remote.store, "Busy");
    remote
        .store
        .set_status(&id, Status::Working, None, "test")
        .unwrap();
    let s = setup(remote.port);
    let _w = s.overview.watch();
    assert!(until(WAIT, || connected(&s.overview, "mini")).await);
    assert_eq!(get(&s.overview, "mini").unwrap().agents.len(), 1);
    s.fake.set("mini", dead_port().await);
    s.remotes.close("mini").await;
    assert!(
        until(WAIT, || get(&s.overview, "mini")
            .is_some_and(|m| m.state == LinkState::Off))
        .await
    );
    let m = get(&s.overview, "mini").unwrap();
    assert!(m.projects.is_empty() && m.agents.is_empty(), "{m:?}");
    assert!(m.seen.is_some(), "seen is kept");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_computer_removed_from_the_file_leaves_the_overview() {
    let remote = board(REMOTE, None).await;
    let s = setup(remote.port);
    let _w = s.overview.watch();
    assert!(until(WAIT, || connected(&s.overview, "mini")).await);
    let mut rx = s.overview.changes();
    std::fs::write(s.home.path().join("computers.toml"), "").unwrap();
    assert!(until(WAIT, || get(&s.overview, "mini").is_none()).await);
    assert!(announced(&mut rx, "mini").await);
    assert!(until(WAIT, || s.remotes.open_count() == 0).await);
    // Added again, it starts from nothing.
    std::fs::write(s.home.path().join("computers.toml"), MINI).unwrap();
    s.overview.rescan();
    assert!(until(WAIT, || connected(&s.overview, "mini")).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_older_remote_is_still_summarised() {
    let (port, _) = old_remote(REMOTE).await;
    let s = setup(port);
    let _w = s.overview.watch();
    assert!(until(WAIT, || connected(&s.overview, "mini")).await);
    let m = get(&s.overview, "mini").unwrap();
    assert_eq!(project_names(&m), ["web"]);
    assert_eq!(m.projects[0].working, 1);
    assert_eq!(m.agents.len(), 1);
    assert_eq!(m.agents[0].ticket, "web/T-0001");
    assert!(!m.agents[0].has_session);
    assert_eq!(m.cost_today_usd, None);
    assert_eq!(m.why, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_summary_reads_only_todays_routes() {
    let (port, seen) = old_remote(REMOTE).await;
    let s = setup(port);
    let _w = s.overview.watch();
    assert!(until(WAIT, || connected(&s.overview, "mini")).await);
    // Its stream sends one change at once: a rebuild reads the tickets again.
    assert!(
        until(WAIT, || seen
            .lock()
            .unwrap()
            .iter()
            .filter(|p| *p == "/api/tickets")
            .count()
            >= 2)
        .await
    );
    let today = [
        "/api/projects",
        "/api/tickets",
        "/api/runner",
        "/api/cost/today",
        "/api/events",
    ];
    for p in seen.lock().unwrap().iter() {
        assert!(today.contains(&p.as_str()), "{p}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_summary_or_error_holds_the_remote_token() {
    let remote = board(REMOTE, None).await;
    let s = setup(remote.port);
    let _w = s.overview.watch();
    assert!(until(WAIT, || connected(&s.overview, "mini")).await);
    let text = serde_json::to_string(&s.overview.summaries()).unwrap();
    assert!(!text.contains(REMOTE), "{text}");
    // Off, through a refused token and a lost link.
    *s.fake.token.lock().unwrap() = "wrong".into();
    *s.fake.renewed.lock().unwrap() = "still-wrong".into();
    s.remotes.close("mini").await;
    assert!(
        until(WAIT, || get(&s.overview, "mini")
            .is_some_and(|m| m.state == LinkState::Off))
        .await
    );
    let text = serde_json::to_string(&s.overview.summaries()).unwrap();
    assert!(!text.contains(REMOTE), "{text}");
    assert!(!text.contains("wrong"), "{text}");
    // the error of a request with the refused token does not hold it either
    let e = s
        .remotes
        .fetch_json("mini", "tickets", Duration::from_secs(2))
        .await
        .expect_err("the token is refused");
    assert!(!e.contains(REMOTE) && !e.contains("wrong"), "{e}");
}

// ---- the routes of this Mac's server ----

use common::remote::{Board, LOCAL};
use futures_util::StreamExt;
use serde_json::{Value, json};

/// This Mac's server over `file`'s computers (`None`: no computers at all).
struct Local {
    board: Board,
    fake: Option<Arc<Fake>>,
    remotes: Option<Remotes>,
    _home: tempfile::TempDir,
    http: reqwest::Client,
}

async fn local(file: Option<&str>, port: u16, fetch_limit: Duration) -> Local {
    local_with(file, port, times(fetch_limit)).await
}

async fn local_with(file: Option<&str>, port: u16, t: Times) -> Local {
    let home = tempfile::tempdir().unwrap();
    let (remotes, fake) = match file {
        Some(file) => {
            std::fs::write(home.path().join("computers.toml"), file).unwrap();
            let fake = Fake::new(port);
            let r = Remotes::with_times(
                home.path().to_path_buf(),
                Arc::new(FakeConnector(fake.clone())),
                t,
            );
            (Some(r), Some(fake))
        }
        None => (None, None),
    };
    let remotes_kept = remotes.clone();
    let board = board(LOCAL, remotes).await;
    Local {
        board,
        fake,
        remotes: remotes_kept,
        _home: home,
        http: reqwest::Client::new(),
    }
}

impl Local {
    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.board.port)
    }

    async fn get(&self, path: &str) -> (u16, Value) {
        let r = self
            .http
            .get(self.url(path))
            .bearer_auth(LOCAL)
            .send()
            .await
            .unwrap();
        (r.status().as_u16(), r.json().await.unwrap_or(Value::Null))
    }

    async fn stream(&self) -> Events {
        let r = self
            .http
            .get(self.url("/api/overview/events"))
            .bearer_auth(LOCAL)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200);
        Events {
            body: Box::pin(r.bytes_stream()),
            parser: millhouse::tui::client::SseParser::default(),
            seen: vec![],
        }
    }
}

struct Events {
    body: std::pin::Pin<
        Box<dyn futures_util::Stream<Item = reqwest::Result<axum::body::Bytes>> + Send>,
    >,
    parser: millhouse::tui::client::SseParser,
    seen: Vec<String>,
}

impl Events {
    /// Whether a `computer` event for `name` arrives within the wait.
    async fn until(&mut self, name: &str) -> bool {
        let want = json!({ "computer": name }).to_string();
        tokio::time::timeout(WAIT, async {
            loop {
                if self.seen.contains(&want) {
                    self.seen.retain(|d| d != &want);
                    return true;
                }
                let Some(Ok(b)) = self.body.next().await else {
                    return false;
                };
                for e in self.parser.push(&b).unwrap() {
                    if e.event.as_deref() == Some("computer") {
                        self.seen.push(e.data);
                    }
                }
            }
        })
        .await
        .unwrap_or(false)
    }
}

fn names(v: &Value) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap().to_string())
        .collect()
}

const BA: &str =
    "[[computers]]\nname = \"b\"\nssh = \"me@b\"\n\n[[computers]]\nname = \"a\"\nssh = \"me@a\"\n";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn overview_lists_this_mac_first_then_the_file_order() {
    let l = local(Some(BA), 1, Duration::from_millis(300)).await;
    let (s, v) = l.get("/api/overview").await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(names(&v), [millhouse::computers::this_computer(), "b", "a"]);
    assert_eq!(v[0]["state"], "local");
    assert_eq!(v[0]["projects"][0]["name"], "web");
    assert!(v[0]["seen"].is_string());
    assert_eq!(v[1]["state"], "idle");
    // Listing opens no link.
    assert_eq!(l.fake.as_ref().unwrap().connects.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn overview_routes_need_the_token_and_our_origin() {
    let l = local(Some(MINI), 1, Duration::from_millis(300)).await;
    for path in ["/api/overview", "/api/overview/events"] {
        let r = l.http.get(l.url(path)).send().await.unwrap();
        assert_eq!(r.status(), 401, "{path}");
        let r = l
            .http
            .get(l.url(path))
            .bearer_auth(LOCAL)
            .header("origin", "http://evil.example")
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 403, "{path} origin");
        let r = l
            .http
            .get(l.url(path))
            .bearer_auth(LOCAL)
            .header("host", "evil.example")
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 403, "{path} host");
        let r = l
            .http
            .get(l.url(path))
            .bearer_auth(LOCAL)
            .header("origin", format!("http://127.0.0.1:{}", l.board.port))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200, "{path} ours");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_overview_stream_starts_the_links_and_names_changes() {
    let remote = board(REMOTE, None).await;
    let l = local(Some(MINI), remote.port, Duration::from_millis(300)).await;
    let fake = l.fake.clone().unwrap();
    assert_eq!(fake.connects.load(Ordering::SeqCst), 0);
    let mut ev = l.stream().await;
    assert!(ev.until("mini").await);
    assert!(fake.connects.load(Ordering::SeqCst) > 0);
    ticket(&l.board.store, "Here");
    let _ = l.board.changes.send(());
    assert!(ev.until(millhouse::computers::this_computer()).await);
    let (_, v) = l.get("/api/overview").await;
    assert_eq!(v[1]["state"], "connected", "{v}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn overview_answers_at_once_while_a_computer_hangs() {
    let slow = "[[computers]]\nname = \"slow\"\nssh = \"me@slow\"\n";
    let l = local(Some(slow), hung_server().await, Duration::from_secs(30)).await;
    let _ev = l.stream().await;
    let (s, v) = tokio::time::timeout(Duration::from_secs(1), l.get("/api/overview"))
        .await
        .expect("the overview waited for a hung computer");
    assert_eq!(s, 200);
    assert_eq!(names(&v), [millhouse::computers::this_computer(), "slow"]);
    assert!(
        ["connecting", "idle"].contains(&v[1]["state"].as_str().unwrap()),
        "{v}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deleting_a_watched_computer_tells_the_watchers() {
    let remote = board(REMOTE, None).await;
    // The file is read again only every 30 s: the delete's own rescan is the only way the
    // watchers hear of it in time.
    let t = Times {
        rescan_every: Duration::from_secs(30),
        ..times(Duration::from_millis(300))
    };
    let l = local_with(Some(MINI), remote.port, t).await;
    let mut ev = l.stream().await;
    assert!(ev.until("mini").await);
    let end = std::time::Instant::now() + WAIT;
    while get_state(&l).await != "connected" {
        assert!(std::time::Instant::now() < end, "never connected");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let scans = l.remotes.as_ref().unwrap().scans();
    let r = l
        .http
        .delete(l.url("/api/computers/mini"))
        .bearer_auth(LOCAL)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert!(ev.until("mini").await, "no event after the delete");
    // Closing the link alone makes the follower announce "mini", so the event does not
    // prove the rescan. The rescan drops the summary: with `computers.toml` unreadable the
    // overview falls back on the summaries it holds, and `mini` must not be among them.
    let remotes = l.remotes.clone().unwrap();
    assert!(
        until(WAIT, || remotes.scans() > scans).await,
        "the supervisor never rescanned"
    );
    std::fs::write(l._home.path().join("computers.toml"), "not [valid").unwrap();
    let (_, v) = l.get("/api/overview").await;
    assert_eq!(
        names(&v),
        [millhouse::computers::this_computer()],
        "the removed computer's summary stayed"
    );
    std::fs::write(l._home.path().join("computers.toml"), "").unwrap();
    let (_, v) = l.get("/api/overview").await;
    assert_eq!(names(&v), [millhouse::computers::this_computer()]);
}

async fn get_state(l: &Local) -> String {
    let (_, v) = l.get("/api/overview").await;
    v[1]["state"].as_str().unwrap_or("").to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_remotes_the_overview_is_this_mac_only() {
    let l = local(None, 1, Duration::from_millis(300)).await;
    let (s, v) = l.get("/api/overview").await;
    assert_eq!(s, 200);
    assert_eq!(names(&v), [millhouse::computers::this_computer()]);
    let mut ev = l.stream().await;
    let _ = l.board.changes.send(());
    assert!(ev.until(millhouse::computers::this_computer()).await);
}
