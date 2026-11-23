//! The ssh runner, the token fetch and the tunnel, against a fake `ssh` (and a fake
//! `millhouse` it runs locally) first on `PATH`. No real ssh is ever started.
//!
//! The fake picks its behaviour from the ssh target's name, so tests share one `PATH`:
//! `denied*` refuses the key, `gone*` exits 127, `hang*` sleeps, `tok*` serves a token,
//! `err*` prints the token and fails, `dies*` lets the first tunnel die at once.
use millhouse::tui::computers::{Computer, Outcome, Runner, fetch_token};
use millhouse::tui::run::connect;
use millhouse::tui::tunnel::Tunnel;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

const SECRET: &str = "s3cr3t-remote-token-abcdef0123";

fn script(dir: &Path, name: &str, body: &str) {
    let p = dir.join(name);
    std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// The directory of the logs and pid files; sets `PATH` once for the whole test binary.
fn fake() -> &'static Path {
    static DIR: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
    let (_, logs) = DIR.get_or_init(|| {
        let root = tempfile::tempdir().unwrap();
        let bin = root.path().join("bin");
        let logs = root.path().join("logs");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&logs).unwrap();
        script(
            &bin,
            "ssh",
            &format!(
                r#"LOG='{logs}'
t=""
for a in "$@"; do [ "$a" = "--" ] && break; t="$a"; done
[ "$1" = "-N" ] && for a in "$@"; do t="$a"; done
echo "$@" >> "$LOG/$t.log"
echo "$$" >> "$LOG/$t.pid"
case "$t" in
  denied*) echo "me@h: Permission denied (publickey)." >&2; exit 255;;
  gone*) exit 127;;
  hang*) exec sleep 60;;
esac
if [ "$1" = "-N" ]; then
  case "$t" in dies*) n=$(wc -l < "$LOG/$t.log"); [ "$n" -le 1 ] && exit 1;; esac
  exec sleep 60
fi
while [ "$1" != "--" ]; do shift; done; shift
export FAKE_TARGET="$t"
eval "$*"
"#,
                logs = logs.display()
            ),
        );
        script(
            &bin,
            "millhouse",
            &format!(
                r#"case "$FAKE_TARGET" in
  cn*) case "$1 $2" in
    "mcp status") echo '{{"server":{{"running":false,"port":7001,"url":"x"}},"claude":{{}},"osh":{{}}}}';;
    "mcp headers") echo '{{"Authorization":"Bearer {SECRET}"}}';;
  esac;;
  tok*) echo '{{"Authorization":"Bearer {SECRET}"}}';;
  err*) echo '{{"Authorization":"Bearer {SECRET}"}}'; exit 3;;
  *) echo "ran: $*";;
esac"#
            ),
        );
        // SAFETY: set once, before any test spawns a process; the other tests wait on this.
        unsafe { std::env::set_var("PATH", format!("{}:/usr/bin:/bin", bin.display())) };
        (root, logs)
    });
    logs
}

fn computer(target: &str) -> Computer {
    Computer {
        name: target.into(),
        ssh: Some(target.into()),
        millhouse: "millhouse".into(),
        osh: "osh".into(),
        claude: "claude".into(),
    }
}

fn log(target: &str) -> String {
    std::fs::read_to_string(fake().join(format!("{target}.log"))).unwrap_or_default()
}

fn pids(target: &str) -> Vec<i32> {
    std::fs::read_to_string(fake().join(format!("{target}.pid")))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.trim().parse().ok())
        .collect()
}

fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    unsafe { libc::kill(pid, 0) == 0 }
}

async fn until(limit: Duration, mut f: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + limit;
    while Instant::now() < end {
        if f() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    f()
}

const LIMIT: Duration = Duration::from_secs(10);

#[tokio::test]
async fn run_through_fake_ssh_reaches_the_program() {
    fake();
    let c = computer("ok1@h");
    let o = Runner::for_computer(&c)
        .run("millhouse", &["a b", "it's"], LIMIT)
        .await;
    assert_eq!(
        o,
        Outcome::Ok {
            stdout: "ran: a b it's\n".into()
        }
    );
    assert_eq!(
        log("ok1@h").trim(),
        "-o BatchMode=yes -o ConnectTimeout=5 ok1@h -- millhouse 'a b' 'it'\\''s'"
    );
}

#[tokio::test]
async fn permission_denied_is_needs_key() {
    fake();
    let o = Runner::for_computer(&computer("denied1@h"))
        .run("millhouse", &["x"], LIMIT)
        .await;
    assert_eq!(o, Outcome::NeedsKey);
}

#[tokio::test]
async fn exit_127_is_no_millhouse_server() {
    fake();
    let o = Runner::for_computer(&computer("gone1@h"))
        .run("millhouse", &["x"], LIMIT)
        .await;
    assert_eq!(o, Outcome::NoProgram);
}

#[tokio::test]
async fn a_missing_local_program_is_no_program() {
    let o = Runner::for_computer(&Computer::this_mac())
        .run("/nonexistent/prog", &[], LIMIT)
        .await;
    assert_eq!(o, Outcome::NoProgram);
}

#[tokio::test]
async fn a_hung_ssh_is_killed_at_the_limit() {
    fake();
    let t0 = Instant::now();
    let o = Runner::for_computer(&computer("hang1@h"))
        .run("millhouse", &["x"], Duration::from_millis(500))
        .await;
    assert_eq!(o, Outcome::TimedOut);
    assert!(t0.elapsed() < Duration::from_secs(2), "{:?}", t0.elapsed());
    let ps = pids("hang1@h");
    assert_eq!(ps.len(), 1);
    assert!(
        until(Duration::from_secs(2), || !alive(ps[0])).await,
        "the fake ssh is still running"
    );
}

#[tokio::test]
async fn fetch_token_reads_the_header_from_the_pipe_and_the_log_has_no_token() {
    fake();
    let c = computer("tok1@h");
    let t = fetch_token(&Runner::for_computer(&c), &c).await.unwrap();
    assert_eq!(t, SECRET);
    let l = log("tok1@h");
    assert!(l.contains("mcp headers"), "{l}");
    assert!(!l.contains(SECRET));
}

#[tokio::test]
async fn token_fetch_errors_never_include_output() {
    fake();
    let c = computer("err1@h");
    let e = fetch_token(&Runner::for_computer(&c), &c)
        .await
        .unwrap_err();
    assert!(!e.contains(SECRET), "{e}");
    assert!(!e.contains("Bearer"), "{e}");
    // a local run that fails: the same holds for Outcome::Failed
    let o = Runner::for_computer(&computer("err2@h"))
        .run("millhouse", &[], LIMIT)
        .await;
    match o {
        Outcome::Failed(t) => assert!(!t.contains(SECRET), "{t}"),
        o => panic!("{o:?}"),
    }
}

#[tokio::test]
async fn tunnel_argv_matches_the_spec() {
    fake();
    let c = computer("tun1@h");
    let t = Tunnel::open(&c, 7878).unwrap();
    assert!(until(Duration::from_secs(3), || !log("tun1@h").is_empty()).await);
    assert_eq!(
        log("tun1@h").trim(),
        format!(
            "-N -o ExitOnForwardFailure=yes -o BatchMode=yes -o ServerAliveInterval=15 \
             -L 127.0.0.1:{}:127.0.0.1:7878 tun1@h",
            t.local_port()
        )
    );
}

#[tokio::test]
async fn tunnel_is_killed_on_drop() {
    fake();
    let t = Tunnel::open(&computer("tun2@h"), 7878).unwrap();
    assert!(until(Duration::from_secs(3), || !pids("tun2@h").is_empty()).await);
    let pid = pids("tun2@h")[0];
    assert!(alive(pid));
    drop(t);
    assert!(
        until(Duration::from_secs(3), || !alive(pid)).await,
        "the tunnel's ssh survived the drop"
    );
}

#[tokio::test]
async fn tunnel_reopens_after_the_child_dies() {
    fake();
    let t = Tunnel::open(&computer("dies1@h"), 7878).unwrap();
    let t0 = Instant::now();
    assert!(
        until(Duration::from_secs(3), || log("dies1@h").lines().count()
            >= 2)
        .await,
        "no second spawn: {}",
        log("dies1@h")
    );
    assert!(t0.elapsed() >= Duration::from_millis(800), "no backoff");
    let ps = pids("dies1@h");
    drop(t);
    assert!(until(Duration::from_secs(3), || ps.iter().all(|p| !alive(*p))).await);
}

#[tokio::test]
async fn connect_asks_the_status_then_the_token_then_opens_the_tunnel() {
    fake();
    let home = tempfile::tempdir().unwrap();
    let conn = connect(&computer("cn1@h"), home.path()).await.unwrap();
    assert_eq!(conn.name, "cn1@h");
    assert!(until(Duration::from_secs(3), || log("cn1@h").lines().count() >= 3).await);
    let l = log("cn1@h");
    let lines: Vec<&str> = l.lines().collect();
    assert_eq!(
        lines[0],
        "-o BatchMode=yes -o ConnectTimeout=5 cn1@h -- millhouse mcp status --json --claude claude --osh osh"
    );
    assert!(lines[1].ends_with("-- millhouse mcp headers"), "{l}");
    assert!(
        lines[2].starts_with("-N ") && lines[2].ends_with(":127.0.0.1:7001 cn1@h"),
        "{l}"
    );
    assert!(!l.contains(SECRET));
    let ps = pids("cn1@h");
    drop(conn);
    assert!(until(Duration::from_secs(3), || !alive(*ps.last().unwrap())).await);
}

#[tokio::test]
async fn connect_failures_are_short_texts() {
    fake();
    let home = tempfile::tempdir().unwrap();
    let e = connect(&computer("denied2@h"), home.path())
        .await
        .err()
        .unwrap();
    assert_eq!(e, "ssh needs a key");
    let e = connect(&computer("gone2@h"), home.path())
        .await
        .err()
        .unwrap();
    assert_eq!(e, "no millhouse server");
}
