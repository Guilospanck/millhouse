//! The server's links to other computers, end to end on real ports with no ssh: the
//! "remote" is a second millhouse router on a local port, reached through a connector
//! that points at it (in place of the ssh tunnel), and a spy server shows exactly what a
//! remote receives. The add check runs a fake `ssh` script given by absolute path.

use axum::Router;
use axum::http::HeaderMap;
use futures_util::{SinkExt, StreamExt};
use millhouse::computers::remotes::{BoxFut, Connector, Link, Remotes};
use millhouse::computers::{self, Computer};
use millhouse::http::{guard_host, router_with_remotes};
use millhouse::runner::HandBackError;
use millhouse::runner_state::RunnerStatus;
use millhouse::store::{NewTicket, Store};
use millhouse::terminal::Terminals;
use serde_json::Value;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::broadcast;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};

const LOCAL: &str = "local-token-0123456789abcdef";
const REMOTE: &str = "remote-token-fedcba9876543210";
const WAIT: Duration = Duration::from_secs(10);

/// A millhouse server on a free port: its store, port and token.
struct Board {
    port: u16,
    store: Store,
    changes: broadcast::Sender<()>,
    _dir: tempfile::TempDir,
}

fn ticket(store: &Store, title: &str) -> String {
    store
        .create(
            NewTicket {
                title: title.into(),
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

async fn listen() -> (tokio::net::TcpListener, u16) {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let p = l.local_addr().unwrap().port();
    (l, p)
}

/// A board server with `token`; `remotes` makes it the local one.
async fn board(token: &str, remotes: Option<Remotes>) -> Board {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(
        dir.path().join("tickets"),
        dir.path().join("ticket-numbers.toml"),
        1 << 20,
    )
    .unwrap();
    let web = dir.path().join("web");
    std::fs::create_dir_all(&web).unwrap();
    std::fs::write(web.join("index.html"), "board").unwrap();
    let (changes, _) = broadcast::channel(16);
    let status = RunnerStatus::default();
    status.set_running();
    status.set_sessioner(Some(Arc::new(|_id: String, _start: bool| {
        Box::pin(async { Ok::<_, HandBackError>(("sb".to_string(), "web-T-0001".to_string())) })
    })));
    let terminals = Terminals::new(Arc::new(|_, _| {
        ["sh", "-c", "stty raw -echo; cat"]
            .map(String::from)
            .to_vec()
    }));
    let (l, port) = listen().await;
    let app = guard_host(
        router_with_remotes(
            store.clone(),
            token.to_string(),
            web,
            changes.clone(),
            millhouse::mcp::HostPaths::default(),
            status,
            None,
            None,
            None,
            None,
            2,
            Default::default(),
            terminals,
            remotes,
        ),
        port,
    );
    tokio::spawn(async move {
        let _ = axum::serve(l, app).await;
    });
    Board {
        port,
        store,
        changes,
        _dir: dir,
    }
}

/// Set when the link it rides with is dropped (the tunnel closed).
struct Closed(Arc<AtomicBool>);

impl Drop for Closed {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// Points every computer at `port`; counts its connects; hands out `token` first and
/// `renewed` when asked again.
struct Fake {
    port: Mutex<u16>,
    token: Mutex<String>,
    renewed: Mutex<String>,
    connects: AtomicUsize,
    closed: Mutex<Vec<Arc<AtomicBool>>>,
    fail: Mutex<Option<String>>,
    /// How many times the token was fetched again.
    renews: AtomicUsize,
}

impl Fake {
    fn new(port: u16) -> Arc<Fake> {
        Arc::new(Fake {
            port: Mutex::new(port),
            token: Mutex::new(REMOTE.into()),
            renewed: Mutex::new(REMOTE.into()),
            connects: AtomicUsize::new(0),
            closed: Mutex::new(vec![]),
            fail: Mutex::new(None),
            renews: AtomicUsize::new(0),
        })
    }

    fn last_closed(&self) -> bool {
        self.closed
            .lock()
            .unwrap()
            .last()
            .is_some_and(|c| c.load(Ordering::SeqCst))
    }
}

struct FakeConnector(Arc<Fake>);

impl Connector for FakeConnector {
    fn connect(&self, _c: &Computer) -> BoxFut<Result<Link, String>> {
        let f = self.0.clone();
        Box::pin(async move {
            f.connects.fetch_add(1, Ordering::SeqCst);
            if let Some(e) = f.fail.lock().unwrap().clone() {
                return Err(e);
            }
            let flag = Arc::new(AtomicBool::new(false));
            f.closed.lock().unwrap().push(flag.clone());
            let port = *f.port.lock().unwrap();
            Ok(Link {
                port,
                host: format!("127.0.0.1:{port}"),
                token: f.token.lock().unwrap().clone(),
                keep: Some(Box::new(Closed(flag))),
            })
        })
    }

    fn token(&self, _c: &Computer) -> BoxFut<Result<String, String>> {
        self.0.renews.fetch_add(1, Ordering::SeqCst);
        let t = self.0.renewed.lock().unwrap().clone();
        Box::pin(async move {
            // ssh takes a moment: concurrent requests overlap here.
            tokio::time::sleep(Duration::from_millis(100)).await;
            Ok(t)
        })
    }
}

/// The local server: `computers.toml` names `mini`; `idle` closes its link.
struct Local {
    board: Board,
    fake: Arc<Fake>,
    remotes: Remotes,
    home: tempfile::TempDir,
    http: reqwest::Client,
}

async fn local(remote_port: u16, idle: Duration) -> Local {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(
        home.path().join("computers.toml"),
        "# mine\n\n[[computers]]\nname = \"mini\"\nssh = \"me@mini\"\n",
    )
    .unwrap();
    let fake = Fake::new(remote_port);
    let remotes = Remotes::with_connector(
        home.path().to_path_buf(),
        Arc::new(FakeConnector(fake.clone())),
        idle,
    );
    let board = board(LOCAL, Some(remotes.clone())).await;
    Local {
        board,
        fake,
        remotes,
        home,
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
        let s = r.status().as_u16();
        (s, r.json().await.unwrap_or(Value::Null))
    }

    async fn send(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let mut r = self
            .http
            .request(method.parse().unwrap(), self.url(path))
            .bearer_auth(LOCAL);
        if let Some(b) = body {
            r = r.json(&b);
        }
        let r = r.send().await.unwrap();
        let s = r.status().as_u16();
        (s, r.json().await.unwrap_or(Value::Null))
    }
}

async fn until(limit: Duration, mut f: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + limit;
    while Instant::now() < end {
        if f() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    f()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_proxied_request_reaches_the_remote_board_with_the_remote_token() {
    let remote = board(REMOTE, None).await;
    let id = ticket(&remote.store, "Remote ticket");
    let l = local(remote.port, Duration::from_secs(300)).await;
    let (s, v) = l.get("/api/computers/mini/proxy/tickets").await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v[0]["ticket"]["id"], id, "{v}");
    assert_eq!(v[0]["ticket"]["title"], "Remote ticket");
    // The local board is still the local one.
    let (s, v) = l.get("/api/tickets").await;
    assert_eq!((s, v.as_array().unwrap().len()), (200, 0));
    // One ticket's routes with a body: a comment goes there.
    let (s, v) = l
        .send(
            "POST",
            &format!("/api/computers/mini/proxy/tickets/{id}/comments"),
            Some(serde_json::json!({"text": "from far"})),
        )
        .await;
    assert_eq!(s, 200, "{v}");
    let t = remote.store.get(&id).unwrap();
    assert!(format!("{t:?}").contains("from far"));
    assert_eq!(
        l.fake.connects.load(Ordering::SeqCst),
        1,
        "the link is reused"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_local_token_is_needed_and_the_remote_one_is_not_enough() {
    let remote = board(REMOTE, None).await;
    let l = local(remote.port, Duration::from_secs(300)).await;
    for bearer in [None, Some(REMOTE), Some("nope")] {
        let mut r = l.http.get(l.url("/api/computers/mini/proxy/tickets"));
        if let Some(b) = bearer {
            r = r.bearer_auth(b);
        }
        assert_eq!(r.send().await.unwrap().status(), 401, "{bearer:?}");
    }
    assert_eq!(l.fake.connects.load(Ordering::SeqCst), 0);
    // add and remove need it too
    let r = l.http.post(l.url("/api/computers")).send().await.unwrap();
    assert_eq!(r.status(), 401);
    let r = l
        .http
        .delete(l.url("/api/computers/mini"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn paths_and_names_that_are_not_allowed_never_connect() {
    let remote = board(REMOTE, None).await;
    let l = local(remote.port, Duration::from_secs(300)).await;
    for path in [
        "/api/computers/nope/proxy/tickets",
        "/api/computers/this%20Mac/proxy/tickets",
        "/api/computers/mini/proxy/shutdown",
        "/api/computers/mini/proxy/mcp",
        "/api/computers/mini/proxy/tickets/a%2F..%2F..%2Fshutdown/T-1",
        "/api/computers/mini/proxy/tickets/%2e%2e/T-1",
        "/api/computers/mini/proxy/computers/mini/proxy/tickets",
        "/api/computers/mini%2Fproxy%2Ftickets/proxy/tickets",
        "/api/computers/mini/proxy/",
    ] {
        let (s, v) = l.get(path).await;
        assert_eq!(s, 404, "{path}: {v}");
        assert!(v["error"].is_string(), "{path}: {v}");
    }
    // a method the route does not take
    let (s, _) = l
        .send("DELETE", "/api/computers/mini/proxy/tickets", None)
        .await;
    assert_eq!(s, 404);
    assert_eq!(l.fake.connects.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn origin_and_host_checks_hold_for_the_new_routes() {
    let remote = board(REMOTE, None).await;
    let l = local(remote.port, Duration::from_secs(300)).await;
    let ours = format!("http://127.0.0.1:{}", l.board.port);
    for (method, path) in [
        ("GET", "/api/computers/mini/proxy/tickets"),
        ("POST", "/api/computers"),
        ("DELETE", "/api/computers/mini"),
    ] {
        let r = l
            .http
            .request(method.parse().unwrap(), l.url(path))
            .bearer_auth(LOCAL)
            .header("origin", "http://evil.example")
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 403, "{method} {path}");
        let r = l
            .http
            .request(method.parse().unwrap(), l.url(path))
            .bearer_auth(LOCAL)
            .header("host", "evil.example")
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 403, "{method} {path} host");
    }
    let r = l
        .http
        .get(l.url("/api/computers/mini/proxy/tickets"))
        .bearer_auth(LOCAL)
        .header("origin", &ours)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert!(l.home.path().join("computers.toml").exists());
}

/// A server that answers every request with what it saw.
async fn spy() -> (u16, Arc<Mutex<Vec<(String, HeaderMap)>>>) {
    spy_with(200).await
}

/// [`spy`] answering `status`.
async fn spy_with(status: u16) -> (u16, Arc<Mutex<Vec<(String, HeaderMap)>>>) {
    let seen: Arc<Mutex<Vec<(String, HeaderMap)>>> = Arc::default();
    let s2 = seen.clone();
    let app = Router::new().fallback(move |req: axum::extract::Request| {
        let s2 = s2.clone();
        async move {
            s2.lock()
                .unwrap()
                .push((req.uri().to_string(), req.headers().clone()));
            axum::response::Response::builder()
                .status(status)
                .header("content-type", "application/json")
                .header("content-security-policy", "default-src *")
                .header("x-content-type-options", "whatever")
                .header("content-disposition", "inline; filename=x.html")
                .header("set-cookie", "a=b")
                .header("x-evil", "1")
                .header("access-control-allow-origin", "*")
                .body(axum::body::Body::from("[]"))
                .unwrap()
        }
    });
    let (l, port) = listen().await;
    tokio::spawn(async move {
        let _ = axum::serve(l, app).await;
    });
    (port, seen)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_a_few_headers_pass_either_way() {
    let (port, seen) = spy().await;
    let l = local(port, Duration::from_secs(300)).await;
    let r = l
        .http
        .get(l.url("/api/computers/mini/proxy/tickets/b%20o/T-0001/attachments/a%3Fb?x=1&y=%2F"))
        .bearer_auth(LOCAL)
        .header("cookie", "session=1")
        .header("proxy-authorization", "Basic x")
        .header("x-forwarded-for", "1.2.3.4")
        .header("forwarded", "for=1.2.3.4")
        .header("te", "trailers")
        .header("accept", "application/json")
        .header("last-event-id", "7")
        .header("origin", format!("http://127.0.0.1:{}", l.board.port))
        .header("referer", "http://127.0.0.1/")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let h = r.headers();
    assert_eq!(h["content-type"], "application/json");
    // Ours, whatever the remote said: never sniffed, never a page; an attachment downloads.
    assert_eq!(h["x-content-type-options"], "nosniff");
    assert_eq!(h["content-security-policy"], "sandbox; default-src 'none'");
    assert_eq!(h["content-disposition"], "attachment");
    for gone in ["set-cookie", "x-evil", "access-control-allow-origin"] {
        assert!(!h.contains_key(gone), "{gone} came back");
    }
    let seen = seen.lock().unwrap();
    let (uri, h) = &seen[0];
    assert_eq!(uri, "/api/tickets/b%20o/T-0001/attachments/a%3Fb?x=1&y=%2F");
    assert_eq!(h["authorization"], format!("Bearer {REMOTE}"));
    assert_eq!(h["host"], format!("127.0.0.1:{port}"));
    assert_eq!(h["accept"], "application/json");
    assert_eq!(h["last-event-id"], "7");
    for gone in [
        "cookie",
        "proxy-authorization",
        "x-forwarded-for",
        "forwarded",
        "origin",
        "referer",
        "te",
    ] {
        assert!(!h.contains_key(gone), "{gone} reached the remote");
    }
    assert_eq!(h.get_all("authorization").iter().count(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_renewed_remote_token_is_fetched_again_and_never_shown() {
    let remote = board(REMOTE, None).await;
    ticket(&remote.store, "x");
    let l = local(remote.port, Duration::from_secs(300)).await;
    *l.fake.token.lock().unwrap() = "old-token".into();
    // A request without a body is sent again with the new token.
    let (s, v) = l.get("/api/computers/mini/proxy/tickets").await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v.as_array().unwrap().len(), 1);
    // A refused token is never a 401 to the page (that would mean its own token).
    *l.fake.renewed.lock().unwrap() = "still-wrong".into();
    l.remotes.close("mini").await;
    *l.fake.token.lock().unwrap() = "old-token".into();
    let (s, v) = l.get("/api/computers/mini/proxy/tickets").await;
    assert_eq!(s, 502, "{v}");
    let text = v["error"].as_str().unwrap();
    assert!(text.contains("refused its token"), "{text}");
    assert!(!text.contains("token-"), "{text}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unreachable_computer_is_a_plain_502_and_is_listed_so() {
    let l = local(1, Duration::from_secs(300)).await;
    *l.fake.fail.lock().unwrap() = Some("ssh needs a key".into());
    let (s, v) = l.get("/api/computers/mini/proxy/tickets").await;
    assert_eq!(s, 502);
    assert_eq!(v["error"], "mini: ssh needs a key");
    // Within a short while the same answer comes without a new try.
    let (s, _) = l.get("/api/computers/mini/proxy/runner").await;
    assert_eq!(s, 502);
    assert_eq!(l.fake.connects.load(Ordering::SeqCst), 1);
    let (s, v) = l.get("/api/computers").await;
    assert_eq!(s, 200);
    assert_eq!(v[0]["name"], "this Mac");
    assert_eq!(v[0]["local"], true);
    assert_eq!(v[1]["name"], "mini");
    assert_eq!(v[1]["local"], false);
    assert_eq!(v[1]["ssh"], "me@mini");
    assert_eq!(v[1]["state"], "error");
    assert_eq!(v[1]["error"], "mini: ssh needs a key");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_that_is_not_answering_is_named() {
    // a port nothing listens on: the link opens (the fake's) but no server answers
    let (l0, dead) = listen().await;
    drop(l0);
    let l = local(dead, Duration::from_secs(300)).await;
    let (s, v) = l.get("/api/computers/mini/proxy/tickets").await;
    assert_eq!(s, 502, "{v}");
    assert!(v["error"].as_str().unwrap().starts_with("mini: "), "{v}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_event_stream_comes_through_and_keeps_the_link_open() {
    let remote = board(REMOTE, None).await;
    let l = local(remote.port, Duration::from_millis(300)).await;
    let r = l
        .http
        .get(l.url("/api/computers/mini/proxy/events"))
        .bearer_auth(LOCAL)
        .header("accept", "text/event-stream")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["content-type"], "text/event-stream");
    let mut body = r.bytes_stream();
    // past the idle time, the stream keeps the link
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert!(!l.fake.last_closed(), "an open stream's link was closed");
    remote.changes.send(()).unwrap();
    let got = tokio::time::timeout(WAIT, async {
        let mut text = String::new();
        while let Some(Ok(c)) = body.next().await {
            text.push_str(&String::from_utf8_lossy(&c));
            if text.contains("event: changed") {
                return text;
            }
        }
        text
    })
    .await
    .unwrap();
    assert!(got.contains("event: changed"), "{got}");
    drop(body);
    assert!(
        until(Duration::from_secs(5), || l.fake.last_closed()).await,
        "the idle link stayed open"
    );
    assert_eq!(l.remotes.open_count(), 0);
}

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn ws(port: u16, path: &str, origin: Option<&str>) -> Result<Ws, WsError> {
    let mut req = format!("ws://127.0.0.1:{port}{path}")
        .into_client_request()
        .unwrap();
    if let Some(o) = origin {
        req.headers_mut().insert("origin", o.parse().unwrap());
    }
    tokio::time::timeout(WAIT, tokio_tungstenite::connect_async(req))
        .await
        .expect("connect timed out")
        .map(|(ws, _)| ws)
}

fn status_of(e: WsError) -> u16 {
    match e {
        WsError::Http(r) => r.status().as_u16(),
        e => panic!("expected an HTTP refusal, got {e}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_terminal_websocket_goes_through_with_our_origin_only() {
    let remote = board(REMOTE, None).await;
    let id = ticket(&remote.store, "t");
    let l = local(remote.port, Duration::from_secs(300)).await;
    let (s, v) = l
        .send(
            "POST",
            &format!("/api/computers/mini/proxy/tickets/{id}/terminal"),
            Some(serde_json::json!({"cols": 80, "rows": 24})),
        )
        .await;
    assert_eq!(s, 200, "{v}");
    let path = v["path"].as_str().unwrap();
    let nonce = path.strip_prefix("/ws/terminal/").unwrap();
    let ours = format!("http://127.0.0.1:{}", l.board.port);
    let e = ws(
        l.board.port,
        &format!("/ws/computers/mini/terminal/{nonce}"),
        Some("http://evil.example"),
    )
    .await
    .err()
    .unwrap();
    assert_eq!(status_of(e), 403);
    let e = ws(
        l.board.port,
        "/ws/computers/mini/terminal/not-a-nonce",
        Some(&ours),
    )
    .await
    .err()
    .unwrap();
    assert_eq!(status_of(e), 404);
    let e = ws(
        l.board.port,
        &format!("/ws/computers/nope/terminal/{nonce}"),
        None,
    )
    .await
    .err()
    .unwrap();
    assert_eq!(status_of(e), 404);
    let mut sock = ws(
        l.board.port,
        &format!("/ws/computers/mini/terminal/{nonce}"),
        Some(&ours),
    )
    .await
    .unwrap();
    sock.send(Message::binary(b"over-the-link".to_vec()))
        .await
        .unwrap();
    let got = tokio::time::timeout(WAIT, async {
        let mut text = String::new();
        while let Some(Ok(m)) = sock.next().await {
            if let Message::Binary(b) = m {
                text.push_str(&String::from_utf8_lossy(&b));
                if text.contains("over-the-link") {
                    return text;
                }
            }
        }
        text
    })
    .await
    .unwrap();
    assert!(got.contains("over-the-link"), "{got}");
    // The nonce was spent on the remote: a second use is refused there.
    let e = ws(
        l.board.port,
        &format!("/ws/computers/mini/terminal/{nonce}"),
        Some(&ours),
    )
    .await
    .err()
    .unwrap();
    assert_eq!(status_of(e), 404);
}

/// An `ssh` stand-in for the add check: the target's name picks the answer.
fn fake_ssh(dir: &Path) -> String {
    let p = dir.join("ssh");
    std::fs::write(
        &p,
        r#"#!/bin/sh
t=""
for a in "$@"; do [ "$a" = "--" ] && break; t="$a"; done
while [ "$1" != "--" ]; do shift; done; shift
case "$t" in denied*) echo "me@h: Permission denied (publickey)." >&2; exit 255;; esac
[ "$1" = "true" ] && exit 0
case "$t" in nomh*) exit 127;; esac
case "$2 $3" in
  "mcp status") echo '{"server":{"running":true,"port":7001}}';;
  "mcp headers") case "$t" in notok*) echo "no token file" >&2; exit 1;; *) echo '{"Authorization":"Bearer zzz-secret"}';; esac;;
esac
"#,
    )
    .unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p.to_string_lossy().into_owned()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn add_checks_then_saves_and_remove_closes_the_link() {
    let remote = board(REMOTE, None).await;
    let l = local(remote.port, Duration::from_secs(300)).await;
    let bin = tempfile::tempdir().unwrap();
    l.remotes.set_ssh_program(&fake_ssh(bin.path()));
    let file = l.home.path().join("computers.toml");

    let (s, v) = l
        .send(
            "POST",
            "/api/computers",
            Some(
                serde_json::json!({"name": "box", "ssh": "me@box", "millhouse": "/opt/millhouse"}),
            ),
        )
        .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["saved"], true);
    assert_eq!(v["check"]["ok"], true);
    assert!(!v.to_string().contains("zzz-secret"), "{v}");
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.starts_with("# mine\n"), "{text}");
    assert!(
        text.contains("name = \"box\"\nssh = \"me@box\"\nmillhouse = \"/opt/millhouse\""),
        "{text}"
    );

    // A failed check saves nothing, unless asked to.
    for (target, step, advice) in [
        ("denied@h", "ssh", "key"),
        ("nomh@h", "millhouse", "full path"),
        ("notok@h", "token", "millhouse serve"),
    ] {
        let (s, v) = l
            .send(
                "POST",
                "/api/computers",
                Some(serde_json::json!({"name": "bad", "ssh": target})),
            )
            .await;
        assert_eq!(s, 200, "{v}");
        assert_eq!(v["saved"], false, "{v}");
        let failed: Vec<&Value> = v["check"]["steps"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|s| s["ok"] == false)
            .collect();
        assert_eq!(failed[0]["what"], step, "{v}");
        assert!(
            v["check"]["advice"].as_str().unwrap().contains(advice),
            "{v}"
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
    }
    let (s, v) = l
        .send(
            "POST",
            "/api/computers",
            Some(serde_json::json!({"name": "bad", "ssh": "denied@h", "anyway": true})),
        )
        .await;
    assert_eq!((s, &v["saved"]), (200, &Value::Bool(true)), "{v}");
    let names: Vec<String> = computers::load(l.home.path())
        .unwrap()
        .into_iter()
        .map(|c| c.name)
        .collect();
    assert_eq!(names, ["this Mac", "mini", "box", "bad"]);

    // Bad fields are refused before any ssh runs; no field names a file.
    for body in [
        serde_json::json!({"name": "../../x", "ssh": "h"}),
        serde_json::json!({"name": "ok", "ssh": "-oProxyCommand=touch /tmp/x"}),
        serde_json::json!({"name": "ok", "ssh": "h", "millhouse": "x; rm -rf ~"}),
        serde_json::json!({"name": "this Mac", "ssh": "h"}),
        serde_json::json!({"name": "box", "ssh": "h"}),
        serde_json::json!({"name": "ok", "ssh": "h", "path": "/etc/passwd"}),
        serde_json::json!({"name": "ok"}),
    ] {
        let (s, v) = l.send("POST", "/api/computers", Some(body.clone())).await;
        assert_eq!(s, 400, "{body}: {v}");
    }

    // Remove: open a link first, then see it closed.
    let (s, _) = l.get("/api/computers/mini/proxy/tickets").await;
    assert_eq!(s, 200);
    assert!(!l.fake.last_closed());
    let (s, v) = l.send("DELETE", "/api/computers/mini", None).await;
    assert_eq!(s, 200, "{v}");
    assert!(until(Duration::from_secs(3), || l.fake.last_closed()).await);
    let (s, _) = l.get("/api/computers/mini/proxy/tickets").await;
    assert_eq!(s, 404);
    let (s, _) = l.send("DELETE", "/api/computers/mini", None).await;
    assert_eq!(s, 404);
    let (s, _) = l.send("DELETE", "/api/computers/this%20Mac", None).await;
    assert_eq!(s, 400);
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(!text.contains("mini"), "{text}");
    assert!(text.contains("# mine"), "{text}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_link_is_closed_after_it_has_been_idle() {
    let remote = board(REMOTE, None).await;
    let l = local(remote.port, Duration::from_millis(200)).await;
    let (s, _) = l.get("/api/computers/mini/proxy/runner").await;
    assert_eq!(s, 200);
    let (_, v) = l.get("/api/computers").await;
    assert_eq!(v[1]["state"], "connected");
    assert!(until(Duration::from_secs(5), || l.fake.last_closed()).await);
    let (_, v) = l.get("/api/computers").await;
    assert_eq!(v[1]["state"], "idle");
    // used again: a new link
    let (s, _) = l.get("/api/computers/mini/proxy/runner").await;
    assert_eq!(s, 200);
    assert_eq!(l.fake.connects.load(Ordering::SeqCst), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_changed_entry_gets_a_new_link() {
    let remote = board(REMOTE, None).await;
    let l = local(remote.port, Duration::from_secs(300)).await;
    let (s, _) = l.get("/api/computers/mini/proxy/runner").await;
    assert_eq!(s, 200);
    std::fs::write(
        l.home.path().join("computers.toml"),
        "[[computers]]\nname = \"mini\"\nssh = \"other@mini\"\n",
    )
    .unwrap();
    let (s, _) = l.get("/api/computers/mini/proxy/runner").await;
    assert_eq!(s, 200);
    assert_eq!(l.fake.connects.load(Ordering::SeqCst), 2);
    assert!(l.fake.closed.lock().unwrap()[0].load(Ordering::SeqCst));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn many_first_requests_open_one_link() {
    let remote = board(REMOTE, None).await;
    let l = Arc::new(local(remote.port, Duration::from_secs(300)).await);
    let mut hs = vec![];
    for _ in 0..8 {
        let l = l.clone();
        hs.push(tokio::spawn(async move {
            l.get("/api/computers/mini/proxy/runner").await.0
        }));
    }
    for h in hs {
        assert_eq!(h.await.unwrap(), 200);
    }
    assert_eq!(l.fake.connects.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_remote_that_refuses_every_token_costs_one_renewal() {
    let (port, _) = spy_with(401).await;
    let l = Arc::new(local(port, Duration::from_secs(300)).await);
    let mut hs = vec![];
    for _ in 0..8 {
        let l = l.clone();
        hs.push(tokio::spawn(async move {
            l.get("/api/computers/mini/proxy/runner").await.0
        }));
    }
    for h in hs {
        assert_eq!(h.await.unwrap(), 502);
    }
    assert_eq!(l.fake.renews.load(Ordering::SeqCst), 1);
    // And right after, still none: a renewal at most every few seconds.
    let (s, _) = l.get("/api/computers/mini/proxy/runner").await;
    assert_eq!(s, 502);
    assert_eq!(l.fake.renews.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_websocket_without_an_open_link_never_starts_one() {
    let remote = board(REMOTE, None).await;
    let l = local(remote.port, Duration::from_secs(300)).await;
    let e = ws(l.board.port, "/ws/computers/mini/terminal/abcdef", None)
        .await
        .err()
        .unwrap();
    assert_eq!(status_of(e), 502);
    assert_eq!(l.fake.connects.load(Ordering::SeqCst), 0);
}

async fn open_stream(
    l: &Local,
) -> impl futures_util::Stream<Item = reqwest::Result<axum::body::Bytes>> {
    let r = l
        .http
        .get(l.url("/api/computers/mini/proxy/events"))
        .bearer_auth(LOCAL)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    r.bytes_stream()
}

async fn ends(
    mut body: impl futures_util::Stream<Item = reqwest::Result<axum::body::Bytes>> + Unpin,
) -> bool {
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(Ok(_)) = body.next().await {}
    })
    .await
    .is_ok()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn removing_a_computer_ends_its_streams_and_websockets() {
    let remote = board(REMOTE, None).await;
    let id = ticket(&remote.store, "t");
    let l = local(remote.port, Duration::from_secs(300)).await;
    let body = Box::pin(open_stream(&l).await);
    let (s, v) = l
        .send(
            "POST",
            &format!("/api/computers/mini/proxy/tickets/{id}/terminal"),
            Some(serde_json::json!({"cols": 80, "rows": 24})),
        )
        .await;
    assert_eq!(s, 200, "{v}");
    let nonce = v["path"]
        .as_str()
        .unwrap()
        .strip_prefix("/ws/terminal/")
        .unwrap()
        .to_string();
    let mut sock = ws(
        l.board.port,
        &format!("/ws/computers/mini/terminal/{nonce}"),
        None,
    )
    .await
    .unwrap();
    let (s, _) = l.send("DELETE", "/api/computers/mini", None).await;
    assert_eq!(s, 200);
    assert!(ends(body).await, "the event stream outlived the removal");
    let closed = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match sock.next().await {
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return true,
                _ => {}
            }
        }
    })
    .await
    .unwrap_or(false);
    assert!(closed, "the websocket outlived the removal");
    assert!(until(Duration::from_secs(3), || l.fake.last_closed()).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_computer_removed_in_the_file_loses_its_streams_too() {
    let remote = board(REMOTE, None).await;
    // short idle: the janitor looks often; the open stream keeps the link from idling
    let l = local(remote.port, Duration::from_millis(200)).await;
    let body = Box::pin(open_stream(&l).await);
    // By hand, the CLI or the terminal app: only the file changes.
    std::fs::write(l.home.path().join("computers.toml"), "").unwrap();
    assert!(ends(body).await, "the event stream outlived the entry");
    assert!(until(Duration::from_secs(3), || l.fake.last_closed()).await);
}
