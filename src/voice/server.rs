//! whisper.cpp's `whisper-server`, which keeps the speech model in memory while voice control
//! is in use: the words are there in about a third of the time. It listens on a socket in a
//! folder only the owner can open, never on a port, and it ends with millhouse, also when
//! that is killed.

use super::transcribe::wav;
use std::os::unix::fs::FileTypeExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::process::{Child, ChildStdin};

const LIMIT: Duration = Duration::from_secs(20);
/// `$0`: the folder of the socket. The end of the input ends the program: it comes when
/// millhouse lets go of it or is gone. When the program ends by itself, so does this.
const SCRIPT: &str = r#"exec 3<&0
"$@" </dev/null 3<&- &
p=$!
( read -r x <&3; kill "$p" ) 2>/dev/null &
r=$!
wait "$p"
kill "$r" 2>/dev/null
rm -f "$0/s.sock"
rmdir "$0" 2>/dev/null"#;

pub struct Server {
    program: PathBuf,
    model: PathBuf,
    language: String,
    live: Mutex<Option<Live>>,
}

struct Live {
    child: Child,
    /// Closing it ends the program.
    _stdin: Option<ChildStdin>,
    dir: tempfile::TempDir,
}

impl Live {
    fn socket(&self) -> PathBuf {
        self.dir.path().join("s.sock")
    }
}

impl Server {
    pub fn new(program: PathBuf, model: PathBuf, language: String) -> Server {
        Server {
            program,
            model,
            language,
            live: Mutex::new(None),
        }
    }

    /// Load the model, if it is not loaded. Until it is, [`Server::text`] has nothing.
    pub fn warm(&self) {
        let mut live = self.live.lock().unwrap();
        if let Some(l) = &mut *live
            && matches!(l.child.try_wait(), Ok(None))
        {
            return;
        }
        *live = self.start();
    }

    fn start(&self) -> Option<Live> {
        // 0700, as every temporary folder of that crate
        let dir = tempfile::Builder::new()
            .prefix("mh-voice-")
            .tempdir()
            .ok()?;
        let mut child = tokio::process::Command::new("sh")
            .args(["-c", SCRIPT])
            .arg(dir.path())
            .arg(&self.program)
            .arg("-m")
            .arg(&self.model)
            .arg("--host")
            .arg(dir.path().join("s.sock"))
            .args(["-nt", "-sns", "-l", &self.language])
            .current_dir(dir.path())
            // the terminal's ctrl-c is not for it
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        Some(Live {
            _stdin: child.stdin.take(),
            child,
            dir,
        })
    }

    /// Free the memory.
    pub fn rest(&self) {
        *self.live.lock().unwrap() = None;
    }

    /// What Whisper writes for `samples`; `None` when the server is not there (yet).
    pub async fn text(&self, samples: &[i16], hint: &str) -> Option<String> {
        let socket = self.live.lock().unwrap().as_ref().map(Live::socket)?;
        tokio::time::timeout(LIMIT, ask(&socket, &wav(samples), hint))
            .await
            .ok()?
    }
}

async fn ask(socket: &Path, sound: &[u8], hint: &str) -> Option<String> {
    if !std::fs::metadata(socket).ok()?.file_type().is_socket() {
        return None;
    }
    let mut s = UnixStream::connect(socket).await.ok()?;
    let edge = "millhouse-7b1f0c55";
    let mut body: Vec<u8> = vec![];
    for (name, value) in [
        ("temperature", "0.0"),
        ("response_format", "text"),
        ("prompt", hint),
    ] {
        body.extend(
            format!(
                "--{edge}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
            )
            .bytes(),
        );
    }
    body.extend(
        format!(
            "--{edge}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.wav\"\r\n\
             Content-Type: audio/wav\r\n\r\n"
        )
        .bytes(),
    );
    body.extend(sound);
    body.extend(format!("\r\n--{edge}--\r\n").bytes());
    let head = format!(
        "POST /inference HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\
         Content-Type: multipart/form-data; boundary={edge}\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    s.write_all(head.as_bytes()).await.ok()?;
    s.write_all(&body).await.ok()?;
    let mut all = vec![];
    s.read_to_end(&mut all).await.ok()?;
    answer(&all)
}

/// The body of a whole and good answer.
fn answer(all: &[u8]) -> Option<String> {
    let at = all.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&all[..at]).to_lowercase();
    let body = &all[at + 4..];
    let mut lines = head.lines();
    let good = lines.next()?.split(' ').nth(1) == Some("200");
    let len: usize = lines
        .find_map(|l| l.strip_prefix("content-length:"))?
        .trim()
        .parse()
        .ok()?;
    (good && body.len() == len).then(|| String::from_utf8_lossy(body).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::time::Instant;

    async fn until(f: impl Fn() -> bool) -> bool {
        let began = Instant::now();
        while began.elapsed() < Duration::from_secs(5) {
            if f() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        false
    }

    #[tokio::test]
    async fn it_runs_once_and_ends_when_it_is_let_go() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("server");
        let pids = d.path().join("pids");
        std::fs::write(
            &p,
            format!(
                "#!/bin/sh\necho $$ >> '{}'\nexec sleep 30\n",
                pids.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o700)).unwrap();
        let s = Server::new(p, "m".into(), "en".into());
        assert_eq!(s.text(&[1], "").await, None, "not started");
        s.warm();
        s.warm();
        let read = || std::fs::read_to_string(&pids).unwrap_or_default();
        assert!(until(|| read().ends_with('\n')).await);
        assert_eq!(s.text(&[1], "").await, None, "it does not answer yet");
        let pid = |n: usize| read().lines().nth(n).unwrap().parse::<i32>().unwrap();
        let gone = |p: i32| unsafe { libc::kill(p, 0) } != 0;
        assert_eq!(read().lines().count(), 1, "one program");
        // it dies: the next time it is started again
        unsafe { libc::kill(pid(0), libc::SIGKILL) };
        let ended = || {
            let mut l = s.live.lock().unwrap();
            !matches!(l.as_mut().unwrap().child.try_wait(), Ok(None))
        };
        assert!(until(ended).await);
        s.warm();
        assert!(until(|| read().lines().count() == 2).await);
        s.rest();
        assert!(until(|| gone(pid(1))).await);
        // millhouse is killed: nothing of it runs to clean up
        s.warm();
        assert!(until(|| read().lines().count() == 3).await);
        let Live { _stdin, dir, .. } = s.live.lock().unwrap().take().unwrap();
        let dir = dir.keep();
        drop(_stdin);
        assert!(until(|| gone(pid(2)) && !dir.exists()).await);
    }

    #[tokio::test]
    async fn the_sound_goes_over_the_socket() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("s.sock");
        let l = tokio::net::UnixListener::bind(&path).unwrap();
        let serve = tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            let (mut got, mut buf) = (vec![], [0; 4096]);
            while !got.ends_with(b"--\r\n") {
                let n = s.read(&mut buf).await.unwrap();
                got.extend(&buf[..n]);
            }
            let a = b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\n Hi.";
            s.write_all(a).await.unwrap();
            got
        });
        let got = ask(&path, b"SOUND", "names").await;
        assert_eq!(got.as_deref(), Some(" Hi."));
        let sent = String::from_utf8_lossy(&serve.await.unwrap()).into_owned();
        assert!(sent.contains("names") && sent.contains("SOUND"));
        for bad in [
            "HTTP/1.1 500 No\r\nContent-Length: 1\r\n\r\nx",
            "HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nhalf",
            "",
        ] {
            assert_eq!(answer(bad.as_bytes()), None, "{bad}");
        }
    }
}
