//! `scripts/purge --dry-run` with fake `ps` and `osh` programs first on `PATH`: it lists the
//! millhouse servers, the ssh tunnels and osh's MCP server, and nothing else. Dry run, so
//! nothing is stopped or removed; the real purge is never run here.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};

fn fake(dir: &Path, name: &str, body: &str) {
    let p = dir.join(name);
    std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn dry_run(osh_body: Option<&str>) -> String {
    let home = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    let mh = home.path().join("mh");
    std::fs::create_dir(&mh).unwrap();
    std::fs::write(mh.join("serve.lock"), "4101\n").unwrap();
    fake(
        bin.path(),
        "ps",
        r#"cat <<'EOF'
 4101 /opt/homebrew/bin/millhouse serve --detach
 4102 /home/u/.local/bin/millhouse --home /x serve
 4103 vim millhouse-serve.md
 4104 /usr/bin/ssh -N -o ExitOnForwardFailure=yes -o BatchMode=yes -o ServerAliveInterval=15 -o StreamLocalBindUnlink=yes -L /tmp/mh-AbC123/s:127.0.0.1:7878 me@mini
 4105 /usr/bin/ssh -N -L 8080:127.0.0.1:80 me@other
 4106 /usr/bin/ssh me@mini ls
 4107 claude --resume
EOF"#,
    );
    fake(bin.path(), "lsof", "exit 0");
    if let Some(b) = osh_body {
        fake(bin.path(), "osh", b);
    }
    let path = format!("{}:/usr/bin:/bin", bin.path().display());
    let out = Command::new("bash")
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/scripts/purge"))
        .arg("--dry-run")
        .env_clear()
        .env("PATH", path)
        .env("HOME", home.path())
        .env("MILLHOUSE_HOME", &mh)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn lists_servers_tunnels_and_the_osh_mcp_server() {
    let text = dry_run(Some(
        r#"[ "$1 $2" = "mcp status" ] && echo "MCP server: on, listening on 127.0.0.1:17800""#,
    ));
    assert!(text.contains("the millhouse server (pid 4101;"), "{text}");
    assert!(text.contains("the millhouse server (pid 4102;"), "{text}");
    assert!(
        text.contains("ssh tunnel to another computer (pid 4104)"),
        "{text}"
    );
    assert!(
        text.contains("osh's MCP server (osh mcp stop --yes;"),
        "{text}"
    );
    assert!(text.contains("left alone"), "{text}");
    for other in ["4103", "4105", "4106", "4107"] {
        assert!(!text.contains(&format!("pid {other}")), "{other}: {text}");
    }
}

#[test]
fn osh_off_or_missing_stops_no_mcp_server() {
    let off = dry_run(Some(r#"echo "MCP server: off""#));
    assert!(!off.contains("osh's MCP server"), "{off}");
    let none = dry_run(None);
    assert!(none.contains("osh is not installed"), "{none}");
}
