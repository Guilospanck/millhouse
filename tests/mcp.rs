use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use millhouse::http::{guard_host, router, router_with_status};
use millhouse::mcp::HostPaths;
use millhouse::runner_state::RunnerStatus;
use millhouse::store::Store;
use rmcp::ServiceExt;
use rmcp::model::{CallToolRequestParams, CallToolResult, ClientConfig};
use rmcp::service::{RoleClient, RunningService};
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use serde_json::{Value, json};
use std::time::Duration;
use tempfile::TempDir;
use tokio::sync::broadcast;
use tower::ServiceExt as _;

const TOKEN: &str = "test-token-0123456789abcdef";
const LIMIT: u64 = 1024;
const WAIT: Duration = Duration::from_secs(20);

type Client = RunningService<RoleClient, ClientConfig>;

struct Server {
    dir: TempDir,
    store: Store,
    addr: std::net::SocketAddr,
    /// The runner status of `start_with_answerer`'s server; a fresh one elsewhere.
    status: RunnerStatus,
}

async fn start() -> Server {
    start_with_limit(LIMIT).await
}

async fn start_with_limit(limit: u64) -> Server {
    // No dot in the path (tempfile's default prefix is `.tmp`): `path` mode refuses
    // hidden components.
    let dir = tempfile::Builder::new().prefix("mh-").tempdir().unwrap();
    let store = Store::open(
        dir.path().join("tickets"),
        dir.path().join("ticket-numbers.toml"),
        limit,
    )
    .unwrap();
    serve_store(dir, store).await
}

/// A server whose store knows the registered projects; `web` is the only one.
async fn start_registered() -> Server {
    let dir = tempfile::Builder::new().prefix("mh-").tempdir().unwrap();
    let projects = dir.path().join("projects");
    std::fs::create_dir_all(&projects).unwrap();
    std::fs::write(
        projects.join("web.toml"),
        "context = \"work\"\ncreated_at = \"2026-11-21T10:00:00Z\"\n",
    )
    .unwrap();
    let store = Store::open(
        dir.path().join("tickets"),
        dir.path().join("ticket-numbers.toml"),
        LIMIT,
    )
    .unwrap()
    .with_projects_dir(projects);
    serve_store(dir, store).await
}

async fn serve_store(dir: TempDir, store: Store) -> Server {
    let web = dir.path().join("web");
    std::fs::create_dir_all(&web).unwrap();
    std::fs::write(web.join("index.html"), "<p>board</p>").unwrap();
    let (changes, _) = broadcast::channel(16);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = guard_host(
        router(
            store.clone(),
            TOKEN.into(),
            web,
            changes,
            HostPaths::new(&[dir.path().to_path_buf()], &[]),
        ),
        addr.port(),
    );
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Server {
        dir,
        store,
        addr,
        status: RunnerStatus::default(),
    }
}

async fn connect_with(s: &Server, token: Option<&str>) -> Result<Client, String> {
    let mut cfg = StreamableHttpClientTransportConfig::with_uri(format!("http://{}/mcp", s.addr));
    if let Some(t) = token {
        cfg = cfg.auth_header(t);
    }
    let transport = StreamableHttpClientTransport::from_config(cfg);
    tokio::time::timeout(WAIT, ClientConfig::default().serve(transport))
        .await
        .map_err(|_| "connect timed out".to_string())?
        .map_err(|e| e.to_string())
}

async fn connect(s: &Server) -> Client {
    connect_with(s, Some(TOKEN)).await.unwrap()
}

async fn call(c: &Client, name: &'static str, args: Value) -> CallToolResult {
    let args = args.as_object().cloned().unwrap_or_default();
    tokio::time::timeout(
        WAIT,
        c.call_tool(CallToolRequestParams::new(name).with_arguments(args)),
    )
    .await
    .expect("call timed out")
    .expect("protocol error")
}

fn text(r: &CallToolResult) -> String {
    let v = serde_json::to_value(r).unwrap();
    v["content"][0]["text"].as_str().unwrap().to_string()
}

fn json_of(r: &CallToolResult) -> Value {
    assert_ne!(r.is_error, Some(true), "unexpected tool error: {}", text(r));
    serde_json::from_str(&text(r)).unwrap()
}

fn new_ticket(title: &str, project: &str) -> Value {
    json!({"title": title, "project": project})
}

#[tokio::test]
async fn lists_all_tools() {
    let s = start().await;
    let c = connect(&s).await;
    let tools = tokio::time::timeout(WAIT, c.list_all_tools())
        .await
        .unwrap()
        .unwrap();
    let mut names: Vec<String> = tools.iter().map(|t| t.name.to_string()).collect();
    names.sort();
    let mut want = vec![
        "create_ticket",
        "get_ticket",
        "list_tickets",
        "update_ticket",
        "set_status",
        "set_priority",
        "queue_ticket",
        "unqueue_ticket",
        "add_comment",
        "add_attachment",
        "list_attachments",
        "remove_attachment",
        "show_agents",
        "show_blocked",
        "answer_ticket",
        "message_agent",
        "list_projects",
        "create_project",
        "add_project",
        "refresh_agent_setup",
        "remove_project",
        "set_toolchains",
        "rebuild_project_image",
        "claude_token_status",
    ];
    want.sort();
    assert_eq!(names, want);
}

#[tokio::test]
async fn create_then_list_filters() {
    let s = start().await;
    let c = connect(&s).await;
    let a = json_of(
        &call(
            &c,
            "create_ticket",
            json!({
                "title": "A", "project": "alpha", "tags": ["x"],
                "description": "body", "priority": "high"
            }),
        )
        .await,
    );
    assert_eq!(a["title"], "A");
    assert_eq!(a["description"], "body");
    assert_eq!(a["history"][0]["actor"], "agent");
    let id = a["id"].as_str().unwrap().to_string();
    json_of(&call(&c, "create_ticket", new_ticket("B", "beta")).await);

    let all = json_of(&call(&c, "list_tickets", json!({})).await);
    assert_eq!(all.as_array().unwrap().len(), 2);
    assert_eq!(all[0]["kind"], "ok");
    let f = json_of(&call(&c, "list_tickets", json!({"project": "alpha"})).await);
    assert_eq!(f.as_array().unwrap().len(), 1);
    assert_eq!(f[0]["ticket"]["id"], id);
    let f = json_of(&call(&c, "list_tickets", json!({"tag": "x", "priority": "high"})).await);
    assert_eq!(f.as_array().unwrap().len(), 1);
    let f = json_of(&call(&c, "list_tickets", json!({"status": "done"})).await);
    assert!(f.as_array().unwrap().is_empty());

    let g = json_of(&call(&c, "get_ticket", json!({"id": id})).await);
    assert_eq!(g["project"], "alpha");
    let u = json_of(&call(&c, "update_ticket", json!({"id": id, "title": "A2"})).await);
    assert_eq!(u["title"], "A2");
    let p = json_of(&call(&c, "set_priority", json!({"id": id, "priority": "low"})).await);
    assert_eq!(p["priority"], "low");
    let cm = json_of(&call(&c, "add_comment", json!({"id": id, "text": "hi"})).await);
    assert_eq!(
        cm["history"].as_array().unwrap().last().unwrap()["actor"],
        "agent"
    );
    let q = json_of(&call(&c, "queue_ticket", json!({"id": id})).await);
    assert_eq!(q["status"], "queued");
    let q = json_of(&call(&c, "unqueue_ticket", json!({"id": id})).await);
    assert_eq!(q["status"], "backlog");
    let missing = call(&c, "get_ticket", json!({"id": "nope"})).await;
    assert_eq!(missing.is_error, Some(true));
    assert!(!text(&missing).contains(s.dir.path().to_str().unwrap()));
}

#[tokio::test]
async fn a_broken_counters_file_is_named_in_the_error() {
    let s = start().await;
    std::fs::write(s.dir.path().join("ticket-numbers.toml"), "web = [garbled").unwrap();
    let c = connect(&s).await;
    let r = call(&c, "create_ticket", new_ticket("A", "web")).await;
    assert_eq!(r.is_error, Some(true));
    assert!(text(&r).contains("ticket-numbers.toml"), "{}", text(&r));
    assert!(!text(&r).contains(s.dir.path().to_str().unwrap()));
}

#[tokio::test]
async fn create_and_update_refuse_an_unknown_project() {
    let s = start_registered().await;
    let c = connect(&s).await;
    let r = call(&c, "create_ticket", new_ticket("A", "nope")).await;
    assert_eq!(r.is_error, Some(true));
    assert!(
        text(&r).contains("no project named \"nope\"; add it first"),
        "{}",
        text(&r)
    );
    let t = json_of(&call(&c, "create_ticket", new_ticket("A", "WEB")).await);
    assert_eq!(t["project"], "web");
    assert!(t.get("context").is_none(), "{t}");
    let id = t["id"].as_str().unwrap();
    let r = call(&c, "update_ticket", json!({"id": id, "project": "nope"})).await;
    assert_eq!(r.is_error, Some(true));
    assert!(
        text(&r).contains("no project named \"nope\""),
        "{}",
        text(&r)
    );
}

#[tokio::test]
async fn queue_flagged_ticket_returns_tool_error() {
    let s = start_registered().await;
    let c = connect(&s).await;
    // A hand-written file in the folder of a project that is not registered is
    // flagged and cannot be queued.
    let id = "ghost/T-0007";
    std::fs::create_dir_all(s.store.dir().join("ghost")).unwrap();
    std::fs::write(
        s.store.dir().join("ghost/T-0007.md"),
        "+++\ntitle = \"no project\"\n+++\nbody\n",
    )
    .unwrap();
    let r = call(&c, "queue_ticket", json!({"id": id})).await;
    assert_eq!(r.is_error, Some(true), "{}", text(&r));
    assert!(text(&r).contains("needs a project"), "{}", text(&r));
    let r = call(&c, "set_status", json!({"id": id, "status": "queued"})).await;
    assert_eq!(r.is_error, Some(true));
}

#[tokio::test]
async fn show_blocked_returns_reason_from_note() {
    let s = start().await;
    let c = connect(&s).await;
    let t = json_of(&call(&c, "create_ticket", new_ticket("T", "p")).await);
    let id = t["id"].as_str().unwrap();
    assert!(
        json_of(&call(&c, "show_blocked", json!({})).await)
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(
        json_of(&call(&c, "show_agents", json!({})).await)
            .as_array()
            .unwrap()
            .is_empty()
    );
    json_of(
        &call(
            &c,
            "set_status",
            json!({"id": id, "status": "blocked", "note": "waiting on keys"}),
        )
        .await,
    );
    let b = json_of(&call(&c, "show_blocked", json!({})).await);
    assert_eq!(b.as_array().unwrap().len(), 1);
    assert_eq!(b[0]["ticket"]["id"], id);
    assert!(b[0]["reason"].as_str().unwrap().contains("waiting on keys"));
    // A later comment does not replace the reason.
    json_of(&call(&c, "add_comment", json!({"id": id, "text": "any news?"})).await);
    let b = json_of(&call(&c, "show_blocked", json!({})).await);
    assert_eq!(
        b[0]["reason"],
        "set status backlog → blocked: waiting on keys"
    );
    json_of(&call(&c, "set_status", json!({"id": id, "status": "working"})).await);
    let w = json_of(&call(&c, "show_agents", json!({})).await);
    assert_eq!(w.as_array().unwrap().len(), 1);
    assert_eq!(w[0]["id"], id);
}

#[tokio::test]
async fn add_attachment_from_base64_and_from_path() {
    use base64::Engine;
    let s = start().await;
    let c = connect(&s).await;
    let t = json_of(&call(&c, "create_ticket", new_ticket("T", "p")).await);
    let id = t["id"].as_str().unwrap();

    let b64 = base64::engine::general_purpose::STANDARD.encode(b"hello");
    let a = json_of(
        &call(
            &c,
            "add_attachment",
            json!({"id": id, "name": "a.txt", "content_base64": b64}),
        )
        .await,
    );
    assert_eq!(a["name"], "a.txt");
    assert_eq!(a["size"], 5);
    assert_eq!(a["added_by"], "agent");

    let file = s.dir.path().join("note.md");
    std::fs::write(&file, "from disk").unwrap();
    let a = json_of(&call(&c, "add_attachment", json!({"id": id, "path": file})).await);
    assert_eq!(a["name"], "note.md");
    assert_eq!(a["size"], 9);

    let list = json_of(&call(&c, "list_attachments", json!({"id": id})).await);
    assert_eq!(list.as_array().unwrap().len(), 2);
    let bytes = std::fs::read(s.store.attachment_path(id, "note.md").unwrap()).unwrap();
    assert_eq!(bytes, b"from disk");

    // Too large by path (metadata) and by base64 (estimate).
    let big = s.dir.path().join("big.bin");
    std::fs::write(&big, vec![0u8; (LIMIT + 1) as usize]).unwrap();
    let r = call(&c, "add_attachment", json!({"id": id, "path": big})).await;
    assert_eq!(r.is_error, Some(true));
    // Exactly one byte over: refused by the store, after decoding.
    let one_over =
        base64::engine::general_purpose::STANDARD.encode(vec![0u8; (LIMIT + 1) as usize]);
    let r = call(
        &c,
        "add_attachment",
        json!({"id": id, "name": "o", "content_base64": one_over}),
    )
    .await;
    assert_eq!(r.is_error, Some(true));
    assert!(text(&r).contains("too large"), "{}", text(&r));
    // Clearly oversize: refused before decoding.
    let huge = base64::engine::general_purpose::STANDARD.encode(vec![0u8; (LIMIT * 2) as usize]);
    let r = call(
        &c,
        "add_attachment",
        json!({"id": id, "name": "h", "content_base64": huge}),
    )
    .await;
    assert_eq!(r.is_error, Some(true));

    // Symlink and directory are refused.
    let link = s.dir.path().join("link.txt");
    std::os::unix::fs::symlink(&file, &link).unwrap();
    let r = call(&c, "add_attachment", json!({"id": id, "path": link})).await;
    assert_eq!(r.is_error, Some(true));
    let r = call(
        &c,
        "add_attachment",
        json!({"id": id, "name": "d", "path": s.dir.path()}),
    )
    .await;
    assert_eq!(r.is_error, Some(true));
    assert!(!text(&r).contains(s.dir.path().to_str().unwrap()));

    let r = json_of(&call(&c, "remove_attachment", json!({"id": id, "name": "a.txt"})).await);
    assert!(r.is_object() || r.is_string() || r.is_array());
    let list = json_of(&call(&c, "list_attachments", json!({"id": id})).await);
    assert_eq!(list.as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn add_attachment_path_in_the_tickets_folder_is_refused() {
    let s = start().await;
    let c = connect(&s).await;
    let t = json_of(&call(&c, "create_ticket", new_ticket("T", "p")).await);
    let id = t["id"].as_str().unwrap();
    // The tickets folder lies inside the root, yet is never readable through `path`.
    let file = s.store.dir().join(format!("{id}.md"));
    let r = call(
        &c,
        "add_attachment",
        json!({"id": id, "name": "x", "path": file}),
    )
    .await;
    assert_eq!(r.is_error, Some(true));
    assert!(text(&r).contains("refused"), "{}", text(&r));
    assert!(!text(&r).contains(s.dir.path().to_str().unwrap()));
    let r = call(
        &c,
        "add_attachment",
        json!({"id": id, "name": "x", "path": "note.md"}),
    )
    .await;
    assert_eq!(r.is_error, Some(true));
    assert!(text(&r).contains("absolute"), "{}", text(&r));
}

#[tokio::test]
async fn add_attachment_with_both_or_neither_source_is_error() {
    let s = start().await;
    let c = connect(&s).await;
    let t = json_of(&call(&c, "create_ticket", new_ticket("T", "p")).await);
    let id = t["id"].as_str().unwrap();
    let r = call(&c, "add_attachment", json!({"id": id, "name": "a"})).await;
    assert_eq!(r.is_error, Some(true));
    let r = call(
        &c,
        "add_attachment",
        json!({"id": id, "name": "a", "path": "/etc/hosts", "content_base64": "aGk="}),
    )
    .await;
    assert_eq!(r.is_error, Some(true));
}

#[tokio::test]
async fn unauthenticated_connection_is_rejected() {
    let s = start().await;
    assert!(connect_with(&s, None).await.is_err());
    assert!(connect_with(&s, Some("wrong-token")).await.is_err());
}

#[tokio::test]
async fn mcp_route_is_behind_bearer_and_host_guard() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(
        dir.path().join("t"),
        dir.path().join("ticket-numbers.toml"),
        LIMIT,
    )
    .unwrap();
    let (changes, _) = broadcast::channel(4);
    let app = guard_host(
        router(
            store,
            TOKEN.into(),
            dir.path().to_path_buf(),
            changes,
            HostPaths::default(),
        ),
        4000,
    );
    let mk = |auth: Option<&str>, host: &str| {
        let mut b = Request::builder()
            .method("POST")
            .uri("/mcp")
            .header(header::HOST, host)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT, "application/json, text/event-stream");
        if let Some(a) = auth {
            b = b.header(header::AUTHORIZATION, a);
        }
        b.body(Body::from("{}")).unwrap()
    };
    let st = |r: Request<Body>| {
        let app = app.clone();
        async move { app.oneshot(r).await.unwrap().status() }
    };
    assert_eq!(
        st(mk(None, "127.0.0.1:4000")).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        st(mk(Some("Bearer nope"), "127.0.0.1:4000")).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        st(mk(Some(&format!("Bearer {TOKEN}")), "evil.example:4000")).await,
        StatusCode::FORBIDDEN
    );
    // Lower-case scheme passes the bearer check (the body is not a valid request).
    let ok = st(mk(Some(&format!("bearer {TOKEN}")), "127.0.0.1:4000")).await;
    assert_ne!(ok, StatusCode::UNAUTHORIZED);
    assert_ne!(ok, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn large_base64_attachment_within_a_big_limit_is_accepted_and_beyond_is_rejected() {
    use base64::Engine;
    const BIG: u64 = 6 * 1024 * 1024;
    let s = start_with_limit(BIG).await;
    let c = connect(&s).await;
    let t = json_of(&call(&c, "create_ticket", new_ticket("T", "p")).await);
    let id = t["id"].as_str().unwrap();
    // Over rmcp's default 4 MiB request cap once encoded, within the attachment limit.
    let b64 = base64::engine::general_purpose::STANDARD.encode(vec![7u8; BIG as usize]);
    let a = json_of(
        &call(
            &c,
            "add_attachment",
            json!({"id": id, "name": "big.bin", "content_base64": b64}),
        )
        .await,
    );
    assert_eq!(a["size"], BIG);
    // Far beyond the limit: a clean tool error (pre-decode check) or a 413, never a hang.
    let over = base64::engine::general_purpose::STANDARD.encode(vec![7u8; (BIG * 2) as usize]);
    let args = json!({"id": id, "name": "over.bin", "content_base64": over})
        .as_object()
        .cloned()
        .unwrap();
    let res = tokio::time::timeout(
        WAIT,
        c.call_tool(CallToolRequestParams::new("add_attachment").with_arguments(args)),
    )
    .await
    .expect("timed out");
    // Over the request cap the server answers 413 and may close the connection while
    // the client is still sending, which surfaces as a send error: also a rejection.
    if let Ok(r) = res {
        assert_eq!(r.is_error, Some(true));
    }
}

#[tokio::test]
async fn mcp_lists_answer_ticket() {
    let s = start().await;
    let c = connect(&s).await;
    let tools = tokio::time::timeout(WAIT, c.list_all_tools())
        .await
        .unwrap()
        .unwrap();
    assert!(tools.iter().any(|t| t.name == "answer_ticket"));
}

/// A server whose runner status holds a fake answerer that echoes the ticket.
async fn start_with_answerer() -> Server {
    let dir = tempfile::Builder::new().prefix("mh-").tempdir().unwrap();
    let store = Store::open(
        dir.path().join("tickets"),
        dir.path().join("ticket-numbers.toml"),
        LIMIT,
    )
    .unwrap();
    let (changes, _) = broadcast::channel(16);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let status = RunnerStatus::default();
    status.set_running();
    let st = store.clone();
    status.set_answerer(Some(std::sync::Arc::new(
        move |id: String, text: String| {
            let st = st.clone();
            Box::pin(async move {
                use millhouse::runner::AnswerError;
                if text.trim().is_empty() {
                    return Err(AnswerError::Empty);
                }
                st.get(&id).map_err(|e| AnswerError::Store(e.to_string()))
            })
        },
    )));
    let st = store.clone();
    // Each message taken is noted on the ticket as `mode agent`.
    status.set_messenger(Some(std::sync::Arc::new(
        move |id: String, m: millhouse::runner_state::Message| {
            let st = st.clone();
            Box::pin(async move {
                use millhouse::images::{MessageError, Sent};
                if m.text.trim().is_empty() {
                    return Err(MessageError::Empty);
                }
                let mut seen = format!("{:?} {:?}", m.mode, m.agent);
                for i in &m.images {
                    seen.push_str(&format!(" [{} {} {}]", i.name, i.media_type, i.data.len()));
                }
                // A ticket titled `held` has a busy session.
                st.comment(&id, &seen, "owner")
                    .map(|t| match t.title.as_deref() {
                        Some("held") => Sent::Held,
                        _ => Sent::Queued,
                    })
                    .map_err(|e| MessageError::Store(e.to_string()))
            })
        },
    )));
    let app = guard_host(
        router_with_status(
            store.clone(),
            TOKEN.into(),
            dir.path().to_path_buf(),
            changes,
            HostPaths::default(),
            status.clone(),
        ),
        addr.port(),
    );
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Server {
        dir,
        store,
        addr,
        status,
    }
}

#[tokio::test]
async fn mcp_claude_token_status_reads_and_checks_again() {
    use millhouse::claude_login::{TokenHealth, TokenState};
    let s = start_with_answerer().await;
    let c = connect(&s).await;
    // Not checked yet: unknown, with the line for the owner.
    let v = json_of(&call(&c, "claude_token_status", json!({})).await);
    assert_eq!(v["providers"]["claude-code"]["state"], "unknown");
    assert_eq!(v["providers"]["claude-code"]["reason"], "not checked yet");
    let hint = v["hint"].as_str().unwrap();
    assert!(
        hint.contains("never ask for the token in this chat"),
        "{hint}"
    );
    assert!(hint.contains("claude setup-token"), "{hint}");
    // Without a running runner, no recheck.
    let r = call(&c, "claude_token_status", json!({"recheck": true})).await;
    assert_eq!(r.is_error, Some(true));
    assert!(text(&r).contains("not running"), "{}", text(&r));
    let status = s.status.clone();
    status.set_claude_token(
        "claude-code",
        TokenHealth {
            state: TokenState::Bad,
            checked_at: None,
            reason: "401".into(),
            warn: false,
        },
    );
    let v = json_of(&call(&c, "claude_token_status", json!({})).await);
    assert_eq!(v["providers"]["claude-code"]["state"], "bad");
    let st = status.clone();
    status.set_token_checker(Some(std::sync::Arc::new(move |p: String| {
        let st = st.clone();
        Box::pin(async move {
            let h = TokenHealth {
                state: TokenState::Ok,
                checked_at: None,
                reason: "OK".into(),
                warn: false,
            };
            st.set_claude_token(&p, h.clone());
            h
        })
    })));
    let v = json_of(&call(&c, "claude_token_status", json!({"recheck": true})).await);
    assert_eq!(v["providers"]["claude-code"]["state"], "ok");
}

#[tokio::test]
async fn mcp_answer_ticket_answers() {
    let s = start_with_answerer().await;
    let c = connect(&s).await;
    let t = json_of(&call(&c, "create_ticket", new_ticket("a", "p")).await);
    let id = t["id"].as_str().unwrap();
    let r = call(&c, "answer_ticket", json!({"id": id, "text": "yes"})).await;
    assert_eq!(json_of(&r)["id"], id);
    let r = call(&c, "answer_ticket", json!({"id": id, "text": " "})).await;
    assert_eq!(r.is_error, Some(true));
    assert!(text(&r).contains("empty"), "{}", text(&r));
    // Without a running runner the tool says so.
    let s2 = start().await;
    let c2 = connect(&s2).await;
    let r = call(&c2, "answer_ticket", json!({"id": "T-0001", "text": "yes"})).await;
    assert_eq!(r.is_error, Some(true));
    assert!(text(&r).contains("not running"), "{}", text(&r));
}

#[tokio::test]
async fn mcp_message_agent_sends_and_refuses() {
    let s = start_with_answerer().await;
    let c = connect(&s).await;
    let t = json_of(&call(&c, "create_ticket", new_ticket("a", "p")).await);
    let id = t["id"].as_str().unwrap();
    let r = call(&c, "message_agent", json!({"id": id, "text": "hi"})).await;
    assert_eq!(json_of(&r), json!({"status": "queued"}));
    let r = call(&c, "message_agent", json!({"id": id, "text": " "})).await;
    assert_eq!(r.is_error, Some(true));
    assert!(text(&r).contains("empty"), "{}", text(&r));
    // Without a running runner the tool says so.
    let s2 = start().await;
    let c2 = connect(&s2).await;
    let r = call(&c2, "message_agent", json!({"id": "T-0001", "text": "hi"})).await;
    assert_eq!(r.is_error, Some(true));
    assert!(text(&r).contains("not running"), "{}", text(&r));
}

#[tokio::test]
async fn mcp_message_to_a_busy_session_says_it_is_held() {
    let s = start_with_answerer().await;
    let c = connect(&s).await;
    let t = json_of(&call(&c, "create_ticket", new_ticket("held", "p")).await);
    let id = t["id"].as_str().unwrap();
    let r = call(&c, "message_agent", json!({"id": id, "text": "hi"})).await;
    assert_ne!(r.is_error, Some(true));
    assert_eq!(text(&r), "held: it will be typed when the agent stops");
    assert_eq!(text(&r), millhouse::mcp::HELD_TEXT);
}

#[tokio::test]
async fn mcp_message_agent_takes_images_as_base64() {
    use base64::Engine;
    let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
    let s = start_with_answerer().await;
    let c = connect(&s).await;
    let t = json_of(&call(&c, "create_ticket", new_ticket("a", "p")).await);
    let id = t["id"].as_str().unwrap();
    let bytes = millhouse::images::sample_png(3, 3, false);
    let png = b64(&bytes);
    let args = json!({"id": id, "text": "see", "images": [{"name": "s.png", "data": png}]});
    let r = call(&c, "message_agent", args).await;
    assert_eq!(json_of(&r), json!({"status": "queued"}));
    let last = s
        .store
        .get(id)
        .unwrap()
        .history
        .last()
        .unwrap()
        .text
        .clone();
    assert_eq!(
        last,
        format!("comment: FollowUp None [s.png image/png {}]", bytes.len())
    );
    // Not an image: refused before the runner.
    let args = json!({"id": id, "text": "see", "images": [{"data": b64(b"plain text")}]});
    let r = call(&c, "message_agent", args).await;
    assert_eq!(r.is_error, Some(true));
    assert_eq!(text(&r), "image 1: not a PNG, JPEG, GIF or WebP image");
}

#[tokio::test]
async fn mcp_message_agent_passes_mode_and_agent() {
    let s = start_with_answerer().await;
    let c = connect(&s).await;
    let t = json_of(&call(&c, "create_ticket", new_ticket("a", "p")).await);
    let id = t["id"].as_str().unwrap();
    let args = json!({"id": id, "text": "hi", "mode": "quick", "agent": "a6f2fde616f365df0"});
    let r = call(&c, "message_agent", args).await;
    assert_eq!(json_of(&r), json!({"status": "queued"}));
    call(&c, "message_agent", json!({"id": id, "text": "hi"})).await;
    let seen: Vec<String> = s
        .store
        .get(id)
        .unwrap()
        .history
        .iter()
        .filter(|h| h.text.starts_with("comment: "))
        .map(|h| h.text.clone())
        .collect();
    assert_eq!(
        seen,
        vec![
            "comment: Quick Some(\"a6f2fde616f365df0\")",
            "comment: FollowUp None"
        ]
    );
}

#[tokio::test]
async fn show_blocked_lists_tickets_that_need_you_with_their_question() {
    use millhouse::ticket::{Question, Status};
    let s = start().await;
    let c = connect(&s).await;
    let tools = tokio::time::timeout(WAIT, c.list_all_tools())
        .await
        .unwrap()
        .unwrap();
    let tool = tools.iter().find(|t| t.name == "show_blocked").unwrap();
    let about = tool.description.as_deref().unwrap_or("");
    assert!(
        about.contains("needs_you") && about.contains("question"),
        "{about}"
    );
    let t = json_of(&call(&c, "create_ticket", new_ticket("T", "p")).await);
    let id = t["id"].as_str().unwrap();
    s.store
        .set_status(id, Status::Working, None, "runner")
        .unwrap();
    let q = Question {
        text: "Which database?".into(),
        choices: vec!["sqlite".into()],
        step: "agent".into(),
        asked_at: time::OffsetDateTime::UNIX_EPOCH,
    };
    s.store.ask_if(id, Status::Working, q, "runner").unwrap();
    let b = json_of(&call(&c, "show_blocked", json!({})).await);
    assert_eq!(b.as_array().unwrap().len(), 1, "{b}");
    assert_eq!(b[0]["ticket"]["id"], id);
    assert_eq!(b[0]["question"], "Which database?");
}

async fn start_with_projects(gh_body: &str) -> Server {
    start_with_sync(gh_body, None).await
}

async fn start_with_sync(
    gh_body: &str,
    sync: Option<(millhouse::agent_setup::AgentSetup, Vec<String>)>,
) -> Server {
    use millhouse::config::Config;
    use millhouse::gh::Gh;
    use millhouse::http::router_with_projects;
    use millhouse::projects::Projects;
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::Builder::new().prefix("mh-").tempdir().unwrap();
    let store = Store::open(
        dir.path().join("tickets"),
        dir.path().join("ticket-numbers.toml"),
        LIMIT,
    )
    .unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let gh_path = home.join("gh");
    std::fs::write(&gh_path, format!("#!/bin/sh\n{gh_body}\n")).unwrap();
    std::fs::set_permissions(&gh_path, std::fs::Permissions::from_mode(0o755)).unwrap();
    let cfg: Config = toml::from_str(
        "tickets_dir = \"/unused\"\n[contexts.personal]\nrepo_url_template = \"https://github.com/acme/{project}.git\"\n",
    )
    .unwrap();
    let gh = Gh {
        program: gh_path,
        create_limit: Duration::from_secs(2),
        view_limit: Duration::from_secs(2),
    };
    let (changes, _) = broadcast::channel(16);
    // A running runner whose teardown answers Ok, so a removal can finish.
    let status = RunnerStatus::default();
    status.set_running();
    status.set_project_teardown(Some(std::sync::Arc::new(|_| Box::pin(async { Ok(()) }))));
    // An image flow that previews with code c0de and starts any confirmed answer.
    status.set_image_flow(Some(std::sync::Arc::new(|c| {
        Box::pin(async move {
            use millhouse::runner_state::{ImageCall, ImageFail};
            match c {
                ImageCall::Preview { project } => {
                    Ok(json!({"project": project, "confirm_code": "c0de"}))
                }
                ImageCall::Confirm { code, answer, .. } if code == "c0de" => {
                    Ok(json!({"started": true, "answer": answer}))
                }
                ImageCall::Confirm { .. } => Err(ImageFail::Invalid("preview again".into())),
            }
        })
    })));
    let mut projects =
        Projects::new(&home, store.clone(), &cfg, gh, changes.clone()).with_runner(status.clone());
    if let Some((setup, existing)) = sync {
        projects = projects
            .with_agent_setup(setup)
            .with_sandbox_lister(std::sync::Arc::new(move || {
                let existing = existing.clone();
                Box::pin(async move { Ok(existing) })
            }));
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = guard_host(
        router_with_projects(
            store.clone(),
            TOKEN.into(),
            dir.path().to_path_buf(),
            changes,
            HostPaths::default(),
            status,
            None,
            Some(projects),
        ),
        addr.port(),
    );
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Server {
        dir,
        store,
        addr,
        status: RunnerStatus::default(),
    }
}

#[tokio::test]
async fn create_and_list_projects_over_mcp() {
    let s = start_with_projects("exit 0").await;
    let c = connect(&s).await;
    let r = call(
        &c,
        "create_project",
        json!({"name": "foo", "context": "personal", "description": "A CLI"}),
    )
    .await;
    let v = json_of(&r);
    let id = v["ticket_id"].as_str().unwrap();
    assert_eq!(s.store.get(id).unwrap().history[0].actor, "agent");
    let l = json_of(&call(&c, "list_projects", json!({})).await);
    assert_eq!(l[0]["name"], "foo");
    assert_eq!(l[0]["context"], "personal");
    let a = json_of(
        &call(
            &c,
            "add_project",
            json!({"name": "bar", "context": "personal"}),
        )
        .await,
    );
    assert_eq!(a["project"]["name"], "bar");
}

#[tokio::test]
async fn toolchains_are_given_at_add_shown_in_the_list_and_set_by_a_tool() {
    let s = start_with_projects("exit 0").await;
    let c = connect(&s).await;
    json_of(
        &call(
            &c,
            "add_project",
            json!({"name": "bar", "context": "personal", "toolchains": ["zig"]}),
        )
        .await,
    );
    let l = json_of(&call(&c, "list_projects", json!({})).await);
    assert_eq!(l[0]["toolchains"][0]["id"], "zig");
    assert_eq!(l[0]["toolchains"][0]["state"], "home");
    let v = json_of(
        &call(
            &c,
            "set_toolchains",
            json!({"project": "bar", "toolchains": ["go", "c"]}),
        )
        .await,
    );
    assert_eq!(v["added"], json!(["go", "c"]));
    assert_eq!(v["removed"], json!(["zig"]));
    assert_eq!(v["next_run"], json!(["go"]));
    assert_eq!(v["needs_image"], json!(["c"]));
    let r = call(
        &c,
        "set_toolchains",
        json!({"project": "bar", "toolchains": ["cobol"]}),
    )
    .await;
    assert_eq!(r.is_error, Some(true));
    let r = call(
        &c,
        "set_toolchains",
        json!({"project": "nope", "toolchains": []}),
    )
    .await;
    assert_eq!(r.is_error, Some(true));
}

#[tokio::test]
async fn rebuild_project_image_previews_then_confirms_with_the_owners_answer() {
    let s = start_with_projects("exit 0").await;
    let c = connect(&s).await;
    let v = json_of(&call(&c, "rebuild_project_image", json!({"project": "bar"})).await);
    assert_eq!(v["confirm_code"], "c0de");
    let next = v["next"].as_str().unwrap();
    assert!(
        next.contains("show the whole Dockerfile and the answers to the owner"),
        "{next}"
    );
    let v = json_of(
        &call(
            &c,
            "rebuild_project_image",
            json!({"project": "bar", "answer": "build", "code": "c0de"}),
        )
        .await,
    );
    assert_eq!(v["started"], true);
    assert_eq!(v["answer"], "build");
    let r = call(
        &c,
        "rebuild_project_image",
        json!({"project": "bar", "code": "c0de"}),
    )
    .await;
    assert_eq!(r.is_error, Some(true));
    let r = call(
        &c,
        "rebuild_project_image",
        json!({"project": "bar", "answer": "build", "code": "bad"}),
    )
    .await;
    assert_eq!(r.is_error, Some(true));
}

#[tokio::test]
async fn remove_project_previews_then_removes() {
    let s = start_with_projects("exit 0").await;
    let c = connect(&s).await;
    call(
        &c,
        "add_project",
        json!({"name": "bar", "context": "personal"}),
    )
    .await;
    let v = json_of(&call(&c, "remove_project", json!({"name": "bar"})).await);
    let code = v["confirm_code"].as_str().unwrap().to_string();
    assert_eq!(
        v["next"],
        "show this to the owner; to remove it, call remove_project again with confirm set to \"bar\" and code set to \"<code>\""
            .replace("<code>", &code)
    );
    let r = call(&c, "remove_project", json!({"name": "bar", "code": code})).await;
    assert_eq!(r.is_error, Some(true));
    assert!(text(&r).contains("nothing was removed"), "{r:?}");
    let r = call(
        &c,
        "remove_project",
        json!({"name": "bar", "confirm": "bar", "code": code}),
    )
    .await;
    assert_ne!(r.is_error, Some(true), "{r:?}");
    let l = json_of(&call(&c, "list_projects", json!({})).await);
    assert!(
        l.as_array().unwrap().iter().all(|p| p["name"] != "bar"),
        "{l}"
    );
}

#[tokio::test]
async fn refresh_agent_setup_tool_is_listed_and_calls_projects() {
    use std::os::unix::fs::PermissionsExt;
    let d = tempfile::tempdir().unwrap();
    let osh = d.path().join("osh");
    std::fs::write(
        &osh,
        "#!/bin/sh\necho '{\"status\":\"applied\",\"applied\":[\"a\",\"b\",\"c\"]}'\n",
    )
    .unwrap();
    std::fs::set_permissions(&osh, std::fs::Permissions::from_mode(0o755)).unwrap();
    let setup =
        millhouse::agent_setup::AgentSetup::new(osh, Duration::from_secs(10), d.path().join("cwd"));
    let s = start_with_sync("exit 0", Some((setup, vec!["mh-p-bar".to_string()]))).await;
    let c = connect(&s).await;
    let tools = c.list_all_tools().await.unwrap();
    let t = tools
        .iter()
        .find(|t| t.name == "refresh_agent_setup")
        .unwrap();
    assert_eq!(
        t.description.as_deref(),
        Some(
            "Re-run the owner's Claude setup sync (skills, plugins, CLAUDE.md, tmux/git config) into the project's existing sandboxes. Takes minutes. A missing network policy is reported, not changed."
        )
    );
    json_of(
        &call(
            &c,
            "add_project",
            json!({"name": "bar", "context": "personal"}),
        )
        .await,
    );
    let v = json_of(&call(&c, "refresh_agent_setup", json!({"project": "bar"})).await);
    assert_eq!(v[0]["sandbox"], "mh-p-bar");
    assert_eq!(v[0]["message"], "agent setup applied (3 items)");
    let r = call(&c, "refresh_agent_setup", json!({"project": "nope"})).await;
    assert_eq!(r.is_error, Some(true));
}

#[tokio::test]
async fn create_project_collision_is_a_tool_error() {
    let s = start_with_projects("exit 0").await;
    let c = connect(&s).await;
    let args = json!({"name": "foo", "context": "personal", "description": "d"});
    json_of(&call(&c, "create_project", args.clone()).await);
    let r = call(&c, "create_project", args).await;
    assert_eq!(r.is_error, Some(true));
    assert!(text(&r).contains("foo"), "{}", text(&r));
}

#[tokio::test]
async fn projects_tools_without_the_service_are_tool_errors() {
    let s = start().await;
    let c = connect(&s).await;
    let r = call(&c, "list_projects", json!({})).await;
    assert_eq!(r.is_error, Some(true));
    assert!(text(&r).contains("not available"), "{}", text(&r));
}

/// A server whose MCP calls are noted in the returned recorder.
async fn start_with_calls() -> (Server, millhouse::mcp_calls::McpCalls) {
    let dir = tempfile::Builder::new().prefix("mh-").tempdir().unwrap();
    let store = Store::open(
        dir.path().join("tickets"),
        dir.path().join("ticket-numbers.toml"),
        LIMIT,
    )
    .unwrap();
    let (changes, _) = broadcast::channel(16);
    let calls = millhouse::mcp_calls::McpCalls::default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = guard_host(
        millhouse::http::router_with_calls(
            store.clone(),
            TOKEN.into(),
            dir.path().to_path_buf(),
            changes,
            HostPaths::default(),
            RunnerStatus::default(),
            None,
            None,
            None,
            None,
            1,
            calls.clone(),
        ),
        addr.port(),
    );
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (
        Server {
            dir,
            store,
            addr,
            status: RunnerStatus::default(),
        },
        calls,
    )
}

#[tokio::test]
async fn calls_are_recorded_for_create_get_and_failure() {
    let (s, calls) = start_with_calls().await;
    let c = connect(&s).await;
    let t = json_of(&call(&c, "create_ticket", new_ticket("A", "web")).await);
    let id = t["id"].as_str().unwrap().to_string();
    json_of(&call(&c, "get_ticket", json!({"id": id})).await);
    let r = call(&c, "get_ticket", json!({"id": "web/T-9999"})).await;
    assert_eq!(r.is_error, Some(true));

    let recent = calls.recent();
    assert_eq!(recent.len(), 3);
    // Newest first.
    assert_eq!(recent[0].tool, "get_ticket");
    assert_eq!(recent[0].ticket.as_deref(), Some("web/T-9999"));
    assert!(!recent[0].ok);
    assert_eq!(recent[0].error.as_deref(), Some(text(&r).as_str()));
    assert_eq!(recent[1].tool, "get_ticket");
    assert_eq!(recent[1].ticket.as_deref(), Some(id.as_str()));
    assert!(recent[1].ok);
    assert_eq!(recent[1].error, None);
    assert_eq!(recent[2].tool, "create_ticket");
    assert_eq!(recent[2].ticket.as_deref(), Some(id.as_str()));
    assert_eq!(id, "web/T-0001");
}

#[tokio::test]
async fn recorded_calls_never_hold_arguments() {
    let (s, calls) = start_with_calls().await;
    let c = connect(&s).await;
    let args = json!({"title": "A", "project": "web", "description": "SECRETWORD-0451"});
    json_of(&call(&c, "create_ticket", args).await);
    assert_eq!(calls.recent().len(), 1);
    let dump = serde_json::to_string(&calls.recent()).unwrap();
    assert!(!dump.contains("SECRETWORD-0451"), "{dump}");
}

#[tokio::test]
async fn a_missing_context_is_asked_for_then_added_by_the_second_call() {
    let s = start_with_projects("echo octo").await;
    let cfg = s.dir.path().join("home").join("config.toml");
    std::fs::write(
        &cfg,
        "tickets_dir = \"/unused\"\n[contexts.personal]\nrepo_url_template = \"https://github.com/acme/{project}.git\"\n",
    )
    .unwrap();
    let c = connect(&s).await;
    let args = json!({"name": "w1", "context": "work"});
    let r = call(&c, "add_project", args).await;
    assert_eq!(r.is_error, Some(true));
    assert_eq!(
        text(&r),
        "this computer has no \"work\" context yet. Ask the user for the repository URL pattern for work projects (suggest https://github.com/octo/{project}.git; owner from gh: octo), then call add_project again with repo_url_template set"
    );
    assert!(
        !std::fs::read_to_string(&cfg)
            .unwrap()
            .contains("[contexts.work]")
    );
    // a bad pattern is refused and nothing is written
    let bad = json!({"name": "w1", "context": "work", "repo_url_template": "nope"});
    let r = call(&c, "add_project", bad).await;
    assert_eq!(r.is_error, Some(true));
    assert!(text(&r).contains("repo_url_template"), "{}", text(&r));
    assert!(
        !std::fs::read_to_string(&cfg)
            .unwrap()
            .contains("[contexts.work]")
    );
    // the second call writes the table and adds the project
    let ok = json!({"name": "w1", "context": "work", "repo_url_template": "https://github.com/acme-work/{project}.git"});
    let v = json_of(&call(&c, "add_project", ok).await);
    assert_eq!(v["project"]["name"], "w1");
    assert!(
        v["note"]
            .as_str()
            .unwrap()
            .contains("added [contexts.work]"),
        "{v}"
    );
    let t = std::fs::read_to_string(&cfg).unwrap();
    assert!(
        t.contains("[contexts.work]") && t.contains("acme-work"),
        "{t}"
    );
    // an existing context is never changed: the argument is ignored, and said so
    let again = json!({"name": "w2", "context": "work", "repo_url_template": "https://example.com/other/{project}.git"});
    let v = json_of(&call(&c, "add_project", again).await);
    assert!(v["note"].as_str().unwrap().contains("ignored"), "{v}");
    assert_eq!(std::fs::read_to_string(&cfg).unwrap(), t);
}

#[tokio::test]
async fn create_project_asks_too_and_works_with_the_pattern() {
    let s = start_with_projects("echo octo").await;
    std::fs::write(
        s.dir.path().join("home").join("config.toml"),
        "tickets_dir = \"/unused\"\n[contexts.personal]\nrepo_url_template = \"https://github.com/acme/{project}.git\"\n",
    )
    .unwrap();
    let c = connect(&s).await;
    let r = call(
        &c,
        "create_project",
        json!({"name": "w3", "context": "work", "description": "d"}),
    )
    .await;
    assert_eq!(r.is_error, Some(true));
    assert!(
        text(&r).ends_with("then call create_project again with repo_url_template set"),
        "{}",
        text(&r)
    );
    let v = json_of(
        &call(
            &c,
            "create_project",
            json!({"name": "w3", "context": "work", "description": "d", "repo_url_template": "https://github.com/octo/{project}.git"}),
        )
        .await,
    );
    assert_eq!(v["project"]["name"], "w3");
    assert!(
        v["note"]
            .as_str()
            .unwrap()
            .contains("added [contexts.work]"),
        "{v}"
    );
}
