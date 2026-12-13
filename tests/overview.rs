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
    let s = setup_with(&file, remote.port, Duration::from_secs(1));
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
}
