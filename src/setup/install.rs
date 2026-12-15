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

/// How osh is installed: `brew install` with the `brew` that is on `PATH` (`brew` found
/// there by the caller), else osh's install script, told not to run `osh setup` itself
/// (`OSH_NO_SETUP=1`): millhouse runs it next, in the same pane.
pub fn osh_install(brew: Option<PathBuf>) -> PaneCommand {
    match brew {
        Some(brew) => PaneCommand {
            program: brew,
            args: vec!["install".into(), OSH_FORMULA.into()],
            env: vec![],
            shown: format!("brew install {OSH_FORMULA}"),
        },
        None => PaneCommand {
            program: PathBuf::from("/bin/sh"),
            args: vec!["-c".into(), OSH_SCRIPT.into()],
            env: vec![("OSH_NO_SETUP".into(), "1".into())],
            shown: OSH_SCRIPT.into(),
        },
    }
}

/// [`osh_install`] for this computer: Homebrew only when `brew` is on `PATH`.
pub fn osh_install_here(places: &Places) -> PaneCommand {
    osh_install(places.path_only().find(Path::new("brew")))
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn brew_on_path_installs_osh_with_brew() {
        let c = osh_install(Some(PathBuf::from("/opt/homebrew/bin/brew")));
        assert_eq!(c.program, PathBuf::from("/opt/homebrew/bin/brew"));
        assert_eq!(c.args(), ["install", "Guilospanck/tap/oh-my-openshell"]);
        assert!(c.env.is_empty());
        assert_eq!(c.shown, "brew install Guilospanck/tap/oh-my-openshell");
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
        assert_eq!(osh_install_here(&off).program, PathBuf::from("/bin/sh"));
        let on = Places {
            path: Some(bin.into_os_string()),
            fallbacks: vec![],
        };
        assert_eq!(osh_install_here(&on).program, brew);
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
