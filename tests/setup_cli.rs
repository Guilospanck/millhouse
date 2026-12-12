//! Plain `millhouse`, `setup`, `web` and the quick check before gated commands, run as the
//! built binary on a temporary home with fake programs on a controlled `PATH` and stdin
//! null (so never interactive). A test that starts a server stops it, also on failure.

mod common;

use common::mark_setup_done;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output, Stdio};

/// `serve` only accepts a 64 character hex token.
const SERVE_TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

struct Rig {
    home: tempfile::TempDir,
    bin: tempfile::TempDir,
    _tickets: tempfile::TempDir,
    _web: tempfile::TempDir,
    port: u16,
}

fn free_port() -> u16 {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}

fn fake(dir: &Path, name: &str, body: &str) {
    let p = dir.join(name);
    std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn secret(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
}

/// A home with a config (free port, temp tickets and web folders, `extra` appended) and
/// an empty `bin`.
fn rig_with(extra: &str) -> Rig {
    let home = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    let tickets = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    std::fs::write(web.path().join("index.html"), "<html></html>").unwrap();
    let port = free_port();
    assert_ne!(port, 7878);
    std::fs::write(
        home.path().join("config.toml"),
        format!(
            "tickets_dir = {:?}\nport = {port}\nweb_dir = {:?}\n{extra}",
            tickets.path(),
            web.path()
        ),
    )
    .unwrap();
    Rig {
        home,
        bin,
        _tickets: tickets,
        _web: web,
        port,
    }
}

fn rig() -> Rig {
    rig_with("")
}

fn cmd(r: &Rig, args: &[&str]) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_millhouse"));
    c.args(args)
        .env("MILLHOUSE_HOME", r.home.path())
        .env("PATH", format!("{}:/usr/bin:/bin", r.bin.path().display()))
        .stdin(Stdio::null());
    c
}

fn run(r: &Rig, args: &[&str]) -> Output {
    cmd(r, args).output().unwrap()
}

fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

/// Runs `millhouse stop` in the rig's home when dropped, also while a test panics.
struct Stopper<'a>(&'a Rig);

impl Drop for Stopper<'_> {
    fn drop(&mut self) {
        let _ = run(self.0, &["stop"]);
    }
}

fn write_state(home: &Path, steps: &[&str]) {
    let at = "2026-12-12T00:00:00Z";
    let body: Vec<String> = steps
        .iter()
        .map(|s| format!("\"{s}\":{{\"result\":\"passed\",\"at\":\"{at}\"}}"))
        .collect();
    secret(
        &home.join("setup-state.json"),
        &format!("{{\"steps\":{{{}}}}}", body.join(",")),
    );
}

fn state(home: &Path) -> serde_json::Value {
    let text = std::fs::read_to_string(home.join("setup-state.json")).unwrap();
    serde_json::from_str(&text).unwrap()
}

#[test]
fn plain_millhouse_without_a_terminal_says_what_is_missing() {
    let r = rig();
    let o = run(&r, &[]);
    assert_eq!(o.status.code(), Some(1), "{}", err(&o));
    assert_eq!(
        err(&o),
        "setup isn't finished: osh sandboxes (osh is not installed)\nrun: millhouse setup (in a terminal)\n"
    );
}

#[test]
fn plain_millhouse_when_done_says_it_needs_a_terminal() {
    let r = rig();
    mark_setup_done(r.home.path(), r.bin.path());
    let _stop = Stopper(&r);
    let o = run(&r, &[]);
    assert_eq!(o.status.code(), Some(1), "{}", err(&o));
    assert!(
        err(&o).contains("millhouse tui needs a terminal"),
        "{}",
        err(&o)
    );
    assert!(!err(&o).contains("setup isn't finished"), "{}", err(&o));
    // Without a terminal nothing is started either.
    assert!(!r.home.path().join("serve.log").exists());
}

#[test]
fn gated_commands_refuse_without_setup() {
    let r = rig();
    fake(r.bin.path(), "osh", "exit 0");
    for args in [
        &["project", "list"][..],
        &["computers", "list"][..],
        &["mcp", "add"][..],
    ] {
        let o = run(&r, args);
        assert_eq!(o.status.code(), Some(1), "{args:?}: {}", err(&o));
        assert_eq!(
            err(&o),
            "setup isn't finished: osh sandboxes (not done yet)\nrun: millhouse setup (in a terminal)\n",
            "{args:?}"
        );
        assert!(out(&o).is_empty(), "{args:?}: {}", out(&o));
    }
    assert!(!r.home.path().join("serve.log").exists());
    assert!(!r.home.path().join("computers.toml").exists());
}

#[test]
fn exempt_commands_skip_the_check() {
    let r = rig();
    secret(&r.home.path().join("token"), &format!("{SERVE_TOKEN}\n"));
    let home = r.home.path().to_str().unwrap();
    for args in [
        &["mcp", "headers", "--home", home][..],
        &["stop"][..],
        &["playbook", "show", "--project", "x"][..],
    ] {
        let o = run(&r, args);
        assert!(
            !err(&o).contains("setup isn't finished"),
            "{args:?}: {}",
            err(&o)
        );
    }
    let o = run(&r, &["mcp", "headers", "--home", home]);
    assert!(o.status.success(), "{}", err(&o));
}

/// State with steps 1 to 4 passed, a good osh token, an osh stub: `serve --detach` starts.
fn start_with_four_steps(r: &Rig) {
    fake(r.bin.path(), "osh", "exit 0");
    secret(&r.home.path().join("osh-token"), "test-osh-token\n");
    secret(&r.home.path().join("token"), &format!("{SERVE_TOKEN}\n"));
    write_state(
        r.home.path(),
        &["osh_sandboxes", "osh_mcp", "attachments", "claude_agents"],
    );
    let o = run(r, &["serve", "--detach"]);
    assert!(o.status.success(), "{}{}", out(&o), err(&o));
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["started"], true, "{v}");
    assert_eq!(v["port"], r.port, "{v}");
}

#[test]
fn serve_needs_only_the_first_four_steps() {
    let r = rig();
    let _stop = Stopper(&r);
    start_with_four_steps(&r);
}

#[test]
fn serve_records_the_server_step() {
    let r = rig();
    let _stop = Stopper(&r);
    start_with_four_steps(&r);
    let s = state(r.home.path());
    assert_eq!(s["steps"]["millhouse_server"]["result"], "passed", "{s}");
    let mode = std::fs::metadata(r.home.path().join("setup-state.json"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);
}

#[test]
fn a_foreground_serve_ends_on_sighup() {
    use std::os::unix::process::ExitStatusExt;
    use std::time::{Duration, Instant};
    let r = rig();
    let _stop = Stopper(&r);
    fake(r.bin.path(), "osh", "exit 0");
    secret(&r.home.path().join("osh-token"), "test-osh-token\n");
    secret(&r.home.path().join("token"), &format!("{SERVE_TOKEN}\n"));
    write_state(
        r.home.path(),
        &["osh_sandboxes", "osh_mcp", "attachments", "claude_agents"],
    );
    let mut child = cmd(&r, &["serve"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let pid = child.id() as i32;
    let deadline = Instant::now() + Duration::from_secs(20);
    // up once it answers on its port
    while std::net::TcpStream::connect(("127.0.0.1", r.port)).is_err() {
        if Instant::now() > deadline || child.try_wait().unwrap().is_some() {
            let _ = child.kill();
            panic!("serve never listened");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    // SAFETY: the server this test started.
    unsafe { libc::kill(pid, libc::SIGHUP) };
    let status = loop {
        if let Some(st) = child.try_wait().unwrap() {
            break st;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            panic!("serve still ran after SIGHUP");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    // ended by its own handler (tunnels killed first), as a shell reports SIGHUP
    assert_eq!(status.code(), Some(129), "{status:?} {:?}", status.signal());
}

const FAKE_OSH_TOKEN: &str = "fake-osh-token-0123456789";

#[test]
fn an_old_home_passes_the_check_after_plain_setup() {
    // Nothing listens on `closed`: the provider check cannot reach osh.
    let closed = free_port();
    let r = rig_with(&format!("[osh]\nurl = \"http://127.0.0.1:{closed}/mcp\"\n"));
    // The server-age check looks for osh's MCP server with `ps`: a `ps` that finds nothing
    // keeps the owner's own processes out of the test.
    fake(r.bin.path(), "ps", "exit 1");
    let calls = r.bin.path().join("calls");
    fake(
        r.bin.path(),
        "osh",
        &format!(
            r#"echo "$1 $2" >> '{}'
case "$1 $2" in
  "doctor "*) exit 0;;
  "mcp status") echo 'MCP server: on, listening on 127.0.0.1:17800, 1 client';;
  "mcp token") echo '{FAKE_OSH_TOKEN}';;
  "mcp secret") exit 0;;
  "config get") echo '[]';;
esac
exit 0"#,
            calls.display()
        ),
    );
    assert!(!r.home.path().join("setup-state.json").exists());
    let o = run(&r, &["setup", "--yes"]);
    assert_eq!(o.status.code(), Some(1), "{}{}", out(&o), err(&o));
    let s = state(r.home.path());
    assert_eq!(s["steps"]["osh_sandboxes"]["result"], "passed", "{s}");
    assert_eq!(s["steps"]["osh_mcp"]["result"], "passed", "{s}");
    assert_eq!(s["steps"]["claude_agents"]["result"], "failed", "{s}");
    assert!(s["steps"].get("attachments").is_none(), "{s}");
    let text = std::fs::read_to_string(r.home.path().join("setup-state.json")).unwrap();
    assert!(!text.contains(FAKE_OSH_TOKEN), "{text}");
    let calls = std::fs::read_to_string(&calls).unwrap();
    assert!(!calls.contains("mcp stop"), "{calls}");

    let o = run(&r, &["project", "list"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(
        err(&o).contains("setup isn't finished: attachments folder (not done yet)"),
        "{}",
        err(&o)
    );
}

#[test]
fn web_print_prints_the_link_with_the_token() {
    let r = rig();
    mark_setup_done(r.home.path(), r.bin.path());
    secret(&r.home.path().join("token"), &format!("{SERVE_TOKEN}\n"));
    let _stop = Stopper(&r);
    let o = run(&r, &["web", "--print"]);
    assert!(o.status.success(), "{}", err(&o));
    assert_eq!(
        out(&o),
        format!("http://127.0.0.1:{}/#token={SERVE_TOKEN}\n", r.port)
    );
    assert!(
        err(&o).contains(&format!(
            "started the millhouse server in the background (port {})",
            r.port
        )),
        "{}",
        err(&o)
    );
    // A running server is used as it is.
    let o = run(&r, &["web", "--print"]);
    assert!(o.status.success(), "{}", err(&o));
    assert!(!err(&o).contains("started"), "{}", err(&o));
}

#[test]
fn web_hands_the_link_to_osascript_on_stdin_only() {
    let r = rig();
    mark_setup_done(r.home.path(), r.bin.path());
    secret(&r.home.path().join("token"), &format!("{SERVE_TOKEN}\n"));
    let log = r.bin.path().join("osascript.log");
    fake(
        r.bin.path(),
        "osascript",
        &format!("echo \"args: $*\" >> '{0}'\ncat >> '{0}'", log.display()),
    );
    let _stop = Stopper(&r);
    let o = run(&r, &["web"]);
    assert!(o.status.success(), "{}", err(&o));
    assert_eq!(
        out(&o),
        format!("opened the board: http://127.0.0.1:{}/\n", r.port)
    );
    assert!(!out(&o).contains(SERVE_TOKEN));
    assert!(!err(&o).contains(SERVE_TOKEN));
    let logged = std::fs::read_to_string(&log).unwrap();
    assert_eq!(
        logged,
        format!(
            "args: -\nopen location \"http://127.0.0.1:{}/#token={SERVE_TOKEN}\"\n",
            r.port
        )
    );
}

#[test]
fn web_without_a_working_osascript_points_to_print() {
    let r = rig();
    mark_setup_done(r.home.path(), r.bin.path());
    secret(&r.home.path().join("token"), &format!("{SERVE_TOKEN}\n"));
    fake(r.bin.path(), "osascript", "exit 1");
    let _stop = Stopper(&r);
    let o = run(&r, &["web"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(
        err(&o).contains(
            "could not open a browser without putting the token on a command line; run: millhouse web --print"
        ),
        "{}",
        err(&o)
    );
    assert!(!err(&o).contains(SERVE_TOKEN));
    assert!(!out(&o).contains(SERVE_TOKEN));
}
