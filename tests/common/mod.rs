//! Shared by the integration tests that run the built binary.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;

/// Make `home` pass the quick check: an `osh` stub in `bin` (when there is none), a good
/// `osh-token` and a `setup-state.json` with the five required steps passed. Keep `bin`
/// on the child's `PATH`.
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
