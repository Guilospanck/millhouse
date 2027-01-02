use super::*;
use crate::osh::OshError;
use crate::programs::Places;
use crate::setup::install::PaneCommand;
use crate::setup::{FakeOptions, FakeProbe, FakeShell, Output};
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::sync::Mutex;
use std::time::Instant;

/// Lets a test keep a handle on the `FakeShell` the env owns.
struct Shared(Arc<FakeShell>);

impl Shell for Shared {
    fn run(&self, program: &Path, args: &[&str], interactive: bool) -> io::Result<Output> {
        self.0.run(program, args, interactive)
    }
}

#[derive(Default)]
struct FakeProvider {
    reply: Mutex<Option<String>>,
    update_reply: Mutex<Option<String>>,
    calls: Mutex<Vec<String>>,
}

impl ProviderAdd for Arc<FakeProvider> {
    fn add(&self, name: &str, _credential: &str) -> Result<(), String> {
        self.calls.lock().unwrap().push(name.to_string());
        match self.reply.lock().unwrap().clone() {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
    fn update(&self, name: &str, _credential: &str) -> Result<(), String> {
        self.calls.lock().unwrap().push(format!("update {name}"));
        match self.update_reply.lock().unwrap().clone() {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
}

#[derive(Default)]
struct FakeServer {
    running: bool,
    starts: Mutex<u32>,
    /// What `start` fails with.
    fail: Mutex<Option<String>>,
}

impl ServerStart for Arc<FakeServer> {
    fn running(&self, _: &Path) -> bool {
        self.running
    }
    fn start(&self, _: &Path) -> Result<(), String> {
        *self.starts.lock().unwrap() += 1;
        match self.fail.lock().unwrap().clone() {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
}

struct FakeClaude {
    registered: Result<bool, String>,
    adds: Mutex<u32>,
}

impl ClaudeLink for Arc<FakeClaude> {
    fn registered(&self, _: &Path) -> Result<bool, String> {
        self.registered.clone()
    }
    fn add(&self, _: &Path) -> Result<String, String> {
        *self.adds.lock().unwrap() += 1;
        Ok("added".into())
    }
}

/// A pre-check that answers `reply` and notes each token it is given.
struct FakePrecheck {
    reply: Mutex<crate::claude_precheck::Precheck>,
    seen: Mutex<Vec<String>>,
}

impl crate::claude_precheck::TokenPrecheck for Arc<FakePrecheck> {
    fn precheck<'a>(
        &'a self,
        token: &'a str,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = crate::claude_precheck::Precheck> + Send + 'a>,
    > {
        self.seen.lock().unwrap().push(token.to_string());
        let r = self.reply.lock().unwrap().clone();
        Box::pin(async move { r })
    }
}

struct Rig {
    env: GuidedEnv<FakeOptions>,
    precheck: Arc<FakePrecheck>,
    shell: Arc<FakeShell>,
    provider: Arc<FakeProvider>,
    server: Arc<FakeServer>,
    claude: Arc<FakeClaude>,
}

fn out(code: i32, s: &str) -> Output {
    Output {
        code,
        stdout: s.into(),
        ..Default::default()
    }
}
fn on() -> Output {
    out(
        0,
        "MCP server: on, listening on 127.0.0.1:17800, 0 clients\n",
    )
}
fn off() -> Output {
    out(0, "MCP server: off\n")
}

fn good_options() -> Value {
    json!({
        "providers_to_name": [{"provider": "claude-code", "needs_credential": true}],
        "providers_existing": [{"provider": "claude-code", "type": "claude"}],
        "images": [{"image": "claude-code:latest", "built": true}],
    })
}

/// An env in `home` whose osh program is an (empty) file there, so it is "installed".
fn rig(home: &Path, options: Value) -> Rig {
    let mut cfg = Config::load_or_init(home, Some(home.join("tickets"))).unwrap();
    let osh = home.join("bin/osh");
    std::fs::create_dir_all(osh.parent().unwrap()).unwrap();
    std::fs::write(&osh, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&osh, std::fs::Permissions::from_mode(0o755)).unwrap();
    cfg.osh.program = osh;
    let shell = Arc::new(FakeShell::new());
    let provider = Arc::new(FakeProvider::default());
    let server = Arc::new(FakeServer::default());
    let claude = Arc::new(FakeClaude {
        registered: Ok(true),
        adds: Mutex::new(0),
    });
    let precheck = Arc::new(FakePrecheck {
        reply: Mutex::new(crate::claude_precheck::Precheck::Works),
        seen: Mutex::new(vec![]),
    });
    let env = GuidedEnv {
        precheck: Box::new(precheck.clone()),
        cfg,
        home: home.to_path_buf(),
        shell: Box::new(Shared(shell.clone())),
        probe: Arc::new(FakeProbe::default()),
        options: FakeOptions(Ok(options)),
        provider: Box::new(provider.clone()),
        server: Box::new(server.clone()),
        claude: Box::new(claude.clone()),
        // nothing found anywhere but where a test puts it
        places: Places {
            path: Some(home.join("path").into_os_string()),
            fallbacks: vec![home.join("local-bin")],
        },
        osh_install: stand_in("install osh"),
        claude_install: stand_in("install claude"),
        voice_setup: stand_in("set voice up"),
        voice_missing: Box::new(|| vec!["the speech model".into()]),
        ports: Box::new(crate::port_holder::FreePorts),
        osh_upgrade: Box::new(|_| crate::setup::install::OshUpgrade {
            command: stand_in("upgrade osh"),
            caveat: None,
        }),
    };
    Rig {
        env,
        precheck,
        shell,
        provider,
        server,
        claude,
    }
}

/// A pane command that is never run here.
fn stand_in(shown: &str) -> PaneCommand {
    PaneCommand {
        program: "/bin/true".into(),
        args: vec![],
        env: vec![],
        shown: shown.into(),
    }
}

/// An executable `name` in `dir`.
fn program_in(dir: &Path, name: &str) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let p = dir.join(name);
    std::fs::write(&p, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}

fn ran(r: &Report) -> Vec<(&str, &str)> {
    r.ran
        .iter()
        .map(|x| (x.cmd.as_str(), x.note.as_str()))
        .collect()
}

#[tokio::test]
async fn missing_osh_needs_install() {
    let d = tempfile::tempdir().unwrap();
    let mut r = rig(d.path(), good_options());
    r.env.cfg.osh.program = d.path().join("nope");
    let rep = verify(&r.env, StepId::OshSandboxes).await;
    let install = Outcome::NeedsYou(NeedsYou::InstallOsh {
        with: "install osh".into(),
    });
    assert_eq!(rep.outcome, install);
    assert!(r.shell.calls().is_empty(), "{:?}", r.shell.calls());
    let rep = act(&r.env, StepId::OshSandboxes).await;
    assert_eq!(rep.outcome, install);
}

#[tokio::test]
async fn osh_installed_into_local_bin_is_found_and_run_from_there() {
    let d = tempfile::tempdir().unwrap();
    let mut r = rig(d.path(), good_options());
    // the config's plain name, not on PATH: the installer put it in ~/.local/bin
    r.env.cfg.osh.program = "osh".into();
    let rep = verify(&r.env, StepId::OshSandboxes).await;
    assert!(matches!(
        rep.outcome,
        Outcome::NeedsYou(NeedsYou::InstallOsh { .. })
    ));
    let osh = program_in(&d.path().join("local-bin"), "osh");
    assert_eq!(r.env.osh_program(), osh);
    assert_eq!(r.env.osh_cfg().osh.program, osh);
    r.shell.script("doctor", vec![out(0, "ok\n")]);
    let rep = verify(&r.env, StepId::OshSandboxes).await;
    assert_eq!(rep.outcome, PASSED);
    // on PATH, the plain name is what runs
    program_in(&d.path().join("path"), "osh");
    assert_eq!(r.env.osh_program(), PathBuf::from("osh"));
}

#[tokio::test]
async fn a_configured_osh_path_wins_over_path_and_local_bin() {
    let d = tempfile::tempdir().unwrap();
    let r = rig(d.path(), good_options());
    program_in(&d.path().join("path"), "osh");
    program_in(&d.path().join("local-bin"), "osh");
    assert_eq!(r.env.osh_program(), d.path().join("bin/osh"));
}

#[tokio::test]
async fn claude_code_is_checked_on_path_then_local_bin() {
    let d = tempfile::tempdir().unwrap();
    let r = rig(d.path(), good_options());
    let install = Outcome::NeedsYou(NeedsYou::InstallClaude {
        with: "install claude".into(),
    });
    assert_eq!(verify(&r.env, StepId::ClaudeCode).await.outcome, install);
    // act only checks: the screen runs the install in its pane
    assert_eq!(act(&r.env, StepId::ClaudeCode).await.outcome, install);
    assert!(r.shell.calls().is_empty());
    let claude = program_in(&d.path().join("local-bin"), "claude");
    assert_eq!(r.env.claude_program(), Some(claude));
    assert_eq!(verify(&r.env, StepId::ClaudeCode).await.outcome, PASSED);
    let on_path = program_in(&d.path().join("path"), "claude");
    assert_eq!(r.env.claude_program(), Some(on_path));
    assert_eq!(act(&r.env, StepId::ClaudeCode).await.outcome, PASSED);
}

#[tokio::test]
async fn doctor_missing_asks_for_osh_setup() {
    let d = tempfile::tempdir().unwrap();
    let r = rig(d.path(), good_options());
    r.shell.script(
        "doctor",
        vec![out(
            1,
            "MISSING  openshell  (osh setup installs it)\nok       ssh\n",
        )],
    );
    let rep = verify(&r.env, StepId::OshSandboxes).await;
    assert_eq!(
        rep.outcome,
        Outcome::NeedsYou(NeedsYou::RunOshSetup {
            missing: "MISSING  openshell  (osh setup installs it)".into()
        })
    );
    assert_eq!(
        ran(&rep),
        [
            ("osh --version", "osh 0.9.0"),
            ("osh doctor", "MISSING  openshell  (osh setup installs it)")
        ]
    );
    r.shell
        .script("doctor", vec![out(0, "ok       openshell\n")]);
    let rep = act(&r.env, StepId::OshSandboxes).await;
    assert_eq!(rep.outcome, Outcome::Passed { note: None });
}

#[tokio::test]
async fn osh_mcp_act_starts_and_saves_the_token() {
    let d = tempfile::tempdir().unwrap();
    let r = rig(d.path(), good_options());
    r.shell.script("mcp status", vec![off(), on()]);
    r.shell.script("mcp start --yes", vec![out(0, "")]);
    r.shell.script("mcp token", vec![out(0, "s3cr3t\n")]);
    let rep = act(&r.env, StepId::OshMcp).await;
    assert_eq!(rep.outcome, Outcome::Passed { note: None });
    let file = d.path().join("osh-token");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "s3cr3t\n");
    let mode = std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    // Now it is done, and verify says so.
    let rep = verify(&r.env, StepId::OshMcp).await;
    assert_eq!(rep.outcome, Outcome::Passed { note: None });
}

#[tokio::test]
async fn osh_mcp_still_off_fails_after_the_wait() {
    let d = tempfile::tempdir().unwrap();
    let r = rig(d.path(), good_options());
    r.shell.script("mcp status", vec![off(), off()]);
    r.shell.script("mcp start --yes", vec![out(0, "")]);
    let rep = act(&r.env, StepId::OshMcp).await;
    let Outcome::Failed(why) = &rep.outcome else {
        panic!("not failed: {:?}", rep.outcome)
    };
    assert!(
        why.starts_with("osh's MCP server is still off 14 s after `osh mcp start`"),
        "{why}"
    );
    if cfg!(target_os = "linux") {
        assert!(
            why.contains("journalctl --user -u osh-mcp.service"),
            "{why}"
        );
    }
    // The 30 asks after the start are one entry with a count.
    assert_eq!(
        ran(&rep),
        [
            ("osh mcp status", "MCP server: off"),
            ("osh mcp start --yes", ""),
            ("osh mcp status", "MCP server: off (asked 30 times)"),
        ]
    );
}

#[tokio::test]
async fn osh_mcp_off_twice_then_on_passes() {
    let d = tempfile::tempdir().unwrap();
    let r = rig(d.path(), good_options());
    // The first ask (before the start) and two after it say off; then it is on.
    r.shell
        .script("mcp status", vec![off(), off(), off(), on()]);
    r.shell.script("mcp start --yes", vec![out(0, "")]);
    r.shell.script("mcp token", vec![out(0, "s3cr3t\n")]);
    let rep = act(&r.env, StepId::OshMcp).await;
    assert_eq!(rep.outcome, Outcome::Passed { note: None });
}

#[tokio::test]
async fn osh_mcp_verify_off_is_not_yet() {
    let d = tempfile::tempdir().unwrap();
    let r = rig(d.path(), good_options());
    r.shell.script("mcp status", vec![off()]);
    let rep = verify(&r.env, StepId::OshMcp).await;
    assert_eq!(rep.outcome, Outcome::Failed(String::new()));
    // On, but no token file yet: still not done.
    r.shell.script("mcp status", vec![on()]);
    let rep = verify(&r.env, StepId::OshMcp).await;
    assert_eq!(rep.outcome, Outcome::Failed(String::new()));
}

#[tokio::test]
async fn ran_keeps_output_only_of_status_and_doctor() {
    let d = tempfile::tempdir().unwrap();
    let r = rig(d.path(), good_options());
    r.shell.script("mcp status", vec![on()]);
    r.shell.script("mcp token", vec![out(0, "s3cr3t-osh\n")]);
    let rep = act(&r.env, StepId::OshMcp).await;
    assert_eq!(rep.outcome, Outcome::Passed { note: None });
    for x in &rep.ran {
        assert!(!x.note.contains("s3cr3t-osh"), "{x:?}");
    }
    assert!(
        ran(&rep).contains(&("osh mcp token", "")),
        "{:?}",
        ran(&rep)
    );
    assert!(
        ran(&rep).contains(&(
            "osh mcp status",
            "MCP server: on, listening on 127.0.0.1:17800, 0 clients"
        )),
        "{:?}",
        ran(&rep)
    );
}

#[tokio::test]
async fn ran_notes_a_bad_exit_and_a_spawn_error() {
    let d = tempfile::tempdir().unwrap();
    let r = rig(d.path(), good_options());
    r.shell.script("mcp status", vec![on()]);
    r.shell.script("mcp token", vec![out(3, "")]);
    let rep = act(&r.env, StepId::OshMcp).await;
    assert!(matches!(rep.outcome, Outcome::Failed(ref w) if w.contains("gave no token")));
    assert!(ran(&rep).contains(&("osh mcp token", "exit 3")));
    // No script for `config get ...`: the fake's spawn error.
    let rep = act(&r.env, StepId::Attachments).await;
    assert!(
        ran(&rep).contains(&("osh config get mcp.share_roots", "could not run")),
        "{:?}",
        ran(&rep)
    );
}

#[tokio::test]
async fn attachments_verify_and_act() {
    let d = tempfile::tempdir().unwrap();
    let r = rig(d.path(), good_options());
    let dir = crate::runner::shares_dir(d.path()).display().to_string();
    r.shell
        .script("config get mcp.allow_share", vec![out(0, "false\n")]);
    r.shell
        .script("config get mcp.share_roots", vec![out(0, "/elsewhere\n")]);
    let rep = verify(&r.env, StepId::Attachments).await;
    assert_eq!(rep.outcome, Outcome::Failed(String::new()));
    r.shell
        .script("config set mcp.allow_share true", vec![out(0, "")]);
    r.shell.script(
        &format!("config set mcp.share_roots /elsewhere:{dir}"),
        vec![out(0, "")],
    );
    let rep = act(&r.env, StepId::Attachments).await;
    assert_eq!(rep.outcome, Outcome::Passed { note: None });
    r.shell
        .script("config get mcp.allow_share", vec![out(0, "true\n")]);
    r.shell.script(
        "config get mcp.share_roots",
        vec![out(0, &format!("/elsewhere:{dir}\n"))],
    );
    let rep = verify(&r.env, StepId::Attachments).await;
    assert_eq!(rep.outcome, Outcome::Passed { note: None });
}

#[tokio::test]
async fn verify_changes_nothing() {
    let d = tempfile::tempdir().unwrap();
    let r = rig(d.path(), good_options());
    r.shell.script("doctor", vec![out(0, "ok\n")]);
    r.shell.script("mcp status", vec![off()]);
    r.shell
        .script("config get mcp.allow_share", vec![out(0, "false\n")]);
    r.shell
        .script("config get mcp.share_roots", vec![out(0, "\n")]);
    let list = |p: &Path| -> Vec<String> {
        walk(p)
            .into_iter()
            .map(|x| x.display().to_string())
            .collect()
    };
    let before = list(d.path());
    for step in StepId::ALL {
        let _ = verify(&r.env, step).await;
    }
    for (c, _) in r.shell.calls() {
        for bad in ["start", "set", "stop", "token"] {
            assert!(!c.contains(bad), "verify ran `osh {c}`");
        }
    }
    assert_eq!(*r.server.starts.lock().unwrap(), 0);
    assert_eq!(*r.claude.adds.lock().unwrap(), 0);
    assert!(r.provider.calls.lock().unwrap().is_empty());
    assert_eq!(list(d.path()), before);
}

fn walk(p: &Path) -> Vec<PathBuf> {
    let mut v = Vec::new();
    for e in std::fs::read_dir(p).unwrap().flatten() {
        v.push(e.path());
        if e.path().is_dir() {
            v.extend(walk(&e.path()));
        }
    }
    v.sort();
    v
}

#[tokio::test]
async fn voice_control_is_done_when_nothing_is_missing() {
    let d = tempfile::tempdir().unwrap();
    let mut r = rig(d.path(), json!({}));
    let want = Outcome::NeedsYou(NeedsYou::SetUpVoice {
        missing: vec!["the speech model".into()],
        with: "set voice up".into(),
    });
    assert_eq!(verify(&r.env, StepId::Voice).await.outcome, want);
    assert_eq!(act(&r.env, StepId::Voice).await.outcome, want);
    r.env.voice_missing = Box::new(Vec::new);
    assert_eq!(act(&r.env, StepId::Voice).await.outcome, PASSED);
}

#[tokio::test]
async fn claude_agents_without_the_provider_wants_the_token() {
    let d = tempfile::tempdir().unwrap();
    let mut o = good_options();
    o["providers_existing"] = json!([]);
    let r = rig(d.path(), o);
    let rep = verify(&r.env, StepId::ClaudeAgents).await;
    assert_eq!(
        rep.outcome,
        Outcome::NeedsYou(NeedsYou::ClaudeToken { said: None })
    );
    let rep = act(&r.env, StepId::ClaudeAgents).await;
    assert_eq!(
        rep.outcome,
        Outcome::NeedsYou(NeedsYou::ClaudeToken { said: None })
    );
}

#[tokio::test]
async fn claude_agents_other_providers_get_the_fix() {
    let d = tempfile::tempdir().unwrap();
    let mut r = rig(d.path(), good_options());
    r.env
        .cfg
        .contexts
        .get_mut("personal")
        .unwrap()
        .providers
        .push("nonesuch".into());
    let rep = verify(&r.env, StepId::ClaudeAgents).await;
    assert_eq!(
        rep.outcome,
        Outcome::NeedsYou(NeedsYou::OtherProviders {
            fix: "osh has no provider or profile named nonesuch: fix `providers` in the millhouse config".into()
        })
    );
}

#[tokio::test]
async fn claude_agents_options_error_fails() {
    let d = tempfile::tempdir().unwrap();
    let mut r = rig(d.path(), good_options());
    r.env.options = FakeOptions(Err(OshError::Bad("no osh".into())));
    let rep = verify(&r.env, StepId::ClaudeAgents).await;
    assert!(matches!(rep.outcome, Outcome::Failed(ref w) if w.contains("no osh")));
}

#[tokio::test]
async fn an_unbuilt_image_is_a_note_not_a_failure() {
    let d = tempfile::tempdir().unwrap();
    let mut o = good_options();
    o["images"] = json!([{"image": "claude-code:latest", "built": false}]);
    let r = rig(d.path(), o);
    let rep = verify(&r.env, StepId::ClaudeAgents).await;
    assert_eq!(
        rep.outcome,
        Outcome::Passed {
            note: Some("claude-code:latest not built yet: osh builds it on the first run".into())
        }
    );
}

#[tokio::test]
async fn provider_already_there_passes_on_reverify() {
    let d = tempfile::tempdir().unwrap();
    let r = rig(d.path(), good_options());
    *r.provider.reply.lock().unwrap() =
        Some("osh mcp provider add exited with 1: provider claude-code already exists".into());
    let rep = store_claude_token(&r.env, "sk-ant-oat01-test", false).await;
    assert_eq!(rep.outcome, Outcome::Passed { note: None });
    // Already there: the pasted token replaces its credential.
    assert_eq!(
        *r.provider.calls.lock().unwrap(),
        ["claude-code", "update claude-code"]
    );
    assert_eq!(rep.ran[1].cmd, "osh mcp provider add claude-code");
    assert_eq!(
        (rep.ran[2].cmd.as_str(), rep.ran[2].note.as_str()),
        ("osh mcp provider update claude-code", "token sent on stdin")
    );
}

#[tokio::test]
async fn a_failed_update_of_an_existing_provider_is_a_failure_without_the_token() {
    let d = tempfile::tempdir().unwrap();
    let r = rig(d.path(), good_options());
    *r.provider.reply.lock().unwrap() =
        Some("osh mcp provider add exited with 1: provider claude-code already exists".into());
    *r.provider.update_reply.lock().unwrap() =
        Some("osh mcp provider update exited with 1: refused".into());
    let rep = store_claude_token(&r.env, "tok-test-value", false).await;
    let Outcome::Failed(why) = &rep.outcome else {
        panic!("{:?}", rep.outcome)
    };
    assert_eq!(why, "osh mcp provider update exited with 1: refused");
}

#[test]
fn provider_update_sends_the_token_on_stdin_only_and_redacts_errors() {
    let d = tempfile::tempdir().unwrap();
    let argv = d.path().join("argv");
    let stdin = d.path().join("stdin");
    let program = script(
        d.path(),
        &format!(
            "echo \"$@\" > '{}'; cat > '{}'; echo 'Updated credentials for claude-code'",
            argv.display(),
            stdin.display()
        ),
    );
    let p = OshProviderAdd {
        program,
        limit: Duration::from_secs(10),
    };
    assert_eq!(p.update("claude-code", "tok-test-value"), Ok(()));
    assert_eq!(
        std::fs::read_to_string(&argv).unwrap().trim(),
        "mcp provider update claude-code"
    );
    assert_eq!(std::fs::read_to_string(&stdin).unwrap(), "tok-test-value");
    let program = script(d.path(), "read t; echo \"osh: mcp: bad $t\" >&2; exit 2");
    let p = OshProviderAdd {
        program,
        limit: Duration::from_secs(10),
    };
    let e = p.update("claude-code", "tok-test-value").unwrap_err();
    assert_eq!(
        e,
        "osh mcp provider update exited with 2: osh: mcp: bad [token]"
    );
}

#[tokio::test]
async fn stored_token_is_sent_and_reverified() {
    let d = tempfile::tempdir().unwrap();
    let r = rig(d.path(), good_options());
    let rep = store_claude_token(&r.env, "sk-ant-oat01-test", false).await;
    assert_eq!(rep.outcome, Outcome::Passed { note: None });
    assert_eq!(
        ran(&rep),
        [
            (
                "claude -p (the pasted token's check)",
                "Claude accepted the token"
            ),
            ("osh mcp provider add claude-code", "token sent on stdin")
        ]
    );
    assert_eq!(*r.precheck.seen.lock().unwrap(), ["sk-ant-oat01-test"]);
}

#[tokio::test]
async fn a_refused_or_unchecked_token_is_never_stored_and_y_stores_it_unchecked() {
    use crate::claude_precheck::Precheck;
    let d = tempfile::tempdir().unwrap();
    let r = rig(d.path(), good_options());
    // Refused by Claude: nothing stored, the reason said (without the token).
    *r.precheck.reply.lock().unwrap() =
        Precheck::Refused("401 OAuth access token is invalid: sk-ant-oat01-test".into());
    let rep = store_claude_token(&r.env, " sk-ant-oat01-test\n", false).await;
    assert_eq!(
        rep.outcome,
        Outcome::NeedsYou(NeedsYou::ClaudeToken {
            said: Some(TokenSaid::Refused(
                "this token was refused by Claude: 401 OAuth access token is invalid: [token]"
                    .into()
            ))
        })
    );
    assert!(
        r.provider.calls.lock().unwrap().is_empty(),
        "a refused token was stored"
    );
    assert!(!format!("{rep:?}").contains("sk-ant-oat01-test"));
    // Could not tell: nothing stored either.
    *r.precheck.reply.lock().unwrap() = Precheck::Unchecked("offline".into());
    let rep = store_claude_token(&r.env, "sk-ant-oat01-test", false).await;
    assert_eq!(
        rep.outcome,
        Outcome::NeedsYou(NeedsYou::ClaudeToken {
            said: Some(TokenSaid::Unchecked(
                "could not check the token: offline".into()
            ))
        })
    );
    assert!(r.provider.calls.lock().unwrap().is_empty());
    // Store anyway: no pre-check, stored.
    let seen = r.precheck.seen.lock().unwrap().len();
    let rep = store_claude_token(&r.env, "sk-ant-oat01-test", true).await;
    assert_eq!(rep.outcome, Outcome::Passed { note: None });
    assert_eq!(
        r.precheck.seen.lock().unwrap().len(),
        seen,
        "store anyway checked it"
    );
    assert_eq!(*r.provider.calls.lock().unwrap(), ["claude-code"]);
    assert_eq!(
        ran(&rep)[0],
        (
            "claude -p (the pasted token's check)",
            "skipped: you chose to store it anyway"
        )
    );
}

#[tokio::test]
async fn a_failed_add_is_a_failure_without_the_token() {
    let d = tempfile::tempdir().unwrap();
    let r = rig(d.path(), good_options());
    *r.provider.reply.lock().unwrap() =
        Some("osh mcp provider add exited with 2: bad sk-ant-oat01-test".into());
    let rep = store_claude_token(&r.env, "sk-ant-oat01-test", false).await;
    let Outcome::Failed(why) = &rep.outcome else {
        panic!("{:?}", rep.outcome)
    };
    assert!(why.contains("exited with 2"), "{why}");
    assert!(!why.contains("sk-ant-oat01-test"), "{why}");
    assert!(!format!("{rep:?}").contains("sk-ant-oat01-test"));
}

#[tokio::test]
async fn server_step_starts_then_passes() {
    let d = tempfile::tempdir().unwrap();
    let r = rig(d.path(), good_options());
    let rep = verify(&r.env, StepId::MillhouseServer).await;
    assert_eq!(rep.outcome, Outcome::Failed(String::new()));
    let rep = act(&r.env, StepId::MillhouseServer).await;
    assert_eq!(rep.outcome, Outcome::Passed { note: None });
    assert_eq!(*r.server.starts.lock().unwrap(), 1);
}

#[tokio::test]
async fn connect_claude_reports_not_registered() {
    let d = tempfile::tempdir().unwrap();
    let mut r = rig(d.path(), good_options());
    let claude = Arc::new(FakeClaude {
        registered: Ok(false),
        adds: Mutex::new(0),
    });
    r.env.claude = Box::new(claude.clone());
    let rep = verify(&r.env, StepId::ConnectClaude).await;
    assert_eq!(
        rep.outcome,
        Outcome::NeedsYou(NeedsYou::NotConnected { why: None })
    );
    r.env.claude = Box::new(Arc::new(FakeClaude {
        registered: Err("claude did not answer in time".into()),
        adds: Mutex::new(0),
    }));
    let rep = verify(&r.env, StepId::ConnectClaude).await;
    assert_eq!(
        rep.outcome,
        Outcome::NeedsYou(NeedsYou::NotConnected {
            why: Some("claude did not answer in time".into())
        })
    );
    r.env.claude = Box::new(claude.clone());
    let rep = act(&r.env, StepId::ConnectClaude).await;
    assert_eq!(rep.outcome, Outcome::Passed { note: None });
    assert_eq!(*claude.adds.lock().unwrap(), 1);
}

/// A fake `osh` script in a temp dir.
fn script(dir: &Path, body: &str) -> String {
    let p = dir.join("osh");
    std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p.display().to_string()
}

#[test]
fn provider_add_sends_the_token_on_stdin_only() {
    let d = tempfile::tempdir().unwrap();
    let argv = d.path().join("argv");
    let stdin = d.path().join("stdin");
    let program = script(
        d.path(),
        &format!(
            "echo \"$@\" > '{}'; cat > '{}'",
            argv.display(),
            stdin.display()
        ),
    );
    let p = OshProviderAdd {
        program,
        limit: Duration::from_secs(10),
    };
    assert_eq!(p.add("claude-code", "sk-ant-oat01-test"), Ok(()));
    assert_eq!(
        std::fs::read_to_string(&argv).unwrap().trim(),
        "mcp provider add claude-code"
    );
    assert_eq!(
        std::fs::read_to_string(&stdin).unwrap(),
        "sk-ant-oat01-test"
    );
}

#[test]
fn provider_add_error_is_redacted() {
    let d = tempfile::tempdir().unwrap();
    let program = script(
        d.path(),
        "cat >/dev/null; echo \"bad sk-ant-oat01-test\" >&2; exit 1",
    );
    let p = OshProviderAdd {
        program,
        limit: Duration::from_secs(10),
    };
    let e = p.add("claude-code", "sk-ant-oat01-test").unwrap_err();
    assert!(
        e.starts_with("osh mcp provider add exited with 1: bad"),
        "{e}"
    );
    assert!(!e.contains("sk-ant-oat01-test"), "{e}");
}

#[test]
fn a_token_cut_off_at_the_end_of_stderr_is_redacted() {
    let token = "sk-ant-oat01-abcdefghijklmnop";
    assert_eq!(
        redact_line("bad sk-ant-oat01-abcdefg", token),
        "bad [token]"
    );
    assert_eq!(redact_line("all fine", token), "all fine");
}

/// The env of `rig` with the real `OshProviderAdd` running `program`.
fn with_osh_add(r: &mut Rig, program: String) {
    r.env.provider = Box::new(OshProviderAdd {
        program,
        limit: Duration::from_secs(10),
    });
}

#[tokio::test]
async fn a_token_cut_off_by_the_stderr_limit_is_still_redacted() {
    let d = tempfile::tempdir().unwrap();
    let mut r = rig(d.path(), good_options());
    // 390 characters, then the token osh read: stderr is kept only to 400 characters, so
    // the line ends in the token's first 10 characters
    let program = script(
        d.path(),
        &format!(
            "read t; printf '%s %s\\n' '{}' \"$t\" >&2; exit 1",
            "x".repeat(389)
        ),
    );
    with_osh_add(&mut r, program);
    let token = "sk-ant-oat01-abcdefghijklmnop";
    let rep = store_claude_token(&r.env, token, false).await;
    let Outcome::Failed(why) = &rep.outcome else {
        panic!("{:?}", rep.outcome)
    };
    assert!(why.ends_with("x [token]"), "{why}");
    let shown = format!("{rep:?}");
    assert!(!shown.contains(&token[..9]), "{shown}");
}

#[tokio::test]
async fn a_padded_token_is_trimmed_before_it_is_sent_and_redacted() {
    let d = tempfile::tempdir().unwrap();
    let mut r = rig(d.path(), good_options());
    let stdin = d.path().join("stdin");
    // osh trims what it reads, and its error holds the trimmed token
    let program = script(
        d.path(),
        &format!(
            "cat > '{}'; t=$(tr -d ' \\n' < '{}'); echo \"bad $t\" >&2; exit 1",
            stdin.display(),
            stdin.display()
        ),
    );
    with_osh_add(&mut r, program);
    let rep = store_claude_token(&r.env, "  sk-ant-oat01-test \n", false).await;
    assert_eq!(
        std::fs::read_to_string(&stdin).unwrap(),
        "sk-ant-oat01-test"
    );
    let shown = format!("{rep:?}");
    assert!(shown.contains("bad [token]"), "{shown}");
    assert!(!shown.contains("sk-ant-oat01-test"), "{shown}");
}

#[tokio::test]
async fn osh_mcp_verify_shows_an_osh_error() {
    let d = tempfile::tempdir().unwrap();
    let r = rig(d.path(), good_options());
    r.shell.script("mcp status", vec![out(2, "")]);
    let rep = verify(&r.env, StepId::OshMcp).await;
    assert_eq!(
        rep.outcome,
        Outcome::Failed("`osh mcp status` exited with 2".into())
    );
}

#[test]
fn provider_add_has_a_hard_limit() {
    let d = tempfile::tempdir().unwrap();
    let program = script(d.path(), "exec sleep 30");
    let p = OshProviderAdd {
        program,
        limit: Duration::from_millis(500),
    };
    let t = Instant::now();
    let e = p.add("claude-code", "sk-ant-oat01-test").unwrap_err();
    assert!(e.contains("did not finish"), "{e}");
    assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
}

#[test]
fn the_token_prefix_is_claudes() {
    assert_eq!(CLAUDE_TOKEN_PREFIX, "sk-ant-oat01-");
}

#[test]
fn the_step_futures_can_be_spawned() {
    fn send<T: Send>(_: &T) {}
    let d = tempfile::tempdir().unwrap();
    let r = rig(d.path(), good_options());
    send(&verify(&r.env, StepId::OshMcp));
    send(&act(&r.env, StepId::ClaudeAgents));
    send(&store_claude_token(&r.env, "x", false));
}

/// The env of `rig` with the real guided shell running the fake `osh` script `body`.
fn with_guided_shell(r: &mut Rig, dir: &Path, body: &str) {
    let program = script(dir, body);
    r.env.cfg.osh.program = PathBuf::from(program);
    r.env.shell = Box::new(GuidedShell::new(dir.join("osh-token")));
}

#[tokio::test]
async fn osh_errors_go_into_the_step_not_onto_the_screen() {
    let d = tempfile::tempdir().unwrap();
    let mut r = rig(d.path(), good_options());
    with_guided_shell(
        &mut r,
        d.path(),
        "echo 'some progress' >&2; echo 'osh: mcp: the container runtime is not running' >&2; exit 2",
    );
    let rep = verify(&r.env, StepId::OshMcp).await;
    assert_eq!(
        rep.outcome,
        Outcome::Failed(
            "`osh mcp status` exited with 2: osh: mcp: the container runtime is not running".into()
        )
    );
    assert_eq!(
        ran(&rep),
        [(
            "osh mcp status",
            "exit 2: osh: mcp: the container runtime is not running"
        )]
    );
}

#[tokio::test]
async fn the_osh_token_is_cut_out_of_osh_errors() {
    let d = tempfile::tempdir().unwrap();
    let mut r = rig(d.path(), good_options());
    crate::setup::write_secret_file(&d.path().join("osh-token"), "osh-tok-0123456789\n").unwrap();
    with_guided_shell(
        &mut r,
        d.path(),
        "echo 'refused osh-tok-0123456789 here' >&2; exit 1",
    );
    let rep = verify(&r.env, StepId::OshMcp).await;
    let shown = format!("{rep:?}");
    assert!(shown.contains("refused [token] here"), "{shown}");
    assert!(!shown.contains("osh-tok-0123456789"), "{shown}");
}

#[test]
fn the_guided_shell_keeps_nothing_osh_mcp_token_says_on_stderr() {
    let d = tempfile::tempdir().unwrap();
    let program = script(d.path(), "echo 'tok-on-stderr' >&2; exit 1");
    let sh = GuidedShell::new(d.path().join("osh-token"));
    let o = sh
        .run(Path::new(&program), &["mcp", "token"], false)
        .unwrap();
    assert_eq!((o.code, o.stderr.as_str()), (1, ""));
    let o = sh.run(Path::new(&program), &["doctor"], false).unwrap();
    assert_eq!(o.stderr, "tok-on-stderr");
}

#[test]
fn the_guided_shell_never_takes_the_terminal() {
    let d = tempfile::tempdir().unwrap();
    let program = script(d.path(), "exit 0");
    let sh = GuidedShell::new(d.path().join("osh-token"));
    let e = sh
        .run(Path::new(&program), &["mcp", "secret", "set", "x"], true)
        .err()
        .unwrap();
    assert!(e.to_string().contains("needs a terminal"), "{e}");
}

#[test]
fn a_hung_osh_check_is_killed_with_its_children_at_the_limit() {
    let d = tempfile::tempdir().unwrap();
    let pid_file = d.path().join("pid");
    let program = script(
        d.path(),
        &format!("sleep 30 & echo $! > '{}'; wait", pid_file.display()),
    );
    let mut sh = GuidedShell::new(d.path().join("osh-token"));
    sh.check_limit = Duration::from_millis(300);
    let t = Instant::now();
    let e = sh
        .run(Path::new(&program), &["doctor"], false)
        .err()
        .unwrap();
    assert_eq!(e.kind(), io::ErrorKind::TimedOut);
    assert!(
        e.to_string()
            .contains("`osh doctor` did not finish in 300 ms"),
        "{e}"
    );
    assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
    let pid: i32 = std::fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    // The grandchild got SIGKILL with the group; it is gone once its new parent reaped it.
    let gone = Instant::now() + Duration::from_secs(5);
    // SAFETY: signal 0 only asks whether the pid exists.
    while unsafe { libc::kill(pid, 0) } == 0 {
        assert!(
            Instant::now() < gone,
            "the child osh started is still alive"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[tokio::test]
async fn an_osh_server_older_than_osh_is_not_yet_and_act_restarts_it() {
    let d = tempfile::tempdir().unwrap();
    let mut r = rig(d.path(), good_options());
    crate::setup::write_secret_file(&d.path().join("osh-token"), "s3cr3t\n").unwrap();
    let at = |s: u64| SystemTime::UNIX_EPOCH + Duration::from_secs(s);
    r.env.probe = Arc::new(FakeProbe {
        binary: Some(at(2_000)),
        started: Some(at(1_000)),
    });
    r.shell.script("mcp status", vec![on()]);
    let rep = verify(&r.env, StepId::OshMcp).await;
    assert_eq!(rep.outcome, Outcome::Failed(String::new()));
    // Verify only looks: nothing was stopped or started.
    assert_eq!(
        r.shell.calls(),
        [("mcp status".to_string(), false)],
        "{:?}",
        r.shell.calls()
    );
    r.shell.script("mcp stop --yes", vec![out(0, "")]);
    r.shell.script("mcp start --yes", vec![out(0, "")]);
    r.shell.script("mcp token", vec![out(0, "s3cr3t\n")]);
    let rep = act(&r.env, StepId::OshMcp).await;
    assert_eq!(rep.outcome, Outcome::Passed { note: None });
    let calls: Vec<String> = r.shell.calls().into_iter().map(|c| c.0).collect();
    assert!(
        calls.contains(&"mcp stop --yes".to_string())
            && calls.contains(&"mcp start --yes".to_string()),
        "{calls:?}"
    );
    // A server that started after the binary was written passes.
    r.env.probe = Arc::new(FakeProbe {
        binary: Some(at(1_000)),
        started: Some(at(2_000)),
    });
    let rep = verify(&r.env, StepId::OshMcp).await;
    assert_eq!(rep.outcome, Outcome::Passed { note: None });
}

fn older(r: &Rig, version: &str) {
    r.shell
        .script("--version", vec![out(0, &format!("osh {version}\n"))]);
}

fn upgrade_needed(caveat: Option<&str>, path: &Path) -> Outcome {
    Outcome::NeedsYou(NeedsYou::UpgradeOsh {
        found: "0.6.0".into(),
        needed: "0.9.0".into(),
        path: path.display().to_string(),
        with: "upgrade osh".into(),
        caveat: caveat.map(String::from),
    })
}

#[tokio::test]
async fn an_osh_older_than_needed_is_a_needs_you_and_doctor_is_not_run() {
    let d = tempfile::tempdir().unwrap();
    let r = rig(d.path(), good_options());
    older(&r, "0.6.0");
    for rep in [
        verify(&r.env, StepId::OshSandboxes).await,
        act(&r.env, StepId::OshSandboxes).await,
    ] {
        assert_eq!(rep.outcome, upgrade_needed(None, &d.path().join("bin/osh")));
        assert_eq!(ran(&rep), [("osh --version", "osh 0.6.0")]);
    }
    assert!(!r.shell.calls().iter().any(|(a, _)| a == "doctor"));
}

#[tokio::test]
async fn the_upgrade_caveat_is_part_of_the_state() {
    let d = tempfile::tempdir().unwrap();
    let mut r = rig(d.path(), good_options());
    r.env.osh_upgrade = Box::new(|_| crate::setup::install::OshUpgrade {
        command: stand_in("upgrade osh"),
        caveat: Some("remove the old one".into()),
    });
    older(&r, "0.6.0");
    let rep = verify(&r.env, StepId::OshSandboxes).await;
    assert_eq!(
        rep.outcome,
        upgrade_needed(Some("remove the old one"), &d.path().join("bin/osh"))
    );
}

#[tokio::test]
async fn the_minimum_and_newer_osh_go_on_to_doctor() {
    for v in ["0.9.0", "0.10.1", "1.0.0"] {
        let d = tempfile::tempdir().unwrap();
        let r = rig(d.path(), good_options());
        older(&r, v);
        r.shell.script("doctor", vec![out(0, "ok\n")]);
        let rep = verify(&r.env, StepId::OshSandboxes).await;
        assert_eq!(rep.outcome, PASSED, "{v}");
    }
}

#[tokio::test]
async fn an_unreadable_version_does_not_block_but_the_step_says_so() {
    let d = tempfile::tempdir().unwrap();
    let r = rig(d.path(), good_options());
    older(&r, "unknown");
    r.shell.script("--version", vec![out(0, "hello\n")]);
    r.shell.script("doctor", vec![out(0, "ok\n")]);
    let rep = verify(&r.env, StepId::OshSandboxes).await;
    let Outcome::Passed { note: Some(n) } = rep.outcome else {
        panic!("{:?}", rep.outcome)
    };
    assert!(n.contains("version is unknown"), "{n}");
    assert!(n.contains("0.9.0"), "{n}");
}

#[tokio::test]
async fn after_the_upgrade_the_version_is_read_again_and_the_step_goes_on() {
    let d = tempfile::tempdir().unwrap();
    let r = rig(d.path(), good_options());
    r.shell.script(
        "--version",
        vec![out(0, "osh 0.6.0\n"), out(0, "osh 0.9.0\n")],
    );
    r.shell.script(
        "doctor",
        vec![out(1, "MISSING  openshell  (osh setup installs it)\n")],
    );
    let first = verify(&r.env, StepId::OshSandboxes).await;
    assert!(matches!(
        first.outcome,
        Outcome::NeedsYou(NeedsYou::UpgradeOsh { .. })
    ));
    // the pane's upgrade ended: the check (`act`) reads the new version and goes on
    let after = act(&r.env, StepId::OshSandboxes).await;
    assert!(matches!(
        after.outcome,
        Outcome::NeedsYou(NeedsYou::RunOshSetup { .. })
    ));
}

/// A port held by `holder`: a millhouse server (pid 4242) or nginx (pid 900). A SIGTERM to
/// the millhouse one frees the port.
struct FakePorts {
    free: Mutex<bool>,
    millhouse: bool,
    signals: Mutex<Vec<(u32, bool)>>,
}

impl FakePorts {
    fn held_by_millhouse() -> Arc<Self> {
        Arc::new(FakePorts {
            free: Mutex::new(false),
            millhouse: true,
            signals: Mutex::new(vec![]),
        })
    }
    fn held_by_nginx() -> Arc<Self> {
        Arc::new(FakePorts {
            free: Mutex::new(false),
            millhouse: false,
            signals: Mutex::new(vec![]),
        })
    }
}

impl crate::port_holder::PortOps for Arc<FakePorts> {
    fn free(&self, _: u16) -> bool {
        *self.free.lock().unwrap()
    }
    fn answers_as_millhouse(&self, _: u16) -> bool {
        self.millhouse
    }
    fn lock_pid(&self) -> Option<u32> {
        None
    }
    fn listener(&self, _: u16) -> Option<crate::port_holder::Listener> {
        let (pid, name) = if self.millhouse {
            (4242, "millhouse")
        } else {
            (900, "nginx")
        };
        Some(crate::port_holder::Listener {
            pid,
            name: name.into(),
        })
    }
    fn command_of(&self, pid: u32) -> Option<String> {
        Some(if pid == 4242 {
            "/usr/bin/millhouse serve --detached".into()
        } else {
            "nginx: master process".into()
        })
    }
    fn signal(&self, pid: u32, kill: bool) {
        self.signals.lock().unwrap().push((pid, kill));
        *self.free.lock().unwrap() = true;
    }
    fn alive(&self, _: u32) -> bool {
        !*self.free.lock().unwrap()
    }
}

#[tokio::test]
async fn an_older_server_on_the_port_is_named_and_not_touched_until_y() {
    let d = tempfile::tempdir().unwrap();
    let mut r = rig(d.path(), good_options());
    let ports = FakePorts::held_by_millhouse();
    r.env.ports = Box::new(ports.clone());
    let port = r.env.cfg.port;
    let old = Outcome::NeedsYou(NeedsYou::OldServer {
        port,
        pid: Some(4242),
    });
    assert_eq!(verify(&r.env, StepId::MillhouseServer).await.outcome, old);
    // `enter` (act) only looks again: nothing is stopped or started
    assert_eq!(act(&r.env, StepId::MillhouseServer).await.outcome, old);
    assert_eq!(*r.server.starts.lock().unwrap(), 0);
    assert!(ports.signals.lock().unwrap().is_empty());
    // `y`: it stops that pid, then starts the new server
    let rep = replace_old_server(&r.env).await;
    assert_eq!(rep.outcome, PASSED);
    assert_eq!(*ports.signals.lock().unwrap(), [(4242, false)]);
    assert_eq!(*r.server.starts.lock().unwrap(), 1);
    assert_eq!(
        ran(&rep),
        [
            (
                "stop the older millhouse server",
                "stopped the older millhouse server (pid 4242)"
            ),
            ("millhouse serve --detach", "")
        ]
    );
}

#[tokio::test]
async fn another_program_on_the_port_is_named_and_never_stopped() {
    let d = tempfile::tempdir().unwrap();
    let mut r = rig(d.path(), good_options());
    let ports = FakePorts::held_by_nginx();
    r.env.ports = Box::new(ports.clone());
    let Outcome::NeedsYou(NeedsYou::PortTaken { text }) =
        verify(&r.env, StepId::MillhouseServer).await.outcome
    else {
        panic!("not PortTaken")
    };
    assert!(text.contains("held by nginx (pid 900)"), "{text}");
    assert!(text.contains("config.toml"), "{text}");
    assert!(text.contains("port = <number>"), "{text}");
    let rep = act(&r.env, StepId::MillhouseServer).await;
    assert!(matches!(
        rep.outcome,
        Outcome::NeedsYou(NeedsYou::PortTaken { .. })
    ));
    assert_eq!(*r.server.starts.lock().unwrap(), 0);
    let rep = replace_old_server(&r.env).await;
    assert!(matches!(rep.outcome, Outcome::Failed(_)));
    assert!(ports.signals.lock().unwrap().is_empty());
    assert_eq!(*r.server.starts.lock().unwrap(), 0);
}

#[tokio::test]
async fn a_start_that_loses_the_port_says_who_holds_it() {
    let d = tempfile::tempdir().unwrap();
    let mut r = rig(d.path(), good_options());
    // free when looked at before the start, taken by the time it fails
    struct Late(Arc<FakePorts>, Mutex<u32>);
    impl crate::port_holder::PortOps for Late {
        fn free(&self, p: u16) -> bool {
            let mut n = self.1.lock().unwrap();
            *n += 1;
            *n == 1 || self.0.free(p)
        }
        fn answers_as_millhouse(&self, p: u16) -> bool {
            self.0.answers_as_millhouse(p)
        }
        fn lock_pid(&self) -> Option<u32> {
            None
        }
        fn listener(&self, p: u16) -> Option<crate::port_holder::Listener> {
            self.0.listener(p)
        }
        fn command_of(&self, p: u32) -> Option<String> {
            self.0.command_of(p)
        }
        fn signal(&self, p: u32, k: bool) {
            self.0.signal(p, k)
        }
        fn alive(&self, p: u32) -> bool {
            self.0.alive(p)
        }
    }
    r.env.ports = Box::new(Late(FakePorts::held_by_millhouse(), Mutex::new(0)));
    *r.server.fail.lock().unwrap() = Some("Error: Address already in use (os error 98)".into());
    let rep = act(&r.env, StepId::MillhouseServer).await;
    assert!(matches!(
        rep.outcome,
        Outcome::NeedsYou(NeedsYou::OldServer {
            pid: Some(4242),
            ..
        })
    ));
    assert_eq!(*r.server.starts.lock().unwrap(), 1);
    // any other failure stays a failure
    *r.server.fail.lock().unwrap() = Some("disk full".into());
    r.env.ports = Box::new(Late(FakePorts::held_by_millhouse(), Mutex::new(0)));
    let rep = act(&r.env, StepId::MillhouseServer).await;
    assert_eq!(rep.outcome, Outcome::Failed("disk full".into()));
}
