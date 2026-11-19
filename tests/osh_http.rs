use millhouse::http::{guard_host, router};
use millhouse::mcp::HostPaths;
use millhouse::osh::{HttpTransport, OshError, OshTransport};
use millhouse::store::Store;
use serde_json::json;
use tokio::sync::broadcast;

const TOKEN: &str = "test-token-0123456789abcdef";

#[tokio::test]
async fn protocol_error_is_bad_and_keeps_the_connection() {
    let dir = tempfile::Builder::new().prefix("mh-").tempdir().unwrap();
    let store = Store::open(dir.path().join("tickets"), 1024).unwrap();
    let web = dir.path().join("web");
    std::fs::create_dir_all(&web).unwrap();
    let (changes, _) = broadcast::channel(16);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = guard_host(
        router(
            store,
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

    let t = HttpTransport::connect(&format!("http://{addr}/mcp"), TOKEN).unwrap();
    // An unknown tool: the server answers with a JSON-RPC fault, not a tool result.
    let e = t.call("no_such_tool", json!({})).await.unwrap_err();
    assert!(matches!(e, OshError::Bad(_)), "{e}");
    assert!(!e.to_string().contains(TOKEN));
    let ok = t.call("list_tickets", json!({})).await;
    assert!(ok.is_ok(), "{ok:?}");
    assert_eq!(
        t.connects(),
        1,
        "connection must be reused after a protocol error"
    );
}

#[tokio::test]
async fn unreachable_server_is_unreachable() {
    let t = HttpTransport::connect("http://127.0.0.1:1/mcp", TOKEN).unwrap();
    let e = t.call("x", json!({})).await.unwrap_err();
    assert!(matches!(e, OshError::Unreachable(_)), "{e}");
}
