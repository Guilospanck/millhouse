//! Where millhouse finds the programs it runs (`osh`, `claude`, `brew`): a configured path
//! as it is, else `PATH`, else the folders the installers put them in when that folder is
//! not on `PATH` yet (a fresh `~/.local/bin` is on `PATH` only in a new login shell).

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// The folders a program is looked for in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Places {
    /// `PATH`; `None` is no `PATH` at all.
    pub path: Option<OsString>,
    /// Looked in after `PATH`, in order.
    pub fallbacks: Vec<PathBuf>,
}

impl Places {
    /// This process's `PATH` and `HOME`.
    pub fn real() -> Places {
        Places::from_env(std::env::var_os("PATH"), std::env::var_os("HOME"))
    }

    /// `path`, then `<home>/.local/bin` (osh's and Claude Code's installers put their
    /// program there), then Homebrew's `bin` when `brew` is on `path` (the `brew` on `path`
    /// may be a link from elsewhere; see [`brew_bin`]).
    pub fn from_env(path: Option<OsString>, home: Option<OsString>) -> Places {
        let mut places = Places {
            path,
            fallbacks: Vec::new(),
        };
        if let Some(h) = home.filter(|h| !h.is_empty()) {
            places.fallbacks.push(PathBuf::from(h).join(".local/bin"));
        }
        if let Some(dir) = places
            .on_path(Path::new("brew"))
            .and_then(|b| std::fs::canonicalize(b).ok())
            .and_then(|b| brew_bin(&b))
        {
            places.fallbacks.push(dir);
        }
        places
    }

    /// `PATH` alone, no fallbacks.
    pub fn path_only(&self) -> Places {
        Places {
            path: self.path.clone(),
            fallbacks: Vec::new(),
        }
    }

    /// The file `program` names. One with a folder part (a configured path) is only that
    /// file; a bare name is looked up on `PATH`, then in the fallbacks.
    pub fn find(&self, program: &Path) -> Option<PathBuf> {
        if has_folder(program) {
            return program.is_file().then(|| program.to_path_buf());
        }
        self.on_path(program).or_else(|| {
            self.fallbacks
                .iter()
                .map(|d| d.join(program))
                .find(|p| p.is_file())
        })
    }

    /// What to run for `program`: itself when it has a folder part or is on `PATH` (the
    /// system finds it the same way), the fallback file it is in otherwise, and itself
    /// when it is nowhere (running it then says it is not found).
    pub fn locate(&self, program: &Path) -> PathBuf {
        if has_folder(program) || self.on_path(program).is_some() {
            return program.to_path_buf();
        }
        self.find(program).unwrap_or_else(|| program.to_path_buf())
    }

    fn on_path(&self, program: &Path) -> Option<PathBuf> {
        std::env::split_paths(self.path.as_deref()?)
            .filter(|d| !d.as_os_str().is_empty())
            .map(|d| d.join(program))
            .find(|p| p.is_file())
    }
}

/// The `bin` folder Homebrew links what it installs into, from the real `brew` file:
/// `<prefix>/bin/brew` (Apple silicon: `/opt/homebrew/bin/brew`) gives `<prefix>/bin`;
/// `<prefix>/Homebrew/bin/brew` (Intel macOS: `/usr/local/Homebrew`, Linux:
/// `/home/linuxbrew/.linuxbrew/Homebrew`) gives `<prefix>/bin` too.
pub fn brew_bin(real_brew: &Path) -> Option<PathBuf> {
    let repo = real_brew.parent()?.parent()?;
    let prefix = if repo.file_name().is_some_and(|n| n == "Homebrew") {
        repo.parent()?
    } else {
        repo
    };
    Some(prefix.join("bin"))
}

fn has_folder(program: &Path) -> bool {
    program.is_absolute() || program.components().count() > 1
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn program(dir: &Path, name: &str) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let p = dir.join(name);
        std::fs::write(&p, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    fn places(path: &[&Path], fallbacks: &[&Path]) -> Places {
        Places {
            path: Some(std::env::join_paths(path).unwrap()),
            fallbacks: fallbacks.iter().map(|p| p.to_path_buf()).collect(),
        }
    }

    #[test]
    fn path_comes_first() {
        let d = tempfile::tempdir().unwrap();
        let (a, b) = (d.path().join("a"), d.path().join("b"));
        let on_path = program(&a, "osh");
        program(&b, "osh");
        let p = places(&[&a], &[&b]);
        assert_eq!(p.find(Path::new("osh")), Some(on_path));
        // on PATH, the bare name is what runs
        assert_eq!(p.locate(Path::new("osh")), PathBuf::from("osh"));
    }

    #[test]
    fn local_bin_is_the_fallback_when_path_has_none() {
        let d = tempfile::tempdir().unwrap();
        let empty = d.path().join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        let local = d.path().join(".local/bin");
        let osh = program(&local, "osh");
        let p = Places {
            path: Some(empty.clone().into_os_string()),
            ..Places::from_env(None, Some(d.path().as_os_str().to_owned()))
        };
        assert_eq!(p.fallbacks[0], local);
        assert_eq!(p.find(Path::new("osh")), Some(osh.clone()));
        assert_eq!(p.locate(Path::new("osh")), osh);
        // nowhere: the bare name stays
        assert_eq!(p.find(Path::new("claude")), None);
        assert_eq!(p.locate(Path::new("claude")), PathBuf::from("claude"));
    }

    #[test]
    fn a_configured_path_wins() {
        let d = tempfile::tempdir().unwrap();
        let mine = program(&d.path().join("mine"), "osh");
        let other = d.path().join("other");
        program(&other, "osh");
        let p = places(&[&other], &[&other]);
        assert_eq!(p.find(&mine), Some(mine.clone()));
        assert_eq!(p.locate(&mine), mine);
        // a configured path that is not there is not looked for elsewhere
        let gone = d.path().join("gone/osh");
        assert_eq!(p.find(&gone), None);
        assert_eq!(p.locate(&gone), gone);
    }

    #[test]
    fn from_env_lists_local_bin_then_the_real_folder_of_brew() {
        let d = tempfile::tempdir().unwrap();
        let p = Places::from_env(Some("/x".into()), Some("/home/me".into()));
        assert_eq!(p.fallbacks, [PathBuf::from("/home/me/.local/bin")]);
        assert!(Places::from_env(None, Some("".into())).fallbacks.is_empty());
        assert_eq!(p.path_only().fallbacks, Vec::<PathBuf>::new());
        // `brew` on PATH is a link into Homebrew's own bin folder, which is not on PATH
        let real = program(&d.path().join("homebrew/bin"), "brew");
        let links = d.path().join("links");
        std::fs::create_dir_all(&links).unwrap();
        std::os::unix::fs::symlink(&real, links.join("brew")).unwrap();
        let p = Places::from_env(Some(links.into_os_string()), None);
        assert_eq!(
            p.fallbacks,
            [real.parent().unwrap().canonicalize().unwrap()]
        );
    }

    #[test]
    fn brew_bin_is_the_prefix_bin_on_every_layout() {
        let b = |p: &str| brew_bin(Path::new(p)).unwrap();
        assert_eq!(
            b("/opt/homebrew/bin/brew"),
            PathBuf::from("/opt/homebrew/bin")
        );
        assert_eq!(
            b("/usr/local/Homebrew/bin/brew"),
            PathBuf::from("/usr/local/bin")
        );
        assert_eq!(
            b("/home/linuxbrew/.linuxbrew/Homebrew/bin/brew"),
            PathBuf::from("/home/linuxbrew/.linuxbrew/bin")
        );
    }

    #[test]
    fn no_path_and_no_fallbacks_find_nothing() {
        let p = Places::default();
        assert_eq!(p.find(Path::new("sh")), None);
    }
}
