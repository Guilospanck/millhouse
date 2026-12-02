//! The GitHub CLI (`gh`) call used to create and check project repositories.
//!
//! `gh` is spawned with one argv entry per value; nothing is passed through a shell.
//! millhouse never reads or sets a GitHub token: `gh` keeps its own login.

use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

pub const SUMMARY_MAX_CHARS: usize = 350;
pub const GH_ERROR_MAX_CHARS: usize = 500;
/// After `gh` exited, how long its stderr may take to reach its end.
const STDERR_GRACE: Duration = Duration::from_millis(500);

#[derive(Debug, Clone)]
pub struct Gh {
    pub program: PathBuf,
    pub create_limit: Duration,
    pub view_limit: Duration,
}

impl Gh {
    pub fn new(program: PathBuf) -> Gh {
        Gh {
            program,
            create_limit: Duration::from_secs(60),
            view_limit: Duration::from_secs(30),
        }
    }

    /// Runs `gh` with `args`; `Err` carries a one-line reason. The limit is on `gh`
    /// itself: once it exits, its stderr gets [`STDERR_GRACE`] more, so a process that
    /// inherited the pipe (a helper `gh` left running) cannot hold the answer.
    pub async fn run(&self, args: &[String], limit: Duration) -> Result<(), String> {
        use tokio::io::AsyncReadExt;
        let mut child = tokio::process::Command::new(&self.program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| format!("cannot run gh: {e}"))?;
        let buf = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut reader = child.stderr.take().map(|mut r| {
            let buf = buf.clone();
            tokio::spawn(async move {
                let mut chunk = [0u8; 4096];
                while let Ok(n) = r.read(&mut chunk).await {
                    if n == 0 {
                        break;
                    }
                    buf.lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .extend_from_slice(&chunk[..n]);
                }
            })
        });
        let status = match tokio::time::timeout(limit, child.wait()).await {
            Err(_) => {
                if let Some(r) = reader {
                    r.abort();
                }
                return Err(format!("gh did not finish in {} seconds", limit.as_secs()));
            }
            Ok(Err(e)) => return Err(format!("cannot run gh: {e}")),
            Ok(Ok(s)) => s,
        };
        if let Some(r) = reader.as_mut()
            && tokio::time::timeout(STDERR_GRACE, &mut *r).await.is_err()
        {
            r.abort();
        }
        if status.success() {
            return Ok(());
        }
        let stderr = buf.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let line = last_stderr_line(&stderr);
        if line.is_empty() {
            Err(match status.code() {
                Some(c) => format!("gh exited with {c}"),
                None => "gh exited with a signal".to_string(),
            })
        } else {
            Err(line)
        }
    }
}

/// The first non-blank line of `description`, trimmed, cut to `SUMMARY_MAX_CHARS`.
pub fn summary(description: &str) -> Option<String> {
    let line = description.lines().map(str::trim).find(|l| !l.is_empty())?;
    Some(line.chars().take(SUMMARY_MAX_CHARS).collect())
}

pub fn create_args(owner: &str, name: &str, public: bool, description: &str) -> Vec<String> {
    let mut a: Vec<String> = [
        "repo",
        "create",
        &format!("{owner}/{name}"),
        if public { "--public" } else { "--private" },
        "--add-readme",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    if let Some(s) = summary(description) {
        a.push("--description".into());
        a.push(s);
    }
    a
}

pub fn view_args(owner: &str, name: &str) -> Vec<String> {
    ["repo", "view", &format!("{owner}/{name}"), "--json", "name"]
        .iter()
        .map(|s| s.to_string())
        .collect()
}

fn valid_owner(o: &str) -> bool {
    (1..=39).contains(&o.len()) && o.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// The owner of a `https://github.com/<owner>/{project}.git` or
/// `git@github.com:<owner>/{project}.git` template.
pub fn template_owner(template: &str) -> Option<String> {
    let rest = template
        .strip_prefix("https://github.com/")
        .or_else(|| template.strip_prefix("git@github.com:"))?;
    let (owner, repo) = rest.split_once('/')?;
    (repo == "{project}.git" && valid_owner(owner)).then(|| owner.to_string())
}

/// `(owner, repo)` of a `github.com` URL, without a trailing `.git`.
pub fn github_slug(url: &str) -> Option<(String, String)> {
    let rest = url
        .strip_prefix("https://github.com/")
        .or_else(|| url.strip_prefix("git@github.com:"))?;
    let (owner, repo) = rest.split_once('/')?;
    let repo = repo.strip_suffix(".git").unwrap_or(repo);
    let ok = !repo.is_empty()
        && !repo.contains('/')
        && repo
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
    (valid_owner(owner) && ok).then(|| (owner.to_string(), repo.to_string()))
}

/// The osh secret that holds the GitHub token of repo `repo` (osh's `suggested_var` rule):
/// the name upper-cased, every non-alphanumeric as `_`, `R_` before a leading digit, then
/// `_GITHUB_TOKEN`.
pub fn repo_secret(repo: &str) -> String {
    let name: String = repo
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect();
    if name.starts_with(|c: char| c.is_ascii_digit()) {
        format!("R_{name}_GITHUB_TOKEN")
    } else {
        format!("{name}_GITHUB_TOKEN")
    }
}

/// The secret for a repo URL; osh needs a name even for a URL that is not on github.com,
/// so such a URL keeps the shared `MILLHOUSE_GITHUB_TOKEN`.
pub fn url_secret(url: &str) -> String {
    github_slug(url).map_or_else(
        || FALLBACK_SECRET.to_string(),
        |(_, repo)| repo_secret(&repo),
    )
}

pub const FALLBACK_SECRET: &str = "MILLHOUSE_GITHUB_TOKEN";

/// The last non-blank stderr line, control characters removed, at most `GH_ERROR_MAX_CHARS`.
pub fn last_stderr_line(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    text.lines()
        .rev()
        .map(|l| l.chars().filter(|c| !c.is_control()).collect::<String>())
        .find(|l| !l.trim().is_empty())
        .map(|l| l.chars().take(GH_ERROR_MAX_CHARS).collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    #[test]
    fn repo_secret_follows_osh() {
        use super::{repo_secret, url_secret};
        assert_eq!(repo_secret("millhouse"), "MILLHOUSE_GITHUB_TOKEN");
        assert_eq!(repo_secret("elyria"), "ELYRIA_GITHUB_TOKEN");
        assert_eq!(repo_secret("my-app.v2"), "MY_APP_V2_GITHUB_TOKEN");
        assert_eq!(repo_secret("3d"), "R_3D_GITHUB_TOKEN");
        assert_eq!(
            url_secret("https://github.com/Guilospanck/millhouse.git"),
            "MILLHOUSE_GITHUB_TOKEN"
        );
        assert_eq!(
            url_secret("https://example.com/app.git"),
            "MILLHOUSE_GITHUB_TOKEN"
        );
    }

    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    fn fake_gh(dir: &Path, body: &str) -> PathBuf {
        let p = dir.join("gh");
        std::fs::write(&p, format!("#!/bin/sh\n{body}")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    #[test]
    fn create_args_private_by_default_with_summary() {
        assert_eq!(
            create_args("o", "foo", false, "\n\n  A CLI\nmore"),
            [
                "repo",
                "create",
                "o/foo",
                "--private",
                "--add-readme",
                "--description",
                "A CLI"
            ]
        );
        assert_eq!(create_args("o", "foo", true, "")[3], "--public");
        assert!(!create_args("o", "foo", false, " \n ").contains(&"--description".to_string()));
    }

    #[test]
    fn view_args_shape() {
        assert_eq!(
            view_args("o", "n"),
            ["repo", "view", "o/n", "--json", "name"]
        );
    }

    #[test]
    fn summary_is_cut_to_350_chars() {
        assert_eq!(summary(&"é".repeat(400)).unwrap().chars().count(), 350);
    }

    #[test]
    fn owner_from_both_template_shapes() {
        assert_eq!(
            template_owner("https://github.com/Guilospanck/{project}.git").as_deref(),
            Some("Guilospanck")
        );
        assert_eq!(
            template_owner("git@github.com:acme/{project}.git").as_deref(),
            Some("acme")
        );
        for t in [
            "https://gitlab.com/a/{project}.git",
            "https://github.com/a/b/{project}.git",
            "https://github.com/{project}.git",
            "https://github.com/a/x-{project}.git",
        ] {
            assert_eq!(template_owner(t), None, "{t}");
        }
    }

    #[test]
    fn slug_from_github_urls_only() {
        assert_eq!(
            github_slug("https://github.com/o/r.git"),
            Some(("o".into(), "r".into()))
        );
        assert_eq!(
            github_slug("git@github.com:o/r"),
            Some(("o".into(), "r".into()))
        );
        assert_eq!(github_slug("https://example.com/o/r.git"), None);
    }

    #[test]
    fn last_line_strips_controls_and_caps() {
        assert_eq!(
            last_stderr_line(b"first\nGraphQL: Name already exists\x1b[0m\n\n"),
            "GraphQL: Name already exists[0m"
        );
        assert_eq!(last_stderr_line(&vec![b'x'; 900]).chars().count(), 500);
    }

    #[tokio::test]
    async fn run_passes_argv_entries_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let prog = fake_gh(
            dir.path(),
            &format!(
                "for a in \"$@\"; do echo \"$a\" >> '{}/args'; done\n",
                dir.path().display()
            ),
        );
        let gh = Gh::new(prog);
        let args: Vec<String> = [
            "repo",
            "create",
            "o/x",
            "--description",
            "$(touch pwned) `q` ;",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        gh.run(&args, Duration::from_secs(10)).await.unwrap();
        let rec = std::fs::read_to_string(dir.path().join("args")).unwrap();
        assert_eq!(rec.lines().collect::<Vec<_>>(), args);
        assert!(!dir.path().join("pwned").exists());
    }

    #[tokio::test]
    async fn run_failure_gives_the_last_stderr_line() {
        let dir = tempfile::tempdir().unwrap();
        let gh = Gh::new(fake_gh(
            dir.path(),
            "echo 'HTTP 422' >&2; echo 'name already exists' >&2; exit 1\n",
        ));
        let e = gh.run(&[], Duration::from_secs(10)).await.unwrap_err();
        assert_eq!(e, "name already exists");
    }

    #[tokio::test]
    async fn silent_failure_names_the_exit_code() {
        let dir = tempfile::tempdir().unwrap();
        let gh = Gh::new(fake_gh(dir.path(), "exit 3\n"));
        let e = gh.run(&[], Duration::from_secs(10)).await.unwrap_err();
        assert!(e.contains("gh exited with 3"), "{e}");
    }

    #[tokio::test]
    async fn missing_program_says_gh_cannot_run() {
        let dir = tempfile::tempdir().unwrap();
        let gh = Gh::new(dir.path().join("nope"));
        let e = gh.run(&[], Duration::from_secs(10)).await.unwrap_err();
        assert!(e.contains("cannot run gh"), "{e}");
        assert!(!e.contains(dir.path().to_str().unwrap()), "{e}");
    }

    #[tokio::test]
    async fn a_finished_gh_is_not_held_by_a_process_that_kept_its_stderr() {
        let dir = tempfile::tempdir().unwrap();
        // the helper left behind keeps stderr open for 4 s after gh exits
        let gh = Gh::new(fake_gh(dir.path(), "sleep 4 &\nexit 0\n"));
        let t = std::time::Instant::now();
        gh.run(&[], Duration::from_secs(10)).await.unwrap();
        assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
        // a failure still gives its message
        let gh = Gh::new(fake_gh(
            dir.path(),
            "sleep 4 &\necho 'gh: nope' >&2\nexit 1\n",
        ));
        let t = std::time::Instant::now();
        let e = gh.run(&[], Duration::from_secs(10)).await.unwrap_err();
        assert_eq!(e, "gh: nope");
        assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
    }

    #[tokio::test]
    async fn a_hanging_gh_is_killed_at_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        let gh = Gh::new(fake_gh(dir.path(), "exec sleep 30\n"));
        let r = tokio::time::timeout(Duration::from_secs(5), gh.run(&[], Duration::from_secs(1)))
            .await
            .expect("returned within 5 s");
        let e = r.unwrap_err();
        assert!(e.contains("did not finish in 1 seconds"), "{e}");
    }
}
