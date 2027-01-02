//! The installs the guided setup runs in its pane when a program is missing: osh (with
//! Homebrew when it is on `PATH`, else osh's own install script) and Claude Code (its
//! install script). Only the commands are made here; the screen runs them.

use crate::programs::Places;
use std::path::{Path, PathBuf};

/// osh's Homebrew formula.
pub const OSH_FORMULA: &str = "Guilospanck/tap/oh-my-openshell";
/// osh's install script.
pub const OSH_SCRIPT: &str =
    "curl -fsSL https://raw.githubusercontent.com/Guilospanck/oh-my-openshell/main/install.sh | sh";
/// Claude Code's install script.
pub const CLAUDE_SCRIPT: &str = "curl -fsSL https://claude.ai/install.sh | bash";

/// A command for the setup's pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaneCommand {
    pub program: PathBuf,
    pub args: Vec<String>,
    /// Set for the command on top of millhouse's own environment.
    pub env: Vec<(String, String)>,
    /// What the screen says it runs.
    pub shown: String,
}

impl PaneCommand {
    pub fn args(&self) -> Vec<&str> {
        self.args.iter().map(String::as_str).collect()
    }

    pub fn env(&self) -> Vec<(&str, &str)> {
        self.env
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect()
    }
}

/// `sh -c '"$0" update && "$0" <verb> <formula>' <brew>`: Homebrew first refreshes its
/// copy of the taps (a stale one installs an old osh), then installs or upgrades.
fn brew_osh(brew: PathBuf, verb: &str) -> PaneCommand {
    PaneCommand {
        program: PathBuf::from("/bin/sh"),
        args: vec![
            "-c".into(),
            format!("\"$0\" update && \"$0\" {verb} {OSH_FORMULA}"),
            brew.display().to_string(),
        ],
        env: vec![],
        shown: format!("brew update && brew {verb} {OSH_FORMULA}"),
    }
}

/// osh's install script, told not to run `osh setup` itself (`OSH_NO_SETUP=1`): millhouse
/// runs it next, in the same pane.
fn script_osh() -> PaneCommand {
    PaneCommand {
        program: PathBuf::from("/bin/sh"),
        args: vec!["-c".into(), OSH_SCRIPT.into()],
        env: vec![("OSH_NO_SETUP".into(), "1".into())],
        shown: OSH_SCRIPT.into(),
    }
}

/// How osh is installed: `brew update && brew install` with the `brew` that is on `PATH`
/// (`brew` found there by the caller), else osh's install script.
pub fn osh_install(brew: Option<PathBuf>) -> PaneCommand {
    match brew {
        Some(brew) => brew_osh(brew, "install"),
        None => script_osh(),
    }
}

/// [`osh_install`] for this computer: Homebrew only when `brew` is on `PATH`.
pub fn osh_install_here(places: &Places) -> PaneCommand {
    osh_install(places.path_only().find(Path::new("brew")))
}

/// How an osh that is too old is upgraded, and what the owner must know first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OshUpgrade {
    pub command: PaneCommand,
    /// Set when the upgrade will not replace the osh millhouse runs (the script writes
    /// `~/.local/bin/osh`, the old one is elsewhere): what to do about it.
    pub caveat: Option<String>,
}

/// Where osh's install script puts osh.
pub fn script_target(home: Option<&Path>) -> Option<PathBuf> {
    home.filter(|h| !h.as_os_str().is_empty())
        .map(|h| h.join(".local/bin/osh"))
}

/// How the osh at `osh` (as found; `real` is it with symlinks followed) is upgraded:
/// `brew update && brew upgrade` when it lies under Homebrew's `prefix` (and `brew` is
/// there), else osh's install script. The script writes `target`; when that is not the
/// osh in use, the caveat says to remove the old one or change the configured path.
pub fn osh_upgrade(
    brew: Option<(PathBuf, PathBuf)>,
    osh: &Path,
    real: &Path,
    target: Option<&Path>,
) -> OshUpgrade {
    if let Some((brew, prefix)) = brew
        && (osh.starts_with(&prefix) || real.starts_with(&prefix))
    {
        return OshUpgrade {
            command: brew_osh(brew, "upgrade"),
            caveat: None,
        };
    }
    let same = target.is_some_and(|t| {
        t == osh || t == real || std::fs::canonicalize(t).is_ok_and(|c| c == real || c == osh)
    });
    let caveat = (!same).then(|| {
        let writes = target.map_or("~/.local/bin/osh".to_string(), |t| t.display().to_string());
        format!(
            "the install script writes {writes}, but millhouse runs {}: remove that one, or set `program` under `[osh]` in config.toml to {writes}",
            osh.display()
        )
    });
    OshUpgrade {
        command: script_osh(),
        caveat,
    }
}

/// [`osh_upgrade`] for this computer: Homebrew's prefix is the one of the `brew` on
/// `PATH` (read from its real file, as [`Places::from_env`] does), the script's target
/// is under `HOME`.
pub fn osh_upgrade_here(places: &Places, osh: &Path) -> OshUpgrade {
    let brew = places.path_only().find(Path::new("brew")).and_then(|b| {
        let prefix = std::fs::canonicalize(&b)
            .ok()
            .and_then(|r| crate::programs::brew_bin(&r))
            .and_then(|bin| bin.parent().map(Path::to_path_buf))?;
        Some((b, prefix))
    });
    let real = std::fs::canonicalize(osh).unwrap_or_else(|_| osh.to_path_buf());
    let home = std::env::var_os("HOME").map(PathBuf::from);
    osh_upgrade(brew, osh, &real, script_target(home.as_deref()).as_deref())
}

/// How Claude Code is installed: its install script.
pub fn claude_install() -> PaneCommand {
    PaneCommand {
        program: PathBuf::from("/bin/bash"),
        args: vec!["-c".into(), CLAUDE_SCRIPT.into()],
        env: vec![],
        shown: CLAUDE_SCRIPT.into(),
    }
}

/// What voice control needs from a Linux system.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinuxPackage {
    /// `parecord`, which records (PipeWire too).
    Recorder,
    /// `libgomp.so.1`, which whisper.cpp's build needs and a small system lacks.
    Gomp,
}

/// How `want` is installed with the system's own package manager, as root or with `sudo`;
/// `None` when there is no manager known here. `find` looks a program up.
pub fn linux_packages(
    want: &[LinuxPackage],
    root: bool,
    find: impl Fn(&str) -> Option<PathBuf>,
) -> Option<PaneCommand> {
    const MANAGERS: [(&str, &str, [&str; 2]); 5] = [
        ("apt-get", "install -y", ["pulseaudio-utils", "libgomp1"]),
        ("dnf", "install -y", ["pulseaudio-utils", "libgomp"]),
        ("yum", "install -y", ["pulseaudio-utils", "libgomp"]),
        (
            "zypper",
            "--non-interactive install",
            ["pulseaudio-utils", "libgomp1"],
        ),
        (
            "pacman",
            "-S --needed --noconfirm",
            ["libpulse", "gcc-libs"],
        ),
    ];
    let (manager, verb, names) = MANAGERS.iter().find(|m| find(m.0).is_some())?;
    let names: Vec<&str> = want
        .iter()
        .map(|p| match p {
            LinuxPackage::Recorder => names[0],
            LinuxPackage::Gomp => names[1],
        })
        .collect();
    let install = format!("{manager} {verb} {}", names.join(" "));
    // a new machine has no package lists yet, an old one may have lists that are too old
    let script = if *manager == "apt-get" {
        // (and no dialog about services to restart)
        format!(
            "export DEBIAN_FRONTEND=noninteractive NEEDRESTART_MODE=a; {install} || {{ apt-get update && {install}; }}"
        )
    } else {
        install.clone()
    };
    Some(if root {
        PaneCommand {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), script],
            env: vec![],
            shown: install,
        }
    } else {
        PaneCommand {
            program: "sudo".into(),
            args: vec!["/bin/sh".into(), "-c".into(), script],
            env: vec![],
            shown: format!("sudo {install}"),
        }
    })
}

/// How the guided setup sets voice control up: this millhouse's own `voice setup`.
pub fn voice_setup() -> PaneCommand {
    PaneCommand {
        program: std::env::current_exe().unwrap_or_else(|_| "millhouse".into()),
        args: vec!["voice".into(), "setup".into(), "--yes".into()],
        env: vec![],
        shown: "millhouse voice setup".into(),
    }
}

/// Runs an install for the plain `millhouse setup`, with the terminal: its output goes
/// straight to the owner's screen and nothing of it is kept.
pub trait Installer {
    /// The install's exit code (`None`: ended by a signal).
    fn run(&self, cmd: &PaneCommand) -> std::io::Result<Option<i32>>;
}

/// The real program, with stdin, stdout and stderr inherited.
pub struct RealInstaller;

impl Installer for RealInstaller {
    fn run(&self, cmd: &PaneCommand) -> std::io::Result<Option<i32>> {
        let status = std::process::Command::new(&cmd.program)
            .args(&cmd.args)
            .envs(cmd.env.iter().map(|(k, v)| (k, v)))
            .status()?;
        Ok(status.code())
    }
}

/// For setups that must never install (the guided setup installs in its pane).
pub struct NoInstaller;

impl Installer for NoInstaller {
    fn run(&self, cmd: &PaneCommand) -> std::io::Result<Option<i32>> {
        Err(std::io::Error::other(format!(
            "this setup does not run installs ({})",
            cmd.shown
        )))
    }
}

/// Tests: records what it was asked to run; each run calls `then` (to put a stand-in
/// program in place, say) and answers `code`.
#[doc(hidden)]
pub struct FakeInstaller {
    pub code: Option<i32>,
    pub then: Box<dyn Fn(&PaneCommand)>,
    pub ran: std::cell::RefCell<Vec<PaneCommand>>,
}

#[doc(hidden)]
impl FakeInstaller {
    pub fn new(code: Option<i32>, then: impl Fn(&PaneCommand) + 'static) -> Self {
        FakeInstaller {
            code,
            then: Box::new(then),
            ran: std::cell::RefCell::new(Vec::new()),
        }
    }
    pub fn shown(&self) -> Vec<String> {
        self.ran.borrow().iter().map(|c| c.shown.clone()).collect()
    }
}

impl Installer for FakeInstaller {
    fn run(&self, cmd: &PaneCommand) -> std::io::Result<Option<i32>> {
        self.ran.borrow_mut().push(cmd.clone());
        (self.then)(cmd);
        Ok(self.code)
    }
}

impl<T: Installer + ?Sized> Installer for std::rc::Rc<T> {
    fn run(&self, cmd: &PaneCommand) -> std::io::Result<Option<i32>> {
        (**self).run(cmd)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn linux_packages_come_from_the_systems_own_manager() {
        use LinuxPackage::{Gomp, Recorder};
        let only = |m: &'static str| move |p: &str| (p == m).then(|| PathBuf::from(p));
        for (manager, want, shown) in [
            (
                "apt-get",
                &[Recorder, Gomp][..],
                "sudo apt-get install -y pulseaudio-utils libgomp1",
            ),
            ("dnf", &[Recorder], "sudo dnf install -y pulseaudio-utils"),
            (
                "pacman",
                &[Recorder],
                "sudo pacman -S --needed --noconfirm libpulse",
            ),
            (
                "zypper",
                &[Gomp],
                "sudo zypper --non-interactive install libgomp1",
            ),
        ] {
            let c = linux_packages(want, false, only(manager)).unwrap();
            assert_eq!(c.shown, shown);
            assert_eq!(c.program, PathBuf::from("sudo"));
        }
        let c = linux_packages(&[Recorder], true, only("apt-get")).unwrap();
        assert_eq!(c.program, PathBuf::from("/bin/sh"));
        assert!(c.args[1].contains("apt-get update"), "{c:?}");
        assert!(!c.shown.contains("sudo"));
        assert_eq!(linux_packages(&[Recorder], true, |_| None), None);
    }

    #[test]
    fn brew_on_path_installs_osh_with_brew() {
        let c = osh_install(Some(PathBuf::from("/opt/homebrew/bin/brew")));
        assert_eq!(c.program, PathBuf::from("/bin/sh"));
        assert_eq!(
            c.args(),
            [
                "-c",
                "\"$0\" update && \"$0\" install Guilospanck/tap/oh-my-openshell",
                "/opt/homebrew/bin/brew"
            ]
        );
        assert!(c.env.is_empty());
        assert_eq!(
            c.shown,
            "brew update && brew install Guilospanck/tap/oh-my-openshell"
        );
    }

    #[test]
    fn without_brew_osh_comes_from_its_script_without_its_own_setup() {
        let c = osh_install(None);
        assert_eq!(c.program, PathBuf::from("/bin/sh"));
        assert_eq!(
            c.args(),
            [
                "-c",
                "curl -fsSL https://raw.githubusercontent.com/Guilospanck/oh-my-openshell/main/install.sh | sh"
            ]
        );
        assert_eq!(c.env(), [("OSH_NO_SETUP", "1")]);
    }

    #[test]
    fn brew_counts_only_on_path() {
        let d = tempfile::tempdir().unwrap();
        let bin = d.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let brew = bin.join("brew");
        std::fs::write(&brew, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&brew, std::fs::Permissions::from_mode(0o755)).unwrap();
        let empty = d.path().join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        // in a fallback folder only: not used
        let off = Places {
            path: Some(empty.into_os_string()),
            fallbacks: vec![bin.clone()],
        };
        assert_eq!(osh_install_here(&off).shown, OSH_SCRIPT);
        let on = Places {
            path: Some(bin.into_os_string()),
            fallbacks: vec![],
        };
        assert_eq!(osh_install_here(&on).args()[2], brew.display().to_string());
    }

    fn brew_at(prefix: &str) -> Option<(PathBuf, PathBuf)> {
        Some((
            PathBuf::from(prefix).join("bin/brew"),
            PathBuf::from(prefix),
        ))
    }

    #[test]
    fn an_osh_under_homebrews_prefix_is_upgraded_with_brew() {
        let u = osh_upgrade(
            brew_at("/opt/homebrew"),
            Path::new("/opt/homebrew/bin/osh"),
            Path::new("/opt/homebrew/Cellar/oh-my-openshell/0.6.0/bin/osh"),
            Some(Path::new("/home/a/.local/bin/osh")),
        );
        assert_eq!(
            u.command.shown,
            "brew update && brew upgrade Guilospanck/tap/oh-my-openshell"
        );
        assert_eq!(
            u.command.args()[1],
            "\"$0\" update && \"$0\" upgrade Guilospanck/tap/oh-my-openshell"
        );
        assert_eq!(u.command.args()[2], "/opt/homebrew/bin/brew");
        assert_eq!(u.caveat, None);
        // a link into the Cellar counts through its real file only
        let u = osh_upgrade(
            brew_at("/opt/homebrew"),
            Path::new("/usr/local/bin/osh"),
            Path::new("/opt/homebrew/Cellar/oh-my-openshell/0.6.0/bin/osh"),
            None,
        );
        assert!(u.command.shown.starts_with("brew update"));
    }

    #[test]
    fn an_osh_elsewhere_is_upgraded_with_the_script() {
        let target = PathBuf::from("/home/a/.local/bin/osh");
        let u = osh_upgrade(
            brew_at("/opt/homebrew"),
            target.as_path(),
            target.as_path(),
            Some(&target),
        );
        assert_eq!(u.command.shown, OSH_SCRIPT);
        assert_eq!(u.command.env(), [("OSH_NO_SETUP", "1")]);
        assert_eq!(u.caveat, None);
        // no brew at all
        let u = osh_upgrade(None, &target, &target, Some(&target));
        assert_eq!(u.command.shown, OSH_SCRIPT);
    }

    #[test]
    fn a_script_that_writes_elsewhere_says_which_path_is_used() {
        let old = PathBuf::from("/home/a/.cargo/bin/osh");
        let u = osh_upgrade(
            brew_at("/opt/homebrew"),
            &old,
            &old,
            Some(Path::new("/home/a/.local/bin/osh")),
        );
        assert_eq!(u.command.shown, OSH_SCRIPT);
        let c = u.caveat.unwrap();
        assert!(c.contains("/home/a/.local/bin/osh"), "{c}");
        assert!(c.contains("/home/a/.cargo/bin/osh"), "{c}");
        assert!(c.contains("remove"), "{c}");
        assert!(c.contains("config.toml"), "{c}");
    }

    #[test]
    fn the_install_script_target_is_under_home() {
        assert_eq!(
            script_target(Some(Path::new("/home/a"))),
            Some(PathBuf::from("/home/a/.local/bin/osh"))
        );
        assert_eq!(script_target(None), None);
    }

    #[test]
    fn claude_code_comes_from_its_script() {
        let c = claude_install();
        assert_eq!(c.program, PathBuf::from("/bin/bash"));
        assert_eq!(
            c.args(),
            ["-c", "curl -fsSL https://claude.ai/install.sh | bash"]
        );
        assert!(c.env.is_empty());
    }
}

#[cfg(test)]
mod installer_tests {
    use super::*;

    #[test]
    fn the_real_installer_passes_env_and_gives_the_exit_code() {
        let d = tempfile::tempdir().unwrap();
        let out = d.path().join("seen");
        let cmd = PaneCommand {
            program: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                format!("echo \"$OSH_NO_SETUP\" > '{}'; exit 4", out.display()),
            ],
            env: vec![("OSH_NO_SETUP".into(), "1".into())],
            shown: "stand-in".into(),
        };
        assert_eq!(RealInstaller.run(&cmd).unwrap(), Some(4));
        assert_eq!(std::fs::read_to_string(&out).unwrap().trim(), "1");
        assert!(NoInstaller.run(&cmd).is_err());
    }
}
