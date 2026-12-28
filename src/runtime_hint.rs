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

/// What this computer has that can run containers: the same OS can start Docker in several
/// ways (Colima, Docker Desktop, OrbStack, a systemd service...), so the hint names only
/// the ones that are there.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Installed {
    pub colima: bool,
    pub docker_desktop: bool,
    pub orbstack: bool,
    pub rancher_desktop: bool,
    pub podman: bool,
    /// Linux: Docker's system service (`docker.service` in a system unit folder).
    pub docker_service: bool,
    /// Linux: rootless Docker (`docker.service` in the user's unit folder).
    pub docker_rootless: bool,
}

impl Installed {
    /// Looks at this computer once (the answer is kept for the process).
    pub fn here() -> &'static Installed {
        static HERE: std::sync::OnceLock<Installed> = std::sync::OnceLock::new();
        HERE.get_or_init(|| {
            let home = std::env::var_os("HOME").map(PathBuf::from);
            Installed::detect(
                std::env::consts::OS,
                home.as_deref(),
                std::env::var_os("PATH").as_deref(),
                &|p| p.exists(),
            )
        })
    }

    /// What `exists` says is there: programs on `path` (and Homebrew's folders), the macOS
    /// apps, and the Linux unit files.
    pub fn detect(
        os: &str,
        home: Option<&std::path::Path>,
        path: Option<&std::ffi::OsStr>,
        exists: &dyn Fn(&std::path::Path) -> bool,
    ) -> Installed {
        let mut dirs: Vec<PathBuf> = path
            .map(|p| std::env::split_paths(p).collect())
            .unwrap_or_default();
        for d in [
            "/opt/homebrew/bin",
            "/usr/local/bin",
            "/home/linuxbrew/.linuxbrew/bin",
        ] {
            dirs.push(PathBuf::from(d));
        }
        let program = |name: &str| dirs.iter().any(|d| exists(&d.join(name)));
        let app = |name: &str| {
            exists(&PathBuf::from("/Applications").join(name))
                || home.is_some_and(|h| exists(&h.join("Applications").join(name)))
        };
        if os == "macos" {
            Installed {
                colima: program("colima"),
                docker_desktop: app("Docker.app"),
                orbstack: app("OrbStack.app") || program("orb"),
                rancher_desktop: app("Rancher Desktop.app"),
                podman: program("podman"),
                ..Installed::default()
            }
        } else {
            let unit = |dir: &str| exists(&PathBuf::from(dir).join("docker.service"));
            Installed {
                podman: program("podman"),
                docker_service: unit("/usr/lib/systemd/system")
                    || unit("/lib/systemd/system")
                    || unit("/etc/systemd/system"),
                docker_rootless: home
                    .is_some_and(|h| exists(&h.join(".config/systemd/user/docker.service"))),
                ..Installed::default()
            }
        }
    }
}

/// The ways to start `rt` (None: either) that this computer has, best first.
fn ways(rt: Option<Runtime>, os: &str, i: &Installed) -> Vec<(&'static str, &'static str)> {
    let docker = rt != Some(Runtime::Podman);
    let podman = rt != Some(Runtime::Docker);
    let mut v = vec![];
    if os == "macos" {
        if docker && i.colima {
            v.push(("colima start", "Colima"));
        }
        if docker && i.docker_desktop {
            v.push(("open -a Docker", "Docker Desktop"));
        }
        if docker && i.orbstack {
            v.push(("open -a OrbStack", "OrbStack"));
        }
        if docker && i.rancher_desktop {
            v.push(("open -a \"Rancher Desktop\"", "Rancher Desktop"));
        }
        if podman && i.podman {
            v.push(("podman machine start", "Podman"));
        }
    } else {
        if docker && i.docker_service {
            v.push(("sudo systemctl enable --now docker", "Docker"));
        }
        if docker && i.docker_rootless {
            v.push(("systemctl --user enable --now docker", "rootless Docker"));
        }
        if podman && i.podman {
            v.push(("systemctl --user enable --now podman.socket", "Podman"));
        }
    }
    v
}

/// How to start `rt` (None: whichever) here, naming only what `i` found; with nothing
/// found, that one must be installed first. The text is made to be shown as lines: a
/// `start it:` line, then a line per way, a command between backticks and what it starts in
/// parentheses; every renderer (terminal app and web page) shows the commands highlighted.
pub fn start_with(rt: Option<Runtime>, os: &str, i: &Installed) -> String {
    let v = ways(rt, os, i);
    if v.is_empty() {
        let what = match rt {
            Some(Runtime::Docker) => "Docker",
            Some(Runtime::Podman) => "Podman",
            None => "Docker or Podman",
        };
        return if os == "macos" {
            format!(
                "no {what} found on this computer: install one (e.g. `brew install colima docker`), then start it"
            )
        } else {
            format!(
                "no {what} service found on this computer: install it with your package manager, then start it"
            )
        };
    }
    let mut out = String::from("start it:");
    for (cmd, label) in v {
        out.push_str(&format!("\n`{cmd}` ({label})"));
    }
    out
}

/// How to start `rt` on this computer.
pub fn start_hint(rt: Runtime, os: &str) -> String {
    start_with(Some(rt), os, Installed::here())
}

/// How to start whichever runtime this computer has, when the error does not say which.
pub fn generic_start(os: &str) -> String {
    start_with(None, os, Installed::here())
}

/// `text` with the start hint after it when it is a runtime-not-running error; else as it was.
/// When Docker is down because `DOCKER_HOST` names a socket that is not there, it says that
/// instead: starting Docker would not help.
pub fn annotate(text: String, os: &str) -> String {
    match runtime_down(&text) {
        Some(Runtime::Docker) if let Some(fix) = stray_docker_host() => format!("{text}\n{fix}"),
        Some(rt) => format!("{text}\n{}", start_hint(rt, os)),
        None => text,
    }
}

/// What is wrong when `DOCKER_HOST` (as this process got it) names a unix socket that is not
/// there: every `docker` command then fails although the system's Docker may be running.
fn stray_docker_host() -> Option<String> {
    let v = std::env::var("DOCKER_HOST").ok();
    docker_host_problem(v.as_deref(), &|p| p.exists())
}

/// [`stray_docker_host`] for a given `DOCKER_HOST` value and file test.
pub fn docker_host_problem(
    value: Option<&str>,
    exists: &dyn Fn(&std::path::Path) -> bool,
) -> Option<String> {
    let value = value?.trim();
    let path = value.strip_prefix("unix://")?;
    if path.is_empty() || exists(std::path::Path::new(path)) {
        return None;
    }
    let system = std::path::Path::new("/var/run/docker.sock");
    let also = if exists(system) {
        " (the system's Docker listens on /var/run/docker.sock)"
    } else {
        ""
    };
    Some(format!(
        "DOCKER_HOST is set to {value}, but nothing is there{also}\n\
         fix it: remove `export DOCKER_HOST=...` from your shell's startup file (or start the \
         Docker it names), open a new terminal, then restart the millhouse server"
    ))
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
    if let Some(fix) = stray_docker_host() {
        return format!("image builds need Docker or Podman; Docker does not answer here\n{fix}");
    }
    format!(
        "image builds need Docker or Podman running on this computer; it is not running\n{}",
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

    fn found(os: &str, have: &[&str]) -> Installed {
        let have: Vec<String> = have.iter().map(|s| s.to_string()).collect();
        Installed::detect(
            os,
            Some(std::path::Path::new("/h")),
            Some(std::ffi::OsStr::new("/bin")),
            &|p| have.iter().any(|h| p == std::path::Path::new(h)),
        )
    }

    #[test]
    fn detect_finds_each_way_to_run_containers() {
        let mac = found(
            "macos",
            &[
                "/opt/homebrew/bin/colima",
                "/h/Applications/Docker.app",
                "/bin/podman",
            ],
        );
        assert!(mac.colima && mac.docker_desktop && mac.podman && !mac.orbstack);
        let linux = found(
            "linux",
            &[
                "/usr/lib/systemd/system/docker.service",
                "/h/.config/systemd/user/docker.service",
            ],
        );
        assert!(linux.docker_service && linux.docker_rootless && !linux.podman);
        assert_eq!(found("linux", &[]), Installed::default());
    }

    #[test]
    fn the_hint_names_only_what_this_computer_has() {
        let colima = found("macos", &["/opt/homebrew/bin/colima"]);
        assert_eq!(
            start_with(Some(Runtime::Docker), "macos", &colima),
            "start it:\n`colima start` (Colima)"
        );
        let desktop = found("macos", &["/Applications/Docker.app"]);
        assert_eq!(
            start_with(Some(Runtime::Docker), "macos", &desktop),
            "start it:\n`open -a Docker` (Docker Desktop)"
        );
        let both = found(
            "macos",
            &["/opt/homebrew/bin/colima", "/Applications/Docker.app"],
        );
        assert_eq!(
            start_with(Some(Runtime::Docker), "macos", &both),
            "start it:\n`colima start` (Colima)\n`open -a Docker` (Docker Desktop)"
        );
        // A Podman error never suggests Docker's ways, and the other way round.
        let all = found(
            "macos",
            &["/opt/homebrew/bin/colima", "/opt/homebrew/bin/podman"],
        );
        assert_eq!(
            start_with(Some(Runtime::Podman), "macos", &all),
            "start it:\n`podman machine start` (Podman)"
        );
        let linux = found(
            "linux",
            &["/usr/lib/systemd/system/docker.service", "/bin/podman"],
        );
        assert_eq!(
            start_with(Some(Runtime::Docker), "linux", &linux),
            "start it:\n`sudo systemctl enable --now docker` (Docker)"
        );
        assert_eq!(
            start_with(None, "linux", &linux),
            "start it:\n`sudo systemctl enable --now docker` (Docker)\n`systemctl --user enable --now podman.socket` (Podman)"
        );
        assert!(
            start_with(Some(Runtime::Docker), "linux", &Installed::default())
                .starts_with("no Docker service found")
        );
        assert!(
            start_with(None, "macos", &Installed::default())
                .starts_with("no Docker or Podman found")
        );
    }

    #[test]
    fn annotate_keeps_osh_text_and_adds_the_hint() {
        let a = annotate(DOCKER_DOWN.into(), "linux");
        assert!(
            a.starts_with(DOCKER_DOWN) && a.len() > DOCKER_DOWN.len(),
            "{a}"
        );
        assert_eq!(annotate("boom".into(), "linux"), "boom");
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
    fn a_docker_host_naming_a_missing_socket_is_named_not_docker_not_running() {
        let lenovo = |p: &std::path::Path| p == std::path::Path::new("/var/run/docker.sock");
        let fix =
            docker_host_problem(Some("unix:///run/user/1000/docker.sock"), &lenovo).expect("named");
        assert!(
            fix.starts_with(
                "DOCKER_HOST is set to unix:///run/user/1000/docker.sock, but nothing is there (the system's Docker listens on /var/run/docker.sock)\n"
            ),
            "{fix}"
        );
        assert!(fix.contains("restart the millhouse server"));
        // a socket that is there, a TCP address, or no value: nothing to say
        assert_eq!(
            docker_host_problem(Some("unix:///var/run/docker.sock"), &lenovo),
            None
        );
        assert_eq!(
            docker_host_problem(Some("tcp://10.0.0.2:2375"), &lenovo),
            None
        );
        assert_eq!(docker_host_problem(None, &lenovo), None);
        // nothing at the system socket either: no pointer to it
        let fix = docker_host_problem(Some("unix:///tmp/x.sock"), &|_| false).unwrap();
        assert!(!fix.contains("/var/run/docker.sock"), "{fix}");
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
            "image builds need Docker or Podman running on this computer; it is not running\n"
        ));
        assert!(image_note("linux").ends_with(&format!("\n{}", generic_start("linux"))));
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
