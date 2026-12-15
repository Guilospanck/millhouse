//! A pane source that runs a program in a local pseudo-terminal and speaks the
//! same `Frame` / `PaneEv` channel protocol as a session pane's websocket.

use super::{Frame, PaneEv, clamp_size};
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use std::io::{self, Read, Write};
use std::path::Path;
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

fn pty_size((cols, rows): (u16, u16)) -> PtySize {
    let (cols, rows) = clamp_size((cols, rows));
    PtySize {
        rows,
        cols,
        pixel_width: 0,
        pixel_height: 0,
    }
}

fn io_err(e: impl std::fmt::Display) -> io::Error {
    io::Error::other(e.to_string())
}

/// Run `program` in a pty, with `env` set on top of this process's environment. Sends `(conn, Connected)`, then `(conn, Output)` per
/// read, then `(conn, Exit(code))`. Dropping the returned sender kills the child.
/// Must be called inside a tokio runtime.
///
/// `Exit` waits up to 500 ms for the reader to see the end of the pty, then goes anyway (a
/// grandchild can hold the pty open): output read after that arrives after `Exit`, and a
/// receiver that stops at `Exit` drops it.
pub fn spawn_local(
    program: &Path,
    args: &[&str],
    env: &[(&str, &str)],
    size: (u16, u16),
    conn: u64,
    tx: mpsc::Sender<(u64, PaneEv)>,
) -> io::Result<mpsc::Sender<Frame>> {
    let pair = native_pty_system()
        .openpty(pty_size(size))
        .map_err(io_err)?;
    let mut cmd = CommandBuilder::new(program);
    cmd.args(args);
    cmd.env("TERM", "xterm-256color");
    for (k, v) in env {
        cmd.env(k, v);
    }
    let mut child = pair.slave.spawn_command(cmd).map_err(io_err)?;
    drop(pair.slave);
    let ends = pair
        .master
        .try_clone_reader()
        .and_then(|r| Ok((r, pair.master.take_writer()?)));
    let (mut reader, mut writer) = match ends {
        Ok(ends) => ends,
        Err(e) => {
            // Nobody would ever reap it otherwise.
            let _ = child.kill();
            let _ = child.wait();
            return Err(io_err(e));
        }
    };
    let mut killer = child.clone_killer();
    let pid = child.process_id().map(|p| p as i32);
    let master = pair.master;

    let (read_done_tx, read_done) = std::sync::mpsc::channel::<()>();
    let out = tx.clone();
    std::thread::spawn(move || {
        // Waits for room, so `Connected` is never dropped and comes before any output.
        if out.blocking_send((conn, PaneEv::Connected)).is_ok() {
            let mut buf = vec![0u8; 8192];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if out
                            .blocking_send((conn, PaneEv::Output(buf[..n].to_vec())))
                            .is_err()
                        {
                            break;
                        }
                    }
                }
            }
        }
        let _ = read_done_tx.send(());
    });

    let (exited_tx, mut exited) = oneshot::channel::<()>();
    std::thread::spawn(move || {
        let code = child.wait().ok().map(|s| s.exit_code() as i32);
        // Let the last output through first, but do not wait on a grandchild
        // that keeps the pty open.
        let _ = read_done.recv_timeout(Duration::from_millis(500));
        let _ = tx.blocking_send((conn, PaneEv::Exit(code)));
        let _ = exited_tx.send(());
    });

    // Writes block when the child does not read, so they run on their own thread, not on
    // the runtime. The thread ends (dropping the writer) when `typed` is dropped below.
    let (typed, typed_rx) = std::sync::mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        for b in typed_rx {
            if writer.write_all(&b).and_then(|_| writer.flush()).is_err() {
                break;
            }
        }
    });

    let (ftx, mut frames) = mpsc::channel::<Frame>(64);
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = &mut exited => break,
                f = frames.recv() => match f {
                    Some(Frame::Bytes(b)) => {
                        let _ = typed.send(b);
                    }
                    Some(Frame::Resize(c, r)) => {
                        let _ = master.resize(pty_size((c, r)));
                    }
                    Some(Frame::Focus(_)) => {}
                    None => {
                        // portable-pty runs the child in its own session, so its pid
                        // is the group id: hang up the whole group, then escalate.
                        match pid {
                            Some(pid) => {
                                // SAFETY: plain signal to the child's own process group.
                                unsafe { libc::killpg(pid, libc::SIGHUP) };
                                let grace = Duration::from_millis(200);
                                if tokio::time::timeout(grace, &mut exited).await.is_err() {
                                    // Not exited yet: the child itself still runs, or the
                                    // waiter reaped it and now waits for a grandchild that
                                    // holds the pty open. SIGKILL to the group reaches both;
                                    // the group id being reused in this short window is not
                                    // a real risk.
                                    // SAFETY: plain signal to the child's process group.
                                    unsafe { libc::killpg(pid, libc::SIGKILL) };
                                }
                            }
                            None => {
                                let _ = killer.kill();
                            }
                        }
                        break;
                    }
                },
            }
        }
        // The master drops here and `typed` with it, which ends the writer thread.
    });
    Ok(ftx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::{Duration, timeout};

    async fn collect(rx: &mut mpsc::Receiver<(u64, PaneEv)>) -> (Vec<u8>, Option<Option<i32>>) {
        let mut out = Vec::new();
        while let Some((c, ev)) = rx.recv().await {
            assert_eq!(c, 7);
            match ev {
                PaneEv::Output(b) => out.extend(b),
                PaneEv::Exit(code) => return (out, Some(code)),
                _ => {}
            }
        }
        (out, None)
    }

    #[tokio::test]
    async fn output_and_exit_code_arrive() {
        timeout(Duration::from_secs(10), async {
            let (tx, mut rx) = mpsc::channel(64);
            let _in = spawn_local(
                Path::new("/bin/sh"),
                &["-c", "printf hi; exit 3"],
                &[],
                (80, 24),
                7,
                tx,
            )
            .unwrap();
            assert_eq!(rx.recv().await, Some((7, PaneEv::Connected)));
            let (out, code) = collect(&mut rx).await;
            assert!(String::from_utf8_lossy(&out).contains("hi"));
            assert_eq!(code, Some(Some(3)));
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn typed_bytes_reach_the_child() {
        timeout(Duration::from_secs(10), async {
            let (tx, mut rx) = mpsc::channel(64);
            let input = spawn_local(
                Path::new("/bin/sh"),
                &["-c", "read x; echo got:$x"],
                &[],
                (80, 24),
                7,
                tx,
            )
            .unwrap();
            input.send(Frame::Bytes(b"yo\r".to_vec())).await.unwrap();
            let (out, code) = collect(&mut rx).await;
            assert!(String::from_utf8_lossy(&out).contains("got:yo"));
            assert_eq!(code, Some(Some(0)));
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn resize_reaches_the_child() {
        timeout(Duration::from_secs(10), async {
            let (tx, mut rx) = mpsc::channel(64);
            let input = spawn_local(
                Path::new("/bin/sh"),
                &["-c", "read x; stty size"],
                &[],
                (80, 24),
                7,
                tx,
            )
            .unwrap();
            input.send(Frame::Resize(100, 30)).await.unwrap();
            input.send(Frame::Bytes(b"\r".to_vec())).await.unwrap();
            let (out, _) = collect(&mut rx).await;
            assert!(String::from_utf8_lossy(&out).contains("30 100"));
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn dropping_the_input_kills_the_child() {
        timeout(Duration::from_secs(10), async {
            let (tx, mut rx) = mpsc::channel(64);
            let input = spawn_local(
                Path::new("/bin/sh"),
                &["-c", "sleep 30"],
                &[],
                (80, 24),
                7,
                tx,
            )
            .unwrap();
            assert_eq!(rx.recv().await, Some((7, PaneEv::Connected)));
            drop(input);
            let (_, code) = timeout(Duration::from_secs(5), collect(&mut rx))
                .await
                .unwrap();
            assert!(code.is_some());
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn a_child_that_ignores_hangup_is_still_killed() {
        timeout(Duration::from_secs(10), async {
            let (tx, mut rx) = mpsc::channel(64);
            let input = spawn_local(
                Path::new("/bin/sh"),
                &["-c", "trap '' HUP; echo trapped; sleep 30"],
                &[],
                (80, 24),
                7,
                tx,
            )
            .unwrap();
            assert_eq!(rx.recv().await, Some((7, PaneEv::Connected)));
            // Only once the trap is set: before it, the plain SIGHUP would end the child.
            let mut out = Vec::new();
            while !String::from_utf8_lossy(&out).contains("trapped") {
                match rx.recv().await {
                    Some((_, PaneEv::Output(b))) => out.extend(b),
                    Some((_, PaneEv::Exit(c))) => panic!("ended early: {c:?}"),
                    Some(_) => {}
                    None => panic!("the pane closed"),
                }
            }
            let t = std::time::Instant::now();
            drop(input);
            let (_, code) = timeout(Duration::from_secs(5), collect(&mut rx))
                .await
                .unwrap();
            assert!(code.is_some());
            // The SIGHUP did nothing: it took the SIGKILL after the grace.
            assert!(
                t.elapsed() >= Duration::from_millis(200),
                "{:?}",
                t.elapsed()
            );
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn connected_waits_for_room_instead_of_being_dropped() {
        timeout(Duration::from_secs(10), async {
            let (tx, mut rx) = mpsc::channel(1);
            // the channel is full before the pane starts
            tx.send((99, PaneEv::Exit(None))).await.unwrap();
            let _in = spawn_local(
                Path::new("/bin/sh"),
                &["-c", "printf hi"],
                &[],
                (80, 24),
                7,
                tx,
            )
            .unwrap();
            assert_eq!(rx.recv().await, Some((99, PaneEv::Exit(None))));
            assert_eq!(rx.recv().await, Some((7, PaneEv::Connected)));
            let (out, code) = collect(&mut rx).await;
            assert!(String::from_utf8_lossy(&out).contains("hi"));
            assert_eq!(code, Some(Some(0)));
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn env_reaches_the_child() {
        timeout(Duration::from_secs(10), async {
            let (tx, mut rx) = mpsc::channel(64);
            let _in = spawn_local(
                Path::new("/bin/sh"),
                &["-c", "printf \"v=$OSH_NO_SETUP\""],
                &[("OSH_NO_SETUP", "1")],
                (80, 24),
                7,
                tx,
            )
            .unwrap();
            let (out, _) = collect(&mut rx).await;
            assert!(String::from_utf8_lossy(&out).contains("v=1"));
        })
        .await
        .unwrap();
    }

    #[test]
    fn a_missing_program_is_an_error() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _g = rt.enter();
        let (tx, _rx) = mpsc::channel(4);
        assert!(spawn_local(Path::new("/no/such/program"), &[], &[], (80, 24), 1, tx).is_err());
    }
}
