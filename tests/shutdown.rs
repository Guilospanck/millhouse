//! `POST /api/shutdown` against a real server on a free port, and `stop` end to end
//! against it with a temp home (never the owner's server).

use millhouse::http::{guard_host, router_with_status, shutdown_route};
use millhouse::mcp_admin::api_request;
use millhouse::runner_state::RunnerStatus;
use millhouse::store::Store;
use std::time::Duration;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

const TOKEN: &str = "test-token-0123456789abcdef";
const WAIT: Duration = Duration::from_secs(5);

mod common;
use common::free_port;

async fn call(port: u16, token: &str, method: &str, path: &str) -> u16 {
    api_request(port, token, method, path, None, WAIT, 1 << 20)
        .await
        .unwrap()
        .0
}

#[tokio::test]
async fn shutdown_route_needs_the_token_and_stops_the_server() {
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
    let port = free_port();
    let shutdown = CancellationToken::new();
    let app = guard_host(
        router_with_status(
            store,
            TOKEN.to_string(),
            web,
            changes,
            millhouse::mcp::HostPaths::default(),
            RunnerStatus::default(),
        )
        .merge(shutdown_route(TOKEN.to_string(), shutdown.clone())),
        port,
    );
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
        .await
        .unwrap();
    let stop = shutdown.clone();
    let server = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async move { stop.cancelled().await })
            .await
    });

    // No token, wrong token, wrong method: nothing happens.
    assert_eq!(call(port, "", "POST", "/api/shutdown").await, 401);
    assert_eq!(call(port, "wrong", "POST", "/api/shutdown").await, 401);
    assert_eq!(call(port, TOKEN, "GET", "/api/shutdown").await, 405);
    assert!(!shutdown.is_cancelled());
    // The rest of the API still works next to it.
    assert_eq!(call(port, TOKEN, "GET", "/api/runner").await, 200);

    assert_eq!(call(port, TOKEN, "POST", "/api/shutdown").await, 202);
    let ended = tokio::time::timeout(WAIT, server).await;
    assert!(ended.is_ok(), "the server did not stop after the request");
    assert!(shutdown.is_cancelled());
}

#[tokio::test]
async fn real_ops_see_an_old_server_as_older() {
    use axum::{Router, http::StatusCode, routing::get};
    use millhouse::server_check::{RealServerOps, ServerOps};

    async fn serve_on(port: u16, app: Router) -> tokio::task::JoinHandle<()> {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
            .await
            .unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        })
    }
    async fn probe(home: std::path::PathBuf) -> Option<bool> {
        tokio::task::spawn_blocking(move || RealServerOps { home: &home }.has_overview())
            .await
            .unwrap()
    }

    let old = free_port();
    let new = free_port();
    let old_home = tempfile::tempdir().unwrap();
    let new_home = tempfile::tempdir().unwrap();
    for (home, port) in [(&old_home, old), (&new_home, new)] {
        std::fs::write(home.path().join("config.toml"), format!("port = {port}\n")).unwrap();
        std::fs::write(home.path().join("token"), TOKEN).unwrap();
    }
    let fallback = || async { StatusCode::NOT_FOUND };
    let old_app = Router::new()
        .route("/api/computers", get(|| async { "[]" }))
        .fallback(fallback);
    let new_app = Router::new()
        .route("/api/computers", get(|| async { "[]" }))
        .route("/api/overview", get(|| async { "{}" }))
        .fallback(fallback);
    let a = serve_on(old, old_app).await;
    let b = serve_on(new, new_app).await;

    assert_eq!(probe(old_home.path().to_path_buf()).await, Some(false));
    assert_eq!(probe(new_home.path().to_path_buf()).await, Some(true));
    a.abort();
    b.abort();
}
