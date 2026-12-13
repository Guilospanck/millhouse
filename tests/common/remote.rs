//! Remote computers for the tests, with no ssh: a "remote" is a millhouse router (or a small
//! stand-in) on a local port, reached through a [`FakeConnector`] that points each computer
//! name at a port of its own (in place of the ssh tunnel).
#![allow(dead_code)]

use axum::Router;
use millhouse::computers::Computer;
use millhouse::computers::remotes::{BoxFut, Connector, Link, Remotes};
use millhouse::config::Config;
use millhouse::gh::Gh;
use millhouse::http::{guard_host, router_with_remotes};
use millhouse::projects::Projects;
use millhouse::runner::HandBackError;
use millhouse::runner_state::RunnerStatus;
use millhouse::store::{NewTicket, Store};
use millhouse::terminal::Terminals;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::broadcast;

pub const LOCAL: &str = "local-token-0123456789abcdef";
pub const REMOTE: &str = "remote-token-fedcba9876543210";
pub const WAIT: Duration = Duration::from_secs(10);

/// A millhouse server on a free port: its store, port and change channel. Its projects
/// list has `web`.
pub struct Board {
    pub port: u16,
    pub store: Store,
    pub changes: broadcast::Sender<()>,
    pub _dir: tempfile::TempDir,
}

/// A new ticket of project `web`; its id.
pub fn ticket(store: &Store, title: &str) -> String {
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

pub async fn listen() -> (tokio::net::TcpListener, u16) {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let p = l.local_addr().unwrap().port();
    (l, p)
}

/// A board server with `token`; `remotes` makes it the local one.
pub async fn board(token: &str, remotes: Option<Remotes>) -> Board {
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
    let home = dir.path().join("home");
    let projects_dir = home.join("projects");
    std::fs::create_dir_all(&projects_dir).unwrap();
    std::fs::write(
        projects_dir.join("web.toml"),
        "context = \"work\"\ncreated_at = \"2026-11-21T10:00:00Z\"\n",
    )
    .unwrap();
    let (changes, _) = broadcast::channel(16);
    let cfg: Config = toml::from_str("tickets_dir = \"tickets\"\n").unwrap();
    // `gh` is never run by the routes the tests use: a path that does not exist.
    let gh = Gh::new(dir.path().join("no-gh"));
    let projects = Projects::new(&home, store.clone(), &cfg, gh, changes.clone());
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
            Some(projects),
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
pub struct Closed(pub Arc<AtomicBool>);

impl Drop for Closed {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// Points every computer at `port` (or the port [`Fake::set`] gave its name); counts its
/// connects; hands out `token` first and `renewed` when asked again.
pub struct Fake {
    pub port: Mutex<u16>,
    pub ports: Mutex<HashMap<String, u16>>,
    pub token: Mutex<String>,
    pub renewed: Mutex<String>,
    pub connects: AtomicUsize,
    pub closed: Mutex<Vec<Arc<AtomicBool>>>,
    /// The failure of every computer without one of its own.
    pub fail: Mutex<Option<String>>,
    /// A computer's own failure (`None`: it connects).
    pub fails: Mutex<HashMap<String, Option<String>>>,
    /// How many times the token was fetched again.
    pub renews: AtomicUsize,
}

impl Fake {
    pub fn new(port: u16) -> Arc<Fake> {
        Arc::new(Fake {
            port: Mutex::new(port),
            ports: Mutex::new(HashMap::new()),
            token: Mutex::new(REMOTE.into()),
            renewed: Mutex::new(REMOTE.into()),
            connects: AtomicUsize::new(0),
            closed: Mutex::new(vec![]),
            fail: Mutex::new(None),
            fails: Mutex::new(HashMap::new()),
            renews: AtomicUsize::new(0),
        })
    }

    /// Point computer `name` at `port`.
    pub fn set(&self, name: &str, port: u16) {
        self.ports.lock().unwrap().insert(name.into(), port);
    }

    /// Make computer `name` fail to connect with `why` (`None`: connect).
    pub fn fail_for(&self, name: &str, why: Option<&str>) {
        self.fails
            .lock()
            .unwrap()
            .insert(name.into(), why.map(String::from));
    }

    pub fn last_closed(&self) -> bool {
        self.closed
            .lock()
            .unwrap()
            .last()
            .is_some_and(|c| c.load(Ordering::SeqCst))
    }
}

pub struct FakeConnector(pub Arc<Fake>);

impl Connector for FakeConnector {
    fn connect(&self, c: &Computer) -> BoxFut<Result<Link, String>> {
        let f = self.0.clone();
        let name = c.name.clone();
        Box::pin(async move {
            f.connects.fetch_add(1, Ordering::SeqCst);
            let fail = match f.fails.lock().unwrap().get(&name) {
                Some(own) => own.clone(),
                None => f.fail.lock().unwrap().clone(),
            };
            if let Some(e) = fail {
                return Err(e);
            }
            let flag = Arc::new(AtomicBool::new(false));
            f.closed.lock().unwrap().push(flag.clone());
            let own = f.ports.lock().unwrap().get(&name).copied();
            let port = own.unwrap_or_else(|| *f.port.lock().unwrap());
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

/// Whether `f` holds within `limit`, looking every 20 ms.
pub async fn until(limit: Duration, mut f: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + limit;
    while Instant::now() < end {
        if f() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    f()
}

/// A server that accepts connections and never answers; its port.
pub async fn hung_server() -> u16 {
    let (l, port) = listen().await;
    tokio::spawn(async move {
        let mut held = vec![];
        while let Ok((s, _)) = l.accept().await {
            held.push(s);
        }
    });
    port
}

/// An older millhouse server: fewer fields, no `chat` in `/api/runner`, no
/// `/api/cost/today`. Its port, and the path of every request it got.
pub async fn old_remote(token: &str) -> (u16, Arc<Mutex<Vec<String>>>) {
    use axum::body::Body;
    use axum::http::{StatusCode, header};
    use axum::response::Response;

    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let s2 = seen.clone();
    let bearer = format!("Bearer {token}");
    let app = Router::new().fallback(move |req: axum::extract::Request| {
        let s2 = s2.clone();
        let bearer = bearer.clone();
        async move {
            let path = req.uri().path().to_string();
            s2.lock().unwrap().push(path.clone());
            let json = |status: StatusCode, body: &str| {
                Response::builder()
                    .status(status)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap()
            };
            let authed = req
                .headers()
                .get(header::AUTHORIZATION)
                .is_some_and(|v| v.as_bytes() == bearer.as_bytes());
            if !authed {
                return json(StatusCode::UNAUTHORIZED, r#"{"error":"unauthorized"}"#);
            }
            match path.as_str() {
                "/api/projects" => json(StatusCode::OK, r#"[{"name":"web"}]"#),
                "/api/tickets" => json(
                    StatusCode::OK,
                    r#"[{"kind":"ok","ticket":{"id":"web/T-0001","title":"Old one","project":"web","status":"working","created_at":"2026-12-01T10:00:00Z"}}]"#,
                ),
                "/api/runner" => json(StatusCode::OK, r#"{"running":true,"tickets":[]}"#),
                "/api/events" => {
                    // One change at once, then a keep-alive every 100 ms.
                    let first = futures_util::stream::once(async {
                        Ok::<_, std::io::Error>(axum::body::Bytes::from_static(
                            b"event: changed\ndata: changed\n\n",
                        ))
                    });
                    let alive = futures_util::stream::unfold((), |()| async {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        Some((
                            Ok::<_, std::io::Error>(axum::body::Bytes::from_static(
                                b":keep-alive\n\n",
                            )),
                            (),
                        ))
                    });
                    use futures_util::StreamExt;
                    Response::builder()
                        .status(StatusCode::OK)
                        .header(header::CONTENT_TYPE, "text/event-stream")
                        .body(Body::from_stream(first.chain(alive)))
                        .unwrap()
                }
                _ => json(StatusCode::NOT_FOUND, r#"{"error":"no such route"}"#),
            }
        }
    });
    let (l, port) = listen().await;
    tokio::spawn(async move {
        let _ = axum::serve(l, app).await;
    });
    (port, seen)
}
