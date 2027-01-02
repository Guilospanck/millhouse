use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use millhouse::http::{guard_host, router, router_with_status};
use millhouse::runner_state::{Chat, RunnerStatus};
use millhouse::store::Store;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use tempfile::TempDir;
use tokio::sync::broadcast;
use tower::ServiceExt;

const TOKEN: &str = "test-token-0123456789abcdef";
const MIB: u64 = 1024 * 1024;

struct App {
    _dir: TempDir,
    store: Store,
    web: PathBuf,
    changes: broadcast::Sender<()>,
    app: Router,
}

fn app_with_limit(limit: u64) -> App {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(
        dir.path().join("tickets"),
        dir.path().join("ticket-numbers.toml"),
        limit,
    )
    .unwrap();
    let web = dir.path().join("web");
    std::fs::create_dir_all(web.join("assets")).unwrap();
    std::fs::write(web.join("index.html"), "<!doctype html><p>board</p>").unwrap();
    std::fs::write(web.join("assets/app.js"), "console.log(1)").unwrap();
    std::fs::write(dir.path().join("secret.txt"), "top secret").unwrap();
    let (changes, _) = broadcast::channel(16);
    let app = router(
        store.clone(),
        TOKEN.to_string(),
        web.clone(),
        changes.clone(),
        millhouse::mcp::HostPaths::default(),
    );
    App {
        _dir: dir,
        store,
        web,
        changes,
        app,
    }
}

fn app() -> App {
    app_with_limit(25 * MIB)
}

fn req(method: &str, uri: &str, body: Body) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
        .body(body)
        .unwrap()
}

fn json_req(method: &str, uri: &str, v: Value) -> Request<Body> {
    let mut r = req(method, uri, Body::from(v.to_string()));
    r.headers_mut()
        .insert(header::CONTENT_TYPE, "application/json".parse().unwrap());
    r
}

async fn send(app: &Router, r: Request<Body>) -> (StatusCode, Vec<u8>) {
    let res = app.clone().oneshot(r).await.unwrap();
    let status = res.status();
    let body = res.into_body().collect().await.unwrap().to_bytes().to_vec();
    (status, body)
}

async fn send_json(app: &Router, r: Request<Body>) -> (StatusCode, Value) {
    let (s, b) = send(app, r).await;
    let v = serde_json::from_slice(&b)
        .unwrap_or_else(|_| panic!("not JSON ({s}): {}", String::from_utf8_lossy(&b)));
    (s, v)
}

fn new_ticket() -> Value {
    json!({"title": "Fix login", "project": "web", "tags": ["auth"], "description": "It breaks.\n"})
}

async fn create(app: &Router) -> String {
    let (s, v) = send_json(app, json_req("POST", "/api/tickets", new_ticket())).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    v["id"].as_str().unwrap().to_string()
}

fn assert_error(v: &Value) {
    assert!(v["error"].is_string(), "expected error shape, got {v}");
}

/// An app whose store knows the registered projects: `web` (work) only.
fn registered_app() -> App {
    let a = app();
    let projects = a._dir.path().join("projects");
    std::fs::create_dir_all(&projects).unwrap();
    std::fs::write(
        projects.join("web.toml"),
        "context = \"work\"\ncreated_at = \"2026-11-21T10:00:00Z\"\n",
    )
    .unwrap();
    let store = Store::open(
        a._dir.path().join("registered"),
        a._dir.path().join("registered-numbers.toml"),
        25 * MIB,
    )
    .unwrap()
    .with_projects_dir(projects);
    let app = router(
        store.clone(),
        TOKEN.to_string(),
        a.web.clone(),
        a.changes.clone(),
        millhouse::mcp::HostPaths::default(),
    );
    App { store, app, ..a }
}

#[tokio::test]
async fn a_broken_counters_file_is_named_in_the_error() {
    let a = app();
    std::fs::write(a._dir.path().join("ticket-numbers.toml"), "web = [garbled").unwrap();
    let (s, v) = send_json(&a.app, json_req("POST", "/api/tickets", new_ticket())).await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{v}");
    let msg = v["error"].as_str().unwrap();
    assert!(msg.contains("ticket-numbers.toml"), "{msg}");
    // Only the file's name, never its folder.
    assert!(!msg.contains(a._dir.path().to_str().unwrap()), "{msg}");
}

#[tokio::test]
async fn create_and_patch_refuse_an_unknown_project() {
    let a = registered_app();
    let mut body = new_ticket();
    body["project"] = json!("nope");
    let (s, v) = send_json(&a.app, json_req("POST", "/api/tickets", body)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["error"], "no project named \"nope\"; add it first");
    // Names compare without regard to case; the registered spelling is kept.
    let mut body = new_ticket();
    body["project"] = json!("WEB");
    let (s, t) = send_json(&a.app, json_req("POST", "/api/tickets", body)).await;
    assert_eq!(s, StatusCode::CREATED, "{t}");
    assert_eq!(t["project"], "web");
    assert!(t.get("context").is_none(), "{t}");
    let id = t["id"].as_str().unwrap();
    let uri = format!("/api/tickets/{id}");
    let (s, v) = send_json(&a.app, json_req("PATCH", &uri, json!({"project": "nope"}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["error"], "no project named \"nope\"; add it first");
    // A ticket has no context field to send.
    let mut body = new_ticket();
    body["context"] = json!("work");
    let (s, _) = send_json(&a.app, json_req("POST", "/api/tickets", body)).await;
    assert!(s.is_client_error(), "{s}");
}

#[tokio::test]
async fn hand_edited_unknown_project_is_flagged_and_cannot_be_queued() {
    let a = registered_app();
    // A hand-made folder for a project that is not registered.
    std::fs::create_dir_all(a.store.dir().join("nope")).unwrap();
    std::fs::write(
        a.store.dir().join("nope/T-0001.md"),
        "+++\ntitle = \"t\"\n+++\n",
    )
    .unwrap();
    let (_, v) = send_json(&a.app, req("GET", "/api/tickets", Body::empty())).await;
    assert_eq!(
        v[0]["problems"],
        json!(["needs a project: no project named \"nope\""])
    );
    let (s, v) = send_json(
        &a.app,
        req("POST", "/api/tickets/nope/T-0001/queue", Body::empty()),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{v}");
    assert_eq!(v["error"], "no project named \"nope\"");
}

#[tokio::test]
async fn api_requires_bearer_token() {
    let a = app();
    let none = Request::get("/api/tickets").body(Body::empty()).unwrap();
    let (s, v) = send_json(&a.app, none).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_error(&v);

    for bad in [
        "Bearer wrong",
        "Bearer test-token-0123456789abcdeX",
        "Bearer test-token-0123456789abcde",
        TOKEN,
        "Basic dGVzdA==",
        "bearer",
    ] {
        let r = Request::get("/api/tickets")
            .header(header::AUTHORIZATION, bad)
            .body(Body::empty())
            .unwrap();
        let (s, v) = send_json(&a.app, r).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "{bad}");
        assert_error(&v);
    }

    let (s, v) = send_json(&a.app, req("GET", "/api/tickets", Body::empty())).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v, json!([]));
}

#[tokio::test]
async fn unknown_api_path_is_json_404_not_index() {
    let a = app();
    let (s, v) = send_json(&a.app, req("GET", "/api/nope", Body::empty())).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_error(&v);
}

#[tokio::test]
async fn create_get_list_round_trip() {
    let a = app();
    let id = create(&a.app).await;
    assert_eq!(id, "web/T-0001");

    let (s, t) = send_json(&a.app, req("GET", "/api/tickets/web/T-0001", Body::empty())).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(t["id"], "web/T-0001");
    assert_eq!(t["title"], "Fix login");
    assert_eq!(t["description"], "It breaks.\n");
    assert_eq!(t["status"], "backlog");
    assert_eq!(t["history"][0]["actor"], "owner");

    let (s, v) = send_json(&a.app, req("GET", "/api/tickets", Body::empty())).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v[0]["kind"], "ok");
    assert_eq!(v[0]["ticket"]["id"], "web/T-0001");

    let (_, v) = send_json(
        &a.app,
        req("GET", "/api/tickets?project=other", Body::empty()),
    )
    .await;
    assert_eq!(v, json!([]));
    let (_, v) = send_json(
        &a.app,
        req(
            "GET",
            "/api/tickets?project=web&tag=auth&status=backlog&priority=normal",
            Body::empty(),
        ),
    )
    .await;
    assert_eq!(v.as_array().unwrap().len(), 1);

    let (s, v) = send_json(
        &a.app,
        req("GET", "/api/tickets?status=bogus", Body::empty()),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert_error(&v);

    let (s, t) = send_json(
        &a.app,
        json_req(
            "PATCH",
            "/api/tickets/web/T-0001",
            json!({"title": "Fix logout", "priority": "high"}),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{t}");
    assert_eq!(t["title"], "Fix logout");
    assert_eq!(t["priority"], "high");
    assert_eq!(
        a.store.get("web/T-0001").unwrap().title.as_deref(),
        Some("Fix logout")
    );
}

#[tokio::test]
async fn invalid_create_is_400() {
    let a = app();
    let mut bad = new_ticket();
    bad["title"] = json!("  ");
    let (s, v) = send_json(&a.app, json_req("POST", "/api/tickets", bad)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert_error(&v);

    // Malformed JSON and a missing field are also JSON 400s, not axum's plain text.
    let mut r = req("POST", "/api/tickets", Body::from("{not json"));
    r.headers_mut()
        .insert(header::CONTENT_TYPE, "application/json".parse().unwrap());
    let (s, v) = send_json(&a.app, r).await;
    assert!(s.is_client_error(), "{s}");
    assert_error(&v);

    let (s, v) = send_json(
        &a.app,
        json_req("POST", "/api/tickets", json!({"title": "x"})),
    )
    .await;
    assert!(s.is_client_error(), "{s}");
    assert_error(&v);
    assert!(a.store.list(&Default::default()).is_empty());
}

#[tokio::test]
async fn unknown_ticket_is_404() {
    let a = app();
    for (m, uri) in [
        ("GET", "/api/tickets/web/T-0042"),
        ("POST", "/api/tickets/web/T-0042/queue"),
        ("GET", "/api/tickets/web/not-an-id"),
        ("GET", "/api/tickets/T-0042"),
    ] {
        let (s, v) = send_json(&a.app, req(m, uri, Body::empty())).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{m} {uri}");
        assert_error(&v);
    }
}

#[tokio::test]
async fn queue_of_flagged_ticket_is_400() {
    let a = app();
    std::fs::create_dir_all(a.store.dir().join("web")).unwrap();
    std::fs::write(a.store.dir().join("web/T-0007.md"), "+++\n+++\nbody\n").unwrap();
    let (s, v) = send_json(
        &a.app,
        req("POST", "/api/tickets/web/T-0007/queue", Body::empty()),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert_error(&v);
    assert!(
        v["error"].as_str().unwrap().contains("missing title"),
        "{v}"
    );

    let id = create(&a.app).await;
    let (s, t) = send_json(
        &a.app,
        req("POST", &format!("/api/tickets/{id}/queue"), Body::empty()),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(t["status"], "queued");
    let (s, t) = send_json(
        &a.app,
        req("POST", &format!("/api/tickets/{id}/unqueue"), Body::empty()),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(t["status"], "backlog");
}

#[tokio::test]
async fn status_and_comment_endpoints_update_history() {
    let a = app();
    let id = create(&a.app).await;
    let (s, t) = send_json(
        &a.app,
        json_req(
            "POST",
            &format!("/api/tickets/{id}/status"),
            json!({"status": "blocked", "note": "waiting on API"}),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{t}");
    assert_eq!(t["status"], "blocked");
    let last = t["history"].as_array().unwrap().last().unwrap().clone();
    assert_eq!(last["actor"], "owner");
    assert!(last["text"].as_str().unwrap().contains("waiting on API"));

    let (s, t) = send_json(
        &a.app,
        json_req(
            "POST",
            &format!("/api/tickets/{id}/comments"),
            json!({"text": "looked at it"}),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{t}");
    let last = t["history"].as_array().unwrap().last().unwrap().clone();
    assert_eq!(last["text"], "comment: looked at it");
    assert_eq!(a.store.get(&id).unwrap().history.len(), 3);

    let (s, v) = send_json(
        &a.app,
        json_req(
            "POST",
            &format!("/api/tickets/{id}/comments"),
            json!({"text": " "}),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert_error(&v);
}

#[tokio::test]
async fn upload_download_delete_attachment() {
    let a = app();
    let id = create(&a.app).await;
    let uri = format!("/api/tickets/{id}/attachments?name=shot.png");
    let (s, v) = send_json(&a.app, req("POST", &uri, Body::from(vec![1u8, 2, 3]))).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    assert_eq!(v["name"], "shot.png");
    assert_eq!(v["size"], 3);

    let res = a
        .app
        .clone()
        .oneshot(req(
            "GET",
            &format!("/api/tickets/{id}/attachments/shot.png"),
            Body::empty(),
        ))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()[header::CONTENT_TYPE], "image/png");
    assert_eq!(res.headers()["x-content-type-options"], "nosniff");
    assert!(
        res.headers()[header::CONTENT_DISPOSITION]
            .to_str()
            .unwrap()
            .starts_with("attachment")
    );
    let body = res.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(&body[..], &[1u8, 2, 3]);

    let (s, _) = send(
        &a.app,
        req(
            "DELETE",
            &format!("/api/tickets/{id}/attachments/shot.png"),
            Body::empty(),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert!(a.store.get(&id).unwrap().attachments.is_empty());
    let (s, v) = send_json(
        &a.app,
        req(
            "GET",
            &format!("/api/tickets/{id}/attachments/shot.png"),
            Body::empty(),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_error(&v);
}

#[tokio::test]
async fn download_refuses_symlinked_attachment() {
    let a = app();
    let id = create(&a.app).await;
    let uri = format!("/api/tickets/{id}/attachments?name=a.txt");
    let (s, _) = send(&a.app, req("POST", &uri, Body::from("ok"))).await;
    assert_eq!(s, StatusCode::CREATED);
    let file = a.store.dir().join(format!("{id}.attachments/a.txt"));
    std::fs::remove_file(&file).unwrap();
    std::os::unix::fs::symlink(a._dir.path().join("secret.txt"), &file).unwrap();
    let (s, b) = send(
        &a.app,
        req(
            "GET",
            &format!("/api/tickets/{id}/attachments/a.txt"),
            Body::empty(),
        ),
    )
    .await;
    assert!(s.is_client_error(), "{s}");
    assert!(!String::from_utf8_lossy(&b).contains("top secret"));
    let v: Value = serde_json::from_slice(&b).unwrap();
    assert_error(&v);
    // No absolute paths in error messages.
    assert!(
        !v["error"]
            .as_str()
            .unwrap()
            .contains(a._dir.path().to_str().unwrap())
    );
}

#[tokio::test]
async fn download_refuses_symlinked_attachments_folder() {
    let a = app();
    let id = create(&a.app).await;
    let uri = format!("/api/tickets/{id}/attachments?name=secret.txt");
    let (s, _) = send(&a.app, req("POST", &uri, Body::from("ok"))).await;
    assert_eq!(s, StatusCode::CREATED);
    let folder = a.store.dir().join(format!("{id}.attachments"));
    std::fs::remove_dir_all(&folder).unwrap();
    std::os::unix::fs::symlink(a._dir.path(), &folder).unwrap();
    let (s, b) = send(
        &a.app,
        req(
            "GET",
            &format!("/api/tickets/{id}/attachments/secret.txt"),
            Body::empty(),
        ),
    )
    .await;
    assert!(s.is_client_error(), "{s}");
    let text = String::from_utf8_lossy(&b);
    assert!(!text.contains("top secret"));
    assert!(!text.contains(a._dir.path().to_str().unwrap()), "{text}");
}

#[tokio::test]
async fn upload_over_limit_is_413_and_not_stored() {
    let a = app_with_limit(MIB);
    let id = create(&a.app).await;
    let uri = format!("/api/tickets/{id}/attachments?name=big.bin");

    let (s, v) = send_json(
        &a.app,
        req("POST", &uri, Body::from(vec![0u8; (MIB + 1) as usize])),
    )
    .await;
    assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE);
    assert_error(&v);

    // Far over the limit, sent as a stream without a length: rejected, not buffered.
    let chunks = (0..8).map(|_| Ok::<_, std::io::Error>(vec![0u8; MIB as usize]));
    let body = Body::from_stream(tokio_stream::iter(chunks));
    let (s, v) = send_json(&a.app, req("POST", &uri, body)).await;
    assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE);
    assert_error(&v);

    assert!(a.store.get(&id).unwrap().attachments.is_empty());
    let folder = a.store.dir().join(format!("{id}.attachments"));
    assert!(!folder.join("big.bin").exists());

    // Exactly at the limit is fine.
    let (s, _) = send(
        &a.app,
        req("POST", &uri, Body::from(vec![0u8; MIB as usize])),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED);
}

#[tokio::test]
async fn upload_larger_than_2mb_works_when_limit_allows() {
    let a = app_with_limit(25 * MIB);
    let id = create(&a.app).await;
    let uri = format!("/api/tickets/{id}/attachments?name=video.bin");
    let (s, v) = send_json(
        &a.app,
        req("POST", &uri, Body::from(vec![7u8; 3 * MIB as usize])),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    assert_eq!(v["size"], 3 * MIB);
}

#[tokio::test]
async fn json_routes_keep_default_body_limit() {
    let a = app_with_limit(25 * MIB);
    let id = create(&a.app).await;
    let big = "x".repeat(3 * MIB as usize);
    let (s, v) = send_json(
        &a.app,
        json_req(
            "POST",
            &format!("/api/tickets/{id}/comments"),
            json!({ "text": big }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE);
    assert_error(&v);
}

#[tokio::test]
async fn traversal_name_is_400_on_all_attachment_routes() {
    let a = app();
    let id = create(&a.app).await;
    for name in ["..%2Fsecret.txt", "%2E%2E", ".hidden", "a%2Fb", "a%5Cb"] {
        let (s, v) = send_json(
            &a.app,
            req(
                "POST",
                &format!("/api/tickets/{id}/attachments?name={name}"),
                Body::from("x"),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "upload {name}");
        assert_error(&v);
        for m in ["GET", "DELETE"] {
            let (s, v) = send_json(
                &a.app,
                req(
                    m,
                    &format!("/api/tickets/{id}/attachments/{name}"),
                    Body::empty(),
                ),
            )
            .await;
            assert_eq!(s, StatusCode::BAD_REQUEST, "{m} {name}");
            assert_error(&v);
        }
    }
    let (s, v) = send_json(
        &a.app,
        req(
            "POST",
            &format!("/api/tickets/{id}/attachments"),
            Body::from("x"),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "missing name");
    assert_error(&v);
}

#[tokio::test]
async fn static_index_served_without_token() {
    let a = app();
    for uri in ["/", "/board/T-0001"] {
        let (s, b) = send(&a.app, Request::get(uri).body(Body::empty()).unwrap()).await;
        assert_eq!(s, StatusCode::OK, "{uri}");
        assert!(String::from_utf8_lossy(&b).contains("board"), "{uri}");
    }
    let (s, b) = send(
        &a.app,
        Request::get("/assets/app.js").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(b, b"console.log(1)");
    assert!(a.web.join("index.html").exists());
}

#[tokio::test]
async fn static_never_serves_outside_web_dir() {
    let a = app();
    for uri in [
        "/../secret.txt",
        "/%2e%2e/secret.txt",
        "/assets/../../secret.txt",
        "/%2e%2e%2fsecret.txt",
        "/..%5csecret.txt",
    ] {
        let (_, b) = send(&a.app, Request::get(uri).body(Body::empty()).unwrap()).await;
        assert!(
            !String::from_utf8_lossy(&b).contains("top secret"),
            "{uri} leaked a file outside web_dir"
        );
    }
}

#[tokio::test]
async fn events_stream_sends_changed_when_the_runner_moves_to_a_step() {
    let (app, status) = app_with_runner();
    let res = app
        .app
        .clone()
        .oneshot(req("GET", "/api/events", Body::empty()))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    status.set_step(
        "T-1",
        millhouse::runner_state::StepProgress {
            step: "agent".into(),
            index: 2,
            total: 5,
            attempt: 1,
            ..Default::default()
        },
    );
    let mut body = res.into_body();
    let frame = tokio::time::timeout(std::time::Duration::from_secs(2), body.frame())
        .await
        .expect("no event within 2 s of a step change")
        .unwrap()
        .unwrap();
    let text = String::from_utf8(frame.into_data().unwrap().to_vec()).unwrap();
    assert!(text.contains("event: changed"), "{text}");
}

#[tokio::test]
async fn events_stream_sends_changed() {
    let a = app();
    let res = a
        .app
        .clone()
        .oneshot(req("GET", "/api/events", Body::empty()))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert!(
        res.headers()[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("text/event-stream")
    );
    a.changes.send(()).unwrap();
    let mut body = res.into_body();
    let frame = tokio::time::timeout(std::time::Duration::from_secs(2), body.frame())
        .await
        .expect("no event within 2 s")
        .unwrap()
        .unwrap();
    let text = String::from_utf8(frame.into_data().unwrap().to_vec()).unwrap();
    assert!(text.contains("event: changed"), "{text}");

    let none = Request::get("/api/events").body(Body::empty()).unwrap();
    let (s, _) = send(&a.app, none).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
}

fn with_host(mut r: Request<Body>, host: &str) -> Request<Body> {
    r.headers_mut().insert(header::HOST, host.parse().unwrap());
    r
}

#[tokio::test]
async fn foreign_host_header_is_403() {
    let a = app();
    let guarded = guard_host(a.app.clone(), 7878);
    for host in ["127.0.0.1:7878", "localhost:7878"] {
        let (s, _) = send(
            &guarded,
            with_host(req("GET", "/api/tickets", Body::empty()), host),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{host}");
        let (s, _) = send(
            &guarded,
            with_host(Request::get("/").body(Body::empty()).unwrap(), host),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{host}");
    }
    for host in [
        "evil.example:7878",
        "127.0.0.1:9999",
        "127.0.0.1",
        "localhost",
        "127.0.0.1.evil.example:7878",
        "localhost:7878.evil",
    ] {
        for r in [
            req("GET", "/api/tickets", Body::empty()),
            Request::get("/").body(Body::empty()).unwrap(),
        ] {
            let (s, v) = send_json(&guarded, with_host(r, host)).await;
            assert_eq!(s, StatusCode::FORBIDDEN, "{host}");
            assert_error(&v);
        }
    }
    // No Host at all is refused too.
    let (s, _) = send(&guarded, req("GET", "/api/tickets", Body::empty())).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn bearer_scheme_is_case_insensitive() {
    let a = app();
    for scheme in ["bearer", "BEARER", "Bearer"] {
        let r = Request::builder()
            .uri("/api/tickets")
            .header(header::AUTHORIZATION, format!("{scheme} {TOKEN}"))
            .body(Body::empty())
            .unwrap();
        let (st, _) = send(&a.app, r).await;
        assert_eq!(st, StatusCode::OK, "{scheme}");
    }
    let r = Request::builder()
        .uri("/api/tickets")
        .header(header::AUTHORIZATION, format!("bearer {TOKEN}x"))
        .body(Body::empty())
        .unwrap();
    let (st, _) = send(&a.app, r).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn runner_status_requires_token_and_reports_reason() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(
        dir.path().join("tickets"),
        dir.path().join("ticket-numbers.toml"),
        1024,
    )
    .unwrap();
    let web = dir.path().join("web");
    std::fs::create_dir_all(&web).unwrap();
    std::fs::write(web.join("index.html"), "x").unwrap();
    let (changes, _) = broadcast::channel(16);
    let status = RunnerStatus::default();
    let app = router_with_status(
        store,
        TOKEN.to_string(),
        web,
        changes,
        millhouse::mcp::HostPaths::default(),
        status.clone(),
    );
    let no_auth = Request::builder()
        .uri("/api/runner")
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(&app, no_auth).await.0, StatusCode::UNAUTHORIZED);
    let (s, v) = send_json(&app, req("GET", "/api/runner", Body::empty())).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(
        v,
        json!({"running": false, "reason": "not started", "tickets": [], "paused": [], "chat": {}, "claude_tokens": {}})
    );
    status.set_running();
    let (_, v) = send_json(&app, req("GET", "/api/runner", Body::empty())).await;
    assert_eq!(
        v,
        json!({"running": true, "reason": null, "tickets": [], "paused": [], "chat": {}, "claude_tokens": {}})
    );
}

#[tokio::test]
async fn runner_status_lists_ticket_steps() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(
        dir.path().join("tickets"),
        dir.path().join("ticket-numbers.toml"),
        1024,
    )
    .unwrap();
    let web = dir.path().join("web");
    std::fs::create_dir_all(&web).unwrap();
    std::fs::write(web.join("index.html"), "x").unwrap();
    let (changes, _) = broadcast::channel(16);
    let status = RunnerStatus::default();
    let app = router_with_status(
        store,
        TOKEN.to_string(),
        web,
        changes,
        millhouse::mcp::HostPaths::default(),
        status.clone(),
    );
    status.set_running();
    status.set_step(
        "b-2",
        millhouse::runner_state::StepProgress {
            step: "cargo test".into(),
            index: 6,
            total: 7,
            attempt: 2,
            spent_usd: 0.0,
            waiting_until: None,
            question: None,
            ..Default::default()
        },
    );
    let (_, v) = send_json(&app, req("GET", "/api/runner", Body::empty())).await;
    assert_eq!(
        v,
        json!({"running": true, "reason": null, "paused": [], "chat": {}, "claude_tokens": {}, "tickets": [
            {"id": "b-2", "step": "cargo test", "index": 6, "total": 7, "attempt": 2,
             "spent_usd": 0.0, "waiting_until": null,
             "job": null, "claude": false, "waiting": null,
             "steering": false, "held": false, "ready": null,
             "run_start": "", "steps": []}
        ]})
    );
}

#[tokio::test]
async fn runner_status_lists_claude_tokens_and_the_owner_can_check_again() {
    use millhouse::claude_login::{TokenHealth, TokenState};
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(
        dir.path().join("tickets"),
        dir.path().join("ticket-numbers.toml"),
        1024,
    )
    .unwrap();
    let web = dir.path().join("web");
    std::fs::create_dir_all(&web).unwrap();
    std::fs::write(web.join("index.html"), "x").unwrap();
    let (changes, _) = broadcast::channel(16);
    let status = RunnerStatus::default();
    let app = router_with_status(
        store,
        TOKEN.to_string(),
        web,
        changes,
        millhouse::mcp::HostPaths::default(),
        status.clone(),
    );
    status.set_claude_token(
        "claude-code",
        TokenHealth {
            state: TokenState::Bad,
            checked_at: Some(time::OffsetDateTime::UNIX_EPOCH),
            reason: "401".into(),
            warn: false,
        },
    );
    let (_, v) = send_json(&app, req("GET", "/api/runner", Body::empty())).await;
    assert_eq!(
        v["claude_tokens"],
        json!({"claude-code": {"state": "bad", "checked_at": "1970-01-01T00:00:00Z", "reason": "401", "warn": true}})
    );
    let check = |body: &str| {
        let mut r = req(
            "POST",
            "/api/claude-token/check",
            Body::from(body.to_string()),
        );
        r.headers_mut()
            .insert(header::CONTENT_TYPE, "application/json".parse().unwrap());
        r
    };
    // No runner, no check.
    let (s, v) = send_json(&app, check(r#"{"provider":"claude-code"}"#)).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    let asked = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let a = asked.clone();
    let st = status.clone();
    status.set_token_checker(Some(Arc::new(move |p| {
        a.lock().unwrap().push(p.clone());
        let st = st.clone();
        Box::pin(async move {
            let h = TokenHealth {
                state: TokenState::Ok,
                checked_at: Some(time::OffsetDateTime::UNIX_EPOCH),
                reason: "OK".into(),
                warn: false,
            };
            st.set_claude_token(&p, h.clone());
            h
        })
    })));
    let (s, v) = send_json(&app, check(r#"{"provider":"claude-code"}"#)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        v,
        json!({"state": "ok", "checked_at": "1970-01-01T00:00:00Z", "reason": "OK", "warn": false})
    );
    // The provider may be left out: the Claude one.
    let (s, _) = send_json(&app, check("{}")).await;
    assert_eq!(s, StatusCode::OK);
    // Only the Claude provider is checked.
    let (s, v) = send_json(&app, check(r#"{"provider":"npm"}"#)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let (s, _) = send_json(&app, check(r#"{"provider":"claude-code","x":1}"#)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = send_json(
        &app,
        check(&format!(r#"{{"provider":"{}"}}"#, "a".repeat(5000))),
    )
    .await;
    assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(*asked.lock().unwrap(), ["claude-code", "claude-code"]);
    let (_, v) = send_json(&app, req("GET", "/api/runner", Body::empty())).await;
    assert_eq!(v["claude_tokens"]["claude-code"]["state"], "ok");
}

#[tokio::test]
async fn a_pasted_claude_token_goes_to_the_runner_and_never_comes_back() {
    use millhouse::claude_login::{TokenHealth, TokenState, TokenStoreError};
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(
        dir.path().join("tickets"),
        dir.path().join("ticket-numbers.toml"),
        1024,
    )
    .unwrap();
    let web = dir.path().join("web");
    std::fs::create_dir_all(&web).unwrap();
    std::fs::write(web.join("index.html"), "x").unwrap();
    let (changes, _) = broadcast::channel(16);
    let status = RunnerStatus::default();
    let app = router_with_status(
        store,
        TOKEN.to_string(),
        web,
        changes,
        millhouse::mcp::HostPaths::default(),
        status.clone(),
    );
    let paste = |body: &str| {
        let mut r = req("POST", "/api/claude-token", Body::from(body.to_string()));
        r.headers_mut()
            .insert(header::CONTENT_TYPE, "application/json".parse().unwrap());
        r
    };
    let body = r#"{"provider":"claude-code","token":"tok-test-value"}"#;
    // No runner, nothing stored.
    let (s, v) = send_json(&app, paste(body)).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    let seen = Arc::new(std::sync::Mutex::new(Vec::<(String, String)>::new()));
    let unchecked = Arc::new(std::sync::Mutex::new(Vec::<bool>::new()));
    let (sn, un) = (seen.clone(), unchecked.clone());
    status.set_token_storer(Some(Arc::new(move |p, t, force| {
        sn.lock().unwrap().push((p.clone(), t.expose().to_string()));
        un.lock().unwrap().push(force);
        Box::pin(async move {
            match t.expose() {
                "tok-refused" => Err(TokenStoreError::Failed("osh refused it".into())),
                "tok-invalid" => Err(TokenStoreError::Invalid("not a token".into())),
                "tok-bad" => Err(TokenStoreError::Refused(
                    "this token was refused by Claude: 401".into(),
                )),
                "tok-offline" if !force => Err(TokenStoreError::Unchecked(
                    "could not check the token: offline".into(),
                )),
                _ => Ok(TokenHealth {
                    state: TokenState::Ok,
                    checked_at: None,
                    reason: "OK".into(),
                    warn: false,
                }),
            }
        })
    })));
    let (s, v) = send_json(&app, paste(body)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        (v["state"].as_str(), v["reason"].as_str()),
        (Some("ok"), Some("OK"))
    );
    assert!(!v.to_string().contains("tok-test-value"));
    // The provider may be left out: the Claude one.
    let (s, _) = send_json(&app, paste(r#"{"token":"tok-test-value"}"#)).await;
    assert_eq!(s, StatusCode::OK);
    let (s, v) = send_json(&app, paste(r#"{"token":"tok-invalid"}"#)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    // A copy off a wrapped screen (spaces, line breaks, a frame's bars) is stored cleaned.
    let (s, v) = send_json(&app, paste("{\"token\":\"tok-te st\\n │-va\\r\\nlue\"}")).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(seen.lock().unwrap().last().unwrap().1, "tok-test-value");
    let (s, v) = send_json(&app, paste(r#"{"token":"tok-refused"}"#)).await;
    assert_eq!(s, StatusCode::BAD_GATEWAY, "{v}");
    assert_eq!(v["error"], "osh refused it");
    // The pre-check: refused by Claude is 422, could not tell is 424, and `unchecked`
    // (store anyway) reaches the runner.
    let (s, v) = send_json(&app, paste(r#"{"token":"tok-bad"}"#)).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    assert_eq!(v["error"], "this token was refused by Claude: 401");
    let (s, v) = send_json(&app, paste(r#"{"token":"tok-offline"}"#)).await;
    assert_eq!(s, StatusCode::FAILED_DEPENDENCY, "{v}");
    assert_eq!(v["error"], "could not check the token: offline");
    let (s, v) = send_json(&app, paste(r#"{"token":"tok-offline","unchecked":true}"#)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        unchecked.lock().unwrap().iter().filter(|u| **u).count(),
        1,
        "only the store anyway is unchecked"
    );
    // Unknown fields, a missing token, and a body over 4096 bytes are refused.
    let (s, _) = send_json(&app, paste(r#"{"token":"tok-x","x":1}"#)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = send_json(&app, paste(r#"{"provider":"claude-code"}"#)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    // A refused body never echoes the token.
    for bad in [
        r#"{"token":"tok-test-value","x":1}"#,
        r#"{"token":["tok-test-value"]}"#,
        r#"{"token":"tok-test-value""#,
    ] {
        let (s, v) = send_json(&app, paste(bad)).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad}");
        assert!(!v.to_string().contains("tok-test-value"), "{v}");
    }
    let (s, _) = send_json(
        &app,
        paste(&format!(r#"{{"token":"{}"}}"#, "a".repeat(5000))),
    )
    .await;
    assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(seen.lock().unwrap().len(), 8);
    assert_eq!(
        seen.lock().unwrap()[0],
        ("claude-code".into(), "tok-test-value".into())
    );
    // The token route needs the server token like all of `/api`.
    let mut r = paste(body);
    r.headers_mut().remove(header::AUTHORIZATION);
    assert_eq!(send(&app, r).await.0, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn runner_status_lists_chat() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(
        dir.path().join("tickets"),
        dir.path().join("ticket-numbers.toml"),
        1024,
    )
    .unwrap();
    let web = dir.path().join("web");
    std::fs::create_dir_all(&web).unwrap();
    std::fs::write(web.join("index.html"), "x").unwrap();
    let (changes, _) = broadcast::channel(16);
    let status = RunnerStatus::default();
    let app = router_with_status(
        store,
        TOKEN.to_string(),
        web,
        changes,
        millhouse::mcp::HostPaths::default(),
        status.clone(),
    );
    status.set_running();
    status.set_chat(
        "T-1",
        Some(Chat {
            session: true,
            session_id: Some("4f1c-sess".into()),
            ..Chat::default()
        }),
    );
    let (_, v) = send_json(&app, req("GET", "/api/runner", Body::empty())).await;
    assert_eq!(v["chat"]["T-1"]["session"], json!(true));
    // the kept session's id
    assert_eq!(v["chat"]["T-1"]["session_id"], json!("4f1c-sess"));
    assert_eq!(v["chat"]["T-1"]["queued"], json!([]));
}

#[tokio::test]
async fn runner_status_lists_pauses_and_spend() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(
        dir.path().join("tickets"),
        dir.path().join("ticket-numbers.toml"),
        1024,
    )
    .unwrap();
    let web = dir.path().join("web");
    std::fs::create_dir_all(&web).unwrap();
    std::fs::write(web.join("index.html"), "x").unwrap();
    let (changes, _) = broadcast::channel(16);
    let status = RunnerStatus::default();
    let app = router_with_status(
        store,
        TOKEN.to_string(),
        web,
        changes,
        millhouse::mcp::HostPaths::default(),
        status.clone(),
    );
    status.set_running();
    let until = time::macros::datetime!(2099-11-20 15:30:00 UTC);
    status.set_pause("ctx-a", until);
    status.set_step(
        "b-3",
        millhouse::runner_state::StepProgress {
            step: "agent".into(),
            index: 1,
            total: 3,
            attempt: 1,
            spent_usd: 1.5,
            waiting_until: Some(until),
            question: None,
            ..Default::default()
        },
    );
    let (_, v) = send_json(&app, req("GET", "/api/runner", Body::empty())).await;
    assert_eq!(
        v,
        json!({"running": true, "reason": null,
            "chat": {}, "claude_tokens": {}, "paused": [{"context": "ctx-a", "until": "2099-11-20T15:30:00Z"}],
            "tickets": [{"id": "b-3", "step": "agent", "index": 1, "total": 3, "attempt": 1,
                "spent_usd": 1.5, "waiting_until": "2099-11-20T15:30:00Z",
                "job": null, "claude": false, "waiting": null,
                "steering": false, "held": false, "ready": null,
             "run_start": "", "steps": []}]})
    );
}

/// A fake runner: answers `ticket` for any text; refuses like the real one for the rest.
fn fake_answerer(store: Store) -> millhouse::runner_state::Answerer {
    use millhouse::runner::AnswerError;
    std::sync::Arc::new(move |id: String, text: String| {
        let store = store.clone();
        Box::pin(async move {
            if text.trim().is_empty() {
                return Err(AnswerError::Empty);
            }
            if text.chars().count() > 4000 {
                return Err(AnswerError::TooLong);
            }
            let t = store
                .get(&id)
                .map_err(|e| AnswerError::Store(e.to_string()))?;
            match t.status {
                millhouse::ticket::Status::Backlog => Err(AnswerError::NotWaiting),
                _ => Ok(t),
            }
        })
    })
}

/// A fake runner messenger: checks like the real one; answers by the ticket's title
/// (`sent`, `queued`, `started`, `held`, `done`), else no session. Each message it takes is
/// noted on the ticket as `mode agent`.
fn fake_messenger(store: Store) -> millhouse::runner_state::Messenger {
    use millhouse::images::{MessageError, Sent};
    std::sync::Arc::new(move |id: String, m: millhouse::runner_state::Message| {
        let store = store.clone();
        Box::pin(async move {
            if m.text.trim().is_empty() && m.images.is_empty() {
                return Err(MessageError::Empty);
            }
            if m.text.chars().count() > 4000 {
                return Err(MessageError::TooLong);
            }
            if m.agent.as_deref().is_some_and(|a| a.contains(' ')) {
                return Err(MessageError::BadAgent);
            }
            let t = store
                .get(&id)
                .map_err(|e| MessageError::Store(e.to_string()))?;
            let mut seen = format!("{:?} {:?}", m.mode, m.agent);
            for i in &m.images {
                seen.push_str(&format!(" [{} {} {}]", i.name, i.media_type, i.data.len()));
            }
            store
                .comment(&id, &seen, "owner")
                .map_err(|e| MessageError::Store(e.to_string()))?;
            match t.title.as_deref() {
                Some("sent") => Ok(Sent::Sent),
                Some("queued") => Ok(Sent::Queued),
                Some("started") => Ok(Sent::Started),
                Some("held") => Ok(Sent::Held),
                Some("done") => Err(MessageError::Done),
                _ => Err(MessageError::NoSession),
            }
        })
    })
}

/// A fake hand-back: by the ticket's title (`typed`, `cleared`, `done`), else no session.
fn fake_hand_backer(store: Store) -> millhouse::runner_state::HandBacker {
    use millhouse::runner::{HandBack, HandBackError};
    std::sync::Arc::new(move |id: String| {
        let store = store.clone();
        Box::pin(async move {
            let t = store
                .get(&id)
                .map_err(|e| HandBackError::Store(e.to_string()))?;
            match t.title.as_deref() {
                Some("typed") => Ok(HandBack::Typed),
                Some("cleared") => Ok(HandBack::Cleared),
                Some("done") => Err(HandBackError::Done),
                Some("removing") => Err(HandBackError::Removing("p".into())),
                _ => Err(HandBackError::NoSession),
            }
        })
    })
}

/// A fake switch: each call is noted on the ticket as `ask_before <on>`; a ticket titled
/// `removing` is refused as the runner refuses a project being removed.
fn fake_ask_before(store: Store) -> millhouse::runner_state::AskBeforeSetter {
    std::sync::Arc::new(move |id: String, on: bool| {
        let store = store.clone();
        Box::pin(async move {
            use millhouse::runner::HandBackError;
            let t = store
                .get(&id)
                .map_err(|e| HandBackError::Store(e.to_string()))?;
            if t.title.as_deref() == Some("removing") {
                return Err(HandBackError::Removing("p".into()));
            }
            store
                .comment(&id, &format!("ask_before {on}"), "owner")
                .map(|_| ())
                .map_err(|e| millhouse::runner::HandBackError::Store(e.to_string()))
        })
    })
}

/// A fake session start: by the ticket's title (`found`, `done`), else no session.
fn fake_sessioner(store: Store) -> millhouse::runner_state::Sessioner {
    use millhouse::runner::HandBackError;
    std::sync::Arc::new(move |id: String, _start: bool| {
        let store = store.clone();
        Box::pin(async move {
            let t = store
                .get(&id)
                .map_err(|e| HandBackError::Store(e.to_string()))?;
            match t.title.as_deref() {
                // The runner names the tmux session by the flat form.
                Some("found") => {
                    let flat = id.parse::<millhouse::ticket_id::TicketId>().unwrap().flat();
                    Ok(("mh-p-app".to_string(), flat))
                }
                Some("done") => Err(HandBackError::Done),
                Some("removing") => Err(HandBackError::Removing("p".into())),
                _ => Err(HandBackError::NoSession),
            }
        })
    })
}

/// A fake pane image keeper: refuses by the ticket's title (`done` → 409), else writes
/// the image under `share` as the runner does and answers its sandbox path.
fn fake_pane_imager(store: Store, share: PathBuf) -> millhouse::runner_state::PaneImager {
    use millhouse::images::MessageError;
    std::sync::Arc::new(move |id: String, image: millhouse::images::NewImage| {
        let (store, share) = (store.clone(), share.clone());
        Box::pin(async move {
            let t = store
                .get(&id)
                .map_err(|e| MessageError::Store(e.to_string()))?;
            if t.title.as_deref() == Some("done") {
                return Err(MessageError::Done);
            }
            if t.title.as_deref() == Some("no-project") {
                return Err(MessageError::Unsent(
                    "needs a project: no project named \"p\"".into(),
                ));
            }
            let dir = share.join(&id).join("pane");
            std::fs::create_dir_all(&dir).map_err(|e| MessageError::Store(e.to_string()))?;
            let name = format!("1.{}", millhouse::images::image_ext(image.media_type));
            std::fs::write(dir.join(&name), &image.data)
                .map_err(|e| MessageError::Store(e.to_string()))?;
            Ok(format!("/sandbox/attachments/{id}/pane/{name}"))
        })
    })
}

fn app_with_runner() -> (App, RunnerStatus) {
    let a = app();
    let status = RunnerStatus::default();
    status.set_running();
    status.set_answerer(Some(fake_answerer(a.store.clone())));
    status.set_messenger(Some(fake_messenger(a.store.clone())));
    status.set_hand_backer(Some(fake_hand_backer(a.store.clone())));
    status.set_ask_before_setter(Some(fake_ask_before(a.store.clone())));
    status.set_sessioner(Some(fake_sessioner(a.store.clone())));
    status.set_pane_imager(Some(fake_pane_imager(
        a.store.clone(),
        a._dir.path().join("share"),
    )));
    let app = router_with_status(
        a.store.clone(),
        TOKEN.to_string(),
        a.web.clone(),
        a.changes.clone(),
        millhouse::mcp::HostPaths::default(),
        status.clone(),
    );
    (App { app, ..a }, status)
}

fn mk_ticket(app: &App) -> String {
    mk_titled(app, "t")
}

fn mk_titled(app: &App, title: &str) -> String {
    app.store
        .create(
            millhouse::store::NewTicket {
                title: title.into(),
                project: "p".into(),
                tags: vec![],
                description: String::new(),
                priority: None,
            },
            "owner",
        )
        .unwrap()
        .id
}

fn b64(b: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(b)
}

fn png_of(len: usize) -> Vec<u8> {
    let mut b = b"\x89PNG\r\n\x1a\n".to_vec();
    b.resize(len, 1);
    b
}

#[tokio::test]
async fn pane_image_lands_in_the_attachments_share() {
    let (a, _) = app_with_runner();
    let id = mk_titled(&a, "found");
    let png = millhouse::images::sample_png(30, 20, false);
    let uri = format!("/api/tickets/{id}/pane-image");
    let body = json!({"image": {"data": b64(&png)}});
    let (s, v) = send_json(&a.app, json_req("POST", &uri, body)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let path = v["path"].as_str().unwrap();
    let rel = path.strip_prefix("/sandbox/attachments/").unwrap();
    assert!(
        rel.starts_with(&format!("{id}/pane/")) && rel.ends_with(".png"),
        "{path}"
    );
    let kept = std::fs::read(a._dir.path().join("share").join(rel)).unwrap();
    assert_eq!(kept, png);
    let (s, _) = send_json(
        &a.app,
        json_req(
            "POST",
            "/api/tickets/web/T-9999/pane-image",
            json!({"image": {"data": b64(&png)}}),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn pane_image_refuses_a_non_image() {
    let (a, _) = app_with_runner();
    let id = mk_titled(&a, "found");
    let uri = format!("/api/tickets/{id}/pane-image");
    let body = json!({"image": {"data": b64(b"%PDF-1.7")}});
    let (s, v) = send_json(&a.app, json_req("POST", &uri, body)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(v["error"].as_str().unwrap().contains("not a PNG"));
}

#[tokio::test]
async fn pane_image_refuses_a_done_ticket() {
    let (a, _) = app_with_runner();
    let id = mk_titled(&a, "done");
    let uri = format!("/api/tickets/{id}/pane-image");
    let png = millhouse::images::sample_png(5, 5, false);
    let (s, v) = send_json(
        &a.app,
        json_req("POST", &uri, json!({"image": {"data": b64(&png)}})),
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
}

#[tokio::test]
async fn pane_image_without_a_project_is_a_409_with_the_reason() {
    let (a, _) = app_with_runner();
    let id = mk_titled(&a, "no-project");
    let uri = format!("/api/tickets/{id}/pane-image");
    let png = millhouse::images::sample_png(5, 5, false);
    let (s, v) = send_json(
        &a.app,
        json_req("POST", &uri, json!({"image": {"data": b64(&png)}})),
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    assert!(
        v["error"].as_str().unwrap().contains("needs a project"),
        "{v}"
    );
}

#[tokio::test]
async fn message_route_takes_images_as_base64() {
    let (a, _) = app_with_runner();
    let id = mk_titled(&a, "sent");
    let uri = format!("/api/tickets/{id}/message");
    let png = millhouse::images::sample_png(30, 20, false);
    let mut gif = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(4, 4, image::Rgba([1, 2, 3, 255]))
        .write_to(&mut gif, image::ImageFormat::Gif)
        .unwrap();
    let gif = gif.into_inner();
    let body = json!({"text": "what is this?", "images": [
        {"name": "/Users/me/shot.png", "data": b64(&png)},
        {"data": b64(&gif), "media_type": "image/gif"}]});
    let (s, v) = send_json(&a.app, json_req("POST", &uri, body)).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{v}");
    let t = a.store.get(&id).unwrap();
    let seen = &t.history.last().unwrap().text;
    let want = format!(
        "[shot.png image/png {}] [image 2 image/gif {}]",
        png.len(),
        gif.len()
    );
    assert!(seen.ends_with(&want), "{seen}");
    // An image alone; four near the largest (noise does not compress) fit in one request.
    let big = millhouse::images::sample_png(1100, 1100, true);
    assert!(big.len() > 3_500_000 && big.len() <= millhouse::images::MAX_IMAGE_BYTES);
    let body = json!({"text": "", "images": vec![json!({"data": b64(&big)}); 4]});
    let (s, v) = send_json(&a.app, json_req("POST", &uri, body)).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{v}");
}

#[tokio::test]
async fn message_route_refuses_images_it_cannot_send_with_400() {
    let (a, _) = app_with_runner();
    let id = mk_titled(&a, "sent");
    let uri = format!("/api/tickets/{id}/message");
    let png = b64(&millhouse::images::sample_png(5, 5, false));
    let cases = [
        (
            json!([{"data": b64(&png_of(50))}]),
            "image 1: cannot be read (corrupt or cut short)",
        ),
        (
            json!([{"data": "not base64!"}]),
            "image 1: not valid base64",
        ),
        (
            json!([{"data": png}, {"data": b64(b"%PDF-1.7")}]),
            "image 2: not a PNG, JPEG, GIF or WebP image",
        ),
        (
            json!([{"data": png, "media_type": "image/jpeg"}]),
            "image 1: the data is image/png, not image/jpeg",
        ),
        (
            json!([{"data": b64(&png_of(millhouse::images::MAX_IMAGE_BYTES + 1))}]),
            "image 1: larger than 3840 KB",
        ),
        (
            json!(vec![json!({"data": png}); 5]),
            "a message carries at most 4 images",
        ),
    ];
    for (images, why) in cases {
        let body = json!({"text": "hi", "images": images});
        let (s, v) = send_json(&a.app, json_req("POST", &uri, body)).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{why}: {v}");
        assert_eq!(v["error"], why);
    }
    // None reached the runner.
    let t = a.store.get(&id).unwrap();
    assert!(
        !t.history.iter().any(|h| h.text.contains("FollowUp")),
        "{:#?}",
        t.history
    );
}

#[tokio::test]
async fn next_endpoint_hands_back_and_refuses_without_a_session() {
    let (a, status) = app_with_runner();
    let next = |id: &str| req("POST", &format!("/api/tickets/{id}/next"), Body::empty());
    for how in ["typed", "cleared"] {
        let id = mk_titled(&a, how);
        let (s, v) = send_json(&a.app, next(&id)).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(v, json!({"handed_back": how}));
    }
    let id = mk_titled(&a, "none");
    let (s, v) = send_json(&a.app, next(&id)).await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert!(v["error"].as_str().unwrap().contains("no run"), "{v}");
    let id = mk_titled(&a, "done");
    let (s, v) = send_json(&a.app, next(&id)).await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert!(v["error"].as_str().unwrap().contains("done"), "{v}");
    let (s, _) = send_json(&a.app, next("web/T-9999")).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    status.set_stopped("off");
    let (s, v) = send_json(&a.app, next(&id)).await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert!(v["error"].as_str().unwrap().contains("not running"), "{v}");
}

#[tokio::test]
async fn turn_endpoint_says_whether_the_agent_works() {
    use millhouse::runner::HandBackError;
    let (a, status) = app_with_runner();
    let id = mk_titled(&a, "t");
    let turn = |id: &str| req("GET", &format!("/api/tickets/{id}/turn"), Body::empty());
    let (s, _) = send_json(&a.app, turn(&id)).await;
    assert_eq!(s, StatusCode::CONFLICT, "no runner reads it");
    status.set_turn_reader(Some(std::sync::Arc::new(|_| {
        Box::pin(async {
            Ok(millhouse::runner_state::Turn {
                idle: true,
                events: 7,
            })
        })
    })));
    let (s, v) = send_json(&a.app, turn(&id)).await;
    assert_eq!((s, v), (StatusCode::OK, json!({"idle": true, "events": 7})));
    status.set_turn_reader(Some(std::sync::Arc::new(|_| {
        Box::pin(async { Err(HandBackError::NoSession) })
    })));
    let (s, _) = send_json(&a.app, turn(&id)).await;
    assert_eq!(s, StatusCode::CONFLICT);
}

#[tokio::test]
async fn terminal_post_maps_sessioner_errors() {
    let (a, status) = app_with_runner();
    let terminal = |id: &str| {
        req(
            "POST",
            &format!("/api/tickets/{id}/terminal"),
            Body::empty(),
        )
    };
    let id = mk_titled(&a, "none");
    let (s, v) = send_json(&a.app, terminal(&id)).await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert!(
        v["error"].as_str().unwrap().contains("no agent session"),
        "{v}"
    );
    let id = mk_titled(&a, "done");
    let (s, v) = send_json(&a.app, terminal(&id)).await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert!(v["error"].as_str().unwrap().contains("done"), "{v}");
    let (s, _) = send_json(&a.app, terminal("web/T-9999")).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let id = mk_titled(&a, "found");
    let (s, v) = send_json(&a.app, terminal(&id)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(
        v["path"].as_str().unwrap().starts_with("/ws/terminal/"),
        "{v}"
    );
    status.set_stopped("off");
    let (s, v) = send_json(&a.app, terminal(&id)).await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert!(v["error"].as_str().unwrap().contains("not running"), "{v}");
}

#[tokio::test]
async fn session_routes_refuse_a_project_being_removed_with_409() {
    let (a, _) = app_with_runner();
    let id = mk_titled(&a, "removing");
    for r in [
        req("POST", &format!("/api/tickets/{id}/next"), Body::empty()),
        req(
            "POST",
            &format!("/api/tickets/{id}/terminal"),
            Body::empty(),
        ),
        json_req(
            "POST",
            &format!("/api/tickets/{id}/ask-before"),
            json!({"on": false}),
        ),
    ] {
        let (s, v) = send_json(&a.app, r).await;
        assert_eq!(s, StatusCode::CONFLICT, "{v}");
        assert_eq!(v["error"], "project p is being removed", "{v}");
    }
}

#[tokio::test]
async fn ask_before_endpoint_sets_the_switch() {
    let (a, status) = app_with_runner();
    let id = mk_ticket(&a);
    let uri = format!("/api/tickets/{id}/ask-before");
    for on in [true, false] {
        let (s, v) = send_json(&a.app, json_req("POST", &uri, json!({"on": on}))).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(v, json!({"ask_before": on}));
        let t = a.store.get(&id).unwrap();
        assert_eq!(
            t.history.last().unwrap().text,
            format!("comment: ask_before {on}")
        );
    }
    let (s, _) = send_json(&a.app, json_req("POST", &uri, json!({"on": "yes"}))).await;
    assert!(s.is_client_error(), "{s}");
    let (s, _) = send_json(
        &a.app,
        json_req(
            "POST",
            "/api/tickets/web/T-9999/ask-before",
            json!({"on": true}),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    status.set_stopped("off");
    let (s, v) = send_json(&a.app, json_req("POST", &uri, json!({"on": true}))).await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert!(v["error"].as_str().unwrap().contains("not running"), "{v}");
}

#[tokio::test]
async fn answer_route_resumes_a_waiting_ticket() {
    let (a, _) = app_with_runner();
    let id = mk_ticket(&a);
    a.store
        .set_status(&id, millhouse::ticket::Status::Working, None, "owner")
        .unwrap();
    let (s, v) = send_json(
        &a.app,
        json_req(
            "POST",
            &format!("/api/tickets/{id}/answer"),
            json!({"text": "yes"}),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["id"], id);
}

#[tokio::test]
async fn answer_route_refuses_a_ticket_not_waiting_with_409() {
    let (a, status) = app_with_runner();
    let id = mk_ticket(&a);
    let uri = format!("/api/tickets/{id}/answer");
    let (s, v) = send_json(&a.app, json_req("POST", &uri, json!({"text": "yes"}))).await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert!(v["error"].as_str().unwrap().contains("not waiting"), "{v}");
    // No runner running: also 409, with its own message.
    status.set_stopped("off");
    let (s, v) = send_json(&a.app, json_req("POST", &uri, json!({"text": "yes"}))).await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert!(v["error"].as_str().unwrap().contains("not running"), "{v}");
}

#[tokio::test]
async fn answer_route_refuses_empty_and_over_long_text() {
    let (a, _) = app_with_runner();
    let id = mk_ticket(&a);
    a.store
        .set_status(&id, millhouse::ticket::Status::Working, None, "owner")
        .unwrap();
    let uri = format!("/api/tickets/{id}/answer");
    for text in ["  ".to_string(), "x".repeat(4001)] {
        let (s, v) = send_json(&a.app, json_req("POST", &uri, json!({"text": text}))).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
        assert!(v["error"].is_string());
    }
}

#[tokio::test]
async fn message_route_answers_the_status() {
    let (a, _) = app_with_runner();
    for status in ["sent", "queued", "started"] {
        let id = mk_titled(&a, status);
        let uri = format!("/api/tickets/{id}/message");
        let (s, v) = send_json(&a.app, json_req("POST", &uri, json!({"text": "hi"}))).await;
        assert_eq!(s, StatusCode::ACCEPTED, "{v}");
        assert_eq!(v, json!({ "status": status }));
    }
}

#[tokio::test]
async fn message_to_a_busy_session_is_202_held() {
    let (a, _) = app_with_runner();
    let id = mk_titled(&a, "held");
    let uri = format!("/api/tickets/{id}/message");
    let (s, v) = send_json(&a.app, json_req("POST", &uri, json!({"text": "/compact"}))).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{v}");
    assert_eq!(v, json!({ "status": "held" }));
}

#[tokio::test]
async fn message_route_refuses_with_409_and_the_reason() {
    let (a, status) = app_with_runner();
    for (title, why) in [
        ("t", "no agent has worked on this ticket yet; queue it"),
        ("done", "the ticket is done; its worktree is gone"),
    ] {
        let id = mk_titled(&a, title);
        let uri = format!("/api/tickets/{id}/message");
        let (s, v) = send_json(&a.app, json_req("POST", &uri, json!({"text": "hi"}))).await;
        assert_eq!(s, StatusCode::CONFLICT, "{v}");
        assert_eq!(v, json!({ "error": why }));
    }
    let id = mk_ticket(&a);
    let uri = format!("/api/tickets/{id}/message");
    status.set_stopped("off");
    let (s, v) = send_json(&a.app, json_req("POST", &uri, json!({"text": "hi"}))).await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert!(v["error"].as_str().unwrap().contains("not running"), "{v}");
}

#[tokio::test]
async fn message_route_refuses_bad_input() {
    let (a, _) = app_with_runner();
    let id = mk_titled(&a, "sent");
    let uri = format!("/api/tickets/{id}/message");
    for body in [
        json!({"text": "  "}),
        json!({"text": "x".repeat(4001)}),
        json!({"text": "hi", "agent": "a b"}),
    ] {
        let (s, v) = send_json(&a.app, json_req("POST", &uri, body.clone())).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{body}: {v}");
        assert!(v["error"].is_string());
    }
    let (s, v) = send_json(
        &a.app,
        json_req("POST", &uri, json!({"text": "hi", "mode": "loud"})),
    )
    .await;
    assert!(s.is_client_error(), "{s}: {v}");
    // Nothing reached the runner but the checked ones.
    assert!(
        !a.store
            .get(&id)
            .unwrap()
            .history
            .iter()
            .any(|h| h.text.contains("FollowUp") || h.text.contains("Quick"))
    );
}

#[tokio::test]
async fn message_route_passes_mode_and_agent() {
    let (a, _) = app_with_runner();
    let id = mk_titled(&a, "started");
    let uri = format!("/api/tickets/{id}/message");
    let body = json!({"text": "hi", "mode": "quick", "agent": "a6f2fde616f365df0"});
    let (s, v) = send_json(&a.app, json_req("POST", &uri, body)).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{v}");
    let (s, _) = send_json(&a.app, json_req("POST", &uri, json!({"text": "hi"}))).await;
    assert_eq!(s, StatusCode::ACCEPTED);
    let seen: Vec<String> = a
        .store
        .get(&id)
        .unwrap()
        .history
        .iter()
        .filter(|h| h.actor == "owner" && h.text.starts_with("comment: "))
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
async fn message_route_404s_an_unknown_ticket() {
    let (a, _) = app_with_runner();
    let (s, _) = send_json(
        &a.app,
        json_req(
            "POST",
            "/api/tickets/web/T-9999/message",
            json!({"text": "hi"}),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn runner_status_shows_the_question() {
    let (a, status) = app_with_runner();
    status.set_step(
        "b-4",
        millhouse::runner_state::StepProgress {
            step: "agent".into(),
            index: 1,
            total: 2,
            attempt: 1,
            spent_usd: 0.0,
            waiting_until: None,
            question: Some("which database?".into()),
            ..Default::default()
        },
    );
    let (_, v) = send_json(&a.app, req("GET", "/api/runner", Body::empty())).await;
    assert_eq!(v["tickets"][0]["question"], "which database?");
}

// ---- the live route ----

mod live {
    use super::*;
    use millhouse::follow::{DROPPED_NOTE, Subscription};
    use millhouse::live::Event;
    use millhouse::runner_state::{LiveSource, StepProgress, WaitReason};
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    /// A live source the test drives: each job has its past and a channel the test sends
    /// on. `subscribed` records the job of each subscription.
    /// A job's past events and the channel for its new ones.
    type FakeJob = (Vec<Event>, broadcast::Sender<Event>);

    #[derive(Default)]
    struct FakeLive {
        jobs: Mutex<HashMap<String, FakeJob>>,
        subscribed: Mutex<Vec<String>>,
    }

    impl FakeLive {
        fn job(&self, job: &str, past: Vec<Event>, capacity: usize) {
            let tx = broadcast::channel(capacity).0;
            self.jobs.lock().unwrap().insert(job.into(), (past, tx));
        }
        fn send(&self, job: &str, e: Event) {
            let _ = self.jobs.lock().unwrap()[job].1.send(e);
        }
        /// The job's follower ends: its channel closes.
        fn end(&self, job: &str) {
            self.jobs.lock().unwrap().remove(job);
        }
        fn subscribed(&self) -> Vec<String> {
            self.subscribed.lock().unwrap().clone()
        }
    }

    fn source(f: Arc<FakeLive>) -> LiveSource {
        Arc::new(move |job: String| {
            f.subscribed.lock().unwrap().push(job.clone());
            let jobs = f.jobs.lock().unwrap();
            match jobs.get(&job) {
                Some((past, tx)) => Subscription {
                    past: past.clone(),
                    rx: tx.subscribe(),
                },
                // An ended job: nothing, and the channel is closed at once.
                None => Subscription {
                    past: Vec::new(),
                    rx: broadcast::channel(1).1,
                },
            }
        })
    }

    /// Poll `cond` until it holds; fail after 10 s.
    async fn wait_until(cond: impl Fn() -> bool) {
        let end = tokio::time::Instant::now() + Duration::from_secs(10);
        while !cond() {
            assert!(
                tokio::time::Instant::now() < end,
                "condition not met in 10 s"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Fail as soon as `cond` is false within `window`: for what must not happen.
    async fn stays(window: Duration, cond: impl Fn() -> bool) {
        let end = tokio::time::Instant::now() + window;
        while tokio::time::Instant::now() < end {
            assert!(cond(), "condition broke within {window:?}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    fn live_app() -> (App, RunnerStatus, Arc<FakeLive>, String) {
        let (a, status) = app_with_runner();
        let f = Arc::new(FakeLive::default());
        status.set_live(Some(source(f.clone())));
        let id = mk_ticket(&a);
        (a, status, f, id)
    }

    fn step(index: usize, name: &str, job: Option<&str>, claude: bool) -> StepProgress {
        StepProgress {
            step: name.into(),
            index,
            total: 3,
            attempt: 1,
            job: job.map(String::from),
            claude,
            ..Default::default()
        }
    }

    fn text(seq: u64, t: &str) -> Event {
        Event::Text {
            seq,
            parent: None,
            text: t.into(),
        }
    }

    /// A server-sent event stream, read one event at a time.
    struct Stream {
        body: Body,
        buf: String,
    }

    impl Stream {
        async fn open(a: &App, uri: &str) -> Stream {
            let res = a.app.clone().oneshot(req("GET", uri, Body::empty())).await;
            let res = res.unwrap();
            assert_eq!(res.status(), StatusCode::OK);
            assert!(
                res.headers()[header::CONTENT_TYPE]
                    .to_str()
                    .unwrap()
                    .starts_with("text/event-stream")
            );
            Stream {
                body: res.into_body(),
                buf: String::new(),
            }
        }

        /// The next event's data as JSON; `None` once the stream has ended.
        async fn next(&mut self) -> Option<Value> {
            loop {
                if let Some(i) = self.buf.find("\n\n") {
                    let block: String = self.buf.drain(..i + 2).collect();
                    let data: Vec<&str> = block
                        .lines()
                        .filter_map(|l| l.strip_prefix("data: "))
                        .collect();
                    if data.is_empty() {
                        continue;
                    }
                    return Some(serde_json::from_str(&data.join("\n")).unwrap());
                }
                let frame = tokio::time::timeout(Duration::from_secs(5), self.body.frame())
                    .await
                    .expect("no event within 5 s");
                match frame {
                    None => return None,
                    Some(f) => {
                        let bytes = f.unwrap().into_data().unwrap();
                        self.buf.push_str(std::str::from_utf8(&bytes).unwrap());
                    }
                }
            }
        }

        async fn kind(&mut self) -> String {
            let v = self.next().await.expect("stream ended");
            format!("{}:{}", v["kind"].as_str().unwrap(), v["seq"])
        }
    }

    #[tokio::test]
    async fn the_live_step_event_says_whether_the_owner_wrote_its_first_line() {
        let (a, status, f, id) = live_app();
        f.job("j1", vec![text(1, "one")], 16);
        let mut p = step(1, "follow-up", Some("j1"), true);
        p.first_line = millhouse::live::FirstLine::Owner;
        status.set_step(&id, p);
        let mut s = Stream::open(&a, &format!("/api/tickets/{id}/live")).await;
        assert_eq!(
            s.next().await.unwrap(),
            json!({"kind": "step", "index": 1, "total": 3, "name": "follow-up", "attempt": 1,
                "job": "j1", "claude": true, "first_line": "owner"})
        );
    }

    #[tokio::test]
    async fn the_live_step_event_carries_the_steering_and_is_sent_again_when_it_changes() {
        let (a, status, f, id) = live_app();
        f.job("j1", vec![text(1, "one")], 16);
        let mut p = step(2, "agent", Some("j1"), true);
        p.steering = true;
        p.ready = Some("tests".into());
        status.set_step(&id, p);
        let mut s = Stream::open(&a, &format!("/api/tickets/{id}/live")).await;
        assert_eq!(
            s.next().await.unwrap(),
            json!({"kind": "step", "index": 2, "total": 3, "name": "agent", "attempt": 1,
                "job": "j1", "claude": true, "first_line": "prompt",
                "steering": true, "ready": "tests"})
        );
        assert_eq!(s.kind().await, "text:1");
        // The owner hands back: the step is announced again, with no steering.
        status.set_steering(&id, false, true, Some("tests".into()));
        assert_eq!(
            s.next().await.unwrap(),
            json!({"kind": "step", "index": 2, "total": 3, "name": "agent", "attempt": 1,
                "job": "j1", "claude": true, "first_line": "prompt",
                "held": true, "ready": "tests"})
        );
        // A change nobody sees is not announced twice.
        f.send("j1", text(2, "two"));
        assert_eq!(s.kind().await, "text:2");
    }

    #[tokio::test]
    async fn live_streams_the_current_step_and_moves_to_the_next() {
        let (a, status, f, id) = live_app();
        f.job("j1", vec![text(1, "one")], 16);
        status.set_step(&id, step(1, "agent", Some("j1"), true));
        let mut s = Stream::open(&a, &format!("/api/tickets/{id}/live")).await;
        assert_eq!(
            s.next().await.unwrap(),
            json!({"kind": "step", "index": 1, "total": 3, "name": "agent", "attempt": 1,
                "job": "j1", "claude": true, "first_line": "prompt"})
        );
        assert_eq!(
            s.next().await.unwrap(),
            json!({"kind": "text", "seq": 1, "parent": null, "text": "one"})
        );
        f.send("j1", text(2, "two"));
        assert_eq!(s.kind().await, "text:2");
        // The step moves on; what the old job still sends comes first, then the next step.
        f.job(
            "j2",
            vec![Event::Output {
                seq: 1,
                stream: "stdout".into(),
                text: "ok".into(),
            }],
            16,
        );
        status.set_step(&id, step(2, "cargo test", Some("j2"), false));
        f.send("j1", text(3, "last"));
        f.end("j1");
        assert_eq!(s.kind().await, "text:3");
        assert_eq!(
            s.next().await.unwrap(),
            json!({"kind": "step", "index": 2, "total": 3, "name": "cargo test", "attempt": 1,
                "job": "j2", "claude": false, "first_line": "prompt"})
        );
        assert_eq!(s.kind().await, "output:1");
        assert_eq!(f.subscribed(), vec!["j1".to_string(), "j2".to_string()]);
    }

    #[tokio::test]
    async fn live_resumes_after_a_seq() {
        let (a, status, f, id) = live_app();
        f.job("j1", vec![text(1, "a"), text(2, "b"), text(3, "c")], 16);
        status.set_step(&id, step(2, "agent", Some("j1"), true));
        // The job the client saw: no step event, only what it has not seen.
        let mut s = Stream::open(&a, &format!("/api/tickets/{id}/live?job=j1&after=2")).await;
        assert_eq!(s.kind().await, "text:3");
        // A follower started again re-sends from 1: only the new reaches the client.
        f.send("j1", text(2, "b"));
        f.send("j1", text(4, "d"));
        assert_eq!(s.kind().await, "text:4");
        drop(s);
        // Another job than the one being followed: the step from its start.
        let mut s = Stream::open(&a, &format!("/api/tickets/{id}/live?job=j0&after=2")).await;
        assert_eq!(s.kind().await, "step:null");
        assert_eq!(s.kind().await, "text:1");
        drop(s);
        // Events after the seq were dropped from memory: a note says so, then what is kept.
        let note = Event::Note {
            seq: 0,
            text: DROPPED_NOTE.into(),
        };
        f.job("j2", vec![note, text(11, "k"), text(12, "l")], 16);
        status.set_step(&id, step(3, "agent", Some("j2"), true));
        let mut s = Stream::open(&a, &format!("/api/tickets/{id}/live?job=j2&after=5")).await;
        let v = s.next().await.unwrap();
        assert_eq!(v, json!({"kind": "note", "seq": 0, "text": DROPPED_NOTE}));
        assert_eq!(s.kind().await, "text:11");
        drop(s);
        let mut s = Stream::open(&a, &format!("/api/tickets/{id}/live?job=j2&after=11")).await;
        assert_eq!(s.kind().await, "text:12");
    }

    #[tokio::test]
    async fn live_subscribes_again_when_a_follower_stops_while_its_job_runs() {
        let (a, status, f, id) = live_app();
        f.job("j1", vec![text(1, "a")], 16);
        status.set_step(&id, step(1, "agent", Some("j1"), true));
        let mut s = Stream::open(&a, &format!("/api/tickets/{id}/live")).await;
        assert_eq!(s.kind().await, "step:null");
        assert_eq!(s.kind().await, "text:1");
        f.send("j1", text(2, "b"));
        assert_eq!(s.kind().await, "text:2");
        // The follower crashed (its channel closed) and a new one read the job again from
        // its start: only what the client has not had is sent, and no step event.
        f.job("j1", vec![text(1, "a"), text(2, "b"), text(3, "c")], 16);
        assert_eq!(s.kind().await, "text:3");
        f.send("j1", text(4, "d"));
        assert_eq!(s.kind().await, "text:4");
        assert_eq!(f.subscribed().len(), 2);

        // A `run` step's job is sent again from its start, after a step event.
        let out = |seq, t: &str| Event::Output {
            seq,
            stream: "stdout".into(),
            text: t.into(),
        };
        f.job("r1", vec![out(1, "x")], 16);
        status.set_step(&id, step(2, "cargo test", Some("r1"), false));
        f.end("j1");
        assert_eq!(s.kind().await, "step:null");
        assert_eq!(s.kind().await, "output:1");
        f.job("r1", vec![out(1, "x"), out(2, "y")], 16);
        assert_eq!(s.kind().await, "step:null");
        assert_eq!(s.kind().await, "output:1");
        assert_eq!(s.kind().await, "output:2");

        // A follower that sent the job's end is not started again.
        let end = Event::End {
            seq: 3,
            turns: None,
            cost_usd: None,
            outcome: "success".into(),
            duration_ms: None,
        };
        f.send("r1", end);
        assert_eq!(s.kind().await, "end:3");
        let before = f.subscribed().len();
        f.end("r1");
        stays(Duration::from_millis(2500), || {
            f.subscribed().len() == before
        })
        .await;
    }

    #[tokio::test]
    async fn live_subscribes_again_only_once_to_a_job_that_gives_nothing_new() {
        let (a, status, f, id) = live_app();
        f.job("j1", vec![text(1, "a")], 16);
        status.set_step(&id, step(1, "agent", Some("j1"), true));
        let mut s = Stream::open(&a, &format!("/api/tickets/{id}/live")).await;
        assert_eq!(s.kind().await, "step:null");
        assert_eq!(s.kind().await, "text:1");
        // The channel closes twice with no new event (an ended job with no end): one
        // more subscription, then no more.
        f.job("j1", vec![text(1, "a")], 16);
        wait_until(|| f.subscribed().len() == 2).await;
        f.job("j1", vec![text(1, "a")], 16);
        stays(Duration::from_millis(2500), || f.subscribed().len() == 2).await;
    }

    #[tokio::test]
    async fn live_sends_a_run_step_from_its_start_even_after_a_seq() {
        let (a, status, f, id) = live_app();
        let out = |seq, t: &str| Event::Output {
            seq,
            stream: "stdout".into(),
            text: t.into(),
        };
        f.job("r1", vec![out(1, "a"), out(2, "b"), out(3, "c")], 16);
        status.set_step(&id, step(2, "cargo test", Some("r1"), false));
        let mut s = Stream::open(&a, &format!("/api/tickets/{id}/live?job=r1&after=2")).await;
        let v = s.next().await.unwrap();
        assert_eq!(
            (v["kind"].clone(), v["job"].clone()),
            (json!("step"), json!("r1"))
        );
        assert_eq!(s.kind().await, "output:1");
        assert_eq!(s.kind().await, "output:2");
        assert_eq!(s.kind().await, "output:3");
    }

    #[tokio::test]
    async fn live_does_not_skip_a_new_job_at_the_same_step() {
        let (a, status, f, id) = live_app();
        // The client saw job j1 of step 1 up to seq 5; step 1 now runs j2 (after an answer).
        f.job("j2", vec![text(1, "new"), text(2, "more")], 16);
        status.set_step(&id, step(1, "agent", Some("j2"), true));
        let mut s = Stream::open(&a, &format!("/api/tickets/{id}/live?job=j1&after=5")).await;
        let v = s.next().await.unwrap();
        assert_eq!(
            (v["kind"].clone(), v["job"].clone()),
            (json!("step"), json!("j2"))
        );
        assert_eq!(s.kind().await, "text:1");
        assert_eq!(s.kind().await, "text:2");
    }

    #[tokio::test]
    async fn live_says_waiting_while_a_ticket_waits() {
        let (a, status, f, id) = live_app();
        let mut p = step(1, "agent", None, true);
        p.question = Some("which database?".into());
        p.waiting = Some(WaitReason::Question);
        status.set_step(&id, p);
        let mut s = Stream::open(&a, &format!("/api/tickets/{id}/live")).await;
        assert_eq!(s.kind().await, "step:null");
        assert_eq!(
            s.next().await.unwrap(),
            json!({"kind": "waiting", "why": "question"})
        );
        // Answered: the resumed job starts; a step event names it, then its events.
        f.job("j9", vec![text(1, "resumed")], 16);
        status.set_step(&id, step(1, "agent", None, true));
        status.set_job(&id, "j9");
        let v = s.next().await.unwrap();
        assert_eq!(
            (v["kind"].clone(), v["job"].clone()),
            (json!("step"), json!("j9"))
        );
        assert_eq!(s.kind().await, "text:1");
        // Waiting for a slot, after the job.
        f.end("j9");
        status.set_waiting(&id, WaitReason::Slot);
        assert_eq!(
            s.next().await.unwrap(),
            json!({"kind": "waiting", "why": "slot"})
        );
    }

    #[tokio::test]
    async fn live_waits_while_a_run_is_starting() {
        let (a, status, f, id) = live_app();
        a.store
            .set_status(&id, millhouse::ticket::Status::Working, None, "owner")
            .unwrap();
        // Working with no step yet (the sandbox is being made): open, and says so.
        let mut s = Stream::open(&a, &format!("/api/tickets/{id}/live")).await;
        assert_eq!(
            s.next().await.unwrap(),
            json!({"kind": "waiting", "why": "starting"})
        );
        f.job("j1", vec![text(1, "a")], 16);
        status.set_step(&id, step(1, "prepare", Some("j1"), false));
        assert_eq!(s.kind().await, "step:null");
        assert_eq!(s.kind().await, "text:1");
        // The run ends: no step, and once the ticket has left `working` the stream ends.
        f.end("j1");
        status.clear_step(&id);
        a.store
            .set_status(
                &id,
                millhouse::ticket::Status::Blocked,
                Some("stop"),
                "owner",
            )
            .unwrap();
        a.changes.send(()).unwrap();
        assert_eq!(s.next().await, None);
    }

    #[tokio::test]
    async fn live_says_when_a_run_waits_for_its_sandbox() {
        let (a, status, f, id) = live_app();
        a.store
            .set_status(&id, millhouse::ticket::Status::Working, None, "owner")
            .unwrap();
        status.set_active(&id, true);
        let mut s = Stream::open(&a, &format!("/api/tickets/{id}/live")).await;
        assert_eq!(
            s.next().await.unwrap(),
            json!({"kind": "waiting", "why": "starting"})
        );
        let why = "waiting for sandbox mh-p-app to finish being created";
        status.set_pre_wait(&id, why);
        assert_eq!(
            s.next().await.unwrap(),
            json!({"kind": "waiting", "why": why})
        );
        // The wait ends: back to starting, then the first step.
        status.clear_pre_wait(&id);
        assert_eq!(
            s.next().await.unwrap(),
            json!({"kind": "waiting", "why": "starting"})
        );
        f.job("j1", vec![text(1, "a")], 16);
        status.set_step(&id, step(1, "prepare", Some("j1"), false));
        assert_eq!(s.kind().await, "step:null");
    }

    #[tokio::test]
    async fn live_stream_on_working_ticket_with_no_run_ends() {
        let (a, status, _f, id) = live_app();
        status.set_no_run_limit(Duration::from_millis(300));
        a.store
            .set_status(&id, millhouse::ticket::Status::Working, None, "owner")
            .unwrap();
        let mut s = Stream::open(&a, &format!("/api/tickets/{id}/live")).await;
        assert_eq!(
            s.next().await.unwrap(),
            json!({"kind": "waiting", "why": "starting"})
        );
        let v = s.next().await.unwrap();
        assert_eq!(v["kind"], "note");
        assert_eq!(v["text"], "no run for this ticket");
        assert_eq!(s.next().await, None);
    }

    #[tokio::test]
    async fn live_stream_waiting_for_a_slot_stays_open() {
        let (a, status, _f, id) = live_app();
        status.set_no_run_limit(Duration::from_millis(300));
        a.store
            .set_status(&id, millhouse::ticket::Status::Working, None, "owner")
            .unwrap();
        // The runner has the ticket (queued or admitted) but no step yet.
        status.set_active(&id, true);
        let mut s = Stream::open(&a, &format!("/api/tickets/{id}/live")).await;
        assert_eq!(
            s.next().await.unwrap(),
            json!({"kind": "waiting", "why": "starting"})
        );
        // Well past the shortened limit: nothing ends it.
        let r = tokio::time::timeout(Duration::from_millis(2500), s.next()).await;
        assert!(r.is_err(), "stream sent {r:?}");
        // The run goes away without a step: now it ends.
        status.set_active(&id, false);
        let v = s.next().await.unwrap();
        assert_eq!(v["text"], "no run for this ticket");
        assert_eq!(s.next().await, None);
    }

    #[tokio::test]
    async fn live_follows_a_run_on_a_ticket_in_review() {
        let (a, status, f, id) = live_app();
        a.store
            .set_status(&id, millhouse::ticket::Status::InReview, None, "owner")
            .unwrap();
        // A run held for a ticket in review: its being active keeps the stream open.
        status.set_active(&id, true);
        let mut s = Stream::open(&a, &format!("/api/tickets/{id}/live")).await;
        assert_eq!(
            s.next().await.unwrap(),
            json!({"kind": "waiting", "why": "starting"})
        );
        f.job("j1", vec![text(1, "a")], 16);
        status.set_step(&id, step(1, "follow-up", Some("j1"), true));
        assert_eq!(s.kind().await, "step:null");
        assert_eq!(s.kind().await, "text:1");
        f.end("j1");
        status.clear_step(&id);
        status.set_active(&id, false);
        a.changes.send(()).unwrap();
        assert_eq!(s.next().await, None);
    }

    #[tokio::test]
    async fn live_ends_when_the_run_ends() {
        let (a, status, f, id) = live_app();
        // No run at all: the stream ends at once.
        let mut s = Stream::open(&a, &format!("/api/tickets/{id}/live")).await;
        assert_eq!(s.next().await, None);
        f.job("j1", vec![text(1, "a")], 16);
        status.set_step(&id, step(1, "agent", Some("j1"), true));
        let mut s = Stream::open(&a, &format!("/api/tickets/{id}/live")).await;
        assert_eq!(s.kind().await, "step:null");
        assert_eq!(s.kind().await, "text:1");
        f.send("j1", text(2, "b"));
        f.end("j1");
        status.clear_step(&id);
        assert_eq!(s.kind().await, "text:2");
        assert_eq!(s.next().await, None);
    }

    #[tokio::test]
    async fn live_tells_a_slow_viewer_it_fell_behind() {
        let (a, status, f, id) = live_app();
        f.job("j1", vec![], 4);
        status.set_step(&id, step(1, "agent", Some("j1"), true));
        let mut s = Stream::open(&a, &format!("/api/tickets/{id}/live")).await;
        assert_eq!(s.kind().await, "step:null");
        // Far more than the channel holds, while the client reads nothing.
        for n in 1..=500 {
            f.send("j1", text(n, "x"));
            if n % 50 == 0 {
                tokio::task::yield_now().await;
            }
        }
        let mut seen = Vec::new();
        loop {
            let v = s.next().await.unwrap();
            seen.push(v.clone());
            if v["seq"] == 500 {
                break;
            }
        }
        assert!(
            seen.iter().any(|v| v["kind"] == "note" && v["seq"] == 0),
            "no note among {} events",
            seen.len()
        );
    }

    #[tokio::test]
    async fn live_without_a_runner_is_409() {
        let (a, status, _f, id) = live_app();
        let uri = format!("/api/tickets/{id}/live");
        let none = Request::get(&uri).body(Body::empty()).unwrap();
        assert_eq!(send(&a.app, none).await.0, StatusCode::UNAUTHORIZED);
        status.set_stopped("off");
        let (s, v) = send_json(&a.app, req("GET", &uri, Body::empty())).await;
        assert_eq!(s, StatusCode::CONFLICT);
        assert_eq!(v["error"], "the runner is not running");
    }

    #[tokio::test]
    async fn live_for_an_unknown_ticket_is_404() {
        let (a, _status, _f, _id) = live_app();
        let (s, v) = send_json(
            &a.app,
            req("GET", "/api/tickets/web/T-9999/live", Body::empty()),
        )
        .await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        assert_error(&v);
    }
}

// ---- reading saved steps back ----

mod read_back {
    use super::*;
    use millhouse::transcripts::{StepMeta, Transcripts};

    const RUN: &str = "20261120T100000";

    /// A saved Claude step: tool call, its result, then `n` text lines and the report.
    fn transcript(texts: usize) -> String {
        let mut lines = vec![
            json!({"type":"assistant","parent_tool_use_id":null,"message":{"content":[
                {"type":"tool_use","id":"t1","name":"Bash","input":{"command":"cargo test"}}]}}),
            json!({"type":"user","parent_tool_use_id":null,"message":{"content":[
                {"type":"tool_result","tool_use_id":"t1","content":"ok","is_error":false}]}}),
        ];
        for i in 0..texts {
            lines.push(
                json!({"type":"assistant","parent_tool_use_id":null,"message":{"content":[
                {"type":"text","text":format!("line {i}")}]}}),
            );
        }
        lines.push(json!({"type":"result","subtype":"success","is_error":false,
            "num_turns":3,"total_cost_usd":0.5}));
        lines.iter().map(|l| format!("{l}\n")).collect()
    }

    fn save(home: &std::path::Path, ticket: &str, run: &str, index: usize, text: &str) -> String {
        let t = Transcripts::new(home);
        let mut w = t.writer(ticket, run, index, "job1").unwrap();
        w.write(text).unwrap();
        w.finish(StepMeta {
            index,
            name: "agent".into(),
            attempt: 1,
            job: "job1".into(),
            file: String::new(),
            bytes: 0,
            turns: Some(3),
            cost_usd: Some(0.5),
            outcome: Some("success".into()),
            marks: Vec::new(),
            format: "stream".into(),
            secs: None,
        })
        .unwrap();
        format!("{index:02}-job1.jsonl")
    }

    fn with_home() -> (App, std::path::PathBuf) {
        let a = app();
        let home = a._dir.path().join("home");
        let app = millhouse::http::router_with_transcripts(
            a.store.clone(),
            TOKEN.to_string(),
            a.web.clone(),
            a.changes.clone(),
            millhouse::mcp::HostPaths::default(),
            RunnerStatus::default(),
            Some(Transcripts::new(&home)),
        );
        (App { app, ..a }, home)
    }

    #[tokio::test]
    async fn a_page_after_a_mark_returns_the_next_events() {
        let (a, home) = with_home();
        let id = mk_ticket(&a);
        let file = save(&home, &id, RUN, 0, &transcript(1600));
        let uri = format!("/api/tickets/{id}/runs/{RUN}/{file}?after=500&limit=500");
        let (s, v) = send_json(&a.app, req("GET", &uri, Body::empty())).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        let seqs: Vec<u64> = v["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["seq"].as_u64().unwrap())
            .collect();
        assert_eq!(seqs, (501..=1000).collect::<Vec<_>>());
        assert_eq!(v["next"], 1000);
    }

    #[tokio::test]
    async fn runs_lists_saved_steps_newest_first() {
        let (a, home) = with_home();
        let id = mk_ticket(&a);
        save(&home, &id, "20261119T090000", 0, &transcript(0));
        save(&home, &id, RUN, 1, &transcript(0));
        let (s, v) = send_json(
            &a.app,
            req("GET", &format!("/api/tickets/{id}/runs"), Body::empty()),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        let runs = v.as_array().unwrap();
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0]["started"], RUN);
        assert_eq!(runs[1]["started"], "20261119T090000");
        assert_eq!(runs[0]["steps"][0]["file"], "01-job1.jsonl");
        assert_eq!(runs[0]["steps"][0]["name"], "agent");
        // No ticket, no runs.
        let (s, _) = send_json(
            &a.app,
            req("GET", "/api/tickets/web/T-9999/runs", Body::empty()),
        )
        .await;
        assert_eq!(s, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn a_saved_step_reads_back_as_events_in_pages() {
        let (a, home) = with_home();
        let id = mk_ticket(&a);
        let file = save(&home, &id, RUN, 0, &transcript(4));
        let uri = format!("/api/tickets/{id}/runs/{RUN}/{file}");
        let (s, v) = send_json(&a.app, req("GET", &uri, Body::empty())).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        let kinds: Vec<&str> = v["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["kind"].as_str().unwrap())
            .collect();
        assert_eq!(
            kinds,
            ["tool", "tool_result", "text", "text", "text", "text", "end"]
        );
        assert_eq!(v["next"], Value::Null);
        // Pages of three: `next` is the last seq returned while more remain.
        let (_, p1) = send_json(&a.app, req("GET", &format!("{uri}?limit=3"), Body::empty())).await;
        assert_eq!(p1["events"].as_array().unwrap().len(), 3);
        assert_eq!(p1["next"], 3);
        let (_, p2) = send_json(
            &a.app,
            req("GET", &format!("{uri}?after=3&limit=3"), Body::empty()),
        )
        .await;
        assert_eq!(p2["events"][0]["seq"], 4);
        assert_eq!(p2["next"], 6);
        let (_, p3) = send_json(
            &a.app,
            req("GET", &format!("{uri}?after=6&limit=3"), Body::empty()),
        )
        .await;
        assert_eq!(p3["events"].as_array().unwrap().len(), 1);
        assert_eq!(p3["next"], Value::Null);
        // A limit above the most is cut to it, not refused.
        let (s, _) = send_json(
            &a.app,
            req("GET", &format!("{uri}?limit=100000"), Body::empty()),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
    }

    #[tokio::test]
    async fn read_back_refuses_names_outside_the_run() {
        let (a, home) = with_home();
        let id = mk_ticket(&a);
        let other = mk_ticket(&a);
        let file = save(&home, &id, RUN, 0, &transcript(0));
        let flat = id.parse::<millhouse::ticket_id::TicketId>().unwrap().flat();
        std::fs::write(
            home.join("runs").join(&flat).join(RUN).join("loose.jsonl"),
            "SECRETTEXT",
        )
        .unwrap();
        let bad = [
            format!("/api/tickets/{id}/runs/{RUN}/..%2F{file}"),
            format!("/api/tickets/{id}/runs/..%2F{flat}/{file}"),
            format!("/api/tickets/{id}/runs/{RUN}/%2e%2e"),
            format!("/api/tickets/{other}/runs/{RUN}/{file}"),
            format!("/api/tickets/{id}/runs/{RUN}/loose.jsonl"),
            format!("/api/tickets/{id}/runs/{RUN}/run.json"),
            format!("/api/tickets/{id}/runs/20000101T000000/{file}"),
            format!("/api/tickets/web/T-9999/runs/{RUN}/{file}"),
        ];
        let mut bodies = Vec::new();
        for uri in bad {
            let (s, b) = send(&a.app, req("GET", &uri, Body::empty())).await;
            assert_eq!(s, StatusCode::NOT_FOUND, "{uri}");
            let text = String::from_utf8(b).unwrap();
            assert!(
                !text.contains("SECRETTEXT") && !text.contains("loose") && !text.contains(RUN),
                "{text}"
            );
            bodies.push(text);
        }
        assert!(
            bodies.windows(2).all(|w| w[0] == w[1]),
            "bodies differ: {bodies:?}"
        );
    }
}

// Projects: the REST front door, with a fake `gh` program.
mod projects_api {
    use super::*;
    use millhouse::config::Config;
    use millhouse::gh::Gh;
    use millhouse::projects::Projects;
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;

    const CFG: &str = r#"
tickets_dir = "/unused"
[contexts.personal]
repo_url_template = "https://github.com/acme/{project}.git"
"#;

    fn app_with_projects(gh_body: &str) -> App {
        app_with_sync(gh_body, None)
    }

    fn app_with_sync(
        gh_body: &str,
        sync: Option<(millhouse::agent_setup::AgentSetup, Vec<String>)>,
    ) -> App {
        let a = app();
        let home = a._dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let gh_path = home.join("gh");
        std::fs::write(&gh_path, format!("#!/bin/sh\n{gh_body}\n")).unwrap();
        std::fs::set_permissions(&gh_path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let cfg: Config = toml::from_str(CFG).unwrap();
        let gh = Gh {
            program: gh_path,
            create_limit: Duration::from_secs(2),
            view_limit: Duration::from_secs(2),
        };
        let mut projects = Projects::new(&home, a.store.clone(), &cfg, gh, a.changes.clone());
        if let Some((setup, existing)) = sync {
            projects = projects
                .with_agent_setup(setup)
                .with_sandbox_lister(std::sync::Arc::new(move || {
                    let existing = existing.clone();
                    Box::pin(async move { Ok(existing) })
                }));
        }
        let app = millhouse::http::router_with_projects(
            a.store.clone(),
            TOKEN.to_string(),
            a.web.clone(),
            a.changes.clone(),
            millhouse::mcp::HostPaths::default(),
            RunnerStatus::default(),
            None,
            Some(projects),
        );
        App { app, ..a }
    }

    use millhouse::github_token::{BoxFut, GithubTokens, TokenCheck, TokenStore};
    use std::sync::{Arc, Mutex};

    struct FakeStore {
        sets: Mutex<Vec<(String, String)>>,
        fail: Option<String>,
    }
    impl TokenStore for FakeStore {
        fn set(&self, name: &str, token: &str) -> Result<(), String> {
            if let Some(e) = &self.fail {
                return Err(e.clone());
            }
            self.sets.lock().unwrap().push((name.into(), token.into()));
            Ok(())
        }
        fn names(&self) -> Result<Vec<String>, String> {
            Ok(self
                .sets
                .lock()
                .unwrap()
                .iter()
                .map(|s| s.0.clone())
                .collect())
        }
        fn remove(&self, name: &str) -> Result<(), String> {
            self.sets.lock().unwrap().retain(|s| s.0 != name);
            Ok(())
        }
    }
    struct FakeCheck(Result<(), String>, Mutex<Vec<String>>);
    impl TokenCheck for FakeCheck {
        fn check<'a>(
            &'a self,
            o: &'a str,
            r: &'a str,
            t: &'a str,
        ) -> BoxFut<'a, Result<(), String>> {
            self.1.lock().unwrap().push(format!("{o}/{r}:{t}"));
            let r = self.0.clone();
            Box::pin(async move { r })
        }
    }

    struct Tokens {
        app: App,
        store: Arc<FakeStore>,
        check: Arc<FakeCheck>,
        grants: Arc<Mutex<Vec<(String, String, String)>>>,
    }

    fn app_with_tokens(check: Result<(), String>, store_fail: Option<&str>) -> Tokens {
        let a = app();
        let home = a._dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let cfg: Config = toml::from_str(&format!(
            "{CFG}[contexts.work]\nrepo_url_template = \"https://github.com/acme-work/{{project}}.git\"\n"
        ))
        .unwrap();
        let gh = Gh {
            program: home.join("gh"),
            create_limit: Duration::from_secs(2),
            view_limit: Duration::from_secs(2),
        };
        let store = Arc::new(FakeStore {
            sets: Mutex::new(vec![]),
            fail: store_fail.map(String::from),
        });
        let check = Arc::new(FakeCheck(check, Mutex::new(vec![])));
        let grants = Arc::new(Mutex::new(vec![]));
        let g = grants.clone();
        let projects = Projects::new(&home, a.store.clone(), &cfg, gh, a.changes.clone())
            .with_github_tokens(GithubTokens {
                store: store.clone(),
                check: check.clone(),
                grant: Arc::new(move |s, u, v| {
                    g.lock().unwrap().push((s, u, v));
                    Box::pin(async { Ok(()) })
                }),
            });
        let app = millhouse::http::router_with_projects(
            a.store.clone(),
            TOKEN.to_string(),
            a.web.clone(),
            a.changes.clone(),
            millhouse::mcp::HostPaths::default(),
            RunnerStatus::default(),
            None,
            Some(projects),
        );
        Tokens {
            app: App { app, ..a },
            store,
            check,
            grants,
        }
    }

    fn ticket(a: &App, project: &str, blocked: Option<&str>) -> String {
        ticket_in(a, project, blocked, "personal")
    }

    /// A ticket of `project`, registered in `context` when it is not yet.
    fn ticket_in(a: &App, project: &str, blocked: Option<&str>, context: &str) -> String {
        use millhouse::ticket::Status;
        let dir = a
            ._dir
            .path()
            .join("home")
            .join(millhouse::projects::PROJECTS_DIR);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(format!("{project}.toml"));
        if !file.exists() {
            std::fs::write(
                file,
                format!("context = \"{context}\"\ncreated_at = \"2026-11-21T10:00:00Z\"\n"),
            )
            .unwrap();
        }
        let t = a
            .store
            .create(
                millhouse::store::NewTicket {
                    title: "t".into(),
                    project: project.into(),
                    tags: vec![],
                    description: String::new(),
                    priority: None,
                },
                "me",
            )
            .unwrap();
        a.store.queue(&t.id, "me").unwrap();
        a.store
            .set_status(&t.id, Status::Working, None, "runner")
            .unwrap();
        a.store
            .set_blocked_if(&t.id, Status::Working, Some("x"), blocked, "runner")
            .unwrap();
        t.id
    }

    fn token_post(name: &str, token: &str) -> Request<Body> {
        json_req(
            "POST",
            &format!("/api/projects/{name}/github-token"),
            json!({ "token": token }),
        )
    }

    #[tokio::test]
    async fn github_token_route_stores_grants_and_requeues() {
        use millhouse::ticket::Status;
        let t = app_with_tokens(Ok(()), None);
        let a = &t.app;
        let (one, two) = (
            ticket(a, "foo", Some("github_token")),
            ticket(a, "foo", Some("github_token")),
        );
        let other = ticket(a, "bar", Some("github_token"));
        let plain = ticket(a, "foo", None);
        let (s, v) = send_json(&a.app, token_post("foo", "tok-test")).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        let mut got: Vec<String> = v["queued"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_str().unwrap().into())
            .collect();
        got.sort();
        let mut want = vec![one.clone(), two.clone()];
        want.sort();
        assert_eq!(got, want);
        assert!(!v.to_string().contains("tok-test"));
        assert_eq!(v["not_queued"], json!([]));
        for id in [&one, &two] {
            assert_eq!(a.store.get(id).unwrap().status, Status::Queued);
        }
        assert_eq!(a.store.get(&other).unwrap().status, Status::Blocked);
        assert_eq!(a.store.get(&plain).unwrap().status, Status::Blocked);
        assert_eq!(
            *t.store.sets.lock().unwrap(),
            vec![("FOO_GITHUB_TOKEN".to_string(), "tok-test".to_string())]
        );
        assert_eq!(
            *t.check.1.lock().unwrap(),
            vec!["acme/foo:tok-test".to_string()]
        );
        assert_eq!(
            *t.grants.lock().unwrap(),
            vec![(
                "mh-p-foo".to_string(),
                "https://github.com/acme/foo.git".to_string(),
                "FOO_GITHUB_TOKEN".to_string()
            )]
        );
        let home = a._dir.path().join("home");
        let f = home.join("github-tokens.toml");
        let text = std::fs::read_to_string(&f).unwrap();
        assert!(
            text.contains("project = \"foo\"") && !text.contains("tok-test"),
            "{text}"
        );
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&f).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[tokio::test]
    async fn github_token_route_grants_the_sandbox_of_the_project_context() {
        use millhouse::ticket::Status;
        let t = app_with_tokens(Ok(()), None);
        let a = &t.app;
        let id = ticket_in(a, "foo", Some("github_token"), "work");
        let (s, v) = send_json(&a.app, token_post("foo", "tok-test")).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(a.store.get(&id).unwrap().status, Status::Queued);
        let grants = t.grants.lock().unwrap();
        assert_eq!(
            *grants,
            vec![(
                "mh-w-foo".to_string(),
                "https://github.com/acme-work/foo.git".to_string(),
                "FOO_GITHUB_TOKEN".to_string()
            )]
        );
        assert_eq!(
            *t.check.1.lock().unwrap(),
            vec!["acme-work/foo:tok-test".to_string()]
        );
        assert_eq!(t.store.sets.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn github_token_route_trims_and_rejects_empty() {
        let t = app_with_tokens(Ok(()), None);
        ticket(&t.app, "foo", Some("github_token"));
        let (s, v) = send_json(&t.app.app, token_post("foo", "  \n ")).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
        let (s, _) = send_json(&t.app.app, token_post("foo", " tok-te st\n │-x\r\n")).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(t.store.sets.lock().unwrap()[0].1, "tok-test-x");
        let (s, v) = send_json(&t.app.app, token_post("nope", "tok-test")).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{v}");
    }

    #[tokio::test]
    async fn github_token_route_404_message_when_the_token_cannot_see_the_repo() {
        let msg = "the token cannot see acme/foo: pick it under Repository access";
        let t = app_with_tokens(Err(msg.into()), None);
        let id = ticket(&t.app, "foo", Some("github_token"));
        let (s, v) = send_json(&t.app.app, token_post("foo", "tok-test")).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
        assert_eq!(v["error"], format!("check: {msg}"));
        assert!(t.store.sets.lock().unwrap().is_empty());
        assert_eq!(
            t.app.store.get(&id).unwrap().status,
            millhouse::ticket::Status::Blocked
        );
    }

    #[tokio::test]
    async fn github_token_route_reports_a_hung_store() {
        let t = app_with_tokens(Ok(()), Some("osh mcp secret set did not finish in 10 s"));
        let id = ticket(&t.app, "foo", Some("github_token"));
        let (s, v) = send_json(&t.app.app, token_post("foo", "tok-test")).await;
        assert_eq!(s, StatusCode::BAD_GATEWAY, "{v}");
        assert!(v["error"].as_str().unwrap().starts_with("store:"), "{v}");
        assert!(!v.to_string().contains("tok-test"));
        assert_eq!(
            t.app.store.get(&id).unwrap().status,
            millhouse::ticket::Status::Blocked
        );
        assert!(t.grants.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn projects_list_has_the_token_link_and_days_left() {
        let t = app_with_tokens(Ok(()), None);
        ticket(&t.app, "foo", Some("github_token"));
        let (_, v) = send_json(&t.app.app, req("GET", "/api/projects", Body::empty())).await;
        let g = &v[0]["github_token"];
        assert!(
            g["link"]
                .as_str()
                .unwrap()
                .contains("name=millhouse%20foo&"),
            "{v}"
        );
        assert!(g["days_left"].is_null());
        let (s, _) = send_json(&t.app.app, token_post("foo", "tok-test")).await;
        assert_eq!(s, StatusCode::OK);
        let (_, v) = send_json(&t.app.app, req("GET", "/api/projects", Body::empty())).await;
        assert_eq!(v[0]["github_token"]["days_left"], 30);
    }

    #[tokio::test]
    async fn contexts_are_listed_and_added_without_a_restart() {
        let a = app_with_projects("echo octo");
        let home = a._dir.path().join("home");
        std::fs::write(home.join("config.toml"), CFG).unwrap();
        let (s, v) = send_json(&a.app, req("GET", "/api/contexts", Body::empty())).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(v["contexts"], serde_json::json!(["personal"]));
        assert_eq!(v["available"], serde_json::json!(["work"]));
        assert_eq!(
            v["default_template"],
            "https://github.com/octo/{project}.git"
        );
        assert_eq!(
            v["config_path"],
            home.join("config.toml").display().to_string()
        );
        let new = serde_json::json!({"name":"foo","context":"work"});
        let (s, v) = send_json(
            &a.app,
            json_req("POST", "/api/projects/existing", new.clone()),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert!(
            v["error"]
                .as_str()
                .unwrap()
                .contains("no [contexts.work]; it needs repo_url_template"),
            "{v}"
        );
        let bad = serde_json::json!({"name":"work","repo_url_template":"nope"});
        let (s, _) = send_json(&a.app, json_req("POST", "/api/contexts", bad)).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        let ok = serde_json::json!({"name":"work","repo_url_template":"https://github.com/octo/{project}.git"});
        let (s, v) = send_json(&a.app, json_req("POST", "/api/contexts", ok.clone())).await;
        assert_eq!(s, StatusCode::CREATED, "{v}");
        let (s, _) = send_json(&a.app, json_req("POST", "/api/projects/existing", new)).await;
        assert_eq!(s, StatusCode::CREATED);
        let (s, _) = send_json(&a.app, json_req("POST", "/api/contexts", ok)).await;
        assert_eq!(s, StatusCode::CONFLICT);
        assert!(
            std::fs::read_to_string(home.join("config.toml"))
                .unwrap()
                .contains("[contexts.work]")
        );
    }

    #[tokio::test]
    async fn a_context_is_read_edited_and_removed_through_the_api() {
        let a = app_with_projects("echo octo");
        let home = a._dir.path().join("home");
        let cfg = format!("# top\n{CFG}# tail\n");
        std::fs::write(home.join("config.toml"), &cfg).unwrap();
        let put = |name: &str, text: &str| {
            json_req(
                "PUT",
                &format!("/api/contexts/{name}"),
                serde_json::json!({ "text": text }),
            )
        };
        let (s, v) = send_json(&a.app, req("GET", "/api/contexts/personal", Body::empty())).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(v["editable"], true);
        assert_eq!(v["image"], "claude-code:latest");
        assert_eq!(v["projects"], serde_json::json!([]));
        assert!(
            v["text"]
                .as_str()
                .unwrap()
                .starts_with("[contexts.personal]\n")
        );
        assert!(v["applies"].as_str().unwrap().contains("next run"));
        let (_, v) = send_json(&a.app, req("GET", "/api/contexts", Body::empty())).await;
        assert_eq!(v["details"][0]["name"], "personal");
        assert!(v["applies"].is_string());
        let (s, _) = send_json(&a.app, req("GET", "/api/contexts/work", Body::empty())).await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        let (s, _) = send_json(&a.app, req("GET", "/api/contexts/a.b", Body::empty())).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);

        let new = "[contexts.personal]\nrepo_url_template = \"https://github.com/me/{project}.git\"\nimage = \"mine:1\"\nstage_max_secs = 600\n";
        let (s, v) = send_json(&a.app, put("personal", new)).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(v["image"], "mine:1");
        assert_eq!(v["stage_max_secs"], 600);
        let text = std::fs::read_to_string(home.join("config.toml")).unwrap();
        assert!(
            text.starts_with("# top\n") && text.ends_with("# tail\n"),
            "{text}"
        );
        assert!(text.contains(new), "{text}");
        // live: a new project of that context takes the new template
        let (_, v) = send_json(&a.app, req("GET", "/api/contexts/personal", Body::empty())).await;
        assert_eq!(
            v["repo_url_template"],
            "https://github.com/me/{project}.git"
        );

        // one field: only that key changes; a refused value is a 422 and writes nothing
        let field = |name: &str, f: &str, v: serde_json::Value| {
            json_req(
                "PUT",
                &format!("/api/contexts/{name}/field"),
                serde_json::json!({"field": f, "value": v}),
            )
        };
        let (s, v) = send_json(
            &a.app,
            field("personal", "image", serde_json::json!("two:2")),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(v["image"], "two:2");
        assert_eq!(v["stage_max_secs"], 600);
        let after = std::fs::read_to_string(home.join("config.toml")).unwrap();
        assert!(
            after.contains("image = \"two:2\"") && after.ends_with("# tail\n"),
            "{after}"
        );
        let (s, v) = send_json(
            &a.app,
            field("personal", "stage_max_secs", serde_json::Value::Null),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert!(v["stage_max_secs"].is_null());
        let (s, v) = send_json(
            &a.app,
            field("personal", "toolchains", serde_json::json!(["go"])),
        )
        .await;
        assert_eq!(
            (s, &v["toolchains"]),
            (StatusCode::OK, &serde_json::json!(["go"]))
        );
        let kept = std::fs::read_to_string(home.join("config.toml")).unwrap();
        for (f, val) in [
            ("repo_url_template", serde_json::json!("nope")),
            ("providers", serde_json::json!([])),
            ("stage_max_secs", serde_json::json!(0)),
            ("image", serde_json::json!(5.5)),
            ("name", serde_json::json!("x")),
        ] {
            let (s, v) = send_json(&a.app, field("personal", f, val)).await;
            assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{f}: {v}");
            assert!(v["error"].as_str().is_some_and(|e| !e.is_empty()));
        }
        let (s, _) = send_json(&a.app, field("work", "image", serde_json::json!("x"))).await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        let (s, _) = send_json(&a.app, field("a.b", "image", serde_json::json!("x"))).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert_eq!(
            std::fs::read_to_string(home.join("config.toml")).unwrap(),
            kept
        );
        let text = kept;

        for (name, text, code) in [
            (
                "personal",
                "[contexts.work]\nrepo_url_template = \"https://github.com/me/{project}.git\"\n",
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                "personal",
                "[contexts.personal]\nrepo_url_template = \"nope\"\n",
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            ("work", new, StatusCode::NOT_FOUND),
            (
                "personal",
                &"#".repeat(70_000),
                StatusCode::PAYLOAD_TOO_LARGE,
            ),
        ] {
            let (s, v) = send_json(&a.app, put(name, text)).await;
            assert_eq!(s, code, "{name}: {v}");
        }
        assert_eq!(
            std::fs::read_to_string(home.join("config.toml")).unwrap(),
            text
        );

        // the only context stays; a second one can go, a used one cannot
        let (s, _) = send_json(
            &a.app,
            req("DELETE", "/api/contexts/personal", Body::empty()),
        )
        .await;
        assert_eq!(s, StatusCode::CONFLICT);
        let ok = serde_json::json!({"name":"work","repo_url_template":"https://github.com/octo/{project}.git"});
        let (s, _) = send_json(&a.app, json_req("POST", "/api/contexts", ok.clone())).await;
        assert_eq!(s, StatusCode::CREATED);
        let (s, _) = send_json(&a.app, req("DELETE", "/api/contexts/work", Body::empty())).await;
        assert_eq!(s, StatusCode::OK);
        assert!(
            !std::fs::read_to_string(home.join("config.toml"))
                .unwrap()
                .contains("contexts.work")
        );
        let (s, _) = send_json(&a.app, req("GET", "/api/contexts/work", Body::empty())).await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        let (s, _) = send_json(&a.app, json_req("POST", "/api/contexts", ok)).await;
        assert_eq!(s, StatusCode::CREATED);
        let new = serde_json::json!({"name":"foo","context":"work"});
        let (s, _) = send_json(&a.app, json_req("POST", "/api/projects/existing", new)).await;
        assert_eq!(s, StatusCode::CREATED);
        let (s, v) = send_json(&a.app, req("GET", "/api/contexts/work", Body::empty())).await;
        assert_eq!(
            (s, &v["projects"]),
            (StatusCode::OK, &serde_json::json!(["foo"]))
        );
        let (s, v) = send_json(&a.app, req("DELETE", "/api/contexts/work", Body::empty())).await;
        assert_eq!(s, StatusCode::CONFLICT, "{v}");
        assert!(v["error"].as_str().unwrap().contains("foo"), "{v}");
        let (_, v) = send_json(&a.app, req("GET", "/api/contexts", Body::empty())).await;
        assert_eq!(v["details"][1]["projects"], serde_json::json!(["foo"]));
    }

    #[tokio::test]
    async fn post_agent_setup_returns_rows() {
        let d = tempfile::tempdir().unwrap();
        let osh = d.path().join("osh");
        std::fs::write(
            &osh,
            "#!/bin/sh\necho '{\"status\":\"applied\",\"applied\":[\"a\"]}'\n",
        )
        .unwrap();
        std::fs::set_permissions(&osh, std::fs::Permissions::from_mode(0o755)).unwrap();
        let setup = millhouse::agent_setup::AgentSetup::new(
            osh,
            Duration::from_secs(10),
            d.path().join("cwd"),
        );
        let a = app_with_sync("exit 0", Some((setup, vec!["mh-p-foo".to_string()])));
        let ok = serde_json::json!({"name":"foo","context":"personal"});
        let (s, _) = send_json(&a.app, json_req("POST", "/api/projects/existing", ok)).await;
        assert_eq!(s, StatusCode::CREATED);
        let (s, v) = send_json(
            &a.app,
            req("POST", "/api/projects/foo/agent-setup", Body::empty()),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(
            v,
            serde_json::json!([{"sandbox":"mh-p-foo","context":"personal",
                "message":"agent setup applied (1 items)"}])
        );
        let (s, _) = send_json(
            &a.app,
            req("POST", "/api/projects/nope/agent-setup", Body::empty()),
        )
        .await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        // Sync off: a 400 with the reason.
        let b = app_with_projects("exit 0");
        let (s, v) = send_json(
            &b.app,
            req("POST", "/api/projects/foo/agent-setup", Body::empty()),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert!(v.to_string().contains("agent_sync"), "{v}");
    }

    #[tokio::test]
    async fn projects_need_the_token() {
        let a = app_with_projects("exit 0");
        let r = Request::get("/api/projects").body(Body::empty()).unwrap();
        let (s, _) = send_json(&a.app, r).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn list_projects_has_only_registered_ones() {
        let a = app_with_projects("exit 0");
        let body = json!({"name": "bar", "context": "personal"});
        let (s, _) = send_json(&a.app, json_req("POST", "/api/projects/existing", body)).await;
        assert_eq!(s, StatusCode::CREATED);
        for project in ["old", "bar"] {
            a.store
                .create(
                    millhouse::store::NewTicket {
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
        let (s, v) = send_json(&a.app, req("GET", "/api/projects", Body::empty())).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(v.as_array().unwrap().len(), 1, "{v}");
        assert_eq!(v[0]["name"], "bar");
        assert_eq!(v[0]["context"], "personal");
        assert!(v[0].get("registered").is_none(), "{v}");
        assert_eq!(v[0]["counts"]["backlog"], 1);
    }

    #[tokio::test]
    async fn create_project_returns_201_with_ticket() {
        let a = app_with_projects("exit 0");
        let body = json!({"name": "foo", "context": "personal", "description": "A CLI"});
        let (s, v) = send_json(&a.app, json_req("POST", "/api/projects", body)).await;
        assert_eq!(s, StatusCode::CREATED, "{v}");
        assert_eq!(v["clone_command"], "gh repo clone acme/foo");
        let id = v["ticket_id"].as_str().unwrap();
        let t = a.store.get(id).unwrap();
        assert_eq!(t.history[0].actor, "owner");
    }

    #[tokio::test]
    async fn create_project_errors_map_to_statuses() {
        let a = app_with_projects("exit 0");
        let ok = json!({"name": "foo", "context": "personal", "description": "d"});
        let (s, _) = send_json(&a.app, json_req("POST", "/api/projects", ok.clone())).await;
        assert_eq!(s, StatusCode::CREATED);
        let (s, v) = send_json(&a.app, json_req("POST", "/api/projects", ok)).await;
        assert_eq!(s, StatusCode::CONFLICT, "{v}");
        assert_error(&v);
        let bad = json!({"name": "../x", "context": "personal", "description": "d"});
        let (s, v) = send_json(&a.app, json_req("POST", "/api/projects", bad)).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
        let extra = json!({"name": "z", "context": "personal", "description": "d", "x": 1});
        let (s, _) = send_json(&a.app, json_req("POST", "/api/projects", extra)).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);

        let a = app_with_projects("echo 'gh: not logged in' >&2; exit 4");
        let body = json!({"name": "foo", "context": "personal", "description": "d"});
        let (s, v) = send_json(&a.app, json_req("POST", "/api/projects", body)).await;
        assert_eq!(s, StatusCode::BAD_GATEWAY, "{v}");
        assert!(
            v["error"].as_str().unwrap().contains("not logged in"),
            "{v}"
        );
    }

    #[tokio::test]
    async fn add_existing_project_returns_201() {
        let a = app_with_projects("exit 0");
        let body = json!({"name": "bar", "context": "personal"});
        let (s, v) = send_json(&a.app, json_req("POST", "/api/projects/existing", body)).await;
        assert_eq!(s, StatusCode::CREATED, "{v}");
        assert_eq!(v["project"]["name"], "bar");
    }

    #[tokio::test]
    async fn toolchains_routes_read_and_set_a_projects_list() {
        let a = app_with_projects("exit 0");
        let body = json!({"name": "bar", "context": "personal", "toolchains": ["go"]});
        let (s, v) = send_json(&a.app, json_req("POST", "/api/projects/existing", body)).await;
        assert_eq!(s, StatusCode::CREATED, "{v}");
        assert_eq!(v["project"]["toolchains"][0]["id"], "go");
        assert_eq!(v["project"]["toolchains"][0]["state"], "home");
        let (s, v) = send_json(
            &a.app,
            req("GET", "/api/projects/bar/toolchains", Body::empty()),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(v["toolchains"][0]["source"], "owner");
        assert_eq!(v["catalog"].as_array().unwrap().len(), 6);
        assert_eq!(v["context_image"], "claude-code:latest");
        let put = json_req(
            "PUT",
            "/api/projects/bar/toolchains",
            json!({"toolchains": ["go", "rust"]}),
        );
        let (s, v) = send_json(&a.app, put).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(v["added"], json!(["rust"]));
        assert_eq!(v["needs_image"], json!(["rust"]));
        assert_eq!(v["next_run"], json!([]));
        assert_eq!(v["toolchains"].as_array().unwrap().len(), 2);
        // errors
        let bad = json_req(
            "PUT",
            "/api/projects/bar/toolchains",
            json!({"toolchains": ["cobol"]}),
        );
        assert_eq!(send_json(&a.app, bad).await.0, StatusCode::BAD_REQUEST);
        let extra = json_req(
            "PUT",
            "/api/projects/bar/toolchains",
            json!({"toolchains": [], "x": 1}),
        );
        assert_eq!(send_json(&a.app, extra).await.0, StatusCode::BAD_REQUEST);
        let none = json_req(
            "PUT",
            "/api/projects/nope/toolchains",
            json!({"toolchains": []}),
        );
        assert_eq!(send_json(&a.app, none).await.0, StatusCode::NOT_FOUND);
        let (s, _) = send_json(
            &a.app,
            req("GET", "/api/projects/nope/toolchains", Body::empty()),
        )
        .await;
        assert_eq!(s, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn projects_off_answers_503() {
        let a = app();
        let (s, v) = send_json(&a.app, req("GET", "/api/projects", Body::empty())).await;
        assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(v["error"], "projects are not available on this server");
    }

    #[tokio::test]
    async fn image_routes_hand_the_preview_and_the_confirm_to_the_runner() {
        use millhouse::runner_state::{ImageCall, ImageFail, ImageStep, ImageWork};
        let calls = Arc::new(std::sync::Mutex::new(Vec::<ImageCall>::new()));
        let status = RunnerStatus::default();
        status.set_running();
        let seen = calls.clone();
        status.set_image_flow(Some(Arc::new(move |c: ImageCall| {
            seen.lock().unwrap().push(c.clone());
            Box::pin(async move {
                match c {
                    ImageCall::Preview { project } if project == "bob" => {
                        Ok(json!({"project": "bob", "confirm_code": "abcd1234"}))
                    }
                    ImageCall::Preview { project } if project == "busy" => {
                        Err(ImageFail::Busy("a build runs".into()))
                    }
                    ImageCall::Preview { project } if project == "osh" => {
                        Err(ImageFail::Osh("osh unreachable".into()))
                    }
                    ImageCall::Preview { .. } => Err(ImageFail::NotFound("no project".into())),
                    ImageCall::Confirm { code, .. } if code == "abcd1234" => {
                        Ok(json!({"started": true}))
                    }
                    ImageCall::Confirm { .. } => Err(ImageFail::Invalid("preview again".into())),
                }
            })
        })));
        let a = removal_app(&status);
        let get = |p: &str| req("GET", &format!("/api/projects/{p}/image"), Body::empty());
        let (s, v) = send_json(&a.app, get("bob")).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(v["confirm_code"], "abcd1234");
        assert_eq!(send_json(&a.app, get("busy")).await.0, StatusCode::CONFLICT);
        assert_eq!(
            send_json(&a.app, get("osh")).await.0,
            StatusCode::BAD_GATEWAY
        );
        assert_eq!(
            send_json(&a.app, get("nope")).await.0,
            StatusCode::NOT_FOUND
        );
        let post = |body: Value| json_req("POST", "/api/projects/bob/image", body);
        let (s, v) = send_json(&a.app, post(json!({"code": "abcd1234", "answer": "build"}))).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(v["started"], true);
        let (s, _) = send_json(&a.app, post(json!({"code": "x", "answer": "build"}))).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        let (s, _) = send_json(
            &a.app,
            post(json!({"code": "x", "answer": "build", "y": 1})),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        let big = "x".repeat(8000);
        let (s, _) = send_json(&a.app, post(json!({"code": big, "answer": "build"}))).await;
        assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE);
        assert!(calls.lock().unwrap().contains(&ImageCall::Confirm {
            project: "bob".into(),
            code: "abcd1234".into(),
            answer: "build".into(),
        }));
        // The list shows the sandbox's image work on the project.
        status.set_image_work(
            "mh-p-bob",
            Some(ImageWork {
                sandbox: "mh-p-bob".into(),
                answer: "build".into(),
                image: "mh-tc-1:latest".into(),
                step: ImageStep::Build,
                running: true,
                error: None,
            }),
        );
        let (_, v) = send_json(&a.app, req("GET", "/api/projects", Body::empty())).await;
        let bob = v
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == "bob")
            .unwrap();
        assert_eq!(bob["image_work"]["step"], "build", "{bob}");
        assert_eq!(bob["image_work"]["running"], true);
        // With the runner off the routes say so.
        status.set_stopped("off");
        assert_eq!(
            send_json(&a.app, get("bob")).await.0,
            StatusCode::SERVICE_UNAVAILABLE
        );
    }

    /// An app with Projects wired to `status` (whose teardown the caller sets) and one
    /// registered project `bob` with one ticket.
    fn removal_app(status: &RunnerStatus) -> App {
        let a = app();
        let home = a._dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let cfg: Config = toml::from_str(CFG).unwrap();
        let gh = Gh {
            program: home.join("gh"),
            create_limit: Duration::from_secs(2),
            view_limit: Duration::from_secs(2),
        };
        let projects = Projects::new(&home, a.store.clone(), &cfg, gh, a.changes.clone())
            .with_runner(status.clone());
        let app = millhouse::http::router_with_projects(
            a.store.clone(),
            TOKEN.to_string(),
            a.web.clone(),
            a.changes.clone(),
            millhouse::mcp::HostPaths::default(),
            status.clone(),
            None,
            Some(projects),
        );
        let a = App { app, ..a };
        ticket_in(&a, "bob", None, "personal");
        a
    }

    fn teardown_with(r: Result<(), String>) -> millhouse::runner_state::ProjectTeardown {
        Arc::new(move |t| {
            let r = match (&t, &r) {
                (millhouse::runner_state::Teardown::Sandbox { .. }, Err(e)) => Err(e.clone()),
                _ => Ok(()),
            };
            Box::pin(async move { r })
        })
    }

    fn running_status(r: Result<(), String>) -> RunnerStatus {
        let s = RunnerStatus::default();
        s.set_running();
        s.set_project_teardown(Some(teardown_with(r)));
        s
    }

    async fn preview_code(a: &App, name: &str) -> String {
        let (s, v) = send_json(
            &a.app,
            req(
                "GET",
                &format!("/api/projects/{name}/removal"),
                Body::empty(),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        v["confirm_code"].as_str().unwrap().to_string()
    }

    fn delete_req(name: &str, body: Value) -> Request<Body> {
        json_req("DELETE", &format!("/api/projects/{name}"), body)
    }

    #[tokio::test]
    async fn removal_preview_then_delete_removes_the_project() {
        let a = removal_app(&running_status(Ok(())));
        let (s, _) = send_json(
            &a.app,
            req("GET", "/api/projects/nope/removal", Body::empty()),
        )
        .await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        let (s, v) = send_json(
            &a.app,
            req("GET", "/api/projects/bob/removal", Body::empty()),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(v["sandbox"], "mh-p-bob");
        let c = v["confirm_code"].as_str().unwrap().to_string();
        assert_eq!(c.len(), 8);
        assert_eq!(v["deletes"][0], "1 ticket and its attachments");
        // The name must match exactly.
        let (s, _) = send_json(
            &a.app,
            delete_req("bob", json!({"confirm": "Bob", "code": c})),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        // That attempt spent the code.
        let (s, v) = send_json(
            &a.app,
            delete_req("bob", json!({"confirm": "bob", "code": c})),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert_eq!(v["error"], millhouse::projects::CODE_REFUSED);
        let c2 = preview_code(&a, "bob").await;
        let (s, _) = send_json(
            &a.app,
            delete_req("bob", json!({"confirm": "bob", "code": c2, "x": 1})),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        let c3 = preview_code(&a, "bob").await;
        let (s, v) = send_json(
            &a.app,
            delete_req("bob", json!({"confirm": "bob", "code": c3})),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(v["project"], "bob");
        let (_, v) = send_json(&a.app, req("GET", "/api/projects", Body::empty())).await;
        assert!(
            v.as_array().unwrap().iter().all(|p| p["name"] != "bob"),
            "{v}"
        );
    }

    #[tokio::test]
    async fn a_failed_removal_says_the_step() {
        let a = removal_app(&running_status(Err("osh refused: busy".into())));
        let c = preview_code(&a, "bob").await;
        let (s, v) = send_json(
            &a.app,
            delete_req("bob", json!({"confirm": "bob", "code": c})),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_GATEWAY, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap()
                .starts_with("deleting the sandbox failed: "),
            "{v}"
        );
    }

    #[tokio::test]
    async fn answer_to_a_removing_projects_ticket_is_a_conflict() {
        let status = running_status(Ok(()));
        status.set_answerer(Some(Arc::new(|_, _| {
            Box::pin(async { Err(millhouse::runner::AnswerError::Removing("bob".into())) })
        })));
        let a = removal_app(&status);
        let id = ticket_in(&a, "bob", None, "personal");
        let (s, v) = send_json(
            &a.app,
            json_req(
                "POST",
                &format!("/api/tickets/{id}/answer"),
                json!({"text": "yes"}),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::CONFLICT, "{v}");
        assert_eq!(v["error"], "project bob is being removed");
    }
}

mod usage {
    use super::*;
    use millhouse::usage::Usage;

    fn app_with_usage() -> App {
        let a = app();
        let home = a._dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let usage = Usage::open(&home);
        usage
            .store(millhouse::usage::Reading {
                windows: vec![millhouse::usage::Window {
                    name: "week".into(),
                    utilization: 0.02,
                    resets: Some("Dec 11 at 11pm".into()),
                }],
                read_at: time::OffsetDateTime::now_utc(),
            })
            .unwrap();
        let app = millhouse::http::router_with_usage(
            a.store.clone(),
            TOKEN.to_string(),
            a.web.clone(),
            a.changes.clone(),
            millhouse::mcp::HostPaths::default(),
            RunnerStatus::default(),
            None,
            None,
            Some(usage),
        );
        App { app, ..a }
    }

    #[tokio::test]
    async fn usage_endpoint_returns_readings() {
        let a = app_with_usage();
        let (s, v) = send_json(&a.app, req("GET", "/api/usage", Body::empty())).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(
            v["windows"][0],
            json!({"name":"week","utilization":0.02,"resets":"Dec 11 at 11pm"})
        );
        let at = v["read_at"].as_str().unwrap();
        time::OffsetDateTime::parse(at, &time::format_description::well_known::Rfc3339).unwrap();
        // Without a usage file the answer is an empty object.
        let (s, v) = send_json(&app().app, req("GET", "/api/usage", Body::empty())).await;
        assert_eq!((s, v), (StatusCode::OK, json!({})));
    }

    #[tokio::test]
    async fn usage_endpoint_needs_token() {
        let a = app_with_usage();
        let r = Request::get("/api/usage").body(Body::empty()).unwrap();
        let (s, _) = send_json(&a.app, r).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
    }
}

// ---- read-only additions for the terminal app ----

mod cockpit {
    use super::*;
    use millhouse::runner_state::{StepProgress, WaitReason};
    use millhouse::transcripts::{StepMeta, Transcripts};

    /// An app whose home (playbooks, saved runs) is `<dir>/home` and which allows
    /// `max_concurrent` runs at once.
    fn app_with_home(max_concurrent: usize) -> (App, std::path::PathBuf, RunnerStatus) {
        let a = app();
        let home = a._dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let status = RunnerStatus::default();
        let app = millhouse::http::router_with_plans(
            a.store.clone(),
            TOKEN.to_string(),
            a.web.clone(),
            a.changes.clone(),
            millhouse::mcp::HostPaths::default(),
            status.clone(),
            Some(Transcripts::new(&home)),
            None,
            None,
            Some(home.join("playbooks")),
            max_concurrent,
        );
        (App { app, ..a }, home, status)
    }

    fn mk(app: &App) -> String {
        mk_ticket(app)
    }

    #[tokio::test]
    async fn runner_status_has_job_claude_waiting() {
        let (a, _, status) = app_with_home(1);
        status.set_step(
            "T-0001",
            StepProgress {
                step: "agent".into(),
                index: 2,
                total: 4,
                attempt: 1,
                job: Some("job-9".into()),
                claude: true,
                ..Default::default()
            },
        );
        status.set_step(
            "T-0002",
            StepProgress {
                step: "agent".into(),
                waiting: Some(WaitReason::Slot),
                ..Default::default()
            },
        );
        let (s, v) = send_json(&a.app, req("GET", "/api/runner", Body::empty())).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        let t = v["tickets"].as_array().unwrap();
        assert_eq!(t[0]["job"], "job-9");
        assert_eq!(t[0]["claude"], true);
        assert!(t[0]["waiting"].is_null());
        assert!(t[1]["job"].is_null());
        assert_eq!(t[1]["claude"], false);
        assert_eq!(t[1]["waiting"], "slot");
    }

    #[tokio::test]
    async fn runner_status_has_a_wait_before_the_first_step() {
        let (a, _, status) = app_with_home(1);
        let why = "waiting for sandbox mh-p-app to finish being created";
        status.set_pre_wait("T-0003", why);
        let (s, v) = send_json(&a.app, req("GET", "/api/runner", Body::empty())).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(v["tickets"], json!([{"id": "T-0003", "waiting": why}]));
        status.clear_pre_wait("T-0003");
        let (_, v) = send_json(&a.app, req("GET", "/api/runner", Body::empty())).await;
        assert_eq!(v["tickets"], json!([]));
    }

    #[tokio::test]
    async fn plan_lists_steps_budget_attempts() {
        let (a, home, _) = app_with_home(1);
        let id = mk(&a);
        let uri = format!("/api/tickets/{id}/plan");

        // No playbook file: the built-in steps, no budget, no retries.
        let (s, v) = send_json(&a.app, req("GET", &uri, Body::empty())).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(v["files"], json!([]));
        assert_eq!(v["run_max_usd"], Value::Null);
        assert_eq!(v["attempts"], 0);
        let names: Vec<_> = v["steps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["name"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(names, ["prepare", "agent", "check-result", "pull request"]);

        std::fs::create_dir_all(home.join("playbooks")).unwrap();
        std::fs::write(
            home.join("playbooks/p.toml"),
            "[budget]\nrun_max_usd = 5\n[roadblock]\nattempts = 3\n\
             [[before]]\nrun = \"cargo fetch\"\n\
             [[after]]\nskill = \"review\"\n\
             [[after]]\nname = \"say\"\ninstruction = \"hello\"\n",
        )
        .unwrap();
        let (s, v) = send_json(&a.app, req("GET", &uri, Body::empty())).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(v["files"], json!(["p.toml"]));
        assert_eq!(v["run_max_usd"], 5.0);
        assert_eq!(v["attempts"], 3);
        let kinds: Vec<_> = v["steps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["kind"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(
            kinds,
            [
                "run",
                "run",
                "instruction",
                "run",
                "skill",
                "instruction",
                "instruction"
            ]
        );
    }

    fn mk_in(app: &App, project: &str) -> String {
        app.store
            .create(
                millhouse::store::NewTicket {
                    title: "t".into(),
                    project: project.into(),
                    tags: vec![],
                    description: String::new(),
                    priority: None,
                },
                "owner",
            )
            .unwrap()
            .id
    }

    #[tokio::test]
    async fn ticket_plan_uses_the_project_file() {
        let (a, home, _) = app_with_home(1);
        std::fs::create_dir_all(home.join("playbooks")).unwrap();
        std::fs::write(
            home.join("playbooks/x.toml"),
            "[[after]]\nname = \"mine\"\nrun = \"true\"\n",
        )
        .unwrap();
        let steps = |v: &Value| -> Vec<String> {
            v["steps"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| s["name"].as_str().unwrap().to_string())
                .collect()
        };
        let (x, y) = (mk_in(&a, "x"), mk_in(&a, "y"));
        let (s, v) = send_json(
            &a.app,
            req("GET", &format!("/api/tickets/{x}/plan"), Body::empty()),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(v["files"], json!(["x.toml"]));
        assert!(steps(&v).contains(&"mine".to_string()), "{v}");
        let (s, v) = send_json(
            &a.app,
            req("GET", &format!("/api/tickets/{y}/plan"), Body::empty()),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(v["files"], json!([]));
        assert!(!steps(&v).contains(&"mine".to_string()), "{v}");
    }

    #[tokio::test]
    async fn ticket_plan_uses_the_registered_spelling_of_the_project() {
        let a = registered_app();
        let home = a._dir.path().join("home");
        std::fs::create_dir_all(home.join("playbooks")).unwrap();
        std::fs::write(
            home.join("playbooks/web.toml"),
            "[[after]]\nrun = \"true\"\n",
        )
        .unwrap();
        let app = millhouse::http::router_with_plans(
            a.store.clone(),
            TOKEN.to_string(),
            a.web.clone(),
            a.changes.clone(),
            millhouse::mcp::HostPaths::default(),
            RunnerStatus::default(),
            None,
            None,
            None,
            Some(home.join("playbooks")),
            1,
        );
        let id = mk_in(&a, "web");
        assert_eq!(id, "web/T-0001");
        // The project of the path in another case: the registered spelling is used.
        let (s, v) = send_json(
            &app,
            req("GET", "/api/tickets/WEB/T-0001/plan", Body::empty()),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(v["files"], json!(["web.toml"]), "{v}");
        // A project that escapes the folder is refused before any path is built.
        let (s, v) = send_json(
            &app,
            req("GET", "/api/tickets/..%2Fx/T-0001/plan", Body::empty()),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    }

    #[tokio::test]
    async fn plan_unknown_ticket_is_404() {
        let (a, _, _) = app_with_home(1);
        let (s, v) = send_json(
            &a.app,
            req("GET", "/api/tickets/web/T-9999/plan", Body::empty()),
        )
        .await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        assert_error(&v);
    }

    #[tokio::test]
    async fn computers_has_this_mac_with_slots() {
        let (a, _, status) = app_with_home(3);
        status.set_step("T-0001", StepProgress::default());
        status.set_step(
            "T-0002",
            StepProgress {
                waiting: Some(WaitReason::Question),
                ..Default::default()
            },
        );
        let (s, v) = send_json(&a.app, req("GET", "/api/computers", Body::empty())).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        let c = v.as_array().unwrap();
        assert_eq!(c.len(), 1);
        assert_eq!(c[0]["name"], millhouse::computers::this_computer());
        assert_eq!(c[0]["local"], true);
        assert_eq!(c[0]["max_concurrent"], 3);
        assert_eq!(c[0]["in_use"], 1);
        let seen = c[0]["seen"].as_str().unwrap();
        time::OffsetDateTime::parse(seen, &time::format_description::well_known::Rfc3339).unwrap();
    }

    fn save_cost(home: &std::path::Path, ticket: &str, run: &str, index: usize, cost: f64) {
        let mut w = Transcripts::new(home)
            .writer(ticket, run, index, "job1")
            .unwrap();
        w.write("{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false}\n")
            .unwrap();
        w.finish(StepMeta {
            index,
            name: "agent".into(),
            attempt: 1,
            job: "job1".into(),
            file: String::new(),
            bytes: 0,
            turns: Some(1),
            cost_usd: Some(cost),
            outcome: Some("success".into()),
            marks: Vec::new(),
            format: "stream".into(),
            secs: None,
        })
        .unwrap();
    }

    #[tokio::test]
    async fn cost_today_sums_saved_steps_by_hour() {
        let (a, home, status) = app_with_home(1);
        let id = mk(&a);
        let now = time::OffsetDateTime::now_utc();
        let today = format!(
            "{:04}{:02}{:02}",
            now.year(),
            u8::from(now.month()),
            now.day()
        );
        let yesterday = now - time::Duration::days(1);
        let yday = format!(
            "{:04}{:02}{:02}",
            yesterday.year(),
            u8::from(yesterday.month()),
            yesterday.day()
        );
        save_cost(&home, &id, &format!("{today}T030000"), 0, 0.5);
        save_cost(&home, &id, &format!("{today}T030000"), 1, 0.25);
        save_cost(&home, &id, &format!("{today}T170501"), 0, 1.0);
        save_cost(&home, &id, &format!("{yday}T030000"), 0, 9.0);
        status.set_step(
            "T-0001",
            StepProgress {
                spent_usd: 2.0,
                ..Default::default()
            },
        );

        let (s, v) = send_json(&a.app, req("GET", "/api/cost/today", Body::empty())).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        let hours: Vec<f64> = v["hours"]
            .as_array()
            .unwrap()
            .iter()
            .map(|h| h.as_f64().unwrap())
            .collect();
        assert_eq!(hours.len(), 24);
        let cur = usize::from(now.hour());
        let mut want = [0.0f64; 24];
        want[3] += 0.75;
        want[17] += 1.0;
        want[cur] += 2.0;
        for (i, w) in want.iter().enumerate() {
            assert!((hours[i] - w).abs() < 1e-9, "hour {i}: {hours:?}");
        }
        assert!(
            (v["total_usd"].as_f64().unwrap() - 3.75).abs() < 1e-9,
            "{v}"
        );
    }

    #[tokio::test]
    async fn new_routes_need_token() {
        let (a, _, _) = app_with_home(1);
        let id = mk(&a);
        for uri in [
            format!("/api/tickets/{id}/plan"),
            "/api/computers".to_string(),
            "/api/cost/today".to_string(),
        ] {
            let r = Request::get(&uri).body(Body::empty()).unwrap();
            let (s, _) = send_json(&a.app, r).await;
            assert_eq!(s, StatusCode::UNAUTHORIZED, "{uri}");
        }
    }
}

mod mcp_calls {
    use super::*;
    use millhouse::mcp_calls::McpCalls;

    fn app_with_calls(calls: McpCalls) -> Router {
        let a = app();
        millhouse::http::router_with_calls(
            a.store.clone(),
            TOKEN.to_string(),
            a.web.clone(),
            a.changes.clone(),
            millhouse::mcp::HostPaths::default(),
            RunnerStatus::default(),
            None,
            None,
            None,
            None,
            1,
            calls,
        )
    }

    #[tokio::test]
    async fn mcp_calls_endpoint_lists_newest_first() {
        let calls = McpCalls::default();
        calls.record("create_ticket", Some("T-0001".into()), Ok(()));
        calls.record("get_ticket", Some("T-0009".into()), Err("not found".into()));
        let app = app_with_calls(calls);
        let (s, v) = send_json(&app, req("GET", "/api/mcp/calls", Body::empty())).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        let v = v.as_array().unwrap();
        assert_eq!(v.len(), 2);
        assert_eq!(v[0]["tool"], "get_ticket");
        assert_eq!(v[0]["ticket"], "T-0009");
        assert_eq!(v[0]["ok"], false);
        assert_eq!(v[0]["error"], "not found");
        assert_eq!(v[1]["tool"], "create_ticket");
        assert_eq!(v[1]["ok"], true);
        assert!(v[1]["error"].is_null());
        time::OffsetDateTime::parse(
            v[1]["at"].as_str().unwrap(),
            &time::format_description::well_known::Rfc3339,
        )
        .unwrap();
    }

    #[tokio::test]
    async fn mcp_calls_endpoint_needs_token() {
        let app = app_with_calls(McpCalls::default());
        let r = Request::get("/api/mcp/calls").body(Body::empty()).unwrap();
        let (s, _) = send_json(&app, r).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
    }
}

/// An app with registered project `web`, a playbooks folder (inside the temp dir) and a
/// `changes` subscriber.
fn playbook_app() -> (App, PathBuf, broadcast::Receiver<()>) {
    let a = registered_app();
    let dir = a._dir.path().join("playbooks");
    let rx = a.changes.subscribe();
    let app = millhouse::http::router_with_plans(
        a.store.clone(),
        TOKEN.to_string(),
        a.web.clone(),
        a.changes.clone(),
        millhouse::mcp::HostPaths::default(),
        RunnerStatus::default(),
        None,
        None,
        None,
        Some(dir.clone()),
        1,
    );
    (App { app, ..a }, dir, rx)
}

#[tokio::test]
async fn get_playbook_of_a_project_without_one() {
    let (a, _, _rx) = playbook_app();
    let (s, v) = send_json(
        &a.app,
        req("GET", "/api/projects/web/playbook", Body::empty()),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["exists"], false);
    assert_eq!(v["text"], millhouse::playbooks::TEMPLATE);
    assert!(v["steps"].as_str().unwrap().contains("pull request"));
    assert!(v["error"].is_null());
}

#[tokio::test]
async fn put_playbook_saves_and_get_reads_it() {
    let (a, dir, mut rx) = playbook_app();
    let text = "[[after]]\nrun = \"true\"\n";
    let r = json_req("PUT", "/api/projects/web/playbook", json!({"text": text}));
    let (s, v) = send_json(&a.app, r).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["exists"], true);
    assert!(v["steps"].as_str().unwrap().contains("true"));
    assert_eq!(std::fs::read_to_string(dir.join("web.toml")).unwrap(), text);
    assert!(rx.try_recv().is_ok());
    assert!(rx.try_recv().is_err());
    let (s, v) = send_json(
        &a.app,
        req("GET", "/api/projects/web/playbook", Body::empty()),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["text"], text);
    let leftovers = std::fs::read_dir(&dir).unwrap().count();
    assert_eq!(leftovers, 1, "no temp file left behind");
}

#[tokio::test]
async fn put_broken_playbook_is_422_and_writes_nothing() {
    let (a, dir, mut rx) = playbook_app();
    let r = json_req(
        "PUT",
        "/api/projects/web/playbook",
        json!({"text": "[match]\nproject=\"x\"\n"}),
    );
    let (s, v) = send_json(&a.app, r).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(v["error"], millhouse::playbooks::MATCH_GONE);
    assert!(!dir.join("web.toml").exists());
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn put_too_large_playbook_is_refused() {
    let (a, dir, _rx) = playbook_app();
    let text = "#".repeat(65537);
    let r = json_req("PUT", "/api/projects/web/playbook", json!({"text": text}));
    let (s, _) = send(&a.app, r).await;
    assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE);
    assert!(!dir.join("web.toml").exists());
}

#[tokio::test]
async fn playbook_route_rejects_bad_names() {
    let (a, dir, _rx) = playbook_app();
    for name in ["..", ".x", "a%2Fb"] {
        let uri = format!("/api/projects/{name}/playbook");
        let r = json_req("PUT", &uri, json!({"text": ""}));
        let (s, _) = send(&a.app, r).await;
        assert!(
            s == StatusCode::BAD_REQUEST || s == StatusCode::NOT_FOUND,
            "{name}: {s}"
        );
    }
    assert!(!dir.exists() || std::fs::read_dir(&dir).unwrap().count() == 0);
    assert!(!a._dir.path().join("x.toml").exists());
    let r = json_req("PUT", "/api/projects/nope/playbook", json!({"text": ""}));
    let (s, v) = send_json(&a.app, r).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(v["error"], "no project named \"nope\"");
    assert!(!dir.join("nope.toml").exists());
}

#[tokio::test]
async fn get_broken_playbook_shows_its_error() {
    let (a, dir, _rx) = playbook_app();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("web.toml"), "nonsense =").unwrap();
    let (s, v) = send_json(
        &a.app,
        req("GET", "/api/projects/web/playbook", Body::empty()),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["exists"], true);
    assert_eq!(v["text"], "nonsense =");
    assert!(v["steps"].is_null());
    assert!(
        v["error"]
            .as_str()
            .unwrap()
            .starts_with("playbook web.toml: ")
    );
}
