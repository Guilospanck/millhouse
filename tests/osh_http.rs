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
    let store = Store::open(
        dir.path().join("tickets"),
        dir.path().join("ticket-numbers.toml"),
        1024,
    )
    .unwrap();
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

/// A stand-in for osh's MCP server: `sandbox_apply` and `job_status` answer after
/// `SLOW`, `sandbox_exec` refuses with osh's real error envelope (`ops::envelope`:
/// `{"ok":false,"error":...}` as the text of an `isError` result).
mod fake_osh {
    use rmcp::model::{CallToolResult, ContentBlock};
    use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
    use rmcp::transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService,
    };
    use rmcp::{tool, tool_router};
    use std::sync::Arc;
    use std::time::Duration;

    pub const SLOW: Duration = Duration::from_millis(400);

    #[derive(Clone)]
    pub struct FakeOsh {
        pub refusal: String,
    }

    #[tool_router(server_handler)]
    impl FakeOsh {
        #[tool(description = "slow create")]
        async fn sandbox_apply(&self) -> CallToolResult {
            tokio::time::sleep(SLOW).await;
            CallToolResult::success(vec![ContentBlock::text(r#"{"action":"created"}"#)])
        }

        #[tool(description = "slow status")]
        async fn job_status(&self) -> CallToolResult {
            tokio::time::sleep(SLOW).await;
            CallToolResult::success(vec![ContentBlock::text(r#"{"state":"running"}"#)])
        }

        #[tool(description = "refuses")]
        async fn sandbox_exec(&self) -> CallToolResult {
            let text = serde_json::json!({"ok": false, "error": self.refusal}).to_string();
            CallToolResult::error(vec![ContentBlock::text(text)])
        }
    }

    /// Serve on a free port; returns the MCP URL.
    pub async fn serve(refusal: String) -> String {
        let svc = StreamableHttpService::new(
            move || {
                Ok(FakeOsh {
                    refusal: refusal.clone(),
                })
            },
            Arc::new(LocalSessionManager::default()),
            StreamableHttpServerConfig::default()
                .with_legacy_session_mode(false)
                .with_json_response(true),
        );
        let app = axum::Router::new().nest_service("/mcp", svc);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        format!("http://{addr}/mcp")
    }
}

/// osh's `share_guidance` text (ops.rs), as osh sends it for a refused share.
pub fn osh_share_guidance(path: &str) -> String {
    format!(
        "Sharing {path} is refused: sharing host folders is off. Only the user can change that, and never you. Tell the user, in this order:\n\
         A. In a terminal of their own they run: `osh config set mcp.allow_share true` and `osh config set mcp.share_roots {path}` (several folders are separated by `:`; the share must lie inside one of them; the folder itself works too).\n\
         B. No restart is needed when osh runs as the MCP server service (`osh mcp start`): the settings apply to the next request. An osh started by the agent itself (stdio) reads them when it starts, so the agent client must be restarted.\n\
         C. They tell you it is done and you create the sandbox again.\n\
         Or skip the share: create the sandbox without it and let the code reach the host only through git (the repo grant)."
    )
}

#[tokio::test]
async fn a_call_with_no_answer_in_time_is_timed_out_and_create_waits_longer() {
    let url = fake_osh::serve(String::new()).await;
    let t = HttpTransport::connect(&url, TOKEN)
        .unwrap()
        .with_call_timeouts(fake_osh::SLOW / 4, fake_osh::SLOW * 10);
    // An ordinary call gives up after the general limit, as TimedOut (not Unreachable).
    let e = t.call("job_status", json!({})).await.unwrap_err();
    assert!(matches!(e, OshError::TimedOut(_)), "{e}");
    // The create has its own, longer limit.
    let r = t.call("sandbox_apply", json!({})).await.unwrap();
    assert_eq!(r, json!({"action": "created"}));
}

#[tokio::test]
async fn osh_error_envelope_is_unwrapped_to_its_message() {
    let msg = osh_share_guidance("/Users/o/tickets/T-0001.attachments");
    let url = fake_osh::serve(msg.clone()).await;
    let t = HttpTransport::connect(&url, TOKEN).unwrap();
    let e = t.call("sandbox_exec", json!({})).await.unwrap_err();
    assert_eq!(e, OshError::Refused(msg));
}
