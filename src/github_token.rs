//! Telling a failed GitHub token from other failures: git's own auth lines in a step's
//! output, and osh's refusal of a repo env var that has no stored token. Also storing a
//! token: it reaches osh only through `osh mcp secret set <NAME>`'s stdin.

use serde::{Deserialize, Serialize};
use std::future::Future;
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use time::OffsetDateTime;

/// `Ticket.blocked_kind` of a ticket blocked on the project's GitHub token.
pub const GITHUB_TOKEN_KIND: &str = "github_token";

const GITHUB: &str = "https://github.com/";

/// Git's lines that say GitHub refused the credentials (exact substrings).
const AUTH_LINES: [&str; 4] = [
    "Authentication failed for 'https://github.com/",
    "remote: Invalid username or token",
    "Password authentication is not supported for Git operations",
    "could not read Username for 'https://github.com'",
];

const HTTP_403: &str = "The requested URL returned error: 403";

/// The line of `tail` that says GitHub refused the token, if one does.
pub fn github_auth_line(tail: &str) -> Option<&str> {
    tail.lines().find(|l| {
        AUTH_LINES.iter().any(|a| l.contains(a)) || (l.contains(GITHUB) && l.contains(HTTP_403))
    })
}

/// The `owner/repo` of the first `https://github.com/` URL in `text`.
pub fn slug_in(text: &str) -> Option<String> {
    let start = text.find(GITHUB)?;
    let url: String = text[start..]
        .chars()
        .take_while(|c| !c.is_whitespace() && !"'\"<>".contains(*c))
        .collect();
    let url = url.trim_end_matches('/');
    let (o, r) = crate::gh::github_slug(url)?;
    Some(format!("{o}/{r}"))
}

/// The env var named by osh's refusal of a repo whose token is not stored
/// ("... `osh mcp secret set NAME` ...").
fn missing_var(msg: &str) -> Option<&str> {
    let rest = msg.split("osh mcp secret set ").nth(1)?;
    let end = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(rest.len());
    Some(&rest[..end])
}

/// Whether `msg` is osh's refusal for a repo env var that has no stored token: it tells
/// the user to run `osh mcp secret set <REPO>_GITHUB_TOKEN`.
pub fn token_missing_refusal(msg: &str) -> bool {
    missing_var(msg).is_some_and(|v| v.ends_with("_GITHUB_TOKEN"))
}

/// How long a fine-grained token is assumed to live (the link asks for 30 days).
pub const TOKEN_DAYS: i64 = 30;
/// The file under the server's home that records when each project's token was stored.
pub const TOKENS_FILE: &str = "github-tokens.toml";
/// Hard limit of one `osh mcp secret` call.
pub const SECRET_LIMIT: Duration = Duration::from_secs(10);
/// GitHub limits a token's name to 40 characters.
const NAME_MAX: usize = 40;

fn encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The page that creates the token, prefilled (osh's format).
pub fn token_link(owner: &str, repo: &str) -> String {
    let name: String = format!("millhouse {repo}").chars().take(NAME_MAX).collect();
    format!(
        "https://github.com/settings/personal-access-tokens/new?name={}&description={}&target_name={}&expires_in={TOKEN_DAYS}&contents=write&pull_requests=write&workflows=write",
        encode(&name),
        encode(&format!("osh sandbox access to {owner}/{repo}")),
        encode(owner),
    )
}

/// Days until the token expires, assuming `TOKEN_DAYS` from `stored_at`; negative once past.
pub fn days_left(stored_at: OffsetDateTime, now: OffsetDateTime) -> i64 {
    TOKEN_DAYS - (now - stored_at).whole_days()
}

pub type BoxFut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Where tokens are kept: osh's secret store.
pub trait TokenStore: Send + Sync {
    fn set(&self, name: &str, token: &str) -> Result<(), String>;
    fn names(&self) -> Result<Vec<String>, String>;
    /// Remove the secret `name`; one that does not exist is removed already.
    fn remove(&self, name: &str) -> Result<(), String>;
}

/// Whether a token can see a repo.
pub trait TokenCheck: Send + Sync {
    fn check<'a>(
        &'a self,
        owner: &'a str,
        repo: &'a str,
        token: &'a str,
    ) -> BoxFut<'a, Result<(), String>>;
}

/// Gives a sandbox the repo access: `(sandbox, url, env_var)`.
pub type RepoGrant =
    Arc<dyn Fn(String, String, String) -> BoxFut<'static, Result<(), String>> + Send + Sync>;

/// `osh mcp secret ...` as a program; the token goes in on stdin only.
pub struct OshSecrets {
    pub program: String,
    /// Hard limit of one call.
    pub limit: Duration,
}

impl OshSecrets {
    pub fn new(program: impl Into<String>) -> Self {
        Self {
            program: program.into(),
            limit: SECRET_LIMIT,
        }
    }
}

fn args(a: &[&str]) -> Vec<String> {
    a.iter().map(|s| s.to_string()).collect()
}

impl TokenStore for OshSecrets {
    fn set(&self, name: &str, token: &str) -> Result<(), String> {
        let out = crate::exec::run_limited_stdin(
            &self.program,
            &args(&["mcp", "secret", "set", name]),
            token.as_bytes(),
            self.limit,
        )
        .map_err(|e| format!("could not run osh: {e}"))?;
        if out.timed_out {
            return Err(format!(
                "osh mcp secret set did not finish in {} s",
                self.limit.as_secs()
            ));
        }
        match out.code {
            Some(0) => Ok(()),
            Some(c) => Err(format!(
                "osh mcp secret set exited with {c}: {}",
                out.stderr.trim()
            )),
            None => Err("osh mcp secret set was killed".into()),
        }
    }

    fn names(&self) -> Result<Vec<String>, String> {
        let out =
            crate::exec::run_limited(&self.program, &args(&["mcp", "secret", "list"]), self.limit)
                .map_err(|e| format!("could not run osh: {e}"))?;
        if out.timed_out {
            return Err(format!(
                "osh mcp secret list did not finish in {} s",
                self.limit.as_secs()
            ));
        }
        match out.code {
            Some(0) => Ok(out.stdout.lines().map(|l| l.trim().to_string()).collect()),
            Some(c) => Err(format!("osh mcp secret list exited with {c}")),
            None => Err("osh mcp secret list was killed".into()),
        }
    }

    fn remove(&self, name: &str) -> Result<(), String> {
        let out = crate::exec::run_limited(
            &self.program,
            &args(&["mcp", "secret", "remove", name]),
            self.limit,
        )
        .map_err(|e| format!("could not run osh: {e}"))?;
        if out.timed_out {
            return Err(format!(
                "osh mcp secret remove did not finish in {} s",
                self.limit.as_secs()
            ));
        }
        match out.code {
            Some(0) => Ok(()),
            Some(1) if out.stderr.contains(NO_SECRET) => Ok(()),
            Some(c) => Err(format!(
                "osh mcp secret remove exited with {c}: {}",
                crate::scrub::scrub_paths(&crate::gh::last_stderr_line(out.stderr.as_bytes()), &[])
            )),
            None => Err("osh mcp secret remove was killed".into()),
        }
    }
}

/// osh's answer to removing a secret it does not have.
const NO_SECRET: &str = "no secret named";

/// The check against GitHub's API (github.com only).
pub struct GithubCheck {
    pub base: String,
}

impl Default for GithubCheck {
    fn default() -> Self {
        Self {
            base: "https://api.github.com".into(),
        }
    }
}

impl TokenCheck for GithubCheck {
    fn check<'a>(
        &'a self,
        owner: &'a str,
        repo: &'a str,
        token: &'a str,
    ) -> BoxFut<'a, Result<(), String>> {
        Box::pin(async move {
            let client = reqwest::Client::builder()
                .timeout(Duration::from_secs(10))
                .user_agent("millhouse")
                .build()
                .map_err(|e| format!("could not build the HTTP client: {e}"))?;
            let r = client
                .get(format!("{}/repos/{owner}/{repo}", self.base))
                .bearer_auth(token)
                .header("Accept", "application/vnd.github+json")
                .send()
                .await
                // reqwest errors can carry the URL, never the header; the URL has no token.
                .map_err(|e| format!("could not reach GitHub: {}", e.without_url()))?;
            let status = r.status();
            match status.as_u16() {
                200 => Ok(()),
                401 => Err("GitHub says the token is wrong or expired".into()),
                404 => Err(format!(
                    "the token cannot see {owner}/{repo}: pick it under Repository access"
                )),
                // Any other answer (a 403 for an organization that has not approved the
                // token, a rate limit): GitHub's own `message` says why.
                _ => {
                    let said = r
                        .json::<serde_json::Value>()
                        .await
                        .ok()
                        .and_then(|v| v["message"].as_str().map(str::to_string))
                        .map(|m| m.split(token).collect::<Vec<_>>().join("…"))
                        .map(|m| m.chars().take(200).collect::<String>())
                        .filter(|m| !m.trim().is_empty());
                    Err(match said {
                        Some(m) => format!("GitHub refused the token ({status}): {m}"),
                        None => format!("GitHub refused the token ({status})"),
                    })
                }
            }
        })
    }
}

/// Everything the token route needs; fakes in tests.
#[derive(Clone)]
pub struct GithubTokens {
    pub store: Arc<dyn TokenStore>,
    pub check: Arc<dyn TokenCheck>,
    pub grant: RepoGrant,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredToken {
    pub project: String,
    pub secret: String,
    #[serde(with = "time::serde::rfc3339")]
    pub stored_at: OffsetDateTime,
}

#[derive(Default, Serialize, Deserialize)]
struct TokensFile {
    #[serde(default)]
    token: Vec<StoredToken>,
}

/// The recorded tokens; a missing or unreadable file is none.
pub fn read_stored(home: &Path) -> Vec<StoredToken> {
    std::fs::read_to_string(home.join(TOKENS_FILE))
        .ok()
        .and_then(|t| toml::from_str::<TokensFile>(&t).ok())
        .map(|f| f.token)
        .unwrap_or_default()
}

/// Held across each read-modify-write of the tokens file, so in this process no entry is
/// lost to a change made at the same time.
static TOKENS_WRITE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Records (or replaces) the token of `project`, as a 0600 file via a rename.
pub fn record_stored(home: &Path, t: StoredToken) -> io::Result<()> {
    let _guard = TOKENS_WRITE.lock().unwrap_or_else(|e| e.into_inner());
    let mut all = read_stored(home);
    all.retain(|x| x.project != t.project);
    all.push(t);
    write_stored(home, all)
}

/// Drops the token record of `project`. No file, or no entry for it, is fine and writes
/// nothing. The token itself (in osh) is not touched.
pub fn forget_stored(home: &Path, project: &str) -> io::Result<()> {
    let _guard = TOKENS_WRITE.lock().unwrap_or_else(|e| e.into_inner());
    let mut all = read_stored(home);
    let before = all.len();
    all.retain(|x| x.project != project);
    if all.len() == before {
        return Ok(());
    }
    write_stored(home, all)
}

/// Replace the tokens file with `all`: a 0600 temporary file, then a rename. The caller
/// holds `TOKENS_WRITE`.
fn write_stored(home: &Path, all: Vec<StoredToken>) -> io::Result<()> {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let text =
        toml::to_string(&TokensFile { token: all }).map_err(|e| io::Error::other(e.to_string()))?;
    let path: PathBuf = home.join(TOKENS_FILE);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let tmp = home.join(format!("{TOKENS_FILE}.tmp-{}-{seq}", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    let r = (|| {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
        std::fs::rename(&tmp, &path)
    })();
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}

/// `msg` with every copy of `token` removed.
pub fn redact(msg: &str, token: &str) -> String {
    if token.is_empty() {
        msg.to_string()
    } else {
        msg.replace(token, "[token]")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_gits_auth_lines() {
        for l in [
            "fatal: Authentication failed for 'https://github.com/o/r.git/'",
            "remote: Invalid username or token. Password authentication is not supported",
            "remote: Support for password authentication was removed.\nfatal: Password authentication is not supported for Git operations",
            "fatal: could not read Username for 'https://github.com': No such device",
            "fatal: unable to access 'https://github.com/o/r.git/': The requested URL returned error: 403",
        ] {
            assert!(github_auth_line(l).is_some(), "{l}");
        }
        assert_eq!(
            slug_in("x 'https://github.com/o/r.git/'"),
            Some("o/r".into())
        );
    }

    #[test]
    fn other_failures_are_not_token_failures() {
        for l in [
            "error: invalid token in config near line 3",
            "fatal: unable to access 'https://github.com/o/r.git/': The requested URL returned error: 500",
            "fatal: unable to access 'https://example.com/o/r.git/': The requested URL returned error: 403",
            "fatal: unable to access 'https://github.com/o/r.git/': Could not resolve host: github.com",
            "stage prepare failed: the token budget ran out",
            "Cloning into 'x' from https://github.com/o/r\ncurl: (22) The requested URL returned error: 403",
        ] {
            assert!(github_auth_line(l).is_none(), "{l}");
        }
        assert!(
            github_auth_line(
                "Cloning...\nfatal: unable to access 'https://github.com/o/r.git/': The requested URL returned error: 403"
            )
            .is_some()
        );
    }

    #[test]
    fn refusal_naming_the_env_var_is_a_token_refusal() {
        let m = "repo grants are off: the server operator has not listed any variable in OSH_MCP_REPO_VARS and stored no token; to allow MILLHOUSE_GITHUB_TOKEN, the user runs `osh mcp secret set MILLHOUSE_GITHUB_TOKEN` in a terminal of their own";
        assert!(token_missing_refusal(m));
        assert!(!token_missing_refusal(
            "share.path \"/x\" must be an absolute path"
        ));
        assert!(!token_missing_refusal(
            "to allow FOO, the user runs `osh mcp secret set FOO` in a terminal"
        ));
    }

    #[test]
    fn token_link_matches_osh_format() {
        assert_eq!(
            token_link("acme", "app"),
            "https://github.com/settings/personal-access-tokens/new?name=millhouse%20app&description=osh%20sandbox%20access%20to%20acme%2Fapp&target_name=acme&expires_in=30&contents=write&pull_requests=write&workflows=write"
        );
        let long = token_link("a", &"x".repeat(80));
        let name = long
            .split("name=")
            .nth(1)
            .unwrap()
            .split('&')
            .next()
            .unwrap();
        assert_eq!(name.replace("%20", " ").chars().count(), 40);
    }

    #[test]
    fn days_left_counts_down_from_30() {
        let t0 = OffsetDateTime::UNIX_EPOCH;
        let d = |n: i64| t0 + time::Duration::days(n);
        assert_eq!(days_left(t0, d(0)), 30);
        assert_eq!(days_left(t0, d(23)), 7);
        assert_eq!(days_left(t0, d(31)), -1);
    }

    #[test]
    fn store_pipes_the_token_on_stdin_not_argv() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let prog = d.path().join("osh");
        let rec = d.path().join("rec");
        std::fs::write(
            &prog,
            format!(
                "#!/bin/sh\necho \"$@\" > '{0}.argv'\ncat > '{0}.stdin'\n",
                rec.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&prog, std::fs::Permissions::from_mode(0o755)).unwrap();
        let s = OshSecrets::new(prog.to_str().unwrap());
        s.set("APP_GITHUB_TOKEN", "tok-test").unwrap();
        let argv = std::fs::read_to_string(d.path().join("rec.argv")).unwrap();
        assert_eq!(argv.trim(), "mcp secret set APP_GITHUB_TOKEN");
        assert!(!argv.contains("tok-test"));
        assert_eq!(
            std::fs::read_to_string(d.path().join("rec.stdin")).unwrap(),
            "tok-test"
        );
    }

    #[test]
    fn secret_remove_runs_osh_and_takes_a_missing_secret() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let prog = d.path().join("osh");
        let write = |body: &str| {
            std::fs::write(&prog, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&prog, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        let rec = d.path().join("rec.argv");
        write(&format!("echo \"$@\" > '{}'", rec.display()));
        let s = OshSecrets::new(prog.to_str().unwrap());
        s.remove("APP_GITHUB_TOKEN").unwrap();
        assert_eq!(
            std::fs::read_to_string(&rec).unwrap().trim(),
            "mcp secret remove APP_GITHUB_TOKEN"
        );
        write("echo \"osh: mcp: no secret named X\" >&2; exit 1");
        s.remove("X").unwrap();
        write("echo boom >&2; exit 2");
        let e = s.remove("X").unwrap_err();
        assert!(e.contains("exited with 2: boom"), "{e}");
        // osh's text reaches clients: the user's home is not named.
        if let Some(h) = std::env::var_os("HOME").and_then(|h| h.into_string().ok())
            && h.len() > 1
        {
            write(&format!(
                "echo \"cannot read {h}/.osh/secrets\" >&2; exit 3"
            ));
            let e = s.remove("X").unwrap_err();
            assert!(!e.contains(&h), "{e}");
            assert!(e.contains("~/.osh/secrets"), "{e}");
        }
        // Only osh's last line, and no absolute path outside the home either.
        write("echo first >&2; echo \"cannot open /opt/osh/state.db\" >&2; exit 4");
        let e = s.remove("X").unwrap_err();
        assert_eq!(
            e,
            "osh mcp secret remove exited with 4: cannot open state.db"
        );
        let mut s = s;
        s.limit = Duration::from_millis(300);
        write("exec sleep 30");
        let e = s.remove("X").unwrap_err();
        assert!(
            e.starts_with("osh mcp secret remove did not finish in "),
            "{e}"
        );
    }

    #[test]
    fn a_hung_osh_is_a_timeout_error() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let prog = d.path().join("osh");
        std::fs::write(&prog, "#!/bin/sh\nexec sleep 30\n").unwrap();
        std::fs::set_permissions(&prog, std::fs::Permissions::from_mode(0o755)).unwrap();
        let t = std::time::Instant::now();
        let mut s = OshSecrets::new(prog.to_str().unwrap());
        s.limit = Duration::from_millis(500);
        let e = s.set("X_GITHUB_TOKEN", "tok-test").unwrap_err();
        assert!(e.contains("did not finish"), "{e}");
        assert!(t.elapsed() < Duration::from_secs(5));
    }

    /// A one-shot stub of GitHub's API: answers `status` to every request and sends each
    /// request's text back through the channel.
    async fn stub(status: u16) -> (String, std::sync::mpsc::Receiver<String>) {
        stub_with(status, "{}").await
    }

    /// [`stub`] answering with `body`.
    async fn stub_with(status: u16, body: &str) -> (String, std::sync::mpsc::Receiver<String>) {
        let body = body.to_string();
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let (tx, rx) = std::sync::mpsc::channel();
        tokio::spawn(async move {
            let five = Duration::from_secs(5);
            let Ok(Ok((mut c, _))) = tokio::time::timeout(five, l.accept()).await else {
                return;
            };
            let mut buf = vec![0u8; 8192];
            let Ok(Ok(n)) = tokio::time::timeout(five, c.read(&mut buf)).await else {
                return;
            };
            tx.send(String::from_utf8_lossy(&buf[..n]).into_owned())
                .unwrap();
            let r = format!(
                "HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            c.write_all(r.as_bytes()).await.unwrap();
        });
        (base, rx)
    }

    #[tokio::test]
    async fn github_check_maps_statuses_to_the_messages() {
        for (status, want) in [
            (200, Ok(())),
            (
                401,
                Err("GitHub says the token is wrong or expired".to_string()),
            ),
            (
                404,
                Err("the token cannot see o/r: pick it under Repository access".to_string()),
            ),
            (
                403,
                Err("GitHub refused the token (403 Forbidden)".to_string()),
            ),
        ] {
            let (base, rx) = stub(status).await;
            let got = GithubCheck { base }.check("o", "r", "tok-test").await;
            assert_eq!(got, want, "{status}");
            if let Err(m) = &got {
                assert!(!m.contains("tok-test"));
            }
            let req = rx
                .recv_timeout(Duration::from_secs(5))
                .expect("the stub saw no request within 5 s")
                .to_lowercase();
            assert!(req.starts_with("get /repos/o/r "), "{req}");
            assert!(req.contains("authorization: bearer tok-test"), "{req}");
        }
    }

    #[tokio::test]
    async fn github_check_says_githubs_own_reason_without_the_token() {
        let body =
            r#"{"message":"Resource protected by organization SAML enforcement (tok-test)"}"#;
        let (base, _rx) = stub_with(403, body).await;
        let got = GithubCheck { base }.check("o", "r", "tok-test").await;
        assert_eq!(
            got,
            Err("GitHub refused the token (403 Forbidden): Resource protected by organization SAML enforcement (…)".to_string())
        );
    }

    #[test]
    fn concurrent_records_keep_every_project() {
        let d = tempfile::tempdir().unwrap();
        let hs: Vec<_> = (0..8)
            .map(|i| {
                let h = d.path().to_path_buf();
                std::thread::spawn(move || {
                    record_stored(
                        &h,
                        StoredToken {
                            project: format!("p{i}"),
                            secret: "S".into(),
                            stored_at: OffsetDateTime::UNIX_EPOCH,
                        },
                    )
                    .unwrap()
                })
            })
            .collect();
        for h in hs {
            h.join().unwrap();
        }
        assert_eq!(read_stored(d.path()).len(), 8);
    }

    #[test]
    fn forget_stored_drops_only_that_project() {
        let d = tempfile::tempdir().unwrap();
        let tok = |p: &str| StoredToken {
            project: p.into(),
            secret: format!("S_{p}"),
            stored_at: OffsetDateTime::UNIX_EPOCH,
        };
        record_stored(d.path(), tok("bob")).unwrap();
        record_stored(d.path(), tok("ann")).unwrap();
        forget_stored(d.path(), "bob").unwrap();
        assert_eq!(read_stored(d.path()), vec![tok("ann")]);
        forget_stored(d.path(), "bob").unwrap();
        assert_eq!(read_stored(d.path()), vec![tok("ann")]);
        let e = tempfile::tempdir().unwrap();
        forget_stored(e.path(), "bob").unwrap();
        assert!(!e.path().join(TOKENS_FILE).exists());
    }
}
