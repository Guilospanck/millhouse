//! The TUI's API client and resuming streams, against a real server on a real port.
//! The server runs in its own runtime so that dropping it cuts every connection, like a
//! killed process.

mod common;
use common::free_port;
use millhouse::http::{guard_host, router_with_status};
use millhouse::live::Event as LiveEvent;
use millhouse::runner::AnswerError;
use millhouse::runner_state::{RunnerStatus, StepProgress};
use millhouse::store::{NewTicket, Store, TicketPatch};
use millhouse::ticket::Status;
use millhouse::tui::client::{Api, Backoff, Msg, spawn_events_with, spawn_live_with};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{broadcast, mpsc};

const TOKEN: &str = "test-token-0123456789abcdef";
const WAIT: Duration = Duration::from_secs(20);

struct Server {
    port: u16,
    rt: Option<tokio::runtime::Runtime>,
    store: Store,
    changes: broadcast::Sender<()>,
    status: RunnerStatus,
    history: Arc<Mutex<Vec<LiveEvent>>>,
    live_tx: broadcast::Sender<LiveEvent>,
    _dir: tempfile::TempDir,
}

impl Server {
    fn new() -> Server {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(
            dir.path().join("tickets"),
            dir.path().join("ticket-numbers.toml"),
            1 << 20,
        )
        .unwrap();
        let (changes, _) = broadcast::channel(16);
        let (live_tx, _) = broadcast::channel(64);
        let history: Arc<Mutex<Vec<LiveEvent>>> = Arc::default();
        let status = RunnerStatus::default();
        status.set_running();
        let (h, tx) = (history.clone(), live_tx.clone());
        status.set_live(Some(Arc::new(move |_job| {
            // Past and receiver taken under one lock: nothing is missed or doubled.
            let past = h.lock().unwrap();
            millhouse::follow::Subscription {
                past: past.clone(),
                rx: tx.subscribe(),
            }
        })));
        let mut s = Server {
            port: 0,
            rt: None,
            store,
            changes,
            status,
            history,
            live_tx,
            _dir: dir,
        };
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        s.port = l.local_addr().unwrap().port();
        drop(l);
        s.start();
        s
    }

    fn start(&mut self) {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let web = self._dir.path().join("web");
        std::fs::create_dir_all(&web).unwrap();
        let app = guard_host(
            router_with_status(
                self.store.clone(),
                TOKEN.to_string(),
                web,
                self.changes.clone(),
                millhouse::mcp::HostPaths::default(),
                self.status.clone(),
            ),
            self.port,
        );
        let port = self.port;
        // Bound before returning, so a client can connect at once. Bounded retries:
        // the port may need a moment after the last server.
        let std_listener = (0..100)
            .find_map(|_| {
                std::net::TcpListener::bind(("127.0.0.1", port))
                    .ok()
                    .or_else(|| {
                        std::thread::sleep(Duration::from_millis(50));
                        None
                    })
            })
            .unwrap_or_else(|| panic!("cannot bind port {port}"));
        std_listener.set_nonblocking(true).unwrap();
        let listener = {
            let _enter = rt.enter();
            tokio::net::TcpListener::from_std(std_listener).unwrap()
        };
        rt.spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        self.rt = Some(rt);
    }

    fn stop(&mut self) {
        if let Some(rt) = self.rt.take() {
            rt.shutdown_background();
        }
    }

    fn api(&self) -> Api {
        Api::new(self.port, TOKEN.to_string())
    }

    fn ticket(&self) -> String {
        self.store
            .create(
                NewTicket {
                    title: "Fix login".into(),
                    project: "web".into(),
                    tags: vec![],
                    description: "It breaks.\n".into(),
                    priority: None,
                },
                "test",
            )
            .unwrap()
            .id
    }

    /// Add a live event to the history and tell the connected clients.
    fn emit(&self, e: LiveEvent) {
        let mut h = self.history.lock().unwrap();
        h.push(e.clone());
        let _ = self.live_tx.send(e);
    }

    fn run_step(&self, id: &str) {
        self.store
            .set_status(id, Status::Working, None, "test")
            .unwrap();
        self.status.set_step(
            id,
            StepProgress {
                step: "agent".into(),
                index: 1,
                total: 1,
                attempt: 1,
                job: Some("job-1".into()),
                claude: true,
                ..StepProgress::default()
            },
        );
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
    }
}

fn text(seq: u64) -> LiveEvent {
    LiveEvent::Text {
        seq,
        parent: None,
        text: format!("line {seq}"),
    }
}

fn fast() -> Backoff {
    Backoff::new(vec![Duration::from_millis(50)])
}

async fn next(rx: &mut mpsc::Receiver<Msg>) -> Msg {
    tokio::time::timeout(WAIT, rx.recv())
        .await
        .expect("no message in time")
        .expect("channel closed")
}

/// Messages until one satisfies `pick`, within the time limit.
async fn until<T>(rx: &mut mpsc::Receiver<Msg>, mut pick: impl FnMut(Msg) -> Option<T>) -> T {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        let m = tokio::time::timeout(left, rx.recv())
            .await
            .expect("expected message did not come")
            .expect("channel closed");
        if let Some(v) = pick(m) {
            return v;
        }
    }
}

#[tokio::test]
async fn api_lists_tickets_with_token() {
    let s = Server::new();
    let id = s.ticket();
    let api = s.api();
    let list = api.tickets().await.unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, id);

    // A wrong token is refused, and the message never holds either token.
    let bad = Api::new(s.port, "wrong-token-value".into());
    let e = bad.tickets().await.unwrap_err();
    assert_eq!(e.status, Some(401));
    assert!(!e.message.contains("wrong-token-value"), "{}", e.message);
    assert!(!e.message.contains(TOKEN), "{}", e.message);
    assert!(!format!("{bad:?}").contains("wrong-token-value"));
}

#[tokio::test]
async fn api_reads_the_recent_mcp_calls_with_the_token() {
    let s = Server::new();
    assert_eq!(
        s.api().mcp_calls().await.unwrap(),
        Vec::<serde_json::Value>::new()
    );
    let bad = Api::new(s.port, "wrong-token-value".into());
    assert_eq!(bad.mcp_calls().await.unwrap_err().status, Some(401));
}

#[tokio::test]
async fn api_error_carries_server_message() {
    let s = Server::new();
    let id = s.ticket();
    s.status.set_answerer(Some(Arc::new(|_, _| {
        Box::pin(async { Err(AnswerError::NotWaiting) })
    })));
    let e = s.api().answer(&id, "yes").await.unwrap_err();
    assert_eq!(e.status, Some(409));
    assert_eq!(e.message, AnswerError::NotWaiting.to_string());
}

#[tokio::test]
async fn api_transport_error_has_no_status_and_no_secret() {
    let mut s = Server::new();
    let api = s.api();
    s.stop();
    let e = api.tickets().await.unwrap_err();
    assert_eq!(e.status, None);
    assert!(!e.message.contains(TOKEN), "{}", e.message);
    assert!(!e.message.contains("127.0.0.1"), "{}", e.message);
}

#[tokio::test]
async fn api_writes_round_trip() {
    let s = Server::new();
    let api = s.api();
    let t = api
        .create(&NewTicket {
            title: "New".into(),
            project: "web".into(),
            tags: vec!["a".into()],
            description: "d".into(),
            priority: None,
        })
        .await
        .unwrap();
    let t = api
        .patch(
            &t.id,
            &TicketPatch {
                title: Some("Renamed".into()),
                ..TicketPatch::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(t.title.as_deref(), Some("Renamed"));
    assert_eq!(t.tags, vec!["a".to_string()]);
    let t = api.set_status(&t.id, Status::InReview).await.unwrap();
    assert_eq!(t.status, Status::InReview);
    let e = api.answer("../x", "no").await.unwrap_err();
    assert_eq!(e.status, None, "a bad id is refused before any request");
    assert!(api.runner().await.unwrap().is_object());
}

#[tokio::test]
async fn events_stream_sends_changed_on_create() {
    let s = Server::new();
    let (tx, mut rx) = mpsc::channel(32);
    let h = spawn_events_with(s.api(), tx, fast());
    // The stream may not be connected yet: change until it is seen, within the limit.
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        s.ticket();
        // The file watcher tells the change feed in the real server.
        let _ = s.changes.send(());
        if let Ok(Some(Msg::Changed)) =
            tokio::time::timeout(Duration::from_millis(200), rx.recv()).await
        {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "no Changed");
    }
    h.abort();
}

#[tokio::test]
async fn live_stream_resumes_without_repeats() {
    let mut s = Server::new();
    let id = s.ticket();
    s.run_step(&id);
    s.emit(text(1));
    s.emit(text(2));
    s.emit(text(3));

    let (tx, mut rx) = mpsc::channel(64);
    let h = spawn_live_with(s.api(), id.clone(), tx, fast());
    let mut seen: Vec<u64> = Vec::new();
    while seen.len() < 3 {
        if let Msg::Live {
            event: LiveEvent::Text { seq, .. },
            job,
            ..
        } = next(&mut rx).await
        {
            assert_eq!(job.as_deref(), Some("job-1"));
            seen.push(seq);
        }
    }
    assert_eq!(seen, vec![1, 2, 3]);

    // The connection drops mid-run; more events happen while it is down.
    s.stop();
    s.emit(text(4));
    s.emit(text(5));
    until(&mut rx, |m| {
        matches!(m, Msg::StreamDown { .. }).then_some(())
    })
    .await;
    s.start();
    until(&mut rx, |m| matches!(m, Msg::StreamUp { .. }).then_some(())).await;

    let mut after: Vec<u64> = Vec::new();
    while after.len() < 2 {
        match next(&mut rx).await {
            Msg::Live {
                event: LiveEvent::Text { seq, .. },
                ..
            } => after.push(seq),
            Msg::Live {
                event: LiveEvent::Step { .. },
                ..
            } => panic!("a resume must not repeat the step event"),
            _ => {}
        }
    }
    assert_eq!(after, vec![4, 5]);
    h.abort();
}

#[tokio::test]
async fn stream_down_then_up_on_server_restart() {
    let mut s = Server::new();
    let (tx, mut rx) = mpsc::channel(32);
    let h = spawn_events_with(s.api(), tx, fast());
    // Wait for the stream to be up: a change reaches us.
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let _ = s.changes.send(());
        if let Ok(Some(Msg::Changed)) =
            tokio::time::timeout(Duration::from_millis(200), rx.recv()).await
        {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline);
    }
    s.stop();
    let what = until(&mut rx, |m| match m {
        Msg::StreamDown { what } => Some(what),
        _ => None,
    })
    .await;
    assert_eq!(what, "events");
    s.start();
    let what = until(&mut rx, |m| match m {
        Msg::StreamUp { what } => Some(what),
        _ => None,
    })
    .await;
    assert_eq!(what, "events");
    h.abort();
}

#[tokio::test]
async fn live_stream_ends_when_the_run_ends() {
    let s = Server::new();
    let id = s.ticket();
    // No run, ticket in backlog: the server ends the stream at once, cleanly.
    let (tx, mut rx) = mpsc::channel(32);
    let h = spawn_live_with(s.api(), id, tx, fast());
    tokio::time::timeout(WAIT, h)
        .await
        .expect("the task should end")
        .unwrap();
    while rx.try_recv().is_ok() {}
}

/// A one-shot server that answers the first request with `reply` (or never, when `None`).
fn stub_server(reply: Option<&'static str>) -> u16 {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        let Ok((mut c, _)) = l.accept() else { return };
        let mut buf = [0u8; 4096];
        let _ = c.read(&mut buf);
        match reply {
            Some(body) => {
                let _ = write!(
                    c,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
            // Hold the connection open, silent, until the test process ends.
            None => std::thread::sleep(Duration::from_secs(60)),
        }
    });
    port
}

#[tokio::test]
async fn tickets_refuses_an_ok_entry_it_cannot_read() {
    let port = stub_server(Some(r#"[{"kind":"ok","ticket":{"id":5}}]"#));
    let e = Api::new(port, TOKEN.into()).tickets().await.unwrap_err();
    assert_eq!(e.status, Some(200));
    assert_eq!(e.message, "the server's reply is not what was expected");
}

#[tokio::test]
async fn tickets_skips_broken_entries() {
    let port = stub_server(Some(r#"[{"kind":"broken","id":"T-1","error":"x"}]"#));
    assert!(
        Api::new(port, TOKEN.into())
            .tickets()
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn a_server_that_never_answers_is_a_down_stream() {
    let port = stub_server(None);
    let mut b = fast();
    b.idle = Duration::from_millis(200);
    let (tx, mut rx) = mpsc::channel(8);
    let h = spawn_events_with(Api::new(port, TOKEN.into()), tx, b);
    until(&mut rx, |m| {
        matches!(m, Msg::StreamDown { .. }).then_some(())
    })
    .await;
    h.abort();
}

#[tokio::test]
async fn stream_tasks_end_when_the_receiver_is_dropped() {
    let s = Server::new();
    let id = s.ticket();
    s.run_step(&id);
    let (tx, mut rx) = mpsc::channel(8);
    let ev = spawn_events_with(s.api(), tx.clone(), fast());
    let live = spawn_live_with(s.api(), id, tx, fast());
    // Both are connected once the live step event has come.
    until(&mut rx, |m| matches!(m, Msg::Live { .. }).then_some(())).await;
    drop(rx);
    for h in [ev, live] {
        tokio::time::timeout(WAIT, h)
            .await
            .expect("the task should end")
            .unwrap();
    }
    // Same while the server is away and the task sleeps between attempts.
    let mut s = s;
    s.stop();
    let (tx, rx) = mpsc::channel(8);
    let h = spawn_events_with(s.api(), tx, Backoff::new(vec![Duration::from_secs(30)]));
    tokio::time::sleep(Duration::from_millis(300)).await;
    drop(rx);
    tokio::time::timeout(WAIT, h)
        .await
        .expect("the task should end")
        .unwrap();
}

// ---- millhouse follow

async fn follow_text(s: &Server, id: &str, agent: Option<usize>, color: bool) -> String {
    let mut out: Vec<u8> = Vec::new();
    let code = tokio::time::timeout(
        WAIT,
        millhouse::tui::follow::follow_with(s.api(), id, agent, &mut out, color),
    )
    .await
    .expect("follow did not end")
    .unwrap();
    assert_eq!(code, std::process::ExitCode::SUCCESS);
    String::from_utf8(out).unwrap()
}

fn end(seq: u64) -> LiveEvent {
    LiveEvent::End {
        seq,
        turns: Some(1),
        cost_usd: None,
        outcome: "success".into(),
        duration_ms: None,
    }
}

#[tokio::test]
async fn follow_prints_events_and_exits_on_end() {
    let s = Server::new();
    let id = s.ticket();
    s.run_step(&id);
    s.emit(text(1));
    s.emit(LiveEvent::Tool {
        seq: 2,
        id: "a".into(),
        parent: None,
        tool: "Bash".into(),
        summary: "ls".into(),
        diff: None,
        todos: None,
        to: None,
        description: None,
    });
    s.emit(end(3));
    let out = follow_text(&s, &id, None, true).await;
    assert!(out.contains("line 1"), "{out}");
    assert!(out.contains("\x1b[1mBash\x1b[0m ls"), "{out}");
    assert!(out.contains("-- end: success"), "{out}");
}

#[tokio::test]
async fn follow_plain_when_not_a_terminal() {
    let s = Server::new();
    let id = s.ticket();
    s.run_step(&id);
    s.emit(text(1));
    s.emit(end(2));
    let out = follow_text(&s, &id, None, false).await;
    assert!(out.contains("line 1") && !out.contains('\x1b'), "{out:?}");
}

#[tokio::test]
async fn follow_exits_when_the_ticket_stops_running() {
    let s = Server::new();
    let id = s.ticket();
    s.run_step(&id);
    s.emit(text(1));
    // No End: the status poll sees the ticket leave working.
    let flip = {
        let store = s.store.clone();
        let id = id.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            store
                .set_status(&id, Status::InReview, None, "test")
                .unwrap();
        })
    };
    let out = follow_text(&s, &id, None, false).await;
    flip.await.unwrap();
    assert!(out.contains("line 1"), "{out}");
}

#[tokio::test]
async fn follow_refuses_a_bad_id() {
    let s = Server::new();
    let mut out = Vec::new();
    let e = millhouse::tui::follow::follow_with(s.api(), "../x", None, &mut out, false)
        .await
        .unwrap_err();
    assert!(e.to_string().starts_with("not a ticket id"));
    assert!(out.is_empty());
}

#[tokio::test]
async fn follow_takes_a_full_name_and_asks_for_the_project_of_a_bare_id() {
    let s = Server::new();
    let id = s.ticket();
    assert!(id.contains("/T-"), "{id}");
    s.run_step(&id);
    s.emit(end(1));
    assert!(follow_text(&s, &id, None, false).await.contains("-- end"));
    let mut out = Vec::new();
    let e = millhouse::tui::follow::follow_with(s.api(), "T-0001", None, &mut out, false)
        .await
        .unwrap_err();
    assert_eq!(e.to_string(), "give the project too: <project>/T-0001");
}

#[tokio::test]
async fn ticket_paths_use_both_parts() {
    let s = Server::new();
    let id = s.ticket();
    let p = TicketPatch {
        title: Some("renamed".into()),
        ..Default::default()
    };
    let t = s.api().patch(&id, &p).await.unwrap();
    assert_eq!(t.id, id);
    let bare = id.rsplit('/').next().unwrap();
    let e = s.api().patch(bare, &p).await.unwrap_err();
    assert!(e.status.is_none(), "no request is sent");
    assert!(
        e.message.starts_with("give the project too"),
        "{}",
        e.message
    );
}

/// A TCP forwarder from a random local port to `target`, like an ssh tunnel.
fn forward(target: u16) -> u16 {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    l.set_nonblocking(true).unwrap();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let l = tokio::net::TcpListener::from_std(l).unwrap();
            loop {
                let Ok((mut a, _)) = l.accept().await else {
                    return;
                };
                tokio::spawn(async move {
                    if let Ok(mut b) = tokio::net::TcpStream::connect(("127.0.0.1", target)).await {
                        let _ = tokio::io::copy_bidirectional(&mut a, &mut b).await;
                    }
                });
            }
        });
    });
    port
}

#[tokio::test]
async fn a_forwarded_port_needs_the_host_override() {
    let s = Server::new();
    let local = forward(s.port);
    let e = Api::new(local, TOKEN.to_string())
        .tickets()
        .await
        .unwrap_err();
    assert_eq!(e.status, Some(403), "{e}");
    let api = Api::new(local, TOKEN.to_string()).with_host_port(s.port);
    assert!(api.tickets().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_new_token_after_401_is_picked_up() {
    use millhouse::tui::run::{Connection, TokenSource, reconnect_after_401};
    let s = Server::new();
    let source: TokenSource = std::sync::Arc::new(|| Box::pin(async { Ok(TOKEN.to_string()) }));
    let old = Connection::new(s.port, "stale".into(), source);
    assert_eq!(old.api.tickets().await.unwrap_err().status, Some(401));
    let fresh = reconnect_after_401(&old).await;
    assert!(fresh.api.tickets().await.unwrap().is_empty());
}

#[tokio::test]
async fn follow_says_why_when_the_ticket_has_no_run() {
    let s = Server::new();
    let id = s.ticket();
    let out = follow_text(&s, &id, None, false).await;
    assert!(
        out.contains(&id) && out.contains("no run to follow"),
        "{out:?}"
    );
}

#[tokio::test]
async fn follow_says_the_run_is_over_at_its_end() {
    let s = Server::new();
    let id = s.ticket();
    s.run_step(&id);
    s.emit(text(1));
    s.emit(end(2));
    let out = follow_text(&s, &id, None, false).await;
    assert!(out.trim_end().ends_with("the run is over"), "{out:?}");
}

// ---- session panes

mod pane {
    use super::*;
    use millhouse::http::router_with_terminals;
    use millhouse::runner::HandBackError;
    use millhouse::terminal::Terminals;
    use millhouse::tui::pane::{Frame, PaneEv, connect};

    /// A server whose terminals run `sh -c cat`-like scripts; shutting down the runtime drops it.
    fn serve(
        script: &'static str,
        port: u16,
        dir: &std::path::Path,
    ) -> (tokio::runtime::Runtime, Store) {
        let store = Store::open(
            dir.join("tickets"),
            dir.join("ticket-numbers.toml"),
            1 << 20,
        )
        .unwrap();
        let web = dir.join("web");
        std::fs::create_dir_all(&web).unwrap();
        let (changes, _) = broadcast::channel(16);
        let status = RunnerStatus::default();
        status.set_running();
        status.set_sessioner(Some(Arc::new(|_id: String, _start: bool| {
            Box::pin(async { Ok::<_, HandBackError>(("sb".to_string(), "T-1".to_string())) })
        })));
        let terminals = Terminals::new(Arc::new(move |_, _| {
            ["sh", "-c", script].map(String::from).to_vec()
        }));
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let app = guard_host(
            router_with_terminals(
                store.clone(),
                TOKEN.to_string(),
                web,
                changes,
                millhouse::mcp::HostPaths::default(),
                status,
                None,
                None,
                None,
                None,
                1,
                Default::default(),
                terminals,
            ),
            port,
        );
        let l = (0..100)
            .find_map(|_| {
                std::net::TcpListener::bind(("127.0.0.1", port))
                    .ok()
                    .or_else(|| {
                        std::thread::sleep(Duration::from_millis(50));
                        None
                    })
            })
            .unwrap_or_else(|| panic!("cannot bind port {port}"));
        l.set_nonblocking(true).unwrap();
        let listener = {
            let _enter = rt.enter();
            tokio::net::TcpListener::from_std(l).unwrap()
        };
        rt.spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (rt, store)
    }

    fn new_ticket(store: &Store) -> String {
        store
            .create(
                NewTicket {
                    title: "Fix login".into(),
                    project: "web".into(),
                    tags: vec![],
                    description: String::new(),
                    priority: None,
                },
                "test",
            )
            .unwrap()
            .id
    }

    /// Output events until one holds `needle`, or panic after `WAIT`.
    async fn until_output(rx: &mut mpsc::Receiver<Msg>, needle: &str) {
        let mut seen = Vec::new();
        let r = tokio::time::timeout(WAIT, async {
            while let Some(m) = rx.recv().await {
                if let Msg::Pane {
                    ev: PaneEv::Output(b),
                    ..
                } = m
                {
                    seen.extend(b);
                    if String::from_utf8_lossy(&seen).contains(needle) {
                        return;
                    }
                }
            }
        })
        .await;
        assert!(
            r.is_ok(),
            "no {needle:?} in {:?}",
            String::from_utf8_lossy(&seen)
        );
    }

    /// The first event that `want` holds for, or panic after `WAIT` or when no connection
    /// is left to send one.
    async fn until_event(rx: &mut mpsc::Receiver<Msg>, want: impl Fn(&PaneEv) -> bool) -> PaneEv {
        let r = tokio::time::timeout(WAIT, async {
            while let Some(m) = rx.recv().await {
                if let Msg::Pane { ev, .. } = m
                    && want(&ev)
                {
                    return ev;
                }
            }
            panic!("every connection ended before the event");
        })
        .await;
        r.expect("the event did not come")
    }

    #[tokio::test]
    async fn pane_connects_through_the_bridge() {
        let port = free_port();
        let dir = tempfile::tempdir().unwrap();
        let (rt, store) = serve("stty raw -echo; cat", port, dir.path());
        let id = new_ticket(&store);
        let (tx, mut rx) = mpsc::channel(64);
        let input = connect(Api::new(port, TOKEN.into()), id, 1, (80, 24), tx);
        until_event(&mut rx, |e| *e == PaneEv::Connected).await;
        input.send(Frame::Bytes(b"x".to_vec())).await.unwrap();
        until_output(&mut rx, "x").await;
        rt.shutdown_background();
    }

    #[tokio::test]
    async fn pane_reconnects_after_the_server_drops_the_socket() {
        let port = free_port();
        let dir = tempfile::tempdir().unwrap();
        let (rt, store) = serve("stty raw -echo; cat", port, dir.path());
        let id = new_ticket(&store);
        let api = Api::new(port, TOKEN.into());
        let (tx, mut rx) = mpsc::channel(64);
        let _input = connect(api.clone(), id.clone(), 1, (80, 24), tx.clone());
        until_event(&mut rx, |e| *e == PaneEv::Connected).await;
        // The server dies: the socket drops.
        rt.shutdown_background();
        until_event(&mut rx, |e| matches!(e, PaneEv::Lost(_))).await;
        // Back, on the same port and store; the owner's loop connects again with a
        // fresh nonce, and once more after a loss: the client may still hold its
        // connection to the dead server, and the request sent on that one fails.
        let (rt2, _) = serve("stty raw -echo; cat", port, dir.path());
        let mut conn = 2;
        let input = loop {
            let input = connect(api.clone(), id.clone(), conn, (80, 24), tx.clone());
            let ev = until_event(&mut rx, |e| {
                matches!(e, PaneEv::Connected | PaneEv::Lost(_))
            })
            .await;
            match ev {
                PaneEv::Connected => break input,
                ev => assert!(conn < 5, "attempt {conn}: {ev:?}"),
            }
            conn += 1;
        };
        input.send(Frame::Bytes(b"again".to_vec())).await.unwrap();
        until_output(&mut rx, "again").await;
        rt2.shutdown_background();
    }
}

/// The client through this Mac's server to another computer: a local board whose
/// `computers.toml` names `mini`, and a remote board behind a fake link.
mod relay {
    use super::*;
    use common::remote::{Board, Fake, FakeConnector, LOCAL, REMOTE, board, hung_server, ticket};
    use millhouse::computers::remotes::Remotes;
    use millhouse::tui::client::spawn_overview_events_with;
    use millhouse::tui::pane::{Frame, PaneEv, connect_with};

    struct Local {
        board: Board,
        _home: tempfile::TempDir,
    }

    async fn local(remote_port: u16) -> Local {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("computers.toml"),
            "[[computers]]\nname = \"mini\"\nssh = \"me@mini\"\n",
        )
        .unwrap();
        let fake = Fake::new(remote_port);
        let remotes = Remotes::with_connector(
            home.path().to_path_buf(),
            Arc::new(FakeConnector(fake)),
            Duration::from_secs(300),
        );
        Local {
            board: board(LOCAL, Some(remotes)).await,
            _home: home,
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn api_for_computer_reaches_the_remote_board_through_the_relay() {
        let remote = board(REMOTE, None).await;
        let id = ticket(&remote.store, "Far away");
        let l = local(remote.port).await;
        let api = Api::new(l.board.port, LOCAL.into());
        let far = api.for_computer("mini").tickets().await.unwrap();
        assert_eq!(far.len(), 1);
        assert_eq!(far[0].id, id);
        assert!(api.tickets().await.unwrap().is_empty());
        assert!(
            api.for_computer(millhouse::computers::this_computer())
                .tickets()
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_relay_session_pane_connects_through_the_relay() {
        let remote = board(REMOTE, None).await;
        let id = ticket(&remote.store, "Far away");
        let l = local(remote.port).await;
        let api = Api::new(l.board.port, LOCAL.into()).for_computer("mini");
        let (tx, mut rx) = mpsc::channel(64);
        let input = connect_with(api, id, 1, (80, 24), true, tx);
        let mut seen = Vec::new();
        let r = tokio::time::timeout(WAIT, async {
            let mut sent = false;
            while let Some(m) = rx.recv().await {
                if let Msg::Pane { ev, .. } = m {
                    match ev {
                        PaneEv::Connected if !sent => {
                            sent = true;
                            input.send(Frame::Bytes(b"hello".to_vec())).await.unwrap();
                        }
                        PaneEv::Output(b) => {
                            seen.extend(b);
                            if String::from_utf8_lossy(&seen).contains("hello") {
                                return;
                            }
                        }
                        PaneEv::Lost(why) => panic!("lost: {why}"),
                        _ => {}
                    }
                }
            }
        })
        .await;
        assert!(r.is_ok(), "no echo in {:?}", String::from_utf8_lossy(&seen));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn overview_events_reach_the_tui_as_computer_changed() {
        let remote = board(REMOTE, None).await;
        let l = local(remote.port).await;
        let api = Api::new(l.board.port, LOCAL.into());
        let (tx, mut rx) = mpsc::channel(64);
        let h = spawn_overview_events_with(api.clone(), tx, fast());
        until(&mut rx, |m| {
            matches!(m, Msg::ComputerChanged { computer: None }).then_some(())
        })
        .await;
        until(&mut rx, |m| match m {
            Msg::ComputerChanged { computer: Some(n) } if n == "mini" => Some(()),
            _ => None,
        })
        .await;
        let list = api.overview().await.unwrap();
        assert_eq!(
            list.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
            [millhouse::computers::this_computer(), "mini"]
        );
        h.abort();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_relay_call_to_a_hung_computer_gives_up_at_its_limit() {
        let l = local(hung_server().await).await;
        let api = Api::new(l.board.port, LOCAL.into())
            .for_computer("mini")
            .with_call_wait(Duration::from_millis(500));
        let started = std::time::Instant::now();
        let r = tokio::time::timeout(Duration::from_secs(2), api.tickets())
            .await
            .expect("the call gave up in time");
        // the call's own limit ended it, not a refusal (a 404 "no computer named" has a status)
        let e = r.expect_err("a hung computer gives no answer");
        assert_eq!(e.status, None, "{e:?}");
        assert_eq!(e.message, "the server did not answer in time");
        assert!(started.elapsed() < Duration::from_secs(2));
    }
}
