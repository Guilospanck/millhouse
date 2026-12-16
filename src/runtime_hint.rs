//! The container runtime (Docker or Podman) on this computer: what its errors look like, how
//! to start it, and whether it answers now.
//!
//! A computer whose osh uses only a VM gateway runs sandboxes without Docker, but osh builds
//! images with the host's Docker or Podman. When neither runs, osh's error says so in its own
//! words; millhouse leaves those words as they are and adds how to start the runtime. All of
//! this is advice: nothing here fails anything.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Which runtime an error is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Runtime {
    Docker,
    Podman,
}

/// Whether `text` (an osh error) says the container runtime is not running or not there, and
/// which one.
pub fn runtime_down(text: &str) -> Option<Runtime> {
    let t = text.to_lowercase();
    let podman = t.contains("podman");
    let docker = t.contains("docker");
    let podman_down = t.contains("cannot connect to podman")
        || t.contains("unable to connect to podman")
        || t.contains("podman: command not found")
        || t.contains("podman: not found")
        || (t.contains("podman.sock")
            && (t.contains("no such file") || t.contains("connection refused")))
        || (t.contains("podman machine")
            && (t.contains("not running") || t.contains("is not started")));
    if podman_down && (podman || !docker) {
        return Some(Runtime::Podman);
    }
    let docker_down = t.contains("cannot connect to the docker daemon")
        || t.contains("is the docker daemon running")
        || t.contains("docker: command not found")
        || t.contains("docker: not found")
        || (t.contains("docker.sock")
            && (t.contains("no such file") || t.contains("connection refused")));
    docker_down.then_some(Runtime::Docker)
}

/// How to start `rt` on `os` (`std::env::consts::OS`: `linux`, `macos`, ...).
pub fn start_hint(rt: Runtime, os: &str) -> String {
    match (rt, os) {
        (Runtime::Docker, "macos") => "start Docker Desktop or Colima (colima start)".to_string(),
        (Runtime::Podman, "macos") => "start the Podman machine (podman machine start)".to_string(),
        (Runtime::Docker, _) => "start Docker: sudo systemctl enable --now docker".to_string(),
        (Runtime::Podman, _) => {
            "start Podman: systemctl --user enable --now podman.socket".to_string()
        }
    }
}

/// How to start whichever runtime the computer has, when the error does not say which.
pub fn generic_start(os: &str) -> String {
    if os == "macos" {
        "start Docker Desktop, Colima (colima start) or the Podman machine (podman machine start)"
            .to_string()
    } else {
        "sudo systemctl enable --now docker, or for Podman systemctl --user enable --now podman.socket"
            .to_string()
    }
}

/// `text` with the start hint after it when it is a runtime-not-running error; else as it was.
pub fn annotate(text: String, os: &str) -> String {
    match runtime_down(&text) {
        Some(rt) => format!("{text} ({})", start_hint(rt, os)),
        None => text,
    }
}

/// What the runtime does now, from `osh doctor`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeState {
    /// Answers; `docker` or `podman`.
    Running(String),
    /// Installed or not, but nothing answers.
    NotRunning,
    /// `osh doctor` did not say (it could not run, or printed no runtime line).
    Unknown,
}

/// The runtime line of `osh doctor`'s output: `ok  container runtime (docker)` when one
/// answers, `optional  container runtime  (...)` (or `MISSING`) when none does.
pub fn parse_doctor(stdout: &str) -> RuntimeState {
    for l in stdout.lines() {
        let l = l.trim();
        let Some(rest) = l
            .split_once("container runtime")
            .map(|(a, b)| (a.trim(), b.trim()))
        else {
            continue;
        };
        return match rest.0 {
            "ok" => {
                let name = rest
                    .1
                    .trim_start_matches('(')
                    .split(')')
                    .next()
                    .unwrap_or("");
                if name.is_empty() {
                    RuntimeState::Unknown
                } else {
                    RuntimeState::Running(name.to_string())
                }
            }
            "optional" | "MISSING" | "BROKEN" => RuntimeState::NotRunning,
            _ => RuntimeState::Unknown,
        };
    }
    RuntimeState::Unknown
}

/// The line `millhouse info` shows for the runtime.
pub fn info_line(s: &RuntimeState) -> String {
    match s {
        RuntimeState::Running(name) => format!("{name}, running"),
        RuntimeState::NotRunning => {
            "not running (image builds need it; VM sandboxes do not)".to_string()
        }
        RuntimeState::Unknown => "unknown".to_string(),
    }
}

/// The advice the toolchains box shows when a toolchain needs an image and no runtime answers.
pub fn image_note(os: &str) -> String {
    format!(
        "image builds need Docker or Podman running on this computer; it is not (start it: {})",
        generic_start(os)
    )
}

/// How long an answer of `osh doctor` is reused.
pub const TTL: Duration = Duration::from_secs(60);
const DOCTOR_LIMIT: Duration = Duration::from_secs(20);

enum Source {
    Osh(PathBuf),
    Fixed(RuntimeState),
}

struct ProbeInner {
    source: Source,
    cache: Mutex<Option<(Instant, RuntimeState)>>,
}

/// Asks `osh doctor` whether a runtime answers, at most once a [`TTL`]. Shared by clones.
#[derive(Clone)]
pub struct RuntimeProbe(Arc<ProbeInner>);

impl RuntimeProbe {
    /// Reads `program doctor`.
    pub fn osh(program: PathBuf) -> RuntimeProbe {
        RuntimeProbe(Arc::new(ProbeInner {
            source: Source::Osh(program),
            cache: Mutex::new(None),
        }))
    }

    /// Always `state` (tests).
    pub fn fixed(state: RuntimeState) -> RuntimeProbe {
        RuntimeProbe(Arc::new(ProbeInner {
            source: Source::Fixed(state),
            cache: Mutex::new(None),
        }))
    }

    /// The state now, from the cache when it is younger than [`TTL`].
    pub async fn state(&self) -> RuntimeState {
        let program = match &self.0.source {
            Source::Fixed(s) => return s.clone(),
            Source::Osh(p) => p,
        };
        if let Some((at, s)) = self
            .0
            .cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            && at.elapsed() < TTL
        {
            return s.clone();
        }
        let s = run_doctor(program).await;
        *self.0.cache.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), s.clone()));
        s
    }
}

async fn run_doctor(program: &PathBuf) -> RuntimeState {
    let out = tokio::time::timeout(
        DOCTOR_LIMIT,
        tokio::process::Command::new(program)
            .arg("doctor")
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await;
    match out {
        Ok(Ok(o)) => parse_doctor(&String::from_utf8_lossy(&o.stdout)),
        _ => RuntimeState::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOCKER_DOWN: &str = "Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?";

    #[test]
    fn docker_and_podman_texts_are_told_apart() {
        assert_eq!(runtime_down(DOCKER_DOWN), Some(Runtime::Docker));
        assert_eq!(
            runtime_down("sh: docker: command not found"),
            Some(Runtime::Docker)
        );
        assert_eq!(
            runtime_down("dial unix /var/run/docker.sock: connect: no such file or directory"),
            Some(Runtime::Docker)
        );
        assert_eq!(
            runtime_down(
                "Cannot connect to Podman. Please verify your connection to the Linux system"
            ),
            Some(Runtime::Podman)
        );
        assert_eq!(
            runtime_down("sh: podman: command not found"),
            Some(Runtime::Podman)
        );
        assert_eq!(
            runtime_down(
                "unable to connect to Podman socket: failed to connect: dial unix /run/user/1000/podman/podman.sock: connect: no such file or directory"
            ),
            Some(Runtime::Podman)
        );
        assert_eq!(
            runtime_down("image build failed: step 3 exited with 1"),
            None
        );
        assert_eq!(
            runtime_down("docker build: permission denied on docker.sock"),
            None
        );
    }

    #[test]
    fn the_hint_depends_on_the_runtime_and_the_system() {
        assert_eq!(
            annotate(DOCKER_DOWN.into(), "linux"),
            format!("{DOCKER_DOWN} (start Docker: sudo systemctl enable --now docker)")
        );
        assert!(
            annotate("Cannot connect to Podman".into(), "linux")
                .ends_with("(start Podman: systemctl --user enable --now podman.socket)")
        );
        assert!(
            annotate(DOCKER_DOWN.into(), "macos")
                .ends_with("(start Docker Desktop or Colima (colima start))")
        );
        assert!(
            annotate("Cannot connect to Podman".into(), "macos")
                .ends_with("(start the Podman machine (podman machine start))")
        );
        assert_eq!(annotate("boom".into(), "linux"), "boom");
        assert!(generic_start("macos").contains("Colima (colima start)"));
        assert!(generic_start("macos").contains("podman machine start"));
    }

    #[test]
    fn doctor_output_says_whether_a_runtime_answers() {
        assert_eq!(
            parse_doctor("ok       openshell\nok       container runtime (docker)\nok       ssh\n"),
            RuntimeState::Running("docker".into())
        );
        assert_eq!(
            parse_doctor(
                "ok       openshell\noptional container runtime  (image builds and the Docker or Podman gateway; installed but not answering; start it)\n"
            ),
            RuntimeState::NotRunning
        );
        assert_eq!(parse_doctor("ok openshell\n"), RuntimeState::Unknown);
        assert_eq!(parse_doctor(""), RuntimeState::Unknown);
    }

    #[test]
    fn the_info_line_and_the_toolchains_note() {
        assert_eq!(
            info_line(&RuntimeState::Running("docker".into())),
            "docker, running"
        );
        assert_eq!(
            info_line(&RuntimeState::NotRunning),
            "not running (image builds need it; VM sandboxes do not)"
        );
        assert!(image_note("linux").starts_with(
            "image builds need Docker or Podman running on this computer; it is not (start it: sudo systemctl"
        ));
    }

    #[tokio::test]
    async fn osh_doctor_runs_once_a_minute_not_on_every_ask() {
        let d = tempfile::tempdir().unwrap();
        let osh = d.path().join("osh");
        let count = d.path().join("count");
        std::fs::write(
            &osh,
            format!(
                "#!/bin/sh\necho x >> '{}'\necho 'optional container runtime  (note)'\n",
                count.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&osh, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        let p = RuntimeProbe::osh(osh);
        for _ in 0..3 {
            assert_eq!(p.state().await, RuntimeState::NotRunning);
        }
        assert_eq!(std::fs::read_to_string(count).unwrap().lines().count(), 1);
        let gone = RuntimeProbe::osh(d.path().join("nope"));
        assert_eq!(gone.state().await, RuntimeState::Unknown);
    }
}
