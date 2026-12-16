//! `millhouse info`: the real binary, with stand-in `osh` and `claude` programs.

mod common;

use common::free_port;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

const SERVER_TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const OSH_TOKEN: &str = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";

fn fake(dir: &Path, name: &str, body: &str) {
    let p = dir.join(name);
    std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
}

struct Rig {
    home: tempfile::TempDir,
    bin: tempfile::TempDir,
    port: u16,
}

fn rig() -> Rig {
    let home = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    let port = free_port();
    for (f, t) in [("token", SERVER_TOKEN), ("osh-token", OSH_TOKEN)] {
        let p = home.path().join(f);
        std::fs::write(&p, format!("{t}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    std::fs::write(
        home.path().join("config.toml"),
        format!("tickets_dir = \"/tickets\"\nport = {port}\n"),
    )
    .unwrap();
    fake(
        bin.path(),
        "osh",
        r#"case "$1" in
  --version) echo "osh 0.6.0" ;;
  doctor) echo "MISSING  openshell"; exit 1 ;;
  mcp) echo "MCP server: on, listening on 127.0.0.1:17800, 3 clients" ;;
esac"#,
    );
    fake(
        bin.path(),
        "claude",
        r#"case "$1" in
  --version) echo "2.1.0 (Claude Code)" ;;
  mcp) echo "No MCP server named millhouse"; exit 1 ;;
esac"#,
    );
    Rig { home, bin, port }
}

fn info(r: &Rig, json: bool) -> (String, bool) {
    let mut c = Command::new(env!("CARGO_BIN_EXE_millhouse"));
    c.arg("info");
    if json {
        c.arg("--json");
    }
    c.env("MILLHOUSE_HOME", r.home.path())
        .env("HOME", r.home.path())
        .env("PATH", format!("{}:/usr/bin:/bin", r.bin.path().display()));
    let o = c.output().unwrap();
    (
        String::from_utf8_lossy(&o.stdout).into_owned(),
        o.status.success(),
    )
}

#[test]
fn info_prints_what_is_active_and_never_a_token() {
    let r = rig();
    let (text, ok) = info(&r, false);
    assert!(ok, "{text}");
    assert!(
        !text.contains(SERVER_TOKEN) && !text.contains(OSH_TOKEN),
        "{text}"
    );
    assert!(text.contains("tickets            /tickets"), "{text}");
    assert!(text.contains("not running"), "{text}");
    assert!(text.contains(&format!("127.0.0.1:{}", r.port)), "{text}");
    assert!(
        text.contains("0.6.0, older than millhouse needs (0.9.0)"),
        "{text}"
    );
    assert!(text.contains("fails: MISSING  openshell"), "{text}");
    // the fake doctor says nothing about a runtime
    assert!(text.contains("container runtime  unknown"), "{text}");
    assert!(
        text.contains("on, listening on 127.0.0.1:17800, 3 clients"),
        "{text}"
    );
    assert!(text.contains("2.1.0 (Claude Code)"), "{text}");
    assert!(text.contains("millhouse is not registered"), "{text}");
    assert!(
        text.contains(&format!(
            "{}/token (the token is not shown)",
            r.home.path().display()
        )),
        "{text}"
    );
    assert!(text.contains("no other computers"), "{text}");
    // it wrote nothing
    let mut names: Vec<String> = std::fs::read_dir(r.home.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names, ["config.toml", "osh-token", "token"]);
}

#[test]
fn info_json_is_one_object_without_a_token() {
    let r = rig();
    let (text, ok) = info(&r, true);
    assert!(ok, "{text}");
    assert!(
        !text.contains(SERVER_TOKEN) && !text.contains(OSH_TOKEN),
        "{text}"
    );
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["server"]["running"], false);
    assert_eq!(v["server"]["listen"], format!("127.0.0.1:{}", r.port));
    assert_eq!(v["osh"]["older"], true);
    assert_eq!(v["osh"]["doctor_ok"], false);
    assert_eq!(v["osh"]["mcp"]["clients"], 3);
    assert_eq!(v["claude"]["registered"]["registered"], false);
    assert_eq!(v["other_computers"]["names"], serde_json::json!([]));
}

#[test]
fn programs_that_are_missing_or_hang_do_not_abort_info() {
    let r = rig();
    std::fs::remove_file(r.bin.path().join("claude")).unwrap();
    fake(r.bin.path(), "osh", "sleep 30");
    let began = std::time::Instant::now();
    let (text, ok) = info(&r, false);
    assert!(ok, "{text}");
    assert!(began.elapsed().as_secs() < 12, "{:?}", began.elapsed());
    assert!(text.contains("claude             not found"), "{text}");
    assert!(text.contains("no answer in 4 s"), "{text}");
}
