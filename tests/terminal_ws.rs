//! The terminal routes against a real server on a real port: the POST hands out a
//! one-time websocket path, and the websocket bridges a local `sh` child in a
//! pseudo-terminal (a stand-in for the tmux attach).

use futures_util::{SinkExt, StreamExt};
use millhouse::http::{guard_host, router_with_terminals};
use millhouse::runner::HandBackError;
use millhouse::runner_state::RunnerStatus;
use millhouse::store::{NewTicket, Store};
use millhouse::terminal::Terminals;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::broadcast;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};

const TOKEN: &str = "test-token-0123456789abcdef";
const WAIT: Duration = Duration::from_secs(10);
const ECHO: &str = "stty raw -echo; cat";

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

struct Server {
    port: u16,
    rt: Option<tokio::runtime::Runtime>,
    store: Store,
    terminals: Arc<Terminals>,
    http: reqwest::Client,
    _dir: tempfile::TempDir,
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(rt) = self.rt.take() {
            rt.shutdown_background();
        }
    }
}

impl Server {
    /// A server whose terminals run `sh -c <script>` and whose sessioner finds
    /// `("sb", "web-T-0001")` for every ticket.
    fn new(script: &'static str) -> Server {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(
            dir.path().join("tickets"),
            dir.path().join("ticket-numbers.toml"),
            1 << 20,
        )
        .unwrap();
        let web = dir.path().join("web");
        std::fs::create_dir_all(&web).unwrap();
        let (changes, _) = broadcast::channel(16);
        let status = RunnerStatus::default();
        status.set_running();
        status.set_sessioner(Some(Arc::new(|_id: String, _start: bool| {
            Box::pin(async { Ok::<_, HandBackError>(("sb".to_string(), "web-T-0001".to_string())) })
        })));
        let terminals = Terminals::new(Arc::new(move |_, _| {
            ["sh", "-c", script].map(String::from).to_vec()
        }));
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let std_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = std_listener.local_addr().unwrap().port();
        std_listener.set_nonblocking(true).unwrap();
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
                terminals.clone(),
            ),
            port,
        );
        let listener = {
            let _enter = rt.enter();
            tokio::net::TcpListener::from_std(std_listener).unwrap()
        };
        rt.spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Server {
            port,
            rt: Some(rt),
            store,
            terminals,
            http: reqwest::Client::new(),
            _dir: dir,
        }
    }

    fn ticket(&self) -> String {
        self.store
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

    async fn post(&self, id: &str, bearer: bool) -> reqwest::Response {
        let mut r = self.http.post(format!(
            "http://127.0.0.1:{}/api/tickets/{id}/terminal",
            self.port
        ));
        if bearer {
            r = r.bearer_auth(TOKEN);
        }
        r.send().await.unwrap()
    }

    /// POST for a terminal and return its websocket path.
    async fn path(&self, id: &str) -> String {
        let res = self.post(id, true).await;
        assert_eq!(res.status(), 200);
        let v: serde_json::Value = res.json().await.unwrap();
        let path = v["path"].as_str().unwrap().to_string();
        assert!(path.starts_with("/ws/terminal/"), "{path}");
        path
    }

    async fn connect(&self, path: &str, origin: Option<&str>) -> Result<Ws, WsError> {
        let mut req = format!("ws://127.0.0.1:{}{path}", self.port)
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
}

fn http_status(e: WsError) -> u16 {
    match e {
        WsError::Http(res) => res.status().as_u16(),
        e => panic!("expected an HTTP refusal, got {e}"),
    }
}

/// Read binary frames until their text contains `needle`.
async fn read_until(ws: &mut Ws, needle: &str) {
    let mut got = String::new();
    let r = tokio::time::timeout(WAIT, async {
        while let Some(Ok(m)) = ws.next().await {
            if let Message::Binary(b) = m {
                got.push_str(&String::from_utf8_lossy(&b));
                if got.contains(needle) {
                    return;
                }
            }
        }
    })
    .await;
    assert!(
        r.is_ok() && got.contains(needle),
        "wanted {needle:?}, got {got:?}"
    );
}

#[tokio::test]
async fn terminal_round_trip() {
    let s = Server::new(ECHO);
    let path = s.path(&s.ticket()).await;
    let mut ws = s.connect(&path, None).await.unwrap();
    ws.send(Message::binary(b"hi".to_vec())).await.unwrap();
    read_until(&mut ws, "hi").await;
}

#[tokio::test]
async fn post_takes_a_size_and_refuses_a_bad_one() {
    let s = Server::new("stty size; cat");
    let id = s.ticket();
    let url = format!("http://127.0.0.1:{}/api/tickets/{id}/terminal", s.port);
    let res = s
        .http
        .post(&url)
        .bearer_auth(TOKEN)
        .json(&serde_json::json!({"cols": 1, "rows": 40}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400);
    let res = s
        .http
        .post(&url)
        .bearer_auth(TOKEN)
        .json(&serde_json::json!({"cols": 100, "rows": 30}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let v: serde_json::Value = res.json().await.unwrap();
    let mut ws = s.connect(v["path"].as_str().unwrap(), None).await.unwrap();
    read_until(&mut ws, "30 100").await;
}

#[tokio::test]
async fn post_needs_the_bearer_token() {
    let s = Server::new(ECHO);
    let res = s.post(&s.ticket(), false).await;
    assert_eq!(res.status(), 401);
}

#[tokio::test]
async fn many_terminals_can_be_open() {
    let s = Server::new(ECHO);
    let id = s.ticket();
    for _ in 0..20 {
        let res = s.post(&id, true).await;
        assert_eq!(res.status(), 200);
    }
}

#[tokio::test]
async fn nonce_cannot_be_replayed() {
    let s = Server::new(ECHO);
    let path = s.path(&s.ticket()).await;
    let _ws = s.connect(&path, None).await.unwrap();
    assert_eq!(http_status(s.connect(&path, None).await.unwrap_err()), 401);
    assert_eq!(
        http_status(s.connect("/ws/terminal/0123abcd", None).await.unwrap_err()),
        401
    );
}

#[tokio::test]
async fn foreign_origin_is_refused() {
    let s = Server::new(ECHO);
    let id = s.ticket();
    let path = s.path(&id).await;
    let e = s
        .connect(&path, Some("http://evil.example"))
        .await
        .unwrap_err();
    assert_eq!(http_status(e), 403);
    // A refused Origin does not use up the nonce.
    let port = s.port;
    s.connect(&path, Some(&format!("http://127.0.0.1:{port}")))
        .await
        .unwrap();
    let path = s.path(&id).await;
    s.connect(&path, Some(&format!("http://localhost:{port}")))
        .await
        .unwrap();
    for bad in [
        format!("http://127.0.0.1:{}", port + 1),
        format!("https://127.0.0.1:{port}"),
        "null".to_string(),
    ] {
        let path = s.path(&id).await;
        let e = s.connect(&path, Some(&bad)).await.unwrap_err();
        assert_eq!(http_status(e), 403, "{bad}");
    }
}

/// The next close frame's code, skipping other frames.
async fn close_code(ws: &mut Ws) -> (Vec<Message>, Option<CloseCode>) {
    let mut seen = vec![];
    let r = tokio::time::timeout(WAIT, async {
        while let Some(m) = ws.next().await {
            match m {
                Ok(Message::Close(f)) => return f.map(|f| f.code),
                Ok(m) => seen.push(m),
                Err(e) => panic!("socket error before close: {e}"),
            }
        }
        panic!("socket ended without a close frame");
    })
    .await
    .expect("no close frame");
    (seen, r)
}

#[tokio::test]
async fn oversized_input_closes_1009() {
    let s = Server::new(ECHO);
    let path = s.path(&s.ticket()).await;
    let mut ws = s.connect(&path, None).await.unwrap();
    ws.send(Message::binary(vec![b'a'; 131073])).await.unwrap();
    let (_, code) = close_code(&mut ws).await;
    assert_eq!(code, Some(CloseCode::Size));
}

#[tokio::test]
async fn far_oversized_input_closes_1009() {
    // Past tungstenite's own frame cap, too.
    let s = Server::new(ECHO);
    let path = s.path(&s.ticket()).await;
    let mut ws = s.connect(&path, None).await.unwrap();
    // The server may refuse and close while this large frame is still being written; the
    // write then fails with a reset, which is the same refusal seen from this side.
    if let Err(e) = ws.send(Message::binary(vec![b'a'; 300000])).await {
        assert!(
            matches!(&e, WsError::Io(io) if io.kind() == std::io::ErrorKind::ConnectionReset),
            "{e:?}"
        );
        return;
    }
    let (_, code) = close_code(&mut ws).await;
    assert_eq!(code, Some(CloseCode::Size));
}

#[tokio::test]
async fn exit_frame_then_close() {
    let s = Server::new("exit 0");
    let path = s.path(&s.ticket()).await;
    let mut ws = s.connect(&path, None).await.unwrap();
    let (seen, code) = close_code(&mut ws).await;
    assert_eq!(code, Some(CloseCode::Normal));
    let texts: Vec<serde_json::Value> = seen
        .iter()
        .filter_map(|m| match m {
            Message::Text(t) => Some(serde_json::from_str(t.as_str()).unwrap()),
            _ => None,
        })
        .collect();
    // The window's size comes first (the default: the POST had no body), then the exit.
    assert_eq!(
        texts,
        [
            serde_json::json!({"type": "size", "cols": 120, "rows": 40, "owner": true}),
            serde_json::json!({"type": "exit", "code": 0}),
        ]
    );
}

#[tokio::test]
async fn two_bridges_on_one_ticket_both_live() {
    let s = Server::new(ECHO);
    let id = s.ticket();
    let mut a = s.connect(&s.path(&id).await, None).await.unwrap();
    let mut b = s.connect(&s.path(&id).await, None).await.unwrap();
    a.send(Message::binary(b"from-a".to_vec())).await.unwrap();
    b.send(Message::binary(b"from-b".to_vec())).await.unwrap();
    read_until(&mut a, "from-a").await;
    read_until(&mut b, "from-b").await;
    assert_eq!(s.terminals.open(), 2);
}

#[tokio::test]
async fn resize_frames_reach_the_pty() {
    let s = Server::new("stty raw -echo; read x; stty size; cat");
    let mut ws = s.connect(&s.path(&s.ticket()).await, None).await.unwrap();
    // Out of bounds and unknown text frames are ignored.
    for t in [
        r#"{"type":"resize","cols":1,"rows":30}"#,
        r#"{"type":"other"}"#,
        "not json",
        r#"{"type":"resize","cols":100,"rows":30}"#,
    ] {
        ws.send(Message::text(t)).await.unwrap();
    }
    ws.send(Message::binary(b"go\n".to_vec())).await.unwrap();
    read_until(&mut ws, "30 100").await;
}

#[tokio::test]
async fn dropping_the_socket_frees_the_slot() {
    let s = Server::new(ECHO);
    let id = s.ticket();
    let mut ws = s.connect(&s.path(&id).await, None).await.unwrap();
    ws.send(Message::binary(b"up".to_vec())).await.unwrap();
    read_until(&mut ws, "up").await;
    assert_eq!(s.terminals.open(), 1);
    drop(ws);
    let freed = tokio::time::timeout(Duration::from_secs(2), async {
        while s.terminals.open() != 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(freed.is_ok(), "slot not freed");
    for _ in 0..20 {
        s.path(&id).await;
    }
}

#[tokio::test]
async fn focus_frames_move_the_size_keys() {
    // `cat` echoes what the bridge types into the pty, so the keys come back as output.
    let s = Server::new(ECHO);
    let id = s.ticket();
    let mut a = s.connect(&s.path(&id).await, None).await.unwrap();
    read_until(&mut a, "\x1b[9991~").await;
    let mut b = s.connect(&s.path(&id).await, None).await.unwrap();
    read_until(&mut b, "\x1b[9990~").await;
    for t in [
        r#"{"type":"focus","on":false}"#,
        r#"{"type":"focus","on":true}"#,
    ] {
        b.send(Message::text(t)).await.unwrap();
    }
    read_until(&mut a, "\x1b[9990~").await;
    read_until(&mut b, "\x1b[9991~").await;
    drop(b);
    read_until(&mut a, "\x1b[9991~").await;
}

/// The next text frame of type `size`, as `(cols, rows, owner)`.
async fn next_size(ws: &mut Ws) -> (u64, u64, bool) {
    tokio::time::timeout(WAIT, async {
        while let Some(Ok(m)) = ws.next().await {
            if let Message::Text(t) = m {
                let v: serde_json::Value = serde_json::from_str(t.as_str()).unwrap();
                if v["type"] == "size" {
                    return (
                        v["cols"].as_u64().unwrap(),
                        v["rows"].as_u64().unwrap(),
                        v["owner"].as_bool().unwrap(),
                    );
                }
            }
        }
        panic!("socket ended without a size frame");
    })
    .await
    .expect("no size frame")
}

#[tokio::test]
async fn size_frames_tell_each_viewer_the_window_size_and_its_owner() {
    let s = Server::new(ECHO);
    let id = s.ticket();
    let sized = |cols: u16, rows: u16| {
        let (s, id) = (&s, id.clone());
        async move {
            let res = s
                .http
                .post(format!(
                    "http://127.0.0.1:{}/api/tickets/{id}/terminal",
                    s.port
                ))
                .bearer_auth(TOKEN)
                .json(&serde_json::json!({"cols": cols, "rows": rows}))
                .send()
                .await
                .unwrap();
            let v: serde_json::Value = res.json().await.unwrap();
            v["path"].as_str().unwrap().to_string()
        }
    };
    // The first viewer owns the window; the second, bigger one is told the first's size.
    let mut a = s.connect(&sized(80, 24).await, None).await.unwrap();
    assert_eq!(next_size(&mut a).await, (80, 24, true));
    let mut b = s.connect(&sized(200, 50).await, None).await.unwrap();
    assert_eq!(next_size(&mut b).await, (80, 24, false));
    // The owner resizes: both hear the new size.
    a.send(Message::text(r#"{"type":"resize","cols":90,"rows":30}"#))
        .await
        .unwrap();
    assert_eq!(next_size(&mut a).await, (90, 30, true));
    assert_eq!(next_size(&mut b).await, (90, 30, false));
    // Focus on moves the window to the second viewer, at its own size.
    b.send(Message::text(r#"{"type":"focus","on":true}"#))
        .await
        .unwrap();
    assert_eq!(next_size(&mut b).await, (200, 50, true));
    assert_eq!(next_size(&mut a).await, (200, 50, false));
    // The owner goes: the viewer left owns the window at its own size.
    drop(b);
    assert_eq!(next_size(&mut a).await, (90, 30, true));
}
