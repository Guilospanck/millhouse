//! `millhouse computers list|add|remove` on a temporary home, with a fake `ssh` first on
//! the child's `PATH` (no real ssh runs).

mod common;

use common::mark_setup_done;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output};

fn fake_bin(dir: &Path) {
    let p = dir.join("ssh");
    std::fs::write(
        &p,
        r#"#!/bin/sh
t=""
for a in "$@"; do [ "$a" = "--" ] && break; t="$a"; done
while [ "$1" != "--" ]; do shift; done; shift
case "$t" in denied*) echo "me@h: Permission denied (publickey)." >&2; exit 255;; esac
[ "$1" = "true" ] && exit 0
case "$2 $3" in
  "mcp status") echo '{"server":{"running":false,"port":7001}}';;
  "mcp headers") echo '{"Authorization":"Bearer cli-secret-token"}';;
esac
"#,
    )
    .unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn run(home: &Path, bin: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_millhouse"))
        .args(args)
        .env("MILLHOUSE_HOME", home)
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .output()
        .unwrap()
}

fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

#[test]
fn add_list_remove() {
    let home = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    fake_bin(bin.path());
    mark_setup_done(home.path(), bin.path());

    let o = run(home.path(), bin.path(), &["computers", "list"]);
    assert!(o.status.success(), "{}", text(&o));
    assert_eq!(
        text(&o).trim(),
        format!("{}  (this computer)", millhouse::computers::this_computer())
    );

    let o = run(
        home.path(),
        bin.path(),
        &["computers", "add", "mini", "me@mini", "--osh", "/opt/osh"],
    );
    let t = text(&o);
    assert!(o.status.success(), "{t}");
    assert!(t.contains("ok   ssh"), "{t}");
    assert!(t.contains("FAIL server"), "{t}");
    assert!(t.contains("millhouse serve --detach"), "{t}");
    assert!(t.contains("saved mini"), "{t}");
    assert!(!t.contains("cli-secret-token"), "{t}");

    let o = run(
        home.path(),
        bin.path(),
        &["computers", "add", "box", "denied@box"],
    );
    let t = text(&o);
    assert!(!o.status.success(), "{t}");
    assert!(t.contains("FAIL ssh"), "{t}");
    assert!(t.contains("not saved"), "{t}");

    let o = run(
        home.path(),
        bin.path(),
        &["computers", "add", "box", "denied@box", "--anyway"],
    );
    assert!(o.status.success(), "{}", text(&o));

    let o = run(
        home.path(),
        bin.path(),
        &["computers", "add", "x", "-oProxyCommand=y"],
    );
    assert!(!o.status.success());

    let o = run(home.path(), bin.path(), &["computers", "list"]);
    assert_eq!(
        text(&o).trim(),
        format!(
            "{}  (this computer)\nmini  ssh me@mini  osh=/opt/osh\nbox  ssh denied@box",
            millhouse::computers::this_computer()
        )
    );

    let o = run(home.path(), bin.path(), &["computers", "remove", "mini"]);
    assert!(o.status.success(), "{}", text(&o));
    let o = run(home.path(), bin.path(), &["computers", "remove", "mini"]);
    assert!(!o.status.success());
    assert!(
        text(&o).contains("no computer named `mini`"),
        "{}",
        text(&o)
    );
    let o = run(home.path(), bin.path(), &["computers", "list"]);
    assert_eq!(
        text(&o).trim(),
        format!(
            "{}  (this computer)\nbox  ssh denied@box",
            millhouse::computers::this_computer()
        )
    );
}
