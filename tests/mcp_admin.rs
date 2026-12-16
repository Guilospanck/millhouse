//! `millhouse mcp headers` and `mcp status --json`, run as the built binary with fake
//! `claude` and `osh` programs first on `PATH`.
mod common;

use common::{OSH_CLOSED, free_port, mark_setup_done};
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

/// `bin` holds the fakes; the real `PATH` is replaced so no real claude/osh is found, and
/// `HOME` too, so `~/.local/bin` (where millhouse also looks) is the test's own.
fn run(home: &Path, bin: &Path, args: &[&str]) -> Output {
    let path = format!("{}:/usr/bin:/bin", bin.display());
    Command::new(env!("CARGO_BIN_EXE_millhouse"))
        .args(args)
        .env("MILLHOUSE_HOME", home)
        .env("HOME", home)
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

/// A fake `claude` that appends its arguments, one line per call, to `log`.
fn logging_claude(bin: &Path, log: &Path, exit: i32, say: &str) {
    fake(
        bin,
        "claude",
        &format!(
            "echo \"$@\" >> '{}'\necho '{say}'\nexit {exit}",
            log.display()
        ),
    );
}

#[test]
fn add_removes_old_registrations_then_add_json() {
    let home = home_with_token();
    let bin = tempfile::tempdir().unwrap();
    let log = bin.path().join("argv.log");
    logging_claude(bin.path(), &log, 0, "ok");
    mark_setup_done(home.path(), bin.path());
    let o = run(home.path(), bin.path(), &["mcp", "add"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let logged = std::fs::read_to_string(&log).unwrap();
    let lines: Vec<&str> = logged.lines().collect();
    assert_eq!(lines.len(), 3, "{logged}");
    assert_eq!(lines[0], "mcp remove --scope user millhouse");
    assert_eq!(lines[1], "mcp remove --scope local millhouse");
    let json_text = lines[2]
        .strip_prefix("mcp add-json --scope user millhouse ")
        .expect(lines[2]);
    let v: serde_json::Value = serde_json::from_str(json_text).unwrap();
    assert_eq!(v["type"], "http");
    assert_eq!(v["url"], "http://127.0.0.1:7878/mcp");
    let exe = Path::new(env!("CARGO_BIN_EXE_millhouse"));
    assert_eq!(
        v["headersHelper"],
        millhouse::mcp_admin::helper_command(exe, home.path())
    );
    assert!(!logged.contains(TOKEN));
    assert!(!json_text.contains(TOKEN));
}

#[test]
fn add_without_token_file_fails_before_calling_claude() {
    let home = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    let log = bin.path().join("argv.log");
    logging_claude(bin.path(), &log, 0, "ok");
    mark_setup_done(home.path(), bin.path());
    let o = run(home.path(), bin.path(), &["mcp", "add"]);
    assert!(!o.status.success());
    assert!(!log.exists() || std::fs::read_to_string(&log).unwrap().is_empty());
}

#[test]
fn add_with_missing_claude_names_it() {
    let home = home_with_token();
    let bin = tempfile::tempdir().unwrap();
    mark_setup_done(home.path(), bin.path());
    let o = run(home.path(), bin.path(), &["mcp", "add"]);
    assert!(!o.status.success());
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(err.contains("cannot run claude: "), "{err}");
}

#[test]
fn remove_runs_user_scope_remove() {
    let home = home_with_token();
    let bin = tempfile::tempdir().unwrap();
    let log = bin.path().join("argv.log");
    logging_claude(bin.path(), &log, 0, "Removed");
    let o = run(home.path(), bin.path(), &["mcp", "remove"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(
        std::fs::read_to_string(&log).unwrap(),
        "mcp remove --scope user millhouse\n"
    );
}

#[test]
fn remove_not_found_is_an_error_exit_with_claudes_message() {
    let home = home_with_token();
    let bin = tempfile::tempdir().unwrap();
    let log = bin.path().join("argv.log");
    logging_claude(
        bin.path(),
        &log,
        1,
        "No MCP server found with name: millhouse",
    );
    let o = run(home.path(), bin.path(), &["mcp", "remove"]);
    assert!(!o.status.success());
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(
        err.contains("No MCP server found with name: millhouse"),
        "{err}"
    );
}

/// Runs `link` (a symlink to the built binary) as `mcp add` with `bin` first on `PATH`,
/// and returns the `headersHelper` it registered.
fn helper_registered_through(link: &Path, bin: &Path, home: &Path) -> serde_json::Value {
    let log = bin.join("argv.log");
    logging_claude(bin, &log, 0, "ok");
    mark_setup_done(home, bin);
    let path = format!("{}:/usr/bin:/bin", bin.display());
    let o = Command::new(link)
        .args(["mcp", "add"])
        .env("MILLHOUSE_HOME", home)
        .env("HOME", home)
        .env("PATH", path)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let logged = std::fs::read_to_string(&log).unwrap();
    let json_text = logged
        .lines()
        .last()
        .unwrap()
        .strip_prefix("mcp add-json --scope user millhouse ")
        .unwrap();
    let v: serde_json::Value = serde_json::from_str(json_text).unwrap();
    v["headersHelper"].clone()
}

#[test]
fn add_registers_the_canonical_path_when_run_through_a_symlink_off_path() {
    let home = home_with_token();
    let bin = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let link = elsewhere.path().join("mh-link");
    let target = Path::new(env!("CARGO_BIN_EXE_millhouse"))
        .canonicalize()
        .unwrap();
    std::os::unix::fs::symlink(&target, &link).unwrap();
    assert_eq!(
        helper_registered_through(&link, bin.path(), home.path()),
        millhouse::mcp_admin::helper_command(&target, home.path())
    );
}

/// Homebrew's `/opt/homebrew/bin/millhouse` links into a folder per version, which
/// `brew upgrade` deletes: the link on `PATH` is what gets saved.
#[test]
fn add_registers_the_path_entry_when_run_through_a_symlink_on_path() {
    let home = home_with_token();
    let bin = tempfile::tempdir().unwrap();
    let bin_dir = bin.path().canonicalize().unwrap();
    let link = bin_dir.join("millhouse");
    let target = Path::new(env!("CARGO_BIN_EXE_millhouse"))
        .canonicalize()
        .unwrap();
    std::os::unix::fs::symlink(&target, &link).unwrap();
    assert_eq!(
        helper_registered_through(&link, &bin_dir, home.path()),
        millhouse::mcp_admin::helper_command(&link, home.path())
    );
}

// ---- serve --detach ----

/// `serve` only accepts a 64 character hex token.
const SERVE_TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn home_with_serve_token() -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let t = home.path().join("token");
    std::fs::write(&t, format!("{SERVE_TOKEN}\n")).unwrap();
    std::fs::set_permissions(&t, std::fs::Permissions::from_mode(0o600)).unwrap();
    home
}

/// Kills the pid it holds when dropped, also while a test panics.
struct Reaper(Vec<u32>);

impl Reaper {
    fn watch(&mut self, v: &serde_json::Value) {
        if let Some(pid) = v["pid"].as_u64() {
            self.0.push(pid as u32);
        }
    }
}

impl Drop for Reaper {
    fn drop(&mut self) {
        for pid in &self.0 {
            // SAFETY: plain signal to a pid this test started.
            unsafe { libc::kill(*pid as i32, libc::SIGKILL) };
        }
    }
}

struct Rig {
    home: tempfile::TempDir,
    bin: tempfile::TempDir,
    _tickets: tempfile::TempDir,
    _web: tempfile::TempDir,
    port: u16,
}

fn rig() -> Rig {
    rig_on(free_port())
}

fn rig_on(port: u16) -> Rig {
    let home = home_with_serve_token();
    let bin = tempfile::tempdir().unwrap();
    fake(bin.path(), "osh", "echo 'MCP server: off'");
    let tickets = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    std::fs::write(web.path().join("index.html"), "<html></html>").unwrap();
    mark_setup_done(home.path(), bin.path());
    std::fs::write(
        home.path().join("config.toml"),
        format!(
            "tickets_dir = {:?}\nport = {port}\nweb_dir = {:?}\n{OSH_CLOSED}",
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

fn detach_cmd(r: &Rig) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_millhouse"));
    c.args(["serve", "--detach"])
        .env("MILLHOUSE_HOME", r.home.path())
        .env("HOME", r.home.path())
        .env("PATH", format!("{}:/usr/bin:/bin", r.bin.path().display()));
    c
}

fn detach(r: &Rig, reaper: &mut Reaper) -> (serde_json::Value, bool) {
    let o = detach_cmd(r).output().unwrap();
    let v: serde_json::Value = serde_json::from_slice(&o.stdout)
        .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&o.stderr)));
    reaper.watch(&v);
    (v, o.status.success())
}

fn get_computers(port: u16) -> u16 {
    use std::io::{Read, Write};
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .unwrap();
    write!(
        s,
        "GET /api/computers HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\
         Authorization: Bearer {SERVE_TOKEN}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    out.split_whitespace().nth(1).unwrap().parse().unwrap()
}

#[test]
fn detach_starts_a_server_that_answers_and_survives() {
    let r = rig();
    let mut reaper = Reaper(vec![]);
    let (v, ok) = detach(&r, &mut reaper);
    assert!(ok);
    assert_eq!(v["started"], true, "{v}");
    assert_eq!(v["port"], r.port);
    let pid = v["pid"].as_u64().unwrap() as i32;
    assert_eq!(get_computers(r.port), 200);
    // SAFETY: reads session ids only.
    unsafe {
        assert_ne!(libc::getsid(pid), libc::getsid(0));
        assert_eq!(libc::kill(pid, 0), 0, "the server is still alive");
    }
}

#[test]
fn detach_on_a_port_another_program_holds_names_it_and_leaves_it_alone() {
    let held = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = held.local_addr().unwrap().port();
    let r = rig_on(port);
    let mut reaper = Reaper(vec![]);
    let (v, ok) = detach(&r, &mut reaper);
    assert!(!ok);
    assert_eq!(v["started"], false, "{v}");
    let why = v["reason"].as_str().unwrap();
    assert!(why.contains("Address already in use"), "{why}");
    assert!(why.contains(&format!("port {port} is held by")), "{why}");
    assert!(why.contains("not by millhouse"), "{why}");
    assert!(why.contains("config.toml"), "{why}");
    // `--replace` does not touch it either
    let o = detach_cmd(&r).arg("--replace").output().unwrap();
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("not by millhouse"));
    assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_ok());
}

#[test]
fn an_older_server_without_its_lock_is_named_and_replaced_on_request() {
    let r = rig();
    let mut reaper = Reaper(vec![]);
    let (first, _) = detach(&r, &mut reaper);
    assert_eq!(first["started"], true, "{first}");
    let old = first["pid"].as_u64().unwrap();
    // its files are removed: a new lock file and another token, so it cannot be asked
    std::fs::remove_file(r.home.path().join("serve.lock")).unwrap();
    let other = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";
    std::fs::write(r.home.path().join("token"), format!("{other}\n")).unwrap();
    let (v, ok) = detach(&r, &mut reaper);
    assert!(!ok);
    let why = v["reason"].as_str().unwrap();
    assert!(
        why.contains(&format!(
            "an older millhouse server (pid {old}) is still running on port {}",
            r.port
        )),
        "{why}"
    );
    assert!(why.contains("serve --detach --replace"), "{why}");
    // it is still there
    assert_eq!(unsafe { libc::kill(old as i32, 0) }, 0);
    let (v, ok) = {
        let o = detach_cmd(&r).arg("--replace").output().unwrap();
        let v: serde_json::Value = serde_json::from_slice(&o.stdout)
            .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&o.stderr)));
        reaper.watch(&v);
        (v, o.status.success())
    };
    assert!(ok, "{v}");
    assert_eq!(v["started"], true, "{v}");
    assert_ne!(v["pid"].as_u64().unwrap(), old);
    assert_ne!(
        unsafe { libc::kill(old as i32, 0) },
        0,
        "the old server is gone"
    );
}

#[test]
fn detached_serve_log_has_no_token() {
    let r = rig();
    let mut reaper = Reaper(vec![]);
    let (v, _) = detach(&r, &mut reaper);
    assert_eq!(v["started"], true, "{v}");
    let log = r.home.path().join("serve.log");
    let mode = std::fs::metadata(&log).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let text = std::fs::read_to_string(&log).unwrap();
    assert!(text.contains("board:"), "{text}");
    assert!(!text.contains(SERVE_TOKEN), "{text}");
}

#[test]
fn second_detach_says_already_running() {
    let r = rig();
    let mut reaper = Reaper(vec![]);
    let (first, _) = detach(&r, &mut reaper);
    assert_eq!(first["started"], true, "{first}");
    let (second, ok) = detach(&r, &mut reaper);
    assert!(ok);
    assert_eq!(second["started"], false);
    assert_eq!(second["reason"], "already running");
    assert_eq!(second["port"], r.port);
    assert!(second.get("pid").is_none());
}

#[test]
fn two_detaches_at_once_start_exactly_one() {
    // The race is a few milliseconds wide, so several rounds with three callers each.
    for _ in 0..5 {
        three_detaches_at_once();
    }
}

fn three_detaches_at_once() {
    let r = rig();
    let mut reaper = Reaper(vec![]);
    let a = detach_cmd(&r)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let b = detach_cmd(&r)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let c = detach_cmd(&r)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut started = 0;
    let mut already = 0;
    for child in [a, b, c] {
        let o = child.wait_with_output().unwrap();
        assert!(o.status.success());
        let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
        reaper.watch(&v);
        if v["started"] == true {
            started += 1;
        } else {
            assert_eq!(v["reason"], "already running", "{v}");
            already += 1;
        }
    }
    assert_eq!((started, already), (1, 2));
    if let Some(pid) = reaper.0.first() {
        // SAFETY: the pid is the server this round started.
        assert_eq!(
            unsafe { libc::kill(*pid as i32, 0) },
            0,
            "the started server died"
        );
    }
    if let Some(pid) = reaper.0.first() {
        // SAFETY: the pid is the server this round started.
        assert_eq!(
            unsafe { libc::kill(*pid as i32, 0) },
            0,
            "the started server died"
        );
    }
}

#[test]
fn port_in_use_by_another_program_reports_the_log_reason() {
    let held = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let r = rig_on(held.local_addr().unwrap().port());
    let mut reaper = Reaper(vec![]);
    let (v, ok) = detach(&r, &mut reaper);
    assert!(!ok);
    assert_eq!(v["started"], false, "{v}");
    let reason = v["reason"].as_str().unwrap();
    assert!(!reason.is_empty());
    let log = std::fs::read_to_string(r.home.path().join("serve.log")).unwrap();
    // the log's fatal line (not a background `usage:` warning written after it), then who
    // holds the port
    let fatal = log
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty() && !l.starts_with("usage: "))
        .unwrap();
    assert!(
        reason.starts_with(fatal),
        "{reason} does not start with {fatal}"
    );
    assert!(reason.contains("not by millhouse"), "{reason}");
    assert!(!reason.contains(SERVE_TOKEN));
    let ps = Command::new("ps")
        .args(["-axo", "command"])
        .output()
        .unwrap();
    let ps = String::from_utf8_lossy(&ps.stdout);
    assert!(
        !ps.lines()
            .any(|l| l.contains("serve --detached") && l.contains(env!("CARGO_BIN_EXE_millhouse"))),
        "a server was left behind"
    );
}

#[test]
fn a_failed_detach_also_prints_the_reason_on_stderr() {
    let held = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let r = rig_on(held.local_addr().unwrap().port());
    let o = detach_cmd(&r).output().unwrap();
    assert_eq!(o.status.code(), Some(1));
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    let err = String::from_utf8_lossy(&o.stderr);
    assert_eq!(err.trim(), v["reason"].as_str().unwrap(), "{err}");
    assert!(!err.contains(SERVE_TOKEN));
}

#[test]
fn detach_passes_tickets_dir_through() {
    // The rig's config (its own port, osh on a closed port) names other tickets: the
    // server must serve the folder given on the command line.
    let r = rig();
    let tickets = tempfile::tempdir().unwrap();
    let mut reaper = Reaper(vec![]);
    let o = detach_cmd(&r)
        .arg("--tickets-dir")
        .arg(tickets.path())
        .output()
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    reaper.watch(&v);
    assert_eq!(v["started"], true, "{v}");
    assert_eq!(v["port"], r.port, "{v}");
    let log = std::fs::read_to_string(r.home.path().join("serve.log")).unwrap();
    let want = format!("millhouse serving {}", tickets.path().display());
    assert!(log.contains(&want), "{want} not in {log}");
}
