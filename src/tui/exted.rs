//! Editing a project's playbook in the owner's editor: which editor, how its command line
//! splits, and the private temp copy it works on. The terminal suspend lives in `run.rs`.

use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::ExitStatus;

/// Split like a POSIX shell, without running one: whitespace separates, `'…'` is literal,
/// `"…"` takes `\"` and `\\`, a backslash escapes the next character. `None` on an unclosed
/// quote or a trailing backslash.
pub fn split_words(s: &str) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut started = false;
    let mut it = s.chars();
    while let Some(c) = it.next() {
        match c {
            c if c.is_whitespace() => {
                if started {
                    out.push(std::mem::take(&mut cur));
                    started = false;
                }
            }
            '\'' => {
                started = true;
                loop {
                    match it.next()? {
                        '\'' => break,
                        c => cur.push(c),
                    }
                }
            }
            '"' => {
                started = true;
                loop {
                    match it.next()? {
                        '"' => break,
                        '\\' => match it.next()? {
                            c @ ('"' | '\\') => cur.push(c),
                            c => {
                                cur.push('\\');
                                cur.push(c);
                            }
                        },
                        c => cur.push(c),
                    }
                }
            }
            '\\' => {
                started = true;
                cur.push(it.next()?);
            }
            c => {
                started = true;
                cur.push(c);
            }
        }
    }
    if started {
        out.push(cur);
    }
    Some(out)
}

/// The editor command: `$VISUAL`, else `$EDITOR`, else the first of `nvim`, `vim`, `nano`,
/// `vi` on `PATH`. A variable that is empty, does not split, or names a program that is not
/// on `PATH` is skipped.
pub fn editor_argv(
    var: impl Fn(&str) -> Option<String>,
    on_path: impl Fn(&str) -> bool,
) -> Option<Vec<String>> {
    for name in ["VISUAL", "EDITOR"] {
        let Some(words) = var(name).and_then(|v| split_words(&v)) else {
            continue;
        };
        if words.first().is_some_and(|p| on_path(p)) {
            return Some(words);
        }
    }
    ["nvim", "vim", "nano", "vi"]
        .into_iter()
        .find(|p| on_path(p))
        .map(|p| vec![p.to_string()])
}

/// Whether `program` is a path to an executable file, or a name found in a `PATH` folder.
pub fn program_on_path(program: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let ok = |p: &Path| {
        p.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    if program.contains('/') {
        return ok(Path::new(program));
    }
    std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|d| ok(&d.join(program))))
}

/// What the editor run came to.
#[derive(Debug, PartialEq)]
pub enum EditOutcome {
    /// The text is as it was: nothing to save.
    Unchanged,
    /// The editor did not finish well (non-zero exit, or the file could not be read back).
    Failed(String),
    /// The edited text.
    Changed(String),
}

/// Put `text` in `<tmp dir 0700>/<project>.toml` (0600), call `run(path)`, read the file
/// back. The dir is removed in every case.
pub fn edit_copy(
    project: &str,
    text: &str,
    run: impl FnOnce(&Path) -> std::io::Result<ExitStatus>,
) -> std::io::Result<EditOutcome> {
    use std::os::unix::fs::OpenOptionsExt;
    let dir = tempfile::Builder::new()
        .prefix("millhouse-playbook-")
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()?;
    let path = dir.path().join(format!("{project}.toml"));
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    f.write_all(text.as_bytes())?;
    drop(f);
    let status = run(&path)?;
    if !status.success() {
        return Ok(EditOutcome::Failed(format!(
            "the editor exited with {status}"
        )));
    }
    Ok(match std::fs::read_to_string(&path) {
        Ok(t) if t == text => EditOutcome::Unchanged,
        Ok(t) => EditOutcome::Changed(t),
        Err(e) => EditOutcome::Failed(format!("the edited file cannot be read: {e}")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::ExitStatusExt;

    fn w(s: &str) -> Option<Vec<String>> {
        split_words(s)
    }
    fn v(a: &[&str]) -> Option<Vec<String>> {
        Some(a.iter().map(|s| s.to_string()).collect())
    }

    #[test]
    fn split_words_like_a_shell() {
        assert_eq!(w("code --wait"), v(&["code", "--wait"]));
        assert_eq!(w("\"my editor\" -f"), v(&["my editor", "-f"]));
        assert_eq!(w("a\\ b"), v(&["a b"]));
        assert_eq!(w("'x"), None);
        assert_eq!(w("'a b' \"c\\\"d\\\\\""), v(&["a b", "c\"d\\"]));
        assert_eq!(w("x ''"), v(&["x", ""]));
        assert_eq!(w("  "), v(&[]));
        assert_eq!(w("x\\"), None);
    }

    #[test]
    fn editor_choice_follows_visual_editor_then_the_list() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                pairs
                    .iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| v.to_string())
            }
        };
        let all = |_: &str| true;
        assert_eq!(
            editor_argv(env(&[("VISUAL", "code --wait")]), all),
            v(&["code", "--wait"])
        );
        let only = |p: &str| p == "vim" || p == "nano";
        assert_eq!(
            editor_argv(env(&[("VISUAL", "nothere"), ("EDITOR", "vim")]), only),
            v(&["vim"])
        );
        assert_eq!(editor_argv(env(&[]), |p: &str| p == "nano"), v(&["nano"]));
        assert_eq!(editor_argv(env(&[]), |_: &str| false), None);
    }

    fn status(code: i32) -> ExitStatus {
        ExitStatus::from_raw(code << 8)
    }

    #[test]
    fn the_runner_sees_a_private_copy() {
        let mut seen = None;
        let out = edit_copy("x", "hello", |p| {
            let fm = p.metadata().unwrap().permissions().mode() & 0o777;
            let dm = p.parent().unwrap().metadata().unwrap().permissions().mode() & 0o777;
            seen = Some((
                p.file_name().unwrap().to_string_lossy().into_owned(),
                fm,
                dm,
                std::fs::read_to_string(p).unwrap(),
            ));
            Ok(status(0))
        })
        .unwrap();
        assert_eq!(out, EditOutcome::Unchanged);
        assert_eq!(seen, Some(("x.toml".into(), 0o600, 0o700, "hello".into())));
    }

    #[test]
    fn edit_outcome_unchanged_or_failed_saves_nothing() {
        let mut dir = None;
        let out = edit_copy("x", "t", |p| {
            dir = p.parent().map(Path::to_path_buf);
            Ok(status(0))
        })
        .unwrap();
        assert_eq!(out, EditOutcome::Unchanged);
        assert!(!dir.unwrap().exists());

        let mut dir = None;
        let out = edit_copy("x", "t", |p| {
            dir = p.parent().map(Path::to_path_buf);
            std::fs::write(p, "changed")?;
            Ok(status(1))
        })
        .unwrap();
        assert!(matches!(out, EditOutcome::Failed(_)), "{out:?}");
        assert!(!dir.unwrap().exists());

        let mut dir = None;
        let out = edit_copy("x", "t", |p| {
            dir = p.parent().map(Path::to_path_buf);
            let mut s = std::fs::read_to_string(p)?;
            s.push_str("#x");
            std::fs::write(p, s)?;
            Ok(status(0))
        })
        .unwrap();
        assert_eq!(out, EditOutcome::Changed("t#x".into()));
        assert!(!dir.unwrap().exists());
    }

    #[test]
    fn a_runner_that_cannot_start_still_removes_the_dir() {
        let mut dir = None;
        let r = edit_copy("x", "t", |p| {
            dir = p.parent().map(Path::to_path_buf);
            Err(std::io::Error::other("no such editor"))
        });
        assert!(r.is_err());
        assert!(!dir.unwrap().exists());
    }
}
