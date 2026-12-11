//! The ssh tunnel to another computer's server.
//!
//! ssh forwards a Unix socket in a private (0700) folder to the server's port over there:
//! `-L <folder>/s:127.0.0.1:<remote>`. This process owns the local TCP port the clients use
//! (bound once, held until the tunnel is dropped) and relays each connection to that
//! socket. So no other listener can ever take the port in between, not even while ssh
//! restarts, and the token sent through it only reaches our ssh.
//!
//! The ssh child is started with `kill_on_drop`; a supervising task reopens it with
//! [`Backoff::default`] delays when it dies. Dropping the [`Tunnel`] stops the tasks, kills
//! the child, closes the port and removes the folder.

use super::{Computer, ssh_target_ok};
use crate::backoff::Backoff;
use std::collections::BTreeSet;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tokio::process::{Child, Command};
use tokio::task::JoinHandle;

/// A tunnel that lived this long counts as healthy: the next failure starts the backoff
/// over.
const HEALTHY: Duration = Duration::from_secs(10);

/// The pids of the ssh children that run now, so a panic (which ends the process without
/// running destructors) can still stop them.
static LIVE: Mutex<BTreeSet<u32>> = Mutex::new(BTreeSet::new());

fn live() -> std::sync::MutexGuard<'static, BTreeSet<u32>> {
    LIVE.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Kill every tunnel's ssh child at once; the panic hook calls it before the process exits.
pub fn kill_all() {
    for pid in live().iter() {
        // SAFETY: plain signal to an ssh child this module started and has not yet seen exit.
        unsafe { libc::kill(*pid as i32, libc::SIGKILL) };
    }
}

/// How long a relayed connection waits for ssh's socket to accept (ssh starts, or restarts).
const SOCKET_WAIT: Duration = Duration::from_secs(8);
/// The longest socket path macOS takes (`sun_path` is 104 bytes, NUL included).
const SUN_PATH_MAX: usize = 103;

/// The tunnel's command line: the local end is a Unix socket; a socket left by an earlier
/// ssh is replaced (`StreamLocalBindUnlink`).
pub fn argv(ssh: &str, socket: &Path, remote: u16) -> Vec<String> {
    [
        "ssh",
        "-N",
        "-o",
        "ExitOnForwardFailure=yes",
        "-o",
        "BatchMode=yes",
        "-o",
        "ServerAliveInterval=15",
        "-o",
        "StreamLocalBindUnlink=yes",
        "-L",
    ]
    .into_iter()
    .map(str::to_string)
    .chain([
        format!("{}:127.0.0.1:{remote}", socket.display()),
        ssh.to_string(),
    ])
    .collect()
}

/// A new private folder (0700) for the socket, short enough for a socket path.
fn socket_dir() -> io::Result<tempfile::TempDir> {
    let tmp = std::env::temp_dir();
    // `<base>/mh-XXXXXX/s`
    let base = if tmp.as_os_str().len() + 12 <= SUN_PATH_MAX {
        tmp
    } else {
        PathBuf::from("/tmp")
    };
    let d = tempfile::Builder::new().prefix("mh-").tempdir_in(base)?;
    std::fs::set_permissions(d.path(), std::fs::Permissions::from_mode(0o700))?;
    Ok(d)
}

/// Relay every connection to `listener` to the Unix socket at `socket`, waiting up to
/// [`SOCKET_WAIT`] for it to accept.
pub async fn relay(listener: tokio::net::TcpListener, socket: PathBuf) {
    loop {
        let Ok((mut tcp, _)) = listener.accept().await else {
            continue;
        };
        let socket = socket.clone();
        tokio::spawn(async move {
            let end = Instant::now() + SOCKET_WAIT;
            let mut unix = loop {
                match tokio::net::UnixStream::connect(&socket).await {
                    Ok(u) => break u,
                    Err(_) if Instant::now() < end => {
                        tokio::time::sleep(Duration::from_millis(100)).await
                    }
                    Err(_) => return,
                }
            };
            let _ = tokio::io::copy_bidirectional(&mut tcp, &mut unix).await;
        });
    }
}

/// An ssh child and its entry in [`LIVE`]; the entry goes when this is dropped (the task
/// aborted, the child replaced), so a later panic never signals a pid that may be reused.
struct Ssh {
    child: Child,
    pid: Option<u32>,
}

impl Drop for Ssh {
    fn drop(&mut self) {
        if let Some(pid) = self.pid {
            live().remove(&pid);
        }
    }
}

/// The child stays in the app's process group, so a hang-up of the terminal reaches it too.
fn spawn_ssh(argv: &[String]) -> io::Result<Ssh> {
    let child = Command::new(&argv[0])
        .args(&argv[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let pid = child.id();
    if let Some(pid) = pid {
        live().insert(pid);
    }
    Ok(Ssh { child, pid })
}

pub struct Tunnel {
    local: u16,
    task: JoinHandle<()>,
    relay: JoinHandle<()>,
    /// Removed (with the socket) when the tunnel is dropped, after the tasks.
    dir: tempfile::TempDir,
}

impl Tunnel {
    /// Start the tunnel to `remote_port` on `c`. Must run inside a tokio runtime.
    pub fn open(c: &Computer, remote_port: u16) -> io::Result<Tunnel> {
        let ssh = c
            .ssh
            .as_deref()
            .filter(|s| ssh_target_ok(s))
            .ok_or_else(|| io::Error::other("this computer has no valid ssh target"))?;
        let dir = socket_dir()?;
        let socket = dir.path().join("s");
        // Bound here and held by the relay for the tunnel's whole life.
        let std_listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        let local = std_listener.local_addr()?.port();
        std_listener.set_nonblocking(true)?;
        let listener = tokio::net::TcpListener::from_std(std_listener)?;
        let argv = argv(ssh, &socket, remote_port);
        let first = spawn_ssh(&argv)?;
        let task = tokio::spawn(supervise(argv, first, Backoff::default()));
        let relay = tokio::spawn(relay(listener, socket));
        Ok(Tunnel {
            local,
            task,
            relay,
            dir,
        })
    }

    pub fn local_port(&self) -> u16 {
        self.local
    }

    /// The socket ssh listens on.
    pub fn socket_path(&self) -> PathBuf {
        self.dir.path().join("s")
    }
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        // The task owns the child; dropping the task kills it. The relay owns the port.
        self.task.abort();
        self.relay.abort();
    }
}

async fn supervise(argv: Vec<String>, first: Ssh, backoff: Backoff) {
    let mut child = Some(first);
    let mut attempt = 0usize;
    loop {
        let started = Instant::now();
        if let Some(mut c) = child.take() {
            let _ = c.child.wait().await;
            // Reaped: its pid is free to be reused, so it leaves LIVE now (Drop).
            drop(c);
        }
        if started.elapsed() >= HEALTHY {
            attempt = 0;
        }
        tokio::time::sleep(backoff.delay(attempt)).await;
        attempt += 1;
        child = spawn_ssh(&argv).ok();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `kill_all` signals every tunnel, so the tests that start children take turns.
    static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    #[test]
    fn the_command_line_forwards_a_socket() {
        assert_eq!(
            argv("me@mini", Path::new("/tmp/mh-x/s"), 7878).join(" "),
            "ssh -N -o ExitOnForwardFailure=yes -o BatchMode=yes -o ServerAliveInterval=15 \
             -o StreamLocalBindUnlink=yes -L /tmp/mh-x/s:127.0.0.1:7878 me@mini"
        );
    }

    #[test]
    fn the_socket_folder_is_private_and_short() {
        let d = socket_dir().unwrap();
        let mode = std::fs::metadata(d.path()).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        assert!(d.path().join("s").as_os_str().len() <= SUN_PATH_MAX);
    }

    /// An echo server on a Unix socket, started after `delay`.
    fn echo_at(path: PathBuf, delay: Duration) {
        tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            let l = tokio::net::UnixListener::bind(&path).unwrap();
            loop {
                let (mut s, _) = l.accept().await.unwrap();
                tokio::spawn(async move {
                    let (mut r, mut w) = s.split();
                    let _ = tokio::io::copy(&mut r, &mut w).await;
                });
            }
        });
    }

    #[tokio::test]
    async fn the_relay_holds_the_port_and_waits_for_the_socket() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let d = socket_dir().unwrap();
        let sock = d.path().join("s");
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let r = tokio::spawn(relay(l, sock.clone()));
        // Nobody else can take the port while the tunnel lives.
        assert!(std::net::TcpListener::bind(("127.0.0.1", port)).is_err());
        // ssh is "slow to start": the connection waits for its socket.
        echo_at(sock, Duration::from_millis(300));
        let mut c = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        c.write_all(b"ping").await.unwrap();
        let mut buf = [0u8; 4];
        tokio::time::timeout(Duration::from_secs(5), c.read_exact(&mut buf))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&buf, b"ping");
        r.abort();
    }

    #[tokio::test]
    async fn kill_all_stops_the_children_for_the_panic_hook() {
        let _turn = TURN.lock().await;
        // `sleep` stands in for ssh: only a lib test runs here, so no other tunnel is hit.
        let mut ssh = spawn_ssh(&["sleep".to_string(), "60".to_string()]).unwrap();
        let pid = ssh.child.id().unwrap();
        let child = &mut ssh.child;
        assert!(live().contains(&pid));
        kill_all();
        let status = tokio::time::timeout(Duration::from_secs(5), child.wait())
            .await
            .expect("the child survived kill_all")
            .unwrap();
        assert!(!status.success());
        drop(ssh);
        assert!(!live().contains(&pid));
    }

    #[tokio::test]
    async fn a_dropped_tunnel_leaves_no_pid_for_kill_all() {
        let _turn = TURN.lock().await;
        let argv = ["sleep".to_string(), "60".to_string()];
        let ssh = spawn_ssh(&argv).unwrap();
        let pid = ssh.pid.unwrap();
        let task = tokio::spawn(supervise(argv.to_vec(), ssh, Backoff::default()));
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(live().contains(&pid));
        task.abort();
        let _ = task.await;
        assert!(
            !live().contains(&pid),
            "a dropped tunnel's pid stays in LIVE"
        );
    }
}
