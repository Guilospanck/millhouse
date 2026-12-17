//! The pre-check of a pasted Claude token, before anything is stored: this computer's own
//! `claude -p` (the smoke test's request and flags), in an empty private home and config
//! folder made for the one call and removed after it, so the owner's own Claude login is
//! never read or changed. The token is in neither its arguments nor its environment (both
//! readable by the same user, `ps -E`): Claude Code reads it from an inherited pipe whose
//! descriptor `CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR` names ([`TOKEN_FD`]); millhouse
//! writes it into the pipe, never to disk. Its output is classified like the sandbox check's
//! ([`crate::claude_login::classify`]): `ok` works, a login error is a refusal, anything
//! else (no `claude` here, no network, a timeout, a usage limit) could not tell.

use crate::claude_login::{TokenState, classify, reason_of};
use crate::programs::Places;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

/// What the pre-check found. No text here holds the token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Precheck {
    /// Claude answered the request with the token.
    Works,
    /// Claude refused the token (a login error): the reason.
    Refused(String),
    /// The check could not tell: why.
    Unchecked(String),
}

/// The request and flags of the sandbox check ([`crate::claude_login::SMOKE_SCRIPT`]).
pub const CHECK_ARGS: &[&str] = &[
    "-p",
    "reply with OK",
    "--model",
    "haiku",
    "--tools",
    "",
    "--no-session-persistence",
    "--output-format",
    "json",
    "--strict-mcp-config",
    "--disable-slash-commands",
];

/// The descriptor the child reads the token from.
pub const TOKEN_FD: i32 = 3;

/// The most the pre-check runs before it is stopped.
pub const PRECHECK_SECS: u64 = 60;

/// Variables passed on from millhouse's own environment: the way out to the network
/// (proxies, extra certificates) and the locale. Nothing else: no `ANTHROPIC_*` key, no
/// `CLAUDE_CONFIG_DIR`, no `HOME` of the owner.
const PASSED: &[&str] = &[
    "HTTPS_PROXY",
    "https_proxy",
    "HTTP_PROXY",
    "http_proxy",
    "ALL_PROXY",
    "all_proxy",
    "NO_PROXY",
    "no_proxy",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "NODE_EXTRA_CA_CERTS",
    "LANG",
    "LC_ALL",
];

/// The most bytes of output kept from each stream.
const OUTPUT_MAX: usize = 64 * 1024;

/// The host's `claude`, found like the guided setup finds it.
pub struct HostClaude {
    pub places: Places,
    /// Hard limit of the call.
    pub limit: Duration,
    /// Where the private folder is made; `None` is the system's temp folder.
    pub temp_in: Option<PathBuf>,
}

impl HostClaude {
    /// This process's `PATH`, then `~/.local/bin` and Homebrew's `bin`.
    pub fn real() -> HostClaude {
        HostClaude {
            places: Places::real(),
            limit: Duration::from_secs(PRECHECK_SECS),
            temp_in: None,
        }
    }

    /// Run the check with `token`. The token goes only into a pipe the child inherits.
    pub async fn check(&self, token: &str) -> Precheck {
        let Some(program) = self.places.find(Path::new("claude")) else {
            return Precheck::Unchecked(
                "Claude Code (claude) is not installed on this computer".into(),
            );
        };
        let dir = match &self.temp_in {
            Some(d) => tempfile::Builder::new()
                .prefix("millhouse-token-check-")
                .tempdir_in(d),
            None => tempfile::Builder::new()
                .prefix("millhouse-token-check-")
                .tempdir(),
        };
        let dir = match dir {
            Ok(d) => d,
            Err(e) => return Precheck::Unchecked(format!("cannot make a private folder: {e}")),
        };
        let (home, config) = (dir.path().join("home"), dir.path().join("config"));
        for d in [&home, &config] {
            if let Err(e) = std::fs::create_dir(d) {
                return Precheck::Unchecked(format!("cannot make a private folder: {e}"));
            }
        }
        // The token into a pipe (close-on-exec at both ends; the read end becomes the
        // child's descriptor 3 only). It fits the pipe's buffer: at most MAX_PASTED bytes.
        let reader = match token_pipe(token) {
            Ok(r) => r,
            Err(e) => return Precheck::Unchecked(format!("cannot pass the token to claude: {e}")),
        };
        let mut cmd = tokio::process::Command::new(&program);
        cmd.args(CHECK_ARGS)
            .env_clear()
            .envs(passed_env())
            .env("HOME", &home)
            .env("CLAUDE_CONFIG_DIR", &config)
            .env("TMPDIR", dir.path())
            .env("DISABLE_AUTOUPDATER", "1")
            .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")
            .env(
                "CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR",
                TOKEN_FD.to_string(),
            )
            .current_dir(&home)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some(p) = &self.places.path {
            cmd.env("PATH", p);
        }
        cmd.process_group(0);
        {
            use std::os::fd::AsRawFd;
            let fd = reader.as_raw_fd();
            // SAFETY: only async-signal-safe calls (dup2, fcntl) between fork and exec.
            unsafe {
                cmd.pre_exec(move || {
                    let r = if fd == TOKEN_FD {
                        libc::fcntl(fd, libc::F_SETFD, 0)
                    } else {
                        libc::dup2(fd, TOKEN_FD)
                    };
                    if r < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
        }
        let child = cmd.spawn();
        drop(reader);
        let child = match child {
            Ok(c) => c,
            Err(e) => return Precheck::Unchecked(format!("could not run claude: {e}")),
        };
        let group = child.id();
        let out = tokio::time::timeout(self.limit, child.wait_with_output()).await;
        let out = match out {
            Ok(Ok(o)) => o,
            Ok(Err(e)) => return Precheck::Unchecked(format!("could not run claude: {e}")),
            Err(_) => {
                // The child is killed when its future drops; its helpers go with the group.
                if let Some(pid) = group.and_then(|p| i32::try_from(p).ok()) {
                    // SAFETY: a plain kill(2) of the group this call made.
                    unsafe { libc::kill(-pid, libc::SIGKILL) };
                }
                return Precheck::Unchecked(format!(
                    "claude did not answer in {} s",
                    self.limit.as_secs()
                ));
            }
        };
        let text = |b: &[u8]| {
            let b = &b[..b.len().min(OUTPUT_MAX)];
            crate::setup::guided::redact_line(&String::from_utf8_lossy(b), token)
        };
        let code = out.status.code().map_or(-1, i64::from);
        let (state, reason) = classify(code, &text(&out.stdout), &text(&out.stderr));
        let reason = reason_of(&crate::setup::guided::redact_line(&reason, token));
        drop(dir);
        match state {
            TokenState::Ok => Precheck::Works,
            TokenState::Bad => Precheck::Refused(reason),
            TokenState::Unknown => Precheck::Unchecked(reason),
        }
    }
}

/// A pipe holding `token`, its write end closed: the read end.
fn token_pipe(token: &str) -> std::io::Result<std::io::PipeReader> {
    use std::io::Write;
    let (reader, mut writer) = std::io::pipe()?;
    writer.write_all(token.as_bytes())?;
    drop(writer);
    Ok(reader)
}

/// What checks a pasted token: [`HostClaude`], a fake in tests.
pub trait TokenPrecheck: Send + Sync {
    fn precheck<'a>(
        &'a self,
        token: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Precheck> + Send + 'a>>;
}

impl TokenPrecheck for HostClaude {
    fn precheck<'a>(
        &'a self,
        token: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Precheck> + Send + 'a>> {
        Box::pin(self.check(token))
    }
}

fn passed_env() -> Vec<(&'static str, OsString)> {
    PASSED
        .iter()
        .filter_map(|k| std::env::var_os(k).map(|v| (*k, v)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_args_are_the_smoke_scripts() {
        let quoted: Vec<String> = CHECK_ARGS
            .iter()
            .map(|a| {
                if a.is_empty() || a.contains(' ') {
                    format!("'{a}'")
                } else {
                    a.to_string()
                }
            })
            .collect();
        let line = format!("exec claude {} </dev/null", quoted.join(" "));
        assert!(crate::claude_login::SMOKE_SCRIPT.contains(&line), "{line}");
    }

    const OK_JSON: &str = r#"{"type":"result","is_error":false,"result":"OK"}"#;
    const BAD_JSON: &str = r#"{"type":"result","is_error":true,"api_error_status":401,"api_error_type":"authentication_error","result":"Failed to authenticate. API Error: 401 OAuth access token is invalid."}"#;

    /// A fake `claude` in its own folder: it records its argv, `HOME`, `CLAUDE_CONFIG_DIR`,
    /// its working folder, the descriptor variable and what it reads from that descriptor
    /// into `record`, its whole environment into `record.env`, then prints `stdout` and
    /// exits with `code` (after `sleep` seconds).
    fn fake(dir: &Path, stdout: &str, code: i32, sleep: u32) -> (HostClaude, PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let record = dir.join("record");
        let script = format!(
            "#!/bin/sh\n{{ printf 'argv:'; for a in \"$@\"; do printf ' [%s]' \"$a\"; done; printf '\\n'\n\
             printf 'home=%s\\nconfig=%s\\npwd=%s\\nfdvar=%s\\nfd=%s\\nkey=%s\\n' \"$HOME\" \"$CLAUDE_CONFIG_DIR\" \"$(pwd)\" \"$CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR\" \"$(cat <&3)\" \"$ANTHROPIC_API_KEY\"; }} > '{0}'\n\
             /usr/bin/env > '{0}.env'\n\
             sleep {sleep}\nprintf '%s\\n' '{stdout}'\nexit {code}\n",
            record.display()
        );
        let p = bin.join("claude");
        std::fs::write(&p, script).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path =
            std::env::join_paths([bin, PathBuf::from("/bin"), PathBuf::from("/usr/bin")]).unwrap();
        let h = HostClaude {
            places: Places {
                path: Some(path),
                fallbacks: vec![],
            },
            limit: Duration::from_secs(20),
            temp_in: Some(dir.to_path_buf()),
        };
        (h, record)
    }

    fn field<'a>(record: &'a str, key: &str) -> &'a str {
        record
            .lines()
            .find_map(|l| l.strip_prefix(&format!("{key}=")))
            .unwrap_or_default()
    }

    const TOKEN: &str = "sk-ant-oat01-precheck-test-value";

    #[tokio::test]
    async fn a_working_token_goes_by_a_pipe_into_a_private_home() {
        let d = tempfile::tempdir().unwrap();
        let (h, record) = fake(d.path(), OK_JSON, 0, 0);
        assert_eq!(h.check(TOKEN).await, Precheck::Works);
        let r = std::fs::read_to_string(&record).unwrap();
        let argv = r.lines().next().unwrap();
        assert!(!argv.contains(TOKEN), "the token is in argv: {argv}");
        assert!(
            argv.contains("[-p] [reply with OK] [--model] [haiku] [--tools] []"),
            "{argv}"
        );
        // Read from descriptor 3; in neither argv nor the environment.
        assert_eq!(field(&r, "fdvar"), "3");
        assert_eq!(field(&r, "fd"), TOKEN);
        let environ = std::fs::read_to_string(record.with_extension("env")).unwrap();
        assert!(
            environ.contains("CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR=3"),
            "{environ}"
        );
        assert!(!environ.contains(TOKEN), "the token is in the environment");
        assert!(!environ.contains("CLAUDE_CODE_OAUTH_TOKEN="), "{environ}");
        assert_eq!(field(&r, "key"), "", "an API key reached the check");
        let (home, config) = (field(&r, "home"), field(&r, "config"));
        let owner = std::env::var("HOME").unwrap_or_default();
        assert_ne!(home, owner);
        assert!(!config.is_empty(), "{r}");
        for p in [home, config] {
            assert!(
                p.starts_with(d.path().to_str().unwrap()),
                "{p} is not private"
            );
            assert!(!Path::new(p).exists(), "{p} was left behind");
        }
        assert!(field(&r, "pwd").ends_with("/home"), "{r}");
    }

    #[tokio::test]
    async fn a_login_error_is_a_refusal_and_its_reason_never_holds_the_token() {
        let d = tempfile::tempdir().unwrap();
        let (h, _) = fake(d.path(), BAD_JSON, 1, 0);
        assert_eq!(
            h.check(TOKEN).await,
            Precheck::Refused(
                "Failed to authenticate. API Error: 401 OAuth access token is invalid.".into()
            )
        );
        let echo = format!(
            r#"{{"type":"result","is_error":true,"api_error_status":401,"result":"bad {TOKEN}"}}"#
        );
        let (h, _) = fake(d.path(), &echo, 1, 0);
        let Precheck::Refused(why) = h.check(TOKEN).await else {
            panic!("not refused")
        };
        assert!(
            !why.contains(TOKEN) && !why.contains("precheck-test"),
            "{why}"
        );
    }

    #[tokio::test]
    async fn no_network_a_limit_or_a_timeout_could_not_tell() {
        let d = tempfile::tempdir().unwrap();
        let (h, _) = fake(d.path(), "Unable to connect to Anthropic services", 1, 0);
        assert_eq!(
            h.check(TOKEN).await,
            Precheck::Unchecked("Unable to connect to Anthropic services".into())
        );
        let limit = r#"{"type":"result","is_error":true,"api_error_status":429,"result":"You've hit your limit"}"#;
        let (h, _) = fake(d.path(), limit, 1, 0);
        assert!(matches!(h.check(TOKEN).await, Precheck::Unchecked(_)));
        let (mut h, _) = fake(d.path(), OK_JSON, 0, 30);
        h.limit = Duration::from_secs(1);
        let started = std::time::Instant::now();
        assert_eq!(
            h.check(TOKEN).await,
            Precheck::Unchecked("claude did not answer in 1 s".into())
        );
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    /// Manual, against this computer's real `claude` and the network: a fake token passed
    /// on the pipe comes back as a login error, so Claude Code really reads it there (with
    /// no token at all it says `Not logged in`, which is no login error).
    /// `cargo test --lib real_claude_reads_the_token_from_the_pipe -- --ignored`
    #[tokio::test]
    #[ignore = "runs the real claude over the network"]
    async fn real_claude_reads_the_token_from_the_pipe() {
        let found = HostClaude::real()
            .check("sk-ant-oat01-millhouse-fake-token")
            .await;
        let Precheck::Refused(why) = found else {
            panic!("not refused: {found:?}")
        };
        assert!(why.contains("401"), "{why}");
    }

    #[tokio::test]
    async fn no_claude_on_the_host_could_not_tell() {
        let d = tempfile::tempdir().unwrap();
        let h = HostClaude {
            places: Places {
                path: Some(d.path().into()),
                fallbacks: vec![],
            },
            limit: Duration::from_secs(5),
            temp_in: None,
        };
        let Precheck::Unchecked(why) = h.check("tok-test").await else {
            panic!("not unchecked")
        };
        assert!(why.contains("not installed"), "{why}");
    }
}
