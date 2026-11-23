//! The ssh tunnel to another computer's server: `-L 127.0.0.1:<local>:127.0.0.1:<remote>`.
//!
//! The ssh child is started with `kill_on_drop`; a supervising task reopens it with
//! [`Backoff::default`] delays when it dies. Dropping the [`Tunnel`] stops the task and so
//! kills the child.

use super::client::Backoff;
use super::computers::{Computer, ssh_target_ok};
use std::collections::BTreeSet;
use std::io;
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

/// A free local port: bind port 0, read it, close it.
pub fn free_port() -> io::Result<u16> {
    let l = std::net::TcpListener::bind("127.0.0.1:0")?;
    Ok(l.local_addr()?.port())
}

/// The tunnel's command line, exactly as the spec gives it.
pub fn argv(ssh: &str, local: u16, remote: u16) -> Vec<String> {
    [
        "ssh",
        "-N",
        "-o",
        "ExitOnForwardFailure=yes",
        "-o",
        "BatchMode=yes",
        "-o",
        "ServerAliveInterval=15",
        "-L",
    ]
    .into_iter()
    .map(str::to_string)
    .chain([
        format!("127.0.0.1:{local}:127.0.0.1:{remote}"),
        ssh.to_string(),
    ])
    .collect()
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
}

impl Tunnel {
    /// Start the tunnel to `remote_port` on `c`. Must run inside a tokio runtime.
    pub fn open(c: &Computer, remote_port: u16) -> io::Result<Tunnel> {
        let ssh = c
            .ssh
            .as_deref()
            .filter(|s| ssh_target_ok(s))
            .ok_or_else(|| io::Error::other("this computer has no valid ssh target"))?;
        let local = free_port()?;
        let argv = argv(ssh, local, remote_port);
        let first = spawn_ssh(&argv)?;
        let task = tokio::spawn(supervise(argv, first, Backoff::default()));
        Ok(Tunnel { local, task })
    }

    pub fn local_port(&self) -> u16 {
        self.local
    }
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        // The task owns the child; dropping the task kills it.
        self.task.abort();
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
    fn the_command_line_is_the_specs() {
        assert_eq!(
            argv("me@mini", 5000, 7878).join(" "),
            "ssh -N -o ExitOnForwardFailure=yes -o BatchMode=yes -o ServerAliveInterval=15 \
             -L 127.0.0.1:5000:127.0.0.1:7878 me@mini"
        );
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

    #[test]
    fn a_free_port_is_a_real_port() {
        assert!(free_port().unwrap() > 0);
    }
}
