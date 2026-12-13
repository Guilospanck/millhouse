//! Shared by the integration tests that run the built binary.

pub mod remote;

use std::collections::HashSet;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Mutex;

/// `[osh] url` on a port nothing listens on (127.0.0.1 port 1): a server a test starts
/// runs its runner against that, never against the owner's own osh MCP server.
#[allow(dead_code)]
pub const OSH_CLOSED: &str = "[osh]\nurl = \"http://127.0.0.1:1/mcp\"\n";

/// A port that was free a moment ago and that no other test of this test binary was
/// given (tests run in parallel threads; the OS may hand the same free port out twice
/// between a release and a server's bind). Never 7878.
#[allow(dead_code)]
pub fn free_port() -> u16 {
    static GIVEN: Mutex<Option<HashSet<u16>>> = Mutex::new(None);
    let mut given = GIVEN.lock().unwrap_or_else(|e| e.into_inner());
    let given = given.get_or_insert_with(HashSet::new);
    loop {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        if port != 7878 && given.insert(port) {
            return port;
        }
    }
}

/// Make `home` pass the quick check: an `osh` stub in `bin` (when there is none), a good
/// `osh-token` and a `setup-state.json` with the five required steps passed. Keep `bin`
/// on the child's `PATH`.
#[allow(dead_code)]
pub fn mark_setup_done(home: &Path, bin: &Path) {
    let osh = bin.join("osh");
    if !osh.exists() {
        std::fs::write(&osh, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&osh, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let token = home.join("osh-token");
    std::fs::write(&token, "test-osh-token\n").unwrap();
    std::fs::set_permissions(&token, std::fs::Permissions::from_mode(0o600)).unwrap();
    let at = "2026-12-12T00:00:00Z";
    let steps: Vec<String> = [
        "osh_sandboxes",
        "osh_mcp",
        "attachments",
        "claude_agents",
        "millhouse_server",
    ]
    .iter()
    .map(|s| format!("\"{s}\":{{\"result\":\"passed\",\"at\":\"{at}\"}}"))
    .collect();
    let state = home.join("setup-state.json");
    std::fs::write(&state, format!("{{\"steps\":{{{}}}}}", steps.join(","))).unwrap();
    std::fs::set_permissions(&state, std::fs::Permissions::from_mode(0o600)).unwrap();
}
