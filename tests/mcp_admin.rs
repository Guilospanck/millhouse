//! `millhouse mcp headers` and `mcp status --json`, run as the built binary with fake
//! `claude` and `osh` programs first on `PATH`.
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output};
use std::time::Instant;

const TOKEN: &str = "s3cr3t-token_0123456789abcdef";

fn fake(dir: &Path, name: &str, body: &str) {
    let p = dir.join(name);
    std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn home_with_token() -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let t = home.path().join("token");
    std::fs::write(&t, format!("{TOKEN}\n")).unwrap();
    std::fs::set_permissions(&t, std::fs::Permissions::from_mode(0o600)).unwrap();
    home
}

/// `bin` holds the fakes; the real `PATH` is replaced so no real claude/osh is found.
fn run(home: &Path, bin: &Path, args: &[&str]) -> Output {
    let path = format!("{}:/usr/bin:/bin", bin.display());
    Command::new(env!("CARGO_BIN_EXE_millhouse"))
        .args(args)
        .env("MILLHOUSE_HOME", home)
        .env("PATH", path)
        .output()
        .unwrap()
}

fn json(o: &Output) -> serde_json::Value {
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    serde_json::from_slice(&o.stdout).unwrap()
}

#[test]
fn headers_prints_only_the_header_line() {
    let home = home_with_token();
    let bin = tempfile::tempdir().unwrap();
    let o = run(home.path(), bin.path(), &["mcp", "headers"]);
    assert!(o.status.success());
    assert_eq!(
        String::from_utf8_lossy(&o.stdout),
        format!("{{\"Authorization\":\"Bearer {TOKEN}\"}}\n")
    );
    assert!(o.stderr.is_empty());
}

#[test]
fn headers_takes_a_home_flag() {
    let home = home_with_token();
    let bin = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let o = run(
        other.path(),
        bin.path(),
        &["mcp", "headers", "--home", home.path().to_str().unwrap()],
    );
    assert!(o.status.success());
    assert!(String::from_utf8_lossy(&o.stdout).contains(TOKEN));
}

#[test]
fn headers_without_token_fails_and_names_the_file_not_the_token() {
    let home = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    let o = run(home.path(), bin.path(), &["mcp", "headers"]);
    assert!(!o.status.success());
    assert!(o.stdout.is_empty());
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(
        err.contains(home.path().join("token").to_str().unwrap()),
        "{err}"
    );
}

#[test]
fn status_json_with_nothing_installed() {
    let home = home_with_token();
    let bin = tempfile::tempdir().unwrap();
    let v = json(&run(home.path(), bin.path(), &["mcp", "status", "--json"]));
    assert!(v["claude"]["error"].is_string(), "{v}");
    assert!(v["osh"]["error"].is_string(), "{v}");
    assert_eq!(v["claude"]["registered"], false);
    assert_eq!(v["osh"]["on"], false);
    assert_eq!(v["server"]["running"], false);
    assert_eq!(v["server"]["port"], 7878);
    assert_eq!(v["server"]["url"], "http://127.0.0.1:7878/mcp");
    std::fs::write(home.path().join("config.toml"), "port = 9123\n").unwrap();
    let v = json(&run(home.path(), bin.path(), &["mcp", "status", "--json"]));
    assert_eq!(v["server"]["port"], 9123);
    assert_eq!(v["server"]["url"], "http://127.0.0.1:9123/mcp");
}

#[test]
fn status_json_reads_fake_claude_and_osh() {
    let home = home_with_token();
    std::fs::write(home.path().join("config.toml"), "port = 9123\n").unwrap();
    let bin = tempfile::tempdir().unwrap();
    fake(
        bin.path(),
        "claude",
        "echo 'millhouse:'; echo '  Scope: User config (available in all your projects)'; \
         echo '  Type: http'; echo '  URL: http://127.0.0.1:9123/mcp'; \
         echo \"  Headers helper: '/nonexistent/millhouse' mcp headers --home '/h'\"",
    );
    fake(
        bin.path(),
        "osh",
        "echo 'MCP server: on, listening on 127.0.0.1:17800, 2 clients'",
    );
    let v = json(&run(home.path(), bin.path(), &["mcp", "status", "--json"]));
    assert_eq!(
        v,
        serde_json::json!({
            "server": {"running": false, "port": 9123, "url": "http://127.0.0.1:9123/mcp"},
            "claude": {"registered": true, "scope": "user", "points_here": true,
                       "helper_ok": false, "error": null},
            "osh": {"on": true, "listen": "127.0.0.1:17800", "clients": 2, "error": null}
        })
    );
}

#[test]
fn status_runs_claude_and_osh_at_the_same_time() {
    let home = home_with_token();
    let bin = tempfile::tempdir().unwrap();
    fake(
        bin.path(),
        "claude",
        "sleep 2; echo 'No MCP server named millhouse found'",
    );
    fake(bin.path(), "osh", "sleep 2; echo 'MCP server: off'");
    let start = Instant::now();
    let v = json(&run(home.path(), bin.path(), &["mcp", "status", "--json"]));
    assert!(start.elapsed().as_millis() < 3500, "{:?}", start.elapsed());
    assert_eq!(v["claude"]["registered"], false);
    assert_eq!(v["osh"]["on"], false);
}

#[test]
fn status_never_prints_the_token() {
    let home = home_with_token();
    let bin = tempfile::tempdir().unwrap();
    fake(
        bin.path(),
        "claude",
        "echo 'No MCP server named millhouse found'",
    );
    fake(bin.path(), "osh", "echo 'MCP server: off'");
    for args in [&["mcp", "status", "--json"][..], &["mcp", "status"][..]] {
        let o = run(home.path(), bin.path(), args);
        assert!(!String::from_utf8_lossy(&o.stdout).contains(TOKEN));
        assert!(!String::from_utf8_lossy(&o.stderr).contains(TOKEN));
    }
}
