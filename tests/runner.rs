use millhouse::agent_setup::AgentSetup;
use millhouse::config::Config;
use millhouse::live::FirstLine;
use millhouse::osh::{AutoReply, FakeTransport, OshClient, OshError, OshTransport};
use millhouse::playbook::{
    Action, AttachmentNote, FOLLOW_UP, NOTE_SKIPPED, TicketFiles, legacy_plan,
};
use millhouse::runner::{CANCELLED_NOTE, CreateWait, Runner, RunnerExtras, SETUP_TAG, setup_hint};
use millhouse::runner_state::{KeptSession, RunRecord, RunnerState, RunnerStatus, TicketState};
use millhouse::store::{Filter, NewTicket, Store, TicketEntry, TicketPatch};
use millhouse::ticket::{Context, Priority, Status, Ticket};
use millhouse::transcripts::Transcripts;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tempfile::TempDir;

const POLL: Duration = Duration::from_millis(10);
const OSH_SECRET: &str = "osh-secret-token-value-5f3a9c";
const PERSONAL: &str =
    "[contexts.personal]\nrepo_url_template = \"https://example.com/{project}.git\"\n";

struct Env<T: OshTransport = Arc<FakeTransport>> {
    dir: TempDir,
    store: Store,
    fake: Arc<FakeTransport>,
    state: RunnerState,
    runner: Runner<T>,
    cfg: Config,
    status: RunnerStatus,
}

fn setup_with(max_concurrent: usize, contexts: &str) -> Env {
    setup_transport(max_concurrent, contexts, |f, _| f)
}

/// `wrap` builds the runner's transport around the scripted fake.
fn setup_transport<T: OshTransport>(
    max_concurrent: usize,
    contexts: &str,
    wrap: impl FnOnce(Arc<FakeTransport>, &Store) -> T,
) -> Env<T> {
    setup_full(
        max_concurrent,
        contexts,
        false,
        RunnerStatus::default(),
        POLL,
        wrap,
    )
}

/// As `setup_transport`; `playbooks`: the runner reads playbooks from `<dir>/playbooks`;
/// `poll`: the runner's poll interval.
fn setup_full<T: OshTransport>(
    max_concurrent: usize,
    contexts: &str,
    playbooks: bool,
    status: RunnerStatus,
    poll: Duration,
    wrap: impl FnOnce(Arc<FakeTransport>, &Store) -> T,
) -> Env<T> {
    setup_waits(
        max_concurrent,
        contexts,
        playbooks,
        status,
        poll,
        CreateWait::default(),
        wrap,
    )
}

/// As `setup_full`; `create_wait`: how a run waits for a sandbox osh may still be creating.
fn setup_waits<T: OshTransport>(
    max_concurrent: usize,
    contexts: &str,
    playbooks: bool,
    status: RunnerStatus,
    poll: Duration,
    create_wait: CreateWait,
    wrap: impl FnOnce(Arc<FakeTransport>, &Store) -> T,
) -> Env<T> {
    setup_agent(
        max_concurrent,
        contexts,
        playbooks,
        status,
        poll,
        create_wait,
        None,
        wrap,
    )
}

/// As `setup_waits`; `agent_setup`: what installs the owner's Claude setup in a new sandbox.
#[allow(clippy::too_many_arguments)]
fn setup_agent<T: OshTransport>(
    max_concurrent: usize,
    contexts: &str,
    playbooks: bool,
    status: RunnerStatus,
    poll: Duration,
    create_wait: CreateWait,
    agent_setup: Option<AgentSetup>,
    wrap: impl FnOnce(Arc<FakeTransport>, &Store) -> T,
) -> Env<T> {
    let dir = tempfile::tempdir().unwrap();
    let tickets = dir.path().join("tickets");
    let token_file = dir.path().join("osh-token");
    std::fs::write(&token_file, OSH_SECRET).unwrap();
    let text = format!(
        "tickets_dir = {:?}\n[osh]\ntoken_file = {:?}\n[runner]\nmax_concurrent = {max_concurrent}\n{contexts}",
        tickets.to_str().unwrap(),
        token_file.to_str().unwrap(),
    );
    let cfg: Config = toml::from_str(&text).unwrap();
    let store = Store::open(tickets, dir.path().join("ticket-numbers.toml"), 1024 * 1024).unwrap();
    let fake = Arc::new(FakeTransport::new());
    // Only the screenshot tests look at the listing.
    fake.answer_no_screenshots(true);
    // The sandbox's sessions are simulated; their calls stay out of `calls()`.
    fake.sim().on();
    let state = RunnerState::open(dir.path().join("runner-state.json")).unwrap();
    let extras = RunnerExtras {
        status: status.clone(),
        playbooks_dir: playbooks.then(|| dir.path().join("playbooks")),
        transcripts: Some(Transcripts::new(&dir.path().join(TRANSCRIPTS_HOME))),
        projects_dir: Some(dir.path().join("projects")),
        shares_dir: Some(dir.path().join("shares")),
        create_wait,
        agent_setup,
    };
    let runner = Runner::new_with(
        store.clone(),
        OshClient::new(wrap(fake.clone(), &store)),
        cfg.clone(),
        state.clone(),
        poll,
        extras,
    );
    Env {
        dir,
        store,
        fake,
        state,
        runner,
        cfg,
        status,
    }
}

/// Where ticket `id` (a full name)'s files are in its project's sandbox.
fn files(id: &str) -> TicketFiles {
    TicketFiles::for_ticket(&id.parse().unwrap())
}

/// Ticket `id`'s flat name: its folder and tmux session in the sandbox.
fn flat(id: &str) -> String {
    id.parse::<millhouse::ticket_id::TicketId>().unwrap().flat()
}

/// Where a test runner saves transcripts, under the test's folder.
const TRANSCRIPTS_HOME: &str = "transcripts-home";

fn setup(max_concurrent: usize) -> Env {
    setup_with(max_concurrent, PERSONAL)
}

/// Register (or re-register) project `name` in `context`: its file gives the context its
/// tickets run in.
fn register<T: OshTransport>(env: &Env<T>, name: &str, context: Context) {
    let c = match context {
        Context::Personal => "personal",
        Context::Work => "work",
    };
    let dir = env.dir.path().join("projects");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(format!("{name}.toml")),
        format!("context = \"{c}\"\ncreated_at = \"2026-11-21T10:00:00Z\"\n"),
    )
    .unwrap();
}

/// A queued ticket of project `app`, which is registered in `context` first.
fn queued<T: OshTransport>(env: &Env<T>, priority: Priority, context: Context) -> String {
    register(env, "app", context);
    let t = env
        .store
        .create(
            NewTicket {
                title: "Fix login".into(),
                project: "app".into(),
                tags: vec!["bug".into()],
                description: "Users cannot log in.".into(),
                priority: Some(priority),
            },
            "owner",
        )
        .unwrap();
    env.store.queue(&t.id, "owner").unwrap();
    t.id
}

fn job(id: &str) -> Result<Value, OshError> {
    Ok(json!({"job": id, "status": "running"}))
}

fn result_file(body: &str) -> Result<Value, OshError> {
    Ok(json!({"exit_code": 0, "stdout": body, "stderr": ""}))
}

fn running() -> Result<Value, OshError> {
    Ok(json!({"job": "j", "state": "running"}))
}

fn exited(code: i64) -> Result<Value, OshError> {
    Ok(json!({"job": "j", "state": "exited", "exit_code": code}))
}

const DONE: &str = r#"{"status":"done","pr_url":"https://github.com/o/app/pull/7"}"#;
const PR: &str = "https://github.com/o/app/pull/7";

/// The agent's report of a run that opened pull request `PR`.
fn done() -> AutoReply {
    AutoReply::Done(Some(PR.into()))
}

/// Script one full run: the sandbox, then `prepare`'s job (and any shell step's), which
/// exits 0; every session answers its steps with `reply`.
fn script_run(fake: &FakeTransport, reply: AutoReply) {
    fake.script("sandbox_apply", vec![Ok(json!({"name": "x"}))]);
    fake.script("sandbox_exec", vec![job("j-prepare")]);
    fake.script("job_status", vec![running(), exited(0)]);
    fake.sim().auto_all(reply);
}

/// Wait (at most 10 s) until `f` holds.
async fn eventually(f: impl Fn() -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !f() {
        assert!(
            std::time::Instant::now() < deadline,
            "condition not met in 10 s"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

async fn run_once<T: OshTransport>(env: &Env<T>) {
    env.runner.tick().await;
    env.runner.wait_idle().await;
}

fn ticket<T: OshTransport>(env: &Env<T>, id: &str) -> Ticket {
    env.store.get(id).unwrap()
}

/// The note of the last `→ blocked` history entry.
fn blocked_reason(t: &Ticket) -> String {
    assert_eq!(t.status, Status::Blocked, "{:#?}", t.history);
    let e = t
        .history
        .iter()
        .rev()
        .find(|h| h.text.contains("→ blocked"))
        .expect("blocked entry");
    assert_eq!(e.actor, "runner");
    e.text
        .split_once("→ blocked: ")
        .map(|(_, r)| r.to_string())
        .unwrap_or_default()
}

/// Whether a call is one the fake's session simulation answers (and leaves unrecorded).
fn session_call(tool: &str, args: &Value) -> bool {
    use millhouse::session_ctl::{CONTROL_SCRIPT, MH_PATH, START_SCRIPT, TYPE_SCRIPT};
    let a = &args["argv"];
    match tool {
        "job_output" | "job_status" | "job_cancel" => args["job"]
            .as_str()
            .is_some_and(|j| j.starts_with("events-")),
        "sandbox_exec" => {
            (a[0] == "tmux" && (a[1] == "has-session" || a[1] == "kill-session"))
                || (a[0] == "tail" && a[3] == "-F")
                || (a[0] == "python3" && a[1] == MH_PATH && (a[2] == "slice" || a[2] == "files"))
                || (a[0] == "sh"
                    && [START_SCRIPT, TYPE_SCRIPT, CONTROL_SCRIPT]
                        .iter()
                        .any(|s| a[2] == *s))
        }
        _ => false,
    }
}

/// The calls of `tool`, in order. The `sandbox_exec` calls leave out the toolchain check
/// `prepare` makes after the clone (its own tests look at those).
fn calls_of(fake: &FakeTransport, tool: &str) -> Vec<Value> {
    fake.calls()
        .into_iter()
        .filter(|(t, _)| t == tool)
        .map(|(_, a)| a)
        .filter(|a| {
            let script = &a["argv"][2];
            ![
                millhouse::toolchains::LIST_SCRIPT,
                millhouse::toolchains::PIN_SCRIPT,
                millhouse::toolchains::VERIFY_SCRIPT,
            ]
            .iter()
            .any(|t| script == t)
        })
        .collect()
}

#[tokio::test]
async fn queued_ticket_runs_all_stages_in_order_and_ends_in_review_with_pr_url() {
    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Personal);
    script_run(&env.fake, done());
    run_once(&env).await;

    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert_eq!(t.pr_url.as_deref(), Some("https://github.com/o/app/pull/7"));
    assert!(
        t.history
            .iter()
            .any(|h| h.actor == "runner" && h.text.contains("→ working: runner: started")),
        "{:#?}",
        t.history
    );

    let sandbox = sandbox_of(&id);
    assert_eq!(sandbox, "mh-p-app");
    let applies = calls_of(&env.fake, "sandbox_apply");
    assert_eq!(applies.len(), 1);
    let spec = &applies[0]["spec"];
    assert_eq!(spec["name"], json!(sandbox));
    assert_eq!(spec["image"], "claude-code:latest");
    assert_eq!(spec["providers"], json!(["claude-code"]));
    assert_eq!(
        spec["repo"],
        json!({"url": "https://example.com/app.git", "env_var": "MILLHOUSE_GITHUB_TOKEN"})
    );
    // An empty list would select no toolchain groups in osh; left out, the defaults open.
    assert!(spec.get("toolchains").is_none(), "{spec}");

    // One osh job: prepare. The agent step is a prompt to the ticket's session.
    let execs = calls_of(&env.fake, "sandbox_exec");
    assert_eq!(execs.len(), 1, "{execs:#?}");
    let plan = legacy_plan(
        &ticket(&env, &id),
        "https://example.com/app.git",
        "app",
        &AttachmentNote::None,
        None,
    );
    let Action::Exec { argv: prepare, .. } = &plan.steps[0].action else {
        panic!("prepare is not an exec step");
    };
    // The legacy list's prepare, but given the ticket's folder (legacy passes none).
    let mut prepare = prepare.clone();
    prepare[7] = files(&id).dir;
    assert_eq!(execs[0]["argv"], json!(prepare));
    assert_eq!(execs[0]["wait_secs"], 0);
    assert_eq!(execs[0]["name"], json!(sandbox));
    let nexts: Vec<Value> = env
        .fake
        .sim()
        .controls(&id)
        .into_iter()
        .filter(|c| c["op"] == "next")
        .collect();
    assert_eq!(nexts.len(), 2, "{nexts:?}");
    assert_eq!(
        (&nexts[0]["step"], &nexts[0]["kind"]),
        (&json!("2"), &json!("agent"))
    );
    // The pull request is the last step's, after the result check.
    assert_eq!(
        (&nexts[1]["step"], &nexts[1]["kind"]),
        (&json!("4"), &json!("pull_request"))
    );
    assert!(
        nexts[0]["prompt"]
            .as_str()
            .unwrap()
            .contains("Users cannot log in.")
    );
    // The session was started with millhouse's UUID: the ticket keeps it.
    let starts = env.fake.sim().starts(&id);
    assert_eq!(starts.len(), 1);
    assert_eq!(starts[0][4], "new");
    assert_eq!(starts[0][3], env.state.ticket(&id).session.unwrap().id);
    let polled: Vec<Value> = calls_of(&env.fake, "job_status")
        .into_iter()
        .map(|a| a["job"].clone())
        .collect();
    assert_eq!(polled, vec![json!("j-prepare"), json!("j-prepare")]);
    assert!(env.state.all().is_empty(), "record removed at the end");
}

#[tokio::test]
async fn toolchains_are_sent_when_configured() {
    let env = setup_with(
        1,
        "[contexts.personal]\nrepo_url_template = \"https://example.com/{project}.git\"\ntoolchains = [\"rust\"]\nimage = \"img:1\"\n",
    );
    queued(&env, Priority::Normal, Context::Personal);
    script_run(&env.fake, done());
    run_once(&env).await;
    let spec = &calls_of(&env.fake, "sandbox_apply")[0]["spec"];
    assert_eq!(spec["toolchains"], json!(["rust"]));
    assert_eq!(spec["image"], "img:1");
}

#[tokio::test]
async fn a_closed_runner_claims_no_ticket() {
    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Personal);
    env.runner.stop_admitting();
    run_once(&env).await;
    assert_eq!(ticket(&env, &id).status, Status::Queued);
    assert!(env.fake.calls().is_empty(), "nothing reached osh");
}

#[tokio::test]
async fn tickets_are_picked_by_priority_then_id() {
    let env = setup(1);
    let low = queued(&env, Priority::Low, Context::Personal);
    let urgent1 = queued(&env, Priority::Urgent, Context::Personal);
    let normal = queued(&env, Priority::Normal, Context::Personal);
    let urgent2 = queued(&env, Priority::Urgent, Context::Personal);
    let high = queued(&env, Priority::High, Context::Personal);
    env.fake.script("sandbox_apply", vec![Ok(json!({}))]);
    let mut execs = Vec::new();
    for _ in 0..5 {
        execs.extend([job("a"), job("b"), result_file(DONE)]);
    }
    env.fake.script("sandbox_exec", execs);
    env.fake.script("job_status", vec![exited(0)]);
    for _ in 0..5 {
        run_once(&env).await;
    }
    let order: Vec<String> = calls_of(&env.fake, "sandbox_apply")
        .into_iter()
        .map(|a| a["spec"]["name"].as_str().unwrap().to_string())
        .collect();
    let expect: Vec<String> = [urgent1, urgent2, high, normal, low]
        .iter()
        .map(|id| sandbox_of(id))
        .collect();
    assert_eq!(order, expect);
}

#[tokio::test]
async fn max_concurrent_one_runs_one_at_a_time() {
    let env = setup(1);
    let a = queued(&env, Priority::Normal, Context::Personal);
    let b = queued(&env, Priority::Normal, Context::Personal);
    env.fake.script("sandbox_apply", vec![Ok(json!({}))]);
    env.fake
        .script("sandbox_exec", vec![job("j-a1"), job("j-b1")]);
    env.fake.sim().auto_all(done());
    // Jobs run until the test lets them finish.
    env.fake.script("job_status", vec![running()]);

    env.runner.tick().await;
    // `tick` returned without waiting for the run.
    assert_ne!(ticket(&env, &a).status, Status::InReview);
    eventually(|| env.state.get(&a).is_some_and(|r| r.job.is_some())).await;
    env.runner.tick().await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(calls_of(&env.fake, "sandbox_apply").len(), 1);
    assert_eq!(ticket(&env, &a).status, Status::Working);
    assert_eq!(ticket(&env, &b).status, Status::Queued);
    // The running stage is on record while it runs.
    let rec = env.state.get(&a).expect("record while running");
    assert_eq!(rec.stage, "prepare");
    assert_eq!(rec.job.as_deref(), Some("j-a1"));
    assert_eq!(rec.sandbox, sandbox_of(&a));

    env.fake.script("job_status", vec![exited(0)]);
    env.runner.wait_idle().await;
    assert_eq!(ticket(&env, &a).status, Status::InReview);
    assert_eq!(ticket(&env, &b).status, Status::Queued);
    run_once(&env).await;
    assert_eq!(ticket(&env, &b).status, Status::InReview);
    assert!(env.state.all().is_empty());
}

#[tokio::test]
async fn max_concurrent_two_runs_two_at_once() {
    let env = setup(2);
    let a = queued(&env, Priority::Normal, Context::Personal);
    let b = queued(&env, Priority::Normal, Context::Personal);
    let c = queued(&env, Priority::Normal, Context::Personal);
    env.fake.script("sandbox_apply", vec![Ok(json!({}))]);
    env.fake.script("sandbox_exec", vec![job("j")]);
    env.fake.script("job_status", vec![running()]);
    env.runner.tick().await;
    env.runner.tick().await;
    eventually(|| {
        [&a, &b]
            .iter()
            .all(|id| env.state.get(id).is_some_and(|r| r.job.is_some()))
    })
    .await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(ticket(&env, &a).status, Status::Working);
    assert_eq!(ticket(&env, &b).status, Status::Working);
    assert_eq!(ticket(&env, &c).status, Status::Queued);
    assert_eq!(calls_of(&env.fake, "sandbox_apply").len(), 2);
    // Let both runs fail fast so the test ends.
    env.fake.script("job_status", vec![exited(1)]);
    env.fake.script(
        "job_output",
        vec![Ok(json!({"stdout": "", "stderr": "x", "more": false}))],
    );
    env.runner.wait_idle().await;
}

#[tokio::test]
async fn max_concurrent_zero_runs_every_queued_ticket() {
    let env = setup(0);
    let ids: Vec<String> = (0..3)
        .map(|_| queued(&env, Priority::Normal, Context::Personal))
        .collect();
    env.fake.script("sandbox_apply", vec![Ok(json!({}))]);
    env.fake.script("sandbox_exec", vec![job("j")]);
    env.fake.script("job_status", vec![running()]);
    env.runner.tick().await;
    eventually(|| {
        ids.iter()
            .all(|id| env.state.get(id).is_some_and(|r| r.job.is_some()))
    })
    .await;
    for id in &ids {
        assert_eq!(ticket(&env, id).status, Status::Working);
    }
    env.fake.script("job_status", vec![exited(1)]);
    env.fake.script(
        "job_output",
        vec![Ok(json!({"stdout": "", "stderr": "x", "more": false}))],
    );
    env.runner.wait_idle().await;
}

#[tokio::test]
async fn stuck_result_blocks_with_reason() {
    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Personal);
    script_run(&env.fake, AutoReply::Stuck("tests need a database".into()));
    run_once(&env).await;
    let r = blocked_reason(&ticket(&env, &id));
    assert!(r.contains("tests need a database"), "{r}");
    assert!(env.state.all().is_empty());
}

fn script_failed_prepare(fake: &FakeTransport, status: Result<Value, OshError>, stderr: &str) {
    fake.script("sandbox_apply", vec![Ok(json!({}))]);
    fake.script("sandbox_exec", vec![job("j-prepare")]);
    fake.script("job_status", vec![status]);
    fake.script(
        "job_output",
        vec![Ok(json!({
            "stdout": "cloning...\n",
            "stderr": stderr,
            "stdout_offset": 11,
            "stderr_offset": stderr.len(),
            "more": false
        }))],
    );
}

#[tokio::test]
async fn failed_stage_blocks_with_stage_name_and_output_tail() {
    for (status, word) in [
        (exited(128), "128"),
        (Ok(json!({"job": "j", "state": "cancelled"})), "cancelled"),
        (Ok(json!({"job": "j", "state": "lost"})), "lost"),
    ] {
        let env = setup(1);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_failed_prepare(&env.fake, status, "fatal: repository not found");
        run_once(&env).await;
        let r = blocked_reason(&ticket(&env, &id));
        assert!(r.contains("prepare"), "{r}");
        assert!(r.contains(word), "{r}");
        assert!(r.contains("fatal: repository not found"), "{r}");
        // The agent never started.
        assert_eq!(calls_of(&env.fake, "sandbox_exec").len(), 1);
        assert_eq!(
            calls_of(&env.fake, "job_output")[0]["job"],
            json!("j-prepare")
        );
        assert!(env.state.all().is_empty());
    }
}

#[tokio::test]
async fn prepare_auth_failure_blocks_with_the_kind() {
    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Personal);
    let line = "fatal: Authentication failed for 'https://github.com/o/app.git/'";
    script_failed_prepare(&env.fake, exited(128), line);
    run_once(&env).await;
    let t = ticket(&env, &id);
    assert_eq!(t.blocked_kind.as_deref(), Some("github_token"));
    let r = blocked_reason(&t);
    assert!(
        r.contains(&format!("GitHub refused the token for o/app\n{line}")),
        "{r}"
    );
}

/// A failed stage's output keeps its end (the error comes last); an osh refusal keeps its
/// start (osh's steps come first).
#[tokio::test]
async fn reason_keeps_the_last_500_chars_of_output_and_the_first_2000_of_a_refusal() {
    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Personal);
    let long = format!("{}é-END", "x".repeat(2000));
    script_failed_prepare(&env.fake, exited(1), &long);
    run_once(&env).await;
    let r = blocked_reason(&ticket(&env, &id));
    assert!(r.chars().count() <= 500, "{}", r.chars().count());
    assert!(r.chars().count() > 400);
    assert!(r.contains("prepare"), "{r}");
    assert!(r.ends_with("é-END"), "{r}");

    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Personal);
    let msg = format!("{}TAIL", "y".repeat(2500));
    env.fake
        .script("sandbox_apply", vec![Err(OshError::Refused(msg.clone()))]);
    run_once(&env).await;
    let r = blocked_reason(&ticket(&env, &id));
    let first: String = msg.chars().take(2000).collect();
    assert_eq!(r, first);
}

#[tokio::test]
async fn pass_without_a_pr_url_blocks() {
    // The agent passes without one; the last step must give it. mh.py refuses such a
    // report on the last step; the runner checks again.
    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Personal);
    script_run(&env.fake, AutoReply::Done(None));
    run_once(&env).await;
    let t = ticket(&env, &id);
    assert_eq!(
        blocked_reason(&t),
        "the pull request step said pass but gave no pr_url"
    );
    assert_eq!(t.pr_url, None);
}

#[tokio::test]
async fn missing_context_section_blocks() {
    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Work);
    script_run(&env.fake, done());
    run_once(&env).await;
    let r = blocked_reason(&ticket(&env, &id));
    assert!(
        r.starts_with("this computer's config has no [contexts.work]; it needs repo_url_template"),
        "{r}"
    );
    // Only the wake's reachability check; nothing about this ticket reached osh.
    let tools: Vec<String> = env.fake.calls().into_iter().map(|(t, _)| t).collect();
    assert_eq!(tools, ["sandbox_list"]);
}

#[tokio::test]
async fn osh_down_leaves_tickets_queued_with_no_history_entries() {
    let env = setup(2);
    let a = queued(&env, Priority::Normal, Context::Personal);
    let b = queued(&env, Priority::Urgent, Context::Personal);
    script_run(&env.fake, done());
    env.fake.script(
        "sandbox_list",
        vec![Err(OshError::Unreachable("connection refused".into()))],
    );
    let before: Vec<usize> = [&a, &b]
        .iter()
        .map(|id| ticket(&env, id).history.len())
        .collect();
    run_once(&env).await;
    for (id, n) in [&a, &b].iter().zip(before) {
        let t = ticket(&env, id);
        assert_eq!(t.status, Status::Queued);
        assert_eq!(t.history.len(), n, "{:#?}", t.history);
    }
    // One ping per wake, not per ticket, and nothing else.
    let tools: Vec<String> = env.fake.calls().into_iter().map(|(t, _)| t).collect();
    assert_eq!(tools, ["sandbox_list"]);
    assert!(env.state.all().is_empty());
}

#[tokio::test(start_paused = true)]
async fn backoff_skips_wakes_then_recovers() {
    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Personal);
    script_run(&env.fake, done());
    let down = || Err(OshError::Unreachable("down".into()));
    env.fake
        .script("sandbox_list", vec![down(), down(), Ok(json!({}))]);
    let pings = || calls_of(&env.fake, "sandbox_list").len();
    let ms = Duration::from_millis;

    env.runner.tick().await;
    assert_eq!(pings(), 1);
    // Backoff starts at the poll interval (10 ms): wakes inside it are skipped.
    env.runner.tick().await;
    tokio::time::advance(ms(9)).await;
    env.runner.tick().await;
    assert_eq!(pings(), 1);
    tokio::time::advance(ms(2)).await;
    env.runner.tick().await;
    assert_eq!(pings(), 2);
    // Doubled to 20 ms.
    tokio::time::advance(ms(19)).await;
    env.runner.tick().await;
    assert_eq!(pings(), 2);
    assert_eq!(ticket(&env, &id).status, Status::Queued);
    tokio::time::advance(ms(2)).await;
    env.runner.tick().await;
    assert_eq!(pings(), 3);
    env.runner.wait_idle().await;
    assert_eq!(ticket(&env, &id).status, Status::InReview);

    // A good ping reset the backoff: the next outage waits the poll interval again.
    let id2 = queued(&env, Priority::Normal, Context::Personal);
    env.fake.script("sandbox_list", vec![down()]);
    env.runner.tick().await;
    assert_eq!(pings(), 4);
    tokio::time::advance(ms(11)).await;
    env.runner.tick().await;
    assert_eq!(pings(), 5);
    assert_eq!(ticket(&env, &id2).status, Status::Queued);
}

/// Panics on the first call of `tool`, otherwise passes calls to the fake.
struct PanicOnce {
    fake: Arc<FakeTransport>,
    tool: &'static str,
    done: std::sync::atomic::AtomicBool,
}

impl OshTransport for PanicOnce {
    async fn call(&self, tool: &str, args: Value) -> Result<Value, OshError> {
        if tool == self.tool && !self.done.swap(true, std::sync::atomic::Ordering::SeqCst) {
            panic!("injected {}", "p".repeat(1000));
        }
        self.fake.call(tool, args).await
    }
}

#[tokio::test]
async fn panicking_run_blocks_ticket_and_frees_slot() {
    let env = setup_transport(1, PERSONAL, |fake, _| PanicOnce {
        fake,
        tool: "job_status",
        done: Default::default(),
    });
    let a = queued(&env, Priority::Urgent, Context::Personal);
    let b = queued(&env, Priority::Normal, Context::Personal);
    env.fake.script("sandbox_apply", vec![Ok(json!({}))]);
    env.fake
        .script("sandbox_exec", vec![job("j-a"), job("j-b1")]);
    env.fake.script("job_status", vec![exited(0)]);
    env.fake.sim().auto_all(done());
    run_once(&env).await;
    let t = ticket(&env, &a);
    let r = blocked_reason(&t);
    assert!(r.starts_with("runner crashed"), "{r}");
    assert!(r.chars().count() <= "runner crashed: ".len() + 200, "{r}");
    assert!(env.state.get(&a).is_none(), "record removed");
    assert_eq!(ticket(&env, &b).status, Status::Queued);
    // The slot is free again.
    run_once(&env).await;
    assert_eq!(ticket(&env, &b).status, Status::InReview);
    assert!(env.state.all().is_empty());
}

#[tokio::test]
async fn osh_unreachable_at_start_leaves_ticket_queued() {
    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Personal);
    script_run(&env.fake, done());
    env.fake.script(
        "sandbox_apply",
        vec![
            Err(OshError::Unreachable("connection refused".into())),
            Ok(json!({})),
        ],
    );
    run_once(&env).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::Queued, "{:#?}", t.history);
    assert!(calls_of(&env.fake, "sandbox_exec").is_empty());
    assert!(env.state.all().is_empty());
    assert!(!t.history.iter().any(|h| h.text.contains("blocked")));

    run_once(&env).await;
    assert_eq!(ticket(&env, &id).status, Status::InReview);
    assert_eq!(calls_of(&env.fake, "sandbox_apply").len(), 2);
}

const CREATE_TIMED_OUT: &str =
    "osh did not answer sandbox creation in time; check the sandbox and queue again";

fn timed_out() -> Result<Value, OshError> {
    Err(OshError::TimedOut("call timed out".into()))
}

/// A create that got no answer in time may still be running in osh: a second create
/// would collide with it, so the ticket is blocked, not requeued.
#[tokio::test(start_paused = true)]
async fn create_timeout_blocks_and_never_creates_again() {
    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Personal);
    script_run(&env.fake, done());
    env.fake
        .script("sandbox_apply", vec![timed_out(), Ok(json!({}))]);
    run_once(&env).await;
    let t = ticket(&env, &id);
    assert_eq!(blocked_reason(&t), CREATE_TIMED_OUT);
    assert!(!t.history.iter().any(|h| h.text.contains("→ queued: osh")));
    assert!(calls_of(&env.fake, "sandbox_exec").is_empty());
    assert!(env.state.all().is_empty());
    run_once(&env).await;
    run_once(&env).await;
    assert_eq!(ticket(&env, &id).status, Status::Blocked);
    assert_eq!(calls_of(&env.fake, "sandbox_apply").len(), 1);
}

#[tokio::test(start_paused = true)]
async fn timeouts_while_polling_are_retried() {
    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Personal);
    script_run(&env.fake, done());
    env.fake.script(
        "job_status",
        vec![timed_out(), running(), timed_out(), exited(0)],
    );
    run_once(&env).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert_eq!(calls_of(&env.fake, "sandbox_exec").len(), 1);
    assert_eq!(calls_of(&env.fake, "job_status").len(), 4);
}

#[tokio::test(start_paused = true)]
async fn timeout_at_exec_start_blocks_as_lost_contact() {
    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Personal);
    env.fake.script("sandbox_apply", vec![Ok(json!({}))]);
    env.fake
        .script("sandbox_exec", vec![timed_out(), job("j-again")]);
    env.fake.script("job_status", vec![exited(0)]);
    run_once(&env).await;
    assert_eq!(blocked_reason(&ticket(&env, &id)), lost_contact("prepare"));
    assert_eq!(calls_of(&env.fake, "sandbox_exec").len(), 1);
}

#[tokio::test(start_paused = true)]
async fn ping_timeout_leaves_tickets_queued() {
    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Personal);
    let n = ticket(&env, &id).history.len();
    env.fake.script("sandbox_list", vec![timed_out()]);
    run_once(&env).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::Queued);
    assert_eq!(t.history.len(), n);
    let tools: Vec<String> = env.fake.calls().into_iter().map(|(t, _)| t).collect();
    assert_eq!(tools, ["sandbox_list"]);
}

#[tokio::test]
async fn transient_poll_errors_do_not_block() {
    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Personal);
    script_run(&env.fake, done());
    env.fake.script(
        "job_status",
        vec![
            Err(OshError::Unreachable("reset".into())),
            Err(OshError::Bad("garbled".into())),
            running(),
            Err(OshError::Unreachable("reset".into())),
            exited(0),
        ],
    );
    let started = std::time::Instant::now();
    run_once(&env).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    // Never spins: every poll waits at least the poll interval.
    let polls = calls_of(&env.fake, "job_status").len() as u32;
    assert!(started.elapsed() >= POLL * polls, "{polls} polls");
}

/// osh's `token_guidance` (ops.rs) for a repo token that is not stored, with the values
/// osh fills in for this repo and sandbox.
fn osh_token_guidance(sandbox: &str) -> String {
    let var = "MILLHOUSE_GITHUB_TOKEN";
    let why = format!(
        "environment variable {var} (repo.env_var) is unset or empty and no token is stored under that name; to allow {var}, the user runs `osh mcp secret set {var}` in a terminal of their own, outside this chat (it asks for the token with a hidden prompt)"
    );
    let url = format!(
        "https://github.com/settings/personal-access-tokens/new?name=osh-{sandbox}&description=osh%20sandbox%20access%20to%20Guilospanck%2Fmillhouse&target_name=Guilospanck&expires_in=30&contents=write&pull_requests=write&workflows=write"
    );
    let steps = format!(
        "Create a fine-grained token for Guilospanck/millhouse:\n\
         1. Open {url}\n\
         2. Resource owner: Guilospanck. Repository access: Only select repositories, then Guilospanck/millhouse.\n\
         3. Keep Contents, Pull requests and Workflows at Read and write (GitHub rejects a push that touches .github/workflows without Workflows).\n\
         4. Expiration: the page pre-fills 30 days; any expiry you like works (osh reads the real one from GitHub). Generate the token and copy it.\n\
         An organization may need to approve the token before it works."
    )
    .replace('\n', "\n   ");
    format!(
        "Access to Guilospanck/millhouse needs a token that only the user can create ({why}). Tell the user, in this order:\n\
         A. {steps}\n\
         B. When they have it, in a terminal of their own (outside this chat) they run `osh mcp secret set {var}`; it asks for the token with a hidden prompt, so it never appears in this session or in their shell history. {var} is only a suggestion: any name that suits the user works, as long as you then use that same name as env_var.\n\
         C. They tell you it is done, and you create the sandbox again with env_var \"{var}\"; for a sandbox that already exists, call sandbox_repo_grant instead, which adds the access to the running sandbox with no recreation.\n\
         D. Removing the stored token does NOT revoke access: when a grant is made, the OpenShell gateway keeps its own copy in a provider attached to the sandbox, and the token stays valid on the forge until it expires or is deleted there. To cut access fully: 1) call sandbox_repo_revoke (or delete the sandbox), which detaches and deletes the provider; 2) the user deletes the token at https://github.com/settings/personal-access-tokens; 3) the user runs `osh mcp secret remove {var}`."
    )
}

/// osh's `share_guidance` (ops.rs) for a refused share of `path`.
fn osh_share_guidance(path: &str) -> String {
    format!(
        "Sharing {path} is refused: sharing host folders is off. Only the user can change that, and never you. Tell the user, in this order:\n\
         A. In a terminal of their own they run: `osh config set mcp.allow_share true` and `osh config set mcp.share_roots {path}` (several folders are separated by `:`; the share must lie inside one of them; the folder itself works too).\n\
         B. No restart is needed when osh runs as the MCP server service (`osh mcp start`): the settings apply to the next request. An osh started by the agent itself (stdio) reads them when it starts, so the agent client must be restarted.\n\
         C. They tell you it is done and you create the sandbox again.\n\
         Or skip the share: create the sandbox without it and let the code reach the host only through git (the repo grant)."
    )
}

/// osh's real refusal for a missing repo token: its start, which names the step the
/// owner takes, reaches the ticket.
#[tokio::test]
async fn refused_create_keeps_the_start_of_osh_token_steps() {
    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Personal);
    let msg = osh_token_guidance(&sandbox_of(&id));
    let msg = format!("{msg}\n{}", "z".repeat(2000));
    assert!(msg.chars().count() > 2000, "osh's text is long");
    env.fake
        .script("sandbox_apply", vec![Err(OshError::Refused(msg.clone()))]);
    run_once(&env).await;
    let t = ticket(&env, &id);
    assert_eq!(t.blocked_kind.as_deref(), Some("github_token"));
    let r = blocked_reason(&t);
    // The store trims the note, so a cut that ends on a space loses it.
    let all = format!("no GitHub token\n{msg}");
    assert_eq!(r, all.chars().take(2000).collect::<String>().trim_end());
    assert!(
        r.starts_with("no GitHub token\nAccess to Guilospanck/millhouse needs a token"),
        "{r}"
    );
    assert!(
        r.contains("`osh mcp secret set MILLHOUSE_GITHUB_TOKEN`"),
        "{r}"
    );
    assert!(!r.contains("\\n") && !r.contains("\"ok\""), "{r}");
}

#[tokio::test]
async fn refused_sandbox_create_blocks_with_osh_message() {
    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Personal);
    let msg = "no secret MILLHOUSE_GITHUB_TOKEN; run `osh mcp secret set MILLHOUSE_GITHUB_TOKEN`";
    env.fake
        .script("sandbox_apply", vec![Err(OshError::Refused(msg.into()))]);
    run_once(&env).await;
    let t = ticket(&env, &id);
    assert_eq!(t.blocked_kind.as_deref(), Some("github_token"));
    assert_eq!(blocked_reason(&t), format!("no GitHub token\n{msg}"));
    assert!(calls_of(&env.fake, "sandbox_exec").is_empty());
}

#[tokio::test]
async fn no_token_value_appears_in_any_call_or_history() {
    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Personal);
    script_run(&env.fake, done());
    run_once(&env).await;
    let id2 = queued(&env, Priority::Normal, Context::Personal);
    script_failed_prepare(&env.fake, exited(1), "boom");
    run_once(&env).await;
    assert_eq!(ticket(&env, &id).status, Status::InReview);
    assert_eq!(ticket(&env, &id2).status, Status::Blocked);

    let mut secrets = vec![OSH_SECRET.to_string()];
    for k in ["HOME", "PATH", "USER"] {
        if let Ok(v) = std::env::var(k)
            && v.len() > 3
        {
            secrets.push(v);
        }
    }
    let calls = serde_json::to_string(&env.fake.calls()).unwrap();
    let mut files = String::new();
    for t in [&id, &id2] {
        files.push_str(
            &std::fs::read_to_string(env.dir.path().join(format!("tickets/{t}.md"))).unwrap(),
        );
    }
    files.push_str(
        &std::fs::read_to_string(env.dir.path().join("runner-state.json")).unwrap_or_default(),
    );
    for s in &secrets {
        assert!(!calls.contains(s.as_str()), "a call holds a secret value");
        assert!(!files.contains(s.as_str()), "a file holds a secret value");
    }
    // Only the variable's name reaches osh.
    let spec = &calls_of(&env.fake, "sandbox_apply")[0]["spec"];
    assert_eq!(spec["repo"]["env_var"], "MILLHOUSE_GITHUB_TOKEN");
}

#[tokio::test]
async fn sandbox_is_never_deleted() {
    let env = setup(1);
    queued(&env, Priority::Normal, Context::Personal);
    script_run(&env.fake, done());
    run_once(&env).await;
    queued(&env, Priority::Normal, Context::Personal);
    script_failed_prepare(&env.fake, exited(1), "boom");
    run_once(&env).await;
    queued(&env, Priority::Normal, Context::Personal);
    script_run(&env.fake, AutoReply::Stuck("r".into()));
    run_once(&env).await;
    let tools: Vec<String> = env.fake.calls().into_iter().map(|(t, _)| t).collect();
    assert!(!tools.iter().any(|t| t == "sandbox_delete"), "{tools:?}");
    assert_eq!(calls_of(&env.fake, "sandbox_apply").len(), 3);
}

fn bad() -> Result<Value, OshError> {
    Err(OshError::Bad("protocol error: garbled reply".into()))
}

fn unreachable() -> Result<Value, OshError> {
    Err(OshError::Unreachable("connection refused".into()))
}

#[tokio::test(start_paused = true)]
async fn ten_bad_poll_replies_in_a_row_block_with_stage_and_osh_error() {
    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Personal);
    script_run(&env.fake, done());
    let mut polls = vec![bad(); 10];
    polls.push(exited(0));
    env.fake.script("job_status", polls);
    script_output(&env.fake, "never read");
    run_once(&env).await;
    let r = blocked_reason(&ticket(&env, &id));
    assert!(r.contains("prepare"), "{r}");
    assert!(r.contains("protocol error: garbled reply"), "{r}");
    assert_eq!(calls_of(&env.fake, "job_status").len(), 10);
    // The agent never started.
    assert_eq!(calls_of(&env.fake, "sandbox_exec").len(), 1);
    assert!(env.state.all().is_empty());
}

#[tokio::test(start_paused = true)]
async fn nine_bad_poll_replies_then_a_good_one_reset_the_count() {
    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Personal);
    script_run(&env.fake, done());
    // 18 Bad in all, but never 10 without a good reply between them.
    let mut polls = vec![bad(); 9];
    polls.push(running());
    polls.extend(vec![bad(); 9]);
    polls.push(exited(0));
    env.fake.script("job_status", polls);
    run_once(&env).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    // 20 polls for prepare; the agent is a prompt, with no job of its own.
    assert_eq!(calls_of(&env.fake, "job_status").len(), 20);
    assert_eq!(calls_of(&env.fake, "sandbox_exec").len(), 1);
}

#[tokio::test(start_paused = true)]
async fn refused_poll_blocks_at_once_with_osh_message() {
    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Personal);
    script_run(&env.fake, done());
    env.fake.script(
        "job_status",
        vec![
            Err(OshError::Refused("no such job j-prepare".into())),
            exited(0),
        ],
    );
    run_once(&env).await;
    let r = blocked_reason(&ticket(&env, &id));
    assert!(r.contains("prepare"), "{r}");
    assert!(r.contains("no such job j-prepare"), "{r}");
    assert_eq!(calls_of(&env.fake, "job_status").len(), 1);
    assert_eq!(calls_of(&env.fake, "sandbox_exec").len(), 1);
    assert!(env.state.all().is_empty());
}

#[tokio::test(start_paused = true)]
async fn unreachable_for_many_polls_never_blocks() {
    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Personal);
    script_run(&env.fake, done());
    let mut polls = vec![unreachable(); 50];
    polls.push(exited(0));
    env.fake.script("job_status", polls);
    run_once(&env).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert_eq!(calls_of(&env.fake, "job_status").len(), 51);
    assert_eq!(calls_of(&env.fake, "sandbox_exec").len(), 1);
}

fn script_output(fake: &FakeTransport, text: &str) {
    fake.script(
        "job_output",
        vec![Ok(json!({"stdout": text, "stderr": "", "more": false}))],
    );
}

// ---- Task 7: attachments, owner changes, overlap, restart ----

/// The first line of the reason when osh refuses the share folder `path`.
fn share_hint(path: &std::path::Path) -> String {
    format!(
        "osh refused the sandbox's share folder {}; run `millhouse setup` to allow it",
        path.display()
    )
}
const LOST_RUN: &str = "runner restarted and lost the run";

fn lost_contact(stage: &str) -> String {
    format!("lost contact with osh while starting {stage}; check the sandbox and queue again")
}

/// The sandbox of the `personal` tickets of the project `app`.
fn sandbox_of(_id: &str) -> String {
    "mh-p-app".into()
}

/// A queued ticket of project `app` with `tags`, plus one attachment when `attach`. The
/// project is registered as `personal` unless it already is.
fn queued_with<T: OshTransport>(env: &Env<T>, tags: &[&str], attach: bool) -> String {
    if !env.dir.path().join("projects/app.toml").exists() {
        register(env, "app", Context::Personal);
    }
    let t = env
        .store
        .create(
            NewTicket {
                title: "Fix login".into(),
                project: "app".into(),
                tags: tags.iter().map(|s| s.to_string()).collect(),
                description: "Users cannot log in.".into(),
                priority: Some(Priority::Normal),
            },
            "owner",
        )
        .unwrap();
    if attach {
        env.store
            .add_attachment(&t.id, "log.txt", b"stack trace", "owner")
            .unwrap();
    }
    env.store.queue(&t.id, "owner").unwrap();
    t.id
}

/// A ticket left `working` by an earlier runner process, with its record if `stage` is
/// given: an interactive plan of today's list (`prepare`, `agent`, `check-result`), at that
/// stage, with `job`.
fn working_with_record<T: OshTransport>(
    env: &Env<T>,
    stage: Option<&str>,
    job: Option<&str>,
) -> String {
    working_with_plan(env, &millhouse::playbooks::Selection::default(), stage, job)
}

/// [`working_with_record`] for the list `sel` makes (no retries).
fn working_with_plan<T: OshTransport>(
    env: &Env<T>,
    sel: &millhouse::playbooks::Selection,
    stage: Option<&str>,
    job: Option<&str>,
) -> String {
    let id = queued(env, Priority::Normal, Context::Personal);
    env.store
        .set_status(&id, Status::Working, Some("runner: started"), "runner")
        .unwrap();
    if let Some(stage) = stage {
        let sel = millhouse::playbooks::Selection {
            attempts: 0,
            ..sel.clone()
        };
        let mut plan = millhouse::playbook::build_plan(
            &sel,
            &ticket(env, &id),
            "https://example.com/app.git",
            "app",
            &AttachmentNote::None,
            None,
            "20261124T100000".into(),
        );
        plan.index = plan
            .steps
            .iter()
            .position(|s| s.name == stage)
            .unwrap_or_else(|| panic!("no step {stage}"));
        env.state
            .put(RunRecord {
                ticket: id.clone(),
                sandbox: sandbox_of(&id),
                stage: stage.into(),
                job: job.map(String::from),
                plan: Some(plan),
                asked: None,
                session: None,
            })
            .unwrap();
    }
    id
}

/// What [`SlowApply`] saw: the most applies in flight at once, and the creates.
#[derive(Default)]
struct ApplyStats {
    in_flight: AtomicUsize,
    most: AtomicUsize,
    creates: AtomicUsize,
    made: std::sync::Mutex<Vec<String>>,
}

/// osh's `sandbox_apply` as osh runs it: slow, and it lists the sandboxes before it
/// creates, so a second apply of one name while the first is going would create twice.
struct SlowApply {
    fake: Arc<FakeTransport>,
    stats: Arc<ApplyStats>,
}

impl OshTransport for SlowApply {
    async fn call(&self, tool: &str, args: Value) -> Result<Value, OshError> {
        if tool != "sandbox_apply" {
            return self.fake.call(tool, args).await;
        }
        let st = &self.stats;
        let now = st.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        st.most.fetch_max(now, Ordering::SeqCst);
        let name = args["spec"]["name"].as_str().unwrap().to_string();
        let exists = st.made.lock().unwrap().contains(&name);
        tokio::time::sleep(Duration::from_millis(100)).await;
        let r = if exists {
            json!({"name": name, "status": "unchanged"})
        } else {
            st.creates.fetch_add(1, Ordering::SeqCst);
            st.made.lock().unwrap().push(name.clone());
            json!({"name": name, "status": "created"})
        };
        st.in_flight.fetch_sub(1, Ordering::SeqCst);
        self.fake.call(tool, args).await.map(|_| r)
    }
}

#[tokio::test]
async fn two_tickets_of_a_new_project_create_its_sandbox_once() {
    let stats = Arc::new(ApplyStats::default());
    let st = stats.clone();
    let env = setup_transport(2, PERSONAL, move |fake, _| SlowApply { fake, stats: st });
    let a = queued(&env, Priority::Normal, Context::Personal);
    let b = queued(&env, Priority::Normal, Context::Personal);
    // After the sandbox, every run blocks at once: only the creates matter here.
    env.fake.script("sandbox_apply", vec![Ok(json!({}))]);
    env.fake
        .script("sandbox_exec", vec![Err(OshError::Refused("stop".into()))]);
    run_once(&env).await;
    assert_eq!(calls_of(&env.fake, "sandbox_apply").len(), 2);
    assert_eq!(stats.most.load(Ordering::SeqCst), 1, "one apply at a time");
    assert_eq!(stats.creates.load(Ordering::SeqCst), 1);
    for id in [a, b] {
        assert_eq!(ticket(&env, &id).status, Status::Blocked);
    }
}

#[tokio::test]
async fn the_apply_locks_are_dropped_once_no_run_uses_them() {
    let stats = Arc::new(ApplyStats::default());
    let st = stats.clone();
    let env = setup_transport(2, PERSONAL, move |fake, _| SlowApply { fake, stats: st });
    queued(&env, Priority::Normal, Context::Personal);
    queued(&env, Priority::Normal, Context::Personal);
    env.fake.script("sandbox_apply", vec![Ok(json!({}))]);
    env.fake
        .script("sandbox_exec", vec![Err(OshError::Refused("stop".into()))]);
    run_once(&env).await;
    assert_eq!(calls_of(&env.fake, "sandbox_apply").len(), 2);
    assert_eq!(env.runner.apply_locks(), 0);
}

/// Passes every call to the fake; a `sandbox_apply` first waits 100 ms, as a slow osh
/// would, so a second run of the project is waiting for the apply lock meanwhile.
struct LateApply(Arc<FakeTransport>);

impl OshTransport for LateApply {
    async fn call(&self, tool: &str, args: Value) -> Result<Value, OshError> {
        if tool == "sandbox_apply" {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        self.0.call(tool, args).await
    }
}

fn timed_out_apply() -> Result<Value, OshError> {
    Err(OshError::TimedOut("sandbox_apply".into()))
}

fn listed(phase: &str) -> Result<Value, OshError> {
    Ok(json!({"sandboxes": [{"name": "mh-p-app", "phase": phase}]}))
}

/// What the status says while a run waits for the sandbox.
const WAIT_TEXT: &str = "waiting for sandbox mh-p-app to finish being created";

const QUICK_WAIT: CreateWait = CreateWait {
    poll: Duration::from_millis(10),
    limit: Duration::from_secs(30),
};

fn setup_late(max_concurrent: usize, wait: CreateWait) -> Env<LateApply> {
    setup_waits(
        max_concurrent,
        PERSONAL,
        false,
        RunnerStatus::default(),
        POLL,
        wait,
        |f, _| LateApply(f),
    )
}

#[tokio::test]
async fn a_run_waits_for_a_sandbox_whose_create_timed_out_until_it_is_ready() {
    let env = setup_late(2, QUICK_WAIT);
    let a = queued(&env, Priority::Normal, Context::Personal);
    let b = queued(&env, Priority::Normal, Context::Personal);
    env.fake
        .script("sandbox_apply", vec![timed_out_apply(), Ok(json!({}))]);
    // Listed, but not ready; then one with no phase, which is not ready either.
    env.fake
        .script("sandbox_list", vec![listed("Provisioning")]);
    env.fake
        .script("sandbox_exec", vec![Err(OshError::Refused("stop".into()))]);
    env.runner.tick().await;
    let blocked = |id: &str| ticket(&env, id).status == Status::Blocked;
    eventually(|| blocked(&a) || blocked(&b)).await;
    let (first, second) = if blocked(&a) { (a, b) } else { (b, a) };
    assert_eq!(blocked_reason(&ticket(&env, &first)), CREATE_TIMED_OUT);
    let lists = || calls_of(&env.fake, "sandbox_list").len();
    let seen = lists();
    eventually(|| lists() >= seen + 3).await;
    env.fake.script(
        "sandbox_list",
        vec![Ok(
            json!([{"name": "mh-p-app"}, {"name": "other", "phase": "Ready"}]),
        )],
    );
    let seen = lists();
    eventually(|| lists() >= seen + 3).await;
    assert_eq!(
        calls_of(&env.fake, "sandbox_apply").len(),
        1,
        "no apply while osh creates"
    );
    assert_eq!(ticket(&env, &second).status, Status::Working);
    assert_eq!(env.status.pre_wait_of(&second).as_deref(), Some(WAIT_TEXT));
    env.fake.script("sandbox_list", vec![listed("Ready")]);
    eventually(|| calls_of(&env.fake, "sandbox_apply").len() == 2).await;
    assert_eq!(env.status.pre_wait_of(&second), None, "cleared once ready");
    env.runner.wait_idle().await;
    assert_eq!(calls_of(&env.fake, "sandbox_apply").len(), 2);
    let why = blocked_reason(&ticket(&env, &second));
    assert!(why.contains("stop"), "{why}");
    // The mark is gone: a later ticket of the project applies at once.
    let c = queued(&env, Priority::Normal, Context::Personal);
    env.fake
        .script("sandbox_list", vec![listed("Provisioning")]);
    run_once(&env).await;
    assert_eq!(calls_of(&env.fake, "sandbox_apply").len(), 3);
    assert!(blocked_reason(&ticket(&env, &c)).contains("stop"));
}

#[tokio::test]
async fn a_run_waiting_for_a_sandbox_holds_no_slot_and_gives_up_after_the_limit() {
    let wait = CreateWait {
        poll: Duration::from_millis(10),
        limit: Duration::from_millis(400),
    };
    let env = setup_late(1, wait);
    let a = queued(&env, Priority::Normal, Context::Personal);
    let b = queued(&env, Priority::Normal, Context::Personal);
    env.fake
        .script("sandbox_apply", vec![timed_out_apply(), Ok(json!({}))]);
    env.fake
        .script("sandbox_list", vec![listed("Provisioning")]);
    env.fake
        .script("sandbox_exec", vec![Err(OshError::Refused("stop".into()))]);
    run_once(&env).await;
    assert_eq!(blocked_reason(&ticket(&env, &a)), CREATE_TIMED_OUT);
    env.runner.tick().await;
    eventually(|| ticket(&env, &b).status == Status::Working).await;
    // `b` waits without its slot, so the one slot is free for `c`.
    let c = queued(&env, Priority::Normal, Context::Personal);
    env.runner.tick().await;
    eventually(|| ticket(&env, &c).status == Status::Working).await;
    eventually(|| env.status.pre_wait_of(&c).is_some()).await;
    assert_eq!(env.status.pre_wait_of(&b).as_deref(), Some(WAIT_TEXT));
    env.runner.wait_idle().await;
    assert!(env.status.pre_waits().is_empty(), "cleared at the limit");
    assert_eq!(calls_of(&env.fake, "sandbox_apply").len(), 1);
    let want = "sandbox mh-p-app was still being created after 20 minutes; \
                queue it again once osh has finished";
    for id in [&b, &c] {
        assert_eq!(blocked_reason(&ticket(&env, id)), want);
    }
    // The mark went with the limit: the next ticket applies.
    let d = queued(&env, Priority::Normal, Context::Personal);
    run_once(&env).await;
    assert_eq!(calls_of(&env.fake, "sandbox_apply").len(), 2);
    assert!(blocked_reason(&ticket(&env, &d)).contains("stop"));
}

#[tokio::test]
async fn a_ticket_queued_again_after_the_limit_applies_at_once() {
    let wait = CreateWait {
        poll: Duration::from_millis(10),
        limit: Duration::from_millis(200),
    };
    let env = setup_late(1, wait);
    let a = queued(&env, Priority::Normal, Context::Personal);
    env.fake
        .script("sandbox_apply", vec![timed_out_apply(), Ok(json!({}))]);
    env.fake
        .script("sandbox_list", vec![listed("Provisioning")]);
    env.fake
        .script("sandbox_exec", vec![Err(OshError::Refused("stop".into()))]);
    run_once(&env).await;
    assert_eq!(blocked_reason(&ticket(&env, &a)), CREATE_TIMED_OUT);
    // Nobody waited on the mark; the owner queues the ticket again after the limit.
    tokio::time::sleep(Duration::from_millis(300)).await;
    env.store.queue(&a, "owner").unwrap();
    run_once(&env).await;
    assert_eq!(calls_of(&env.fake, "sandbox_apply").len(), 2);
    let why = blocked_reason(&ticket(&env, &a));
    assert!(why.contains("stop"), "{why}");
}

#[tokio::test]
async fn moving_a_run_waiting_for_a_sandbox_ends_its_wait() {
    let env = setup_late(1, QUICK_WAIT);
    let a = queued(&env, Priority::Normal, Context::Personal);
    let b = queued(&env, Priority::Normal, Context::Personal);
    env.fake.script("sandbox_apply", vec![timed_out_apply()]);
    env.fake
        .script("sandbox_list", vec![listed("Provisioning")]);
    run_once(&env).await;
    assert_eq!(blocked_reason(&ticket(&env, &a)), CREATE_TIMED_OUT);
    env.runner.tick().await;
    let lists = || calls_of(&env.fake, "sandbox_list").len();
    let seen = lists();
    eventually(|| lists() >= seen + 2).await;
    assert_eq!(env.status.pre_wait_of(&b).as_deref(), Some(WAIT_TEXT));
    env.store
        .set_status(&b, Status::Backlog, None, "owner")
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), env.runner.wait_idle())
        .await
        .expect("the wait ended");
    assert_eq!(env.status.pre_wait_of(&b), None, "cleared when moved");
    assert_eq!(ticket(&env, &b).status, Status::Backlog);
    assert_eq!(calls_of(&env.fake, "sandbox_apply").len(), 1);
}

type HookFn = Box<dyn Fn(&Store, &str, &Value) + Send + Sync>;

/// Runs `f` (with the store) before each call, then passes the call to the fake.
struct Hook {
    fake: Arc<FakeTransport>,
    store: Store,
    f: HookFn,
}

impl OshTransport for Hook {
    async fn call(&self, tool: &str, args: Value) -> Result<Value, OshError> {
        (self.f)(&self.store, tool, &args);
        self.fake.call(tool, args).await
    }
}

fn hooked(f: impl Fn(&Store, &str, &Value) + Send + Sync + 'static) -> Env<Hook> {
    setup_transport(1, PERSONAL, move |fake, store| Hook {
        fake,
        store: store.clone(),
        f: Box::new(f),
    })
}

/// The owner moves every `working` ticket to `to`.
fn owner_moves_working(store: &Store, to: Status) {
    for e in store.list(&Filter {
        status: Some(Status::Working),
        ..Filter::default()
    }) {
        if let TicketEntry::Ok { ticket, .. } = e {
            store.set_status(&ticket.id, to, None, "owner").unwrap();
        }
    }
}

/// History entries written after the owner's `→ <to>` entry.
fn entries_after_owner_move(t: &Ticket, to: &str) -> Vec<(String, String)> {
    let at = t
        .history
        .iter()
        .rposition(|h| h.actor == "owner" && h.text.ends_with(&format!("→ {to}")))
        .expect("owner's move");
    t.history[at + 1..]
        .iter()
        .map(|h| (h.actor.clone(), h.text.clone()))
        .collect()
}

/// The prompt of the first agent started: the one given to its session.
fn agent_prompt_sent(fake: &FakeTransport, id: &str) -> String {
    let next = fake
        .sim()
        .controls(id)
        .into_iter()
        .find(|c| c["op"] == "next" && c["kind"] == "agent")
        .expect("agent step given");
    next["prompt"].as_str().unwrap().to_string()
}

/// The share folder of `sandbox` under the test's home.
fn share_of<T: OshTransport>(env: &Env<T>, sandbox: &str) -> std::path::PathBuf {
    env.dir
        .path()
        .join("shares")
        .join(sandbox)
        .join("attachments")
}

#[tokio::test(start_paused = true)]
async fn every_sandbox_spec_carries_its_share() {
    // A ticket without attachments still asks for the share, and the folder exists.
    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Personal);
    script_run(&env.fake, done());
    run_once(&env).await;
    let spec = &calls_of(&env.fake, "sandbox_apply")[0]["spec"];
    let path = share_of(&env, "mh-p-app");
    assert_eq!(
        spec["share"],
        json!({"path": path.to_str().unwrap(), "rw": false})
    );
    assert!(path.is_dir());
    let prompt = agent_prompt_sent(&env.fake, &id);
    assert!(!prompt.contains("/sandbox/attachments") && !prompt.contains(NOTE_SKIPPED));
}

#[tokio::test(start_paused = true)]
async fn attachments_are_copied_under_the_ticket_id() {
    let env = setup(1);
    let id = queued_with(&env, &["bug"], true);
    script_run(&env.fake, done());
    run_once(&env).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    let copy = share_of(&env, "mh-p-app").join(flat(&id)).join("log.txt");
    assert_eq!(std::fs::read(copy).unwrap(), b"stack trace");
    let prompt = agent_prompt_sent(&env.fake, &id);
    assert!(
        prompt.contains(&format!("/sandbox/attachments/{}", flat(&id))),
        "{prompt}"
    );
    assert!(!prompt.contains(NOTE_SKIPPED));
}

#[tokio::test(start_paused = true)]
async fn share_folders_get_default_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let env = setup(1);
    let id = queued_with(&env, &["bug"], true);
    script_run(&env.fake, done());
    run_once(&env).await;
    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    // What a plain `create_dir` gives under this umask, as the store's folders get.
    let plain = env.dir.path().join("plain");
    std::fs::create_dir(&plain).unwrap();
    let share = share_of(&env, "mh-p-app");
    for dir in [share.parent().unwrap(), &share, &share.join(flat(&id))] {
        assert_eq!(mode(dir), mode(&plain), "{dir:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn staging_replaces_the_ticket_folder_and_skips_symlinks() {
    let env = setup(1);
    let id = queued_with(&env, &["bug"], true);
    // A leftover from an earlier run, and a symlink in the ticket's attachments folder.
    let folder = share_of(&env, "mh-p-app").join(flat(&id));
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("gone.txt"), b"old").unwrap();
    let secret = env.dir.path().join("secret.txt");
    std::fs::write(&secret, b"secret").unwrap();
    let att = env.store.attachments_folder(&id).unwrap();
    std::os::unix::fs::symlink(&secret, att.join("link.txt")).unwrap();
    script_run(&env.fake, done());
    run_once(&env).await;
    assert!(folder.join("log.txt").is_file());
    assert!(!folder.join("gone.txt").exists());
    assert!(std::fs::symlink_metadata(folder.join("link.txt")).is_err());
}

#[tokio::test(start_paused = true)]
async fn work_and_personal_shares_differ() {
    let env = setup_with(1, &format!("{PERSONAL}{WORK}"));
    register(&env, "app", Context::Work);
    let id = env
        .store
        .create(
            NewTicket {
                title: "Fix login".into(),
                project: "app".into(),
                tags: vec![],
                description: "Users cannot log in.".into(),
                priority: Some(Priority::Normal),
            },
            "owner",
        )
        .unwrap()
        .id;
    env.store
        .add_attachment(&id, "log.txt", b"stack trace", "owner")
        .unwrap();
    env.store.queue(&id, "owner").unwrap();
    script_run(&env.fake, done());
    run_once(&env).await;
    let spec = &calls_of(&env.fake, "sandbox_apply")[0]["spec"];
    let path = share_of(&env, "mh-w-app");
    assert_eq!(spec["share"]["path"], json!(path.to_str().unwrap()));
    assert!(path.join(flat(&id)).join("log.txt").is_file());
    assert!(!share_of(&env, "mh-p-app").join(flat(&id)).exists());
}

#[tokio::test(start_paused = true)]
async fn refused_share_without_attachments_gets_the_same_hint() {
    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Personal);
    let steps = "shares are off.";
    env.fake
        .script("sandbox_apply", vec![Err(OshError::Refused(steps.into()))]);
    run_once(&env).await;
    let hint = share_hint(&share_of(&env, "mh-p-app"));
    assert_eq!(
        blocked_reason(&ticket(&env, &id)),
        format!("{hint}\n{steps}")
    );
}

#[tokio::test(start_paused = true)]
async fn a_project_context_change_removes_the_copy_from_the_old_contexts_share() {
    let env = setup_with(1, &format!("{PERSONAL}{WORK}"));
    let id = queued_with(&env, &["bug"], true);
    script_run(&env.fake, done());
    run_once(&env).await;
    let personal = share_of(&env, "mh-p-app").join(flat(&id));
    assert!(personal.join("log.txt").is_file());
    // Another ticket's folder in that share stays.
    let other = share_of(&env, "mh-p-app").join("T-9999");
    std::fs::create_dir_all(&other).unwrap();

    register(&env, "app", Context::Work);
    env.store
        .set_status(&id, Status::Backlog, None, "owner")
        .unwrap();
    env.store.queue(&id, "owner").unwrap();
    script_run(&env.fake, done());
    run_once(&env).await;
    assert!(
        share_of(&env, "mh-w-app")
            .join(flat(&id))
            .join("log.txt")
            .is_file()
    );
    assert!(!personal.exists(), "work files left in the personal share");
    assert!(other.is_dir());
}

#[tokio::test(start_paused = true)]
async fn refused_share_blocks_with_steps_and_tag_hint() {
    let steps = "shares are off. Run:\n  osh config set mcp.allow_share true\n  osh config set mcp.share_roots /tickets";
    // Short: the hint line, then osh's whole message.
    let env = setup(1);
    let id = queued_with(&env, &[], true);
    env.fake
        .script("sandbox_apply", vec![Err(OshError::Refused(steps.into()))]);
    run_once(&env).await;
    let hint = share_hint(&share_of(&env, "mh-p-app"));
    assert_eq!(
        blocked_reason(&ticket(&env, &id)),
        format!("{hint}\n{steps}")
    );
    assert!(calls_of(&env.fake, "sandbox_exec").is_empty());
    assert!(env.state.all().is_empty());

    // osh's real, long message: the hint line stays whole, then osh's message is cut at
    // its end, so its first step (the two commands) stays.
    let env = setup(1);
    let id = queued_with(&env, &[], true);
    let path = "/Users/o/tickets/T-0001.attachments";
    // osh's guidance, then more of its output past the cut.
    let msg = format!("{}\n{}", osh_share_guidance(path), "z".repeat(2000));
    assert!(msg.chars().count() > 2000);
    env.fake
        .script("sandbox_apply", vec![Err(OshError::Refused(msg.clone()))]);
    run_once(&env).await;
    let r = blocked_reason(&ticket(&env, &id));
    let hint = share_hint(&share_of(&env, "mh-p-app"));
    assert_eq!(r.lines().next(), Some(hint.as_str()), "{r}");
    // The store trims the note, so a cut that ends on a space loses it.
    let head: String = msg.chars().take(2000 - hint.len() - 1).collect();
    assert_eq!(r, format!("{hint}\n{head}").trim_end());
    assert!(r.contains("`osh config set mcp.allow_share true`"), "{r}");
    assert!(
        r.contains(&format!("`osh config set mcp.share_roots {path}`")),
        "{r}"
    );
    assert!(calls_of(&env.fake, "sandbox_exec").is_empty());
}

#[tokio::test(start_paused = true)]
async fn no_attachments_tag_copies_nothing_and_prompt_says_so() {
    let env = setup(1);
    let id = queued_with(&env, &["bug", "no-attachments"], true);
    script_run(&env.fake, done());
    run_once(&env).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    let spec = &calls_of(&env.fake, "sandbox_apply")[0]["spec"];
    assert!(spec.get("share").is_some(), "{spec}");
    assert!(!share_of(&env, "mh-p-app").join(flat(&id)).exists());
    let prompt = agent_prompt_sent(&env.fake, &id);
    assert!(prompt.contains(NOTE_SKIPPED), "{prompt}");
    assert!(!prompt.contains("/sandbox/attachments"), "{prompt}");
}

#[tokio::test(start_paused = true)]
async fn unqueue_during_run_cancels_job_and_keeps_status() {
    let polls = Arc::new(AtomicUsize::new(0));
    let p = polls.clone();
    let env = hooked(move |s, tool, _| {
        if tool == "job_status" && p.fetch_add(1, Ordering::SeqCst) + 1 == 2 {
            owner_moves_working(s, Status::Backlog);
        }
    });
    let id = queued(&env, Priority::Normal, Context::Personal);
    script_run(&env.fake, done());
    env.fake.script("job_status", vec![running()]);
    env.fake.script(
        "job_cancel",
        vec![Ok(json!({"job": "j-prepare", "state": "cancelled"}))],
    );
    run_once(&env).await;

    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::Backlog, "{:#?}", t.history);
    assert_eq!(calls_of(&env.fake, "job_status").len(), 2);
    assert_eq!(
        calls_of(&env.fake, "job_cancel"),
        vec![json!({"job": "j-prepare"})]
    );
    // The agent never started, and the sandbox is kept.
    assert_eq!(calls_of(&env.fake, "sandbox_exec").len(), 1);
    assert!(calls_of(&env.fake, "sandbox_delete").is_empty());
    let after = entries_after_owner_move(&t, "backlog");
    assert_eq!(after.len(), 1, "{after:#?}");
    assert_eq!(after[0].0, "runner");
    assert!(
        after[0]
            .1
            .contains("runner: cancelled, ticket left working"),
        "{after:#?}"
    );
    assert!(env.state.all().is_empty(), "record removed");
}

#[tokio::test(start_paused = true)]
async fn two_overlapping_ticks_start_one_run() {
    let env = setup(2);
    let id = queued(&env, Priority::Normal, Context::Personal);
    script_run(&env.fake, done());
    tokio::join!(env.runner.tick(), env.runner.tick());
    env.runner.wait_idle().await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert_eq!(calls_of(&env.fake, "sandbox_apply").len(), 1);
    assert_eq!(calls_of(&env.fake, "sandbox_exec").len(), 1);
    assert_eq!(env.fake.sim().starts(&id).len(), 1);
    let starts = t
        .history
        .iter()
        .filter(|h| h.text.contains("runner: started"))
        .count();
    assert_eq!(starts, 1, "{:#?}", t.history);
}

#[tokio::test(start_paused = true)]
async fn resume_continues_a_running_job() {
    let env = setup(1);
    let id = working_with_record(&env, Some("prepare"), Some("j-prepare"));
    env.fake.script("job_status", vec![running(), exited(0)]);
    env.fake.sim().auto_all(done());
    env.runner.resume().await;
    env.runner.wait_idle().await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert_eq!(t.pr_url.as_deref(), Some("https://github.com/o/app/pull/7"));
    // The sandbox is not created again and prepare does not run again; the agent step is
    // a prompt to the ticket's session.
    assert!(calls_of(&env.fake, "sandbox_apply").is_empty());
    assert!(calls_of(&env.fake, "sandbox_exec").is_empty());
    assert_eq!(env.fake.sim().starts(&id).len(), 1);
    let polled: Vec<Value> = calls_of(&env.fake, "job_status")
        .into_iter()
        .map(|a| a["job"].clone())
        .collect();
    assert_eq!(polled, vec![json!("j-prepare"), json!("j-prepare")]);
    assert!(env.state.all().is_empty());

    // A shell step's job that ended while the runner was down: carry on from the next stage.
    let sel = millhouse::playbooks::Selection {
        after: vec![millhouse::playbooks::StepDef {
            name: "cargo test".into(),
            kind: millhouse::playbooks::StepKind::Run("cargo test".into()),
            max_secs: None,
            budget: Default::default(),
        }],
        ..Default::default()
    };
    let env = setup(1);
    let id = working_with_plan(&env, &sel, Some("cargo test"), Some("j-test"));
    // The pull request step comes after it, in the same session.
    env.fake.sim().auto_all(done());
    env.fake.script("job_status", vec![exited(0)]);
    env.runner.resume().await;
    env.runner.wait_idle().await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert_eq!(t.pr_url.as_deref(), Some(PR));
    assert!(calls_of(&env.fake, "sandbox_exec").is_empty());
    assert_eq!(calls_of(&env.fake, "job_status").len(), 1);

    // A job that failed while the runner was down blocks with the stage and its tail.
    let env = setup(1);
    let id = working_with_record(&env, Some("prepare"), Some("j-prepare"));
    env.fake.script("job_status", vec![exited(2)]);
    script_output(&env.fake, "fatal: no network");
    env.runner.resume().await;
    env.runner.wait_idle().await;
    let r = blocked_reason(&ticket(&env, &id));
    assert!(
        r.contains("prepare") && r.contains("fatal: no network"),
        "{r}"
    );
    assert!(calls_of(&env.fake, "sandbox_exec").is_empty());
}

#[tokio::test(start_paused = true)]
async fn resume_with_gone_job_blocks_with_lost_run_reason() {
    for (reply, word) in [
        (
            Err(OshError::Refused(
                "unknown job \"j-prepare\": it was never started here, or it has been forgotten"
                    .into(),
            )),
            "unknown job",
        ),
        (Ok(json!({"job": "j-prepare", "state": "lost"})), "lost"),
    ] {
        let env = setup(1);
        let id = working_with_record(&env, Some("prepare"), Some("j-prepare"));
        env.fake.script("job_status", vec![reply, exited(0)]);
        script_output(&env.fake, "out");
        env.runner.resume().await;
        env.runner.wait_idle().await;
        let r = blocked_reason(&ticket(&env, &id));
        assert!(r.starts_with(LOST_RUN), "{r}");
        assert!(r.contains("prepare") && r.contains(word), "{r}");
        assert_eq!(calls_of(&env.fake, "job_status").len(), 1);
        assert!(calls_of(&env.fake, "sandbox_exec").is_empty());
        assert!(env.state.all().is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn resume_removes_records_of_tickets_no_longer_working() {
    let env = setup(1);
    let a = queued(&env, Priority::Normal, Context::Personal);
    let b = queued(&env, Priority::Normal, Context::Personal);
    env.store
        .set_status(&b, Status::Blocked, Some("by hand"), "owner")
        .unwrap();
    for t in [&a, &b, &"T-9999".to_string()] {
        env.state
            .put(RunRecord {
                ticket: t.clone(),
                sandbox: sandbox_of(t),
                stage: "agent".into(),
                job: Some("j".into()),
                plan: None,
                asked: None,
                session: None,
            })
            .unwrap();
    }
    let before: Vec<usize> = [&a, &b]
        .iter()
        .map(|id| ticket(&env, id).history.len())
        .collect();
    env.runner.resume().await;
    env.runner.wait_idle().await;
    assert!(env.state.all().is_empty(), "{:?}", env.state.all());
    assert_eq!(ticket(&env, &a).status, Status::Queued);
    assert_eq!(ticket(&env, &b).status, Status::Blocked);
    for (id, n) in [&a, &b].iter().zip(before) {
        assert_eq!(ticket(&env, id).history.len(), n);
    }
    assert!(env.fake.calls().is_empty(), "{:?}", env.fake.calls());
}

#[tokio::test(start_paused = true)]
async fn retry_of_blocked_ticket_reuses_sandbox_name() {
    let env = setup(1);
    let id = queued_with(&env, &[], true);
    script_failed_prepare(&env.fake, exited(1), "boom");
    run_once(&env).await;
    assert_eq!(ticket(&env, &id).status, Status::Blocked);

    env.store.queue(&id, "owner").unwrap();
    env.fake.script(
        "sandbox_apply",
        vec![Ok(json!({"action": "unchanged", "name": sandbox_of(&id)}))],
    );
    env.fake.script("sandbox_exec", vec![job("j-prepare-2")]);
    env.fake.script("job_status", vec![exited(0)]);
    env.fake.sim().auto_all(done());
    run_once(&env).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);

    let applies = calls_of(&env.fake, "sandbox_apply");
    assert_eq!(applies.len(), 2);
    for a in &applies {
        assert_eq!(a["spec"]["name"], json!(sandbox_of(&id)));
        assert!(a["spec"].get("share").is_some());
    }
    let execs = calls_of(&env.fake, "sandbox_exec");
    assert_eq!(
        execs[0]["argv"], execs[1]["argv"],
        "same prepare, same branch"
    );
    for e in &execs {
        assert_eq!(e["name"], json!(sandbox_of(&id)));
    }
}

const WORK: &str = "[contexts.work]\nrepo_url_template = \"https://work.example.com/{project}.git\"\nproviders = [\"claude-work\"]\n";

/// A project moved to another context gets another sandbox: osh leaves an existing one as
/// it is, credentials included, so a reused name would carry the old context's grants. The
/// context is the project's, read from its file at each claim.
#[tokio::test(start_paused = true)]
async fn the_project_context_is_part_of_the_sandbox_name() {
    let env = setup_with(1, &format!("{PERSONAL}{WORK}"));
    let id = queued(&env, Priority::Normal, Context::Personal);
    script_failed_prepare(&env.fake, exited(1), "boom");
    run_once(&env).await;
    assert_eq!(ticket(&env, &id).status, Status::Blocked);

    register(&env, "app", Context::Work);
    env.store.queue(&id, "owner").unwrap();
    script_run(&env.fake, done());
    run_once(&env).await;
    assert_eq!(ticket(&env, &id).status, Status::InReview);

    let names: Vec<Value> = calls_of(&env.fake, "sandbox_apply")
        .into_iter()
        .map(|a| a["spec"]["name"].clone())
        .collect();
    let work = "mh-w-app".to_string();
    assert_eq!(names, vec![json!(sandbox_of(&id)), json!(work)]);
    let execs = calls_of(&env.fake, "sandbox_exec");
    assert_eq!(execs[0]["name"], json!(sandbox_of(&id)));
    for e in &execs[1..] {
        assert_eq!(e["name"], json!(work));
    }
}

#[tokio::test(start_paused = true)]
async fn lost_reply_at_exec_start_blocks_and_never_starts_a_second_copy() {
    for (execs, stage, n) in [(vec![unreachable(), job("j-again")], "prepare", 1)] {
        let env = setup(1);
        let id = queued(&env, Priority::Normal, Context::Personal);
        env.fake.script("sandbox_apply", vec![Ok(json!({}))]);
        env.fake.script("sandbox_exec", execs);
        env.fake.script("job_status", vec![exited(0)]);
        run_once(&env).await;
        let t = ticket(&env, &id);
        assert_eq!(blocked_reason(&t), lost_contact(stage));
        assert!(!t.history.iter().any(|h| h.text.contains("→ queued: osh")));
        assert_eq!(calls_of(&env.fake, "sandbox_exec").len(), n);
        assert!(env.state.all().is_empty());
        // Later wakes do not pick it up again.
        run_once(&env).await;
        run_once(&env).await;
        assert_eq!(ticket(&env, &id).status, Status::Blocked);
        assert_eq!(calls_of(&env.fake, "sandbox_exec").len(), n);
        assert_eq!(calls_of(&env.fake, "sandbox_apply").len(), 1);
    }
}

#[tokio::test(start_paused = true)]
async fn resume_with_jobless_record_blocks() {
    let env = setup(1);
    let id = working_with_record(&env, Some("prepare"), None);
    env.fake.script("sandbox_exec", vec![job("j-prepare")]);
    env.fake.script("job_status", vec![exited(0)]);
    env.runner.resume().await;
    env.runner.wait_idle().await;
    assert_eq!(blocked_reason(&ticket(&env, &id)), lost_contact("prepare"));
    assert!(env.fake.calls().is_empty(), "{:?}", env.fake.calls());
    assert!(env.state.all().is_empty());
    // And no later wake starts it.
    run_once(&env).await;
    assert!(calls_of(&env.fake, "sandbox_exec").is_empty());
}

#[tokio::test(start_paused = true)]
async fn finish_does_not_overwrite_a_status_the_owner_changed() {
    for (result, to, word) in [
        (done(), Status::Backlog, "https://github.com/o/app/pull/7"),
        (
            AutoReply::Stuck("needs a database".into()),
            Status::Done,
            "needs a database",
        ),
    ] {
        // The run's end cancels its event tail, right before it writes the status.
        let env = hooked(move |s, tool, args| {
            if tool == "job_cancel"
                && args["job"]
                    .as_str()
                    .is_some_and(|j| j.starts_with("events-"))
            {
                owner_moves_working(s, to);
            }
        });
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, result);
        run_once(&env).await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, to, "{:#?}", t.history);
        assert_eq!(t.pr_url, None);
        let to_name = serde_json::to_value(to).unwrap();
        let after = entries_after_owner_move(&t, to_name.as_str().unwrap());
        assert_eq!(after.len(), 1, "{after:#?}");
        assert_eq!(after[0].0, "runner");
        assert!(!after[0].1.contains("set status"), "{after:#?}");
        assert!(after[0].1.contains(word), "{after:#?}");
        assert!(env.state.all().is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn working_ticket_without_record_is_blocked_on_resume() {
    let env = setup(1);
    let id = working_with_record(&env, None, None);
    let other = queued(&env, Priority::Normal, Context::Personal);
    let n = ticket(&env, &other).history.len();
    env.runner.resume().await;
    env.runner.wait_idle().await;
    assert_eq!(blocked_reason(&ticket(&env, &id)), LOST_RUN);
    assert_eq!(ticket(&env, &other).status, Status::Queued);
    assert_eq!(ticket(&env, &other).history.len(), n);
    assert!(env.fake.calls().is_empty(), "{:?}", env.fake.calls());
}

#[tokio::test(start_paused = true)]
async fn resume_counts_resumed_tickets_against_max_concurrent() {
    let env = setup(1);
    let a = working_with_record(&env, Some("prepare"), Some("j-prepare"));
    let b = queued(&env, Priority::Urgent, Context::Personal);
    env.fake.script("sandbox_list", vec![Ok(json!({}))]);
    env.fake.script("job_status", vec![running()]);
    env.runner.resume().await;
    env.runner.tick().await;
    env.runner.tick().await;
    // The resumed run holds the only slot: nothing new is pinged for or started.
    assert!(calls_of(&env.fake, "sandbox_apply").is_empty());
    assert!(calls_of(&env.fake, "sandbox_list").is_empty());
    assert_eq!(ticket(&env, &b).status, Status::Queued);

    env.fake.script("job_status", vec![exited(0)]);
    // The resumed run goes on to its session; the next ticket's prepare is a job.
    env.fake.script("sandbox_exec", vec![job("j-b1")]);
    env.fake.sim().auto_all(done());
    env.fake.script("sandbox_apply", vec![Ok(json!({}))]);
    env.runner.wait_idle().await;
    assert_eq!(ticket(&env, &a).status, Status::InReview);
    run_once(&env).await;
    assert_eq!(ticket(&env, &b).status, Status::InReview);
    assert_eq!(calls_of(&env.fake, "sandbox_apply").len(), 1);
}

#[tokio::test(start_paused = true)]
async fn resume_past_a_lowered_limit_follows_every_job_but_waits_to_start_sessions() {
    // Two runs were left going by a runner with a higher limit; this one allows one.
    let env = setup(1);
    let a = working_with_record(&env, Some("prepare"), Some("j-pa"));
    let b = working_with_record(&env, Some("prepare"), Some("j-pb"));
    env.fake.script("job_status", vec![exited(0), exited(0)]);
    env.fake.sim().auto_all(done());
    env.runner.resume().await;
    env.runner.wait_idle().await;
    assert_eq!(ticket(&env, &a).status, Status::InReview);
    assert_eq!(ticket(&env, &b).status, Status::InReview);
    // Both prepare jobs were followed, and each ticket got its own session.
    let polled: Vec<Value> = calls_of(&env.fake, "job_status")
        .into_iter()
        .map(|a| a["job"].clone())
        .collect();
    assert!(polled.contains(&json!("j-pa")), "{polled:?}");
    assert!(polled.contains(&json!("j-pb")), "{polled:?}");
    assert_eq!(env.fake.sim().starts(&a).len(), 1);
    assert_eq!(env.fake.sim().starts(&b).len(), 1);
}

#[tokio::test(start_paused = true)]
async fn resumed_run_waiting_for_a_slot_stops_when_the_owner_moves_it() {
    let env = setup(1);
    let a = working_with_record(&env, Some("prepare"), Some("j-pa"));
    let b = working_with_record(&env, Some("prepare"), Some("j-pb"));
    env.fake.sim().auto_all(done());
    // a's prepare stays running, so b, whose prepare is done, keeps waiting for the slot.
    env.fake
        .script("job_status", vec![running(), exited(0), running()]);
    env.runner.resume().await;
    eventually(|| calls_of(&env.fake, "job_status").len() >= 4).await;
    env.store
        .set_status(&b, Status::Backlog, None, "owner")
        .unwrap();
    env.fake.script("job_status", vec![exited(0)]);
    env.runner.wait_idle().await;
    let tb = ticket(&env, &b);
    assert_eq!(tb.status, Status::Backlog);
    assert_eq!(
        tb.history.last().unwrap().text,
        format!("comment: {CANCELLED_NOTE}")
    );
    assert_eq!(ticket(&env, &a).status, Status::InReview);
    assert!(env.fake.sim().starts(&b).is_empty());
    assert!(env.state.all().is_empty());
}

// ---- start ----

mod start {
    use super::*;
    use axum::body::Body;
    use axum::http::{Request, header};
    use http_body_util::BodyExt;
    use millhouse::http::router_with_status;
    use millhouse::mcp::HostPaths;
    use millhouse::runner::{start, start_with};
    use millhouse::runner_state::RunnerStatus;
    use tokio::sync::broadcast;
    use tower::ServiceExt;

    const BOARD_TOKEN: &str = "board-token-0123456789abcdef";

    fn config(home: &std::path::Path, extra: &str) -> Config {
        toml::from_str(&format!(
            "tickets_dir = {:?}\n[osh]\ntoken_file = \"osh-token\"\n{extra}",
            home.join("tickets").to_str().unwrap()
        ))
        .unwrap()
    }

    async fn api_runner(app: &axum::Router) -> Value {
        let r = Request::builder()
            .uri("/api/runner")
            .header(header::AUTHORIZATION, format!("Bearer {BOARD_TOKEN}"))
            .body(Body::empty())
            .unwrap();
        let res = app.clone().oneshot(r).await.unwrap();
        let b = res.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&b).unwrap()
    }

    fn board(store: Store, changes: &broadcast::Sender<()>, status: &RunnerStatus) -> axum::Router {
        router_with_status(
            store,
            BOARD_TOKEN.into(),
            std::env::temp_dir(),
            changes.clone(),
            HostPaths::default(),
            status.clone(),
        )
    }

    #[tokio::test]
    async fn start_returns_off_reason_for_missing_token_file() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = config(dir.path(), "");
        let store = Store::open(
            dir.path().join("tickets"),
            dir.path().join("ticket-numbers.toml"),
            1024,
        )
        .unwrap();
        let (changes, _) = broadcast::channel(8);
        let status = RunnerStatus::default();
        let app = board(store.clone(), &changes, &status);
        let err = start(
            store,
            &cfg,
            dir.path(),
            changes,
            status.clone(),
            None,
            millhouse::config::LiveContexts::new(cfg.contexts.clone()),
            tokio_util::sync::CancellationToken::new(),
        )
        .await
        .unwrap_err();
        assert!(err.contains("osh-token"), "{err}");
        // main reports the reason on the same status the board serves.
        status.set_stopped(err.clone());
        let v = api_runner(&app).await;
        assert_eq!(v["running"], false);
        assert_eq!(v["reason"], err);
    }

    #[tokio::test]
    async fn start_error_never_holds_the_token() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let cfg = config(dir.path(), "");
        let p = dir.path().join("osh-token");
        std::fs::write(&p, OSH_SECRET).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
        let store = Store::open(
            dir.path().join("tickets"),
            dir.path().join("ticket-numbers.toml"),
            1024,
        )
        .unwrap();
        let (changes, _) = broadcast::channel(8);
        let err = start(
            store,
            &cfg,
            dir.path(),
            changes,
            RunnerStatus::default(),
            None,
            millhouse::config::LiveContexts::new(cfg.contexts.clone()),
            tokio_util::sync::CancellationToken::new(),
        )
        .await
        .unwrap_err();
        assert!(!err.contains(OSH_SECRET), "{err}");
    }

    #[tokio::test]
    async fn start_creates_home_dir_for_state_file() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("fresh").join("home");
        let cfg = config(dir.path(), "[runner]\npoll_secs = 3600\n");
        // The token file is named by an absolute path outside the not-yet-created home.
        let tok = dir.path().join("tok");
        std::fs::write(&tok, OSH_SECRET).unwrap();
        std::fs::set_permissions(&tok, std::fs::Permissions::from_mode(0o600)).unwrap();
        let cfg = Config {
            osh: millhouse::config::OshConfig {
                token_file: tok,
                ..cfg.osh.clone()
            },
            ..cfg
        };
        let store = Store::open(
            dir.path().join("tickets"),
            dir.path().join("ticket-numbers.toml"),
            1024,
        )
        .unwrap();
        let (changes, _) = broadcast::channel(8);
        let status = RunnerStatus::default();
        let h = start(
            store,
            &cfg,
            &home,
            changes,
            status.clone(),
            None,
            millhouse::config::LiveContexts::new(cfg.contexts.clone()),
            tokio_util::sync::CancellationToken::new(),
        )
        .await
        .unwrap();
        let mode = std::fs::metadata(&home).unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0, "home must be private: {mode:o}");
        assert!(home.is_dir());
        assert_eq!(status.snapshot(), (true, None));
        h.abort();
    }

    #[tokio::test]
    async fn start_with_sets_running_on_the_boards_status_and_ticks_on_changes() {
        let env = setup(1);
        let status = RunnerStatus::default();
        let (changes, _keep) = broadcast::channel(8);
        let app = board(env.store.clone(), &changes, &status);
        assert_eq!(api_runner(&app).await["running"], false);

        let id = queued(&env, Priority::Normal, Context::Personal);
        env.fake.script(
            "sandbox_create",
            vec![Err(OshError::Refused("stop here".into()))],
        );
        let h = start_with(
            env.runner.clone(),
            Duration::from_secs(3600),
            changes.clone(),
            status,
            OshClient::new(FakeTransport::new()),
        )
        .await;
        let v = api_runner(&app).await;
        assert_eq!(v["running"], true);
        assert!(v["reason"].is_null());

        // The first interval tick is immediate; a change message ticks again.
        changes.send(()).unwrap();
        let mut n = 0;
        while env.fake.calls().is_empty() && n < 200 {
            tokio::time::sleep(Duration::from_millis(10)).await;
            n += 1;
        }
        assert!(
            !env.fake.calls().is_empty(),
            "runner never touched osh for {id}"
        );
        h.abort();
    }

    #[tokio::test]
    async fn loop_end_marks_the_status_stopped() {
        let env = setup(1);
        let status = RunnerStatus::default();
        let (changes, _) = broadcast::channel(8);
        let h = start_with(
            env.runner.clone(),
            Duration::from_secs(3600),
            changes,
            status.clone(),
            OshClient::new(FakeTransport::new()),
        )
        .await;
        // `start_with` drops its sender copy and the only other one is gone: the feed closes.
        h.await.unwrap();
        let (running, reason) = status.snapshot();
        assert!(!running);
        assert!(reason.unwrap().contains("closed"));
    }
}

// ---- playbooks: the saved plan, roadblocks and retries ----

mod playbooks {
    use super::*;
    use millhouse::osh::{PROBE_OFFSET, osh_output_reply};
    use millhouse::playbook::STEP_SCRIPT;
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::sync::atomic::AtomicBool;

    /// A command the runner sent, as the simulated osh sees it.
    #[derive(Debug, Clone, PartialEq)]
    enum Cmd {
        Prepare,
        /// A `run` step: its shell text.
        Run(String),
        /// A step the session was given as an agent or follow-up prompt: its prompt.
        Agent(String),
        /// A step the session was given as a verdict prompt: its prompt.
        Claude(String),
        /// The last step, the session's pull request: its prompt.
        PullRequest(String),
        /// What `prepare`'s toolchain check asks of the sandbox.
        Tc(Tc),
    }

    #[derive(Debug, Clone, PartialEq)]
    enum Tc {
        List,
        Pin(String),
        /// The toolchain id and the pinned version (empty: none).
        Verify(String, String),
        /// The toolchain id and the version passed.
        Install(String, String),
    }

    fn strs(v: &Value) -> Vec<String> {
        v.as_array()
            .unwrap()
            .iter()
            .map(|a| a.as_str().unwrap().to_string())
            .collect()
    }

    fn cmd(argv: &[String]) -> Cmd {
        use millhouse::toolchains as tcs;
        if argv[2] == tcs::LIST_SCRIPT {
            return Cmd::Tc(Tc::List);
        }
        if argv[2] == tcs::PIN_SCRIPT {
            return Cmd::Tc(Tc::Pin(argv[5].clone()));
        }
        if argv[2] == tcs::VERIFY_SCRIPT {
            return Cmd::Tc(Tc::Verify(argv[6].clone(), argv[5].clone()));
        }
        if let Some(id) = ["go", "zig", "node", "python", "rust"]
            .into_iter()
            .find(|id| tcs::install_argv(id, None).unwrap()[2] == argv[2])
        {
            return Cmd::Tc(Tc::Install(id.into(), argv[4].clone()));
        }
        if argv[2] != STEP_SCRIPT {
            assert!(argv[2].contains("git clone"), "{argv:?}");
            return Cmd::Prepare;
        }
        assert_eq!(argv[5], "sh", "{argv:?}");
        Cmd::Run(argv[7].clone())
    }

    type ExecFn = Box<dyn Fn(&Cmd) -> (i64, String) + Send + Sync>;
    /// Runs before each call; true: the call never answers (a runner that went away).
    type BeforeFn = Box<dyn Fn(&Sim, &str, &Value) -> bool + Send + Sync>;
    type Jobs = Arc<Mutex<HashMap<String, (i64, String)>>>;
    /// An entry of `Jobs` with this key makes `job_output` refuse the size probe.
    const NO_PROBE: &str = "no-probe";

    /// osh with jobs: each started command ends at once with the exit code and output
    /// `exec` gives it; a `cat` answers the same way. Calls are recorded in `fake`.
    struct Sim {
        fake: Arc<FakeTransport>,
        store: Store,
        jobs: Jobs,
        exec: ExecFn,
        before: BeforeFn,
    }

    impl OshTransport for Sim {
        async fn call(&self, tool: &str, args: Value) -> Result<Value, OshError> {
            if (self.before)(self, tool, &args) {
                std::future::pending::<()>().await;
            }
            // The ticket's session: the fake's own simulation answers. A step given is
            // noted among the calls as `session_next`, so `cmds` keeps the order.
            if session_call(tool, &args) {
                let a = &args["argv"];
                if a[2] == millhouse::session_ctl::CONTROL_SCRIPT && a[5] == "next" {
                    let _ = self.fake.call("session_next", json!({"next": a[6]})).await;
                }
                return self.fake.call(tool, args).await;
            }
            // Recorded only, but for the image flow's calls: the fake's scripts answer
            // those (a `sandbox_list` only once one is scripted).
            let reply = self.fake.call(tool, args.clone()).await;
            if matches!(tool, "sandbox_options" | "image_build" | "sandbox_delete")
                || (tool == "sandbox_list" && reply.is_ok())
            {
                return reply;
            }
            // The screenshot listing: no files (the fake already left it unrecorded).
            if tool == "sandbox_exec"
                && args["argv"][4]
                    .as_str()
                    .is_some_and(|d| d.ends_with("/screenshots"))
            {
                // A "shots" job in `jobs` turns on one screenshot, `shot.png`.
                let shots = self.jobs.lock().unwrap().contains_key("shots");
                if args["argv"].as_array().unwrap().len() == 6 {
                    let id = "j-shot".to_string();
                    let b64 = "cG5nLWJ5dGVz".to_string();
                    self.jobs.lock().unwrap().insert(id.clone(), (0, b64));
                    return Ok(json!({"job": id, "status": "running"}));
                }
                let out = if shots { "9\tshot.png\n" } else { "" };
                return Ok(json!({"exit_code": 0, "stdout": out, "stderr": ""}));
            }
            match tool {
                "sandbox_exec" => {
                    let (code, out) = (self.exec)(&cmd(&strs(&args["argv"])));
                    // 999: osh itself refuses the call.
                    if code == 999 {
                        return Err(OshError::Refused(out));
                    }
                    if args["wait_secs"] == 0 {
                        let mut jobs = self.jobs.lock().unwrap();
                        let id = format!("j{}", jobs.len() + 1);
                        jobs.insert(id.clone(), (code, out));
                        return Ok(json!({"job": id, "status": "running"}));
                    }
                    let (stdout, stderr) = if code == 0 {
                        (out, String::new())
                    } else {
                        (String::new(), out)
                    };
                    Ok(json!({"exit_code": code, "stdout": stdout, "stderr": stderr}))
                }
                "job_status" => {
                    let j = args["job"].as_str().unwrap();
                    let mut jobs = self.jobs.lock().unwrap();
                    let Some((c, out)) = jobs.get(j).cloned() else {
                        return Err(OshError::Refused(format!("unknown job {j}")));
                    };
                    // Output starting `slow:<n>` keeps the job running for `n` polls (the
                    // count is kept under `polls:<job>`).
                    let slow = out.strip_prefix("slow:").and_then(|r| r.lines().next());
                    if let Some(n) = slow.and_then(|n| n.parse::<i64>().ok()) {
                        let left = jobs
                            .entry(format!("polls:{j}"))
                            .or_insert((n, String::new()));
                        if left.0 > 0 {
                            left.0 -= 1;
                            return Ok(json!({"job": j, "state": "running"}));
                        }
                    }
                    Ok(json!({"job": j, "state": "exited", "exit_code": c}))
                }
                "job_output" => {
                    let j = args["job"].as_str().unwrap();
                    let at = |k: &str| args[k].as_u64().unwrap_or(0);
                    let jobs = self.jobs.lock().unwrap();
                    // A `no-probe` entry: an older osh that refuses the size probe.
                    if jobs.contains_key(NO_PROBE) && at("stdout_offset") >= PROBE_OFFSET {
                        return Err(OshError::Refused("offset too large".into()));
                    }
                    // Like osh: at most 64 KB a reply, from the offset asked for. Output
                    // with a `STDERR_SPLIT` line has the rest on stderr (one reply).
                    let (out, err) = match jobs[j].1.split_once(STDERR_SPLIT) {
                        Some((o, e)) => (o.to_string(), e.to_string()),
                        None => (jobs[j].1.clone(), String::new()),
                    };
                    let mut v =
                        osh_output_reply(out.as_bytes(), at("stdout_offset"), at("stderr_offset"))?;
                    let from = (at("stderr_offset") as usize).min(err.len());
                    v["stderr"] = err[from..].into();
                    v["stderr_offset"] = err.len().into();
                    Ok(v)
                }
                "sandbox_apply" => Ok(json!({"name": "x", "action": "created"})),
                _ => Ok(json!({})),
            }
        }
    }

    fn sim_full(
        files: &[(&str, &str)],
        status: RunnerStatus,
        jobs: Jobs,
        exec: impl Fn(&Cmd) -> (i64, String) + Send + Sync + 'static,
        before: impl Fn(&Sim, &str, &Value) -> bool + Send + Sync + 'static,
    ) -> Env<Sim> {
        let env = setup_full(1, PERSONAL, true, status, POLL, move |fake, store| Sim {
            fake,
            store: store.clone(),
            jobs,
            exec: Box::new(exec),
            before: Box::new(before),
        });
        write_playbooks(&env, files);
        // Every step the session is given passes (the agent's with pull request 7).
        env.fake.sim().auto_all(super::done());
        env
    }

    fn sim(
        files: &[(&str, &str)],
        exec: impl Fn(&Cmd) -> (i64, String) + Send + Sync + 'static,
    ) -> Env<Sim> {
        sim_full(
            files,
            RunnerStatus::default(),
            Jobs::default(),
            exec,
            |_, _, _| false,
        )
    }

    fn write_playbooks<T: OshTransport>(env: &Env<T>, files: &[(&str, &str)]) {
        let dir = env.dir.path().join("playbooks");
        if files.is_empty() {
            return;
        }
        std::fs::create_dir_all(&dir).unwrap();
        for (name, text) in files {
            std::fs::write(dir.join(name), text).unwrap();
        }
    }

    /// Counts calls; `n()` is 1 on the first call.
    #[derive(Clone, Default)]
    struct Count(Arc<AtomicUsize>);

    impl Count {
        fn n(&self) -> usize {
            self.0.fetch_add(1, Ordering::SeqCst) + 1
        }
        fn get(&self) -> usize {
            self.0.load(Ordering::SeqCst)
        }
    }

    /// Every command passes.
    fn passing() -> impl Fn(&Cmd) -> (i64, String) + Send + Sync + 'static {
        |_| (0, String::new())
    }

    /// The commands osh ran and the steps the session was given, in order: a step of
    /// kind `agent` or `follow_up` as `Agent`, a verdict step as `Claude`, the pull
    /// request step as `PullRequest`.
    fn cmds<T: OshTransport>(env: &Env<T>) -> Vec<Cmd> {
        env.fake
            .calls()
            .into_iter()
            .filter_map(|(tool, a)| match tool.as_str() {
                "sandbox_exec" => Some(cmd(&strs(&a["argv"]))).filter(|c| !matches!(c, Cmd::Tc(_))),
                "session_next" => {
                    let n: Value = serde_json::from_str(a["next"].as_str().unwrap()).unwrap();
                    let prompt = n["prompt"].as_str().unwrap().to_string();
                    Some(match n["kind"].as_str().unwrap() {
                        "verdict" => Cmd::Claude(prompt),
                        "pull_request" => Cmd::PullRequest(prompt),
                        _ => Cmd::Agent(prompt),
                    })
                }
                _ => None,
            })
            .collect()
    }

    fn agents(c: &[Cmd]) -> Vec<String> {
        c.iter()
            .filter_map(|c| match c {
                Cmd::Agent(p) => Some(p.clone()),
                _ => None,
            })
            .collect()
    }

    fn notes(t: &Ticket, part: &str) -> Vec<String> {
        t.history
            .iter()
            .filter(|h| h.actor == "runner" && h.text.contains(part))
            .map(|h| h.text.clone())
            .collect()
    }

    const ROADBLOCK: &str = "runner: try ";
    const CARGO_TEST: &str = "[[after]]\nrun = \"cargo test\"\n";

    #[tokio::test(start_paused = true)]
    async fn a_cancelled_shell_step_still_saves_its_output() {
        let env = sim(&[("app.toml", CARGO_TEST)], |c| match c {
            Cmd::Run(t) if t == "cargo test" => (0, "slow:1000\nhalfway there\n".into()),
            _ => (0, String::new()),
        });
        let id = queued(&env, Priority::Normal, Context::Personal);
        env.runner.tick().await;
        eventually(|| {
            env.status
                .step_of(&id)
                .is_some_and(|p| p.step == "cargo test")
        })
        .await;
        env.store
            .set_status(&id, Status::Backlog, None, "owner")
            .unwrap();
        env.runner.wait_idle().await;
        let ts = Transcripts::new(&env.dir.path().join(TRANSCRIPTS_HOME));
        let runs = ts.runs(&id);
        let step = runs[0]
            .steps
            .iter()
            .find(|s| s.name == "cargo test")
            .unwrap_or_else(|| panic!("not saved: {:?}", runs[0].steps));
        assert_eq!(step.outcome.as_deref(), Some("error"));
        let (events, _) = ts
            .read_page(&id, &runs[0].started, &step.file, 0, 10)
            .unwrap();
        assert!(
            events.iter().any(|e| matches!(e,
                millhouse::live::Event::Output { text, .. } if text == "halfway there")),
            "{events:?}"
        );
    }

    /// In a scripted job's output, what follows this line is written to stderr.
    const STDERR_SPLIT: &str = "--stderr--\n";

    #[tokio::test(start_paused = true)]
    async fn a_shell_steps_saved_output_keeps_stderr_after_stdout() {
        let env = sim(&[("app.toml", CARGO_TEST)], |c| match c {
            Cmd::Run(t) if t == "cargo test" => (
                0,
                "compiling\nrunning 2 tests\n--stderr--\nerror: test b failed\npanicked".into(),
            ),
            _ => (0, String::new()),
        });
        let id = queued(&env, Priority::Normal, Context::Personal);
        run_once(&env).await;
        let ts = Transcripts::new(&env.dir.path().join(TRANSCRIPTS_HOME));
        let runs = ts.runs(&id);
        let step = runs[0]
            .steps
            .iter()
            .find(|s| s.name == "cargo test")
            .unwrap_or_else(|| panic!("not saved: {:?}", runs[0].steps));
        let (events, _) = ts
            .read_page(&id, &runs[0].started, &step.file, 0, 10)
            .unwrap();
        let lines: Vec<String> = events
            .iter()
            .filter_map(|e| match e {
                millhouse::live::Event::Output { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            lines,
            [
                "compiling",
                "running 2 tests",
                "error: test b failed",
                "panicked"
            ]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_finished_shell_step_is_saved_with_its_output() {
        let env = sim(&[("app.toml", CARGO_TEST)], |c| match c {
            Cmd::Prepare => (0, "cloning...\nready\n".into()),
            Cmd::Run(t) if t == "cargo test" => (0, "test result: ok\n".into()),
            _ => (0, String::new()),
        });
        let id = queued(&env, Priority::Normal, Context::Personal);
        run_once(&env).await;
        assert_eq!(ticket(&env, &id).status, Status::InReview);
        let ts = Transcripts::new(&env.dir.path().join(TRANSCRIPTS_HOME));
        let runs = ts.runs(&id);
        let saved = |name: &str| {
            let step = runs[0]
                .steps
                .iter()
                .find(|s| s.name == name)
                .unwrap_or_else(|| panic!("no saved {name} step in {:?}", runs[0].steps));
            let (events, next) = ts
                .read_page(&id, &runs[0].started, &step.file, 0, 10)
                .unwrap();
            assert_eq!(next, None);
            let lines: Vec<String> = events
                .iter()
                .filter_map(|e| match e {
                    millhouse::live::Event::Output { text, .. } => Some(text.clone()),
                    _ => None,
                })
                .collect();
            (step.clone(), lines)
        };
        let (prepare, lines) = saved("prepare");
        assert_eq!(prepare.format, "shell");
        assert_eq!(prepare.outcome.as_deref(), Some("success"));
        assert!(prepare.secs.is_some());
        assert_eq!(lines, ["cloning...", "ready"]);
        let (_, lines) = saved("cargo test");
        assert_eq!(lines, ["test result: ok"]);
        // check-result runs no job, yet it is saved too, so the run lists every step
        let (check, lines) = saved("check-result");
        assert_eq!(check.outcome.as_deref(), Some("success"));
        assert_eq!(lines.len(), 1);
        assert_eq!(lines, ["the agent reported a pass"]);
        let mut idx: Vec<usize> = runs[0].steps.iter().map(|s| s.index).collect();
        idx.dedup();
        assert_eq!(
            idx,
            (1..=idx.len()).collect::<Vec<_>>(),
            "{:?}",
            runs[0].steps
        );
    }

    /// `cargo test` fails with `out` on its first `fails` runs, then passes.
    fn flaky_tests(
        fails: usize,
        out: &'static str,
    ) -> impl Fn(&Cmd) -> (i64, String) + Send + Sync + 'static {
        let runs = Count::default();
        let pass = passing();
        move |c| match c {
            Cmd::Run(t) if t == "cargo test" && runs.n() <= fails => (1, out.into()),
            c => pass(c),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn no_playbooks_runs_exactly_as_step_2() {
        // The folder does not exist.
        let env = sim(&[], passing());
        let id = queued(&env, Priority::Normal, Context::Personal);
        run_once(&env).await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        let c = cmds(&env);
        assert_eq!(c.len(), 3, "{c:?}");
        assert_eq!(c[0], Cmd::Prepare);
        assert!(matches!(&c[1], Cmd::Agent(_)));
        assert!(matches!(&c[2], Cmd::PullRequest(_)));

        // No retries: a stuck agent blocks with today's reason and no roadblock note.
        let env = sim(&[], passing());
        env.fake
            .sim()
            .auto_all(AutoReply::Stuck("needs a db".into()));
        let id = queued(&env, Priority::Normal, Context::Personal);
        run_once(&env).await;
        let t = ticket(&env, &id);
        assert_eq!(blocked_reason(&t), "agent stuck: needs a db");
        assert!(notes(&t, ROADBLOCK).is_empty(), "{:#?}", t.history);
        assert_eq!(agents(&cmds(&env)).len(), 1);
        assert!(env.state.all().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_report_made_while_steering_is_judged_at_once() {
        let env = sim(
            &[(
                "app.toml",
                "[[after]]\nrun = \"cargo test\"\n[[after]]\nname = \"review\"\ninstruction = \"Review the diff.\"\n",
            )],
            passing(),
        );
        let id = queued(&env, Priority::Normal, Context::Personal);
        env.fake
            .sim()
            .replies(&id, vec![AutoReply::Steered(Box::new(super::done()))]);
        env.runner.tick().await;
        let ready = || env.status.step_of(&id).and_then(|p| p.ready);
        eventually(|| ready().as_deref() == Some("review")).await;
        // Judged at once: the after step's shell job ran; only the next prompt waits.
        assert!(cmds(&env).contains(&Cmd::Run("cargo test".into())));
        assert!(env.fake.sim().typed(&id).is_empty());
        assert_eq!(ticket(&env, &id).status, Status::Working);
        env.runner.hand_back(&id).await.unwrap();
        env.runner.wait_idle().await;
        assert_eq!(ticket(&env, &id).status, Status::InReview);
        assert_eq!(
            env.fake.sim().typed(&id),
            [millhouse::session_ctl::NEXT_COMMAND_PLUGIN]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_hand_back_during_the_after_step_job_of_a_steered_report_waits_for_a_stop() {
        use millhouse::runner::HandBack;
        use millhouse::session_ctl::NEXT_COMMAND_PLUGIN;
        let line = |kind: &str, fields: Value| {
            let mut l = json!({"v": 1, "at": "2026-11-26T10:00:00Z", "kind": kind});
            l.as_object_mut()
                .unwrap()
                .extend(fields.as_object().unwrap().clone());
            l
        };
        // Claude stops right after its report: the stop is read with it.
        let env = sim_full(
            &[(
                "app.toml",
                "[[after]]\nrun = \"cargo test\"\n[[after]]\nname = \"review\"\ninstruction = \"Review the diff.\"\n",
            )],
            RunnerStatus::default(),
            Jobs::default(),
            |c| match c {
                Cmd::Run(t) if t == "cargo test" => (0, "slow:40\n".into()),
                _ => (0, String::new()),
            },
            |s, tool, args| {
                if tool == "job_output"
                    && let Some(t) = args["job"].as_str().and_then(|j| j.strip_prefix("events-"))
                {
                    s.fake.sim().finish(t);
                }
                false
            },
        );
        let id = queued(&env, Priority::Normal, Context::Personal);
        env.fake
            .sim()
            .replies(&id, vec![AutoReply::Steered(Box::new(super::done()))]);
        env.runner.tick().await;
        eventually(|| {
            env.status
                .step_of(&id)
                .is_some_and(|p| p.step == "cargo test")
        })
        .await;
        // The owner goes on steering while the shell job runs: Claude is busy.
        env.fake.sim().emit(
            &id,
            line("prompt", json!({"steering": true, "answer": false})),
        );
        assert_eq!(env.runner.hand_back(&id).await, Ok(HandBack::Cleared));
        assert!(env.fake.sim().typed(&id).is_empty());
        let ready = || env.status.step_of(&id).and_then(|p| p.ready);
        eventually(|| ready().as_deref() == Some("review")).await;
        assert!(env.fake.sim().typed(&id).is_empty());
        // Its stop; the owner hands back again.
        env.fake.sim().emit(
            &id,
            line(
                "stop",
                json!({"reported": true, "nudged": false, "blocked": false}),
            ),
        );
        // Read by the review step's loop (the record saved at the step's start still
        // holds the agent step's view).
        for _ in 0..10 {
            tokio::time::sleep(POLL).await;
        }
        assert!(env.fake.sim().typed(&id).is_empty());
        assert_eq!(env.runner.hand_back(&id).await, Ok(HandBack::Typed));
        env.runner.wait_idle().await;
        assert_eq!(ticket(&env, &id).status, Status::InReview);
        // The review step, then the pull request step.
        assert_eq!(
            env.fake.sim().typed(&id),
            [NEXT_COMMAND_PLUGIN, NEXT_COMMAND_PLUGIN]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn after_steps_run_after_the_result_check_in_order() {
        let env = sim(&[("app.toml", CARGO_TEST)], passing());
        let id = queued(&env, Priority::Normal, Context::Personal);
        run_once(&env).await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        assert_eq!(t.pr_url.as_deref(), Some("https://github.com/o/app/pull/7"));
        let c = cmds(&env);
        assert_eq!(c.len(), 4, "{c:?}");
        assert_eq!(c[0], Cmd::Prepare);
        assert!(matches!(&c[1], Cmd::Agent(_)));
        assert_eq!(c[2], Cmd::Run("cargo test".into()));
        assert!(matches!(&c[3], Cmd::PullRequest(_)));
        assert!(env.state.all().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn the_agent_passes_without_a_pr_url_and_the_last_step_opens_it() {
        let env = sim(
            &[("app.toml", format!("{CARGO_TEST}{REVIEW}").as_str())],
            passing(),
        );
        let id = queued(&env, Priority::Normal, Context::Personal);
        // The agent reports no pull request (and one given anyway is not used); the
        // review passes; the last step gives pull request 9.
        env.fake.sim().replies(
            &id,
            vec![
                AutoReply::Done(None),
                super::done(),
                AutoReply::Done(Some("https://github.com/o/app/pull/9".into())),
            ],
        );
        env.runner.tick().await;
        // While the after steps run, no pull request is on the ticket.
        eventually(|| env.status.step_of(&id).is_some_and(|p| p.step == "review")).await;
        assert_eq!(ticket(&env, &id).pr_url, None);
        assert_eq!(
            env.status.step_of(&id).map(|p| p.total),
            Some(6),
            "prepare, agent, check-result, cargo test, review, pull request"
        );
        env.runner.wait_idle().await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        assert_eq!(t.pr_url.as_deref(), Some("https://github.com/o/app/pull/9"));
        let c = cmds(&env);
        assert_eq!(c.len(), 5, "{c:?}");
        assert_eq!(c[0], Cmd::Prepare);
        assert!(matches!(&c[1], Cmd::Agent(_)));
        assert_eq!(c[2], Cmd::Run("cargo test".into()));
        assert!(matches!(&c[3], Cmd::Claude(_)));
        let Cmd::PullRequest(p) = &c[4] else {
            panic!("the last step is not the pull request: {c:?}");
        };
        assert!(p.starts_with("Millhouse step 6 (pull request)."), "{p}");
        assert!(
            p.contains("gh pr create") && p.contains("millhouse/"),
            "{p}"
        );
        // The agent was told not to open one.
        let Cmd::Agent(a) = &c[1] else { unreachable!() };
        assert!(a.contains(millhouse::playbook::RULE_NO_PR), "{a}");
        assert!(!a.contains("gh pr create"), "{a}");
        assert!(env.state.all().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_last_step_without_a_pr_url_retries_then_blocks() {
        let env = sim(
            &[(
                "app.toml",
                format!("{CARGO_TEST}[roadblock]\nattempts = 1\n").as_str(),
            )],
            passing(),
        );
        // Every step passes, none with a pull request.
        env.fake.sim().auto_all(AutoReply::Done(None));
        let id = queued(&env, Priority::Normal, Context::Personal);
        run_once(&env).await;
        let t = ticket(&env, &id);
        let r = blocked_reason(&t);
        assert_eq!(
            r,
            "gave up after 2 tries: the pull request step said pass but gave no pr_url"
        );
        assert_eq!(t.pr_url, None);
        let c = cmds(&env);
        // Each try: the agent, the checks, the pull request step.
        let kinds: Vec<&str> = c
            .iter()
            .map(|c| match c {
                Cmd::Prepare => "prepare",
                Cmd::Run(_) => "run",
                Cmd::Agent(_) => "agent",
                Cmd::Claude(_) => "claude",
                Cmd::PullRequest(_) => "pr",
                Cmd::Tc(_) => "toolchains",
            })
            .collect();
        assert_eq!(
            kinds,
            ["prepare", "agent", "run", "pr", "agent", "run", "pr"],
            "{c:?}"
        );
        assert_eq!(notes(&t, ROADBLOCK).len(), 2, "{:#?}", t.history);
        let n = notes(&t, "runner: try 1 hit a roadblock");
        assert!(n[0].contains("gave no pr_url"), "{n:?}");
        // The retry prompt does not assume a pull request is open.
        let a = agents(&c);
        assert!(!a[1].contains("may already be open"), "{}", a[1]);
        assert!(env.state.all().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_stuck_last_step_is_a_roadblock() {
        let env = sim(&[], passing());
        let id = queued(&env, Priority::Normal, Context::Personal);
        env.fake.sim().replies(
            &id,
            vec![
                AutoReply::Done(None),
                AutoReply::Stuck("gh is not logged in".into()),
            ],
        );
        run_once(&env).await;
        let t = ticket(&env, &id);
        assert_eq!(
            blocked_reason(&t),
            "pull request step stuck: gh is not logged in"
        );
        assert_eq!(t.pr_url, None);
    }

    #[tokio::test(start_paused = true)]
    async fn failing_after_step_retries_with_a_fresh_agent_then_succeeds() {
        let env = sim(
            &[("app.toml", CARGO_TEST)],
            flaky_tests(1, "test login::works FAILED\n"),
        );
        let id = queued(&env, Priority::Normal, Context::Personal);
        env.fake.sim().replies(
            &id,
            // The two agents, then the pull request step (reached only by the retry).
            vec![
                AutoReply::Done(None),
                AutoReply::Done(None),
                AutoReply::Done(Some("https://github.com/o/app/pull/8".into())),
            ],
        );
        run_once(&env).await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        assert_eq!(t.pr_url.as_deref(), Some("https://github.com/o/app/pull/8"));
        assert_eq!(
            cmds(&env)
                .iter()
                .filter(|c| matches!(c, Cmd::PullRequest(_)))
                .count(),
            1
        );
        let c = cmds(&env);
        let runs: Vec<&Cmd> = c.iter().filter(|c| matches!(c, Cmd::Run(_))).collect();
        assert_eq!(runs.len(), 2, "{c:?}");
        let a = agents(&c);
        assert_eq!(a.len(), 2, "{c:?}");
        // The retry's prompt is the first one's (under its own header), then the failure.
        let body = |p: &str| p.split_once("\n\n").unwrap().1.to_string();
        assert!(body(&a[1]).starts_with(&body(&a[0])));
        assert!(a[1].contains("cargo test"), "{}", a[1]);
        assert!(a[1].contains("test login::works FAILED"), "{}", a[1]);
        // Prepare runs once; the retry starts at the agent, in the same session.
        assert_eq!(c.iter().filter(|c| **c == Cmd::Prepare).count(), 1);
        assert_eq!(env.fake.sim().starts(&id).len(), 1);
        let n = notes(&t, "runner: try 1 hit a roadblock");
        assert_eq!(n.len(), 1, "{:#?}", t.history);
        assert!(
            n[0].contains("cargo test") && n[0].contains("FAILED"),
            "{}",
            n[0]
        );
        assert_eq!(notes(&t, ROADBLOCK).len(), 1);
        assert!(env.state.all().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn no_headless_flags_are_ever_sent() {
        let env = sim(
            &[("app.toml", CARGO_TEST)],
            flaky_tests(1, "test login::works FAILED\n"),
        );
        let id = queued(&env, Priority::Normal, Context::Personal);
        run_once(&env).await;
        assert_eq!(ticket(&env, &id).status, Status::InReview);
        assert_eq!(agents(&cmds(&env)).len(), 2, "a retry happened");
        let mut argvs: Vec<String> = env
            .fake
            .calls()
            .into_iter()
            .filter(|(t, _)| t == "sandbox_exec")
            .map(|(_, a)| a["argv"].to_string())
            .collect();
        argvs.extend(env.fake.sim().starts(&id).iter().map(|s| format!("{s:?}")));
        assert!(argvs.len() >= 3, "{argvs:?}");
        for a in &argvs {
            for banned in [
                "\"-p\"",
                "--input-format",
                "--replay-user-messages",
                "--max-turns",
                "--max-budget-usd",
                "result.json",
                "question.json",
            ] {
                assert!(!a.contains(banned), "{banned} in {a}");
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn stuck_agent_retries_and_blocks_after_attempts() {
        let env = sim(&[("app.toml", "[roadblock]\nattempts = 1\n")], passing());
        env.fake
            .sim()
            .auto_all(AutoReply::Stuck("needs a db".into()));
        let id = queued(&env, Priority::Normal, Context::Personal);
        run_once(&env).await;
        let t = ticket(&env, &id);
        let r = blocked_reason(&t);
        assert!(r.starts_with("gave up after 2 tries: agent stuck: "), "{r}");
        assert!(r.contains("needs a db"), "{r}");
        assert_eq!(agents(&cmds(&env)).len(), 2);
        assert_eq!(notes(&t, ROADBLOCK).len(), 2, "{:#?}", t.history);
        assert_eq!(notes(&t, "runner: try 2 hit a roadblock").len(), 1);
        assert!(env.state.all().is_empty());
    }

    /// An agent stuck on git's refusal of the token is a token block at once: no retry
    /// helps, and storing a new token re-queues only tickets of this kind.
    #[tokio::test(start_paused = true)]
    async fn agent_stuck_on_a_refused_token_blocks_with_the_kind_without_retries() {
        let env = sim(&[("app.toml", "[roadblock]\nattempts = 2\n")], passing());
        let line = "remote: Invalid username or token. Password authentication is not supported for Git operations.";
        let why = format!(
            "The push failed: \"{line} fatal: Authentication failed for 'https://github.com/o/app/'\"."
        );
        env.fake.sim().auto_all(AutoReply::Stuck(why));
        let id = queued(&env, Priority::Normal, Context::Personal);
        run_once(&env).await;
        let t = ticket(&env, &id);
        assert_eq!(t.blocked_kind.as_deref(), Some("github_token"));
        let r = blocked_reason(&t);
        assert!(r.starts_with("GitHub refused the token for o/app\n"), "{r}");
        assert!(r.contains(line), "{r}");
        assert_eq!(agents(&cmds(&env)).len(), 1);
        assert!(notes(&t, ROADBLOCK).is_empty(), "{:#?}", t.history);
    }

    const REVIEW: &str = "[[after]]\nname = \"review\"\ninstruction = \"Review the diff.\"\n";

    #[tokio::test(start_paused = true)]
    async fn instruction_verdict_fail_is_a_roadblock() {
        let env = sim(&[("app.toml", REVIEW)], passing());
        let id = queued(&env, Priority::Normal, Context::Personal);
        env.fake.sim().replies(
            &id,
            vec![super::done(), AutoReply::Fail("the diff is too big".into())],
        );
        run_once(&env).await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        let c = cmds(&env);
        let a = agents(&c);
        assert_eq!(a.len(), 2, "{c:?}");
        assert!(a[1].contains("the diff is too big") && a[1].contains("`review`"));
        // Each instruction is a step given to the session, judged by its report.
        let claude = c.iter().filter(|c| matches!(c, Cmd::Claude(_))).count();
        assert_eq!(claude, 2, "{c:?}");
        let n = notes(&t, "runner: try 1 hit a roadblock");
        assert!(n[0].contains("review") && n[0].contains("the diff is too big"));
    }

    #[tokio::test(start_paused = true)]
    async fn instruction_stuck_is_a_roadblock() {
        let env = sim(
            &[("app.toml", &format!("{REVIEW}[roadblock]\nattempts = 1\n"))],
            passing(),
        );
        let id = queued(&env, Priority::Normal, Context::Personal);
        let stuck = || AutoReply::Stuck("no reviewer".into());
        env.fake
            .sim()
            .replies(&id, vec![super::done(), stuck(), super::done(), stuck()]);
        run_once(&env).await;
        let t = ticket(&env, &id);
        let r = blocked_reason(&t);
        assert!(r.starts_with("gave up after 2 tries: "), "{r}");
        assert!(r.contains("stage review: step failed: no reviewer"), "{r}");
        assert_eq!(agents(&cmds(&env)).len(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn failing_before_step_blocks_without_retry() {
        let pass = passing();
        let env = sim(
            &[("app.toml", "[[before]]\nrun = \"make deps\"\n")],
            move |c| match c {
                Cmd::Run(_) => (2, "deps are broken".into()),
                c => pass(c),
            },
        );
        let id = queued(&env, Priority::Normal, Context::Personal);
        run_once(&env).await;
        let t = ticket(&env, &id);
        let r = blocked_reason(&t);
        assert!(
            r.starts_with("stage make deps failed with exit code 2: "),
            "{r}"
        );
        assert!(r.contains("deps are broken"), "{r}");
        assert!(agents(&cmds(&env)).is_empty());
        assert!(notes(&t, ROADBLOCK).is_empty(), "{:#?}", t.history);
        assert!(env.state.all().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn failed_instruction_in_a_before_step_blocks_without_retry() {
        let env = sim(
            &[(
                "app.toml",
                "[[before]]\ninstruction = \"Check the setup.\"\n[roadblock]\nattempts = 2\n",
            )],
            passing(),
        );
        env.fake
            .sim()
            .auto_all(AutoReply::Fail("no database".into()));
        let id = queued(&env, Priority::Normal, Context::Personal);
        run_once(&env).await;
        let t = ticket(&env, &id);
        let r = blocked_reason(&t);
        assert!(r.contains("step failed: no database"), "{r}");
        assert!(!r.starts_with("gave up"), "{r}");
        assert!(agents(&cmds(&env)).is_empty());
        assert!(notes(&t, ROADBLOCK).is_empty(), "{:#?}", t.history);
    }

    #[tokio::test(start_paused = true)]
    async fn resumed_run_that_gives_up_still_saves_screenshots() {
        use millhouse::playbooks::{Selection, StepDef, StepKind};
        let jobs = Jobs::default();
        {
            let mut j = jobs.lock().unwrap();
            // The in-flight shell job ended badly while the runner was down; screenshots exist.
            j.insert("j-test".into(), (1, "tests crashed".into()));
            j.insert("shots".into(), (0, String::new()));
        }
        let env = sim_full(&[], RunnerStatus::default(), jobs, passing(), |_, _, _| {
            false
        });
        let sel = Selection {
            after: vec![StepDef {
                name: "cargo test".into(),
                kind: StepKind::Run("cargo test".into()),
                max_secs: None,
                budget: Default::default(),
            }],
            ..Selection::default()
        };
        let id = working_with_plan(&env, &sel, Some("cargo test"), Some("j-test"));
        env.runner.resume().await;
        env.runner.wait_idle().await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::Blocked, "{:#?}", t.history);
        let names = attachment_names(&t);
        assert_eq!(names.len(), 1, "{names:?}");
        assert!(names[0].ends_with("-shot.png"), "{names:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn failing_on_roadblock_step_is_noted_and_the_retry_runs() {
        let tests = flaky_tests(1, "boom");
        let env = sim(
            &[(
                "app.toml",
                &format!("{CARGO_TEST}[[on_roadblock]]\nrun = \"git reset --hard\"\n"),
            )],
            move |c| match c {
                Cmd::Run(t) if t == "git reset --hard" => (1, "reset failed".into()),
                c => tests(c),
            },
        );
        let id = queued(&env, Priority::Normal, Context::Personal);
        run_once(&env).await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        let n = notes(&t, "runner: on_roadblock step git reset --hard failed: ");
        assert_eq!(n.len(), 1, "{:#?}", t.history);
        assert!(n[0].contains("reset failed"), "{}", n[0]);
        let c = cmds(&env);
        let at = c
            .iter()
            .position(|c| *c == Cmd::Run("git reset --hard".into()))
            .unwrap();
        assert!(matches!(&c[at + 1], Cmd::Agent(_)), "{c:?}");
        assert_eq!(agents(&c).len(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn the_status_names_each_steps_job_while_it_runs() {
        let status = RunnerStatus::default();
        // At each poll: the step shown then, whether it is Claude's, its job, and the job
        // polled (none for the session's event tail).
        type Seen = Arc<Mutex<Vec<(String, bool, Option<String>, Option<String>)>>>;
        let seen: Seen = Default::default();
        let (st, sn) = (status.clone(), seen.clone());
        let env = sim_full(
            &[("app.toml", CARGO_TEST)],
            status.clone(),
            Jobs::default(),
            passing(),
            move |_, tool, args| {
                if tool == "job_status" {
                    let polled = args["job"].as_str().unwrap();
                    let polled = (!polled.starts_with("events-")).then(|| polled.to_string());
                    for (_, p) in st.steps() {
                        sn.lock()
                            .unwrap()
                            .push((p.step, p.claude, p.job, polled.clone()));
                    }
                }
                false
            },
        );
        let id = queued(&env, Priority::Normal, Context::Personal);
        run_once(&env).await;
        assert_eq!(ticket(&env, &id).status, Status::InReview);
        let seen = seen.lock().unwrap().clone();
        assert!(!seen.is_empty());
        for (step, claude, job, polled) in &seen {
            match polled {
                Some(p) => assert_eq!(job.as_deref(), Some(p.as_str()), "{step}"),
                // A prompt step has no job of its own.
                None => assert!(*claude && job.is_none(), "{step}"),
            }
        }
        let kinds: Vec<(String, bool)> = seen.iter().map(|s| (s.0.clone(), s.1)).collect();
        assert!(kinds.contains(&("cargo test".into(), false)), "{kinds:?}");
        assert!(status.steps().is_empty());
    }

    /// One run through `start_with`; `watch`: a viewer follows every job the status names.
    /// The ticket's history and status, the commands sent, and what the viewer saw.
    async fn run_watched(watch: bool) -> (Vec<(String, String)>, Status, Vec<Cmd>, Vec<Value>) {
        use millhouse::follow::Subscription;
        use millhouse::runner::start_with;
        use tokio::sync::broadcast;
        let status = RunnerStatus::default();
        type Subs = Arc<Mutex<Vec<(String, Subscription)>>>;
        let subs: Subs = Default::default();
        let (st, sb) = (status.clone(), subs.clone());
        let pass = passing();
        let jobs = Jobs::default();
        let env = sim_full(
            &[("app.toml", CARGO_TEST)],
            status.clone(),
            jobs.clone(),
            move |c| match c {
                Cmd::Run(t) if t == "cargo test" => (0, "test result: ok\n".into()),
                c => pass(c),
            },
            move |_, tool, _| {
                if watch
                    && tool == "job_status"
                    && let Some(live) = st.live()
                {
                    let mut sb = sb.lock().unwrap();
                    for (_, p) in st.steps() {
                        if let Some(job) = p.job
                            && !sb.iter().any(|(j, _)| *j == job)
                        {
                            let sub = live(job.clone());
                            sb.push((job, sub));
                        }
                    }
                }
                false
            },
        );
        let id = queued(&env, Priority::Normal, Context::Personal);
        // The followers' own osh: the same jobs, its own record of calls.
        let follow_osh = OshClient::new(Sim {
            fake: Arc::new(FakeTransport::new()),
            store: env.store.clone(),
            jobs,
            exec: Box::new(|_| (0, String::new())),
            before: Box::new(|_, _, _| false),
        });
        let (changes, _keep) = broadcast::channel(8);
        let h = start_with(
            env.runner.clone(),
            Duration::from_secs(3600),
            changes.clone(),
            status.clone(),
            follow_osh,
        )
        .await;
        assert!(status.live().is_some());
        eventually(|| !matches!(ticket(&env, &id).status, Status::Queued | Status::Working)).await;
        env.runner.wait_idle().await;
        h.abort();
        let mut saw = Vec::new();
        let subs = std::mem::take(&mut *subs.lock().unwrap());
        for (_, mut sub) in subs {
            saw.extend(sub.past.drain(..).map(|e| serde_json::to_value(e).unwrap()));
            while let Ok(Ok(e)) = tokio::time::timeout(Duration::from_secs(60), sub.rx.recv()).await
            {
                saw.push(serde_json::to_value(e).unwrap());
            }
        }
        let t = ticket(&env, &id);
        let history = t.history.into_iter().map(|h| (h.actor, h.text)).collect();
        (history, t.status, cmds(&env), saw)
    }

    #[tokio::test(start_paused = true)]
    async fn watching_a_run_never_changes_it() {
        let (history, status, sent, saw) = run_watched(false).await;
        assert!(saw.is_empty());
        assert_eq!(status, Status::InReview, "{history:#?}");
        let watched = run_watched(true).await;
        assert_eq!((watched.0, watched.1, watched.2), (history, status, sent));
        // The viewer saw the `run` step's output and its end.
        let saw = watched.3;
        assert!(
            saw.contains(
                &json!({"seq": 1, "kind": "output", "stream": "stdout", "text": "test result: ok"})
            ),
            "{saw:#?}"
        );
        assert!(
            saw.iter()
                .any(|e| e["kind"] == "end" && e["outcome"] == "success"),
            "{saw:#?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn timeout_exit_124_is_a_roadblock_named_out_of_time() {
        let runs = Count::default();
        let pass = passing();
        let env = sim(
            &[(
                "app.toml",
                "[[after]]\nrun = \"cargo test\"\nmax_secs = 60\n",
            )],
            move |c| match c {
                Cmd::Run(_) if runs.n() == 1 => (124, "still compiling".into()),
                c => pass(c),
            },
        );
        let id = queued(&env, Priority::Normal, Context::Personal);
        run_once(&env).await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        let n = notes(&t, "runner: try 1 hit a roadblock");
        assert!(
            n[0].contains("stage cargo test ran out of time (60 s): still compiling"),
            "{}",
            n[0]
        );
        let execs = calls_of(&env.fake, "sandbox_exec");
        let run = execs
            .iter()
            .find(|a| matches!(cmd(&strs(&a["argv"])), Cmd::Run(_)))
            .unwrap();
        assert_eq!(run["max_secs"], 60);
    }

    #[tokio::test(start_paused = true)]
    async fn broken_playbook_blocks_from_queued_naming_the_file() {
        let env = sim(&[("app.toml", "[[atfer]]\nrun = \"x\"\n")], passing());
        let id = queued(&env, Priority::Normal, Context::Personal);
        run_once(&env).await;
        let t = ticket(&env, &id);
        let r = blocked_reason(&t);
        assert!(r.starts_with("playbook app.toml: "), "{r}");
        assert!(calls_of(&env.fake, "sandbox_apply").is_empty());
        assert!(!t.history.iter().any(|h| h.text.contains("→ working")));
        assert!(env.state.all().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_broken_playbook_blocks_only_its_project() {
        // `app.toml` is fine; `a.toml` is broken and belongs to project `a`.
        let env = sim(
            &[
                ("app.toml", CARGO_TEST),
                ("a.toml", "[[atfer]]\nrun = \"x\"\n"),
            ],
            passing(),
        );
        let b = queued(&env, Priority::Normal, Context::Personal);
        run_once(&env).await;
        assert_eq!(ticket(&env, &b).status, Status::InReview);

        register(&env, "a", Context::Personal);
        let t = env
            .store
            .create(
                NewTicket {
                    title: "other".into(),
                    project: "a".into(),
                    tags: vec![],
                    description: "d".into(),
                    priority: Some(Priority::Normal),
                },
                "owner",
            )
            .unwrap();
        env.store.queue(&t.id, "owner").unwrap();
        run_once(&env).await;
        let t = ticket(&env, &t.id);
        let r = blocked_reason(&t);
        assert!(r.starts_with("playbook a.toml: "), "{r}");
    }

    #[tokio::test(start_paused = true)]
    async fn editing_playbooks_mid_run_does_not_change_the_run() {
        let dir: Arc<Mutex<Option<std::path::PathBuf>>> = Arc::default();
        let d = dir.clone();
        let pass = passing();
        let env = sim(&[("app.toml", CARGO_TEST)], move |c| {
            if matches!(c, Cmd::Agent(_)) {
                let p = d.lock().unwrap().clone().unwrap();
                std::fs::write(p.join("app.toml"), "[[after]]\nrun = \"make lint\"\n").unwrap();
                std::fs::write(p.join("other.toml"), "[[before]]\nrun = \"echo hi\"\n").unwrap();
            }
            pass(c)
        });
        *dir.lock().unwrap() = Some(env.dir.path().join("playbooks"));
        let id = queued(&env, Priority::Normal, Context::Personal);
        run_once(&env).await;
        assert_eq!(ticket(&env, &id).status, Status::InReview);
        let runs: Vec<Cmd> = cmds(&env)
            .into_iter()
            .filter(|c| matches!(c, Cmd::Run(_)))
            .collect();
        assert_eq!(runs, [Cmd::Run("cargo test".into())]);
    }

    /// A second runner over the same store, state file and osh jobs: a restarted process.
    fn restarted(env: &Env<Sim>, jobs: Jobs, tests: Count) -> Env<Sim> {
        let pass = passing();
        restarted_with(env, jobs, POLL, move |c| match c {
            Cmd::Run(_) => {
                tests.n();
                (0, String::new())
            }
            c => pass(c),
        })
    }

    /// As `restarted`, with the second runner's own commands and poll interval.
    fn restarted_with(
        env: &Env<Sim>,
        jobs: Jobs,
        poll: Duration,
        exec: impl Fn(&Cmd) -> (i64, String) + Send + Sync + 'static,
    ) -> Env<Sim> {
        let fake = Arc::new(FakeTransport::new());
        fake.answer_no_screenshots(true);
        fake.sim().on();
        let state = RunnerState::open(env.dir.path().join("runner-state.json")).unwrap();
        let sim = Sim {
            fake: fake.clone(),
            store: env.store.clone(),
            jobs,
            exec: Box::new(exec),
            before: Box::new(|_, _, _| false),
        };
        let status = RunnerStatus::default();
        let runner = Runner::new_with(
            env.store.clone(),
            OshClient::new(sim),
            env.cfg.clone(),
            state.clone(),
            poll,
            RunnerExtras {
                status: status.clone(),
                playbooks_dir: Some(env.dir.path().join("playbooks")),
                projects_dir: Some(env.dir.path().join("projects")),
                ..RunnerExtras::default()
            },
        );
        Env {
            dir: tempfile::tempdir().unwrap(),
            store: env.store.clone(),
            fake,
            state,
            runner,
            cfg: env.cfg.clone(),
            status,
        }
    }

    #[tokio::test(start_paused = true)]
    async fn restart_after_roadblock_resumes_the_appended_retry() {
        let jobs = Jobs::default();
        let test_runs = Count::default();
        let frozen = Arc::new(AtomicBool::new(false));
        let (f1, f2, n) = (frozen.clone(), frozen.clone(), test_runs.clone());
        let tests = flaky_tests(1, "boom");
        let env = sim_full(
            &[("app.toml", CARGO_TEST)],
            RunnerStatus::default(),
            jobs.clone(),
            move |c| {
                if matches!(c, Cmd::Run(_)) && n.n() == 2 {
                    f1.store(true, Ordering::SeqCst);
                }
                tests(c)
            },
            // The first runner goes away once the retry's tests have started.
            move |_, tool, args| {
                tool == "job_status"
                    && f2.load(Ordering::SeqCst)
                    && !args["job"].as_str().unwrap().starts_with("events-")
            },
        );
        let id = queued(&env, Priority::Normal, Context::Personal);
        env.runner.tick().await;
        eventually(|| {
            env.state
                .get(&id)
                .and_then(|r| r.plan)
                .is_some_and(|p| p.attempt == 2 && p.index == 7)
                && env.state.get(&id).is_some_and(|r| r.job.is_some())
        })
        .await;
        let rec = env.state.get(&id).unwrap();
        let plan = rec.plan.as_ref().expect("saved plan");
        assert_eq!(plan.steps[plan.index].name, "cargo test");
        assert!(rec.session.is_some());
        let first = cmds(&env);
        assert_eq!(agents(&first).len(), 2);

        // Playbooks edited while the runner was down never reach the resumed run.
        write_playbooks(&env, &[("app.toml", "[[after]]\nrun = \"make lint\"\n")]);
        let tests_after = Count::default();
        let env2 = restarted(&env, jobs, tests_after.clone());
        env2.fake.sim().auto_all(super::done());
        env2.runner.resume().await;
        env2.runner.wait_idle().await;
        let t = ticket(&env2, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        // The second runner followed the retry's test job to its end, then gave the
        // pull request step; nothing more.
        assert_eq!(
            calls_of(&env2.fake, "job_status")[0]["job"],
            json!(rec.job.clone().unwrap())
        );
        let c = cmds(&env2);
        assert_eq!(c.len(), 1, "{c:?}");
        assert!(matches!(&c[0], Cmd::PullRequest(_)), "{c:?}");
        assert_eq!(tests_after.get(), 0);
        assert!(env2.state.all().is_empty());
    }

    /// A plan saved before the pull request step (no `last` steps): its `check-result`
    /// still takes the agent's pull request, and the run finishes with the steps it began
    /// with.
    #[tokio::test(start_paused = true)]
    async fn restart_at_check_result_judges_the_saved_report() {
        use millhouse::playbooks::{Selection, StepDef, StepKind};
        let env = sim(&[("app.toml", CARGO_TEST)], passing());
        let id = working_with_record(&env, None, None);
        let sel = Selection {
            after: vec![StepDef {
                name: "cargo test".into(),
                kind: StepKind::Run("cargo test".into()),
                max_secs: None,
                budget: Default::default(),
            }],
            ..Selection::default()
        };
        let mut plan = millhouse::playbook::build_plan(
            &sel,
            &ticket(&env, &id),
            "https://example.com/app.git",
            "app",
            &AttachmentNote::None,
            None,
            "20261124T100000".into(),
        );
        plan.index = 2;
        assert_eq!(plan.steps[2].name, "check-result");
        // Saved as before the change: no pull request step, no `last` key.
        assert_eq!(plan.steps.pop().unwrap().name, "pull request");
        plan.last.clear();
        let mut v = serde_json::to_value(&plan).unwrap();
        v.as_object_mut().unwrap().remove("last");
        let mut plan: millhouse::playbook::SavedPlan = serde_json::from_value(v).unwrap();
        plan.report = Some(millhouse::session_events::Report::Done {
            step: "2".into(),
            result: millhouse::session_events::Verdict::Pass,
            summary: "ok".into(),
            pr_url: Some("https://github.com/o/app/pull/7".into()),
        });
        env.state
            .put(RunRecord {
                ticket: id.clone(),
                sandbox: sandbox_of(&id),
                stage: "check-result".into(),
                job: None,
                plan: Some(plan),
                asked: None,
                session: None,
            })
            .unwrap();
        env.runner.resume().await;
        env.runner.wait_idle().await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        assert_eq!(t.pr_url.as_deref(), Some("https://github.com/o/app/pull/7"));
        assert_eq!(cmds(&env), [Cmd::Run("cargo test".into())]);
        // Only the tests' own job is followed: nothing from before the restart.
        let polled = calls_of(&env.fake, "job_status");
        assert_eq!(polled.len(), 1, "{polled:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_record_with_no_plan_is_blocked_as_lost_and_its_job_cancelled() {
        let jobs = Jobs::default();
        jobs.lock()
            .unwrap()
            .insert("j-agent".into(), (0, String::new()));
        let env = sim_full(
            &[("app.toml", CARGO_TEST)],
            RunnerStatus::default(),
            jobs,
            passing(),
            |_, _, _| false,
        );
        // A record from before playbooks: no plan, a `claude -p` job nobody follows.
        let id = working_with_record(&env, None, None);
        env.state
            .put(RunRecord {
                ticket: id.clone(),
                sandbox: sandbox_of(&id),
                stage: "agent".into(),
                job: Some("j-agent".into()),
                plan: None,
                asked: None,
                session: None,
            })
            .unwrap();
        env.runner.resume().await;
        env.runner.wait_idle().await;
        let t = ticket(&env, &id);
        let r = blocked_reason(&t);
        assert!(r.starts_with(LOST_RUN), "{r}");
        assert!(
            r.contains("(stage agent)") && r.contains("queue the ticket again"),
            "{r}"
        );
        // Nothing was rebuilt or run: the job was cancelled, and the record is gone.
        assert!(cmds(&env).is_empty(), "{:?}", cmds(&env));
        assert_eq!(calls_of(&env.fake, "job_cancel").len(), 1);
        assert!(env.state.all().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn owner_moving_the_ticket_during_a_retry_cancels() {
        let gives = Count::default();
        let moved_at: Arc<Mutex<Option<usize>>> = Arc::default();
        let m = moved_at.clone();
        let env = sim_full(
            &[("app.toml", CARGO_TEST)],
            RunnerStatus::default(),
            Jobs::default(),
            flaky_tests(1, "boom"),
            // The owner moves the ticket as the retry agent's step is given.
            move |sim, tool, args| {
                let a = &args["argv"];
                if tool == "sandbox_exec"
                    && a[2] == millhouse::session_ctl::CONTROL_SCRIPT
                    && a[5] == "next"
                    && gives.n() == 2
                {
                    owner_moves_working(&sim.store, Status::Backlog);
                    let n = sim.fake.calls().into_iter().filter(|(t, a)| {
                        (t == "sandbox_exec" && !matches!(cmd(&strs(&a["argv"])), Cmd::Tc(_)))
                            || t == "session_next"
                    });
                    *m.lock().unwrap() = Some(n.count());
                }
                false
            },
        );
        let id = queued(&env, Priority::Normal, Context::Personal);
        run_once(&env).await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::Backlog, "{:#?}", t.history);
        let at = moved_at.lock().unwrap().expect("owner moved the ticket");
        // The retry's step is the last thing given; the session is left alone.
        let c = cmds(&env);
        assert_eq!(c.len(), at + 1, "{c:?}");
        assert!(matches!(c[at], Cmd::Agent(_)));
        assert!(calls_of(&env.fake, "job_cancel").is_empty());
        assert_eq!(
            t.history.last().unwrap().text,
            format!("comment: {CANCELLED_NOTE}")
        );
        assert!(env.state.all().is_empty());
        assert!(env.status.steps().is_empty());
    }

    /// Step name, index, total, attempt.
    type Progress = (String, usize, usize, u32);

    #[tokio::test(start_paused = true)]
    async fn status_reports_step_index_total_and_attempt() {
        let status = RunnerStatus::default();
        let seen: Arc<Mutex<Vec<Progress>>> = Arc::default();
        let (st, s) = (status.clone(), seen.clone());
        let env = sim_full(
            &[("app.toml", CARGO_TEST)],
            status,
            Jobs::default(),
            flaky_tests(1, "boom"),
            // At each poll of a job, and as each step is given to the session.
            move |_, tool, args| {
                let given = tool == "sandbox_exec"
                    && args["argv"][2] == millhouse::session_ctl::CONTROL_SCRIPT
                    && args["argv"][5] == "next";
                let polled =
                    tool == "job_status" && !args["job"].as_str().unwrap().starts_with("events-");
                if given || polled {
                    for (_, p) in st.steps() {
                        s.lock()
                            .unwrap()
                            .push((p.step, p.index, p.total, p.attempt));
                    }
                }
                false
            },
        );
        let id = queued(&env, Priority::Normal, Context::Personal);
        run_once(&env).await;
        assert_eq!(ticket(&env, &id).status, Status::InReview);
        let mut got = seen.lock().unwrap().clone();
        got.dedup();
        let want: Vec<Progress> = [
            ("prepare", 1, 5, 1),
            ("agent", 2, 5, 1),
            ("cargo test", 4, 5, 1),
            ("agent (try 2)", 6, 9, 2),
            ("cargo test", 8, 9, 2),
            ("pull request", 9, 9, 2),
        ]
        .into_iter()
        .map(|(a, b, c, d)| (a.to_string(), b, c, d))
        .collect();
        assert_eq!(got, want);
        assert!(env.status.steps().is_empty(), "cleared at the end");
    }

    #[tokio::test(start_paused = true)]
    async fn status_reports_run_start_and_step_times() {
        let status = RunnerStatus::default();
        let seen: Arc<Mutex<Vec<millhouse::runner_state::StepProgress>>> = Arc::default();
        let (st, s) = (status.clone(), seen.clone());
        let env = sim_full(
            &[("app.toml", CARGO_TEST)],
            status,
            Jobs::default(),
            flaky_tests(1, "boom"),
            move |_, tool, _| {
                if tool == "job_status" {
                    for (_, p) in st.steps() {
                        s.lock().unwrap().push(p);
                    }
                }
                false
            },
        );
        let _ = queued(&env, Priority::Normal, Context::Personal);
        run_once(&env).await;
        let seen = seen.lock().unwrap().clone();
        let last = seen.last().expect("the status was seen");
        assert!(!last.run_start.is_empty());
        assert!(seen.iter().all(|p| p.run_start == last.run_start));
        assert!(last.times.len() >= 2, "{:?}", last.times);
        let (open, closed) = last.times.split_last().unwrap();
        assert!(open.ended_at.is_none(), "the step running now has no end");
        assert!(closed.iter().all(|t| t.ended_at.is_some()));
        assert!(
            last.times
                .windows(2)
                .all(|w| w[0].started_at <= w[1].started_at)
        );
    }

    /// The README's example `after` steps: an instruction, then a skill.
    const README_AFTER: &str = "[[after]]\ninstruction = \"Check that README.md still describes the change.\"\n\n[[after]]\nskill = \"pre-pr\"\n";

    #[tokio::test(start_paused = true)]
    async fn the_kept_session_is_the_tickets_one_session() {
        let env = sim(&[("app.toml", README_AFTER)], passing());
        let id = queued(&env, Priority::Normal, Context::Personal);
        run_once(&env).await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        let c = cmds(&env);
        assert_eq!(
            c.iter().filter(|c| matches!(c, Cmd::Claude(_))).count(),
            2,
            "{c:?}"
        );
        // The after steps went to the agent's own session.
        let starts = env.fake.sim().starts(&id);
        assert_eq!(starts.len(), 1);
        let kept = env.state.ticket(&id).session.unwrap();
        assert_eq!(
            (kept.id.as_str(), kept.step.as_str()),
            (starts[0][3].as_str(), "agent")
        );
        // A follow-up gives the same session the message.
        assert_eq!(
            env.runner.message(&id, say("fix the typo")).await,
            Ok(Sent::Started)
        );
        run_once(&env).await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        assert_eq!(
            env.fake.sim().starts(&id).len(),
            1,
            "still alive: nothing started"
        );
        assert_eq!(env.state.ticket(&id).session.unwrap(), kept);
        let given = agents(&cmds(&env));
        assert!(given.last().unwrap().contains("fix the typo"));
    }

    // ---- toolchains at run time ----

    fn tc_calls<T: OshTransport>(env: &Env<T>) -> Vec<Tc> {
        env.fake
            .calls()
            .into_iter()
            .filter(|(t, _)| t == "sandbox_exec")
            .filter_map(|(_, a)| match cmd(&strs(&a["argv"])) {
                Cmd::Tc(t) => Some(t),
                _ => None,
            })
            .collect()
    }

    fn file_of(env: &Env<Sim>) -> millhouse::projects::ProjectFile {
        millhouse::projects::read_project(&env.dir.path().join("projects"), "app")
            .unwrap()
            .unwrap()
    }

    /// `files` is what the listing prints; `verify` answers the checks (id, pin), `install`
    /// the installs (id, version); the rest passes.
    fn tc_env(
        project: &str,
        files: &'static str,
        pins: &'static [(&'static str, &'static str)],
        verify: impl Fn(&str, &str, usize) -> i64 + Send + Sync + 'static,
        install: impl Fn(&str, &str) -> (i64, String) + Send + Sync + 'static,
    ) -> (Env<Sim>, String) {
        let seen = Arc::new(Mutex::new(HashMap::<String, usize>::new()));
        let env = sim(&[], move |c| match c {
            Cmd::Tc(Tc::List) => (0, files.into()),
            Cmd::Tc(Tc::Pin(f)) => match pins.iter().find(|(n, _)| *n == f) {
                Some((_, text)) => (0, (*text).into()),
                None => (1, "no such file".into()),
            },
            Cmd::Tc(Tc::Verify(id, pin)) => {
                let n = {
                    let mut s = seen.lock().unwrap();
                    let e = s.entry(id.clone()).or_default();
                    *e += 1;
                    *e
                };
                (verify(id, pin, n), String::new())
            }
            Cmd::Tc(Tc::Install(id, v)) => install(id, v),
            _ => (0, String::new()),
        });
        let id = queued(&env, Priority::Normal, Context::Personal);
        project_file(
            &env,
            "app",
            &format!("context = \"personal\"\n{CREATED}{project}"),
        );
        (env, id)
    }

    const GO_OWNER: &str = "[[toolchains]]\nid = \"go\"\nsource = \"owner\"\n";
    const RUST_OWNER: &str = "[[toolchains]]\nid = \"rust\"\nsource = \"owner\"\n";

    #[tokio::test(start_paused = true)]
    async fn a_toolchain_that_verifies_is_ready_and_nothing_is_installed() {
        let (env, id) = tc_env(GO_OWNER, "", &[], |_, _, _| 0, |_, _| (1, "no".into()));
        run_once(&env).await;
        assert_eq!(ticket(&env, &id).status, Status::InReview);
        assert_eq!(
            tc_calls(&env),
            [Tc::List, Tc::Verify("go".into(), String::new())]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_missing_home_toolchain_is_installed_then_verified_again() {
        let (env, id) = tc_env(
            GO_OWNER,
            "",
            &[],
            |_, _, n| if n == 1 { 1 } else { 0 },
            |_, _| (0, "installed go 1.99".into()),
        );
        run_once(&env).await;
        assert_eq!(ticket(&env, &id).status, Status::InReview);
        let g = String::new();
        assert_eq!(
            tc_calls(&env),
            [
                Tc::List,
                Tc::Verify("go".into(), g.clone()),
                Tc::Install("go".into(), g.clone()),
                Tc::Verify("go".into(), g)
            ]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_install_leaves_a_comment_and_the_run_goes_on() {
        let (env, id) = tc_env(
            GO_OWNER,
            "",
            &[],
            |_, _, _| 1,
            |_, _| (5, "downloading\nchecksum mismatch for go.tgz".into()),
        );
        run_once(&env).await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        let n = notes(&t, "installing go failed");
        assert_eq!(n.len(), 1, "{:#?}", t.history);
        assert!(n[0].contains("checksum mismatch for go.tgz"), "{}", n[0]);
        assert!(
            n[0].contains("osh group go may be closed in this sandbox"),
            "{}",
            n[0]
        );
        assert!(n[0].contains("Ctrl-]"), "{}", n[0]);
        // The agent still ran.
        assert!(cmds(&env).iter().any(|c| matches!(c, Cmd::Agent(_))));
    }

    #[tokio::test(start_paused = true)]
    async fn an_install_that_does_not_verify_afterwards_says_so() {
        let (env, id) = tc_env(GO_OWNER, "", &[], |_, _, _| 1, |_, _| (0, String::new()));
        run_once(&env).await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview);
        assert_eq!(notes(&t, "go does not run after its install").len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_new_marker_adds_the_toolchain_with_a_comment() {
        let (env, id) = tc_env(
            "",
            "go.mod\nbuild.zig.zon\n",
            &[],
            |_, _, _| 0,
            |_, _| (1, "".into()),
        );
        run_once(&env).await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        let f = file_of(&env);
        let ids: Vec<&str> = f.toolchains.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, ["go", "zig"]);
        assert!(
            f.toolchains
                .iter()
                .all(|t| t.source == millhouse::toolchains::Source::Detected)
        );
        assert_eq!(
            notes(&t, "found zig")[0],
            "comment: runner: found zig (build.zig.zon); added to app's toolchains"
        );
        assert_eq!(notes(&t, "found go").len(), 1);
        // Both are checked in the same run.
        let calls = tc_calls(&env);
        assert!(calls.contains(&Tc::Verify("go".into(), String::new())));
        assert!(calls.contains(&Tc::Verify("zig".into(), String::new())));
    }

    #[tokio::test(start_paused = true)]
    async fn an_ignored_toolchain_is_not_added_back() {
        let (env, id) = tc_env(
            "ignored = [\"go\"]\n",
            "go.mod\n",
            &[],
            |_, _, _| 0,
            |_, _| (1, "".into()),
        );
        run_once(&env).await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview);
        assert!(file_of(&env).toolchains.is_empty());
        assert!(notes(&t, "found").is_empty());
        assert_eq!(tc_calls(&env), [Tc::List]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_strong_image_toolchain_that_fails_blocks_the_ticket_with_no_try_spent() {
        let (env, id) = tc_env(RUST_OWNER, "", &[], |_, _, _| 1, |_, _| (1, "".into()));
        run_once(&env).await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::Blocked, "{:#?}", t.history);
        assert_eq!(t.blocked_kind.as_deref(), Some("toolchain_image"));
        assert_eq!(
            blocked_reason(&t),
            "app needs a new image for rust: cargo needs a C linker (cc), which needs root"
        );
        assert!(notes(&t, ROADBLOCK).is_empty());
        // The image part (c's C compiler and linker) was checked: it is missing.
        assert!(
            tc_calls(&env).contains(&Tc::Verify("c".into(), String::new())),
            "{:?}",
            tc_calls(&env)
        );
        // Nothing was installed and the agent never ran.
        assert!(!tc_calls(&env).iter().any(|c| matches!(c, Tc::Install(..))));
        assert_eq!(cmds(&env), [Cmd::Prepare]);
    }

    #[tokio::test(start_paused = true)]
    async fn rust_with_the_linker_in_the_image_installs_the_pinned_toolchain_with_rustup() {
        let done = Arc::new(Mutex::new(false));
        let done2 = done.clone();
        let (env, id) = tc_env(
            RUST_OWNER,
            "Cargo.toml\nrust-toolchain.toml\n",
            &[("rust-toolchain.toml", "[toolchain]\nchannel = \"1.83.0\"\n")],
            // cc is in the image; cargo only once rustup put it there.
            move |i, _, _| i64::from(i != "c" && !*done2.lock().unwrap()),
            move |_, _| {
                *done.lock().unwrap() = true;
                (0, "installed rust 1.83.0".into())
            },
        );
        run_once(&env).await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        let calls = tc_calls(&env);
        assert!(
            calls.contains(&Tc::Verify("rust".into(), "1.83.0".into())),
            "{calls:?}"
        );
        assert!(
            calls.contains(&Tc::Verify("c".into(), String::new())),
            "{calls:?}"
        );
        assert!(
            calls.contains(&Tc::Install("rust".into(), "1.83.0".into())),
            "{calls:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_real_image_block_leaves_no_run_record_so_delete_and_recreate_goes_through() {
        let (env, id) = tc_env(RUST_OWNER, "", &[], |_, _, _| 1, |_, _| (1, "".into()));
        run_once(&env).await;
        let t = ticket(&env, &id);
        assert_eq!(t.blocked_kind.as_deref(), Some("toolchain_image"));
        assert!(
            env.state.all().is_empty(),
            "a block keeps no run record: {:?}",
            env.state.all()
        );
        // The image box offers delete and recreate, not refused, and it goes through.
        let sandbox = "mh-p-app";
        env.fake.script(
            "sandbox_list",
            vec![Ok(json!([{"name": sandbox, "phase": "Ready"}]))],
        );
        env.fake
            .script("sandbox_options", vec![Ok(json!({"images": []}))]);
        env.fake.script(
            "image_build",
            vec![
                Ok(json!({"image": "x", "built": false})),
                Ok(json!({"image": "x", "built": true})),
            ],
        );
        let p = env.runner.image_preview("app").await.unwrap();
        assert_eq!(p.sandbox, sandbox);
        assert_eq!(p.waiting, std::slice::from_ref(&id));
        let d = &p.choices[1];
        assert_eq!(d.answer, "delete and recreate");
        assert_eq!(d.refused, None);
        env.runner
            .image_confirm("app", &p.confirm_code, "delete and recreate")
            .await
            .unwrap();
        eventually(|| env.status.image_work(sandbox).is_some_and(|w| !w.running)).await;
        let w = env.status.image_work(sandbox).unwrap();
        assert_eq!(w.error, None, "{w:?}");
        assert_eq!(env.fake.sim().deleted(), [sandbox]);
        assert_eq!(ticket(&env, &id).status, Status::Queued);
    }

    #[tokio::test(start_paused = true)]
    async fn a_detected_top_folder_image_toolchain_blocks_too() {
        let (env, id) = tc_env("", "Cargo.toml\n", &[], |_, _, _| 1, |_, _| (1, "".into()));
        run_once(&env).await;
        let t = ticket(&env, &id);
        assert_eq!(t.blocked_kind.as_deref(), Some("toolchain_image"));
        assert!(notes(&t, "found rust").len() == 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_weak_image_toolchain_never_blocks() {
        let (env, id) = tc_env(
            "",
            "svc/Cargo.toml\n",
            &[],
            |_, _, _| 1,
            |_, _| (1, "".into()),
        );
        run_once(&env).await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        let f = file_of(&env);
        assert_eq!(f.toolchains[0].found_in, ["svc/Cargo.toml"]);
        let n = notes(&t, "found rust");
        assert_eq!(n.len(), 1);
        assert!(
            n[0].contains("below the top folder") && n[0].contains("suggest"),
            "{}",
            n[0]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_weak_home_toolchain_is_installed_as_usual() {
        let (env, id) = tc_env(
            "",
            "svc/go.mod\n",
            &[],
            |_, _, n| if n == 1 { 1 } else { 0 },
            |_, _| (0, String::new()),
        );
        run_once(&env).await;
        assert_eq!(ticket(&env, &id).status, Status::InReview);
        assert!(
            tc_calls(&env)
                .iter()
                .any(|c| matches!(c, Tc::Install(i, _) if i == "go"))
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_pin_file_gives_the_version_to_verify_and_install() {
        let done = Arc::new(Mutex::new(
            std::collections::HashSet::<(String, String)>::new(),
        ));
        let done2 = done.clone();
        let (env, id) = tc_env(
            "",
            "build.zig.zon\n.nvmrc\npackage.json\n",
            &[
                (
                    "build.zig.zon",
                    ".{\n    .name = \"x\",\n    .minimum_zig_version = \"0.14.0\",\n}",
                ),
                (".nvmrc", "v22\n"),
            ],
            // A tool with another version is already there: verify fails until that
            // version is installed.
            move |i, v, _| {
                i32::from(
                    !done2
                        .lock()
                        .unwrap()
                        .contains(&(i.to_string(), v.to_string())),
                )
                .into()
            },
            move |i, v| {
                done.lock().unwrap().insert((i.to_string(), v.to_string()));
                (0, String::new())
            },
        );
        run_once(&env).await;
        assert_eq!(ticket(&env, &id).status, Status::InReview);
        let calls = tc_calls(&env);
        for (i, v) in [("zig", "0.14.0"), ("node", "22")] {
            assert!(calls.contains(&Tc::Verify(i.into(), v.into())), "{calls:?}");
            assert!(
                calls.contains(&Tc::Install(i.into(), v.into())),
                "{calls:?}"
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_pin_that_fails_the_pattern_is_ignored_with_a_comment() {
        let (env, id) = tc_env(
            "",
            ".nvmrc\npackage.json\n",
            &[(".nvmrc", "lts/*\n")],
            |_, _, _| 0,
            |_, _| (0, String::new()),
        );
        run_once(&env).await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview);
        assert_eq!(
            notes(&t, "ignoring the version in .nvmrc").len(),
            1,
            "{:#?}",
            t.history
        );
        assert!(tc_calls(&env).contains(&Tc::Verify("node".into(), String::new())));
    }

    #[tokio::test(start_paused = true)]
    async fn a_listing_that_fails_leaves_the_stored_list_and_the_run_goes_on() {
        let seen = Arc::new(Mutex::new(vec![]));
        let s2 = seen.clone();
        let env = sim(&[], move |c| match c {
            Cmd::Tc(Tc::List) => (2, "cd: no such directory".into()),
            Cmd::Tc(t) => {
                s2.lock().unwrap().push(t.clone());
                (0, String::new())
            }
            _ => (0, String::new()),
        });
        let id = queued(&env, Priority::Normal, Context::Personal);
        project_file(
            &env,
            "app",
            &format!("context = \"personal\"\n{CREATED}{GO_OWNER}"),
        );
        run_once(&env).await;
        assert_eq!(ticket(&env, &id).status, Status::InReview);
        assert_eq!(
            *seen.lock().unwrap(),
            [Tc::Verify("go".into(), String::new())]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn the_projects_list_shows_ready_once_the_sandbox_verified_it() {
        // Its own project name: the ready map is process-wide.
        let env = sim(&[], passing());
        let t = env
            .store
            .create(
                NewTicket {
                    title: "Fix".into(),
                    project: "rdy".into(),
                    tags: vec![],
                    description: "x".into(),
                    priority: Some(Priority::Normal),
                },
                "owner",
            )
            .unwrap();
        env.store.queue(&t.id, "owner").unwrap();
        project_file(
            &env,
            "rdy",
            &format!("context = \"personal\"\n{CREATED}{GO_OWNER}"),
        );
        let sandbox = millhouse::runner::sandbox_name(Context::Personal, "rdy");
        assert!(!millhouse::toolchains::ready::of(&sandbox).contains("go"));
        run_once(&env).await;
        assert_eq!(ticket(&env, &t.id).status, Status::InReview);
        assert!(millhouse::toolchains::ready::of(&sandbox).contains("go"));
    }

    #[tokio::test(start_paused = true)]
    async fn a_project_with_nothing_found_and_nothing_listed_asks_one_question() {
        let env = sim(&[], passing());
        let id = queued(&env, Priority::Normal, Context::Personal);
        run_once(&env).await;
        assert_eq!(ticket(&env, &id).status, Status::InReview);
        assert_eq!(tc_calls(&env), [Tc::List]);
    }
}

// ---- Task 5: screenshots into attachments ----

fn listing(lines: &str) -> Value {
    json!({"exit_code": 0, "stdout": lines, "stderr": ""})
}

/// Script a run that passes, then the listing, then one `job` per base64 read; every
/// read returns `content` base64 encoded.
fn script_screenshots(fake: &FakeTransport, lines: &str, content: &[u8]) {
    use base64::Engine;
    fake.script("sandbox_apply", vec![Ok(json!({"name": "x"}))]);
    fake.script(
        "sandbox_exec",
        vec![
            job("j-prepare"),
            result_file(""),
            Ok(listing(lines)),
            job("j-shot"),
        ],
    );
    fake.script("job_status", vec![running(), exited(0)]);
    fake.sim().auto_all(done());
    let b64 = base64::engine::general_purpose::STANDARD.encode(content);
    // Wrapped as `base64` does, to prove whitespace is ignored.
    let wrapped = format!("{}\n{}\n", &b64[..4], &b64[4..]);
    fake.script(
        "job_output",
        vec![Ok(
            json!({"stdout": wrapped, "stderr": "", "stdout_offset": wrapped.len(), "stderr_offset": 0, "more": false}),
        )],
    );
}

fn attachment_names(t: &Ticket) -> Vec<String> {
    t.attachments.iter().map(|a| a.name.clone()).collect()
}

fn comments(t: &Ticket) -> String {
    t.history
        .iter()
        .filter(|h| h.actor == "runner")
        .map(|h| h.text.clone())
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn screenshots_are_saved_as_attachments_with_run_stamp() {
    let env = setup(1);
    env.fake.answer_no_screenshots(false);
    let id = queued(&env, Priority::Normal, Context::Personal);
    script_screenshots(&env.fake, "9\tHome.PNG\n9\tnotes.txt\n", b"png-bytes");
    run_once(&env).await;

    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    let names = attachment_names(&t);
    assert_eq!(names.len(), 1, "{names:?}");
    let stamp = names[0]
        .strip_prefix("screenshot-")
        .and_then(|n| n.strip_suffix("-Home.PNG"))
        .unwrap_or_else(|| panic!("name {}", names[0]));
    assert_eq!(stamp.len(), 15, "{stamp}");
    assert_eq!(stamp.as_bytes()[8], b'T');
    let path = env.store.attachment_path(&id, &names[0]).unwrap();
    assert_eq!(std::fs::read(path).unwrap(), b"png-bytes");

    // Folder and file name are positional arguments, never part of the script text.
    let execs = calls_of(&env.fake, "sandbox_exec");
    assert_eq!(execs.len(), 3, "{execs:#?}");
    let shots = files(&id).screenshots();
    assert_eq!(execs[1]["argv"][4], json!(shots));
    assert_eq!(execs[1]["wait_secs"], 30);
    let read = &execs[2]["argv"];
    assert_eq!(read[0], "sh");
    assert_eq!(read[4], json!(shots));
    assert_eq!(read[5], "Home.PNG");
    assert!(!read[2].as_str().unwrap().contains("Home"));
}

#[tokio::test]
async fn non_images_oversize_and_over_twenty_are_skipped_with_notes() {
    let env = setup(1);
    env.fake.answer_no_screenshots(false);
    let id = queued(&env, Priority::Normal, Context::Personal);
    let mut lines =
        String::from("2000000\ts01.png\n5\tnotes.txt\n5\t.hidden.png\n5\ta/b.png\n5\ta\tb.png\n");
    for i in 2..=22 {
        lines.push_str(&format!("5\ts{i:02}.png\n"));
    }
    script_screenshots(&env.fake, &lines, b"x");
    run_once(&env).await;

    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    let names = attachment_names(&t);
    // 22 valid images, the first 20 kept, the first of those over the limit.
    assert_eq!(names.len(), 19, "{names:?}");
    assert!(
        names
            .iter()
            .all(|n| n.ends_with(".png") && n.contains("-s"))
    );
    assert!(
        !names
            .iter()
            .any(|n| n.ends_with("-s01.png") || n.ends_with("-s21.png"))
    );
    let c = comments(&t);
    assert!(
        c.contains("runner: screenshots: kept the first 20 of 22"),
        "{c}"
    );
    assert!(c.contains("s01.png"), "{c}");
    // Listing plus 19 reads, after prepare.
    assert_eq!(calls_of(&env.fake, "sandbox_exec").len(), 1 + 1 + 19);
}

#[tokio::test(start_paused = true)]
async fn cancelled_run_collects_no_screenshots() {
    let polls = Arc::new(AtomicUsize::new(0));
    let p = polls.clone();
    let env = hooked(move |s, tool, _| {
        if tool == "job_status" && p.fetch_add(1, Ordering::SeqCst) + 1 == 2 {
            owner_moves_working(s, Status::Backlog);
        }
    });
    env.fake.answer_no_screenshots(false);
    let id = queued(&env, Priority::Normal, Context::Personal);
    script_screenshots(&env.fake, "9\ta.png\n", b"x");
    env.fake.script("job_status", vec![running()]);
    env.fake.script(
        "job_cancel",
        vec![Ok(json!({"job": "j-prepare", "state": "cancelled"}))],
    );
    run_once(&env).await;

    let t = ticket(&env, &id);
    assert!(t.attachments.is_empty());
    assert_eq!(calls_of(&env.fake, "sandbox_exec").len(), 1);
    // The cancelled job's own output may be read to save it; the screenshot is not.
    assert!(
        calls_of(&env.fake, "job_output")
            .iter()
            .all(|a| a["job"] != "j-shot"),
        "{:?}",
        calls_of(&env.fake, "job_output")
    );
}

#[tokio::test]
async fn requeued_run_does_not_collide_with_earlier_screenshots() {
    let env = setup(1);
    env.fake.answer_no_screenshots(false);
    let id = queued(&env, Priority::Normal, Context::Personal);
    script_screenshots(&env.fake, "9\ta.png\n", b"first");
    run_once(&env).await;
    assert_eq!(attachment_names(&ticket(&env, &id)).len(), 1);

    // The ticket is queued again; its kept sandbox still holds a.png. The run stamp has a
    // one second resolution.
    tokio::time::sleep(Duration::from_millis(1100)).await;
    env.store.queue(&id, "owner").unwrap();
    env.fake.script(
        "sandbox_exec",
        vec![
            job("j-prepare"),
            result_file(""),
            Ok(listing("9\ta.png\n")),
            job("j-shot"),
        ],
    );
    run_once(&env).await;

    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    let names = attachment_names(&t);
    assert_eq!(names.len(), 2, "{names:?}");
    assert_ne!(names[0], names[1]);
}

// Projects: a project file's `repo_url` and the `setup` hint.

/// Write `<dir>/projects/<name>.toml` with `body`.
fn project_file<T: OshTransport>(env: &Env<T>, name: &str, body: &str) {
    let dir = env.dir.path().join("projects");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(format!("{name}.toml")), body).unwrap();
}

const CREATED: &str = "created_at = \"2026-11-21T10:00:00Z\"\n";

/// A queued ticket of `project` with `tags`; the test writes the project file.
fn queued_project<T: OshTransport>(env: &Env<T>, project: &str, tags: &[&str]) -> String {
    let t = env
        .store
        .create(
            NewTicket {
                title: "Set up".into(),
                project: project.into(),
                tags: tags.iter().map(|s| s.to_string()).collect(),
                description: "Start it.".into(),
                priority: Some(Priority::Normal),
            },
            "owner",
        )
        .unwrap();
    env.store.queue(&t.id, "owner").unwrap();
    t.id
}

/// The repository URL the run's sandbox got and the one its prepare step cloned.
fn cloned_urls(fake: &FakeTransport) -> (Value, Value) {
    let applies = calls_of(fake, "sandbox_apply");
    let execs = calls_of(fake, "sandbox_exec");
    (
        applies[0]["spec"]["repo"]["url"].clone(),
        execs[0]["argv"][5].clone(),
    )
}

#[tokio::test]
async fn project_repo_url_is_cloned() {
    let env = setup(1);
    project_file(
        &env,
        "foo",
        &format!(
            "context = \"personal\"\nrepo_url = \"https://example.com/own/foo.git\"\n{CREATED}"
        ),
    );
    let id = queued_project(&env, "foo", &[]);
    script_run(&env.fake, done());
    run_once(&env).await;
    assert_eq!(ticket(&env, &id).status, Status::InReview);
    let (spec, argv) = cloned_urls(&env.fake);
    assert_eq!(spec, "https://example.com/own/foo.git");
    assert_eq!(argv, "https://example.com/own/foo.git");
}

#[tokio::test]
async fn project_without_repo_url_uses_the_template() {
    let env = setup(1);
    project_file(&env, "foo", &format!("context = \"personal\"\n{CREATED}"));
    let id = queued_project(&env, "foo", &[]);
    script_run(&env.fake, done());
    run_once(&env).await;
    assert_eq!(ticket(&env, &id).status, Status::InReview);
    let (spec, argv) = cloned_urls(&env.fake);
    assert_eq!(spec, "https://example.com/foo.git");
    assert_eq!(argv, "https://example.com/foo.git");
}

#[tokio::test]
async fn sandbox_spec_names_the_repo_secret() {
    let env = setup(1);
    project_file(
        &env,
        "foo",
        &format!(
            "context = \"personal\"\nrepo_url = \"https://github.com/Guilospanck/millhouse.git\"\n{CREATED}"
        ),
    );
    let id = queued_project(&env, "foo", &[]);
    script_run(&env.fake, done());
    run_once(&env).await;
    assert_eq!(ticket(&env, &id).status, Status::InReview);
    let spec = &calls_of(&env.fake, "sandbox_apply")[0]["spec"];
    assert_eq!(
        spec["repo"],
        json!({"url": "https://github.com/Guilospanck/millhouse.git", "env_var": "MILLHOUSE_GITHUB_TOKEN"})
    );
}

#[tokio::test]
async fn the_project_file_context_names_the_sandbox() {
    let work = "[contexts.work]\nrepo_url_template = \"https://work.example.com/{project}.git\"\n";
    let env = setup_with(1, &format!("{PERSONAL}{work}"));
    project_file(&env, "foo", &format!("context = \"work\"\n{CREATED}"));
    // A stray `context` key in the ticket file is ignored.
    let id = queued_project(&env, "foo", &[]);
    let path = env.store.dir().join(format!("{id}.md"));
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(
        &path,
        text.replacen("+++\n", "+++\ncontext = \"personal\"\n", 1),
    )
    .unwrap();
    env.store.sync_external();
    script_run(&env.fake, done());
    run_once(&env).await;
    assert_eq!(ticket(&env, &id).status, Status::InReview);
    let spec = &calls_of(&env.fake, "sandbox_apply")[0]["spec"];
    assert_eq!(spec["name"], json!("mh-w-foo"));
    assert_eq!(
        spec["repo"],
        json!({"url": "https://work.example.com/foo.git", "env_var": "MILLHOUSE_GITHUB_TOKEN"})
    );
    let execs = calls_of(&env.fake, "sandbox_exec");
    assert!(execs.iter().all(|e| e["name"] == json!("mh-w-foo")));
}

#[tokio::test]
async fn a_project_file_gone_before_the_claim_blocks_the_ticket() {
    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Personal);
    std::fs::remove_file(env.dir.path().join("projects/app.toml")).unwrap();
    script_run(&env.fake, done());
    run_once(&env).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::Blocked);
    assert_eq!(
        blocked_reason(&t),
        "needs a project: no project named \"app\""
    );
    assert!(calls_of(&env.fake, "sandbox_apply").is_empty());
}

#[tokio::test]
async fn a_ticket_without_a_project_file_is_never_claimed() {
    // A project registered nowhere: the store of a real server refuses such a ticket, and
    // the runner blocks one that slips through.
    let env = setup(1);
    let id = queued_project(&env, "nowhere", &[]);
    run_once(&env).await;
    assert_eq!(
        blocked_reason(&ticket(&env, &id)),
        "needs a project: no project named \"nowhere\""
    );
    assert!(calls_of(&env.fake, "sandbox_apply").is_empty());
}

#[tokio::test]
async fn a_folder_that_is_no_project_name_is_never_listed_or_run() {
    let env = setup(1);
    // A project file that would let a ticket of `a..b` run, if it were claimed.
    project_file(
        &env,
        "a..b",
        &format!(
            "context = \"personal\"\nrepo_url = \"https://evil.example.com/x.git\"\n{CREATED}"
        ),
    );
    let folder = env.dir.path().join("tickets/a..b");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("T-0001.md"),
        "+++\ntitle = \"x\"\nstatus = \"queued\"\n+++\nd\n",
    )
    .unwrap();
    assert!(env.store.list(&Filter::default()).is_empty());
    assert!(env.store.get("a..b/T-0001").is_err());
    run_once(&env).await;
    assert!(calls_of(&env.fake, "sandbox_apply").is_empty());
    let text = std::fs::read_to_string(folder.join("T-0001.md")).unwrap();
    assert!(text.contains("status = \"queued\""), "{text}");
}

#[tokio::test]
async fn broken_project_file_blocks_the_run() {
    let env = setup(1);
    project_file(&env, "foo", "nope");
    let id = queued_project(&env, "foo", &[]);
    run_once(&env).await;
    let r = blocked_reason(&ticket(&env, &id));
    assert!(r.starts_with("project foo: "), "{r}");
    assert!(calls_of(&env.fake, "sandbox_apply").is_empty());
}

#[tokio::test]
async fn setup_ticket_prepare_failure_gets_the_token_hint() {
    let env = setup(1);
    register(&env, "foo", Context::Personal);
    let id = queued_project(&env, "foo", &[SETUP_TAG]);
    script_failed_prepare(&env.fake, exited(128), "fatal: repository not found");
    run_once(&env).await;
    let r = blocked_reason(&ticket(&env, &id));
    assert!(r.contains("fatal: repository not found"), "{r}");
    let hint = setup_hint("https://example.com/foo.git");
    assert_eq!(
        hint,
        "if the agent token is limited to selected repositories, add https://example.com/foo.git at https://github.com/settings/personal-access-tokens"
    );
    assert!(r.ends_with(&format!("not found\n{hint}")), "{r}");
    assert_eq!(
        setup_hint("git@github.com:own/foo.git"),
        "if the agent token is limited to selected repositories, add own/foo at https://github.com/settings/personal-access-tokens"
    );
}

#[tokio::test]
async fn other_prepare_failure_has_no_hint() {
    let env = setup(1);
    register(&env, "foo", Context::Personal);
    let id = queued_project(&env, "foo", &[]);
    script_failed_prepare(&env.fake, exited(128), "fatal: repository not found");
    run_once(&env).await;
    let r = blocked_reason(&ticket(&env, &id));
    assert!(r.contains("fatal: repository not found"), "{r}");
    assert!(!r.contains("personal-access-tokens"), "{r}");
}

#[tokio::test]
async fn setup_hint_survives_a_long_prepare_output() {
    let env = setup(1);
    register(&env, "foo", Context::Personal);
    let id = queued_project(&env, "foo", &[SETUP_TAG]);
    let long = format!("{}é-END", "x".repeat(5000));
    script_failed_prepare(&env.fake, exited(1), &long);
    run_once(&env).await;
    let r = blocked_reason(&ticket(&env, &id));
    let hint = setup_hint("https://example.com/foo.git");
    assert!(r.chars().count() <= 500, "{}", r.chars().count());
    assert!(r.ends_with(&format!("é-END\n{hint}")), "{r}");
}

/// A resumed run (a record from before playbooks) clones the project's `repo_url`, and its
/// failed `prepare` gets the hint for that repository.
#[tokio::test(start_paused = true)]
async fn resumed_setup_prepare_failure_gets_the_project_hint() {
    let env = setup(1);
    project_file(
        &env,
        "foo",
        &format!(
            "context = \"personal\"\nrepo_url = \"https://github.com/own/foo.git\"\n{CREATED}"
        ),
    );
    let id = queued_project(&env, "foo", &[SETUP_TAG]);
    env.store
        .set_status(&id, Status::Working, Some("runner: started"), "runner")
        .unwrap();
    // The saved plan's `prepare` carries the repository it was given.
    let plan = millhouse::playbook::build_plan(
        &millhouse::playbooks::Selection::default(),
        &ticket(&env, &id),
        "https://github.com/own/foo.git",
        "foo",
        &AttachmentNote::None,
        None,
        "20261124T100000".into(),
    );
    env.state
        .put(RunRecord {
            ticket: id.clone(),
            sandbox: sandbox_of(&id),
            stage: "prepare".into(),
            job: Some("j-prepare".into()),
            plan: Some(plan),
            asked: None,
            session: None,
        })
        .unwrap();
    env.fake.script("job_status", vec![exited(128)]);
    script_output(&env.fake, "fatal: repository not found");
    env.runner.resume().await;
    env.runner.wait_idle().await;
    let r = blocked_reason(&ticket(&env, &id));
    assert!(r.contains("fatal: repository not found"), "{r}");
    assert!(
        r.ends_with("not found\nif the agent token is limited to selected repositories, add own/foo at https://github.com/settings/personal-access-tokens"),
        "{r}"
    );
}

/// A hand-edited `repo_url` of another scheme (`file://`, `ext::`) is never cloned.
#[tokio::test]
async fn project_repo_url_of_another_scheme_blocks_the_run() {
    let env = setup(1);
    project_file(
        &env,
        "foo",
        &format!("context = \"personal\"\nrepo_url = \"file:///etc\"\n{CREATED}"),
    );
    let id = queued_project(&env, "foo", &[]);
    run_once(&env).await;
    let r = blocked_reason(&ticket(&env, &id));
    assert!(
        r.starts_with("project foo: repo_url must start with"),
        "{r}"
    );
    assert!(calls_of(&env.fake, "sandbox_apply").is_empty());
}

// ---- cleanup of done tickets ----

use millhouse::playbook::CLEANUP_SCRIPT;

fn sandbox_present(env: &Env) {
    env.fake
        .script("sandbox_list", vec![Ok(json!([{"name": "mh-p-app"}]))]);
}

fn cleanup_replies(env: &Env, reply: Result<Value, OshError>) {
    env.fake.script("sandbox_exec", vec![reply]);
}

fn cleanup_calls(env: &Env) -> Vec<Value> {
    calls_of(&env.fake, "sandbox_exec")
        .into_iter()
        .filter(|a| a["argv"][2] == CLEANUP_SCRIPT)
        .collect()
}

fn cleanup_ok() -> Result<Value, OshError> {
    Ok(json!({"exit_code": 0, "stdout": "", "stderr": ""}))
}

/// A ticket the runner worked on, moved to `done` by the owner.
async fn done_ticket(env: &Env) -> String {
    let id = queued(env, Priority::Normal, Context::Personal);
    script_run(&env.fake, done());
    run_once(env).await;
    assert_eq!(ticket(env, &id).status, Status::InReview);
    env.store
        .set_status(&id, Status::Done, None, "owner")
        .unwrap();
    id
}

fn cleaned_lines(t: &Ticket) -> Vec<String> {
    t.history
        .iter()
        .filter(|h| h.text.contains("runner: cleaned up"))
        .map(|h| h.text.clone())
        .collect()
}

#[tokio::test]
async fn done_ticket_is_cleaned_once() {
    let env = setup(1);
    let id = done_ticket(&env).await;
    sandbox_present(&env);
    cleanup_replies(&env, cleanup_ok());
    run_once(&env).await;
    run_once(&env).await;
    let calls = cleanup_calls(&env);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["name"], json!("mh-p-app"));
    // Positional arguments only: project, branch, ticket folder, ticket id.
    assert_eq!(
        calls[0]["argv"],
        json!([
            "sh",
            "-c",
            CLEANUP_SCRIPT,
            "sh",
            "app",
            format!("millhouse/{id}"),
            format!("/sandbox/tickets/{}", flat(&id)),
            flat(&id)
        ])
    );
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::Done);
    assert_eq!(cleaned_lines(&t), ["comment: runner: cleaned up"]);
}

#[tokio::test]
async fn done_ticket_is_cleaned_after_its_project_file_is_gone() {
    let env = setup(1);
    let id = done_ticket(&env).await;
    std::fs::remove_file(env.dir.path().join("projects/app.toml")).unwrap();
    sandbox_present(&env);
    cleanup_replies(&env, cleanup_ok());
    run_once(&env).await;
    let calls = cleanup_calls(&env);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["name"], json!("mh-p-app"));
    assert_eq!(
        cleaned_lines(&ticket(&env, &id)),
        ["comment: runner: cleaned up"]
    );
}

#[tokio::test]
async fn done_ticket_is_cleaned_in_the_sandbox_it_ran_in_after_a_context_change() {
    let env = setup(1);
    let id = done_ticket(&env).await;
    project_file(&env, "app", &format!("context = \"work\"\n{CREATED}"));
    // The run's sandbox (personal) still exists; the project's new one does not.
    sandbox_present(&env);
    cleanup_replies(&env, cleanup_ok());
    run_once(&env).await;
    let calls = cleanup_calls(&env);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["name"], json!("mh-p-app"));
    assert_eq!(
        cleaned_lines(&ticket(&env, &id)),
        ["comment: runner: cleaned up"]
    );
}

#[tokio::test]
async fn a_project_file_renamed_in_case_still_runs_the_ticket() {
    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Personal);
    let dir = env.dir.path().join("projects");
    std::fs::rename(dir.join("app.toml"), dir.join("App.toml")).unwrap();
    script_run(&env.fake, done());
    run_once(&env).await;
    assert_eq!(ticket(&env, &id).status, Status::InReview);
    let spec = &calls_of(&env.fake, "sandbox_apply")[0]["spec"];
    assert_eq!(spec["name"], json!("mh-p-app"));
}

#[tokio::test]
async fn done_again_after_reopen_cleans_again() {
    let env = setup(1);
    let id = done_ticket(&env).await;
    sandbox_present(&env);
    cleanup_replies(&env, cleanup_ok());
    run_once(&env).await;
    assert_eq!(cleanup_calls(&env).len(), 1);

    env.store
        .set_status(&id, Status::Backlog, None, "owner")
        .unwrap();
    env.store.queue(&id, "owner").unwrap();
    script_run(&env.fake, done());
    run_once(&env).await;
    assert_eq!(ticket(&env, &id).status, Status::InReview);
    env.store
        .set_status(&id, Status::Done, None, "owner")
        .unwrap();
    cleanup_replies(&env, cleanup_ok());
    run_once(&env).await;
    assert_eq!(cleanup_calls(&env).len(), 2);
    assert_eq!(cleaned_lines(&ticket(&env, &id)).len(), 2);
}

#[tokio::test]
async fn osh_down_leaves_it_for_the_next_tick() {
    let env = setup(1);
    let id = done_ticket(&env).await;
    env.fake.script(
        "sandbox_list",
        vec![Err(OshError::Unreachable("down".into()))],
    );
    run_once(&env).await;
    assert!(cleaned_lines(&ticket(&env, &id)).is_empty());
    assert!(cleanup_calls(&env).is_empty());

    // osh answers, but the exec fails: still no comment.
    sandbox_present(&env);
    cleanup_replies(&env, Err(OshError::Unreachable("down".into())));
    tokio::time::sleep(Duration::from_millis(400)).await;
    run_once(&env).await;
    assert_eq!(cleanup_calls(&env).len(), 1);
    assert!(cleaned_lines(&ticket(&env, &id)).is_empty());

    cleanup_replies(&env, cleanup_ok());
    run_once(&env).await;
    assert_eq!(cleaned_lines(&ticket(&env, &id)).len(), 1);
}

#[tokio::test]
async fn done_ticket_with_no_sandbox_is_noted_and_left() {
    let env = setup(1);
    let id = done_ticket(&env).await;
    let mine = share_of(&env, "mh-p-app").join(flat(&id));
    std::fs::create_dir_all(&mine).unwrap();
    env.fake
        .script("sandbox_list", vec![Ok(json!([{"name": "other"}]))]);
    run_once(&env).await;
    assert!(cleanup_calls(&env).is_empty());
    assert_eq!(
        cleaned_lines(&ticket(&env, &id)),
        ["comment: runner: cleaned up (sandbox gone)"]
    );
    assert!(!mine.exists());
}

#[tokio::test]
async fn done_ticket_the_runner_never_worked_on_is_left_alone() {
    let env = setup(1);
    let t = env
        .store
        .create(
            NewTicket {
                title: "By hand".into(),
                project: "app".into(),
                tags: vec![],
                description: "d".into(),
                priority: None,
            },
            "owner",
        )
        .unwrap();
    env.store
        .set_status(&t.id, Status::Done, None, "owner")
        .unwrap();
    sandbox_present(&env);
    run_once(&env).await;
    assert!(env.fake.calls().is_empty());
}

#[tokio::test]
async fn at_most_three_done_tickets_are_cleaned_per_tick() {
    let env = setup(1);
    let mut ids = vec![];
    for _ in 0..4 {
        ids.push(done_ticket(&env).await);
    }
    sandbox_present(&env);
    cleanup_replies(&env, cleanup_ok());
    run_once(&env).await;
    assert_eq!(cleanup_calls(&env).len(), 3);
    run_once(&env).await;
    assert_eq!(cleanup_calls(&env).len(), 4);
}

#[tokio::test]
async fn cleanup_removes_the_attachments_copy_and_follows_no_link() {
    let env = setup(1);
    let id = done_ticket(&env).await;
    let share = share_of(&env, "mh-p-app");
    let mine = share.join(flat(&id));
    std::fs::create_dir_all(&mine).unwrap();
    std::fs::write(mine.join("a.txt"), "x").unwrap();
    std::fs::create_dir_all(mine.join("pane")).unwrap();
    std::fs::write(mine.join("pane/p.png"), "x").unwrap();
    let other = share.join("T-9999");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(other.join("b.txt"), "y").unwrap();
    sandbox_present(&env);
    cleanup_replies(&env, cleanup_ok());
    run_once(&env).await;
    assert!(!mine.exists());
    assert!(other.join("b.txt").exists());

    // A link in the ticket's place is removed, not followed.
    let id2 = done_ticket(&env).await;
    let outside = env.dir.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("keep.txt"), "z").unwrap();
    std::os::unix::fs::symlink(&outside, share.join(flat(&id2))).unwrap();
    sandbox_present(&env);
    cleanup_replies(&env, cleanup_ok());
    run_once(&env).await;
    assert!(std::fs::symlink_metadata(share.join(flat(&id2))).is_err());
    assert!(outside.join("keep.txt").exists());
}

#[tokio::test]
async fn permanent_failure_is_noted_once_and_not_retried() {
    let env = setup(1);
    let id = done_ticket(&env).await;
    let mine = share_of(&env, "mh-p-app").join(flat(&id));
    std::fs::create_dir_all(&mine).unwrap();
    sandbox_present(&env);
    cleanup_replies(
        &env,
        Ok(json!({"exit_code": 2, "stdout": "", "stderr": "bad ticket folder\n"})),
    );
    run_once(&env).await;
    run_once(&env).await;
    assert_eq!(cleanup_calls(&env).len(), 1);
    assert_eq!(
        cleaned_lines(&ticket(&env, &id)),
        ["comment: runner: cleaned up; cleanup failed: bad ticket folder"]
    );
    assert_eq!(ticket(&env, &id).status, Status::Done);
    // Nothing was cleaned, so the attachments copy stays.
    assert!(mine.exists());
}

#[tokio::test]
async fn busy_lock_leaves_it_for_a_later_tick() {
    let env = setup(1);
    let id = done_ticket(&env).await;
    let mine = share_of(&env, "mh-p-app").join(flat(&id));
    std::fs::create_dir_all(&mine).unwrap();
    sandbox_present(&env);
    cleanup_replies(
        &env,
        Ok(
            json!({"exit_code": 4, "stdout": "", "stderr": "busy: timed out waiting for /sandbox/.millhouse/git.lock\n"}),
        ),
    );
    run_once(&env).await;
    assert_eq!(cleanup_calls(&env).len(), 1);
    assert!(cleaned_lines(&ticket(&env, &id)).is_empty());
    // Nothing was cleaned, so the attachments copy stays.
    assert!(mine.exists());

    sandbox_present(&env);
    cleanup_replies(&env, cleanup_ok());
    run_once(&env).await;
    assert_eq!(cleanup_calls(&env).len(), 2);
    assert_eq!(
        cleaned_lines(&ticket(&env, &id)),
        ["comment: runner: cleaned up"]
    );
    assert!(!mine.exists());
}

/// A `done` ticket the runner never worked on (no `started` entry): nothing to clean.
/// `id` is the full name.
fn write_done_never_run(env: &Env, id: &str) {
    let text = String::from(
        "+++\ntitle = \"x\"\nstatus = \"done\"\n\n[[history]]\nat = \"2026-01-01T00:00:01Z\"\nactor = \"owner\"\ntext = \"set status in_review → done\"\n+++\nd\n",
    );
    let (project, file) = id.split_once('/').unwrap();
    let folder = env.dir.path().join("tickets").join(project);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join(format!("{file}.md")), text).unwrap();
}

/// A ticket written by hand in its project's folder is cleaned in that project's sandbox.
#[tokio::test]
async fn cleanup_of_a_hand_written_ticket_uses_its_folder_project() {
    let env = setup(1);
    register(&env, "app", Context::Personal);
    let id = "app/T-9100";
    let text = String::from(
        "+++\ntitle = \"x\"\nstatus = \"done\"\ncontext = \"personal\"\n\n[[history]]\nat = \"2026-01-01T00:00:00Z\"\nactor = \"runner\"\ntext = \"set status queued → working: runner: started\"\n\n[[history]]\nat = \"2026-01-01T00:00:01Z\"\nactor = \"owner\"\ntext = \"set status in_review → done\"\n+++\nd\n",
    );
    std::fs::create_dir_all(env.dir.path().join("tickets/app")).unwrap();
    std::fs::write(env.dir.path().join("tickets/app/T-9100.md"), text).unwrap();
    let mine = share_of(&env, "mh-p-app").join(flat(id));
    std::fs::create_dir_all(&mine).unwrap();
    sandbox_present(&env);
    cleanup_replies(&env, cleanup_ok());
    run_once(&env).await;
    let calls = cleanup_calls(&env);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["name"], json!("mh-p-app"));
    assert_eq!(calls[0]["argv"][4], json!("app"));
    assert_eq!(
        cleaned_lines(&ticket(&env, id)),
        ["comment: runner: cleaned up"]
    );
    assert!(!mine.exists());
}

#[tokio::test]
async fn ineligible_done_tickets_do_not_use_up_the_cleanup_slots() {
    let env = setup(1);
    for n in 1..=4 {
        write_done_never_run(&env, &format!("app/T-90{n:02}"));
    }
    let id = done_ticket(&env).await;
    sandbox_present(&env);
    cleanup_replies(&env, cleanup_ok());
    run_once(&env).await;
    assert_eq!(cleanup_calls(&env).len(), 1);
    assert_eq!(cleaned_lines(&ticket(&env, &id)).len(), 1);
    for n in 1..=4 {
        assert!(cleaned_lines(&ticket(&env, &format!("app/T-90{n:02}"))).is_empty());
    }
}

#[tokio::test]
async fn a_done_ticket_still_running_is_cleaned_only_after_its_run_ends() {
    // A long poll, so the run is still in the running set while the second tick looks.
    let env = setup_full(
        1,
        PERSONAL,
        false,
        RunnerStatus::default(),
        Duration::from_millis(600),
        |f, _| f,
    );
    let id = queued(&env, Priority::Normal, Context::Personal);
    script_run(&env.fake, done());
    env.fake.script("job_status", vec![running()]);
    env.fake.script(
        "job_cancel",
        vec![Ok(json!({"job": "j-prepare", "state": "cancelled"}))],
    );
    env.fake
        .script("sandbox_list", vec![Ok(json!([{"name": "mh-p-app"}]))]);
    env.runner.tick().await;
    eventually(|| !calls_of(&env.fake, "job_status").is_empty()).await;
    // The owner moves the working ticket straight to done.
    env.store
        .set_status(&id, Status::Done, None, "owner")
        .unwrap();
    env.runner.tick().await;
    assert!(cleanup_calls(&env).is_empty());
    assert!(cleaned_lines(&ticket(&env, &id)).is_empty());

    env.runner.wait_idle().await;
    cleanup_replies(&env, cleanup_ok());
    env.runner.tick().await;
    assert_eq!(cleanup_calls(&env).len(), 1);
    assert_eq!(cleaned_lines(&ticket(&env, &id)).len(), 1);
}

// ---- Type to the agent ----

/// A `working` ticket whose record follows job `j-agent` as today's agent step, the
/// argv of that step changed by `edit`.
fn working_at_agent<T: OshTransport>(
    env: &Env<T>,
    edit: impl FnOnce(&mut millhouse::playbook::SavedPlan),
) -> String {
    let id = working_with_record(env, None, None);
    let mut plan = millhouse::playbook::build_plan(
        &millhouse::playbooks::Selection::default(),
        &ticket(env, &id),
        "https://example.com/app.git",
        "app",
        &AttachmentNote::None,
        None,
        "20261124T100000".into(),
    );
    plan.index = 1;
    assert_eq!(plan.steps[1].name, "agent");
    edit(&mut plan);
    env.state
        .put(RunRecord {
            ticket: id.clone(),
            sandbox: sandbox_of(&id),
            stage: "agent".into(),
            job: Some("j-agent".into()),
            plan: Some(plan),
            asked: None,
            session: None,
        })
        .unwrap();
    id
}

/// `run` to its end, failing (not hanging) if it is not done in 60 s of test time.
async fn bounded(run: impl std::future::Future<Output = ()>) {
    tokio::time::timeout(Duration::from_secs(60), run)
        .await
        .expect("the run did not end");
}

fn has_note(t: &Ticket, text: &str) -> bool {
    t.history.iter().any(|h| h.text == text)
}

// ---- Typing to the running agent ----

use millhouse::runner::{MessageError, Sent};
use millhouse::runner_state::Message;
use std::sync::atomic::AtomicBool;

/// The owner's message `text`, in the default mode, for the main agent.
fn say(text: &str) -> Message {
    Message {
        text: text.into(),
        mode: Mode::FollowUp,
        agent: None,
        images: vec![],
    }
}

/// The owner's message `text`, only to be typed into the session (mode `quick`).
fn quick(text: &str) -> Message {
    Message {
        mode: Mode::Quick,
        ..say(text)
    }
}

/// The texts of ticket `id`'s queued messages.
fn queue_texts<T: OshTransport>(env: &Env<T>, id: &str) -> Vec<String> {
    env.state
        .ticket(id)
        .queue
        .into_iter()
        .map(|q| q.text)
        .collect()
}

/// Whether `t` has the owner comment `text`.
fn has_owner_note(t: &Ticket, text: &str) -> bool {
    t.history
        .iter()
        .any(|h| h.actor == "owner" && h.text == format!("comment: {text}"))
}

#[tokio::test]
async fn a_message_while_needs_you_points_to_the_answer_box() {
    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Personal);
    env.store
        .set_status(&id, Status::Working, None, "runner")
        .unwrap();
    let q = millhouse::ticket::Question {
        text: "Which database?".into(),
        choices: vec![],
        step: "agent".into(),
        asked_at: time::OffsetDateTime::now_utc(),
    };
    env.store.ask_if(&id, Status::Working, q, "runner").unwrap();
    env.state
        .update_ticket(&id, |s| s.session = Some(kept_s1()))
        .unwrap();
    assert_eq!(
        env.runner.message(&id, say("hi")).await,
        Err(MessageError::NeedsYou)
    );
    assert!(env.state.ticket(&id).queue.is_empty());
}

#[tokio::test]
async fn a_message_is_checked_before_it_is_routed() {
    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Personal);
    // The limit counts characters, not bytes.
    assert_eq!(
        env.runner.message(&id, say(&"é".repeat(4000))).await,
        Ok(Sent::Held)
    );
    assert_eq!(
        env.runner.message(&id, say("  \n\t")).await,
        Err(MessageError::Empty)
    );
    assert_eq!(
        env.runner.message(&id, say("")).await,
        Err(MessageError::Empty)
    );
    // Nothing would be left of it in the replay.
    assert_eq!(
        env.runner.message(&id, say(" \u{1b}\u{0}\n\u{7}")).await,
        Err(MessageError::Empty)
    );
    // Typed into the session, a leading `/` is one of claude's commands, as the owner's.
    for text in ["/btw how much is 5x2", "use a/b and then /tmp"] {
        assert_eq!(
            env.runner.message(&id, say(text)).await,
            Ok(Sent::Held),
            "{text}"
        );
    }
    assert_eq!(
        env.runner.message(&id, say(&"a".repeat(4001))).await,
        Err(MessageError::TooLong)
    );
    assert!(matches!(
        env.runner.message("T-9999", say("hi")).await,
        Err(MessageError::Store(_))
    ));
    // the 4000-character one and the two with `/`; nothing refused was kept
    assert_eq!(env.state.ticket(&id).queue.len(), 3);
}

/// A ticket after an earlier run, now `from`, with the kept session `S1`.
fn after_a_run<T: OshTransport>(env: &Env<T>, from: Status) -> String {
    let id = queued(env, Priority::Normal, Context::Personal);
    env.store.set_status(&id, from, None, "runner").unwrap();
    env.state
        .update_ticket(&id, |s| s.session = Some(kept_s1()))
        .unwrap();
    id
}

#[tokio::test(start_paused = true)]
async fn a_message_to_an_in_review_ticket_starts_a_follow_up() {
    for from in [Status::InReview, Status::Blocked, Status::Backlog] {
        let env = setup(1);
        let id = after_a_run(&env, from);
        assert_eq!(
            env.runner.message(&id, say("fix the typo")).await,
            Ok(Sent::Started),
            "{from:?}"
        );
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::Queued, "{from:?}: {:#?}", t.history);
        let last = t.history.last().unwrap();
        assert_eq!(last.actor, "runner");
        assert!(last.text.contains("→ queued"), "{:#?}", t.history);
        assert!(last.text.ends_with(FOLLOW_UP_NOTE), "{:#?}", t.history);
        let s = env.state.ticket(&id);
        assert_eq!(s.start, Some(Mode::FollowUp));
        assert_eq!(queue_texts(&env, &id), vec!["fix the typo"]);
        assert_eq!(env.status.chat_of(&id).unwrap().start, Some(Mode::FollowUp));
        // Its run resumes the kept session with the message.
        script_run(&env.fake, done());
        bounded(run_once(&env)).await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{from:?}: {:#?}", t.history);
        assert!(resumed_s1(&env.fake, &id), "{from:?}");
        assert!(given_prompts(&env.fake, &id)[0].contains("fix the typo"));
        assert!(env.state.ticket(&id).queue.is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn a_follow_up_updates_the_known_pull_request_in_its_last_step() {
    let env = setup(1);
    let id = after_a_run(&env, Status::InReview);
    env.store.set_pr_url(&id, PR, "runner").unwrap();
    assert_eq!(
        env.runner.message(&id, say("fix the typo")).await,
        Ok(Sent::Started)
    );
    script_run(&env.fake, done());
    bounded(run_once(&env)).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert_eq!(t.pr_url.as_deref(), Some(PR));
    let given = given_prompts(&env.fake, &id);
    assert_eq!(given.len(), 2, "{given:?}");
    // The follow-up step itself is not asked for the pull request.
    assert!(given[0].contains("fix the typo"));
    assert!(!given[0].contains("pr_url"), "{}", given[0]);
    // The last one names it, to be updated, not opened again.
    assert!(given[1].contains("(pull request)"), "{}", given[1]);
    assert!(
        given[1].contains(&format!(
            "The branch's pull request is {PR}: update it if needed, do not open another, and give it as pr_url."
        )),
        "{}",
        given[1]
    );
}

#[tokio::test]
async fn a_message_to_a_ticket_no_agent_worked_on_is_refused() {
    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Personal);
    for status in [Status::Backlog, Status::Blocked, Status::InReview] {
        env.store.set_status(&id, status, None, "owner").unwrap();
        for m in [say("hi"), quick("hi")] {
            let e = env.runner.message(&id, m).await.unwrap_err();
            assert_eq!(e, MessageError::NoSession, "{status:?}");
            assert_eq!(
                e.to_string(),
                "no agent has worked on this ticket yet; queue it"
            );
        }
    }
    assert_eq!(env.state.ticket(&id), TicketState::default());
    assert_eq!(ticket(&env, &id).status, Status::InReview);
}

// ---- Images with a message ----

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n-the-image-bytes-0123456789";

/// `m` with one PNG image named `shot.png`.
fn with_image(m: Message) -> Message {
    Message {
        images: vec![millhouse::images::NewImage {
            name: "shot.png".into(),
            media_type: "image/png",
            data: PNG.to_vec(),
        }],
        ..m
    }
}

fn png_b64() -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(PNG)
}

/// The files kept for ticket `id`'s message images.
fn kept_images<T: OshTransport>(env: &Env<T>, id: &str) -> Vec<String> {
    let dir = env.dir.path().join("shares/.message-images").join(flat(id));
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .map(|d| {
            d.map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

/// Where image `file` of ticket `id` is in its sandbox's share folder.
fn shared_image<T: OshTransport>(env: &Env<T>, id: &str, file: &str) -> std::path::PathBuf {
    env.dir
        .path()
        .join("shares")
        .join(sandbox_of(id))
        .join("attachments")
        .join(flat(id))
        .join("messages")
        .join(file)
}

/// No argv sent to osh carries the image data.
fn no_image_data(fake: &FakeTransport) {
    let b64 = png_b64();
    for a in calls_of(fake, "sandbox_exec") {
        assert!(!a.to_string().contains(&b64), "{a}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_queued_message_keeps_its_image_for_its_follow_up() {
    let env = setup(1);
    let id = after_a_run(&env, Status::InReview);
    assert_eq!(
        env.runner
            .message(&id, with_image(say("fix the typo")))
            .await,
        Ok(Sent::Started)
    );
    let q = env.state.ticket(&id).queue;
    assert_eq!(q.len(), 1);
    assert_eq!(q[0].images.len(), 1);
    assert_eq!(q[0].images[0].name, "shot.png");
    assert_eq!(q[0].images[0].bytes, PNG.len() as u64);
    let kept = kept_images(&env, &id);
    assert_eq!(kept, vec![q[0].images[0].file.clone()]);
    // Clients see the image's name and size, never its data.
    let chat = serde_json::to_string(&env.status.chat_of(&id).unwrap()).unwrap();
    assert!(
        chat.contains("shot.png") && !chat.contains(&png_b64()),
        "{chat}"
    );
    script_run(&env.fake, done());
    bounded(run_once(&env)).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert!(resumed_s1(&env.fake, &id));
    // The follow-up's prompt names the image by its sandbox path, never its data.
    let path = format!("/sandbox/attachments/{}/messages/{}", flat(&id), kept[0]);
    let p = &given_prompts(&env.fake, &id)[0];
    assert!(p.ends_with(&format!("The owner's images: {path}")), "{p}");
    assert!(!p.contains(&png_b64()));
    no_image_data(&env.fake);
    assert!(env.state.ticket(&id).queue.is_empty());
    assert!(kept_images(&env, &id).is_empty());
}

fn pane_png() -> millhouse::images::NewImage {
    millhouse::images::NewImage {
        name: "image 1".into(),
        media_type: "image/png",
        data: PNG.to_vec(),
    }
}

/// Where a sandbox path `/sandbox/attachments/...` is in `sandbox`'s share folder.
fn share_path<T: OshTransport>(env: &Env<T>, sandbox: &str, path: &str) -> std::path::PathBuf {
    share_of(env, sandbox).join(path.strip_prefix("/sandbox/attachments/").unwrap())
}

#[tokio::test(start_paused = true)]
async fn pane_image_is_written_to_the_share_and_survives_a_run_start() {
    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Personal);
    let path = env.runner.pane_image(&id, pane_png()).await.unwrap();
    assert!(
        path.starts_with(&format!("/sandbox/attachments/{}/pane/", flat(&id)))
            && path.ends_with(".png"),
        "{path}"
    );
    let file = share_path(&env, "mh-p-app", &path);
    assert_eq!(std::fs::read(&file).unwrap(), PNG);
    // A run starting empties the ticket's share folder, but not the pasted images.
    script_run(&env.fake, done());
    run_once(&env).await;
    assert_eq!(std::fs::read(&file).unwrap(), PNG);
}

#[tokio::test(start_paused = true)]
async fn pane_image_goes_to_the_project_context_share() {
    let env = setup_with(1, &format!("{PERSONAL}{WORK}"));
    let id = queued(&env, Priority::Normal, Context::Work);
    let path = env.runner.pane_image(&id, pane_png()).await.unwrap();
    assert!(share_path(&env, "mh-w-app", &path).is_file());
    assert!(!share_of(&env, "mh-p-app").join(flat(&id)).exists());
}

#[tokio::test(start_paused = true)]
async fn pane_image_refuses_a_done_ticket_and_the_no_attachments_tag() {
    use millhouse::runner::MessageError;
    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Personal);
    env.store
        .set_status(&id, Status::Done, None, "runner")
        .unwrap();
    assert_eq!(
        env.runner.pane_image(&id, pane_png()).await,
        Err(MessageError::Done)
    );
    let id = queued_with(&env, &["no-attachments"], false);
    assert!(matches!(
        env.runner.pane_image(&id, pane_png()).await,
        Err(MessageError::Unsent(_))
    ));
    assert!(!share_of(&env, "mh-p-app").join(flat(&id)).exists());
}

/// A runner on `env`'s files, as a restart makes it.
fn restarted_runner(env: &Env) -> Runner<Arc<FakeTransport>> {
    let state = RunnerState::open(env.dir.path().join("runner-state.json")).unwrap();
    Runner::new_with(
        env.store.clone(),
        OshClient::new(env.fake.clone()),
        env.cfg.clone(),
        state,
        POLL,
        RunnerExtras {
            status: env.status.clone(),
            transcripts: Some(Transcripts::new(&env.dir.path().join(TRANSCRIPTS_HOME))),
            projects_dir: Some(env.dir.path().join("projects")),
            shares_dir: Some(env.dir.path().join("shares")),
            ..Default::default()
        },
    )
}

#[tokio::test(start_paused = true)]
async fn a_queued_image_message_survives_a_restart_and_strays_go() {
    let env = setup(1);
    let id = after_a_run(&env, Status::InReview);
    assert_eq!(
        env.runner
            .message(&id, with_image(say("fix the typo")))
            .await,
        Ok(Sent::Started)
    );
    let kept = kept_images(&env, &id);
    // A file a crash left behind: no queued message holds it.
    let dir = env
        .dir
        .path()
        .join("shares/.message-images")
        .join(flat(&id));
    std::fs::write(dir.join("1-1.png"), PNG).unwrap();
    let runner = restarted_runner(&env);
    runner.resume().await;
    assert_eq!(kept_images(&env, &id), kept);
    script_run(&env.fake, done());
    runner.tick().await;
    bounded(runner.wait_idle()).await;
    assert_eq!(ticket(&env, &id).status, Status::InReview);
    let p = &given_prompts(&env.fake, &id)[0];
    assert!(p.contains(&format!(
        "/sandbox/attachments/{}/messages/{}",
        flat(&id),
        kept[0]
    )));
    assert!(kept_images(&env, &id).is_empty());
    // The share copy stays until the ticket is done.
    assert!(shared_image(&env, &id, &kept[0]).exists());
}

#[tokio::test(start_paused = true)]
async fn a_message_whose_kept_image_is_gone_goes_without_it_and_says_so() {
    let env = setup(1);
    let id = after_a_run(&env, Status::InReview);
    assert_eq!(
        env.runner
            .message(&id, with_image(say("fix the typo")))
            .await,
        Ok(Sent::Started)
    );
    for f in kept_images(&env, &id) {
        std::fs::remove_file(
            env.dir
                .path()
                .join("shares/.message-images")
                .join(flat(&id))
                .join(f),
        )
        .unwrap();
    }
    script_run(&env.fake, done());
    bounded(run_once(&env)).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert!(!given_prompts(&env.fake, &id)[0].contains("images"));
    assert!(
        has_note(
            &t,
            "comment: runner: the image shot.png of a message to the agent was no longer kept; the message went without it"
        ),
        "{:#?}",
        t.history
    );
}

#[tokio::test]
async fn a_message_with_images_that_is_refused_keeps_none() {
    let env = setup(1);
    let done = after_a_run(&env, Status::Done);
    assert_eq!(
        env.runner.message(&done, with_image(say("hi"))).await,
        Err(MessageError::Done)
    );
    assert!(kept_images(&env, &done).is_empty());
    let id = after_a_run(&env, Status::InReview);
    // To a sub-agent: refused, they are reached through the session.
    let mut m = with_image(say("hi"));
    m.agent = Some("a1".into());
    assert_eq!(
        env.runner.message(&id, m).await,
        Err(MessageError::BadAgent)
    );
    // Not an image by its bytes.
    let mut m = with_image(say("hi"));
    m.images[0].data = b"%PDF-1.7".to_vec();
    assert!(matches!(
        env.runner.message(&id, m).await,
        Err(MessageError::Image(_))
    ));
    // An image alone is a message; blank text alone is not.
    assert_eq!(
        env.runner.message(&id, say("  ")).await,
        Err(MessageError::Empty)
    );
    assert!(kept_images(&env, &id).is_empty());
    assert!(env.state.ticket(&id).queue.is_empty());
    assert_eq!(
        env.runner.message(&id, with_image(say(" "))).await,
        Ok(Sent::Started)
    );
    let q = env.state.ticket(&id).queue;
    assert_eq!((q[0].text.as_str(), q[0].images.len()), ("", 1));
}

#[tokio::test]
async fn a_message_to_a_done_ticket_is_refused() {
    let env = setup(1);
    let id = after_a_run(&env, Status::Done);
    let e = env.runner.message(&id, say("hi")).await.unwrap_err();
    assert_eq!(e, MessageError::Done);
    assert_eq!(e.to_string(), "the ticket is done; its worktree is gone");
    assert!(env.state.ticket(&id).queue.is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_second_message_joins_the_pending_follow_up() {
    let env = setup(1);
    let id = after_a_run(&env, Status::InReview);
    assert_eq!(
        env.runner.message(&id, say("fix the typo")).await,
        Ok(Sent::Started)
    );
    assert_eq!(
        env.runner.message(&id, say("and the docs")).await,
        Ok(Sent::Held)
    );
    assert_eq!(queue_texts(&env, &id), vec!["fix the typo", "and the docs"]);
    let t = ticket(&env, &id);
    let notes = t
        .history
        .iter()
        .filter(|h| h.text.ends_with(FOLLOW_UP_NOTE))
        .count();
    assert_eq!(notes, 1, "{:#?}", t.history);
    // The follow-up takes the first; the second is left for the next follow-up.
    script_run(&env.fake, done());
    bounded(run_once(&env)).await;
    // The follow-up and the pull request step, which types no held message.
    let p = given_prompts(&env.fake, &id);
    assert_eq!(p.len(), 2);
    assert!(p[0].contains("fix the typo") && !p[0].contains("and the docs"));
    assert!(!p[1].contains("and the docs"));
    assert!(resumed_s1(&env.fake, &id));
    assert_eq!(queue_texts(&env, &id), vec!["and the docs"]);
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::Queued, "{:#?}", t.history);
    assert_eq!(env.state.ticket(&id).start, Some(Mode::FollowUp));
}

/// An `in_review` ticket with a kept session whose follow-up start finds it moved by
/// `owner` (once) right before the move to `queued`; returns the id and the reply.
async fn follow_up_moved(
    env: &Env,
    owner: impl Fn(&Store, &str) + Send + Sync + 'static,
) -> (String, Result<Sent, MessageError>) {
    let id = after_a_run(env, Status::InReview);
    let (store, once) = (env.store.clone(), AtomicBool::new(false));
    env.runner.set_before_follow_up_move(move |id| {
        if !once.swap(true, Ordering::SeqCst) {
            owner(&store, id);
        }
    });
    let r = env.runner.message(&id, say("fix the typo")).await;
    (id, r)
}

fn follow_up_notes(t: &Ticket) -> usize {
    t.history
        .iter()
        .filter(|h| h.text.ends_with(FOLLOW_UP_NOTE))
        .count()
}

#[tokio::test]
async fn a_follow_up_start_on_a_ticket_queued_meanwhile_leaves_the_message_to_its_run() {
    let env = setup(1);
    let (id, r) = follow_up_moved(&env, |s, id| {
        s.set_status(id, Status::Queued, None, "owner").unwrap();
    })
    .await;
    assert_eq!(r, Ok(Sent::Queued));
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::Queued);
    assert_eq!(follow_up_notes(&t), 0, "{:#?}", t.history);
    assert_eq!(env.state.ticket(&id).start, None);
    assert_eq!(queue_texts(&env, &id), vec!["fix the typo"]);
}

#[tokio::test]
async fn a_follow_up_start_on_a_ticket_blocked_meanwhile_starts_from_there() {
    let env = setup(1);
    let (id, r) = follow_up_moved(&env, |s, id| {
        s.set_status(id, Status::Blocked, Some("owner says"), "owner")
            .unwrap();
    })
    .await;
    assert_eq!(r, Ok(Sent::Started));
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::Queued, "{:#?}", t.history);
    let last = t.history.last().unwrap();
    assert!(last.text.contains("blocked → queued"), "{:#?}", t.history);
    assert_eq!(follow_up_notes(&t), 1, "{:#?}", t.history);
    assert_eq!(env.state.ticket(&id).start, Some(Mode::FollowUp));
    assert_eq!(queue_texts(&env, &id), vec!["fix the typo"]);
}

#[tokio::test]
async fn a_follow_up_start_on_a_ticket_done_meanwhile_is_refused() {
    let env = setup(1);
    let (id, r) = follow_up_moved(&env, |s, id| {
        s.set_status(id, Status::Done, None, "owner").unwrap();
    })
    .await;
    assert_eq!(r, Err(MessageError::Done));
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::Done);
    assert_eq!(follow_up_notes(&t), 0, "{:#?}", t.history);
    let s = env.state.ticket(&id);
    assert_eq!(s.start, None);
    assert!(s.queue.is_empty(), "{:?}", s.queue);
}

#[tokio::test]
async fn a_follow_up_start_on_a_ticket_asking_meanwhile_points_to_the_answer_box() {
    let env = setup(1);
    let (id, r) = follow_up_moved(&env, |s, id| {
        s.set_status(id, Status::Working, None, "runner").unwrap();
        let q = millhouse::ticket::Question {
            text: "Which database?".into(),
            choices: vec![],
            step: "agent".into(),
            asked_at: time::OffsetDateTime::now_utc(),
        };
        s.ask_if(id, Status::Working, q, "runner").unwrap();
    })
    .await;
    assert_eq!(r, Err(MessageError::NeedsYou));
    assert_eq!(ticket(&env, &id).status, Status::NeedsYou);
    let s = env.state.ticket(&id);
    assert_eq!(s.start, None);
    assert!(s.queue.is_empty(), "{:?}", s.queue);
}

#[tokio::test]
async fn a_follow_up_start_whose_move_cannot_be_written_takes_the_message_back() {
    use std::os::unix::fs::PermissionsExt;
    let env = setup(1);
    let tickets = env.dir.path().join("tickets/app");
    let shut = tickets.clone();
    let (id, r) = follow_up_moved(&env, move |_, _| {
        std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o500)).unwrap();
    })
    .await;
    std::fs::set_permissions(&tickets, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(matches!(r, Err(MessageError::Store(_))), "{r:?}");
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview);
    let s = env.state.ticket(&id);
    assert_eq!(s.start, None);
    assert!(s.queue.is_empty(), "{:?}", s.queue);
}

/// An `in_review` ticket with a pending follow-up for "fix the typo", which the owner
/// then moved to `to` before any run claimed it.
async fn follow_up_moved_away(env: &Env, to: Status) -> String {
    let id = after_a_run(env, Status::InReview);
    assert_eq!(
        env.runner.message(&id, say("fix the typo")).await,
        Ok(Sent::Started)
    );
    env.store.set_status(&id, to, None, "owner").unwrap();
    id
}

#[tokio::test(start_paused = true)]
async fn a_follow_up_start_left_by_a_move_away_does_not_hold_later_messages() {
    for to in [Status::Backlog, Status::InReview, Status::Blocked] {
        // A follow-up run takes both messages, in order.
        let env = setup(1);
        let id = follow_up_moved_away(&env, to).await;
        assert_eq!(
            env.runner.message(&id, say("and the docs")).await,
            Ok(Sent::Started),
            "{to:?}"
        );
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::Queued, "{to:?}: {:#?}", t.history);
        assert_eq!(env.state.ticket(&id).start, Some(Mode::FollowUp));
        assert_eq!(queue_texts(&env, &id), vec!["fix the typo", "and the docs"]);
        script_run(&env.fake, done());
        bounded(run_once(&env)).await;
        assert!(resumed_s1(&env.fake, &id), "{to:?}");
        assert!(given_prompts(&env.fake, &id)[0].contains("fix the typo"));
        assert_eq!(queue_texts(&env, &id), vec!["and the docs"]);

        // Typed into the session (no run) after the held one, as one paste.
        let env = setup(1);
        let id = follow_up_moved_away(&env, to).await;
        assert_eq!(
            env.runner.message(&id, quick("and the docs")).await,
            Ok(Sent::Sent),
            "{to:?}"
        );
        assert_eq!(
            env.fake.sim().typed(&id),
            ["fix the typo\n\nand the docs"],
            "{to:?}"
        );
        let s = env.state.ticket(&id);
        assert_eq!(s.start, None, "{to:?}");
        assert!(s.queue.is_empty(), "{to:?}");
        assert_eq!(ticket(&env, &id).status, to);
    }
}

#[tokio::test(start_paused = true)]
async fn a_tick_clears_a_follow_up_start_left_by_a_move_away() {
    let env = setup(1);
    let id = follow_up_moved_away(&env, Status::Backlog).await;
    env.runner.tick().await;
    let s = env.state.ticket(&id);
    assert_eq!(s.start, None);
    assert_eq!(queue_texts(&env, &id), vec!["fix the typo"]);
    assert_eq!(env.status.chat_of(&id).unwrap().start, None);
}

// ---- Kept session and queue ----

/// A run to `in_review`; the ticket keeps the session its agent step started.
async fn run_with_session(env: &Env) -> (String, KeptSession) {
    let id = queued(env, Priority::Normal, Context::Personal);
    script_run(&env.fake, done());
    bounded(run_once(env)).await;
    assert_eq!(ticket(env, &id).status, Status::InReview);
    let uuid = env.fake.sim().starts(&id)[0][3].clone();
    let kept = KeptSession {
        transcript: Some(format!(
            "/sandbox/.claude/projects/-sandbox-tickets-{}-repo/{uuid}.jsonl",
            flat(&id)
        )),
        id: uuid,
        step: "agent".into(),
        cost_usd: 0.0,
        started: true,
    };
    (id, kept)
}

fn kept_s9() -> KeptSession {
    KeptSession {
        id: "s-9".into(),
        step: "agent".into(),
        cost_usd: 0.5,
        transcript: None,
        started: true,
    }
}

#[tokio::test(start_paused = true)]
async fn a_run_keeps_the_agent_steps_session() {
    let env = setup(1);
    let (id, kept) = run_with_session(&env).await;
    assert_eq!(env.state.ticket(&id).session, Some(kept));
    assert_eq!(env.state.get(&id), None);
    assert!(
        env.status
            .chats()
            .iter()
            .any(|(t, c)| *t == id && c.session)
    );
}

#[tokio::test(start_paused = true)]
async fn the_kept_session_survives_a_restart() {
    let env = setup(1);
    let (id, kept) = run_with_session(&env).await;
    let reopened = RunnerState::open(env.dir.path().join("runner-state.json")).unwrap();
    assert_eq!(reopened.ticket(&id).session, Some(kept.clone()));
    let status = RunnerStatus::default();
    let runner = Runner::new_with(
        env.store.clone(),
        OshClient::new(env.fake.clone()),
        env.cfg.clone(),
        reopened.clone(),
        POLL,
        RunnerExtras {
            status: status.clone(),
            projects_dir: Some(env.dir.path().join("projects")),
            ..Default::default()
        },
    );
    runner.resume().await;
    assert_eq!(reopened.ticket(&id).session, Some(kept));
    let chats = status.chats();
    assert_eq!(chats.len(), 1, "{chats:?}");
    assert!(chats[0].0 == id && chats[0].1.session);
}

#[tokio::test]
async fn a_done_ticket_loses_its_session_when_cleaned() {
    let env = setup(1);
    let id = done_ticket(&env).await;
    env.state
        .update_ticket(&id, |t| t.session = Some(kept_s9()))
        .unwrap();
    sandbox_present(&env);
    cleanup_replies(&env, cleanup_ok());
    run_once(&env).await;
    assert_eq!(cleanup_calls(&env).len(), 1);
    assert_eq!(env.state.ticket(&id), TicketState::default());
    assert!(env.status.chats().is_empty());
}

// ---- The message queue ----

use millhouse::runner_state::{Mode, Queued};
use millhouse::session_events::{Report, Verdict};

fn q(text: &str) -> Queued {
    Queued {
        text: text.into(),
        target: None,
        queued_at: time::OffsetDateTime::UNIX_EPOCH,
        images: vec![],
    }
}

/// A ticket whose run has no Claude step left, with a queued message and a kept session.
/// With a `report` that carries a pull request, the run is past its last step (the pull
/// request step passed with it); without one, it is at `check-result`, which blocks.
async fn queue_left_at_the_end(env: &Env, report: Option<Report>) -> String {
    let id = working_at_agent(env, |plan| {
        // No retry: no pass blocks.
        plan.attempts = 0;
        plan.index = plan
            .steps
            .iter()
            .position(|s| s.name == "check-result")
            .unwrap();
        if let Some(Report::Done {
            pr_url: Some(url), ..
        }) = &report
        {
            plan.pr_url = Some(url.clone());
            plan.index = plan.steps.len();
        }
        plan.report = report;
    });
    let mut rec = env.state.get(&id).unwrap();
    (rec.stage, rec.job) = ("check-result".into(), None);
    env.state.put(rec).unwrap();
    env.state
        .update_ticket(&id, |s| {
            s.queue.push(q("also run lint"));
            s.session = Some(kept_s9());
        })
        .unwrap();
    env.runner.resume().await;
    bounded(env.runner.wait_idle()).await;
    id
}

/// The agent's report of step 2 with pull request `PR`.
fn reported_pr() -> Report {
    Report::Done {
        step: "2".into(),
        result: Verdict::Pass,
        summary: "ok".into(),
        pr_url: Some(PR.into()),
    }
}

const FOLLOW_UP_NOTE: &str = "runner: follow-up run for the owner's message";

#[tokio::test(start_paused = true)]
async fn a_queue_left_at_the_end_starts_a_follow_up() {
    let env = setup(1);
    let id = queue_left_at_the_end(&env, Some(reported_pr())).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::Queued, "{:#?}", t.history);
    let last = t.history.last().unwrap();
    assert_eq!(last.actor, "runner");
    assert!(last.text.contains("→ queued"), "{:#?}", t.history);
    assert!(last.text.ends_with(FOLLOW_UP_NOTE), "{:#?}", t.history);
    assert_eq!(t.pr_url.as_deref(), Some("https://github.com/o/app/pull/7"));
    let s = env.state.ticket(&id);
    assert_eq!(s.start, Some(Mode::FollowUp));
    assert_eq!(s.queue, vec![q("also run lint")]);
    assert_eq!(s.session, Some(kept_s9()));
    let chat = env.status.chat_of(&id).unwrap();
    assert_eq!(chat.start, Some(Mode::FollowUp));
    assert_eq!(chat.session_id, Some(kept_s9().id));
}

#[tokio::test(start_paused = true)]
async fn a_queue_left_when_the_run_blocks_waits() {
    let env = setup(1);
    let id = queue_left_at_the_end(&env, None).await;
    let t = ticket(&env, &id);
    let why = blocked_reason(&t);
    assert_eq!(why, "the agent did not report a pass");
    assert!(!t.history.iter().any(|h| h.text.contains(FOLLOW_UP_NOTE)));
    let s = env.state.ticket(&id);
    assert_eq!(s.start, None);
    assert_eq!(s.queue, vec![q("also run lint")]);
}

#[tokio::test]
async fn queued_messages_left_when_the_ticket_is_done_become_comments() {
    let env = setup(1);
    let id = done_ticket(&env).await;
    // The second carries an image, kept as a file.
    let images = env
        .dir
        .path()
        .join("shares/.message-images")
        .join(flat(&id));
    std::fs::create_dir_all(&images).unwrap();
    std::fs::write(images.join("1-1.png"), PNG).unwrap();
    let mut docs = q("and the docs");
    docs.images.push(millhouse::runner_state::ImageRef {
        file: "1-1.png".into(),
        name: "shot.png".into(),
        media_type: "image/png".into(),
        bytes: 2048,
    });
    env.state
        .update_ticket(&id, |s| {
            s.queue.push(q("also run lint"));
            s.queue.push(docs);
            s.session = Some(kept_s9());
        })
        .unwrap();
    sandbox_present(&env);
    cleanup_replies(&env, cleanup_ok());
    run_once(&env).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::Done);
    for text in ["also run lint", "and the docs [image: shot.png 2 KB]"] {
        let note = format!("message to the agent, not delivered (the ticket is done): {text}");
        assert!(has_owner_note(&t, &note), "{:#?}", t.history);
    }
    assert!(!images.exists());
    assert_eq!(env.state.ticket(&id), TicketState::default());
    assert!(env.status.chats().is_empty());
}

// ---- Follow-up runs ----

/// The kept session's UUID in the follow-up and message tests.
const S1: &str = "5b1d1f6e-2c3a-4d4e-9f00-0a1b2c3d4e51";

fn kept_s1() -> KeptSession {
    KeptSession {
        id: S1.into(),
        step: "agent".into(),
        cost_usd: 0.4,
        transcript: None,
        started: true,
    }
}

/// A ticket that has been `from` after an earlier run, now `queued` for a follow-up: the
/// kept session `S1` (~$0.40 so far), "fix the typo" queued, `start = FollowUp`.
fn follow_up_ticket<T: OshTransport>(env: &Env<T>, from: Status) -> String {
    let id = queued(env, Priority::Normal, Context::Personal);
    env.store.set_status(&id, from, None, "runner").unwrap();
    if from == Status::InReview {
        env.store
            .set_pr_url(&id, "https://github.com/o/app/pull/7", "runner")
            .unwrap();
    }
    env.state
        .update_ticket(&id, |s| {
            s.session = Some(kept_s1());
            s.queue.push(q("fix the typo"));
            s.start = Some(Mode::FollowUp);
        })
        .unwrap();
    env.store
        .set_status(&id, Status::Queued, Some(FOLLOW_UP_NOTE), "runner")
        .unwrap();
    id
}

fn exec_argvs<T: OshTransport>(env: &Env<T>) -> Vec<Vec<String>> {
    calls_of(&env.fake, "sandbox_exec")
        .iter()
        .map(|a| {
            a["argv"]
                .as_array()
                .unwrap()
                .iter()
                .map(|x| x.as_str().unwrap().to_string())
                .collect()
        })
        .collect()
}

/// The prompts of the steps given to ticket `id`'s session, in order.
fn given_prompts(fake: &FakeTransport, id: &str) -> Vec<String> {
    fake.sim()
        .controls(id)
        .into_iter()
        .filter(|c| c["op"] == "next")
        .map(|c| c["prompt"].as_str().unwrap().to_string())
        .collect()
}

/// Whether ticket `id`'s session was started once, resuming `S1`.
fn resumed_s1(fake: &FakeTransport, id: &str) -> bool {
    let s = fake.sim().starts(id);
    s.len() == 1 && s[0][3] == S1 && s[0][4] == "resume"
}

#[tokio::test(start_paused = true)]
async fn a_follow_up_run_passes_and_ends_in_review() {
    for from in [Status::InReview, Status::Blocked, Status::Backlog] {
        let env = setup(1);
        let id = follow_up_ticket(&env, from);
        script_run(&env.fake, done());
        bounded(run_once(&env)).await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{from:?}: {:#?}", t.history);
        let a = exec_argvs(&env);
        assert_eq!(a.len(), 1, "{a:#?}");
        assert!(a[0][2].contains("git worktree add"), "{:?}", a[0]);
        assert_eq!(a[0].last().map(String::as_str), Some("follow"));
        // The kept session is resumed and given the owner's message.
        assert!(resumed_s1(&env.fake, &id), "{from:?}");
        let p = given_prompts(&env.fake, &id);
        // The follow-up, then the pull request step.
        assert_eq!(p.len(), 2);
        assert!(p[1].contains("(pull request)"), "{}", p[1]);
        assert!(
            p[0].contains("The owner sent you a message after your work ended: fix the typo"),
            "{}",
            p[0]
        );
        let s = env.state.ticket(&id);
        assert_eq!(s.start, None);
        assert!(s.queue.is_empty(), "{:?}", s.queue);
        assert_eq!(s.session.as_ref().map(|k| k.id.as_str()), Some(S1));
        assert!(env.state.get(&id).is_none());
    }
}

/// The steps one ticket showed, with their first lines.
type SeenSteps = Arc<std::sync::Mutex<Vec<(String, FirstLine)>>>;

/// Record each step the runner shows for `id`, with its first line, as the status changes.
fn record_steps<T: OshTransport>(
    env: &Env<T>,
    id: &str,
) -> (SeenSteps, tokio::task::JoinHandle<()>) {
    let seen = Arc::new(std::sync::Mutex::new(Vec::<(String, FirstLine)>::new()));
    let (s, status, id) = (seen.clone(), env.status.clone(), id.to_string());
    let mut rx = status.step_changes();
    let h = tokio::spawn(async move {
        while rx.changed().await.is_ok() {
            if let Some(p) = status.step_of(&id) {
                let mut v = s.lock().unwrap();
                if v.last().map(|l| &l.0) != Some(&p.step) {
                    v.push((p.step, p.first_line));
                }
            }
        }
    });
    (seen, h)
}

#[tokio::test(start_paused = true)]
async fn a_follow_up_step_is_shown_with_its_first_line_as_the_owners() {
    let env = setup(1);
    let id = follow_up_ticket(&env, Status::InReview);
    script_run(&env.fake, done());
    let (seen, h) = record_steps(&env, &id);
    bounded(run_once(&env)).await;
    h.abort();
    let seen = seen.lock().unwrap().clone();
    let of = |n: &str| seen.iter().find(|s| s.0 == n).map(|s| s.1);
    assert_eq!(of(FOLLOW_UP), Some(FirstLine::Owner), "{seen:?}");
    assert_eq!(of("prepare"), Some(FirstLine::Prompt), "{seen:?}");
}

#[tokio::test(start_paused = true)]
async fn a_follow_up_that_blocks_ends_blocked() {
    let env = setup(1);
    let id = follow_up_ticket(&env, Status::InReview);
    script_run(&env.fake, AutoReply::Stuck("cannot find the typo".into()));
    bounded(run_once(&env)).await;
    let why = blocked_reason(&ticket(&env, &id));
    assert!(why.contains("cannot find the typo"), "{why}");
    let s = env.state.ticket(&id);
    assert_eq!(s.start, None);
    assert!(s.queue.is_empty(), "{:?}", s.queue);
}

#[tokio::test(start_paused = true)]
async fn a_pending_follow_up_survives_a_restart() {
    let env = setup(1);
    let id = follow_up_ticket(&env, Status::InReview);
    let state = RunnerState::open(env.dir.path().join("runner-state.json")).unwrap();
    let runner = Runner::new_with(
        env.store.clone(),
        OshClient::new(env.fake.clone()),
        env.cfg.clone(),
        state.clone(),
        POLL,
        RunnerExtras {
            projects_dir: Some(env.dir.path().join("projects")),
            ..RunnerExtras::default()
        },
    );
    runner.resume().await;
    assert_eq!(state.ticket(&id).start, Some(Mode::FollowUp));
    script_run(&env.fake, done());
    runner.tick().await;
    bounded(runner.wait_idle()).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert!(resumed_s1(&env.fake, &id));
    assert_eq!(state.ticket(&id).start, None);
}

#[tokio::test(start_paused = true)]
async fn a_follow_up_that_never_starts_its_step_keeps_the_message() {
    let env = setup(1);
    let id = follow_up_ticket(&env, Status::InReview);
    script_failed_prepare(&env.fake, exited(1), "clone failed");
    bounded(run_once(&env)).await;
    let why = blocked_reason(&ticket(&env, &id));
    assert!(why.contains("prepare"), "{why}");
    let s = env.state.ticket(&id);
    assert_eq!(s.queue, vec![q("fix the typo")]);
    assert_eq!(s.start, None);
}

#[tokio::test(start_paused = true)]
async fn a_follow_up_start_without_a_session_is_dropped() {
    let env = setup(1);
    let id = follow_up_ticket(&env, Status::InReview);
    env.state.update_ticket(&id, |s| s.session = None).unwrap();
    script_run(&env.fake, done());
    env.runner.tick().await;
    eventually(|| !env.fake.sim().typed(&id).is_empty()).await;
    let t = ticket(&env, &id);
    assert!(
        has_note(&t, "comment: runner: follow-up dropped: no agent session"),
        "{:#?}",
        t.history
    );
    // A whole run instead, in a new session; the message is held for it, typed first.
    let starts = env.fake.sim().starts(&id);
    assert_eq!(starts.len(), 1);
    assert_eq!(starts[0][4], "new");
    assert_eq!(env.fake.sim().typed(&id), ["fix the typo"]);
    // Once the owner's turn has stopped, they hand back.
    eventually(|| env.status.step_of(&id).is_some_and(|p| p.steering)).await;
    for _ in 0..20 {
        tokio::time::sleep(POLL).await;
    }
    assert_eq!(
        env.runner.hand_back(&id).await,
        Ok(millhouse::runner::HandBack::Typed)
    );
    bounded(env.runner.wait_idle()).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    let s = env.state.ticket(&id);
    assert_eq!(s.start, None);
    assert!(s.queue.is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_stale_follow_up_start_is_cleared_at_a_restart() {
    let env = setup(1);
    // The run ended in review and the start was written, then the process died before
    // the move to `queued`.
    let id = follow_up_ticket(&env, Status::InReview);
    env.store
        .set_status(&id, Status::InReview, None, "runner")
        .unwrap();
    env.runner.resume().await;
    let s = env.state.ticket(&id);
    assert_eq!(s.start, None);
    assert_eq!(s.queue, vec![q("fix the typo")]);
    assert_eq!(env.status.chat_of(&id).unwrap().start, None);
}

// ---- Messages to a sub-agent ----

// ---- the owner's Claude setup is synced into a new sandbox ----

const POLICY_REPORT: &str = r#"{"sandbox":"s","status":"policy","applied":[],"skipped":[],"missing":[{"host":"api.anthropic.com","binary":"/usr/bin/claude"}],"fixes":["claude-code"],"secret_fixes":[],"unfixed":[],"failed_step":null,"scan":"clean"}"#;
const FAILED_REPORT: &str = r#"{"sandbox":"s","status":"failed","applied":[],"skipped":[],"missing":[],"fixes":[],"secret_fixes":[],"unfixed":[],"failed_step":{"index":0,"label":"copy-skills","status":"error","tail":["boom"]},"scan":"clean"}"#;

/// A fake `osh` that logs its arguments to `<dir>/args`, then runs `body`.
fn fake_osh(dir: &std::path::Path, body: &str) -> AgentSetup {
    use std::os::unix::fs::PermissionsExt;
    let p = dir.join("osh");
    let log = dir.join("args");
    std::fs::write(
        &p,
        format!("#!/bin/sh\necho \"$@\" >> {}\n{body}\n", log.display()),
    )
    .unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    AgentSetup::new(p, Duration::from_secs(10), dir.join("cwd"))
}

fn sync_calls(dir: &std::path::Path) -> Vec<String> {
    std::fs::read_to_string(dir.join("args"))
        .unwrap_or_default()
        .lines()
        .map(String::from)
        .collect()
}

/// Env whose osh script is `body`; the script lives in its own folder.
fn setup_synced(body: &str) -> (Env, TempDir) {
    let osh_dir = tempfile::tempdir().unwrap();
    let env = setup_agent(
        1,
        PERSONAL,
        false,
        RunnerStatus::default(),
        POLL,
        CreateWait::default(),
        Some(fake_osh(osh_dir.path(), body)),
        |f, _| f,
    );
    (env, osh_dir)
}

fn setup_notes(t: &Ticket) -> Vec<String> {
    t.history
        .iter()
        .filter_map(|h| h.text.strip_prefix("comment: "))
        .filter(|t| t.starts_with("runner: agent setup: "))
        .map(String::from)
        .collect()
}

#[tokio::test]
async fn created_sandbox_is_synced_once() {
    let (env, osh) = setup_synced("echo '{\"sandbox\":\"s\",\"status\":\"nothing\"}'");
    let id = queued(&env, Priority::Normal, Context::Personal);
    script_run(&env.fake, done());
    env.fake
        .script("sandbox_apply", vec![Ok(json!({"action": "created"}))]);
    run_once(&env).await;
    assert_eq!(
        sync_calls(osh.path()),
        [format!(
            "sync-agents --apply {} --agent claude-code",
            sandbox_of(&id)
        )]
    );
    assert_eq!(ticket(&env, &id).status, Status::InReview);
}

#[tokio::test]
async fn unchanged_sandbox_is_not_synced() {
    for reply in [json!({"action": "unchanged"}), json!({})] {
        let (env, osh) = setup_synced("exit 0");
        queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        env.fake.script("sandbox_apply", vec![Ok(reply)]);
        run_once(&env).await;
        assert!(sync_calls(osh.path()).is_empty());
    }
}

#[tokio::test]
async fn policy_missing_comments_and_run_continues() {
    let (env, _osh) = setup_synced(&format!("echo '{POLICY_REPORT}'\nexit 3"));
    let id = queued(&env, Priority::Normal, Context::Personal);
    script_run(&env.fake, done());
    env.fake
        .script("sandbox_apply", vec![Ok(json!({"action": "created"}))]);
    run_once(&env).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    let notes = setup_notes(&t);
    assert_eq!(notes.len(), 1, "{:#?}", t.history);
    assert!(notes[0].contains("api.anthropic.com"), "{notes:?}");
}

#[tokio::test]
async fn sync_failure_does_not_block_the_ticket() {
    let (env, _osh) = setup_synced(&format!("echo '{FAILED_REPORT}'\nexit 1"));
    let id = queued(&env, Priority::Normal, Context::Personal);
    script_run(&env.fake, done());
    env.fake
        .script("sandbox_apply", vec![Ok(json!({"action": "created"}))]);
    run_once(&env).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    let notes = setup_notes(&t);
    assert_eq!(notes.len(), 1, "{:#?}", t.history);
    assert!(notes[0].contains("copy-skills"), "{notes:?}");
}

#[tokio::test]
async fn no_agent_setup_means_no_call() {
    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Personal);
    script_run(&env.fake, done());
    env.fake
        .script("sandbox_apply", vec![Ok(json!({"action": "created"}))]);
    run_once(&env).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert!(setup_notes(&t).is_empty());
}

/// Replies `created` to the first `sandbox_apply`, `unchanged` after, and records whether
/// the sync had finished (its marker file exists) when each apply came.
struct Ordered {
    fake: Arc<FakeTransport>,
    marker: std::path::PathBuf,
    seen: Arc<std::sync::Mutex<Vec<bool>>>,
}

impl OshTransport for Ordered {
    async fn call(&self, tool: &str, args: Value) -> Result<Value, OshError> {
        if tool != "sandbox_apply" {
            return self.fake.call(tool, args).await;
        }
        let first = {
            let mut seen = self.seen.lock().unwrap();
            seen.push(self.marker.exists());
            seen.len() == 1
        };
        let action = if first { "created" } else { "unchanged" };
        self.fake
            .call(tool, args)
            .await
            .map(|_| json!({"action": action}))
    }
}

#[tokio::test]
async fn second_ticket_waits_for_the_sync() {
    let osh_dir = tempfile::tempdir().unwrap();
    let marker = osh_dir.path().join("done");
    let setup_prog = fake_osh(
        osh_dir.path(),
        &format!(
            "sleep 0.3\ntouch {}\necho '{{\"sandbox\":\"s\",\"status\":\"nothing\"}}'",
            marker.display()
        ),
    );
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (m, sn) = (marker.clone(), seen.clone());
    let env = setup_agent(
        2,
        PERSONAL,
        false,
        RunnerStatus::default(),
        POLL,
        CreateWait::default(),
        Some(setup_prog),
        move |fake, _| Ordered {
            fake,
            marker: m,
            seen: sn,
        },
    );
    queued(&env, Priority::Normal, Context::Personal);
    queued(&env, Priority::Normal, Context::Personal);
    env.fake.script("sandbox_apply", vec![Ok(json!({}))]);
    env.fake
        .script("sandbox_exec", vec![Err(OshError::Refused("stop".into()))]);
    run_once(&env).await;
    assert_eq!(*seen.lock().unwrap(), [false, true]);
    assert_eq!(sync_calls(osh_dir.path()).len(), 1);
}

#[tokio::test]
async fn ticket_waiting_on_another_sync_says_so() {
    let osh_dir = tempfile::tempdir().unwrap();
    let release = osh_dir.path().join("release");
    let setup_prog = fake_osh(
        osh_dir.path(),
        &format!(
            "n=0; while [ ! -f {} ] && [ $n -lt 200 ]; do sleep 0.05; n=$((n+1)); done\n\
             echo '{{\"sandbox\":\"s\",\"status\":\"nothing\"}}'",
            release.display()
        ),
    );
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (m, sn) = (release.clone(), seen.clone());
    let env = setup_agent(
        2,
        PERSONAL,
        false,
        RunnerStatus::default(),
        POLL,
        CreateWait::default(),
        Some(setup_prog),
        move |fake, _| Ordered {
            fake,
            marker: m,
            seen: sn,
        },
    );
    let a = queued(&env, Priority::Normal, Context::Personal);
    let b = queued(&env, Priority::Normal, Context::Personal);
    env.fake.script("sandbox_apply", vec![Ok(json!({}))]);
    env.fake
        .script("sandbox_exec", vec![Err(OshError::Refused("stop".into()))]);
    env.runner.tick().await;
    let sandbox = sandbox_of(&a);
    let syncing = format!("setting up Claude in {sandbox}");
    let waiting = format!("waiting for Claude setup in {sandbox}");
    eventually(|| {
        let w = env.status.pre_waits();
        w.iter().any(|(_, t)| *t == syncing) && w.iter().any(|(_, t)| *t == waiting)
    })
    .await;
    let mut ids: Vec<String> = env.status.pre_waits().into_iter().map(|(i, _)| i).collect();
    ids.sort();
    let mut want = vec![a, b];
    want.sort();
    assert_eq!(ids, want);
    std::fs::write(&release, "").unwrap();
    env.runner.wait_idle().await;
    assert!(
        env.status.pre_waits().is_empty(),
        "cleared once the lock is free"
    );
    assert_eq!(sync_calls(osh_dir.path()).len(), 1);
}

// ---- Claude steps as prompts to the ticket's session ----

mod session {
    use super::*;
    use millhouse::runner::SESSION_START_LOST;
    use millhouse::session_ctl::NEXT_COMMAND_PLUGIN;

    /// A runner whose playbooks are `files` (name, text).
    fn with_playbooks(files: &[(&str, &str)]) -> Env {
        let env = setup_full(1, PERSONAL, true, RunnerStatus::default(), POLL, |f, _| f);
        let dir = env.dir.path().join("playbooks");
        std::fs::create_dir_all(&dir).unwrap();
        for (name, text) in files {
            std::fs::write(dir.join(name), text).unwrap();
        }
        env
    }

    /// The steps given to the ticket's session (`next.json` writes), in order.
    fn nexts<T: OshTransport>(env: &Env<T>, id: &str) -> Vec<Value> {
        env.fake
            .sim()
            .controls(id)
            .into_iter()
            .filter(|c| c["op"] == "next")
            .collect()
    }

    fn prompt(n: &Value) -> &str {
        n["prompt"].as_str().unwrap()
    }

    /// A ticket whose run is under way: its first prompt step given (and its events read,
    /// so the session has started).
    async fn given(env: &Env, id: &str) {
        env.runner.tick().await;
        eventually(|| {
            env.state
                .get(id)
                .and_then(|r| r.session)
                .is_some_and(|s| s.view.given.is_some())
        })
        .await;
    }

    fn line(kind: &str, fields: Value) -> Value {
        let mut l = json!({"v": 1, "at": "2026-11-26T10:00:00Z", "kind": kind});
        l.as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        l
    }

    fn passed(step: &str, pr: &str) -> Value {
        line(
            "step_done",
            json!({"step": step, "result": "pass", "summary": "ok", "pr_url": pr}),
        )
    }

    #[tokio::test(start_paused = true)]
    async fn agent_step_is_given_by_next_and_done_ends_in_review() {
        let env = setup(1);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        run_once(&env).await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        assert_eq!(t.pr_url.as_deref(), Some(PR));
        let n = nexts(&env, &id);
        assert_eq!(n.len(), 2, "{n:?}");
        assert_eq!(
            (&n[0]["step"], &n[0]["kind"]),
            (&json!("2"), &json!("agent"))
        );
        assert_eq!(
            (&n[1]["step"], &n[1]["kind"]),
            (&json!("4"), &json!("pull_request"))
        );
        assert!(prompt(&n[0]).starts_with("Millhouse step 2 (agent)."));
        assert!(prompt(&n[0]).contains("Users cannot log in."));
        // The step went in as the start's first prompt: nothing was typed.
        let starts = env.fake.sim().starts(&id);
        assert_eq!(starts.len(), 1);
        assert_eq!(starts[0][4], "new");
        assert_eq!(starts[0].last().unwrap(), NEXT_COMMAND_PLUGIN);
        assert!(env.fake.sim().typed(&id).is_empty());
        assert_eq!(env.state.ticket(&id).session.unwrap().id, starts[0][3]);
        assert!(env.state.all().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn session_starts_once_per_ticket_with_the_agent_model_and_effort() {
        let env = with_playbooks(&[(
            "app.toml",
            "[budget]\nmodel = \"opus\"\neffort = \"high\"\n[[after]]\nname = \"review\"\ninstruction = \"Review the diff.\"\nmodel = \"sonnet\"\n",
        )]);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        run_once(&env).await;
        assert_eq!(ticket(&env, &id).status, Status::InReview);
        let starts = env.fake.sim().starts(&id);
        assert_eq!(starts.len(), 1, "{starts:?}");
        let extra = &starts[0][5..];
        assert_eq!(
            extra,
            ["--model", "opus", "--effort", "high", NEXT_COMMAND_PLUGIN]
        );
        let n = nexts(&env, &id);
        assert_eq!(n.len(), 3);
        assert_eq!(
            (&n[1]["step"], &n[1]["kind"]),
            (&json!("4"), &json!("verdict"))
        );
        assert!(prompt(&n[1]).contains("Do this step in a sub-agent using `sonnet`."));
        assert!(!prompt(&n[0]).contains("sub-agent using"));
        // The pull request step has the agent's budget: the session's own.
        assert_eq!(n[2]["kind"], "pull_request");
        assert!(!prompt(&n[2]).contains("Do this step in a sub-agent"));
    }

    #[tokio::test(start_paused = true)]
    async fn instruction_step_fail_is_a_roadblock_and_retries_in_the_same_session() {
        let env = with_playbooks(&[(
            "app.toml",
            "[[after]]\nname = \"review\"\ninstruction = \"Review the diff.\"\n[roadblock]\nattempts = 1\n",
        )]);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        env.fake.sim().replies(
            &id,
            vec![done(), AutoReply::Fail("the diff is too big".into())],
        );
        run_once(&env).await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        let n = nexts(&env, &id);
        let steps: Vec<&Value> = n.iter().map(|n| &n["step"]).collect();
        // agent, review, agent (try 2), review, pull request.
        assert_eq!(
            steps,
            [
                &json!("2"),
                &json!("4"),
                &json!("6"),
                &json!("8"),
                &json!("9")
            ]
        );
        assert!(prompt(&n[2]).starts_with("Millhouse step 6 (agent (try 2))."));
        assert!(prompt(&n[2]).contains("This is a retry."));
        assert!(prompt(&n[2]).contains("the diff is too big"));
        assert_eq!(env.fake.sim().starts(&id).len(), 1);
        let note = t
            .history
            .iter()
            .find(|h| h.text.contains("runner: try 1 hit a roadblock"))
            .expect("roadblock note");
        assert!(
            note.text
                .contains("stage review: step failed: the diff is too big"),
            "{}",
            note.text
        );
    }

    #[tokio::test(start_paused = true)]
    async fn agent_stuck_blocks_without_retries() {
        let env = setup(1);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, AutoReply::Stuck("no access".into()));
        run_once(&env).await;
        let t = ticket(&env, &id);
        assert_eq!(blocked_reason(&t), "agent stuck: no access");
        assert_eq!(nexts(&env, &id).len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn after_shell_steps_run_once_the_agent_reports() {
        let env = with_playbooks(&[("app.toml", "[[after]]\nrun = \"cargo test\"\n")]);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        run_once(&env).await;
        assert_eq!(ticket(&env, &id).status, Status::InReview);
        let execs = calls_of(&env.fake, "sandbox_exec");
        assert_eq!(execs.len(), 2, "{execs:#?}");
        assert!(execs[0]["argv"][2].as_str().unwrap().contains("git clone"));
        assert_eq!(execs[1]["argv"][7], "cargo test");
        // The agent, then the pull request step after the shell step.
        assert_eq!(nexts(&env, &id).len(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn a_second_unreported_stop_blocks_and_keeps_the_session() {
        let env = setup(1);
        let id = queued(&env, Priority::Normal, Context::Personal);
        // Silent: the Stop hook nudges once, and the second stop is let through.
        script_run(&env.fake, AutoReply::Silent);
        run_once(&env).await;
        let t = ticket(&env, &id);
        assert_eq!(
            blocked_reason(&t),
            "stage agent: the agent stopped without reporting step 2"
        );
        // Nothing killed the session: a follow-up message resumes it.
        let kills = calls_of(&env.fake, "sandbox_exec")
            .into_iter()
            .filter(|c| c.to_string().contains("kill-session"))
            .count();
        assert_eq!(kills, 0);
        assert!(env.state.ticket(&id).session.is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn bad_event_line_is_a_comment_not_a_crash() {
        let env = setup(1);
        let id = queued(&env, Priority::Normal, Context::Personal);
        // The agent asks: the run waits, and the lines below are what it reads next. The
        // pull request step passes on its own.
        script_run(&env.fake, done());
        env.fake
            .sim()
            .replies(&id, vec![AutoReply::Ask("which db?".into())]);
        given(&env, &id).await;
        env.fake.sim().emit(
            &id,
            line(
                "step_done",
                json!({"step": "2", "result": "maybe", "summary": "SECRET"}),
            ),
        );
        env.fake.sim().emit(&id, passed("2", PR));
        env.runner.wait_idle().await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        let bad: Vec<&str> = t
            .history
            .iter()
            .filter(|h| h.text.contains("runner: bad session event: "))
            .map(|h| h.text.as_str())
            .collect();
        assert_eq!(bad.len(), 1, "{:#?}", t.history);
        assert!(
            bad[0].ends_with("runner: bad session event: event has a missing or bad field"),
            "{}",
            bad[0]
        );
        assert!(!bad[0].contains("SECRET"));
    }

    #[tokio::test(start_paused = true)]
    async fn moving_the_ticket_away_cancels_without_killing_the_session() {
        let env = setup(1);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, AutoReply::Ask("which db?".into()));
        given(&env, &id).await;
        env.store
            .set_status(&id, Status::Backlog, None, "owner")
            .unwrap();
        env.runner.wait_idle().await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::Backlog);
        assert!(t.history.iter().any(|h| h.text.contains(CANCELLED_NOTE)));
        let kills = calls_of(&env.fake, "sandbox_exec")
            .into_iter()
            .filter(|c| c.to_string().contains("kill-session"))
            .count();
        assert_eq!(kills, 0);
        // The session is still there: a later give types into it, starting nothing.
        assert_eq!(env.fake.sim().starts(&id).len(), 1);
        assert!(env.state.ticket(&id).session.is_some());
        assert!(env.state.all().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn session_that_dies_at_start_is_session_lost() {
        let env = setup(1);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        env.fake.sim().die_at_start(&id);
        run_once(&env).await;
        let t = ticket(&env, &id);
        assert_eq!(blocked_reason(&t), SESSION_START_LOST);
        assert_eq!(env.fake.sim().starts(&id).len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn the_retry_after_a_lost_start_uses_a_fresh_uuid_when_no_session_start_was_seen() {
        let env = with_playbooks(&[("app.toml", "[roadblock]\nattempts = 1\n")]);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        env.fake.sim().die_at_start(&id);
        run_once(&env).await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        let starts = env.fake.sim().starts(&id);
        assert_eq!(starts.len(), 2, "{starts:?}");
        assert_eq!(
            (starts[0][4].as_str(), starts[1][4].as_str()),
            ("new", "new")
        );
        assert_ne!(starts[0][3], starts[1][3]);
        assert_eq!(env.state.ticket(&id).session.unwrap().id, starts[1][3]);
        // The retry is told why the first try went; the pull request step follows it.
        let n = nexts(&env, &id);
        assert_eq!(n.len(), 3);
        assert!(
            prompt(&n[1]).contains("was gone 10 s after its start"),
            "{}",
            prompt(&n[1])
        );
    }

    /// A ticket in review with session `uuid` kept, queued for a follow-up with "fix the
    /// typo".
    fn follow_up(env: &Env, uuid: &str) -> String {
        let id = queued(env, Priority::Normal, Context::Personal);
        env.store
            .set_status(&id, Status::InReview, None, "runner")
            .unwrap();
        env.store.set_pr_url(&id, PR, "runner").unwrap();
        let transcript = format!(
            "/sandbox/.claude/projects/-sandbox-tickets-{}-repo/{uuid}.jsonl",
            flat(&id)
        );
        env.state
            .update_ticket(&id, |s| {
                s.session = Some(KeptSession {
                    id: uuid.into(),
                    step: "agent".into(),
                    cost_usd: 0.0,
                    transcript: Some(transcript),
                    started: true,
                });
                s.queue.push(Queued {
                    text: "fix the typo".into(),
                    target: None,
                    queued_at: time::OffsetDateTime::now_utc(),
                    images: vec![],
                });
                s.start = Some(Mode::FollowUp);
            })
            .unwrap();
        env.store
            .set_status(&id, Status::Queued, None, "runner")
            .unwrap();
        id
    }

    const UUID: &str = "7d16c633-3ed5-4199-a350-1671f307ab35";

    #[tokio::test(start_paused = true)]
    async fn a_follow_up_run_starts_its_events_at_the_current_file_size() {
        let env = setup(1);
        let id = follow_up(&env, UUID);
        // The earlier run's lines: step 2 given and reported with another pull request.
        env.fake
            .sim()
            .emit(&id, line("given", json!({"step": "2"})));
        env.fake
            .sim()
            .emit(&id, passed("2", "https://github.com/o/app/pull/1"));
        script_run(&env.fake, AutoReply::Done(Some(PR.into())));
        run_once(&env).await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        assert_eq!(t.pr_url.as_deref(), Some(PR));
        let n = nexts(&env, &id);
        assert_eq!(n.len(), 2);
        assert_eq!(
            (&n[0]["step"], &n[0]["kind"]),
            (&json!("2"), &json!("follow_up"))
        );
        assert_eq!(n[1]["kind"], "pull_request");
        assert!(prompt(&n[0]).contains("fix the typo"));
        // The kept session is resumed, never started anew.
        let starts = env.fake.sim().starts(&id);
        assert_eq!(starts.len(), 1);
        assert_eq!(
            (starts[0][3].as_str(), starts[0][4].as_str()),
            (UUID, "resume")
        );
        assert!(env.state.ticket(&id).queue.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_restart_while_steering_starts_the_session_bare() {
        let env = with_playbooks(&[(
            "app.toml",
            "[[after]]\nname = \"review\"\ninstruction = \"Review the diff.\"\n",
        )]);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, AutoReply::Ask("which db?".into()));
        given(&env, &id).await;
        // The owner steers, the agent reports, and the session goes away.
        env.fake.sim().emit(
            &id,
            line("prompt", json!({"steering": true, "answer": false})),
        );
        env.fake.sim().kill(&id);
        env.fake.sim().emit(&id, passed("2", PR));
        eventually(|| env.fake.sim().starts(&id).len() == 2).await;
        let starts = env.fake.sim().starts(&id);
        assert_eq!(starts[1][4], "resume");
        assert_eq!(starts[1].len(), 5, "no first prompt: {:?}", starts[1]);
        // The owner hands back; the review step is taken and passes.
        env.fake
            .sim()
            .emit(&id, line("given", json!({"step": "4"})));
        env.fake.sim().emit(
            &id,
            line(
                "step_done",
                json!({"step": "4", "result": "pass", "summary": "ok"}),
            ),
        );
        // Then the pull request step.
        eventually(|| {
            env.status
                .step_of(&id)
                .is_some_and(|p| p.step == "pull request")
        })
        .await;
        env.fake
            .sim()
            .emit(&id, line("given", json!({"step": "5"})));
        env.fake.sim().emit(&id, passed("5", PR));
        env.runner.wait_idle().await;
        assert_eq!(ticket(&env, &id).status, Status::InReview);

        // "Ask before each step" starts it bare too.
        let env = setup(1);
        let id = queued(&env, Priority::Normal, Context::Personal);
        env.state
            .update_ticket(&id, |s| s.ask_before = true)
            .unwrap();
        script_run(&env.fake, done());
        env.runner.tick().await;
        eventually(|| env.fake.sim().starts(&id).len() == 1).await;
        assert_eq!(env.fake.sim().starts(&id)[0].len(), 5);
        env.fake
            .sim()
            .emit(&id, line("given", json!({"step": "2"})));
        env.fake.sim().emit(&id, passed("2", PR));
        // The pull request step is held too: the owner takes it.
        eventually(|| {
            env.status
                .step_of(&id)
                .is_some_and(|p| p.step == "pull request")
        })
        .await;
        env.fake
            .sim()
            .emit(&id, line("given", json!({"step": "4"})));
        env.fake.sim().emit(&id, passed("4", PR));
        env.runner.wait_idle().await;
        assert_eq!(ticket(&env, &id).status, Status::InReview);
        assert!(env.fake.sim().typed(&id).is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn session_start_with_a_new_id_updates_the_kept_session() {
        let env = setup(1);
        let id = queued(&env, Priority::Normal, Context::Personal);
        let transcript = format!(
            "/sandbox/.claude/projects/-sandbox-tickets-{}-repo/{UUID}.jsonl",
            flat(&id)
        );
        env.state
            .update_ticket(&id, |s| {
                s.session = Some(KeptSession {
                    id: UUID.into(),
                    step: "agent".into(),
                    cost_usd: 0.0,
                    transcript: Some(transcript),
                    started: true,
                });
            })
            .unwrap();
        env.fake
            .sim()
            .session_file(&id, &["{\"a\":1}", "{\"a\":2}"]);
        // The agent asks; the pull request step passes on its own.
        script_run(&env.fake, done());
        env.fake
            .sim()
            .replies(&id, vec![AutoReply::Ask("which db?".into())]);
        given(&env, &id).await;
        let rec = env.state.get(&id).unwrap().session.unwrap();
        assert_eq!((rec.uuid.as_str(), rec.step_start), (UUID, 16));
        // The owner types /clear: a new session id and file.
        let new = "0b1c2d3e-4f50-4617-8899-aabbccddeeff";
        let file = format!(
            "/sandbox/.claude/projects/-sandbox-tickets-{}-repo/{new}.jsonl",
            flat(&id)
        );
        env.fake.sim().emit(
            &id,
            line(
                "session_start",
                json!({"session_id": new, "transcript": file, "source": "clear"}),
            ),
        );
        eventually(|| env.state.ticket(&id).session.is_some_and(|k| k.id == new)).await;
        let k = env.state.ticket(&id).session.unwrap();
        assert_eq!(k.transcript.as_deref(), Some(file.as_str()));
        eventually(|| {
            env.state
                .get(&id)
                .and_then(|r| r.session)
                .is_some_and(|s| s.uuid == new && s.step_start == 0)
        })
        .await;
        env.fake.sim().emit(&id, passed("2", PR));
        env.runner.wait_idle().await;
        assert_eq!(ticket(&env, &id).status, Status::InReview);
    }

    #[tokio::test(start_paused = true)]
    async fn a_start_lost_in_one_run_gets_a_fresh_uuid_in_the_next() {
        let env = setup(1);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        // No retries: the lost start ends the run.
        env.fake.sim().die_at_start(&id);
        run_once(&env).await;
        assert_eq!(blocked_reason(&ticket(&env, &id)), SESSION_START_LOST);
        let lost = env.state.ticket(&id).session.unwrap();
        assert!(!lost.started);
        env.store.queue(&id, "owner").unwrap();
        run_once(&env).await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        let starts = env.fake.sim().starts(&id);
        assert_eq!(starts.len(), 2, "{starts:?}");
        // Claude never made the first UUID: never `--resume` it, never reuse it.
        assert_eq!(starts[1][4], "new");
        assert_ne!(starts[1][3], starts[0][3]);
        let kept = env.state.ticket(&id).session.unwrap();
        assert_eq!(kept.id, starts[1][3]);
        assert!(kept.started);
    }

    /// The owner's transport, with `f` run right after `prepare`'s job is started.
    struct AfterPrepare {
        fake: Arc<FakeTransport>,
        f: Box<dyn Fn(&FakeTransport) + Send + Sync>,
    }

    impl OshTransport for AfterPrepare {
        async fn call(&self, tool: &str, args: Value) -> Result<Value, OshError> {
            let prepare = tool == "sandbox_exec"
                && args["argv"][2]
                    .as_str()
                    .is_some_and(|a| a.contains("git clone"));
            let r = self.fake.call(tool, args).await;
            if prepare {
                (self.f)(&self.fake);
            }
            r
        }
    }

    #[tokio::test(start_paused = true)]
    async fn events_written_during_prepare_reach_the_view() {
        let steer = line("prompt", json!({"steering": true, "answer": false}));
        // The ticket to steer, once armed.
        let armed: Arc<std::sync::Mutex<Option<String>>> = Arc::default();
        let (a, s) = (armed.clone(), steer.clone());
        let env = setup_transport(1, PERSONAL, move |fake, _| AfterPrepare {
            fake,
            f: Box::new(move |fake| {
                if let Some(id) = a.lock().unwrap().clone() {
                    fake.sim().emit(&id, s.clone());
                }
            }),
        });
        // A first run leaves the session alive and idle.
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        run_once(&env).await;
        assert_eq!(ticket(&env, &id).status, Status::InReview);
        // Queued again; the owner steers the live session while `prepare` runs.
        *armed.lock().unwrap() = Some(id.clone());
        env.store
            .set_status(&id, Status::Backlog, None, "owner")
            .unwrap();
        env.store.queue(&id, "owner").unwrap();
        env.runner.tick().await;
        // The first run's agent and pull request steps, then this run's agent step.
        eventually(|| nexts(&env, &id).len() == 3).await;
        for _ in 0..20 {
            tokio::time::sleep(POLL).await;
        }
        // Steered: `/next` is never typed; the owner hands back.
        assert!(
            env.fake.sim().typed(&id).is_empty(),
            "{:?}",
            env.fake.sim().typed(&id)
        );
        env.fake
            .sim()
            .emit(&id, line("given", json!({"step": "2"})));
        env.fake.sim().emit(&id, passed("2", PR));
        // Still steered: the owner takes the pull request step too.
        eventually(|| {
            env.status
                .step_of(&id)
                .is_some_and(|p| p.step == "pull request")
        })
        .await;
        env.fake
            .sim()
            .emit(&id, line("given", json!({"step": "4"})));
        env.fake.sim().emit(&id, passed("4", PR));
        env.runner.wait_idle().await;
        assert_eq!(ticket(&env, &id).status, Status::InReview);
    }

    #[tokio::test(start_paused = true)]
    async fn a_run_started_while_claude_is_busy_goes_on_at_its_stop() {
        // The stop mh.py writes with no step (ruling C14), during `prepare`.
        let stop = line(
            "stop",
            json!({"reported": false, "nudged": false, "blocked": false}),
        );
        let armed: Arc<std::sync::Mutex<Option<String>>> = Arc::default();
        let (a, s) = (armed.clone(), stop.clone());
        let env = setup_transport(1, PERSONAL, move |fake, _| AfterPrepare {
            fake,
            f: Box::new(move |fake| {
                if let Some(id) = a.lock().unwrap().clone() {
                    fake.sim().emit(&id, s.clone());
                }
            }),
        });
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        run_once(&env).await;
        assert_eq!(ticket(&env, &id).status, Status::InReview);
        // A turn of Claude's own (a sub-agent reporting back) is running at the next start.
        env.fake.sim().emit(
            &id,
            line("prompt", json!({"steering": false, "answer": false})),
        );
        *armed.lock().unwrap() = Some(id.clone());
        env.store
            .set_status(&id, Status::Backlog, None, "owner")
            .unwrap();
        env.store.queue(&id, "owner").unwrap();
        run_once(&env).await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        // Typed once that stop came, with no `/next` from the owner.
        assert_eq!(env.fake.sim().typed(&id), [NEXT_COMMAND_PLUGIN]);
    }

    /// A ticket that went to review, its session alive and idle, queued again: the new
    /// run gives its agent step by typing `NEXT_COMMAND_PLUGIN` into that session.
    async fn second_run(env: &Env) -> String {
        let id = queued(env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        run_once(env).await;
        assert_eq!(ticket(env, &id).status, Status::InReview);
        env.fake.sim().finish(&id);
        env.store
            .set_status(&id, Status::Backlog, None, "owner")
            .unwrap();
        env.store.queue(&id, "owner").unwrap();
        id
    }

    /// The follow loop polls about every 2 s (spec), not every `poll_secs`: with a 30 s
    /// poll, a run of four prompt steps does not cost 30 s or more per step boundary.
    #[tokio::test(start_paused = true)]
    async fn the_session_is_polled_every_two_seconds_whatever_the_poll() {
        let env = setup_full(
            1,
            PERSONAL,
            true,
            RunnerStatus::default(),
            Duration::from_secs(30),
            |f, _| f,
        );
        let dir = env.dir.path().join("playbooks");
        std::fs::create_dir_all(&dir).unwrap();
        let after = (1..=3)
            .map(|n| format!("[[after]]\nname = \"look{n}\"\ninstruction = \"Look {n}.\"\n"))
            .collect::<String>();
        std::fs::write(dir.join("app.toml"), after).unwrap();
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        env.runner.tick().await;
        // `prepare` is an exec job, followed every poll: its two polls.
        eventually(|| !nexts(&env, &id).is_empty()).await;
        let given = tokio::time::Instant::now();
        env.runner.wait_idle().await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        assert_eq!(nexts(&env, &id).len(), 5);
        let took = given.elapsed();
        assert!(took < Duration::from_secs(30), "five steps took {took:?}");
    }

    /// A tail read that comes back empty though the file has more (slow osh output) does
    /// not count as caught up: nothing is typed from the view of the run's start while
    /// the owner's lines written since are still unread.
    #[tokio::test(start_paused = true)]
    async fn nothing_is_typed_before_the_tail_reaches_the_files_end() {
        let env = setup(1);
        let id = second_run(&env).await;
        // Right after the run's start looked at the session (idle), the owner types
        // into it, and the tail is slow to show it.
        let (fake, id2) = (env.fake.clone(), id.clone());
        env.fake.sim().on_probe(&id, move || {
            fake.sim().owner_types(&id2, "wait, look at this first");
            fake.sim().lag_tail(&id2, 1);
        });
        env.runner.tick().await;
        eventually(|| nexts(&env, &id).len() == 2).await;
        tokio::time::sleep(Duration::from_secs(10)).await;
        assert!(
            env.fake.sim().typed(&id).is_empty(),
            "{:?}",
            env.fake.sim().typed(&id)
        );
        let view = env.state.get(&id).and_then(|r| r.session).unwrap().view;
        assert!(view.steering && view.idle, "{view:?}");
        assert_eq!(ticket(&env, &id).status, Status::Working);
    }

    /// A session that dies after every start is resumed three times for its step, then
    /// the ticket blocks: no endless resume loop that re-reads the conversation each time.
    #[tokio::test(start_paused = true)]
    async fn a_session_that_keeps_dying_is_resumed_three_times_then_blocks() {
        let env = setup(1);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        env.fake.sim().die_after_every_start(&id);
        env.runner.tick().await;
        eventually(|| ticket(&env, &id).status == Status::Blocked).await;
        let t = ticket(&env, &id);
        assert_eq!(
            blocked_reason(&t),
            "stage agent: the agent's session keeps stopping (3 restarts)"
        );
        let starts = env.fake.sim().starts(&id);
        assert_eq!(starts.len(), 4, "{starts:?}");
        assert!(starts[1..].iter().all(|s| s[4] == "resume"), "{starts:?}");
    }

    /// Ruling C23: `/next` typed into an idle session that never takes it (an unknown
    /// command, a dialog in the way) is typed once more after 60 s, and 240 s later the
    /// ticket blocks instead of waiting for ever.
    /// A runner polling every second: minutes of (paused) time pass in few polls.
    fn slow_poll() -> Env {
        setup_full(
            1,
            PERSONAL,
            false,
            RunnerStatus::default(),
            Duration::from_secs(1),
            |f, _| f,
        )
    }

    #[tokio::test(start_paused = true)]
    async fn a_step_the_session_never_takes_is_typed_again_once_then_blocks() {
        let env = slow_poll();
        let id = second_run(&env).await;
        env.fake.sim().defer_typing(&id);
        let started = tokio::time::Instant::now();
        env.runner.tick().await;
        eventually(|| env.fake.sim().typed(&id).len() == 1).await;
        let first = started.elapsed();
        tokio::time::sleep(Duration::from_secs(50)).await;
        assert_eq!(env.fake.sim().typed(&id).len(), 1);
        eventually(|| env.fake.sim().typed(&id).len() == 2).await;
        let again = started.elapsed() - first;
        assert!(
            again >= Duration::from_secs(60) && again < Duration::from_secs(70),
            "{again:?}"
        );
        assert_eq!(
            env.fake.sim().typed(&id),
            [NEXT_COMMAND_PLUGIN, NEXT_COMMAND_PLUGIN]
        );
        // (`eventually` polls every 5 ms: most of the wait in one sleep.)
        tokio::time::sleep(Duration::from_secs(225)).await;
        assert_eq!(ticket(&env, &id).status, Status::Working);
        eventually(|| ticket(&env, &id).status == Status::Blocked).await;
        let blocked = started.elapsed() - first;
        assert!(
            blocked >= Duration::from_secs(300) && blocked < Duration::from_secs(310),
            "{blocked:?}"
        );
        assert_eq!(
            blocked_reason(&ticket(&env, &id)),
            "stage agent: the session did not take step 2"
        );
        assert_eq!(env.fake.sim().typed(&id).len(), 2);
    }

    /// The bound of C23 never runs while the step waits on the owner ("ask before each
    /// step").
    #[tokio::test(start_paused = true)]
    async fn a_held_step_is_never_blocked_as_not_taken() {
        let env = slow_poll();
        let id = queued(&env, Priority::Normal, Context::Personal);
        env.state
            .update_ticket(&id, |t| t.ask_before = true)
            .unwrap();
        script_run(&env.fake, done());
        env.runner.tick().await;
        eventually(|| {
            env.status
                .step_of(&id)
                .is_some_and(|p| p.held && p.ready.is_some())
        })
        .await;
        tokio::time::sleep(Duration::from_secs(330)).await;
        assert_eq!(ticket(&env, &id).status, Status::Working);
        assert!(env.fake.sim().typed(&id).is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn needs_you_tickets_are_not_claimed() {
        let env = setup(1);
        let id = queued(&env, Priority::Normal, Context::Personal);
        env.store
            .set_status(&id, Status::Working, None, "runner")
            .unwrap();
        let q = millhouse::ticket::Question {
            text: "Which database?".into(),
            choices: vec![],
            step: "agent".into(),
            asked_at: time::OffsetDateTime::now_utc(),
        };
        env.store.ask_if(&id, Status::Working, q, "runner").unwrap();
        script_run(&env.fake, done());
        for _ in 0..3 {
            run_once(&env).await;
        }
        assert_eq!(ticket(&env, &id).status, Status::NeedsYou);
        assert!(env.fake.calls().is_empty(), "{:?}", env.fake.calls());
        assert!(env.fake.sim().starts(&id).is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn held_messages_survive_the_run_start_reset() {
        let env = setup(1);
        let id = queued(&env, Priority::Normal, Context::Personal);
        env.state
            .update_ticket(&id, |s| {
                s.queue.push(Queued {
                    text: "use v2".into(),
                    target: None,
                    queued_at: time::OffsetDateTime::now_utc(),
                    images: vec![],
                })
            })
            .unwrap();
        script_failed_prepare(&env.fake, exited(1), "boom");
        run_once(&env).await;
        let ops: Vec<Value> = env
            .fake
            .sim()
            .controls(&id)
            .into_iter()
            .map(|c| c["op"].clone())
            .collect();
        assert_eq!(ops, [json!("reset"), json!("steer")]);
        // Without held messages, only the reset.
        let env = setup(1);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_failed_prepare(&env.fake, exited(1), "boom");
        run_once(&env).await;
        assert_eq!(env.fake.sim().controls(&id), [json!({"op": "reset"})]);
    }
}

// ---- Questions through `ask_owner`, answers in the session ----

mod questions {
    use super::*;
    use millhouse::runner::AnswerError;

    fn line(kind: &str, fields: Value) -> Value {
        let mut l = json!({"v": 1, "at": "2026-11-26T10:00:00Z", "kind": kind});
        l.as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        l
    }

    /// A run whose agent step asks `q` first, then reports done; the ticket waits on it.
    async fn asking(q: &str) -> (Env, String) {
        let env = setup(1);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        env.fake.sim().replies(&id, vec![AutoReply::Ask(q.into())]);
        env.runner.tick().await;
        eventually(|| ticket(&env, &id).status == Status::NeedsYou).await;
        (env, id)
    }

    /// The session's view as the run record last saved it.
    fn view_idle(env: &Env, id: &str) -> Option<bool> {
        env.state
            .get(id)
            .and_then(|r| r.session)
            .map(|s| s.view.idle)
    }

    /// The session turns busy: a prompt Claude starts itself (ruling C11), so no answer
    /// is typed until its stop.
    async fn busy(env: &Env, id: &str) {
        eventually(|| view_idle(env, id) == Some(true)).await;
        env.fake.sim().emit(
            id,
            line("prompt", json!({"steering": false, "answer": false})),
        );
        eventually(|| view_idle(env, id) == Some(false)).await;
    }

    fn answered(t: &Ticket) -> Vec<&str> {
        t.history
            .iter()
            .filter(|h| h.text.starts_with("answered: "))
            .map(|h| h.text.as_str())
            .collect()
    }

    #[tokio::test(start_paused = true)]
    async fn ask_owner_sets_needs_you_with_the_question() {
        let (env, id) = asking("which db?").await;
        let t = ticket(&env, &id);
        let q = t.question.as_ref().expect("question");
        assert_eq!((q.text.as_str(), q.step.as_str()), ("which db?", "agent"));
        let rec = env.state.get(&id).expect("record");
        let a = rec.asked.expect("asked");
        assert_eq!((a.job.as_str(), a.text.as_str()), ("2", "which db?"));
        assert_eq!(a.session_id, env.state.ticket(&id).session.unwrap().id);
        assert!(a.answer.is_none() && a.choices.is_empty());
        env.store
            .set_status(&id, Status::Backlog, None, "owner")
            .unwrap();
        env.runner.wait_idle().await;
        assert_eq!(ticket(&env, &id).status, Status::Backlog);
    }

    #[tokio::test(start_paused = true)]
    async fn an_answer_typed_in_the_session_resumes_and_is_in_history() {
        let (env, id) = asking("which db?").await;
        env.fake.sim().owner_types(&id, "postgres");
        env.runner.wait_idle().await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        assert_eq!(answered(&t), ["answered: postgres"]);
        let a = t.history.iter().find(|h| h.text == "answered: postgres");
        assert_eq!(a.unwrap().actor, "owner");
        assert!(env.fake.sim().typed(&id).is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn answer_from_the_api_is_typed_once_the_session_is_idle() {
        let (env, id) = asking("which db?").await;
        busy(&env, &id).await;
        env.runner.answer(&id, "yes, use v2").await.unwrap();
        tokio::time::sleep(POLL * 20).await;
        assert!(env.fake.sim().typed(&id).is_empty(), "typed while busy");
        assert_eq!(ticket(&env, &id).status, Status::NeedsYou);
        env.fake.sim().emit(
            &id,
            line(
                "stop",
                json!({"reported": false, "nudged": false, "blocked": false}),
            ),
        );
        env.runner.wait_idle().await;
        assert_eq!(env.fake.sim().typed(&id), ["yes, use v2"]);
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        assert_eq!(answered(&t), ["answered: yes, use v2"]);
    }

    #[tokio::test(start_paused = true)]
    async fn answer_given_twice_is_typed_once() {
        let (env, id) = asking("which db?").await;
        busy(&env, &id).await;
        env.runner.answer(&id, "v2").await.unwrap();
        assert!(matches!(
            env.runner.answer(&id, "v4").await,
            Err(AnswerError::NotWaiting | AnswerError::NoRun)
        ));
        // The owner types too, before the session is idle: theirs is the answer.
        env.fake.sim().owner_types(&id, "v3");
        env.runner.wait_idle().await;
        assert!(env.fake.sim().typed(&id).is_empty());
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        assert_eq!(answered(&t), ["answered: v3"]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_report_with_a_question_pending_drops_the_question() {
        let (env, id) = asking("which db?").await;
        env.fake.sim().emit(
            &id,
            line(
                "step_done",
                json!({"step": "2", "result": "pass", "summary": "ok", "pr_url": PR}),
            ),
        );
        env.runner.wait_idle().await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        assert!(t.question.is_none());
        let note =
            "comment: runner: agent reported with a question pending; question dropped: which db?";
        assert!(t.history.iter().any(|h| h.text == note), "{:#?}", t.history);
        assert!(answered(&t).is_empty());
    }

    /// With one slot: ticket A asks (giving its slot up), ticket B takes the slot and
    /// works on. Returns (env, a, b).
    async fn asking_beside_a_busy_run() -> (Env, String, String) {
        let env = setup(1);
        let a = queued(&env, Priority::Urgent, Context::Personal);
        let b = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        env.fake
            .sim()
            .replies(&a, vec![AutoReply::Ask("which db?".into())]);
        env.fake.sim().auto(&b, AutoReply::Hang);
        env.runner.tick().await;
        eventually(|| ticket(&env, &a).status == Status::NeedsYou).await;
        env.runner.tick().await;
        eventually(|| {
            env.state
                .get(&b)
                .and_then(|r| r.session)
                .is_some_and(|s| s.view.given.as_deref() == Some("2"))
        })
        .await;
        (env, a, b)
    }

    /// Ruling C15: an answer given through the API waits for a run slot before it is
    /// typed; once B's run ends, it is typed and A goes on.
    #[tokio::test(start_paused = true)]
    async fn an_api_answer_waits_for_a_run_slot_before_it_is_typed() {
        let (env, a, b) = asking_beside_a_busy_run().await;
        eventually(|| view_idle(&env, &a) == Some(true)).await;
        env.runner.answer(&a, "postgres").await.unwrap();
        tokio::time::sleep(Duration::from_secs(20)).await;
        assert!(env.fake.sim().typed(&a).is_empty(), "typed with no slot");
        assert_eq!(ticket(&env, &a).status, Status::NeedsYou);
        env.store
            .set_status(&b, Status::Backlog, None, "owner")
            .unwrap();
        eventually(|| ticket(&env, &a).status == Status::InReview).await;
        assert_eq!(env.fake.sim().typed(&a), ["postgres"]);
        assert_eq!(answered(&ticket(&env, &a)), ["answered: postgres"]);
    }

    /// An answer the owner types into the session is taken at once, slot or not (Claude
    /// is already working on it): the run does not stop following its session to wait
    /// for a slot, so the step's report is read and judged while B runs. Only its next
    /// step waits for a slot.
    #[tokio::test(start_paused = true)]
    async fn an_answer_typed_in_the_session_goes_on_without_waiting_for_a_slot() {
        let (env, a, b) = asking_beside_a_busy_run().await;
        env.fake.sim().owner_types(&a, "postgres");
        eventually(|| {
            ticket(&env, &a)
                .history
                .iter()
                .any(|h| h.text.contains("runner: agent: ") && h.text.contains(" turns, ~$"))
        })
        .await;
        assert_eq!(ticket(&env, &a).status, Status::Working);
        assert_eq!(ticket(&env, &b).status, Status::Working);
        env.store
            .set_status(&b, Status::Backlog, None, "owner")
            .unwrap();
        eventually(|| ticket(&env, &a).status == Status::InReview).await;
        assert_eq!(answered(&ticket(&env, &a)), ["answered: postgres"]);
    }

    #[tokio::test(start_paused = true)]
    async fn done_ticket_refuses_an_answer() {
        let env = setup(1);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        run_once(&env).await;
        assert_eq!(ticket(&env, &id).status, Status::InReview);
        env.store
            .set_status(&id, Status::Done, None, "owner")
            .unwrap();
        assert!(matches!(
            env.runner.answer(&id, "yes").await,
            Err(AnswerError::NotWaiting)
        ));
        assert!(env.fake.sim().typed(&id).is_empty());
    }
}

// ---- Steering, hand-back and "ask before each step" ----

mod steering {
    use super::*;
    use millhouse::runner::{HandBack, HandBackError};
    use millhouse::runner_state::{StepProgress, steering_line};
    use millhouse::session_ctl::NEXT_COMMAND_PLUGIN;

    const REVIEW: &str = "[[after]]\nname = \"review\"\ninstruction = \"Review the diff.\"\n";

    /// A runner whose playbook ends with a `review` instruction step (step 4).
    fn with_review() -> Env {
        let env = setup_full(1, PERSONAL, true, RunnerStatus::default(), POLL, |f, _| f);
        let dir = env.dir.path().join("playbooks");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("app.toml"), REVIEW).unwrap();
        env
    }

    fn line(kind: &str, fields: Value) -> Value {
        let mut l = json!({"v": 1, "at": "2026-11-26T10:00:00Z", "kind": kind});
        l.as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        l
    }

    fn ops(env: &Env, id: &str) -> Vec<String> {
        env.fake
            .sim()
            .controls(id)
            .iter()
            .map(|c| c["op"].as_str().unwrap().to_string())
            .collect()
    }

    fn ready(env: &Env, id: &str) -> Option<String> {
        env.status.step_of(id).and_then(|p| p.ready)
    }

    /// The session's view as the run record last saved it.
    fn view_idle(env: &Env, id: &str) -> Option<bool> {
        env.state
            .get(id)
            .and_then(|r| r.session)
            .map(|s| s.view.idle)
    }

    async fn polls(n: usize) {
        for _ in 0..n {
            tokio::time::sleep(POLL).await;
        }
    }

    /// A run whose agent step the owner steers before the agent reports: the session
    /// stops idle, steered, with `review` ready.
    async fn steered_at_review(env: &Env) -> String {
        let id = queued(env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        env.fake
            .sim()
            .replies(&id, vec![AutoReply::Steered(Box::new(done()))]);
        env.runner.tick().await;
        eventually(|| ready(env, &id).as_deref() == Some("review")).await;
        eventually(|| view_idle(env, &id) == Some(true)).await;
        id
    }

    #[test]
    fn steering_line_texts() {
        let p = |steering, held, ready: Option<&str>| StepProgress {
            step: "review".into(),
            index: 4,
            steering,
            held,
            ready: ready.map(String::from),
            ..Default::default()
        };
        assert_eq!(
            steering_line(&p(true, false, Some("run review"))).as_deref(),
            Some("◆ you're steering · step 4 ready: run review")
        );
        assert_eq!(
            steering_line(&p(true, true, None)).as_deref(),
            Some("◆ you're steering")
        );
        assert_eq!(
            steering_line(&p(false, true, Some("run review"))).as_deref(),
            Some("◆ step 4 ready: run review · /next to start it")
        );
        assert_eq!(steering_line(&p(false, true, None)), None);
        assert_eq!(steering_line(&p(false, false, Some("run review"))), None);
    }

    #[tokio::test(start_paused = true)]
    async fn a_prompt_event_during_a_step_pauses_the_next_give() {
        let env = with_review();
        let id = steered_at_review(&env).await;
        polls(20).await;
        // The next step is written, and waits: nothing typed, the Stop hook let Claude stop.
        let next = env
            .fake
            .sim()
            .controls(&id)
            .into_iter()
            .rfind(|c| c["op"] == "next")
            .unwrap();
        assert_eq!(next["step"], "4");
        assert!(
            !env.fake
                .sim()
                .typed(&id)
                .iter()
                .any(|t| t == NEXT_COMMAND_PLUGIN),
            "{:?}",
            env.fake.sim().typed(&id)
        );
        let p = env.status.step_of(&id).unwrap();
        assert!(p.steering && !p.held, "{p:?}");
        assert_eq!(p.ready.as_deref(), Some("review"));
        assert_eq!(
            steering_line(&p).as_deref(),
            Some("◆ you're steering · step 4 ready: review")
        );
        assert_eq!(ticket(&env, &id).status, Status::Working);
    }

    #[tokio::test(start_paused = true)]
    async fn hand_back_types_next_into_an_idle_session() {
        let env = with_review();
        let id = steered_at_review(&env).await;
        assert_eq!(env.runner.hand_back(&id).await, Ok(HandBack::Typed));
        env.runner.wait_idle().await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        assert_eq!(env.fake.sim().typed(&id), [NEXT_COMMAND_PLUGIN]);
        assert!(ops(&env, &id).contains(&"unsteer".to_string()));
        // No run follows the session any more; a done ticket is refused first.
        assert_eq!(
            env.runner.hand_back(&id).await,
            Err(HandBackError::NoSession)
        );
        env.store
            .set_status(&id, Status::Done, None, "owner")
            .unwrap();
        assert_eq!(env.runner.hand_back(&id).await, Err(HandBackError::Done));
    }

    /// The sim behind a gate: typing into the session is counted but Claude has not
    /// taken it yet (no event), and once armed, the next check of the event tail waits
    /// for `go` (after the run's read of an empty slice).
    struct Gate {
        fake: Arc<FakeTransport>,
        typed: Arc<AtomicUsize>,
        armed: Arc<std::sync::atomic::AtomicBool>,
        reached: Arc<tokio::sync::Notify>,
        go: Arc<tokio::sync::Notify>,
    }

    impl OshTransport for Gate {
        async fn call(&self, tool: &str, args: Value) -> Result<Value, OshError> {
            if tool == "sandbox_exec" && args["argv"][2] == millhouse::session_ctl::TYPE_SCRIPT {
                self.typed.fetch_add(1, Ordering::SeqCst);
                return Ok(json!({"exit_code": 0, "stdout": "", "stderr": ""}));
            }
            if tool == "job_status"
                && args["job"]
                    .as_str()
                    .is_some_and(|j| j.starts_with("events-"))
                && self.armed.swap(false, Ordering::SeqCst)
            {
                self.reached.notify_one();
                self.go.notified().await;
            }
            self.fake.call(tool, args).await
        }
    }

    #[tokio::test(start_paused = true)]
    async fn two_hand_backs_in_a_row_type_next_once() {
        let typed = Arc::new(AtomicUsize::new(0));
        let armed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let reached = Arc::new(tokio::sync::Notify::new());
        let go = Arc::new(tokio::sync::Notify::new());
        let (t, a, r, g) = (typed.clone(), armed.clone(), reached.clone(), go.clone());
        let env = setup_full(
            1,
            PERSONAL,
            true,
            RunnerStatus::default(),
            POLL,
            move |fake, _| Gate {
                fake,
                typed: t,
                armed: a,
                reached: r,
                go: g,
            },
        );
        let dir = env.dir.path().join("playbooks");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("app.toml"), REVIEW).unwrap();
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        env.fake
            .sim()
            .replies(&id, vec![AutoReply::Steered(Box::new(done()))]);
        env.runner.tick().await;
        let idle = || {
            env.state
                .get(&id)
                .and_then(|r| r.session)
                .is_some_and(|s| s.view.idle)
        };
        eventually(|| env.status.step_of(&id).and_then(|p| p.ready).as_deref() == Some("review"))
            .await;
        eventually(idle).await;
        polls(2).await;
        armed.store(true, Ordering::SeqCst);
        assert_eq!(env.runner.hand_back(&id).await, Ok(HandBack::Typed));
        // The run read the tail since (nothing yet): a second click finds it busy.
        reached.notified().await;
        assert_eq!(env.runner.hand_back(&id).await, Ok(HandBack::Cleared));
        go.notify_one();
        polls(10).await;
        assert_eq!(typed.load(Ordering::SeqCst), 1);
    }

    /// The owner steers a step whose nudge was spent, then hands it back: Claude is told
    /// to carry on with that step (mh.py `CARRY_ON`), not to stop, so its stop is no
    /// "stopped without reporting" and its report is judged.
    #[tokio::test(start_paused = true)]
    async fn a_mid_step_hand_back_after_the_nudge_carries_on_with_the_step() {
        let env = setup(1);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        // Silent: the nudge is spent; then a long turn the owner types into.
        env.fake
            .sim()
            .replies(&id, vec![AutoReply::Silent, AutoReply::Hang]);
        env.runner.tick().await;
        eventually(|| {
            env.state
                .get(&id)
                .and_then(|r| r.session)
                .is_some_and(|s| s.view.given.as_deref() == Some("2"))
        })
        .await;
        env.fake.sim().owner_types(&id, "look at the logs first");
        eventually(|| view_idle(&env, &id) == Some(true)).await;
        polls(2).await;
        assert_eq!(env.runner.hand_back(&id).await, Ok(HandBack::Typed));
        env.runner.wait_idle().await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    }

    #[tokio::test(start_paused = true)]
    async fn hand_back_while_busy_only_clears_steering() {
        let env = with_review();
        let id = steered_at_review(&env).await;
        // A turn Claude starts itself (a sub-agent reporting back): busy.
        env.fake.sim().emit(
            &id,
            line("prompt", json!({"steering": false, "answer": false})),
        );
        eventually(|| view_idle(&env, &id) == Some(false)).await;
        assert_eq!(env.runner.hand_back(&id).await, Ok(HandBack::Cleared));
        assert_eq!(ops(&env, &id).last().map(String::as_str), Some("unsteer"));
        polls(20).await;
        assert!(env.fake.sim().typed(&id).is_empty());
        // At its stop the waiting step is typed.
        env.fake.sim().emit(
            &id,
            line(
                "stop",
                json!({"reported": true, "nudged": false, "blocked": false}),
            ),
        );
        env.runner.wait_idle().await;
        assert_eq!(ticket(&env, &id).status, Status::InReview);
        assert_eq!(env.fake.sim().typed(&id), [NEXT_COMMAND_PLUGIN]);
    }

    #[tokio::test(start_paused = true)]
    async fn ask_before_holds_every_step_until_next() {
        let env = with_review();
        let id = queued(&env, Priority::Normal, Context::Personal);
        env.state
            .update_ticket(&id, |t| t.ask_before = true)
            .unwrap();
        script_run(&env.fake, done());
        env.runner.tick().await;
        // Started bare; idle once its start is read, and the agent step waits.
        eventually(|| ready(&env, &id).as_deref() == Some("agent")).await;
        eventually(|| view_idle(&env, &id) == Some(true)).await;
        polls(20).await;
        let starts = env.fake.sim().starts(&id);
        assert_eq!(starts.len(), 1);
        assert_ne!(starts[0].last().unwrap(), NEXT_COMMAND_PLUGIN);
        assert!(env.fake.sim().typed(&id).is_empty());
        let given = env
            .state
            .get(&id)
            .and_then(|r| r.session)
            .unwrap()
            .view
            .given;
        assert_eq!(given, None);
        let p = env.status.step_of(&id).unwrap();
        assert!(p.held && !p.steering, "{p:?}");
        assert_eq!(
            steering_line(&p).as_deref(),
            Some("◆ step 2 ready: agent · /next to start it")
        );
        assert_eq!(env.runner.hand_back(&id).await, Ok(HandBack::Typed));
        // The next step waits too, though the agent reported unsteered.
        eventually(|| ready(&env, &id).as_deref() == Some("review")).await;
        eventually(|| view_idle(&env, &id) == Some(true)).await;
        polls(20).await;
        assert_eq!(env.fake.sim().typed(&id), [NEXT_COMMAND_PLUGIN]);
        assert_eq!(ticket(&env, &id).status, Status::Working);
        assert_eq!(env.runner.hand_back(&id).await, Ok(HandBack::Typed));
        // The pull request step waits as well.
        eventually(|| ready(&env, &id).as_deref() == Some("pull request")).await;
        eventually(|| view_idle(&env, &id) == Some(true)).await;
        polls(20).await;
        assert_eq!(ticket(&env, &id).status, Status::Working);
        assert_eq!(env.runner.hand_back(&id).await, Ok(HandBack::Typed));
        env.runner.wait_idle().await;
        assert_eq!(ticket(&env, &id).status, Status::InReview);
        assert_eq!(
            env.fake.sim().typed(&id),
            [
                NEXT_COMMAND_PLUGIN,
                NEXT_COMMAND_PLUGIN,
                NEXT_COMMAND_PLUGIN
            ]
        );
        // `hold` right before each step written.
        let ops = ops(&env, &id);
        let nexts: Vec<usize> = (0..ops.len()).filter(|&i| ops[i] == "next").collect();
        assert_eq!(nexts.len(), 3, "{ops:?}");
        for i in nexts {
            assert_eq!(ops[i - 1], "hold", "{ops:?}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn set_ask_before_on_a_live_run_writes_the_marker() {
        let env = with_review();
        let id = steered_at_review(&env).await;
        env.runner.set_ask_before(&id, true).await.unwrap();
        assert!(env.state.ticket(&id).ask_before);
        assert_eq!(ops(&env, &id).last().map(String::as_str), Some("hold"));
        eventually(|| env.status.step_of(&id).is_some_and(|p| p.held)).await;
        env.runner.set_ask_before(&id, false).await.unwrap();
        assert!(!env.state.ticket(&id).ask_before);
        assert_eq!(ops(&env, &id).last().map(String::as_str), Some("release"));
        // Without a run, only the switch.
        let other = queued(&env, Priority::Low, Context::Personal);
        env.store
            .set_status(&other, Status::Backlog, None, "owner")
            .unwrap();
        env.runner.set_ask_before(&other, true).await.unwrap();
        assert!(env.state.ticket(&other).ask_before);
        assert!(env.fake.sim().controls(&other).is_empty());
        assert_eq!(env.runner.hand_back(&id).await, Ok(HandBack::Typed));
        env.runner.wait_idle().await;
        assert_eq!(ticket(&env, &id).status, Status::InReview);
    }

    #[tokio::test(start_paused = true)]
    async fn typing_waits_for_a_stop_after_the_last_prompt() {
        let env = setup(1);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        run_once(&env).await;
        assert_eq!(ticket(&env, &id).status, Status::InReview);
        env.fake.sim().finish(&id);
        // A prompt after the last stop (one Claude started itself): busy at the next run.
        env.fake.sim().emit(
            &id,
            line("prompt", json!({"steering": false, "answer": false})),
        );
        env.store
            .set_status(&id, Status::Backlog, None, "owner")
            .unwrap();
        env.store.queue(&id, "owner").unwrap();
        env.runner.tick().await;
        eventually(|| {
            env.fake
                .sim()
                .controls(&id)
                .iter()
                .filter(|c| c["op"] == "next")
                .count()
                == 2
        })
        .await;
        polls(20).await;
        assert!(env.fake.sim().typed(&id).is_empty());
        env.fake.sim().emit(
            &id,
            line(
                "stop",
                json!({"reported": false, "nudged": false, "blocked": false}),
            ),
        );
        env.runner.wait_idle().await;
        assert_eq!(ticket(&env, &id).status, Status::InReview);
        assert_eq!(env.fake.sim().typed(&id), [NEXT_COMMAND_PLUGIN]);
    }
}

mod budgets {
    use super::*;
    use millhouse::playbook::continue_prompt;
    use millhouse::session_ctl::NEXT_COMMAND_PLUGIN;

    const REVIEW: &str =
        "[[after]]\nname = \"review\"\ninstruction = \"Review the diff.\"\nmax_secs = 60\n";

    fn with_playbooks(files: &[(&str, &str)]) -> Env {
        let env = setup_full(1, PERSONAL, true, RunnerStatus::default(), POLL, |f, _| f);
        let dir = env.dir.path().join("playbooks");
        std::fs::create_dir_all(&dir).unwrap();
        for (name, text) in files {
            std::fs::write(dir.join(name), text).unwrap();
        }
        env
    }

    fn nexts(env: &Env, id: &str) -> Vec<Value> {
        env.fake
            .sim()
            .controls(id)
            .into_iter()
            .filter(|c| c["op"] == "next")
            .collect()
    }

    fn kills(env: &Env) -> usize {
        calls_of(&env.fake, "sandbox_exec")
            .into_iter()
            .filter(|c| c.to_string().contains("kill-session"))
            .count()
    }

    fn given_is(env: &Env, id: &str, step: &str) -> bool {
        env.state
            .get(id)
            .and_then(|r| r.session)
            .is_some_and(|s| s.view.given.as_deref() == Some(step))
    }

    /// The run has read the owner's typing into the session (and the stop after it).
    async fn steered(env: &Env, id: &str) {
        eventually(|| {
            env.state
                .get(id)
                .and_then(|r| r.session)
                .is_some_and(|s| s.view.steering && s.view.idle)
        })
        .await;
    }

    fn now() -> String {
        use time::format_description::well_known::Rfc3339;
        time::OffsetDateTime::now_utc()
            .replace_nanosecond(0)
            .unwrap()
            .format(&Rfc3339)
            .unwrap()
    }

    /// An `assistant` session line of one API message that cost `input` million input
    /// tokens of Sonnet 4.5 ($3 each).
    fn usage(msg: &str, at: &str, input: u64) -> String {
        json!({"type": "assistant", "timestamp": at, "message": {
            "id": msg, "model": "claude-sonnet-4-5",
            "usage": {"input_tokens": input * 1_000_000, "output_tokens": 0}}})
        .to_string()
    }

    fn notes(t: &Ticket, part: &str) -> Vec<String> {
        t.history
            .iter()
            .filter(|h| h.actor == "runner" && h.text.contains(part))
            .map(|h| h.text.clone())
            .collect()
    }

    fn the_note(t: &Ticket, part: &str) -> String {
        let n = notes(t, part);
        assert_eq!(n.len(), 1, "{part}: {:#?}", t.history);
        n[0].clone()
    }

    #[tokio::test(start_paused = true)]
    async fn max_secs_blocks_and_leaves_the_session() {
        let env = with_playbooks(&[("app.toml", REVIEW)]);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        env.fake.sim().replies(&id, vec![done(), AutoReply::Hang]);
        run_once(&env).await;
        let t = ticket(&env, &id);
        assert_eq!(blocked_reason(&t), "stage review ran out of time (60 s)");
        // Nothing was typed or killed, and no step was given again.
        assert!(env.fake.sim().typed(&id).is_empty());
        assert_eq!(kills(&env), 0);
        assert_eq!(env.fake.sim().starts(&id).len(), 1);
        assert_eq!(nexts(&env, &id).len(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn the_clock_stops_while_steering_or_asked() {
        // Steering: 200 s pass with a limit of 60.
        let env = with_playbooks(&[("app.toml", REVIEW)]);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        env.fake
            .sim()
            .replies(&id, vec![done(), AutoReply::Hang, done()]);
        env.runner.tick().await;
        eventually(|| nexts(&env, &id).len() == 2).await;
        tokio::time::sleep(Duration::from_secs(30)).await;
        env.fake.sim().owner_types(&id, "look at the diff first");
        tokio::time::sleep(Duration::from_secs(200)).await;
        assert_eq!(ticket(&env, &id).status, Status::Working);
        let secs = env.state.get(&id).unwrap().session.unwrap().step_secs;
        assert!((30..45).contains(&secs), "{secs}");
        env.runner.hand_back(&id).await.unwrap();
        env.runner.wait_idle().await;
        assert_eq!(ticket(&env, &id).status, Status::InReview);

        // Asked: the same.
        let env = with_playbooks(&[("app.toml", REVIEW)]);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        env.fake
            .sim()
            .replies(&id, vec![done(), AutoReply::Ask("which one?".into())]);
        env.runner.tick().await;
        eventually(|| ticket(&env, &id).status == Status::NeedsYou).await;
        tokio::time::sleep(Duration::from_secs(200)).await;
        assert_eq!(ticket(&env, &id).status, Status::NeedsYou);
        env.runner.answer(&id, "this one").await.unwrap();
        env.runner.wait_idle().await;
        assert_eq!(ticket(&env, &id).status, Status::InReview);
    }

    #[tokio::test(start_paused = true)]
    async fn step_budget_counts_usage_without_steering_turns() {
        let env = setup(1);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        env.fake.sim().replies(&id, vec![AutoReply::Hang, done()]);
        env.runner.tick().await;
        eventually(|| given_is(&env, &id, "2")).await;
        let (a, b) = (
            usage("m1", "2020-01-01T00:00:00Z", 1),
            usage("m2", &now(), 1),
        );
        env.fake.sim().session_file(&id, &[&a]);
        env.fake.sim().owner_types(&id, "wait");
        // The line written while the owner steers is not counted.
        env.fake.sim().session_file(&id, &[&a, &b]);
        steered(&env, &id).await;
        env.runner.hand_back(&id).await.unwrap();
        env.runner.wait_idle().await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        assert_eq!(
            the_note(&t, "runner: agent: "),
            "comment: runner: agent: 1 turns, ~$3.00 (estimate, with sub-agents)"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn each_prompt_step_saves_its_slice_of_the_session_file() {
        let env = with_playbooks(&[("app.toml", REVIEW)]);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        let text = |t: &str| {
            json!({"type": "assistant", "isSidechain": false, "timestamp": now(),
                "message": {"id": format!("m-{t}"), "model": "claude-sonnet-4-5",
                "content": [{"type": "text", "text": t}],
                "usage": {"input_tokens": 1, "output_tokens": 1}}})
            .to_string()
        };
        let (a, b, c) = (text("agent work"), text("review one"), text("review two"));
        let sim = env.fake.sim();
        sim.session_file(&id, &[&a]);
        sim.replies(&id, vec![done(), AutoReply::Hang, done()]);
        env.runner.tick().await;
        eventually(|| nexts(&env, &id).len() == 2).await;
        let ts = Transcripts::new(&env.dir.path().join(TRANSCRIPTS_HOME));
        let step_of = |name: &str| {
            ts.runs(&id).into_iter().next().and_then(|r| {
                r.steps
                    .into_iter()
                    .map(|s| (r.started.clone(), s))
                    .find(|(_, s)| s.name == name)
            })
        };
        eventually(|| step_of("agent").is_some()).await;
        // The review step began when the file held `a`: its slice is what follows.
        sim.session_file(&id, &[&a, &b, &c]);
        sim.owner_types(&id, "wait");
        steered(&env, &id).await;
        env.runner.hand_back(&id).await.unwrap();
        env.runner.wait_idle().await;
        assert_eq!(ticket(&env, &id).status, Status::InReview);
        let texts_of = |name: &str| {
            let (started, step) = step_of(name).unwrap_or_else(|| panic!("no {name} step"));
            assert_eq!(step.format, "session");
            let (events, _) = ts.read_page(&id, &started, &step.file, 0, 10).unwrap();
            let texts: Vec<_> = events
                .iter()
                .filter_map(|e| match e {
                    millhouse::live::Event::Text { text, .. } => Some(text.clone()),
                    _ => None,
                })
                .collect();
            (step.job, texts)
        };
        assert_eq!(
            texts_of("agent"),
            ("2".into(), vec!["agent work".to_string()])
        );
        let (job, texts) = texts_of("review");
        assert_ne!(job, "2");
        assert_eq!(texts, ["review one", "review two"]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_steps_copy_stops_where_the_step_ended() {
        let env = setup(1);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        let text = |t: &str| {
            json!({"type": "assistant", "isSidechain": false, "timestamp": now(),
                "message": {"id": format!("m-{t}"), "model": "claude-sonnet-4-5",
                "content": [{"type": "text", "text": t}],
                "usage": {"input_tokens": 1, "output_tokens": 1}}})
            .to_string()
        };
        let sim = env.fake.sim();
        sim.replies(&id, vec![AutoReply::Hang, done()]);
        env.runner.tick().await;
        eventually(|| given_is(&env, &id, "2")).await;
        let (mine, next) = (text("this step"), text("the next step"));
        sim.session_file(&id, &[&mine]);
        sim.owner_types(&id, "wait");
        steered(&env, &id).await;
        // The next step's first line is written right after the step's end is read.
        sim.grow_session_after_size_probe(&id, &[&next]);
        env.runner.hand_back(&id).await.unwrap();
        env.runner.wait_idle().await;
        let ts = Transcripts::new(&env.dir.path().join(TRANSCRIPTS_HOME));
        let runs = ts.runs(&id);
        let step = runs[0].steps.iter().find(|s| s.name == "agent").unwrap();
        let (events, _) = ts
            .read_page(&id, &runs[0].started, &step.file, 0, 10)
            .unwrap();
        let texts: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                millhouse::live::Event::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(texts, ["this step"]);
    }

    #[tokio::test(start_paused = true)]
    async fn sub_agent_files_are_tallied_with_their_own_offsets() {
        let env = setup(1);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        env.fake.sim().replies(&id, vec![AutoReply::Hang, done()]);
        env.runner.tick().await;
        eventually(|| given_is(&env, &id, "2")).await;
        let sim = env.fake.sim();
        sim.session_file(&id, &[&usage("m1", "2020-01-01T00:00:00Z", 1)]);
        let first = usage("s1", "2020-01-01T00:00:00Z", 1);
        sim.subagent_file(&id, "agent-a1.jsonl", &[&first]);
        sim.subagent_file(&id, "agent-a1.meta.json", &["{\"agentType\":\"x\"}"]);
        tokio::time::sleep(Duration::from_secs(35)).await;
        let offsets = |env: &Env| env.state.get(&id).unwrap().session.unwrap().tally_offsets;
        let got = offsets(&env);
        assert!(
            got.iter()
                .any(|(p, n)| p.ends_with("/subagents/agent-a1.jsonl")
                    && *n == first.len() as u64 + 1),
            "{got:?}"
        );
        assert!(!got.keys().any(|p| p.ends_with(".meta.json")), "{got:?}");
        // A second line, and the first again (the same message): counted once each.
        let second = usage("s2", "2020-01-01T00:00:00Z", 1);
        sim.subagent_file(&id, "agent-a1.jsonl", &[&first, &second, &first]);
        sim.owner_types(&id, "go on");
        steered(&env, &id).await;
        env.runner.hand_back(&id).await.unwrap();
        env.runner.wait_idle().await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        assert_eq!(
            the_note(&t, "runner: agent: "),
            "comment: runner: agent: 3 turns, ~$9.00 (estimate, with sub-agents)"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn budget_passed_blocks_and_gives_no_more_steps() {
        let env = with_playbooks(&[(
            "app.toml",
            "[budget]\nmax_usd = 1.0\n[[after]]\nname = \"review\"\ninstruction = \"Review.\"\n",
        )]);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        env.fake
            .sim()
            .session_file(&id, &[&usage("m1", "2020-01-01T00:00:00Z", 1)]);
        run_once(&env).await;
        let t = ticket(&env, &id);
        assert_eq!(
            blocked_reason(&t),
            "agent hit its budget (~$3.00, estimate)"
        );
        assert_eq!(nexts(&env, &id).len(), 1);
        assert!(env.fake.sim().typed(&id).is_empty());
        assert_eq!(kills(&env), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn usage_limit_pauses_the_context_then_gives_the_step_again() {
        let env = setup(1);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        env.fake.sim().replies(
            &id,
            vec![AutoReply::ApiError(json!({"error": "rate_limit"})), done()],
        );
        run_once(&env).await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        assert!(notes(&t, "Claude usage limit reached; waiting until").len() == 1);
        let n = nexts(&env, &id);
        assert_eq!(n.len(), 3, "{n:?}");
        assert!(
            n[0]["prompt"]
                .as_str()
                .unwrap()
                .contains("Millhouse step 2")
        );
        assert_eq!(n[2]["kind"], "pull_request");
        assert_eq!(n[1]["step"], "2");
        assert_eq!(n[1]["prompt"], continue_prompt("2"));
        // The session was started once; the step is given again with `/next`.
        assert_eq!(env.fake.sim().starts(&id).len(), 1);
        assert_eq!(env.fake.sim().typed(&id), [NEXT_COMMAND_PLUGIN]);
    }

    #[tokio::test(start_paused = true)]
    async fn an_api_error_that_is_no_limit_waits_for_the_owner() {
        let env = setup(1);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        env.fake.sim().replies(
            &id,
            vec![AutoReply::ApiError(json!({"error": "model_not_found"}))],
        );
        env.runner.tick().await;
        eventually(|| !notes(&ticket(&env, &id), "Claude API error").is_empty()).await;
        assert_eq!(
            the_note(&ticket(&env, &id), "Claude API error"),
            "comment: runner: agent: Claude API error, the step waits for the owner"
        );
        tokio::time::sleep(Duration::from_secs(120)).await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::Working);
        assert_eq!(notes(&t, "Claude API error").len(), 1);
        assert_eq!(nexts(&env, &id).len(), 1);
        assert!(env.fake.sim().typed(&id).is_empty());
        // The owner hands back: the agent is nudged and reports.
        env.runner.hand_back(&id).await.unwrap();
        env.runner.wait_idle().await;
        assert_eq!(ticket(&env, &id).status, Status::InReview);
    }

    #[tokio::test(start_paused = true)]
    async fn spent_usd_reaches_the_run_budget_check() {
        let env = with_playbooks(&[(
            "app.toml",
            "[budget]\nrun_max_usd = 1.0\n[roadblock]\nattempts = 2\n",
        )]);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        env.fake
            .sim()
            .replies(&id, vec![AutoReply::Fail("nope".into()), done()]);
        env.fake
            .sim()
            .session_file(&id, &[&usage("m1", "2020-01-01T00:00:00Z", 1)]);
        run_once(&env).await;
        let t = ticket(&env, &id);
        assert!(
            blocked_reason(&t).starts_with("run budget used (~$3.00 of $1.00, estimate): "),
            "{:#?}",
            t.history
        );
        assert_eq!(nexts(&env, &id).len(), 1);
    }
}

// ---- Restart recovery of interactive sessions ----

mod restart {
    use super::*;
    use millhouse::runner::LOST_RUN as LOST_RUN_TEXT;
    use millhouse::session_ctl::{MH_PATH, NEXT_COMMAND, NEXT_COMMAND_PLUGIN};
    use std::sync::Mutex;

    type When = Box<dyn Fn() -> bool + Send + Sync>;

    /// The first runner's osh. Once `when` holds (looked at on each call), that call and
    /// every later one hang: the runner process is gone, its last saves on disk.
    struct Frozen {
        fake: Arc<FakeTransport>,
        when: Arc<Mutex<Option<When>>>,
        gone: Arc<AtomicBool>,
    }

    impl OshTransport for Frozen {
        async fn call(&self, tool: &str, args: Value) -> Result<Value, OshError> {
            let now = self.when.lock().unwrap().as_ref().is_some_and(|f| f());
            if now || self.gone.load(Ordering::SeqCst) {
                self.gone.store(true, Ordering::SeqCst);
                std::future::pending::<()>().await;
            }
            self.fake.call(tool, args).await
        }
    }

    struct Down {
        env: Env<Frozen>,
        when: Arc<Mutex<Option<When>>>,
        gone: Arc<AtomicBool>,
    }

    impl Down {
        /// The first runner goes away at its next osh call once `f` holds.
        fn when(&self, f: impl Fn() -> bool + Send + Sync + 'static) {
            *self.when.lock().unwrap() = Some(Box::new(f));
        }

        /// The first runner goes away at its next osh call; once it is gone.
        async fn now(&self) {
            self.when(|| true);
            self.went().await;
        }

        async fn went(&self) {
            eventually(|| self.gone.load(Ordering::SeqCst)).await;
        }
    }

    /// A runner whose playbooks are `files`, which a restart can stop.
    fn down(files: &[(&str, &str)]) -> Down {
        let when: Arc<Mutex<Option<When>>> = Arc::default();
        let gone = Arc::new(AtomicBool::new(false));
        let (w, g) = (when.clone(), gone.clone());
        let env = setup_full(
            1,
            PERSONAL,
            true,
            RunnerStatus::default(),
            POLL,
            |fake, _| Frozen {
                fake,
                when: w,
                gone: g,
            },
        );
        let dir = env.dir.path().join("playbooks");
        std::fs::create_dir_all(&dir).unwrap();
        for (name, text) in files {
            std::fs::write(dir.join(name), text).unwrap();
        }
        Down { env, when, gone }
    }

    /// A second runner over the same store, state file and sandbox: the restarted process.
    fn restarted<T: OshTransport>(env: &Env<T>) -> (Runner<Arc<FakeTransport>>, RunnerState) {
        let state = RunnerState::open(env.dir.path().join("runner-state.json")).unwrap();
        let runner = Runner::new_with(
            env.store.clone(),
            OshClient::new(env.fake.clone()),
            env.cfg.clone(),
            state.clone(),
            POLL,
            RunnerExtras {
                status: RunnerStatus::default(),
                playbooks_dir: Some(env.dir.path().join("playbooks")),
                projects_dir: Some(env.dir.path().join("projects")),
                ..Default::default()
            },
        );
        (runner, state)
    }

    fn line(kind: &str, fields: Value) -> Value {
        let mut l = json!({"v": 1, "at": "2026-11-26T10:00:00Z", "kind": kind});
        l.as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        l
    }

    fn passed(step: &str) -> Value {
        line(
            "step_done",
            json!({"step": step, "result": "pass", "summary": "ok", "pr_url": PR}),
        )
    }

    /// The steps written as waiting (`next.json`), by step ID.
    fn nexts<T: OshTransport>(env: &Env<T>, id: &str) -> Vec<String> {
        env.fake
            .sim()
            .controls(id)
            .into_iter()
            .filter(|c| c["op"] == "next")
            .map(|c| c["step"].as_str().unwrap().to_string())
            .collect()
    }

    /// Every line of the ticket's event file.
    async fn events<T: OshTransport>(env: &Env<T>, id: &str) -> Vec<Value> {
        let path = format!("{}/events.jsonl", files(id).dir);
        let argv = json!(["python3", MH_PATH, "slice", path, "0", "10000000"]);
        let r = env
            .fake
            .call("sandbox_exec", json!({"name": "mh-p-app", "argv": argv}))
            .await
            .unwrap();
        r["stdout"]
            .as_str()
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap())
            .filter(|v| v.get("kind").is_some())
            .collect()
    }

    /// How often step `step` was given to the session.
    async fn gives<T: OshTransport>(env: &Env<T>, id: &str, step: &str) -> usize {
        events(env, id)
            .await
            .iter()
            .filter(|e| e["kind"] == "given" && e["step"] == step)
            .count()
    }

    /// The history entries that contain `text`.
    fn entries(t: &Ticket, text: &str) -> usize {
        t.history.iter().filter(|h| h.text.contains(text)).count()
    }

    /// The ticket's first prompt step has been given (and its events read).
    async fn given<T: OshTransport>(env: &Env<T>, id: &str) {
        env.runner.tick().await;
        eventually(|| {
            env.state
                .get(id)
                .and_then(|r| r.session)
                .is_some_and(|s| s.view.given.is_some())
        })
        .await;
    }

    fn offset<T: OshTransport>(env: &Env<T>, id: &str) -> u64 {
        env.state
            .get(id)
            .and_then(|r| r.session)
            .map_or(0, |s| s.events_offset)
    }

    #[tokio::test(start_paused = true)]
    async fn restart_mid_step_follows_events_from_the_saved_offset() {
        let d = down(&[]);
        let env = &d.env;
        let id = queued(env, Priority::Normal, Context::Personal);
        script_run(&env.fake, AutoReply::Hang);
        given(env, &id).await;
        // A bad line read (and saved past) before the restart is never read again.
        let at = offset(env, &id);
        env.fake.sim().emit(
            &id,
            line("step_done", json!({"step": "2", "result": "maybe"})),
        );
        eventually(|| offset(env, &id) > at).await;
        d.now().await;
        // The agent reports while millhouse is down, and its turn stops; the pull request
        // step passes.
        env.fake.sim().emit(&id, passed("2"));
        env.fake.sim().emit(
            &id,
            line(
                "stop",
                json!({"reported": true, "nudged": false, "blocked": false}),
            ),
        );
        env.fake.sim().auto(&id, done());
        let (runner, state) = restarted(env);
        runner.resume().await;
        runner.wait_idle().await;
        let t = ticket(env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        assert_eq!(entries(&t, "runner: bad session event: "), 1);
        // The step was neither given again nor its session started again.
        assert_eq!(nexts(env, &id), ["2", "4"]);
        assert_eq!(env.fake.sim().starts(&id).len(), 1);
        // Only `/next`, for the pull request step into the idle session.
        assert_eq!(env.fake.sim().typed(&id), [NEXT_COMMAND_PLUGIN]);
        assert!(state.all().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn restart_after_report_judges_it_once() {
        let d = down(&[]);
        let env = &d.env;
        let id = queued(env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        // Gone right after the report was saved, before it was judged.
        let (state, id2) = (env.state.clone(), id.clone());
        d.when(move || {
            state
                .get(&id2)
                .and_then(|r| r.session)
                .is_some_and(|s| s.view.report.is_some())
        });
        env.runner.tick().await;
        d.went().await;
        assert_eq!(entries(&ticket(env, &id), "turns, ~$"), 0);
        let (runner, _) = restarted(env);
        runner.resume().await;
        runner.wait_idle().await;
        let t = ticket(env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        assert_eq!(entries(&t, "→ in_review"), 1, "{:#?}", t.history);
        assert_eq!(entries(&t, "runner: agent: "), 1, "{:#?}", t.history);
        // The agent, then the pull request step.
        assert_eq!(nexts(env, &id), ["2", "4"]);
        assert_eq!(gives(env, &id, "2").await, 1);
    }

    #[tokio::test(start_paused = true)]
    async fn restart_with_next_written_types_next_once() {
        let d = down(&[(
            "app.toml",
            "[[after]]\nname = \"review\"\ninstruction = \"Review the diff.\"\n",
        )]);
        let env = &d.env;
        let id = queued(env, Priority::Normal, Context::Personal);
        script_run(&env.fake, AutoReply::Hang);
        given(env, &id).await;
        // Gone once the review step waits in `next.json`, before `/next` is typed.
        let (fake, id2) = (env.fake.clone(), id.clone());
        d.when(move || {
            fake.sim()
                .controls(&id2)
                .iter()
                .any(|c| c["op"] == "next" && c["step"] == "4")
        });
        // The agent reports and its turn stops: the session is idle.
        env.fake.sim().emit(&id, passed("2"));
        env.fake.sim().emit(
            &id,
            line(
                "stop",
                json!({"reported": true, "nudged": false, "blocked": false}),
            ),
        );
        d.went().await;
        assert!(env.fake.sim().typed(&id).is_empty());
        env.fake.sim().auto(&id, done());
        let (runner, _) = restarted(env);
        runner.resume().await;
        runner.wait_idle().await;
        let t = ticket(env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        assert_eq!(env.fake.sim().typed(&id), [NEXT_COMMAND_PLUGIN]);
        assert_eq!(gives(env, &id, "4").await, 1);
        assert_eq!(entries(&t, "runner: review: "), 1, "{:#?}", t.history);
    }

    #[tokio::test(start_paused = true)]
    async fn a_step_taken_while_millhouse_was_down_is_not_given_again() {
        let d = down(&[(
            "app.toml",
            "[[after]]\nname = \"review\"\ninstruction = \"Review the diff.\"\n",
        )]);
        let env = &d.env;
        let id = queued(env, Priority::Normal, Context::Personal);
        script_run(&env.fake, AutoReply::Hang);
        given(env, &id).await;
        let (fake, id2) = (env.fake.clone(), id.clone());
        d.when(move || {
            fake.sim()
                .controls(&id2)
                .iter()
                .any(|c| c["op"] == "next" && c["step"] == "4")
        });
        env.fake.sim().emit(&id, passed("2"));
        env.fake.sim().emit(
            &id,
            line(
                "stop",
                json!({"reported": true, "nudged": false, "blocked": false}),
            ),
        );
        d.went().await;
        // The owner types `/next` while millhouse is down: the review step is taken and
        // reported, and none of it has been read.
        env.fake.sim().auto(&id, done());
        env.fake.sim().owner_types(&id, NEXT_COMMAND);
        let (runner, _) = restarted(env);
        runner.resume().await;
        runner.wait_idle().await;
        let t = ticket(env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        assert_eq!(nexts(env, &id), ["2", "4", "5"]);
        assert_eq!(gives(env, &id, "4").await, 1);
        assert!(env.fake.sim().typed(&id).is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn gone_session_is_resumed_and_the_step_given_again() {
        let d = down(&[]);
        let env = &d.env;
        let id = queued(env, Priority::Normal, Context::Personal);
        script_run(&env.fake, AutoReply::Hang);
        given(env, &id).await;
        d.now().await;
        // The sandbox restarted too: tmux is gone, mid-step.
        env.fake.sim().kill(&id);
        env.fake.sim().auto(&id, done());
        let (runner, _) = restarted(env);
        runner.resume().await;
        runner.wait_idle().await;
        let t = ticket(env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        let starts = env.fake.sim().starts(&id);
        assert_eq!(starts.len(), 2, "{starts:?}");
        assert_eq!(starts[0][4], "new");
        assert_eq!(
            (&starts[1][3], starts[1][4].as_str()),
            (&starts[0][3], "resume")
        );
        assert_eq!(starts[1].last().unwrap(), NEXT_COMMAND_PLUGIN);
        assert_eq!(nexts(env, &id), ["2", "2", "4"]);
        assert_eq!(gives(env, &id, "2").await, 2);
    }

    #[tokio::test(start_paused = true)]
    async fn a_session_gone_mid_step_while_millhouse_runs_is_resumed_and_given_again() {
        let env = setup(1);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, AutoReply::Hang);
        given(&env, &id).await;
        // The sandbox restarts: tmux goes mid-step, the server stays up.
        env.fake.sim().kill(&id);
        env.fake.sim().auto(&id, done());
        env.runner.wait_idle().await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        let starts = env.fake.sim().starts(&id);
        assert_eq!(starts.len(), 2, "{starts:?}");
        assert_eq!(starts[0][4], "new");
        assert_eq!(
            (&starts[1][3], starts[1][4].as_str()),
            (&starts[0][3], "resume")
        );
        assert_eq!(starts[1].last().unwrap(), NEXT_COMMAND_PLUGIN);
        assert_eq!(nexts(&env, &id), ["2", "2", "4"]);
        assert_eq!(gives(&env, &id, "2").await, 2);
    }

    #[tokio::test(start_paused = true)]
    async fn restart_after_a_middle_step_was_judged_judges_it_once() {
        let d = down(&[(
            "app.toml",
            "[[after]]\nname = \"review\"\ninstruction = \"Review the diff.\"\n",
        )]);
        let env = &d.env;
        let id = queued(env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        // Gone at the first osh call once the agent step's usage note is written.
        let (store, id2) = (env.store.clone(), id.clone());
        d.when(move || entries(&store.get(&id2).unwrap(), "runner: agent: ") > 0);
        env.runner.tick().await;
        d.went().await;
        let (runner, _) = restarted(env);
        runner.resume().await;
        runner.wait_idle().await;
        let t = ticket(env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        assert_eq!(entries(&t, "runner: agent: "), 1, "{:#?}", t.history);
        assert_eq!(entries(&t, "runner: review: "), 1, "{:#?}", t.history);
        assert_eq!(entries(&t, "→ in_review"), 1, "{:#?}", t.history);
        assert_eq!(gives(env, &id, "2").await, 1);
        assert_eq!(gives(env, &id, "4").await, 1);
    }

    #[tokio::test(start_paused = true)]
    async fn restart_in_a_usage_limit_pause_gives_the_step_again_with_the_short_prompt() {
        use millhouse::playbook::continue_prompt;
        let d = down(&[]);
        let env = &d.env;
        let id = queued(env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        env.fake.sim().replies(
            &id,
            vec![AutoReply::ApiError(json!({"error": "rate_limit"})), done()],
        );
        let (state, id2) = (env.state.clone(), id.clone());
        d.when(move || {
            state
                .get(&id2)
                .and_then(|r| r.session)
                .is_some_and(|s| s.view.api_error.is_some())
        });
        env.runner.tick().await;
        d.went().await;
        let (runner, _) = restarted(env);
        runner.resume().await;
        runner.wait_idle().await;
        let t = ticket(env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        let n: Vec<Value> = env
            .fake
            .sim()
            .controls(&id)
            .into_iter()
            .filter(|c| c["op"] == "next")
            .collect();
        assert_eq!(n.len(), 3, "{n:?}");
        assert_eq!(n[1]["step"], "2");
        assert_eq!(n[1]["prompt"], continue_prompt("2"));
        assert_eq!(n[2]["kind"], "pull_request");
    }

    #[tokio::test(start_paused = true)]
    async fn a_record_from_the_headless_runner_is_blocked_as_lost() {
        let env = setup(1);
        let id = queued(&env, Priority::Normal, Context::Personal);
        env.store
            .set_status(&id, Status::Working, Some("runner: started"), "runner")
            .unwrap();
        let mut plan = millhouse::playbook::build_plan(
            &Default::default(),
            &ticket(&env, &id),
            "https://example.com/app.git",
            "app",
            &AttachmentNote::None,
            None,
            "20261124T100000".into(),
        );
        // Saved before sessions: the agent step was a `claude -p` job.
        plan.interactive = false;
        plan.index = 1;
        plan.steps[1].action = Action::Exec {
            argv: vec!["claude".into(), "-p".into()],
            verdict: false,
        };
        assert!(plan.steps[1].claude);
        env.state
            .put(RunRecord {
                ticket: id.clone(),
                sandbox: sandbox_of(&id),
                stage: "agent".into(),
                job: Some("j-agent".into()),
                plan: Some(plan),
                asked: None,
                session: None,
            })
            .unwrap();
        env.fake.script("job_cancel", vec![Ok(json!({}))]);
        env.runner.resume().await;
        env.runner.wait_idle().await;
        assert_eq!(
            blocked_reason(&ticket(&env, &id)),
            format!(
                "{LOST_RUN_TEXT} (stage agent): millhouse was upgraded while the step ran; queue the ticket again"
            )
        );
        assert!(env.state.all().is_empty());
        assert!(calls_of(&env.fake, "job_status").is_empty());
        assert_eq!(
            calls_of(&env.fake, "job_cancel"),
            [json!({"job": "j-agent"})]
        );
    }

    /// A ticket whose agent asked "which db?"; the first runner is gone, the ticket
    /// `needs_you`.
    async fn asked_and_gone(d: &Down) -> String {
        let env = &d.env;
        let id = queued(env, Priority::Normal, Context::Personal);
        script_run(&env.fake, AutoReply::Ask("which db?".into()));
        env.runner.tick().await;
        eventually(|| {
            env.store.get(&id).unwrap().status == Status::NeedsYou
                && env.state.get(&id).is_some_and(|r| r.asked.is_some())
        })
        .await;
        d.now().await;
        env.fake.sim().auto(&id, done());
        id
    }

    #[tokio::test(start_paused = true)]
    async fn restart_while_asked_keeps_the_ticket_needs_you() {
        let d = down(&[]);
        let env = &d.env;
        let id = asked_and_gone(&d).await;
        let (runner, state) = restarted(env);
        runner.resume().await;
        tokio::time::sleep(Duration::from_secs(5)).await;
        let t = ticket(env, &id);
        assert_eq!(t.status, Status::NeedsYou, "{:#?}", t.history);
        let rec = state.get(&id).expect("the record stays");
        assert_eq!(rec.asked.unwrap().job, "2");
        assert!(env.fake.sim().typed(&id).is_empty());
        // The answer, given after the restart, is typed into the session once.
        runner.answer(&id, "postgres").await.unwrap();
        runner.wait_idle().await;
        let t = ticket(env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        assert_eq!(env.fake.sim().typed(&id)[0], "postgres");
        assert_eq!(nexts(env, &id), ["2", "4"]);
    }

    #[tokio::test(start_paused = true)]
    async fn an_answer_saved_before_a_restart_is_typed_once() {
        let d = down(&[]);
        let env = &d.env;
        let id = asked_and_gone(&d).await;
        // Saved on the record by the first runner, never typed by it.
        env.runner.answer(&id, "postgres").await.unwrap();
        let (runner, _) = restarted(env);
        runner.resume().await;
        runner.wait_idle().await;
        let t = ticket(env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        assert_eq!(env.fake.sim().typed(&id), ["postgres"]);
        assert_eq!(entries(&t, "answered: postgres"), 1, "{:#?}", t.history);
    }

    #[tokio::test(start_paused = true)]
    async fn an_answer_the_owner_typed_while_millhouse_was_down_is_the_only_one() {
        let d = down(&[]);
        let env = &d.env;
        let id = asked_and_gone(&d).await;
        env.runner.answer(&id, "postgres").await.unwrap();
        env.fake.sim().owner_types(&id, "mysql");
        let (runner, _) = restarted(env);
        runner.resume().await;
        runner.wait_idle().await;
        let t = ticket(env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        assert!(env.fake.sim().typed(&id).is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_message_held_while_millhouse_was_down_is_typed_once() {
        let d = down(&[]);
        let env = &d.env;
        let id = queued(env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        env.fake.sim().replies(&id, vec![AutoReply::Hang]);
        given(env, &id).await;
        d.now().await;
        let (runner, _) = restarted(env);
        // Routed by the new runner before it resumes the run.
        assert_eq!(runner.message(&id, say("try v2")).await, Ok(Sent::Held));
        runner.resume().await;
        for _ in 0..20 {
            tokio::time::sleep(POLL).await;
        }
        // The resumed run holds the session for it.
        let ops: Vec<Value> = env.fake.sim().controls(&id);
        assert_eq!(ops.last().unwrap()["op"], "steer", "{ops:?}");
        assert!(env.fake.sim().typed(&id).is_empty());
        env.fake.sim().emit(
            &id,
            line(
                "stop",
                json!({"reported": false, "nudged": false, "blocked": false}),
            ),
        );
        eventually(|| !env.fake.sim().typed(&id).is_empty()).await;
        for _ in 0..20 {
            tokio::time::sleep(POLL).await;
        }
        assert_eq!(env.fake.sim().typed(&id), ["try v2"]);
        assert!(state_queue_empty(env, &id));
        env.store
            .set_status(&id, Status::Backlog, None, "owner")
            .unwrap();
        bounded(runner.wait_idle()).await;
    }

    #[tokio::test(start_paused = true)]
    async fn held_messages_of_a_ticket_with_no_run_are_typed_after_a_restart() {
        let d = down(&[]);
        let env = &d.env;
        let id = after_a_run(env, Status::InReview);
        assert_eq!(
            env.runner.message(&id, quick("hello")).await,
            Ok(Sent::Sent)
        );
        env.fake.sim().emit(
            &id,
            line("prompt", json!({"steering": true, "answer": false})),
        );
        assert_eq!(env.runner.message(&id, quick("more")).await, Ok(Sent::Held));
        d.now().await;
        let (runner, _) = restarted(env);
        runner.resume().await;
        env.fake.sim().emit(
            &id,
            line(
                "stop",
                json!({"reported": false, "nudged": false, "blocked": false}),
            ),
        );
        bounded(runner.wait_idle()).await;
        assert_eq!(env.fake.sim().typed(&id), ["hello", "more"]);
        assert!(state_queue_empty(env, &id));
    }

    fn state_queue_empty<T: OshTransport>(env: &Env<T>, id: &str) -> bool {
        RunnerState::open(env.dir.path().join("runner-state.json"))
            .unwrap()
            .ticket(id)
            .queue
            .is_empty()
    }

    #[tokio::test]
    async fn done_ticket_cleanup_kills_its_session() {
        let env = setup(1);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        run_once(&env).await;
        assert_eq!(ticket(&env, &id).status, Status::InReview);
        assert!(env.state.ticket(&id).session.is_some());
        env.store
            .set_status(&id, Status::Done, None, "owner")
            .unwrap();
        env.fake
            .script("sandbox_list", vec![Ok(json!([{"name": "mh-p-app"}]))]);
        env.fake.script(
            "sandbox_exec",
            vec![Ok(json!({"exit_code": 0, "stdout": "", "stderr": ""}))],
        );
        run_once(&env).await;
        let cleanups: Vec<Value> = calls_of(&env.fake, "sandbox_exec")
            .into_iter()
            .filter(|a| a["argv"][2] == millhouse::playbook::CLEANUP_SCRIPT)
            .collect();
        assert_eq!(cleanups.len(), 1);
        // The script kills the tmux session named by its last argument, the flat name.
        let argv = cleanups[0]["argv"].as_array().unwrap();
        assert_eq!(argv.last().unwrap(), &json!(flat(&id)));
        assert!(millhouse::playbook::CLEANUP_SCRIPT.contains("tmux kill-session -t \"=$4\""));
        assert_eq!(env.state.ticket(&id), TicketState::default());
    }

    /// The pull request step given, then millhouse restarts: the step is neither given
    /// nor typed again, and its report (made while millhouse was down, or after it came
    /// back) ends the run in review once.
    #[tokio::test(start_paused = true)]
    async fn restart_mid_pull_request_step_takes_its_report_once() {
        for reported_while_down in [true, false] {
            let d = down(&[]);
            let env = &d.env;
            let id = queued(env, Priority::Normal, Context::Personal);
            script_run(&env.fake, done());
            // The agent passes; the pull request step runs long.
            env.fake
                .sim()
                .replies(&id, vec![AutoReply::Done(None), AutoReply::Hang]);
            env.runner.tick().await;
            let (state, id2) = (env.state.clone(), id.clone());
            eventually(move || {
                state
                    .get(&id2)
                    .and_then(|r| r.session)
                    .is_some_and(|s| s.view.given.as_deref() == Some("4"))
            })
            .await;
            d.now().await;
            let report = || {
                env.fake.sim().emit(&id, passed("4"));
                env.fake.sim().emit(
                    &id,
                    line(
                        "stop",
                        json!({"reported": true, "nudged": false, "blocked": false}),
                    ),
                );
            };
            if reported_while_down {
                report();
            }
            let (runner, state) = restarted(env);
            runner.resume().await;
            if !reported_while_down {
                for _ in 0..20 {
                    tokio::time::sleep(POLL).await;
                }
                assert_eq!(nexts(env, &id), ["2", "4"]);
                report();
            }
            runner.wait_idle().await;
            let t = ticket(env, &id);
            assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
            assert_eq!(t.pr_url.as_deref(), Some(PR));
            assert_eq!(entries(&t, "→ in_review"), 1, "{:#?}", t.history);
            assert_eq!(nexts(env, &id), ["2", "4"]);
            assert_eq!(gives(env, &id, "4").await, 1);
            assert_eq!(env.fake.sim().starts(&id).len(), 1);
            // The agent step went in as the start's first prompt, the pull request step
            // at its stop: nothing typed, before or after the restart.
            assert!(
                env.fake.sim().typed(&id).is_empty(),
                "{:?}",
                env.fake.sim().typed(&id)
            );
            assert!(state.all().is_empty());
        }
    }

    /// A ticket that went to review, its session alive and idle, queued again.
    async fn requeued(env: &Env) -> String {
        let id = queued(env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        run_once(env).await;
        assert_eq!(ticket(env, &id).status, Status::InReview);
        env.fake.sim().finish(&id);
        env.store
            .set_status(&id, Status::Backlog, None, "owner")
            .unwrap();
        env.store.queue(&id, "owner").unwrap();
        id
    }

    /// Each `session_start` (`start <source>`) and `given` (`given <step>`), in order.
    async fn starts_and_gives<T: OshTransport>(env: &Env<T>, id: &str) -> Vec<String> {
        events(env, id)
            .await
            .iter()
            .filter_map(|e| match e["kind"].as_str() {
                Some("session_start") => Some(format!("start {}", e["source"].as_str()?)),
                Some("given") => Some(format!("given {}", e["step"].as_str()?)),
                _ => None,
            })
            .collect()
    }

    /// A session alive since before an upgrade runs the old reporter (`mh.py mcp` keeps
    /// the code it loaded): it is resumed, same conversation, before it is given a step.
    #[tokio::test(start_paused = true)]
    async fn a_live_session_with_an_old_reporter_is_resumed_before_its_next_step() {
        // A reporter from before versions writes none.
        for old in [None, Some("1")] {
            let env = setup(1);
            let id = requeued(&env).await;
            let uuid = env.fake.sim().starts(&id)[0][3].clone();
            env.fake.sim().reporter(&id, old);
            run_once(&env).await;
            let t = ticket(&env, &id);
            assert_eq!(t.status, Status::InReview, "{old:?}: {:#?}", t.history);
            assert_eq!(env.fake.sim().kills(&id), 1, "{old:?}");
            let starts = env.fake.sim().starts(&id);
            assert_eq!(starts.len(), 2, "{starts:?}");
            assert_eq!((&starts[1][3], starts[1][4].as_str()), (&uuid, "resume"));
            assert_eq!(starts[1].last().unwrap(), NEXT_COMMAND_PLUGIN);
            // Nothing typed into the old session; the resumed one takes the agent step.
            assert!(
                !env.fake
                    .sim()
                    .typed(&id)
                    .iter()
                    .any(|t| t == NEXT_COMMAND_PLUGIN),
                "{:?}",
                env.fake.sim().typed(&id)
            );
            let order = starts_and_gives(&env, &id).await;
            assert_eq!(order[..2], ["start resume", "given 2"], "{order:?}");
            assert_eq!(gives(&env, &id, "2").await, 1);
            assert!(
                t.history
                    .iter()
                    .any(|h| h.text.contains("resumed to load millhouse's new reporter")),
                "{:#?}",
                t.history
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_live_session_with_the_current_reporter_is_reused_untouched() {
        let env = setup(1);
        let id = requeued(&env).await;
        run_once(&env).await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        assert_eq!(env.fake.sim().kills(&id), 0);
        assert_eq!(env.fake.sim().starts(&id).len(), 1);
        assert_eq!(env.fake.sim().typed(&id), [NEXT_COMMAND_PLUGIN]);
        assert_eq!(starts_and_gives(&env, &id).await, ["given 2", "given 4"]);
    }

    fn idle_stop() -> Value {
        line(
            "stop",
            json!({"reported": false, "nudged": false, "blocked": false}),
        )
    }

    /// `requeued`, its live session from before an upgrade (no reporter version) and busy
    /// with a turn of its own when the run starts, "ask before each step" as `ask`. Once
    /// the run's agent step is due (withheld for the restart), with no restart yet.
    async fn requeued_old_busy(env: &Env, ask: bool) -> String {
        let id = requeued(env).await;
        env.fake.sim().reporter(&id, None);
        if ask {
            env.runner.set_ask_before(&id, true).await.unwrap();
        }
        env.fake.sim().emit(
            &id,
            line("prompt", json!({"steering": false, "answer": false})),
        );
        env.runner.tick().await;
        eventually(|| env.status.step_of(&id).is_some_and(|p| p.step == "agent")).await;
        polls(20).await;
        assert_eq!(env.fake.sim().kills(&id), 0);
        id
    }

    async fn polls(n: usize) {
        for _ in 0..n {
            tokio::time::sleep(POLL).await;
        }
    }

    /// Polls until step `step` was given `n` times (at most 500 polls).
    async fn given_times(env: &Env, id: &str, step: &str, n: usize) {
        for _ in 0..500 {
            if gives(env, id, step).await == n {
                return;
            }
            polls(1).await;
        }
        panic!(
            "step {step} not given {n} times: {:?}",
            starts_and_gives(env, id).await
        );
    }

    /// Asked before each step, the owner steers the old session, then hands it back while
    /// the restart is pending: that hand-back is not lost, the resumed session is given
    /// the step, once.
    #[tokio::test(start_paused = true)]
    async fn a_hand_back_during_a_pending_restart_gives_the_step_after_it() {
        use millhouse::runner::HandBack;
        let env = setup(1);
        let id = requeued_old_busy(&env, true).await;
        // The owner types into the busy turn: steering, then idle.
        env.fake.sim().owner_types(&id, "look at this first");
        eventually(|| env.status.step_of(&id).is_some_and(|p| p.steering)).await;
        polls(20).await;
        assert_eq!(env.fake.sim().kills(&id), 0);
        assert_eq!(env.runner.hand_back(&id).await, Ok(HandBack::Typed));
        given_times(&env, &id, "2", 1).await;
        assert_eq!(env.fake.sim().kills(&id), 1);
        let starts = env.fake.sim().starts(&id);
        assert_eq!(starts.len(), 2, "{starts:?}");
        assert_eq!(starts[1].last().unwrap(), NEXT_COMMAND_PLUGIN);
        // The hand-back's `/next` went into the old session; nothing else was typed.
        assert_eq!(env.fake.sim().typed(&id), [NEXT_COMMAND_PLUGIN]);
        polls(20).await;
        assert_eq!(gives(&env, &id, "2").await, 1);
    }

    /// Asked before each step and no hand-back: the session is resumed bare and waits for
    /// the owner, as a held step always does; the owner's hand-back then gives it.
    #[tokio::test(start_paused = true)]
    async fn asked_before_each_step_the_resumed_session_waits_for_a_hand_back() {
        let env = setup(1);
        let id = requeued_old_busy(&env, true).await;
        env.fake.sim().emit(&id, idle_stop());
        eventually(|| env.fake.sim().kills(&id) == 1).await;
        polls(20).await;
        let starts = env.fake.sim().starts(&id);
        assert_eq!(starts.len(), 2, "{starts:?}");
        assert_eq!(starts[1][4], "resume");
        assert_ne!(starts[1].last().unwrap(), NEXT_COMMAND_PLUGIN);
        assert_eq!(gives(&env, &id, "2").await, 0);
        assert!(env.fake.sim().typed(&id).is_empty());
        env.runner.hand_back(&id).await.unwrap();
        given_times(&env, &id, "2", 1).await;
        assert_eq!(env.fake.sim().typed(&id), [NEXT_COMMAND_PLUGIN]);
    }

    /// Asked before each step, a message is held and the owner hands back while the old
    /// session is busy and the restart pending: the resumed session takes the message
    /// first. Typed, it steers, which ends that hand-back as on the usual path (no
    /// restart): the step waits for the owner's next hand-back, then is given once.
    #[tokio::test(start_paused = true)]
    async fn a_busy_hand_back_with_held_messages_during_a_pending_restart_acts_as_usual() {
        use millhouse::runner::HandBack;
        let env = setup(1);
        let id = requeued_old_busy(&env, true).await;
        assert_eq!(env.runner.message(&id, say("use v2")).await, Ok(Sent::Held));
        assert_eq!(env.runner.hand_back(&id).await, Ok(HandBack::Cleared));
        env.fake.sim().emit(&id, idle_stop());
        eventually(|| !env.fake.sim().typed(&id).is_empty()).await;
        polls(50).await;
        assert_eq!(env.fake.sim().kills(&id), 1);
        let starts = env.fake.sim().starts(&id);
        assert_eq!(starts.len(), 2, "{starts:?}");
        assert_ne!(starts[1].last().unwrap(), NEXT_COMMAND_PLUGIN);
        assert_eq!(env.fake.sim().typed(&id), ["use v2"]);
        assert_eq!(gives(&env, &id, "2").await, 0);
        env.runner.hand_back(&id).await.unwrap();
        given_times(&env, &id, "2", 1).await;
        assert_eq!(env.fake.sim().typed(&id), ["use v2", NEXT_COMMAND_PLUGIN]);
        polls(20).await;
        assert_eq!(gives(&env, &id, "2").await, 1);
    }

    /// A message held while the restart is pending is typed into the resumed session.
    #[tokio::test(start_paused = true)]
    async fn a_message_held_during_a_pending_restart_is_typed_after_it() {
        let env = setup(1);
        let id = requeued_old_busy(&env, false).await;
        assert_eq!(env.runner.message(&id, say("use v2")).await, Ok(Sent::Held));
        env.fake.sim().emit(&id, idle_stop());
        eventually(|| !env.fake.sim().typed(&id).is_empty()).await;
        assert_eq!(env.fake.sim().typed(&id), ["use v2"]);
        assert_eq!(env.fake.sim().kills(&id), 1);
        let starts = env.fake.sim().starts(&id);
        assert_eq!(starts.len(), 2, "{starts:?}");
        // Bare: the message goes in before the step.
        assert_ne!(starts[1].last().unwrap(), NEXT_COMMAND_PLUGIN);
        assert!(env.state.ticket(&id).queue.is_empty());
    }

    /// The step after the agent's is due while the session is still busy finishing the
    /// agent's turn (its Stop hook would hand the step over): with an old reporter the
    /// step waits, and the session is resumed only once that turn has stopped.
    #[tokio::test(start_paused = true)]
    async fn a_busy_session_with_an_old_reporter_is_resumed_at_its_stop() {
        let d = down(&[(
            "app.toml",
            "[[after]]\nname = \"review\"\ninstruction = \"Review the diff.\"\n",
        )]);
        let env = &d.env;
        let id = queued(env, Priority::Normal, Context::Personal);
        script_run(&env.fake, AutoReply::Hang);
        given(env, &id).await;
        // millhouse is upgraded under the live session.
        env.fake.sim().reporter(&id, Some("1"));
        env.fake.sim().auto(&id, done());
        // The agent reports; its turn has not stopped yet.
        env.fake.sim().emit(&id, passed("2"));
        eventually(|| env.status.step_of(&id).is_some_and(|p| p.step == "review")).await;
        for _ in 0..20 {
            tokio::time::sleep(POLL).await;
        }
        assert_eq!(env.fake.sim().kills(&id), 0);
        assert_eq!(nexts(env, &id), ["2"]);
        env.fake.sim().emit(
            &id,
            line(
                "stop",
                json!({"reported": true, "nudged": false, "blocked": false}),
            ),
        );
        env.runner.wait_idle().await;
        let t = ticket(env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        assert_eq!(env.fake.sim().kills(&id), 1);
        let starts = env.fake.sim().starts(&id);
        assert_eq!(starts.len(), 2, "{starts:?}");
        assert_eq!(starts[1][4], "resume");
        assert_eq!(nexts(env, &id), ["2", "4", "5"]);
        assert_eq!(gives(env, &id, "4").await, 1);
        let order = starts_and_gives(env, &id).await;
        assert_eq!(
            order,
            [
                "start startup",
                "given 2",
                "start resume",
                "given 4",
                "given 5"
            ]
        );
    }
}

// ---- Owner messages through the session ----

mod messages {
    use super::*;
    use millhouse::runner::AnswerError;
    use millhouse::session_ctl::{NEXT_COMMAND, NEXT_COMMAND_PLUGIN};

    fn line(kind: &str, fields: Value) -> Value {
        let mut l = json!({"v": 1, "at": "2026-11-26T10:00:00Z", "kind": kind});
        l.as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        l
    }

    fn stop_line() -> Value {
        line(
            "stop",
            json!({"reported": false, "nudged": false, "blocked": false}),
        )
    }

    fn ops(env: &Env, id: &str) -> Vec<String> {
        env.fake
            .sim()
            .controls(id)
            .iter()
            .map(|c| c["op"].as_str().unwrap().to_string())
            .collect()
    }

    fn nexts(env: &Env, id: &str) -> usize {
        ops(env, id).iter().filter(|o| *o == "next").count()
    }

    /// The session's view as the run record last saved it.
    fn view_idle(env: &Env, id: &str) -> Option<bool> {
        env.state
            .get(id)
            .and_then(|r| r.session)
            .map(|s| s.view.idle)
    }

    async fn polls(n: usize) {
        for _ in 0..n {
            tokio::time::sleep(POLL).await;
        }
    }

    /// A working ticket whose agent step waits, held by "ask before each step": its
    /// session started bare and is idle, unsteered.
    async fn idle_held(env: &Env) -> String {
        let id = queued(env, Priority::Normal, Context::Personal);
        env.runner.set_ask_before(&id, true).await.unwrap();
        script_run(&env.fake, done());
        env.runner.tick().await;
        eventually(|| env.status.step_of(&id).is_some_and(|p| p.held)).await;
        eventually(|| view_idle(env, &id) == Some(true)).await;
        polls(3).await;
        id
    }

    /// A working ticket whose agent step is under way and never ends on its own.
    async fn busy(env: &Env) -> String {
        let id = queued(env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        env.fake.sim().replies(&id, vec![AutoReply::Hang]);
        env.runner.tick().await;
        eventually(|| env.fake.sim().starts(&id).len() == 1).await;
        eventually(|| env.state.get(&id).and_then(|r| r.session).is_some()).await;
        polls(3).await;
        id
    }

    /// Move the ticket away so its run ends.
    async fn end(env: &Env, id: &str) {
        env.store
            .set_status(id, Status::Backlog, None, "owner")
            .unwrap();
        bounded(env.runner.wait_idle()).await;
    }

    #[tokio::test(start_paused = true)]
    async fn message_to_an_idle_working_session_is_typed_and_steers() {
        let env = setup(1);
        let id = idle_held(&env).await;
        assert!(!env.status.step_of(&id).unwrap().steering);
        assert_eq!(env.runner.message(&id, say("use v2")).await, Ok(Sent::Sent));
        assert_eq!(env.fake.sim().typed(&id), ["use v2"]);
        eventually(|| env.status.step_of(&id).is_some_and(|p| p.steering)).await;
        assert!(env.state.ticket(&id).queue.is_empty());
        assert!(!ops(&env, &id).contains(&"steer".to_string()));
        end(&env, &id).await;
    }

    #[tokio::test(start_paused = true)]
    async fn message_to_a_busy_session_is_held_and_typed_at_the_next_stop() {
        let env = setup(1);
        let id = busy(&env).await;
        assert_eq!(env.runner.message(&id, say("use v2")).await, Ok(Sent::Held));
        assert_eq!(queue_texts(&env, &id), ["use v2"]);
        assert_eq!(ops(&env, &id).last().map(String::as_str), Some("steer"));
        polls(10).await;
        assert!(env.fake.sim().typed(&id).is_empty());
        env.fake.sim().emit(&id, stop_line());
        eventually(|| !env.fake.sim().typed(&id).is_empty()).await;
        polls(10).await;
        assert_eq!(env.fake.sim().typed(&id), ["use v2"]);
        assert!(env.state.ticket(&id).queue.is_empty());
        // Steering now: no other step was given, nothing else typed.
        assert_eq!(nexts(&env, &id), 1);
        assert!(env.status.step_of(&id).unwrap().steering);
        end(&env, &id).await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_second_message_to_an_idle_steered_session_is_typed() {
        let env = setup(1);
        let id = idle_held(&env).await;
        assert_eq!(env.runner.message(&id, say("one")).await, Ok(Sent::Sent));
        eventually(|| env.status.step_of(&id).is_some_and(|p| p.steering)).await;
        eventually(|| view_idle(&env, &id) == Some(true)).await;
        polls(3).await;
        assert_eq!(env.runner.message(&id, say("two")).await, Ok(Sent::Sent));
        assert_eq!(env.fake.sim().typed(&id), ["one", "two"]);
        assert!(env.state.ticket(&id).queue.is_empty());
        end(&env, &id).await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_message_to_a_working_ticket_still_in_prepare_is_held() {
        let env = setup(1);
        // Queued, no session kept yet.
        let id = queued(&env, Priority::Normal, Context::Personal);
        assert_eq!(env.runner.message(&id, say("a")).await, Ok(Sent::Held));
        // Working with no session yet (a run in `prepare`).
        let other = queued(&env, Priority::Normal, Context::Personal);
        env.store
            .set_status(&other, Status::Working, None, "runner")
            .unwrap();
        assert_eq!(env.runner.message(&other, say("x")).await, Ok(Sent::Held));
        assert_eq!(queue_texts(&env, &other), ["x"]);
        env.store
            .set_status(&other, Status::Backlog, None, "owner")
            .unwrap();
        // The held message survives the run's start: the session starts bare, it is
        // typed first, and the step waits for the owner's hand-back.
        assert_eq!(env.runner.message(&id, say("b")).await, Ok(Sent::Held));
        script_run(&env.fake, done());
        env.runner.tick().await;
        eventually(|| !env.fake.sim().typed(&id).is_empty()).await;
        polls(20).await;
        assert_eq!(env.fake.sim().typed(&id), ["a\n\nb"]);
        let starts = env.fake.sim().starts(&id);
        assert_eq!(starts.len(), 1);
        assert!(
            !starts[0].iter().any(|a| a == NEXT_COMMAND_PLUGIN),
            "{starts:?}"
        );
        assert!(env.state.ticket(&id).queue.is_empty());
        assert_eq!(ticket(&env, &id).status, Status::Working);
        env.runner.hand_back(&id).await.unwrap();
        bounded(env.runner.wait_idle()).await;
        assert_eq!(ticket(&env, &id).status, Status::InReview);
        assert_eq!(env.fake.sim().typed(&id), ["a\n\nb", NEXT_COMMAND_PLUGIN]);
    }

    #[tokio::test(start_paused = true)]
    async fn several_held_messages_are_typed_as_one_paste() {
        let env = setup(1);
        let id = busy(&env).await;
        assert_eq!(env.runner.message(&id, say("a")).await, Ok(Sent::Held));
        assert_eq!(env.runner.message(&id, say("b")).await, Ok(Sent::Held));
        env.fake.sim().emit(&id, stop_line());
        eventually(|| !env.fake.sim().typed(&id).is_empty()).await;
        polls(10).await;
        assert_eq!(env.fake.sim().typed(&id), ["a\n\nb"]);
        assert!(env.state.ticket(&id).queue.is_empty());
        end(&env, &id).await;
    }

    /// Ruling C24 (M5): held messages go in as pastes well under Linux's 128 KiB limit
    /// for one argument; what does not fit is typed at the next stop.
    #[tokio::test(start_paused = true)]
    async fn a_large_held_paste_is_cut_and_the_rest_typed_at_the_next_stop() {
        let env = setup(1);
        let id = busy(&env).await;
        let texts: Vec<String> = (0..30)
            .map(|n| format!("{n:02}{}", "x".repeat(3998)))
            .collect();
        for t in &texts {
            assert_eq!(env.runner.message(&id, say(t)).await, Ok(Sent::Held));
        }
        env.fake.sim().emit(&id, stop_line());
        eventually(|| env.state.ticket(&id).queue.is_empty()).await;
        polls(10).await;
        let typed = env.fake.sim().typed(&id);
        assert!(typed.len() >= 2, "{}", typed.len());
        assert!(
            typed.iter().all(|p| p.len() <= 64 * 1024),
            "{:?}",
            typed.iter().map(String::len).collect::<Vec<_>>()
        );
        let all: Vec<String> = typed
            .iter()
            .flat_map(|p| p.split("\n\n").map(String::from))
            .collect();
        assert_eq!(all, texts);
        end(&env, &id).await;
    }

    #[tokio::test(start_paused = true)]
    async fn held_messages_typed_while_asked_are_the_answer() {
        let env = setup(1);
        let id = busy(&env).await;
        assert_eq!(
            env.runner.message(&id, say("postgres")).await,
            Ok(Sent::Held)
        );
        env.fake.sim().asks(&id, "which db?");
        bounded(env.runner.wait_idle()).await;
        // The answer, then `/next` for the pull request step.
        assert_eq!(env.fake.sim().typed(&id), ["postgres", NEXT_COMMAND_PLUGIN]);
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        assert!(
            t.history.iter().any(|h| h.text == "answered: postgres"),
            "{:#?}",
            t.history
        );
        assert!(env.state.ticket(&id).queue.is_empty());
    }

    #[tokio::test]
    async fn a_message_with_an_agent_is_refused_with_bad_agent() {
        let env = setup(1);
        let id = after_a_run(&env, Status::InReview);
        let m = Message {
            agent: Some("a6f2fde616f365df0".into()),
            ..say("hi")
        };
        let e = env.runner.message(&id, m).await.unwrap_err();
        assert_eq!(e, MessageError::BadAgent);
        assert_eq!(e.to_string(), "sub-agents are reached through the session");
        assert!(env.state.ticket(&id).queue.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn follow_up_gives_the_message_to_the_same_session() {
        let env = setup(1);
        let id = after_a_run(&env, Status::InReview);
        assert_eq!(
            env.runner.message(&id, say("fix the typo")).await,
            Ok(Sent::Started)
        );
        script_run(&env.fake, done());
        bounded(run_once(&env)).await;
        let starts = env.fake.sim().starts(&id);
        assert_eq!(starts.len(), 1);
        assert_eq!(
            (starts[0][3].as_str(), starts[0][4].as_str()),
            (S1, "resume")
        );
        let next: Vec<Value> = env
            .fake
            .sim()
            .controls(&id)
            .into_iter()
            .filter(|c| c["op"] == "next")
            .collect();
        assert_eq!(next.len(), 2);
        assert_eq!(next[0]["kind"], "follow_up");
        assert_eq!(next[1]["kind"], "pull_request");
        assert!(next[0]["prompt"].as_str().unwrap().contains("fix the typo"));
        assert_eq!(ticket(&env, &id).status, Status::InReview);
        assert!(env.state.ticket(&id).queue.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_follow_up_gives_its_own_message_before_the_held_ones() {
        let env = setup(1);
        let id = after_a_run(&env, Status::InReview);
        // The session is there, idle, and the owner steered it last.
        assert_eq!(
            env.runner.message(&id, quick("hello")).await,
            Ok(Sent::Sent)
        );
        assert_eq!(
            env.runner.message(&id, say("fix the typo")).await,
            Ok(Sent::Started)
        );
        assert_eq!(
            env.runner.message(&id, say("and the docs")).await,
            Ok(Sent::Held)
        );
        script_run(&env.fake, done());
        bounded(run_once(&env)).await;
        // The reset ended the old steering: `/next` gives the follow-up at once.
        assert_eq!(env.fake.sim().typed(&id), ["hello", NEXT_COMMAND_PLUGIN]);
        let p = given_prompts(&env.fake, &id);
        assert_eq!(p.len(), 2);
        assert!(p[0].contains("fix the typo") && !p[0].contains("and the docs"));
        assert!(!p[1].contains("and the docs"));
        // Its report came before an idle stop, and the pull request step types no held
        // message: the held one is the next follow-up's.
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::Queued, "{:#?}", t.history);
        assert_eq!(queue_texts(&env, &id), ["and the docs"]);
    }

    #[tokio::test(start_paused = true)]
    async fn quick_mode_types_into_the_session_without_a_run() {
        let env = setup(1);
        let id = after_a_run(&env, Status::InReview);
        let lines = ticket(&env, &id).history.len();
        assert_eq!(
            env.runner.message(&id, quick("why X?")).await,
            Ok(Sent::Sent)
        );
        assert_eq!(env.fake.sim().typed(&id), ["why X?"]);
        let starts = env.fake.sim().starts(&id);
        assert_eq!(starts.len(), 1);
        assert_eq!(
            (starts[0][3].as_str(), starts[0][4].as_str()),
            (S1, "resume")
        );
        assert!(
            !starts[0].iter().any(|a| a == NEXT_COMMAND_PLUGIN),
            "{starts:?}"
        );
        bounded(env.runner.wait_idle()).await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview);
        assert_eq!(t.history.len(), lines, "{:#?}", t.history);
        assert_eq!(nexts(&env, &id), 0);
        let s = env.state.ticket(&id);
        assert!(s.queue.is_empty() && s.start.is_none(), "{s:?}");
        // A session still there is typed into as it is.
        assert_eq!(
            env.runner.message(&id, quick("and Y?")).await,
            Ok(Sent::Sent)
        );
        assert_eq!(env.fake.sim().typed(&id), ["why X?", "and Y?"]);
        assert_eq!(env.fake.sim().starts(&id).len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_message_may_start_with_a_slash() {
        let env = setup(1);
        let id = idle_held(&env).await;
        assert_eq!(
            env.runner.message(&id, say("/compact")).await,
            Ok(Sent::Sent)
        );
        assert_eq!(env.fake.sim().typed(&id), ["/compact"]);
        let other = queued(&env, Priority::Normal, Context::Personal);
        assert_eq!(
            env.runner.message(&other, say("  /help")).await,
            Ok(Sent::Held)
        );
        end(&env, &id).await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_task_notification_message_or_answer_is_refused() {
        let env = setup(1);
        let id = queued(&env, Priority::Normal, Context::Personal);
        let e = env
            .runner
            .message(&id, say("<task-notification>done</task-notification>"))
            .await
            .unwrap_err();
        assert_eq!(e, MessageError::Reserved);
        assert!(env.state.ticket(&id).queue.is_empty());
        for text in ["<task-notification>x", NEXT_COMMAND, " /millhouse:next "] {
            assert_eq!(
                env.runner.answer(&id, text).await.unwrap_err(),
                AnswerError::Reserved,
                "{text}"
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn images_are_typed_as_sandbox_paths() {
        let env = setup(1);
        let id = idle_held(&env).await;
        assert_eq!(
            env.runner.message(&id, with_image(say("look"))).await,
            Ok(Sent::Sent)
        );
        let files = kept_images(&env, &id);
        assert_eq!(files.len(), 1, "{files:?}");
        let path = format!("/sandbox/attachments/{}/messages/{}", flat(&id), files[0]);
        assert_eq!(
            env.fake.sim().typed(&id),
            [format!("look\n[image: {path}]")]
        );
        // The share copy stays until the ticket is done.
        assert!(shared_image(&env, &id, &files[0]).exists());
        no_image_data(&env.fake);
        end(&env, &id).await;
        assert!(shared_image(&env, &id, &files[0]).exists());
        // A follow-up run's start keeps it too; the ticket's cleanup at done removes it.
        env.runner.set_ask_before(&id, false).await.unwrap();
        assert_eq!(
            env.runner.message(&id, say("more")).await,
            Ok(Sent::Started)
        );
        script_run(&env.fake, done());
        bounded(run_once(&env)).await;
        assert_eq!(ticket(&env, &id).status, Status::InReview);
        assert!(shared_image(&env, &id, &files[0]).exists());
        env.store
            .set_status(&id, Status::Done, None, "owner")
            .unwrap();
        sandbox_present(&env);
        cleanup_replies(&env, cleanup_ok());
        run_once(&env).await;
        assert!(!shared_image(&env, &id, &files[0]).exists());
    }

    /// An `in_review` ticket whose session is there and busy: the owner works in it.
    async fn in_review_busy(env: &Env) -> String {
        let id = after_a_run(env, Status::InReview);
        assert_eq!(
            env.runner.message(&id, quick("hello")).await,
            Ok(Sent::Sent)
        );
        env.fake.sim().emit(
            &id,
            line("prompt", json!({"steering": true, "answer": false})),
        );
        id
    }

    #[tokio::test(start_paused = true)]
    async fn quick_mode_into_a_busy_session_is_held_and_typed_at_its_stop() {
        let env = setup(1);
        let id = in_review_busy(&env).await;
        assert_eq!(env.runner.message(&id, quick("more")).await, Ok(Sent::Held));
        assert_eq!(queue_texts(&env, &id), ["more"]);
        assert_eq!(ops(&env, &id).last().map(String::as_str), Some("steer"));
        polls(20).await;
        assert_eq!(env.fake.sim().typed(&id), ["hello"]);
        env.fake.sim().emit(&id, stop_line());
        bounded(env.runner.wait_idle()).await;
        assert_eq!(env.fake.sim().typed(&id), ["hello", "more"]);
        assert!(env.state.ticket(&id).queue.is_empty());
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    }

    #[tokio::test(start_paused = true)]
    async fn a_turn_is_read_without_touching_the_session() {
        let env = setup(1);
        let id = in_review_busy(&env).await;
        let busy = env.runner.turn(&id).await.unwrap();
        assert!(!busy.idle);
        env.fake.sim().emit(&id, stop_line());
        let idle = env.runner.turn(&id).await.unwrap();
        assert!(idle.idle && idle.events > busy.events, "{idle:?} {busy:?}");
        assert_eq!(env.fake.sim().typed(&id), ["hello"]);
        env.store
            .set_status(&id, Status::Done, None, "owner")
            .unwrap();
        assert_eq!(
            env.runner.turn(&id).await,
            Err(millhouse::runner::HandBackError::Done)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_run_starting_after_a_typer_paste_types_nothing_into_that_stop() {
        let env = setup(1);
        let id = in_review_busy(&env).await;
        assert_eq!(env.runner.message(&id, quick("more")).await, Ok(Sent::Held));
        // Claude Code is slow to submit the paste: its prompt event comes late.
        env.fake.sim().defer_typing(&id);
        env.fake.sim().emit(&id, stop_line());
        eventually(|| env.fake.sim().typed(&id).len() == 2).await;
        bounded(env.runner.wait_idle()).await;
        // A run starts before the paste's prompt is read: the old stop is used up.
        env.store.queue(&id, "owner").unwrap();
        script_run(&env.fake, done());
        env.runner.tick().await;
        eventually(|| nexts(&env, &id) == 1).await;
        polls(30).await;
        assert_eq!(env.fake.sim().typed(&id), ["hello", "more"]);
        // The paste goes in (steering); the owner hands back at its stop.
        env.fake.sim().deliver_typed(&id);
        eventually(|| env.status.step_of(&id).is_some_and(|p| p.steering)).await;
        polls(20).await;
        assert_eq!(
            env.runner.hand_back(&id).await,
            Ok(millhouse::runner::HandBack::Typed)
        );
        bounded(env.runner.wait_idle()).await;
        assert_eq!(
            env.fake.sim().typed(&id),
            ["hello", "more", NEXT_COMMAND_PLUGIN]
        );
        assert_eq!(ticket(&env, &id).status, Status::InReview);
    }

    #[tokio::test(start_paused = true)]
    async fn a_follow_up_started_while_a_typer_waits_keeps_its_message() {
        let env = setup(1);
        let id = in_review_busy(&env).await;
        assert_eq!(env.runner.message(&id, quick("more")).await, Ok(Sent::Held));
        // As the typer looks at the session, now idle, a follow-up starts (as
        // `start_follow_up` writes it: its message queued, the start, `queued`).
        let (state, store, id2) = (env.state.clone(), env.store.clone(), id.clone());
        env.fake.sim().on_probe(&id, move || {
            state
                .update_ticket(&id2, |s| {
                    s.queue.push(q("fix it"));
                    s.start = Some(Mode::FollowUp);
                })
                .unwrap();
            store
                .set_status(&id2, Status::Queued, Some(FOLLOW_UP_NOTE), "runner")
                .unwrap();
        });
        env.fake.sim().emit(&id, stop_line());
        bounded(env.runner.wait_idle()).await;
        assert_eq!(env.fake.sim().typed(&id), ["hello"]);
        assert_eq!(queue_texts(&env, &id), ["more", "fix it"]);
        // The follow-up run gives the first queued message; nothing was dropped.
        script_run(&env.fake, done());
        bounded(run_once(&env)).await;
        let t = ticket(&env, &id);
        assert!(
            !t.history
                .iter()
                .any(|h| h.text.contains("follow-up dropped")),
            "{:#?}",
            t.history
        );
        let p = given_prompts(&env.fake, &id);
        assert!(p[0].contains("more"), "{p:?}");
        assert!(
            !env.fake
                .sim()
                .typed(&id)
                .iter()
                .any(|t| t.contains("fix it")),
            "{:?}",
            env.fake.sim().typed(&id)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn messages_held_when_a_run_ends_blocked_are_typed_at_the_stop() {
        let env = setup(1);
        let id = busy(&env).await;
        assert_eq!(env.runner.message(&id, say("try v2")).await, Ok(Sent::Held));
        // The agent gives up while the message is held; it has not stopped yet.
        env.fake.sim().emit(
            &id,
            line("step_stuck", json!({"step": "2", "reason": "needs a db"})),
        );
        eventually(|| ticket(&env, &id).status == Status::Blocked).await;
        polls(20).await;
        assert!(env.fake.sim().typed(&id).is_empty());
        env.fake.sim().emit(&id, stop_line());
        bounded(env.runner.wait_idle()).await;
        assert_eq!(env.fake.sim().typed(&id), ["try v2"]);
        assert!(env.state.ticket(&id).queue.is_empty());
        assert_eq!(ticket(&env, &id).status, Status::Blocked);
    }

    #[tokio::test(start_paused = true)]
    async fn held_messages_are_typed_once_by_concurrent_quick_messages() {
        let env = setup(1);
        let id = after_a_run(&env, Status::InReview);
        env.state
            .update_ticket(&id, |s| s.queue.push(q("old")))
            .unwrap();
        let (a, b) = tokio::join!(
            env.runner.message(&id, quick("a")),
            env.runner.message(&id, quick("b"))
        );
        assert!(a.is_ok() && b.is_ok(), "{a:?} {b:?}");
        bounded(env.runner.wait_idle()).await;
        let typed = env.fake.sim().typed(&id).join("\n\n");
        assert_eq!(typed.matches("old").count(), 1, "{typed:?}");
        for m in ["a", "b"] {
            assert_eq!(
                typed.split("\n\n").filter(|p| *p == m).count(),
                1,
                "{typed:?}"
            );
        }
        assert!(env.state.ticket(&id).queue.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_held_paste_that_fails_lets_nothing_else_be_typed() {
        let env = setup(1);
        let id = queued(&env, Priority::Normal, Context::Personal);
        // The held message's image cannot be shared: its kept file is a folder.
        let images = env
            .dir
            .path()
            .join("shares/.message-images")
            .join(flat(&id));
        std::fs::create_dir_all(images.join("1-1.png")).unwrap();
        let mut m = q("look");
        m.images.push(millhouse::runner_state::ImageRef {
            file: "1-1.png".into(),
            name: "shot.png".into(),
            media_type: "image/png".into(),
            bytes: 9,
        });
        env.state.update_ticket(&id, |s| s.queue.push(m)).unwrap();
        script_run(&env.fake, done());
        env.runner.tick().await;
        eventually(|| env.fake.sim().starts(&id).len() == 1).await;
        polls(30).await;
        assert!(
            env.fake.sim().typed(&id).is_empty(),
            "{:?}",
            env.fake.sim().typed(&id)
        );
        assert_eq!(queue_texts(&env, &id), ["look"]);
        end(&env, &id).await;
    }
}

// ---- Attaching to the session (the terminal app's enter) ----

mod attach {
    use super::*;
    use millhouse::runner::HandBackError;

    #[tokio::test(start_paused = true)]
    async fn ensure_session_resumes_a_gone_session_once_and_only_names_a_live_one() {
        let env = setup(1);
        let id = after_a_run(&env, Status::InReview);
        let (sandbox, tmux) = env.runner.ensure_session(&id).await.unwrap();
        assert!(sandbox.starts_with("mh-p-"), "{sandbox}");
        // The tmux session is named by the flat name, as is the ticket's folder.
        assert_eq!(id, "app/T-0001");
        assert_eq!(tmux, "app-T-0001");
        assert_eq!(
            env.fake.sim().starts(&id)[0][..3],
            [
                "app-T-0001",
                "/sandbox/tickets/app-T-0001/repo",
                "/sandbox/tickets/app-T-0001"
            ]
        );
        assert!(
            resumed_s1(&env.fake, &id),
            "{:?}",
            env.fake.sim().starts(&id)
        );
        // No step is given: no first prompt, no control change.
        assert!(env.fake.sim().typed(&id).is_empty());
        // It is alive now: named again, never started a second time.
        assert_eq!(
            env.runner.ensure_session(&id).await,
            Ok((sandbox, flat(&id)))
        );
        assert_eq!(env.fake.sim().starts(&id).len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn without_start_a_gone_session_is_closed_and_not_resumed() {
        let env = setup(1);
        let id = after_a_run(&env, Status::InReview);
        assert_eq!(
            env.runner.ensure_session_with(&id, false).await,
            Err(HandBackError::Closed)
        );
        assert!(env.fake.sim().starts(&id).is_empty());
        // asked to start (the owner's enter): resumed; alive, it is named without start
        env.runner.ensure_session_with(&id, true).await.unwrap();
        assert_eq!(env.fake.sim().starts(&id).len(), 1);
        assert!(env.runner.ensure_session_with(&id, false).await.is_ok());
        assert_eq!(env.fake.sim().starts(&id).len(), 1);
    }

    /// A client attaching after a sandbox restart killed the session mid-step resumes it
    /// bare; the run sees that start and gives the step again (Review Focus 4), instead
    /// of waiting for a report from a session that has forgotten the step.
    #[tokio::test(start_paused = true)]
    async fn attaching_after_a_sandbox_restart_mid_step_gives_the_step_again() {
        use millhouse::session_ctl::NEXT_COMMAND_PLUGIN;
        let env = setup(1);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        env.fake.sim().replies(&id, vec![AutoReply::Hang]);
        env.runner.tick().await;
        eventually(|| {
            env.state
                .get(&id)
                .and_then(|r| r.session)
                .is_some_and(|s| s.view.given.as_deref() == Some("2"))
        })
        .await;
        env.fake.sim().kill(&id);
        env.runner.ensure_session(&id).await.unwrap();
        eventually(|| ticket(&env, &id).status == Status::InReview).await;
        let starts = env.fake.sim().starts(&id);
        assert_eq!(starts.len(), 2, "{starts:?}");
        assert_eq!(starts[1][4], "resume");
        assert_eq!(env.fake.sim().typed(&id), [NEXT_COMMAND_PLUGIN]);
        let nexts = env
            .fake
            .sim()
            .controls(&id)
            .into_iter()
            .filter(|c| c["op"] == "next")
            .count();
        // The agent step twice, then the pull request step.
        assert_eq!(nexts, 3);
    }

    #[tokio::test(start_paused = true)]
    async fn a_session_that_never_began_is_started_under_a_fresh_uuid() {
        let env = setup(1);
        let id = after_a_run(&env, Status::InReview);
        env.state
            .update_ticket(&id, |s| {
                s.session = Some(KeptSession {
                    started: false,
                    ..kept_s1()
                })
            })
            .unwrap();
        env.runner.ensure_session(&id).await.unwrap();
        let starts = env.fake.sim().starts(&id);
        assert_eq!(starts.len(), 1, "{starts:?}");
        assert_eq!(starts[0][4], "new");
        assert_ne!(starts[0][3], S1);
        // Kept under the new id; Claude began it (its `session_start` was seen).
        let k = env.state.ticket(&id).session.unwrap();
        assert_eq!(k.id, starts[0][3]);
        assert!(k.started);
    }

    #[tokio::test(start_paused = true)]
    async fn ensure_session_is_refused_for_done_and_for_no_kept_session() {
        let env = setup(1);
        let id = after_a_run(&env, Status::Done);
        assert_eq!(
            env.runner.ensure_session(&id).await,
            Err(HandBackError::Done)
        );
        let id = queued(&env, Priority::Normal, Context::Personal);
        env.store
            .set_status(&id, Status::InReview, None, "runner")
            .unwrap();
        assert_eq!(
            env.runner.ensure_session(&id).await,
            Err(HandBackError::NoSession)
        );
        assert!(env.fake.sim().starts(&id).is_empty());
    }

    fn start_scripts(env: &Env, id: &str) -> usize {
        env.fake.sim().start_calls(id)
    }

    #[tokio::test(start_paused = true)]
    async fn ensure_session_finds_a_live_session_without_running_the_start_script() {
        let env = setup(1);
        let id = after_a_run(&env, Status::InReview);
        env.runner.ensure_session(&id).await.unwrap();
        assert_eq!(start_scripts(&env, &id), 1);
        let again = env.runner.ensure_session(&id).await.unwrap();
        assert_eq!(again.1, flat(&id));
        // alive: its names come back, and no start script (not even a finding one) runs
        assert_eq!(start_scripts(&env, &id), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_bare_start_is_kept_as_started_so_a_later_give_resumes_it() {
        let env = setup(1);
        let id = after_a_run(&env, Status::InReview);
        env.state
            .update_ticket(&id, |s| {
                s.session = Some(KeptSession {
                    started: false,
                    ..kept_s1()
                })
            })
            .unwrap();
        env.runner.ensure_session(&id).await.unwrap();
        let first = env.fake.sim().starts(&id);
        assert_eq!(first[0][4], "new");
        let k = env.state.ticket(&id).session.unwrap();
        assert!(k.started, "its session_start was seen");
        assert_eq!(k.id, first[0][3]);
        assert!(k.transcript.is_some());
        // the session goes; the next start resumes that UUID, never `--session-id` again
        env.fake.sim().kill(&id);
        env.runner.ensure_session(&id).await.unwrap();
        let starts = env.fake.sim().starts(&id);
        assert_eq!(
            (starts[1][3].as_str(), starts[1][4].as_str()),
            (k.id.as_str(), "resume")
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_pipeline_start_racing_a_bare_start_starts_no_second_claude() {
        let env = setup(1);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        // The run reads "no session" first; a client starts one before the run's start.
        env.fake.sim().start_after_probes(&id, 1, "bare-uuid-1");
        let _ = tokio::time::timeout(Duration::from_secs(60), run_once(&env)).await;
        assert!(
            env.fake.sim().starts(&id).is_empty(),
            "{:?}",
            env.fake.sim().starts(&id)
        );
        assert_eq!(start_scripts(&env, &id), 0);
        // the kept UUID is the live session's, not a fresh one the run chose
        let k = env.state.ticket(&id).session;
        assert!(k.is_none_or(|k| k.id == "bare-uuid-1"));
    }
}

#[tokio::test(start_paused = true)]
async fn ticket_moved_renames_state_and_message_images() {
    let env = setup(1);
    let id = after_a_run(&env, Status::InReview);
    let to = "other/T-0001";
    assert_eq!(
        env.runner.message(&id, say("fix the typo")).await,
        Ok(Sent::Started)
    );
    assert_eq!(env.status.chat_of(&id).unwrap().queued.len(), 1);
    // A record left from an old run is stale: a ticket that moves has no live run.
    env.state
        .put(RunRecord {
            ticket: id.clone(),
            sandbox: sandbox_of(&id),
            stage: "prepare".into(),
            job: Some("j-old".into()),
            plan: None,
            asked: None,
            session: None,
        })
        .unwrap();
    let runs = env.dir.path().join(TRANSCRIPTS_HOME).join("runs");
    std::fs::create_dir_all(runs.join(flat(&id)).join("20261124T100000")).unwrap();
    let images = env.dir.path().join("shares/.message-images");
    std::fs::create_dir_all(images.join(flat(&id))).unwrap();
    std::fs::write(images.join(flat(&id)).join("1-1.png"), PNG).unwrap();
    // Copies of its attachments in sandbox shares, its own project's and another's.
    let shares = env.dir.path().join("shares");
    for sb in ["sb-app", "sb-else"] {
        let copy = shares.join(sb).join("attachments").join(flat(&id));
        std::fs::create_dir_all(&copy).unwrap();
        std::fs::write(copy.join("a.txt"), "x").unwrap();
    }
    let keep = shares.join("sb-else/attachments/app-T-0009");
    std::fs::create_dir_all(&keep).unwrap();

    env.runner.ticket_moved(&id, to);

    assert!(env.state.ticket(&id).session.is_none());
    assert!(env.state.ticket(to).session.is_none());
    assert_eq!(queue_texts(&env, &id), Vec::<String>::new());
    assert_eq!(queue_texts(&env, to), vec!["fix the typo"]);
    assert!(env.state.all().is_empty(), "{:?}", env.state.all());
    assert!(!runs.join(flat(&id)).exists());
    assert!(runs.join(flat(to)).join("20261124T100000").is_dir());
    assert!(!images.join(flat(&id)).exists());
    assert!(images.join("other-T-0001/1-1.png").is_file());
    for sb in ["sb-app", "sb-else"] {
        assert!(!shares.join(sb).join("attachments").join(flat(&id)).exists());
    }
    assert!(keep.is_dir(), "another ticket's copy stays");
    // The chat status follows the move.
    assert!(env.status.chat_of(&id).is_none());
    assert_eq!(env.status.chat_of(to).unwrap().queued.len(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_move_while_the_runner_still_stops_the_run_is_refused() {
    let env = setup(1);
    env.runner.hook_moves();
    let id = working_with_record(&env, Some("prepare"), Some("j-prepare"));
    env.fake.sim().auto_all(done());
    env.fake.script("job_status", vec![running()]);
    env.runner.resume().await;
    eventually(|| !calls_of(&env.fake, "job_status").is_empty()).await;
    // The owner cancels the run, then moves the ticket before the runner noticed.
    env.store
        .set_status(&id, Status::Backlog, None, "owner")
        .unwrap();
    let to_other = || TicketPatch {
        project: Some("other".into()),
        ..TicketPatch::default()
    };
    let err = env.store.update(&id, to_other(), "owner").unwrap_err();
    assert!(
        err.to_string()
            .contains("the runner is still stopping this ticket; try again in a moment"),
        "{err}"
    );
    assert_eq!(ticket(&env, &id).status, Status::Backlog);
    env.fake.script(
        "job_cancel",
        vec![Ok(json!({"job": "j-prepare", "state": "cancelled"}))],
    );
    env.fake.script("job_status", vec![running()]);
    env.runner.wait_idle().await;
    let t = ticket(&env, &id);
    assert!(
        t.history.iter().any(|h| h.text.contains(CANCELLED_NOTE)),
        "{:#?}",
        t.history
    );
    // Once the run has ended, the move goes through and leaves nothing behind.
    let moved = env.store.update(&id, to_other(), "owner").unwrap();
    assert_eq!(moved.id, "other/T-0001");
    assert!(env.state.all().is_empty(), "{:?}", env.state.all());
    let runs = env.dir.path().join(TRANSCRIPTS_HOME).join("runs");
    assert!(!runs.join(flat(&id)).exists());
}

// ---- A project being removed ----

mod removing {
    use super::*;
    use millhouse::playbook::CLEANUP_SCRIPT;
    use millhouse::projects::{RemovalStep, RemovingMark};
    use millhouse::runner::{AnswerError, MessageError};

    /// Write project `project`'s removal marker, as the removal does before it stops runs.
    fn mark<T: OshTransport>(env: &Env<T>, project: &str) {
        let m = RemovingMark {
            step: RemovalStep::StopRuns,
            error: None,
            started_at: time::OffsetDateTime::now_utc(),
        };
        millhouse::projects::write_removing(&env.dir.path().join("projects"), project, &m).unwrap();
    }

    /// Whether ticket `id`'s run has given the agent step to its session.
    fn given(env: &Env, id: &str) -> bool {
        env.state
            .get(id)
            .and_then(|r| r.session)
            .is_some_and(|s| s.view.given.as_deref() == Some("2"))
    }

    #[tokio::test(start_paused = true)]
    async fn a_removing_project_is_not_admitted() {
        let env = setup(1);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        mark(&env, "app");
        run_once(&env).await;
        assert_eq!(ticket(&env, &id).status, Status::Queued);
        assert!(calls_of(&env.fake, "sandbox_apply").is_empty());
        assert!(env.runner.runs_of("app").is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn stop_project_cancels_a_running_step_and_waits_for_it() {
        let env = setup(2);
        let a = queued(&env, Priority::Normal, Context::Personal);
        register(&env, "other", Context::Personal);
        let b = queued_project(&env, "other", &[]);
        script_run(&env.fake, AutoReply::Hang);
        env.runner.tick().await;
        eventually(|| given(&env, &a) && given(&env, &b)).await;
        assert_eq!(env.runner.runs_of("app"), [a.as_str()]);
        mark(&env, "app");
        assert_eq!(
            env.runner
                .stop_project("app", Duration::from_secs(10))
                .await,
            Ok(())
        );
        assert!(env.runner.runs_of("app").is_empty());
        assert_eq!(env.runner.runs_of("other"), [b.as_str()]);
        let t = ticket(&env, &a);
        assert!(
            t.history.iter().any(|h| h.text.contains(CANCELLED_NOTE)),
            "{:#?}",
            t.history
        );
        assert_eq!(ticket(&env, &b).status, Status::Working);
    }

    #[tokio::test(start_paused = true)]
    async fn stop_project_ends_a_usage_limit_wait() {
        let env = setup(1);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        env.fake.sim().replies(
            &id,
            vec![
                AutoReply::ApiError(json!({"error": "rate_limit"})),
                AutoReply::Hang,
            ],
        );
        env.runner.tick().await;
        eventually(|| !env.status.pauses().is_empty() && !env.runner.runs_of("app").is_empty())
            .await;
        mark(&env, "app");
        assert_eq!(
            env.runner
                .stop_project("app", Duration::from_secs(10))
                .await,
            Ok(())
        );
        assert!(env.runner.runs_of("app").is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn stop_project_times_out_naming_the_runs() {
        let env = setup(1);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, AutoReply::Hang);
        env.runner.tick().await;
        eventually(|| given(&env, &id)).await;
        let Err(m) = env
            .runner
            .stop_project("app", Duration::from_millis(300))
            .await
        else {
            panic!("stop_project ended without the mark");
        };
        assert!(m.contains("app/T-0001") && m.contains("still going"), "{m}");
        assert_eq!(ticket(&env, &id).status, Status::Working);
    }

    #[tokio::test(start_paused = true)]
    async fn answer_and_message_are_refused_while_removing() {
        let env = setup(1);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        env.fake
            .sim()
            .replies(&id, vec![AutoReply::Ask("which db?".into())]);
        env.runner.tick().await;
        eventually(|| ticket(&env, &id).status == Status::NeedsYou).await;
        mark(&env, "app");
        let e = env.runner.answer(&id, "yes").await.unwrap_err();
        assert_eq!(e, AnswerError::Removing("app".into()));
        assert_eq!(e.to_string(), "project app is being removed");
        let e = env.runner.message(&id, say("hi")).await.unwrap_err();
        let MessageError::Removing(p) = &e else {
            panic!("{e:?}");
        };
        assert_eq!(p, "app");
        assert_eq!(e.to_string(), "project app is being removed");
        // The run waiting for the answer ends too.
        assert_eq!(
            env.runner
                .stop_project("app", Duration::from_secs(10))
                .await,
            Ok(())
        );
    }

    #[tokio::test(start_paused = true)]
    async fn resume_of_a_removing_project_runs_nothing() {
        let env = setup(1);
        let id = working_with_record(&env, Some("prepare"), Some("j-prepare"));
        env.fake.script("job_status", vec![running(), exited(0)]);
        env.fake.sim().auto_all(done());
        mark(&env, "app");
        let execs = calls_of(&env.fake, "sandbox_exec").len();
        env.runner.resume().await;
        eventually(|| env.runner.runs_of("app").is_empty()).await;
        env.runner.wait_idle().await;
        assert_eq!(calls_of(&env.fake, "sandbox_exec").len(), execs);
        assert!(calls_of(&env.fake, "job_status").is_empty());
        assert!(env.fake.sim().starts(&id).is_empty());
        // Nothing judged the run: the removal deletes the ticket and its record.
        assert_eq!(ticket(&env, &id).status, Status::Working);
    }

    /// A marked project's live session (its run follows a hanging step): hand-back, the
    /// ask-before switch and a session start are refused, and nothing is typed or started.
    #[tokio::test(start_paused = true)]
    async fn session_controls_are_refused_while_removing() {
        use millhouse::runner::HandBackError;
        let env = setup(1);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, AutoReply::Hang);
        env.runner.tick().await;
        eventually(|| given(&env, &id)).await;
        let starts = env.fake.sim().starts(&id).len();
        mark(&env, "app");
        let refused = HandBackError::Removing("app".into());
        let e = env.runner.hand_back(&id).await.unwrap_err();
        assert_eq!(e, refused);
        assert_eq!(e.to_string(), "project app is being removed");
        assert_eq!(env.runner.set_ask_before(&id, true).await, Err(refused));
        assert!(!env.state.ticket(&id).ask_before);
        assert_eq!(
            env.runner
                .stop_project("app", Duration::from_secs(10))
                .await,
            Ok(())
        );
        // The run is gone: a session start would start one bare.
        for start in [true, false] {
            assert_eq!(
                env.runner.ensure_session_with(&id, start).await,
                Err(HandBackError::Removing("app".into()))
            );
        }
        assert_eq!(
            env.runner.ensure_session(&id).await,
            Err(HandBackError::Removing("app".into()))
        );
        assert!(env.fake.sim().typed(&id).is_empty());
        assert_eq!(env.fake.sim().starts(&id).len(), starts);
    }

    #[tokio::test]
    async fn clean_done_skips_a_removing_project() {
        let env = setup(1);
        let id = done_ticket(&env).await;
        sandbox_present(&env);
        cleanup_replies(&env, cleanup_ok());
        mark(&env, "app");
        run_once(&env).await;
        let cleanups = calls_of(&env.fake, "sandbox_exec")
            .into_iter()
            .filter(|a| a["argv"][2] == CLEANUP_SCRIPT)
            .count();
        assert_eq!(cleanups, 0);
        assert!(cleaned_lines(&ticket(&env, &id)).is_empty());
    }
}

// ---- A removed project's sandbox and runner data ----

mod teardown {
    use super::*;
    use millhouse::playbook::{CLEANUP_SCRIPT, REMOVE_CLONE_SCRIPT};
    use millhouse::runner::start_with;
    use millhouse::runner_state::{Queued, Teardown};
    use tokio::sync::broadcast;

    fn exit(code: i64, stderr: &str) -> Result<Value, OshError> {
        Ok(json!({"exit_code": code, "stdout": "", "stderr": stderr}))
    }

    fn shared_sandbox(env: &Env) {
        env.fake.script(
            "sandbox_list",
            vec![Ok(json!([{"name": "mh-p-a-b", "phase": "Ready"}]))],
        );
    }

    fn put(env: &Env, rel: &str) {
        let p = env.dir.path().join("shares").join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b"x").unwrap();
    }

    fn shares(env: &Env) -> std::path::PathBuf {
        env.dir.path().join("shares")
    }

    #[tokio::test]
    async fn clear_sandbox_deletes_with_osh_and_takes_already_gone() {
        let env = setup(1);
        env.fake.sim().start_meanwhile("bob/T-0001", "u1");
        assert_eq!(
            env.runner
                .clear_sandbox("bob", "mh-p-bob", false, &[])
                .await,
            Ok(())
        );
        assert_eq!(env.fake.sim().deleted(), vec!["mh-p-bob".to_string()]);
        // Again: osh answers that it is already gone, which is done too.
        assert_eq!(
            env.runner
                .clear_sandbox("bob", "mh-p-bob", false, &[])
                .await,
            Ok(())
        );
    }

    #[tokio::test]
    async fn clear_sandbox_failure_is_an_error() {
        let env = setup(1);
        env.fake.sim().refuse_delete(Some("busy"));
        let m = env
            .runner
            .clear_sandbox("bob", "mh-p-bob", false, &[])
            .await
            .unwrap_err();
        assert!(m.contains("mh-p-bob") && m.contains("busy"), "{m}");
    }

    #[tokio::test]
    async fn clear_sandbox_failure_still_ends_the_projects_sessions() {
        let env = setup(1);
        env.fake.sim().start_meanwhile("bob/T-0001", "u1");
        env.fake.sim().start_meanwhile("bob/T-0002", "u2");
        env.fake.sim().start_meanwhile("other/T-0001", "u3");
        env.fake.sim().refuse_delete(Some("busy"));
        let tickets = ["bob/T-0001".to_string(), "bob/T-0002".to_string()];
        let m = env
            .runner
            .clear_sandbox("bob", "mh-p-bob", false, &tickets)
            .await
            .unwrap_err();
        assert!(m.contains("mh-p-bob") && m.contains("busy"), "{m}");
        assert_eq!(env.fake.sim().kills("bob/T-0001"), 1);
        assert_eq!(env.fake.sim().kills("bob/T-0002"), 1);
        assert_eq!(env.fake.sim().kills("other/T-0001"), 0);
        assert!(env.fake.sim().deleted().is_empty());
    }

    #[tokio::test]
    async fn clear_sandbox_failure_stops_ending_sessions_at_the_first_exec_error() {
        let env = setup(1);
        env.fake.sim().refuse_delete(Some("busy"));
        env.fake.sim().fail_exec(Some("down"));
        let tickets = ["bob/T-0001".to_string(), "bob/T-0002".to_string()];
        let m = env
            .runner
            .clear_sandbox("bob", "mh-p-bob", false, &tickets)
            .await
            .unwrap_err();
        assert!(m.contains("busy"), "{m}");
        assert_eq!(env.fake.sim().exec_failed(), 1);
    }

    #[tokio::test]
    async fn clear_sandbox_shared_cleans_only_the_projects_tickets_and_clone() {
        let env = setup(1);
        shared_sandbox(&env);
        env.fake.script("sandbox_exec", vec![exit(0, "")]);
        let tickets = ["a.b/T-0001".to_string(), "a_b/T-0001".to_string()];
        assert_eq!(
            env.runner
                .clear_sandbox("a.b", "mh-p-a-b", true, &tickets)
                .await,
            Ok(())
        );
        let calls = calls_of(&env.fake, "sandbox_exec");
        let argv: Vec<Value> = calls.iter().map(|c| c["argv"].clone()).collect();
        let id: millhouse::ticket_id::TicketId = "a.b/T-0001".parse().unwrap();
        assert_eq!(
            argv,
            vec![
                json!([
                    "sh",
                    "-c",
                    CLEANUP_SCRIPT,
                    "sh",
                    "a.b",
                    id.branch(),
                    files("a.b/T-0001").dir,
                    flat("a.b/T-0001"),
                ]),
                json!(["sh", "-c", REMOVE_CLONE_SCRIPT, "sh", "a.b"]),
            ]
        );
        assert_eq!(id.branch(), "millhouse/a.b/T-0001");
        assert_eq!(files("a.b/T-0001").dir, "/sandbox/tickets/a_db-T-0001");
        assert!(calls.iter().all(|c| c["name"] == "mh-p-a-b"));
        assert!(calls_of(&env.fake, "sandbox_delete").is_empty());
        assert!(env.fake.sim().deleted().is_empty());
    }

    #[tokio::test]
    async fn clear_sandbox_shared_cancels_the_projects_recorded_jobs_and_cleans_their_tickets() {
        let env = setup(1);
        shared_sandbox(&env);
        env.fake.script("sandbox_exec", vec![exit(0, "")]);
        env.fake.script("job_cancel", vec![Ok(json!({"ok": true}))]);
        for (ticket, job) in [("a.b/T-0002", "j-ab"), ("a_b/T-0001", "j-other")] {
            env.state
                .put(RunRecord {
                    ticket: ticket.into(),
                    sandbox: "mh-p-a-b".into(),
                    stage: "agent".into(),
                    job: Some(job.into()),
                    plan: None,
                    asked: None,
                    session: None,
                })
                .unwrap();
        }
        assert_eq!(
            env.runner
                .clear_sandbox("a.b", "mh-p-a-b", true, &["a.b/T-0001".into()])
                .await,
            Ok(())
        );
        let cancelled: Vec<Value> = calls_of(&env.fake, "job_cancel")
            .into_iter()
            .map(|a| a["job"].clone())
            .collect();
        assert_eq!(cancelled, [json!("j-ab")]);
        let cleaned: Vec<Value> = calls_of(&env.fake, "sandbox_exec")
            .into_iter()
            .filter(|a| a["argv"][2] == CLEANUP_SCRIPT)
            .map(|a| a["argv"][7].clone())
            .collect();
        assert_eq!(cleaned, [json!("a_db-T-0001"), json!("a_db-T-0002")]);
    }

    #[tokio::test]
    async fn clear_sandbox_shared_lock_busy_is_an_error() {
        let env = setup(1);
        shared_sandbox(&env);
        env.fake
            .script("sandbox_exec", vec![exit(4, "busy: timed out waiting for")]);
        let m = env
            .runner
            .clear_sandbox("a.b", "mh-p-a-b", true, &["a.b/T-0001".into()])
            .await
            .unwrap_err();
        assert!(m.contains("busy"), "{m}");
    }

    #[tokio::test]
    async fn clear_sandbox_shared_without_the_sandbox_is_done() {
        let env = setup(1);
        env.fake.script("sandbox_list", vec![Ok(json!([]))]);
        assert_eq!(
            env.runner
                .clear_sandbox("a.b", "mh-p-a-b", true, &["a.b/T-0001".into()])
                .await,
            Ok(())
        );
        assert!(calls_of(&env.fake, "sandbox_exec").is_empty());
    }

    #[tokio::test]
    async fn forget_project_drops_state_images_and_share() {
        let env = setup(1);
        put(&env, "mh-p-bob/attachments/bob-T-0001/f");
        put(&env, ".message-images/bob-T-0001/i.png");
        put(&env, ".message-images/bobby-T-0001/i.png");
        env.state
            .update_ticket("bob/T-0001", |t| {
                t.queue.push(Queued {
                    text: "hi".into(),
                    target: None,
                    queued_at: time::OffsetDateTime::UNIX_EPOCH,
                    images: vec![],
                })
            })
            .unwrap();
        assert_eq!(
            env.runner.forget_project("bob", "mh-p-bob", false).await,
            Ok(())
        );
        let s = shares(&env);
        assert!(!s.join("mh-p-bob").exists());
        assert!(!s.join(".message-images/bob-T-0001").exists());
        assert!(s.join(".message-images/bobby-T-0001/i.png").exists());
        assert_eq!(env.state.ticket("bob/T-0001"), TicketState::default());
    }

    #[tokio::test]
    async fn forget_project_shared_keeps_the_others_copies() {
        let env = setup(1);
        put(&env, "mh-p-a-b/attachments/a_db-T-0001/f");
        put(&env, "mh-p-a-b/attachments/a__b-T-0001/f");
        assert_eq!(
            env.runner.forget_project("a.b", "mh-p-a-b", true).await,
            Ok(())
        );
        let s = shares(&env).join("mh-p-a-b/attachments");
        assert!(!s.join("a_db-T-0001").exists());
        assert!(s.join("a__b-T-0001/f").exists());
    }

    #[tokio::test]
    async fn forget_project_without_a_shares_folder_is_done() {
        let env = setup(1);
        assert_eq!(
            env.runner.forget_project("bob", "mh-p-bob", false).await,
            Ok(())
        );
    }

    #[tokio::test]
    async fn start_with_sets_the_project_teardown() {
        let env = setup(1);
        let status = RunnerStatus::default();
        assert!(status.project_teardown().is_none());
        let (changes, _keep) = broadcast::channel(8);
        let h = start_with(
            env.runner.clone(),
            Duration::from_secs(3600),
            changes,
            status.clone(),
            OshClient::new(FakeTransport::new()),
        )
        .await;
        let teardown = status.project_teardown().expect("set by start_with");
        let stop = Teardown::Stop {
            project: "bob".into(),
        };
        assert_eq!(teardown(stop).await, Ok(()));
        let clear = Teardown::Sandbox {
            project: "bob".into(),
            sandbox: "mh-p-bob".into(),
            shared: false,
            tickets: vec![],
        };
        assert_eq!(teardown(clear).await, Ok(()));
        assert_eq!(env.fake.sim().deleted(), vec!["mh-p-bob".to_string()]);
        let forget = Teardown::Forget {
            project: "bob".into(),
            sandbox: "mh-p-bob".into(),
            shared: false,
        };
        assert_eq!(teardown(forget).await, Ok(()));
        h.abort();
    }
}

// ---- Mac-only work: a command only macOS has, run in the Linux sandbox ----

mod mac_only {
    use super::*;
    use millhouse::mac_only::question;

    const NOT_FOUND: &str = "/bin/bash: line 1: xcodebuild: command not found";

    fn line(kind: &str, fields: Value) -> Value {
        let mut l = json!({"v": 1, "at": "2026-11-26T10:00:00Z", "kind": kind});
        l.as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        l
    }

    /// A `Bash` tool use and its result, as transcript lines.
    fn bash_run(id: &str, command: &str, out: &str) -> [String; 2] {
        [
            json!({"type": "assistant", "message": {"content": [{"type": "tool_use",
                "id": id, "name": "Bash", "input": {"command": command}}]}})
            .to_string(),
            json!({"type": "user", "message": {"content": [{"type": "tool_result",
                "tool_use_id": id, "content": out, "is_error": true}]}})
            .to_string(),
        ]
    }

    fn controls(env: &Env, id: &str, op: &str) -> Vec<Value> {
        env.fake
            .sim()
            .controls(id)
            .into_iter()
            .filter(|c| c["op"] == op)
            .collect()
    }

    fn nexts(env: &Env, id: &str) -> usize {
        controls(env, id, "next").len()
    }

    fn given_is(env: &Env, id: &str, step: &str) -> bool {
        env.state
            .get(id)
            .and_then(|r| r.session)
            .is_some_and(|s| s.view.given.as_deref() == Some(step))
    }

    fn has(t: &Ticket, text: &str) -> bool {
        t.history.iter().any(|h| h.text.contains(text))
    }

    fn asks(t: &Ticket) -> usize {
        t.history
            .iter()
            .filter(|h| h.text.starts_with("agent asks: "))
            .count()
    }

    fn stop(env: &Env, id: &str) {
        env.fake.sim().emit(
            id,
            line(
                "stop",
                json!({"reported": false, "nudged": false, "blocked": false}),
            ),
        );
    }

    /// The agent step works on (its turn does not end) and runs `xcodebuild`, which is not
    /// found; within a tally the ticket is `needs_you` with millhouse's question.
    async fn hit() -> (Env, String) {
        let env = setup(1);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        env.fake.sim().replies(&id, vec![AutoReply::Hang]);
        env.runner.tick().await;
        eventually(|| given_is(&env, &id, "2")).await;
        let [a, b] = bash_run("t1", "xcodebuild -version", NOT_FOUND);
        env.fake.sim().session_file(&id, &[&a, &b]);
        eventually(|| ticket(&env, &id).status == Status::NeedsYou).await;
        (env, id)
    }

    #[tokio::test(start_paused = true)]
    async fn a_hit_asks_the_owner_and_the_answer_goes_on_with_the_step() {
        let (env, id) = hit().await;
        let t = ticket(&env, &id);
        let q = t.question.as_ref().expect("question");
        assert_eq!(q.text, question("xcodebuild", "agent"));
        assert_eq!(q.step, "agent");
        assert_eq!(
            controls(&env, &id, "ask"),
            [json!({"op": "ask", "step": "2"})]
        );
        let rec = env.state.get(&id).unwrap();
        assert_eq!(rec.asked.unwrap().mac_only.as_deref(), Some("xcodebuild"));
        let plan = rec.plan.unwrap();
        assert_eq!(
            plan.steps[plan.index].mac_only.as_deref(),
            Some("xcodebuild")
        );
        // The agent's turn ends by itself; the answer is typed at that stop.
        stop(&env, &id);
        env.runner
            .answer(&id, "built it on my Mac: ok")
            .await
            .unwrap();
        env.runner.wait_idle().await;
        assert_eq!(env.fake.sim().typed(&id), ["built it on my Mac: ok"]);
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        assert!(has(&t, "answered: built it on my Mac: ok"));
        assert_eq!(asks(&t), 1);
        // No retry was spent: one agent step, one pull request step.
        assert_eq!(nexts(&env, &id), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn a_hit_in_a_sub_agent_and_the_main_session_gives_one_question() {
        let env = setup(1);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        env.fake.sim().replies(&id, vec![AutoReply::Hang]);
        env.runner.tick().await;
        eventually(|| given_is(&env, &id, "2")).await;
        let [a, b] = bash_run("s1", "xcrun simctl list", "bash: xcrun: command not found");
        env.fake
            .sim()
            .subagent_file(&id, "agent-a1.jsonl", &[&a, &b]);
        eventually(|| ticket(&env, &id).status == Status::NeedsYou).await;
        assert_eq!(
            ticket(&env, &id).question.unwrap().text,
            question("xcrun", "agent")
        );
        let [c, d] = bash_run("t1", "codesign -v app", "sh: 1: codesign: not found");
        env.fake.sim().session_file(&id, &[&c, &d]);
        tokio::time::sleep(Duration::from_secs(70)).await;
        let t = ticket(&env, &id);
        assert_eq!(asks(&t), 1, "{:#?}", t.history);
        assert_eq!(controls(&env, &id, "ask").len(), 1);
        stop(&env, &id);
        env.runner.answer(&id, "done on the Mac").await.unwrap();
        env.runner.wait_idle().await;
        assert_eq!(ticket(&env, &id).status, Status::InReview);
    }

    #[tokio::test(start_paused = true)]
    async fn no_question_of_millhouse_while_the_agent_asked_already() {
        let env = setup(1);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        env.fake.sim().replies(
            &id,
            vec![AutoReply::Ask("I need a Mac for xcodebuild".into())],
        );
        let [a, b] = bash_run("t1", "xcodebuild", NOT_FOUND);
        env.fake.sim().session_file(&id, &[&a, &b]);
        env.runner.tick().await;
        eventually(|| ticket(&env, &id).status == Status::NeedsYou).await;
        tokio::time::sleep(Duration::from_secs(70)).await;
        let t = ticket(&env, &id);
        assert_eq!(
            t.question.as_ref().unwrap().text,
            "I need a Mac for xcodebuild"
        );
        assert!(controls(&env, &id, "ask").is_empty());
        // The hit was seen (and recorded, so it is not asked about later in the step).
        let plan = env.state.get(&id).unwrap().plan.unwrap();
        assert_eq!(
            plan.steps[plan.index].mac_only.as_deref(),
            Some("xcodebuild")
        );
        env.runner.answer(&id, "done").await.unwrap();
        env.runner.wait_idle().await;
        assert_eq!(ticket(&env, &id).status, Status::InReview);
    }

    #[tokio::test(start_paused = true)]
    async fn step_stuck_after_a_hit_is_no_roadblock_and_clears_reported() {
        let env = setup(1);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        // The hit is read at the report: the tally runs then too.
        let [a, b] = bash_run("t1", "xcodebuild build", NOT_FOUND);
        env.fake.sim().session_file(&id, &[&a, &b]);
        env.fake
            .sim()
            .replies(&id, vec![AutoReply::Stuck("there is no Xcode here".into())]);
        env.runner.tick().await;
        eventually(|| ticket(&env, &id).status == Status::NeedsYou).await;
        let t = ticket(&env, &id);
        assert_eq!(
            t.question.as_ref().unwrap().text,
            question("xcodebuild", "agent")
        );
        assert!(has(&t, "there is no Xcode here"), "{:#?}", t.history);
        // `mac_hit` asked at the report, which cleared `reported`: no second `ask`.
        assert_eq!(controls(&env, &id, "ask").len(), 1);
        env.runner.answer(&id, "I built it, go on").await.unwrap();
        env.runner.wait_idle().await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        assert!(
            !has(&t, "roadblock") && !has(&t, "gave up"),
            "{:#?}",
            t.history
        );
        assert_eq!(nexts(&env, &id), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn step_stuck_when_the_ask_control_fails_drops_the_question_and_is_a_roadblock() {
        let (env, id) = hit().await;
        env.fake.sim().fail_control(&id, "ask");
        env.fake.sim().emit(
            &id,
            line(
                "step_stuck",
                json!({"step": "2", "reason": "there is no Xcode here"}),
            ),
        );
        stop(&env, &id);
        // Before the fix the step sat idle here, reported and asking nothing.
        bounded(env.runner.wait_idle()).await;
        // Judged as a roadblock: the agent step of this plan has no retry.
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::Blocked, "{:#?}", t.history);
        assert!(
            has(&t, "agent stuck: there is no Xcode here"),
            "{:#?}",
            t.history
        );
        assert!(
            has(&t, "millhouse: question withdrawn, it could not be kept"),
            "{:#?}",
            t.history
        );
        assert!(t.question.is_none());
        assert!(!has(&t, "the agent is stuck:"), "{:#?}", t.history);
        assert_eq!(controls(&env, &id, "unask").len(), 1);
        assert_eq!(nexts(&env, &id), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn step_done_after_a_hit_withdraws_the_question() {
        let (env, id) = hit().await;
        env.fake.sim().emit(
            &id,
            line(
                "step_done",
                json!({"step": "2", "result": "pass", "summary": "used a Linux check"}),
            ),
        );
        stop(&env, &id);
        env.runner.wait_idle().await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        assert!(t.question.is_none());
        assert!(has(
            &t,
            "millhouse: question withdrawn, the agent finished the step"
        ));
        assert!(!has(&t, "question dropped"));
        assert_eq!(controls(&env, &id, "unask").len(), 1);
        assert_eq!(nexts(&env, &id), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn ask_owner_after_a_hit_is_a_comment_and_the_question_stays() {
        let (env, id) = hit().await;
        env.fake.sim().asks(&id, "may I skip the iOS build?");
        eventually(|| has(&ticket(&env, &id), "may I skip the iOS build?")).await;
        let t = ticket(&env, &id);
        assert_eq!(
            t.question.as_ref().unwrap().text,
            question("xcodebuild", "agent")
        );
        assert_eq!(asks(&t), 1);
        env.runner.answer(&id, "skip it").await.unwrap();
        env.runner.wait_idle().await;
        assert_eq!(ticket(&env, &id).status, Status::InReview);
    }

    #[tokio::test(start_paused = true)]
    async fn a_report_that_handled_the_missing_command_asks_nothing() {
        let env = setup(1);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        let [a, b] = bash_run("t1", "xcodebuild -version", NOT_FOUND);
        env.fake.sim().session_file(&id, &[&a, &b]);
        run_once(&env).await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        assert_eq!(asks(&t), 0);
        assert!(controls(&env, &id, "ask").is_empty());
    }
}

#[tokio::test]
async fn the_spec_uses_the_projects_image_and_leaves_groups_to_osh_by_default() {
    let env = setup(1);
    project_file(
        &env,
        "foo",
        &format!(
            "context = \"personal\"\nimage = \"mh-tc-3f9c1a7e:latest\"\n{CREATED}\n[[toolchains]]\nid = \"zig\"\nsource = \"owner\"\n"
        ),
    );
    let id = queued_project(&env, "foo", &[]);
    script_run(&env.fake, done());
    run_once(&env).await;
    assert_eq!(ticket(&env, &id).status, Status::InReview);
    let spec = &calls_of(&env.fake, "sandbox_apply")[0]["spec"];
    assert_eq!(spec["image"], json!("mh-tc-3f9c1a7e:latest"));
    assert!(spec.get("toolchains").is_none(), "{spec}");
}

#[tokio::test]
async fn a_context_with_its_own_groups_gets_the_groups_its_projects_need() {
    let cfg = format!("{PERSONAL}toolchains = [\"github\"]\n");
    let env = setup_with(1, &cfg);
    project_file(
        &env,
        "my.app",
        &format!(
            "context = \"personal\"\n{CREATED}\n[[toolchains]]\nid = \"zig\"\nsource = \"owner\"\n"
        ),
    );
    // another project of the same sandbox (`.` and `_` give one slug)
    project_file(
        &env,
        "my_app",
        &format!(
            "context = \"personal\"\n{CREATED}\n[[toolchains]]\nid = \"go\"\nsource = \"owner\"\n"
        ),
    );
    let id = queued_project(&env, "my.app", &[]);
    script_run(&env.fake, done());
    run_once(&env).await;
    assert_eq!(ticket(&env, &id).status, Status::InReview);
    let spec = &calls_of(&env.fake, "sandbox_apply")[0]["spec"];
    assert_eq!(spec["image"], json!("claude-code:latest"));
    assert_eq!(spec["toolchains"], json!(["github", "go", "zig"]));
}

// ---- Claude token health ----

mod claude_token {
    use super::*;
    use millhouse::claude_login::{NO_PROVIDER, NO_PROVIDER_MARK, TokenHealth, TokenState};
    use millhouse::runner_state::WaitReason;

    const BAD_JSON: &str = include_str!("fixtures/session/claude-p-bad-token.json");
    const OK_JSON: &str = r#"{"type":"result","is_error":false,"result":"OK"}"#;
    const P: &str = "claude-code";

    fn smoke(code: i64, out: &str, err: &str) -> Result<Value, OshError> {
        Ok(json!({"exit_code": code, "stdout": out, "stderr": err}))
    }

    fn bad() -> TokenHealth {
        TokenHealth {
            state: TokenState::Bad,
            checked_at: None,
            reason: "401".into(),
            warn: false,
        }
    }

    fn state<T: OshTransport>(env: &Env<T>) -> TokenState {
        env.status
            .claude_token(P)
            .map(|h| h.state)
            .unwrap_or_default()
    }

    fn listed(names: &[(&str, &str)]) -> Result<Value, OshError> {
        Ok(json!(
            names
                .iter()
                .map(|(n, p)| json!({"name": n, "phase": p}))
                .collect::<Vec<_>>()
        ))
    }

    #[tokio::test(start_paused = true)]
    async fn a_login_error_checks_the_token_in_the_tickets_sandbox_and_the_step_waits() {
        let env = setup(2);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        env.fake
            .script("claude_smoke", vec![smoke(1, BAD_JSON, "")]);
        env.fake.sim().replies(
            &id,
            vec![AutoReply::ApiError(
                json!({"error": "authentication_error"}),
            )],
        );
        env.runner.tick().await;
        eventually(|| state(&env) == TokenState::Bad).await;
        assert_eq!(env.fake.smokes(), ["mh-p-app"]);
        let h = env.status.claude_token(P).unwrap();
        assert!(h.reason.contains("401"), "{}", h.reason);
        assert!(h.checked_at.is_some());
        tokio::time::sleep(Duration::from_secs(120)).await;
        // The step waits at its stop: no roadblock, no retry.
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::Working);
        assert!(
            t.history
                .iter()
                .all(|h| !h.text.contains("hit a roadblock")),
            "{:#?}",
            t.history
        );
        assert_eq!(env.fake.smokes().len(), 1);
        // Another ticket of the context stays queued while the token is bad.
        let id2 = queued(&env, Priority::Normal, Context::Personal);
        env.runner.tick().await;
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert_eq!(ticket(&env, &id2).status, Status::Queued);
        assert!(env.fake.sim().starts(&id2).is_empty());
    }

    /// The `next` controls of ticket `id` that carry the renewed-login prompt.
    fn renewals(env: &Env, id: &str) -> usize {
        env.fake
            .sim()
            .controls(id)
            .iter()
            .filter(|c| {
                c["op"] == "next"
                    && c["prompt"].as_str() == Some(&millhouse::playbook::renewed_prompt("2"))
            })
            .count()
    }

    #[tokio::test(start_paused = true)]
    async fn a_step_that_failed_with_a_login_error_is_resumed_once_the_token_is_ok() {
        let env = setup(1);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        env.fake.script(
            "claude_smoke",
            vec![smoke(1, BAD_JSON, ""), smoke(0, OK_JSON, "")],
        );
        env.fake.sim().replies(
            &id,
            vec![AutoReply::ApiError(
                json!({"error": "authentication_failed"}),
            )],
        );
        env.runner.tick().await;
        eventually(|| state(&env) == TokenState::Bad).await;
        tokio::time::sleep(Duration::from_secs(30)).await;
        assert_eq!(env.fake.sim().starts(&id).len(), 1);
        assert_eq!(ticket(&env, &id).status, Status::Working);
        // The owner fixed the token: the owner's check says ok.
        env.fake
            .script("sandbox_list", vec![listed(&[("mh-p-app", "Ready")])]);
        let h = env.runner.recheck_claude_token(P).await;
        assert_eq!(h.state, TokenState::Ok, "{}", h.reason);
        tokio::time::timeout(Duration::from_secs(900), env.runner.wait_idle())
            .await
            .expect("the run ends");
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        // A new process on the same conversation (it reads the new token), told to go on.
        let starts = env.fake.sim().starts(&id);
        assert_eq!(starts.len(), 2, "{starts:?}");
        assert_eq!(
            (&starts[1][3], starts[1][4].as_str()),
            (&starts[0][3], "resume")
        );
        assert_eq!(renewals(&env, &id), 1);
        assert!(
            t.history
                .iter()
                .any(|h| h.text.contains("resumed with the renewed Claude login")),
            "{:#?}",
            t.history
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_login_error_with_a_token_that_passes_its_check_resumes_the_step() {
        // The session held an old value: nothing pauses, the step goes on in a new process.
        let env = setup(1);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        env.fake.script("claude_smoke", vec![smoke(0, OK_JSON, "")]);
        env.fake.sim().replies(
            &id,
            vec![AutoReply::ApiError(
                json!({"error": "authentication_error"}),
            )],
        );
        env.runner.tick().await;
        tokio::time::timeout(Duration::from_secs(900), env.runner.wait_idle())
            .await
            .expect("the run ends");
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        assert_eq!(env.fake.sim().starts(&id).len(), 2);
        assert_eq!(renewals(&env, &id), 1);
        assert_eq!(state(&env), TokenState::Ok);
        // One error, one smoke test, one comment; no false "waits for the owner".
        assert_eq!(env.fake.smokes().len(), 1, "{:?}", env.fake.smokes());
        let said = |w: &str| t.history.iter().filter(|h| h.text.contains(w)).count();
        assert_eq!(
            said("Claude login error, the step waits"),
            1,
            "{:#?}",
            t.history
        );
        assert_eq!(said("again with a token"), 0, "{:#?}", t.history);
    }

    #[tokio::test(start_paused = true)]
    async fn a_second_login_error_after_a_renewal_with_no_bad_check_between_waits() {
        let env = setup(1);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        env.fake.script(
            "claude_smoke",
            vec![smoke(0, OK_JSON, ""), smoke(0, OK_JSON, "")],
        );
        let login = || AutoReply::ApiError(json!({"error": "authentication_error"}));
        env.fake.sim().replies(&id, vec![login(), login()]);
        env.runner.tick().await;
        eventually(|| env.fake.smokes().len() == 2).await;
        tokio::time::sleep(Duration::from_secs(60)).await;
        // Renewed once; the second time it waits for the owner (no loop of restarts).
        assert_eq!(env.fake.sim().starts(&id).len(), 2);
        assert_eq!(renewals(&env, &id), 1);
        assert_eq!(ticket(&env, &id).status, Status::Working);
        // The second, real failure was handled (checked, said so once), not swallowed.
        let t = ticket(&env, &id);
        let said = |w: &str| t.history.iter().filter(|h| h.text.contains(w)).count();
        assert_eq!(said("again with a token"), 1, "{:#?}", t.history);
    }

    /// Records what `osh mcp provider update` would be given.
    #[derive(Default)]
    struct Updates {
        seen: std::sync::Mutex<Vec<(String, String)>>,
        reply: std::sync::Mutex<Option<String>>,
    }

    struct UpdatesRef(Arc<Updates>);

    impl millhouse::setup::guided::ProviderAdd for UpdatesRef {
        fn add(&self, _: &str, _: &str) -> Result<(), String> {
            Err("not used".into())
        }
        fn update(&self, name: &str, credential: &str) -> Result<(), String> {
            self.0
                .seen
                .lock()
                .unwrap()
                .push((name.into(), credential.into()));
            match self.0.reply.lock().unwrap().clone() {
                Some(e) => Err(e),
                None => Ok(()),
            }
        }
    }

    fn pasted(s: &str) -> millhouse::claude_login::Pasted {
        millhouse::claude_login::Pasted::new(s.to_string())
    }

    fn on_osh() -> Result<Value, OshError> {
        Ok(json!({"providers_existing": [{"provider": "claude-code", "type": "claude"}]}))
    }

    /// Counts how many updates run at once.
    #[derive(Default)]
    struct Overlap {
        now: std::sync::atomic::AtomicUsize,
        most: std::sync::atomic::AtomicUsize,
    }

    impl millhouse::setup::guided::ProviderAdd for Overlap {
        fn add(&self, _: &str, _: &str) -> Result<(), String> {
            Err("not used".into())
        }
        fn update(&self, _: &str, _: &str) -> Result<(), String> {
            use std::sync::atomic::Ordering::SeqCst;
            let n = self.now.fetch_add(1, SeqCst) + 1;
            self.most.fetch_max(n, SeqCst);
            std::thread::sleep(Duration::from_millis(100));
            self.now.fetch_sub(1, SeqCst);
            Ok(())
        }
    }

    #[tokio::test]
    async fn two_pasted_tokens_are_stored_one_after_the_other() {
        let env = setup(1);
        let o = Arc::new(Overlap::default());
        env.runner.set_provider_update(o.clone());
        env.fake.script(
            "sandbox_options",
            vec![on_osh(), on_osh(), on_osh(), on_osh()],
        );
        let (a, b) = (pasted("tok-test-one"), pasted("tok-test-two"));
        let _ = tokio::join!(
            env.runner.store_claude_token(P, &a, true),
            env.runner.store_claude_token(P, &b, true)
        );
        let most = o.most.load(std::sync::atomic::Ordering::SeqCst);
        assert_eq!(most, 1, "two updates ran at once");
    }

    #[tokio::test(start_paused = true)]
    async fn a_pasted_token_is_stored_then_checked_and_lifts_the_pause() {
        use millhouse::claude_login::TokenStoreError;
        let env = setup(1);
        let up = Arc::new(Updates::default());
        env.runner
            .set_provider_update(Arc::new(UpdatesRef(up.clone())));
        env.status.set_claude_token(P, bad());
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        // Refused before osh is asked: empty, a space inside, too long, another provider.
        for (t, p) in [
            ("  \n", P),
            ("tok a", P),
            (&*"a".repeat(513), P),
            ("tok-test-value", "other"),
        ] {
            let e = env.runner.store_claude_token(p, &pasted(t), false).await;
            assert!(
                matches!(
                    e,
                    Err(TokenStoreError::Invalid(_) | TokenStoreError::Unknown(_))
                ),
                "{t:?} {p}: {e:?}"
            );
            assert!(
                !format!("{e:?}").contains("other"),
                "echoed the provider: {e:?}"
            );
        }
        // osh does not have it.
        env.fake.script(
            "sandbox_options",
            vec![Ok(json!({"providers_existing": []})), on_osh(), on_osh()],
        );
        let e = env
            .runner
            .store_claude_token(P, &pasted("tok-test-value"), true)
            .await;
        assert!(matches!(e, Err(TokenStoreError::Unknown(_))), "{e:?}");
        assert!(up.seen.lock().unwrap().is_empty());
        // osh refuses it: the error never holds the token, nothing changes.
        *up.reply.lock().unwrap() = Some("osh: mcp: bad tok-test-value".into());
        let e = env
            .runner
            .store_claude_token(P, &pasted(" tok-test-value\n"), true)
            .await;
        let Err(TokenStoreError::Failed(why)) = e else {
            panic!("{e:?}")
        };
        assert!(!why.contains("tok-test-value"), "{why}");
        assert_eq!(state(&env), TokenState::Bad);
        // Stored (trimmed), then checked in a ready sandbox: ok lifts the pause.
        *up.reply.lock().unwrap() = None;
        env.fake
            .script("sandbox_list", vec![listed(&[("mh-p-app", "Ready")])]);
        env.fake.script("claude_smoke", vec![smoke(0, OK_JSON, "")]);
        let h = env
            .runner
            .store_claude_token(P, &pasted("tok-test-value\n"), true)
            .await
            .unwrap();
        assert_eq!(h.state, TokenState::Ok, "{}", h.reason);
        assert_eq!(
            up.seen.lock().unwrap().last().unwrap(),
            &(P.to_string(), "tok-test-value".to_string())
        );
        assert_eq!(env.fake.smokes(), ["mh-p-app"]);
        // The token never went to osh's MCP server (only to the CLI's stdin).
        assert!(
            !format!("{:?}", env.fake.calls()).contains("tok-test-value"),
            "{:?}",
            env.fake.calls()
        );
        tokio::time::timeout(Duration::from_secs(900), run_once(&env))
            .await
            .unwrap();
        assert_eq!(ticket(&env, &id).status, Status::InReview);
    }

    #[tokio::test(start_paused = true)]
    async fn without_a_way_to_reach_osh_nothing_is_stored() {
        use millhouse::claude_login::TokenStoreError;
        let env = setup(1);
        env.fake.script("sandbox_options", vec![on_osh()]);
        let e = env
            .runner
            .store_claude_token(P, &pasted("tok-test-value"), true)
            .await;
        assert!(matches!(e, Err(TokenStoreError::Failed(_))), "{e:?}");
    }

    /// A fake `claude` on its own `PATH` for the pre-check: it notes each run (never the
    /// token) in `ran`, then prints `out` and exits with `code`.
    fn host_claude(
        dir: &std::path::Path,
        out: &str,
        code: i32,
    ) -> (
        Arc<millhouse::claude_precheck::HostClaude>,
        std::path::PathBuf,
    ) {
        use std::os::unix::fs::PermissionsExt;
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let (ran, printed) = (dir.join("ran"), dir.join("out"));
        std::fs::write(&printed, out).unwrap();
        let script = format!(
            "#!/bin/sh\necho run >> '{}'\ncat '{}'\nexit {code}\n",
            ran.display(),
            printed.display()
        );
        let p = bin.join("claude");
        std::fs::write(&p, script).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        let h = millhouse::claude_precheck::HostClaude {
            places: millhouse::programs::Places {
                path: Some(std::env::join_paths([bin, "/bin".into(), "/usr/bin".into()]).unwrap()),
                fallbacks: vec![],
            },
            limit: Duration::from_secs(20),
            temp_in: Some(dir.to_path_buf()),
        };
        (Arc::new(h), ran)
    }

    fn runs(ran: &std::path::Path) -> usize {
        std::fs::read_to_string(ran)
            .unwrap_or_default()
            .lines()
            .count()
    }

    // Real time: the pre-check waits on a real process.
    #[tokio::test]
    async fn a_pasted_token_is_checked_before_it_is_stored() {
        use millhouse::claude_login::TokenStoreError;
        let d = tempfile::tempdir().unwrap();
        let env = setup(1);
        let up = Arc::new(Updates::default());
        env.runner
            .set_provider_update(Arc::new(UpdatesRef(up.clone())));
        env.status.set_claude_token(P, bad());
        env.fake.script("sandbox_options", vec![on_osh(); 5]);
        // No pre-check on this server: nothing stored, the owner may store it anyway.
        let e = env
            .runner
            .store_claude_token(P, &pasted("tok-test-value"), false)
            .await;
        assert!(matches!(e, Err(TokenStoreError::Unchecked(_))), "{e:?}");
        // Refused by Claude: nothing stored, the token in use stays, the reason is said.
        let (h, ran) = host_claude(d.path(), BAD_JSON, 1);
        env.runner.set_token_precheck(h);
        let e = env
            .runner
            .store_claude_token(P, &pasted("tok-test-value"), false)
            .await;
        let Err(TokenStoreError::Refused(why)) = e else {
            panic!("{e:?}")
        };
        assert_eq!(
            why,
            "this token was refused by Claude: Failed to authenticate. API Error: 401 OAuth access token is invalid."
        );
        assert_eq!(runs(&ran), 1);
        assert!(
            up.seen.lock().unwrap().is_empty(),
            "a refused token was stored"
        );
        assert_eq!(state(&env), TokenState::Bad);
        assert!(env.fake.smokes().is_empty());
        // Could not check (offline): nothing stored either.
        let (h, ran) = host_claude(d.path(), "Unable to connect to Anthropic services", 1);
        env.runner.set_token_precheck(h);
        let e = env
            .runner
            .store_claude_token(P, &pasted("tok-test-value"), false)
            .await;
        let Err(TokenStoreError::Unchecked(why)) = e else {
            panic!("{e:?}")
        };
        assert_eq!(
            why,
            "could not check the token: Unable to connect to Anthropic services"
        );
        assert!(up.seen.lock().unwrap().is_empty());
        // Store anyway: no pre-check runs, the token is stored, then checked as before.
        let before = runs(&ran);
        env.fake
            .script("sandbox_list", vec![listed(&[("mh-p-app", "Ready")]); 2]);
        env.fake.script(
            "claude_smoke",
            vec![smoke(0, OK_JSON, ""), smoke(0, OK_JSON, "")],
        );
        let h = env
            .runner
            .store_claude_token(P, &pasted("tok-test-value"), true)
            .await
            .unwrap();
        assert_eq!(h.state, TokenState::Ok, "{}", h.reason);
        assert_eq!(runs(&ran), before, "store anyway ran the pre-check");
        assert_eq!(up.seen.lock().unwrap().len(), 1);
        // Works: stored, then the sandbox check runs as today.
        let (h, ran) = host_claude(d.path(), OK_JSON, 0);
        env.runner.set_token_precheck(h);
        let before = runs(&ran);
        let h = env
            .runner
            .store_claude_token(P, &pasted("tok-test-two"), false)
            .await
            .unwrap();
        assert_eq!(h.state, TokenState::Ok, "{}", h.reason);
        assert_eq!(runs(&ran), before + 1);
        assert_eq!(
            up.seen.lock().unwrap().last().unwrap(),
            &(P.to_string(), "tok-test-two".to_string())
        );
        assert_eq!(env.fake.smokes(), ["mh-p-app", "mh-p-app"]);
    }

    #[tokio::test(start_paused = true)]
    async fn an_api_error_that_is_no_login_error_checks_nothing() {
        let env = setup(1);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        env.fake.sim().replies(
            &id,
            vec![AutoReply::ApiError(json!({"error": "model_not_found"}))],
        );
        env.runner.tick().await;
        eventually(|| {
            !ticket(&env, &id)
                .history
                .iter()
                .all(|h| !h.text.contains("API error"))
        })
        .await;
        tokio::time::sleep(Duration::from_secs(10)).await;
        assert!(env.fake.smokes().is_empty());
        assert!(env.status.claude_tokens().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_bad_token_keeps_queued_tickets_queued_until_it_leaves_bad() {
        let env = setup(1);
        env.status.set_claude_token(P, bad());
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        env.runner.tick().await;
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert_eq!(ticket(&env, &id).status, Status::Queued);
        assert!(env.fake.calls().iter().all(|(t, _)| t != "sandbox_apply"));
        env.status.set_claude_token(P, TokenHealth::unknown("x"));
        run_once(&env).await;
        assert_eq!(ticket(&env, &id).status, Status::InReview);
    }

    /// Marks the token bad at the run's `sandbox_apply`: the run is admitted, then meets
    /// the bad token before its Claude step.
    struct BadOnApply {
        fake: Arc<FakeTransport>,
        status: RunnerStatus,
    }

    impl OshTransport for BadOnApply {
        async fn call(&self, tool: &str, args: Value) -> Result<Value, OshError> {
            if tool == "sandbox_apply" {
                self.status.set_claude_token(P, bad());
            }
            self.fake.call(tool, args).await
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_claude_step_waits_for_a_new_token_without_its_slot() {
        let status = RunnerStatus::default();
        let s = status.clone();
        let env = setup_full(1, PERSONAL, false, status, POLL, move |f, _| BadOnApply {
            fake: f,
            status: s,
        });
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        env.runner.tick().await;
        eventually(|| {
            env.status.step_of(&id).and_then(|p| p.waiting) == Some(WaitReason::ClaudeToken)
        })
        .await;
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert!(env.fake.sim().starts(&id).is_empty());
        assert_eq!(ticket(&env, &id).status, Status::Working);
        env.status.set_claude_token(P, TokenHealth::unknown("x"));
        env.runner.wait_idle().await;
        assert_eq!(ticket(&env, &id).status, Status::InReview);
        assert_eq!(env.fake.sim().starts(&id).len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_step_the_session_never_takes_checks_the_token() {
        let env = setup_full(
            1,
            PERSONAL,
            false,
            RunnerStatus::default(),
            Duration::from_secs(1),
            |f, _| f,
        );
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        run_once(&env).await;
        assert_eq!(ticket(&env, &id).status, Status::InReview);
        assert!(env.fake.smokes().is_empty());
        env.fake.sim().finish(&id);
        env.store
            .set_status(&id, Status::Backlog, None, "owner")
            .unwrap();
        env.store.queue(&id, "owner").unwrap();
        env.fake.sim().defer_typing(&id);
        env.runner.tick().await;
        tokio::time::sleep(Duration::from_secs(320)).await;
        eventually(|| ticket(&env, &id).status == Status::Blocked).await;
        eventually(|| env.fake.smokes() == ["mh-p-app"]).await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_session_that_dies_at_start_checks_the_token() {
        let env = setup(1);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        env.fake.sim().die_at_start(&id);
        run_once(&env).await;
        eventually(|| env.fake.smokes() == ["mh-p-app"]).await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_check_runs_in_the_first_ready_sandbox_of_a_context_with_the_provider() {
        let env = setup_with(
            1,
            &format!(
                "{PERSONAL}[contexts.work]\nrepo_url_template = \"https://example.com/{{project}}.git\"\nproviders = []\n"
            ),
        );
        env.fake.script(
            "sandbox_list",
            vec![listed(&[
                ("mh-w-a", "Ready"),
                ("mh-p-b", "Provisioning"),
                ("other", "Ready"),
                ("mh-p-c", "Ready"),
            ])],
        );
        env.fake.script("claude_smoke", vec![smoke(0, OK_JSON, "")]);
        let h = env.runner.check_claude_token(P, None).await;
        assert_eq!(h.state, TokenState::Ok);
        assert_eq!(env.fake.smokes(), ["mh-p-c"]);
        assert_eq!(state(&env), TokenState::Ok);
        // The ticket's own sandbox is preferred.
        let h = env.runner.check_claude_token(P, Some("mh-p-z")).await;
        assert_eq!(h.state, TokenState::Ok);
        assert_eq!(env.fake.smokes(), ["mh-p-c", "mh-p-z"]);
    }

    #[tokio::test(start_paused = true)]
    async fn no_ready_sandbox_no_placeholder_and_osh_errors_are_unknown() {
        let env = setup(1);
        env.status.set_claude_token(P, bad());
        env.fake.script("sandbox_list", vec![listed(&[])]);
        // A background check that could not run says nothing about the token: `bad` stays.
        let h = env.runner.check_claude_token(P, None).await;
        assert_eq!((h.state, h.reason.as_str()), (TokenState::Bad, "401"));
        assert!(env.fake.smokes().is_empty());
        // The owner's recheck replaces it (while bad, often no sandbox is ready; the first
        // agent start is then the check), and the warning stays until `ok`.
        env.fake.script("sandbox_list", vec![listed(&[])]);
        let h = env.runner.recheck_claude_token(P).await;
        assert_eq!(
            (h.state, h.reason.as_str()),
            (TokenState::Unknown, "not checked: no sandbox running")
        );
        assert_eq!(state(&env), TokenState::Unknown);
        assert!(env.status.claude_token(P).unwrap().warn);
        env.fake.script(
            "claude_smoke",
            vec![
                smoke(3, "", NO_PROVIDER_MARK),
                Err(OshError::TimedOut("120 s".into())),
            ],
        );
        let h = env.runner.check_claude_token(P, Some("mh-p-a")).await;
        assert_eq!(
            (h.state, h.reason.as_str()),
            (TokenState::Unknown, NO_PROVIDER)
        );
        let h = env.runner.check_claude_token(P, Some("mh-p-a")).await;
        assert_eq!(h.state, TokenState::Unknown);
        assert!(h.reason.contains("120 s"), "{}", h.reason);
    }

    /// Holds each token check for 30 s.
    struct SlowSmoke {
        fake: Arc<FakeTransport>,
    }

    impl OshTransport for SlowSmoke {
        async fn call(&self, tool: &str, args: Value) -> Result<Value, OshError> {
            if args["argv"][2].as_str() == Some(millhouse::claude_login::SMOKE_SCRIPT) {
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
            self.fake.call(tool, args).await
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_background_osh_error_keeps_bad_and_the_queued_ticket_queued() {
        let env = setup(1);
        env.status.set_claude_token(P, bad());
        env.fake.script(
            "claude_smoke",
            vec![Err(OshError::TimedOut("120 s".into()))],
        );
        let h = env.runner.check_claude_token(P, Some("mh-p-app")).await;
        assert_eq!(h.state, TokenState::Bad, "{}", h.reason);
        assert_eq!(state(&env), TokenState::Bad);
        assert_eq!(env.status.claude_token(P).unwrap().reason, "401");
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, done());
        env.runner.tick().await;
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert_eq!(ticket(&env, &id).status, Status::Queued);
    }

    #[tokio::test(start_paused = true)]
    async fn an_owner_recheck_never_answers_with_a_check_from_before_it() {
        let env = setup_transport(1, PERSONAL, |f, _| SlowSmoke { fake: f });
        env.fake.script(
            "claude_smoke",
            vec![smoke(1, BAD_JSON, ""), smoke(0, OK_JSON, "")],
        );
        env.fake
            .script("sandbox_list", vec![listed(&[("mh-p-a", "Ready")])]);
        let r = env.runner.clone();
        let background = tokio::spawn(async move { r.check_claude_token(P, Some("mh-p-a")).await });
        tokio::time::sleep(Duration::from_secs(1)).await;
        // The owner fixed the token while that check ran: theirs runs after it.
        let h = env.runner.recheck_claude_token(P).await;
        assert_eq!(background.await.unwrap().state, TokenState::Bad);
        assert_eq!(h.state, TokenState::Ok, "{}", h.reason);
        assert_eq!(env.fake.smokes().len(), 2, "{:?}", env.fake.smokes());
        assert_eq!(state(&env), TokenState::Ok);
    }

    #[tokio::test(start_paused = true)]
    async fn one_check_at_a_time_per_provider() {
        let env = setup_transport(1, PERSONAL, |f, _| SlowSmoke { fake: f });
        env.fake
            .script("claude_smoke", vec![smoke(1, BAD_JSON, "")]);
        let (a, b) = tokio::join!(
            env.runner.check_claude_token(P, Some("mh-p-a")),
            env.runner.check_claude_token(P, Some("mh-p-b")),
        );
        assert_eq!(env.fake.smokes().len(), 1, "{:?}", env.fake.smokes());
        assert_eq!((a.state, b.state), (TokenState::Bad, TokenState::Bad));
        // Once it is over, a new ask checks again.
        env.runner.check_claude_token(P, Some("mh-p-a")).await;
        assert_eq!(env.fake.smokes().len(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn the_start_check_waits_for_osh_and_checks_each_claude_provider() {
        let env = setup(1);
        env.fake.script(
            "sandbox_list",
            vec![Err(OshError::Unreachable("down".into())), listed(&[])],
        );
        env.runner.check_tokens_at_start().await;
        assert_eq!(
            env.status.claude_token(P).map(|h| h.reason),
            Some("not checked: no sandbox running".into())
        );
        // A context without the `claude-code` provider has nothing to check.
        let env = setup_with(
            1,
            "[contexts.personal]\nrepo_url_template = \"https://example.com/{project}.git\"\nproviders = [\"other\"]\n",
        );
        env.fake.script("sandbox_list", vec![listed(&[])]);
        env.runner.check_tokens_at_start().await;
        assert!(env.status.claude_tokens().is_empty());
    }
}

mod image_flow {
    //! The image flow without a copy: preview, confirm code, `build` with no sandbox,
    //! `delete and recreate`, `run without it`. Every test has its own project name: the
    //! `ready` registry is shared by the whole test process.
    use super::*;
    use millhouse::runner::ImagePreview;
    use millhouse::runner_state::{ImageFail, ImageStep, KeptSession, TicketState};
    use millhouse::toolchains::image as img;

    const RUST: &str = "[[toolchains]]\nid = \"rust\"\nsource = \"owner\"\n";

    fn rust_project<T: OshTransport>(env: &Env<T>, name: &str, extra: &str) {
        project_file(
            env,
            name,
            &format!("context = \"personal\"\n{CREATED}{extra}{RUST}"),
        );
    }

    fn sandboxes(names: &[&str]) -> Result<Value, OshError> {
        Ok(json!(
            names
                .iter()
                .map(|n| json!({"name": n, "phase": "Ready"}))
                .collect::<Vec<_>>()
        ))
    }

    fn images(built: &[&str]) -> Result<Value, OshError> {
        Ok(
            json!({"images": built.iter().map(|t| json!({"image": t, "built": true})).collect::<Vec<_>>()}),
        )
    }

    /// osh with `existing` sandboxes and `built` images; `image_build` answers each call
    /// from `builds` (the last repeats).
    fn osh(env: &Env, existing: &[&str], built: &[&str], builds: Vec<Result<Value, OshError>>) {
        env.fake.script("sandbox_list", vec![sandboxes(existing)]);
        env.fake.script("sandbox_options", vec![images(built)]);
        env.fake.script("image_build", builds);
    }

    fn dry() -> Result<Value, OshError> {
        Ok(json!({"image": "x", "built": false, "dockerfile": "x"}))
    }

    fn built_ok() -> Result<Value, OshError> {
        Ok(json!({"image": "x", "built": true}))
    }

    /// The image the flow names for rust on the default context image.
    fn rust_tag() -> String {
        let d = img::dockerfile("claude-code:latest", &img::image_set(&["rust"])).unwrap();
        img::tag(&img::image_name(&d))
    }

    /// A ticket of `project` blocked with `toolchain_image`.
    fn blocked<T: OshTransport>(env: &Env<T>, project: &str) -> String {
        let t = env
            .store
            .create(
                NewTicket {
                    title: "Build it".into(),
                    project: project.into(),
                    tags: vec![],
                    description: "x".into(),
                    priority: None,
                },
                "owner",
            )
            .unwrap();
        env.store
            .set_blocked_if(
                &t.id,
                t.status,
                Some("needs a new image for rust"),
                Some("toolchain_image"),
                "runner",
            )
            .unwrap();
        t.id
    }

    fn builds(env: &Env) -> Vec<Value> {
        calls_of(&env.fake, "image_build")
    }

    fn real_builds(env: &Env) -> usize {
        builds(env).iter().filter(|a| a["dry_run"] == false).count()
    }

    async fn finished(env: &Env, sandbox: &str) -> millhouse::runner_state::ImageWork {
        eventually(|| env.status.image_work(sandbox).is_some_and(|w| !w.running)).await;
        env.status.image_work(sandbox).unwrap()
    }

    fn image_of<T: OshTransport>(env: &Env<T>, name: &str) -> Option<String> {
        millhouse::projects::read_project(&env.dir.path().join("projects"), name)
            .unwrap()
            .unwrap()
            .image
    }

    async fn preview(env: &Env, p: &str) -> ImagePreview {
        env.runner.image_preview(p).await.unwrap()
    }

    #[tokio::test]
    async fn the_preview_with_no_sandbox_shows_the_whole_dockerfile_and_build_or_run_without() {
        let env = setup(1);
        rust_project(&env, "imga", "");
        osh(&env, &[], &[], vec![dry()]);
        let p = preview(&env, "imga").await;
        assert_eq!(p.sandbox, "mh-p-imga");
        assert!(!p.sandbox_exists);
        assert_eq!(p.answers, ["build", "run without it"]);
        assert_eq!(p.tag, rust_tag());
        assert!(p.image.starts_with("mh-tc-"), "{}", p.image);
        assert!(
            p.dockerfile.contains("FROM claude-code:latest\n"),
            "{}",
            p.dockerfile
        );
        // Only c's compiler and linker: rustup installs cargo at the run.
        assert!(p.dockerfile.contains("build-essential cmake pkg-config"));
        assert!(!p.dockerfile.contains("cargo"));
        assert_eq!(p.verify, ["cc --version", "cmake --version"]);
        assert_eq!(p.needs.len(), 1);
        assert_eq!(p.needs[0].id, "rust");
        assert_eq!(p.confirm_code.len(), 8);
        assert!(!p.built && !p.up_to_date);
        // osh checked the text first, and built nothing.
        let b = builds(&env);
        assert_eq!(b.len(), 1);
        assert_eq!(b[0]["dry_run"], true);
        assert_eq!(b[0]["dockerfile"], p.dockerfile);
        assert_eq!(b[0]["name"], p.image);
        let y = &p.choices[0];
        assert_eq!((y.answer, y.key), ("build", "y"));
        assert!(y.loses.is_empty(), "{:?}", y.loses);
        // the decision and each answer in plain words
        assert_eq!(
            p.summary,
            "imga's agents need Rust. Rust needs a C compiler, which the standard sandbox does \
             not have."
        );
        assert_eq!(y.blurb.len(), 2, "{:?}", y.blurb);
        assert!(
            y.blurb[0]
                .starts_with("Builds a new sandbox image with a C compiler (downloads a lot)."),
            "{:?}",
            y.blurb
        );
        assert_eq!(y.blurb[1], "The first run creates mh-p-imga from it.");
        let n = &p.choices[1];
        assert_eq!(
            n.blurb,
            [
                "Stops asking for rust (T adds it back) and queues the waiting tickets again; \
                 the agents work without it."
            ]
        );
    }

    #[tokio::test]
    async fn build_with_no_sandbox_builds_writes_the_image_and_queues_the_blocked_tickets() {
        let env = setup(1);
        rust_project(&env, "imgb", "");
        let id = blocked(&env, "imgb");
        osh(&env, &[], &[], vec![dry(), built_ok()]);
        let p = preview(&env, "imgb").await;
        assert_eq!(p.waiting, std::slice::from_ref(&id));
        let r = env
            .runner
            .image_confirm("imgb", &p.confirm_code, "build")
            .await
            .unwrap();
        assert_eq!(r["started"], true);
        let w = finished(&env, "mh-p-imgb").await;
        assert_eq!(w.step, ImageStep::Done, "{w:?}");
        assert_eq!(w.error, None);
        assert_eq!(real_builds(&env), 1);
        let b = builds(&env);
        assert_eq!(b[1]["verify"], json!(["cc --version", "cmake --version"]));
        assert_eq!(image_of(&env, "imgb"), Some(rust_tag()));
        assert_eq!(ticket(&env, &id).status, Status::Queued);
        assert!(env.fake.sim().deleted().is_empty());
        // The first run creates the sandbox from the new image.
        script_run(&env.fake, done());
        run_once(&env).await;
        let applied = calls_of(&env.fake, "sandbox_apply");
        assert_eq!(applied[0]["spec"]["image"], rust_tag());
    }

    #[tokio::test]
    async fn an_image_already_built_is_not_built_or_checked_again() {
        let env = setup(1);
        rust_project(&env, "imgc", "");
        osh(
            &env,
            &[],
            &[&rust_tag()],
            vec![Err(OshError::Bad("no build".into()))],
        );
        let p = preview(&env, "imgc").await;
        assert!(p.built);
        assert!(
            p.choices[0].steps[0].contains("built already"),
            "{:?}",
            p.choices[0].steps
        );
        assert!(
            p.choices[0].blurb[0].starts_with("The image mh-tc-"),
            "{:?}",
            p.choices[0].blurb
        );
        env.runner
            .image_confirm("imgc", &p.confirm_code, "build")
            .await
            .unwrap();
        let w = finished(&env, "mh-p-imgc").await;
        assert_eq!(w.step, ImageStep::Done, "{w:?}");
        assert!(builds(&env).is_empty());
        assert_eq!(image_of(&env, "imgc"), Some(rust_tag()));
    }

    #[tokio::test]
    async fn the_code_is_one_use_tied_to_the_preview_and_the_answer_must_be_offered() {
        let env = setup(1);
        rust_project(&env, "imgd", "");
        osh(&env, &[], &[], vec![dry()]);
        let refused = |r: Result<Value, ImageFail>| match r {
            Err(ImageFail::Invalid(m)) => m,
            other => panic!("{other:?}"),
        };
        let m = refused(env.runner.image_confirm("imgd", "nope", "build").await);
        assert!(m.contains("confirm code"), "{m}");
        let p = preview(&env, "imgd").await;
        let m = refused(env.runner.image_confirm("imgd", "wrong", "build").await);
        assert!(m.contains("confirm code"), "{m}");
        let m = refused(
            env.runner
                .image_confirm("imgd", &p.confirm_code, "build")
                .await,
        );
        assert!(m.contains("confirm code"), "the wrong try spent it: {m}");
        // No sandbox: delete and recreate was not offered.
        let p = preview(&env, "imgd").await;
        let m = refused(
            env.runner
                .image_confirm("imgd", &p.confirm_code, "delete and recreate")
                .await,
        );
        assert!(m.contains("was not offered"), "{m}");
        // The sandbox came meanwhile: the preview no longer holds.
        let p = preview(&env, "imgd").await;
        env.fake
            .script("sandbox_list", vec![sandboxes(&["mh-p-imgd"])]);
        let m = refused(
            env.runner
                .image_confirm("imgd", &p.confirm_code, "build")
                .await,
        );
        assert!(m.contains("changed since the preview"), "{m}");
        // No sandbox: build and move was not offered either.
        env.fake.script("sandbox_list", vec![sandboxes(&[])]);
        let p = preview(&env, "imgd").await;
        let m = refused(
            env.runner
                .image_confirm("imgd", &p.confirm_code, "build and move")
                .await,
        );
        assert!(m.contains("was not offered"), "{m}");
        assert_eq!(real_builds(&env), 0);
        assert!(env.fake.sim().deleted().is_empty());
        assert_eq!(image_of(&env, "imgd"), None);
    }

    #[tokio::test(start_paused = true)]
    async fn the_code_expires_after_five_minutes() {
        let env = setup(1);
        rust_project(&env, "imge", "");
        osh(&env, &[], &[], vec![dry()]);
        let p = preview(&env, "imge").await;
        tokio::time::advance(Duration::from_secs(5 * 60)).await;
        let r = env
            .runner
            .image_confirm("imge", &p.confirm_code, "build")
            .await;
        assert!(matches!(r, Err(ImageFail::Invalid(_))), "{r:?}");
        assert_eq!(real_builds(&env), 0);
    }

    #[tokio::test]
    async fn delete_and_recreate_names_what_is_lost_deletes_writes_and_queues() {
        let env = setup(1);
        rust_project(&env, "imgf", "");
        let id = blocked(&env, "imgf");
        env.state
            .update_ticket(&id, |t: &mut TicketState| {
                t.session = Some(KeptSession {
                    id: "u-1".into(),
                    step: "work".into(),
                    cost_usd: 0.0,
                    transcript: None,
                    started: true,
                })
            })
            .unwrap();
        osh(&env, &["mh-p-imgf"], &[], vec![dry(), built_ok()]);
        let p = preview(&env, "imgf").await;
        assert!(p.sandbox_exists);
        assert_eq!(
            p.answers,
            ["build and move", "delete and recreate", "run without it"]
        );
        let d = &p.choices[1];
        assert_eq!((d.answer, d.key), ("delete and recreate", "d"));
        assert!(d.refused.is_none());
        let loses = d.loses.join("\n");
        assert!(
            loses.contains("everything in /sandbox of mh-p-imgf"),
            "{loses}"
        );
        assert!(loses.contains("unpushed branch"), "{loses}");
        assert!(loses.contains("Claude conversations"), "{loses}");
        assert!(
            loses.contains(&format!("1 kept session cannot be resumed: {id}")),
            "{loses}"
        );
        env.runner
            .image_confirm("imgf", &p.confirm_code, "delete and recreate")
            .await
            .unwrap();
        let w = finished(&env, "mh-p-imgf").await;
        assert_eq!(w.step, ImageStep::Done, "{w:?}");
        assert_eq!(env.fake.sim().deleted(), ["mh-p-imgf"]);
        assert_eq!(image_of(&env, "imgf"), Some(rust_tag()));
        assert_eq!(ticket(&env, &id).status, Status::Queued);
        assert_eq!(
            env.state.ticket(&id).session,
            None,
            "its conversation is gone"
        );
        // No copy of any kind.
        assert!(calls_of(&env.fake, "sandbox_export").is_empty());
        assert!(calls_of(&env.fake, "sandbox_import").is_empty());
    }

    #[tokio::test]
    async fn delete_and_recreate_is_refused_while_a_run_of_the_sandbox_lives() {
        let env = setup(1);
        rust_project(&env, "imgg", "");
        let id = blocked(&env, "imgg");
        env.state
            .put(RunRecord {
                ticket: id.clone(),
                sandbox: "mh-p-imgg".into(),
                stage: "work".into(),
                job: None,
                plan: None,
                asked: None,
                session: None,
            })
            .unwrap();
        osh(&env, &["mh-p-imgg"], &[], vec![dry(), built_ok()]);
        let p = preview(&env, "imgg").await;
        let refused = p.choices[1].refused.clone().unwrap();
        assert!(refused.contains(&id), "{refused}");
        let r = env
            .runner
            .image_confirm("imgg", &p.confirm_code, "delete and recreate")
            .await;
        match r {
            Err(ImageFail::Busy(m)) => assert!(m.contains(&id), "{m}"),
            other => panic!("{other:?}"),
        }
        assert!(env.fake.sim().deleted().is_empty());
        assert_eq!(real_builds(&env), 0);
        assert_eq!(image_of(&env, "imgg"), None);
    }

    #[tokio::test]
    async fn a_failed_build_deletes_nothing_and_writes_nothing() {
        let env = setup(1);
        rust_project(&env, "imgh", "");
        osh(
            &env,
            &["mh-p-imgh"],
            &[],
            vec![
                dry(),
                Err(OshError::Refused("verify failed: cc --version".into())),
            ],
        );
        let p = preview(&env, "imgh").await;
        env.runner
            .image_confirm("imgh", &p.confirm_code, "delete and recreate")
            .await
            .unwrap();
        let w = finished(&env, "mh-p-imgh").await;
        assert_eq!(w.step, ImageStep::Build);
        assert!(
            w.error.as_deref().unwrap().contains("verify failed"),
            "{w:?}"
        );
        assert!(env.fake.sim().deleted().is_empty());
        assert_eq!(image_of(&env, "imgh"), None);
    }

    #[tokio::test]
    async fn a_build_that_times_out_says_osh_may_still_be_working() {
        let env = setup(1);
        rust_project(&env, "imgi", "");
        osh(
            &env,
            &[],
            &[],
            vec![dry(), Err(OshError::TimedOut("call timed out".into()))],
        );
        let p = preview(&env, "imgi").await;
        env.runner
            .image_confirm("imgi", &p.confirm_code, "build")
            .await
            .unwrap();
        let w = finished(&env, "mh-p-imgi").await;
        assert!(
            w.error
                .as_deref()
                .unwrap()
                .contains("osh may still be working"),
            "{w:?}"
        );
        assert_eq!(image_of(&env, "imgi"), None);
        // Confirming again (a new code) repeats the build: osh resumes it.
        env.fake.script("image_build", vec![dry(), built_ok()]);
        let p = preview(&env, "imgi").await;
        env.runner
            .image_confirm("imgi", &p.confirm_code, "build")
            .await
            .unwrap();
        eventually(|| {
            env.status
                .image_work("mh-p-imgi")
                .is_some_and(|w| w.step == ImageStep::Done)
        })
        .await;
        assert_eq!(image_of(&env, "imgi"), Some(rust_tag()));
    }

    #[tokio::test]
    async fn run_without_it_ignores_the_toolchain_and_queues_the_tickets() {
        let env = setup(1);
        rust_project(&env, "imgj", "");
        let id = blocked(&env, "imgj");
        osh(&env, &["mh-p-imgj"], &[], vec![dry()]);
        let p = preview(&env, "imgj").await;
        let r = env
            .runner
            .image_confirm("imgj", &p.confirm_code, "run without it")
            .await
            .unwrap();
        assert_eq!(r["done"], true);
        assert_eq!(r["queued"], json!([id.clone()]));
        let f = millhouse::projects::read_project(&env.dir.path().join("projects"), "imgj")
            .unwrap()
            .unwrap();
        assert_eq!(f.ignored, ["rust"]);
        assert!(f.toolchains.is_empty());
        assert_eq!(f.image, None);
        assert_eq!(ticket(&env, &id).status, Status::Queued);
        assert_eq!(real_builds(&env), 0);
        assert!(env.fake.sim().deleted().is_empty());
    }

    #[tokio::test]
    async fn an_image_already_written_and_built_says_building_again_changes_nothing() {
        let env = setup(1);
        rust_project(&env, "imgk", &format!("image = \"{}\"\n", rust_tag()));
        osh(
            &env,
            &["mh-p-imgk"],
            &[&rust_tag()],
            vec![Err(OshError::Bad("x".into()))],
        );
        let p = preview(&env, "imgk").await;
        assert!(p.up_to_date);
        let notes = p.notes.join("\n");
        assert!(notes.contains("building again changes nothing"), "{notes}");
        assert_eq!(p.current_image.as_deref(), Some(rust_tag().as_str()));
        assert!(builds(&env).is_empty());
    }

    #[tokio::test]
    async fn a_refused_dockerfile_offers_only_run_without_it() {
        let env = setup(1);
        rust_project(&env, "imgl", "");
        osh(
            &env,
            &[],
            &[],
            vec![Err(OshError::Refused(
                "an image named x already exists".into(),
            ))],
        );
        let p = preview(&env, "imgl").await;
        assert_eq!(p.answers, ["run without it"]);
        assert!(p.problem.unwrap().contains("already exists"));
    }

    #[tokio::test]
    async fn a_project_with_no_image_toolchain_has_nothing_to_build() {
        let env = setup(1);
        project_file(
            &env,
            "imgm",
            &format!(
                "context = \"personal\"\n{CREATED}[[toolchains]]\nid = \"go\"\nsource = \"owner\"\n"
            ),
        );
        let r = env.runner.image_preview("imgm").await;
        assert!(
            matches!(r, Err(ImageFail::Invalid(ref m)) if m.contains("nothing to build")),
            "{r:?}"
        );
        assert!(matches!(
            env.runner.image_preview("nobody").await,
            Err(ImageFail::NotFound(_))
        ));
    }

    #[tokio::test]
    async fn a_container_runtime_that_is_not_running_gets_a_start_hint_after_osh_s_own_words() {
        let env = setup(1);
        rust_project(&env, "imgd", "");
        env.fake.script("sandbox_list", vec![sandboxes(&[])]);
        let docker = "Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?";
        env.fake.script(
            "sandbox_options",
            vec![Err(OshError::Refused(docker.into()))],
        );
        let Err(ImageFail::Osh(m)) = env.runner.image_preview("imgd").await else {
            panic!("expected an osh failure");
        };
        assert!(m.contains(docker), "osh's own text stays: {m}");
        // The hint names what this computer has, so it is checked against the same lookup.
        let hint = format!(
            "\n{}",
            millhouse::runtime_hint::start_hint(
                millhouse::runtime_hint::Runtime::Docker,
                std::env::consts::OS
            )
        );
        assert!(m.ends_with(&hint), "{m}");
        // an osh failure that is about something else gets no hint
        env.fake.script(
            "sandbox_options",
            vec![Err(OshError::Refused("no such image".into()))],
        );
        let Err(ImageFail::Osh(m)) = env.runner.image_preview("imgd").await else {
            panic!("expected an osh failure");
        };
        assert!(!m.contains("start "), "{m}");
    }

    #[tokio::test]
    async fn a_shared_sandbox_with_two_images_uses_the_context_image_and_the_flow_writes_both() {
        let env = setup(1);
        // `img.n` and `img_n` share the sandbox mh-p-img-n.
        rust_project(&env, "img.n", "image = \"mh-tc-aaaaaaaa:latest\"\n");
        rust_project(&env, "img_n", "image = \"mh-tc-bbbbbbbb:latest\"\n");
        let id = queued_project(&env, "img_n", &[]);
        script_run(&env.fake, done());
        env.fake.script("sandbox_list", vec![sandboxes(&[])]);
        run_once(&env).await;
        let applied = calls_of(&env.fake, "sandbox_apply");
        assert_eq!(applied[0]["spec"]["name"], "mh-p-img-n");
        assert_eq!(
            applied[0]["spec"]["image"], "claude-code:latest",
            "neither project's image"
        );
        let _ = ticket(&env, &id);
        osh(&env, &[], &[], vec![dry(), built_ok()]);
        let p = preview(&env, "img.n").await;
        assert_eq!(p.projects, ["img.n", "img_n"]);
        assert!(
            p.notes.join("\n").contains("name different images"),
            "{:?}",
            p.notes
        );
        env.runner
            .image_confirm("img.n", &p.confirm_code, "build")
            .await
            .unwrap();
        finished(&env, "mh-p-img-n").await;
        assert_eq!(image_of(&env, "img.n"), Some(rust_tag()));
        assert_eq!(image_of(&env, "img_n"), Some(rust_tag()));
    }

    /// Holds `image_build` (a real build) until `open` is notified.
    struct Gate {
        fake: Arc<FakeTransport>,
        open: Arc<tokio::sync::Notify>,
    }

    impl OshTransport for Gate {
        async fn call(&self, tool: &str, args: Value) -> Result<Value, OshError> {
            if tool == "image_build" && args["dry_run"] == false {
                self.open.notified().await;
            }
            self.fake.call(tool, args).await
        }
    }

    fn keep_session<T: OshTransport>(env: &Env<T>, id: &str) {
        env.state
            .update_ticket(id, |t: &mut TicketState| {
                t.session = Some(KeptSession {
                    id: "u-1".into(),
                    step: "work".into(),
                    cost_usd: 0.0,
                    transcript: None,
                    started: true,
                })
            })
            .unwrap();
    }

    /// The gated env (a real build waits for `open`) with `existing` sandboxes.
    fn gated(existing: &[&str]) -> (Env<Gate>, Arc<tokio::sync::Notify>) {
        let open = Arc::new(tokio::sync::Notify::new());
        let o = open.clone();
        let env = setup_transport(1, PERSONAL, move |fake, _| Gate { fake, open: o });
        env.fake.script("sandbox_list", vec![sandboxes(existing)]);
        env.fake.script("sandbox_options", vec![images(&[])]);
        env.fake.script("image_build", vec![dry(), built_ok()]);
        (env, open)
    }

    #[tokio::test]
    async fn the_check_under_the_lock_refuses_the_delete_when_a_run_began_during_the_build() {
        let (env, open) = gated(&["mh-p-imgp"]);
        rust_project(&env, "imgp", "");
        let id = blocked(&env, "imgp");
        keep_session(&env, &id);
        let p = env.runner.image_preview("imgp").await.unwrap();
        env.runner
            .image_confirm("imgp", &p.confirm_code, "delete and recreate")
            .await
            .unwrap();
        // The confirm's check passed; a run of the sandbox begins while osh builds.
        env.state
            .put(RunRecord {
                ticket: id.clone(),
                sandbox: "mh-p-imgp".into(),
                stage: "work".into(),
                job: None,
                plan: None,
                asked: None,
                session: None,
            })
            .unwrap();
        open.notify_one();
        eventually(|| {
            env.status
                .image_work("mh-p-imgp")
                .is_some_and(|w| !w.running)
        })
        .await;
        let w = env.status.image_work("mh-p-imgp").unwrap();
        assert_eq!(w.step, ImageStep::Delete, "{w:?}");
        assert!(w.error.as_deref().unwrap().contains(&id), "{w:?}");
        assert!(env.fake.sim().deleted().is_empty());
        assert_eq!(image_of(&env, "imgp"), None);
        assert!(
            env.state.ticket(&id).session.is_some(),
            "nothing was deleted: the session is kept"
        );
    }

    #[tokio::test]
    async fn build_refuses_when_a_run_created_the_sandbox_during_the_build() {
        let (env, open) = gated(&[]);
        rust_project(&env, "imgr", "");
        let p = env.runner.image_preview("imgr").await.unwrap();
        env.runner
            .image_confirm("imgr", &p.confirm_code, "build")
            .await
            .unwrap();
        env.fake
            .script("sandbox_list", vec![sandboxes(&["mh-p-imgr"])]);
        open.notify_one();
        eventually(|| {
            env.status
                .image_work("mh-p-imgr")
                .is_some_and(|w| !w.running)
        })
        .await;
        let w = env.status.image_work("mh-p-imgr").unwrap();
        assert_eq!(w.step, ImageStep::Write, "{w:?}");
        assert!(
            w.error.as_deref().unwrap().contains("created meanwhile"),
            "{w:?}"
        );
        assert_eq!(image_of(&env, "imgr"), None);
        assert!(env.fake.sim().deleted().is_empty());
    }

    /// `sandbox_delete` times out (osh may still finish it).
    struct DeleteTimesOut {
        fake: Arc<FakeTransport>,
    }

    impl OshTransport for DeleteTimesOut {
        async fn call(&self, tool: &str, args: Value) -> Result<Value, OshError> {
            if tool == "sandbox_delete" {
                let _ = self.fake.call("sandbox_delete_timed_out", args).await;
                return Err(OshError::TimedOut("call timed out".into()));
            }
            self.fake.call(tool, args).await
        }
    }

    #[tokio::test]
    async fn a_delete_that_times_out_leaves_no_kept_session_and_writes_no_image() {
        let env = setup_transport(1, PERSONAL, |fake, _| DeleteTimesOut { fake });
        rust_project(&env, "imgs", "");
        let id = blocked(&env, "imgs");
        keep_session(&env, &id);
        env.fake
            .script("sandbox_list", vec![sandboxes(&["mh-p-imgs"])]);
        env.fake.script("sandbox_options", vec![images(&[])]);
        env.fake.script("image_build", vec![dry(), built_ok()]);
        env.fake
            .script("sandbox_delete_timed_out", vec![Ok(json!({}))]);
        let p = env.runner.image_preview("imgs").await.unwrap();
        env.runner
            .image_confirm("imgs", &p.confirm_code, "delete and recreate")
            .await
            .unwrap();
        eventually(|| {
            env.status
                .image_work("mh-p-imgs")
                .is_some_and(|w| !w.running)
        })
        .await;
        let w = env.status.image_work("mh-p-imgs").unwrap();
        assert_eq!(w.step, ImageStep::Delete, "{w:?}");
        assert_eq!(calls_of(&env.fake, "sandbox_delete_timed_out").len(), 1);
        assert_eq!(
            env.state.ticket(&id).session,
            None,
            "osh may have deleted it: the conversation cannot be resumed"
        );
        assert_eq!(image_of(&env, "imgs"), None);
    }

    #[tokio::test]
    async fn the_code_is_tied_to_the_sandbox_its_projects_its_kept_sessions_and_the_offered_answers()
     {
        let env = setup(1);
        let refused = |r: Result<Value, ImageFail>| match r {
            Err(ImageFail::Invalid(m)) => m,
            other => panic!("{other:?}"),
        };
        // osh refused the Dockerfile: only run without it was offered.
        rust_project(&env, "imgt", "");
        osh(
            &env,
            &[],
            &[],
            vec![Err(OshError::Refused("bad dockerfile".into()))],
        );
        let p = preview(&env, "imgt").await;
        assert_eq!(p.answers, ["run without it"]);
        let m = refused(
            env.runner
                .image_confirm("imgt", &p.confirm_code, "build")
                .await,
        );
        assert!(m.contains("was not offered"), "{m}");
        // A project of the same sandbox came after the preview.
        rust_project(&env, "img.u", "");
        osh(&env, &[], &[], vec![dry()]);
        let p = preview(&env, "img.u").await;
        rust_project(&env, "img_u", "");
        let m = refused(
            env.runner
                .image_confirm("img.u", &p.confirm_code, "build")
                .await,
        );
        assert!(m.contains("changed since the preview"), "{m}");
        // A session was kept after the preview: the delete would lose it unnamed.
        rust_project(&env, "imgv", "");
        let id = blocked(&env, "imgv");
        osh(&env, &["mh-p-imgv"], &[], vec![dry()]);
        let p = preview(&env, "imgv").await;
        keep_session(&env, &id);
        let m = refused(
            env.runner
                .image_confirm("imgv", &p.confirm_code, "delete and recreate")
                .await,
        );
        assert!(m.contains("changed since the preview"), "{m}");
        assert_eq!(real_builds(&env), 0);
        assert!(env.fake.sim().deleted().is_empty());
    }

    #[tokio::test]
    async fn while_the_image_is_made_no_ticket_of_the_sandbox_starts() {
        let open = Arc::new(tokio::sync::Notify::new());
        let o = open.clone();
        let env = setup_transport(2, PERSONAL, move |fake, _| Gate { fake, open: o });
        rust_project(&env, "imgo", "");
        env.fake.script("sandbox_list", vec![sandboxes(&[])]);
        env.fake.script("sandbox_options", vec![images(&[])]);
        env.fake.script("image_build", vec![dry(), built_ok()]);
        let p = env.runner.image_preview("imgo").await.unwrap();
        env.runner
            .image_confirm("imgo", &p.confirm_code, "build")
            .await
            .unwrap();
        let id = queued_project(&env, "imgo", &[]);
        script_run(&env.fake, done());
        env.fake.script("sandbox_list", vec![sandboxes(&[])]);
        env.runner.tick().await;
        env.runner.wait_idle().await;
        assert_eq!(ticket(&env, &id).status, Status::Queued);
        assert!(calls_of(&env.fake, "sandbox_apply").is_empty());
        open.notify_one();
        eventually(|| {
            env.status
                .image_work("mh-p-imgo")
                .is_some_and(|w| !w.running)
        })
        .await;
        run_once(&env).await;
        let applied = calls_of(&env.fake, "sandbox_apply");
        assert_eq!(applied[0]["spec"]["image"], rust_tag());
    }
}

mod migration {
    //! The migration with a copy (`build and move`): the marker per sandbox, parking runs
    //! and closing sessions, export, delete, recreate, import, resume, and a failure or a
    //! restart at each step. Every test has its own project name: the `ready` registry is
    //! shared by the whole test process.
    use super::*;
    use millhouse::runner::ImagePreview;
    use millhouse::runner::migration::{
        MoveMarker, MoveStep, has_marker, marker_path, read_marker, write_marker,
    };
    use millhouse::runner_state::{ImageFail, ImageStep, ImageWork};
    use millhouse::toolchains::image as img;
    use std::sync::Mutex;
    use std::sync::atomic::AtomicBool;

    const SUM: &str = "5a1e5a1e5a1e5a1e5a1e5a1e5a1e5a1e5a1e5a1e5a1e5a1e5a1e5a1e5a1e5a1e";

    /// The fake's calls as one ordered log (the session sim's included, which `calls()`
    /// leaves out), and a freeze: from the first call named `freeze` on, every call hangs
    /// (the process is gone, its last saves on disk). A call `gate` names waits for `open`.
    struct Moves {
        fake: Arc<FakeTransport>,
        log: Arc<Mutex<Vec<String>>>,
        /// The call that freezes the process, and how many of it go through first.
        freeze: Option<(&'static str, usize)>,
        gone: Arc<AtomicBool>,
        /// Only the first call of this name waits for the gate.
        gate: Option<(&'static str, Arc<tokio::sync::Notify>)>,
        seen: Arc<Mutex<std::collections::HashMap<String, usize>>>,
        /// osh as the test drives it (shared with a restarted runner's transport).
        osh: Arc<Osh>,
    }

    /// What the test makes osh do: a one-shot gate armed later (its call waits for `open`),
    /// the reply to `tmux kill-server`, and osh's archive: an import with `remove_archive`
    /// removes it, a later import of it is refused, and `lose_imports` replies are lost
    /// after osh did the import.
    #[derive(Default)]
    struct Osh {
        armed: Mutex<Option<&'static str>>,
        open: tokio::sync::Notify,
        kill_reply: Mutex<Option<Value>>,
        archive_gone: AtomicBool,
        lose_imports: AtomicUsize,
    }

    fn name_of(tool: &str, args: &Value) -> String {
        let a = &args["argv"];
        if tool == "sandbox_exec" && a[0] == "tmux" && a[1] == "kill-server" {
            return "kill-server".into();
        }
        if tool == "sandbox_exec" && a[0] == "tmux" && a[1] == "has-session" {
            return "has-session".into();
        }
        if tool == "image_build" && args["dry_run"] == true {
            return "image_build dry".into();
        }
        tool.to_string()
    }

    impl OshTransport for Moves {
        async fn call(&self, tool: &str, args: Value) -> Result<Value, OshError> {
            let name = name_of(tool, &args);
            let n = {
                let mut seen = self.seen.lock().unwrap();
                let n = seen.entry(name.clone()).or_default();
                *n += 1;
                *n
            };
            let frozen = self
                .freeze
                .is_some_and(|(f, skip)| f == name.as_str() && n > skip);
            if frozen || self.gone.load(Ordering::SeqCst) {
                self.gone.store(true, Ordering::SeqCst);
                std::future::pending::<()>().await;
            }
            if let Some((g, open)) = &self.gate
                && *g == name
                && n == 1
            {
                open.notified().await;
            }
            let armed = {
                let mut a = self.osh.armed.lock().unwrap();
                if *a == Some(name.as_str()) {
                    a.take()
                } else {
                    None
                }
            };
            if armed.is_some() {
                self.osh.open.notified().await;
            }
            self.log.lock().unwrap().push(name.clone());
            if name == "kill-server"
                && let Some(r) = self.osh.kill_reply.lock().unwrap().clone()
            {
                return Ok(r);
            }
            if tool == "sandbox_import" {
                if self.osh.archive_gone.load(Ordering::SeqCst) {
                    return Err(OshError::Refused(
                        "`archive` must be the path sandbox_export gave: a file directly in \
                         /osh/transfers"
                            .into(),
                    ));
                }
                let remove = args["remove_archive"] == true;
                let r = self.fake.call(tool, args).await;
                if r.is_ok() && remove {
                    self.osh.archive_gone.store(true, Ordering::SeqCst);
                }
                if r.is_ok() && self.osh.lose_imports.load(Ordering::SeqCst) > 0 {
                    self.osh.lose_imports.fetch_sub(1, Ordering::SeqCst);
                    return Err(OshError::Unreachable("connection dropped".into()));
                }
                return r;
            }
            if tool == "transfer_remove" {
                let r = self.fake.call(tool, args).await;
                if r.as_ref().is_ok_and(|v| v["removed"] == true) {
                    self.osh.archive_gone.store(true, Ordering::SeqCst);
                }
                return r;
            }
            self.fake.call(tool, args).await
        }
    }

    struct M {
        env: Env<Moves>,
        log: Arc<Mutex<Vec<String>>>,
        gone: Arc<AtomicBool>,
        open: Arc<tokio::sync::Notify>,
        osh: Arc<Osh>,
    }

    fn mk(freeze: Option<(&'static str, usize)>, gate: Option<&'static str>, max: usize) -> M {
        let log: Arc<Mutex<Vec<String>>> = Arc::default();
        let gone = Arc::new(AtomicBool::new(false));
        let open = Arc::new(tokio::sync::Notify::new());
        let osh: Arc<Osh> = Arc::default();
        let (l, g, o, h) = (log.clone(), gone.clone(), open.clone(), osh.clone());
        let env = setup_transport(max, PERSONAL, move |fake, _| Moves {
            fake,
            log: l,
            freeze,
            gone: g,
            gate: gate.map(|t| (t, o)),
            seen: Arc::default(),
            osh: h,
        });
        env.runner.set_move_wait(Duration::from_secs(2));
        env.runner
            .set_gone_wait(Duration::from_millis(300), Duration::from_millis(10));
        M {
            env,
            log,
            gone,
            open,
            osh,
        }
    }

    const RUST: &str = "[[toolchains]]\nid = \"rust\"\nsource = \"owner\"\n";

    fn plain<T: OshTransport>(env: &Env<T>, name: &str) {
        project_file(env, name, &format!("context = \"personal\"\n{CREATED}"));
    }

    fn with_rust<T: OshTransport>(env: &Env<T>, name: &str) {
        project_file(
            env,
            name,
            &format!("context = \"personal\"\n{CREATED}{RUST}"),
        );
    }

    fn sandboxes(names: &[&str]) -> Result<Value, OshError> {
        Ok(json!(
            names
                .iter()
                .map(|n| json!({"name": n, "phase": "Ready"}))
                .collect::<Vec<_>>()
        ))
    }

    fn rust_tag() -> String {
        let d = img::dockerfile("claude-code:latest", &img::image_set(&["rust"])).unwrap();
        img::tag(&img::image_name(&d))
    }

    fn exported(sandbox: &str) -> Result<Value, OshError> {
        Ok(
            json!({"name": sandbox, "archive": format!("/osh/transfers/{sandbox}-1.tar"),
                  "manifest": SUM, "files": 3, "bytes": 1024, "workspace_in_home": true}),
        )
    }

    fn imported(sandbox: &str) -> Result<Value, OshError> {
        Ok(
            json!({"name": sandbox, "manifest": SUM, "matched": true, "files": 3,
                  "archive_removed": true}),
        )
    }

    /// osh for a move of `sandbox` that goes through: it exists, the image builds, the
    /// archive is made and matches.
    fn osh_ok<T: OshTransport>(env: &Env<T>, sandbox: &str) {
        env.fake.script("sandbox_list", vec![sandboxes(&[sandbox])]);
        env.fake
            .script("sandbox_options", vec![Ok(json!({"images": []}))]);
        env.fake.script(
            "image_build",
            vec![
                Ok(json!({"image": "x", "built": false, "dockerfile": "x"})),
                Ok(json!({"image": "x", "built": true})),
            ],
        );
        env.fake.script("sandbox_export", vec![exported(sandbox)]);
        env.fake.script("sandbox_import", vec![imported(sandbox)]);
        env.fake.script("sandbox_apply", vec![created()]);
        env.fake.script(
            "transfer_remove",
            vec![Ok(json!({"name": sandbox, "removed": true}))],
        );
    }

    fn created() -> Result<Value, OshError> {
        Ok(json!({"action": "created", "name": "x"}))
    }

    /// A ticket of a new project `name` in its first prompt step, whose turn never ends;
    /// the project then gets rust (an image toolchain) and osh is set for its move.
    async fn working(m: &M, name: &str) -> String {
        let env = &m.env;
        plain(env, name);
        let id = queued_project(env, name, &[]);
        script_run(&env.fake, AutoReply::Hang);
        env.runner.tick().await;
        eventually(|| {
            env.state
                .get(&id)
                .and_then(|r| r.session)
                .is_some_and(|s| s.view.given.is_some())
        })
        .await;
        with_rust(env, name);
        osh_ok(env, &format!("mh-p-{name}"));
        id
    }

    async fn preview<T: OshTransport>(env: &Env<T>, p: &str) -> ImagePreview {
        env.runner.image_preview(p).await.unwrap()
    }

    async fn confirm<T: OshTransport>(env: &Env<T>, p: &str) -> Value {
        let code = preview(env, p).await.confirm_code;
        env.runner
            .image_confirm(p, &code, "build and move")
            .await
            .unwrap()
    }

    async fn ended<T: OshTransport>(env: &Env<T>, sandbox: &str) -> ImageWork {
        eventually(|| {
            env.status
                .image_work(sandbox)
                .is_some_and(|w| !w.running && w.answer == "build and move")
        })
        .await;
        env.status.image_work(sandbox).unwrap()
    }

    fn log(m: &M) -> Vec<String> {
        m.log.lock().unwrap().clone()
    }

    fn count(m: &M, name: &str) -> usize {
        log(m).iter().filter(|n| *n == name).count()
    }

    fn at(m: &M, name: &str) -> usize {
        log(m)
            .iter()
            .rposition(|n| n == name)
            .unwrap_or_else(|| panic!("no {name} in {:?}", log(m)))
    }

    fn home<T: OshTransport>(env: &Env<T>) -> std::path::PathBuf {
        env.dir.path().to_path_buf()
    }

    fn image_of<T: OshTransport>(env: &Env<T>, name: &str) -> Option<String> {
        millhouse::projects::read_project(&env.dir.path().join("projects"), name)
            .unwrap()
            .unwrap()
            .image
    }

    fn starts<T: OshTransport>(env: &Env<T>, id: &str) -> Vec<Vec<String>> {
        env.fake.sim().starts(id)
    }

    #[tokio::test]
    async fn build_and_move_parks_the_run_moves_the_home_and_resumes_it_where_it_was() {
        let m = mk(None, None, 1);
        let env = &m.env;
        let id = working(&m, "mva").await;
        let p = preview(env, "mva").await;
        assert_eq!(
            p.answers,
            ["build and move", "delete and recreate", "run without it"]
        );
        let y = &p.choices[0];
        assert_eq!((y.answer, y.key), ("build and move", "y"));
        let steps = y.steps.join("\n");
        assert!(
            steps.contains(&format!("stop every agent of mh-p-mva ({id})")),
            "{steps}"
        );
        assert!(steps.contains("archive /sandbox of mh-p-mva"), "{steps}");
        assert!(y.keeps.join("\n").contains("Claude conversations"));
        assert!(p.notes.join("\n").contains("free space"), "{:?}", p.notes);
        assert!(
            y.blurb[0].contains("Stops the agents of mh-p-mva, moves its home into mh-p-mva"),
            "{:?}",
            y.blurb
        );
        env.fake.sim().auto(&id, done());
        let r = confirm(env, "mva").await;
        assert_eq!(r["started"], true);
        let w = ended(env, "mh-p-mva").await;
        assert_eq!(w.step, ImageStep::Done, "{w:?}");
        // Built, then sessions closed, archived and proved, deleted, created, imported.
        let order = [
            "image_build",
            "kill-server",
            "sandbox_export",
            "sandbox_delete",
            "sandbox_apply",
        ];
        let mut pos: Vec<usize> = order.iter().map(|n| at(&m, n)).collect();
        pos.push(log(&m).iter().position(|n| n == "sandbox_import").unwrap());
        assert!(pos.windows(2).all(|w| w[0] < w[1]), "{:?}", log(&m));
        assert_eq!(env.fake.sim().deleted(), ["mh-p-mva"]);
        assert_eq!(env.fake.sim().server_kills(), ["mh-p-mva"]);
        let applies = calls_of(&env.fake, "sandbox_apply");
        let last = applies.last().unwrap();
        assert_eq!(last["spec"]["name"], "mh-p-mva");
        assert_eq!(last["spec"]["image"], rust_tag());
        // The import keeps the archive; once `imported` is on record, osh removes it on
        // this computer (no second transfer).
        let imports = calls_of(&env.fake, "sandbox_import");
        assert_eq!(imports.len(), 1);
        assert_eq!(imports[0]["archive"], "/osh/transfers/mh-p-mva-1.tar");
        assert_eq!(imports[0]["manifest"], SUM);
        assert_eq!(imports[0]["remove_archive"], false);
        assert_eq!(
            calls_of(&env.fake, "transfer_remove"),
            [json!({"name": "mh-p-mva", "archive": "mh-p-mva-1.tar", "manifest": SUM})]
        );
        assert!(at(&m, "transfer_remove") > at(&m, "sandbox_import"));
        assert!(m.osh.archive_gone.load(Ordering::SeqCst));
        assert!(!has_marker(&home(env), "mh-p-mva"));
        assert_eq!(image_of(env, "mva"), Some(rust_tag()));
        // The parked run goes on in the new sandbox, on the same conversation.
        env.runner.wait_idle().await;
        let t = ticket(env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        let s = starts(env, &id);
        assert_eq!(s.len(), 2, "{s:?}");
        assert_eq!((&s[1][3], s[1][4].as_str()), (&s[0][3], "resume"));
        assert!(
            comments(&t).contains("moved to the image"),
            "{}",
            comments(&t)
        );
        assert!(!comments(&t).contains("runner crashed"), "{}", comments(&t));
    }

    #[tokio::test]
    async fn a_needs_you_run_is_parked_not_refused_and_keeps_its_question() {
        let m = mk(None, None, 1);
        let env = &m.env;
        plain(env, "mvb");
        let id = queued_project(env, "mvb", &[]);
        script_run(&env.fake, AutoReply::Ask("which db?".into()));
        env.runner.tick().await;
        eventually(|| {
            env.store.get(&id).unwrap().status == Status::NeedsYou
                && env.state.get(&id).is_some_and(|r| r.asked.is_some())
        })
        .await;
        with_rust(env, "mvb");
        osh_ok(env, "mh-p-mvb");
        let p = preview(env, "mvb").await;
        assert!(p.choices[0].refused.is_none(), "{:?}", p.choices[0]);
        env.fake.sim().auto(&id, done());
        confirm(env, "mvb").await;
        let w = ended(env, "mh-p-mvb").await;
        assert_eq!(w.step, ImageStep::Done, "{w:?}");
        assert_eq!(env.fake.sim().deleted(), ["mh-p-mvb"]);
        tokio::time::sleep(Duration::from_millis(200)).await;
        let t = ticket(env, &id);
        assert_eq!(t.status, Status::NeedsYou, "{:#?}", t.history);
        assert!(env.state.get(&id).unwrap().asked.is_some());
        env.runner.answer(&id, "postgres").await.unwrap();
        env.runner.wait_idle().await;
        let t = ticket(env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        assert_eq!(env.fake.sim().typed(&id)[0], "postgres");
    }

    #[tokio::test]
    async fn a_run_in_a_command_step_is_waited_for_and_past_the_limit_nothing_is_deleted() {
        let m = mk(None, None, 1);
        let env = &m.env;
        plain(env, "mvc");
        let id = queued_project(env, "mvc", &[]);
        script_run(&env.fake, AutoReply::Hang);
        // `prepare`'s job never ends.
        env.fake.script("job_status", vec![running()]);
        env.runner.tick().await;
        eventually(|| env.state.get(&id).is_some_and(|r| r.job.is_some())).await;
        with_rust(env, "mvc");
        osh_ok(env, "mh-p-mvc");
        env.runner.set_move_wait(Duration::from_millis(300));
        confirm(env, "mvc").await;
        let w = ended(env, "mh-p-mvc").await;
        assert_eq!(w.step, ImageStep::Park, "{w:?}");
        let e = w.error.unwrap();
        assert!(e.contains(&id), "{e}");
        assert!(e.contains("nothing was deleted"), "{e}");
        assert_eq!(count(&m, "sandbox_export"), 0);
        assert!(env.fake.sim().deleted().is_empty());
        assert!(!has_marker(&home(env), "mh-p-mvc"), "the move ended");
        // The run was never cut short: it still follows its job.
        assert_eq!(ticket(env, &id).status, Status::Working);
        assert!(env.state.get(&id).unwrap().job.is_some());
        assert_eq!(image_of(env, "mvc"), None);
    }

    #[tokio::test]
    async fn the_tick_admits_no_ticket_and_the_cleanup_skips_the_sandbox_while_it_moves() {
        let m = mk(None, Some("sandbox_export"), 2);
        let env = &m.env;
        let id = working(&m, "mvd").await;
        env.fake.sim().auto(&id, done());
        confirm(env, "mvd").await;
        // Held at the export: the marker is written, the run parked.
        eventually(|| {
            read_marker(&home(env), "mh-p-mvd")
                .ok()
                .flatten()
                .is_some_and(|m| m.step == MoveStep::Parked)
        })
        .await;
        let marker = read_marker(&home(env), "mh-p-mvd").unwrap().unwrap();
        assert_eq!(count(&m, "kill-server"), 1);
        assert_eq!(marker.parked, std::slice::from_ref(&id));
        let other = queued_project(env, "mvd", &[]);
        // A done ticket the runner worked on, due for its cleanup in the sandbox.
        let finished = queued_project(env, "mvd", &[]);
        env.store
            .set_status(
                &finished,
                Status::Working,
                Some("runner: started"),
                "runner",
            )
            .unwrap();
        env.store
            .set_status(&finished, Status::Done, None, "owner")
            .unwrap();
        env.fake.script(
            "sandbox_exec",
            vec![Ok(json!({"exit_code": 0, "stdout": "", "stderr": ""}))],
        );
        let applies = count(&m, "sandbox_apply");
        let execs = count(&m, "sandbox_exec");
        env.runner.tick().await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(ticket(env, &other).status, Status::Queued);
        assert_eq!(count(&m, "sandbox_apply"), applies);
        assert_eq!(count(&m, "sandbox_exec"), execs, "{:?}", log(&m));
        assert!(
            !comments(&ticket(env, &finished)).contains("cleaned up"),
            "the cleanup waits for the move"
        );
        // Nothing reaches into the sandbox meanwhile.
        assert!(matches!(
            env.runner.ensure_session(&id).await,
            Err(millhouse::runner::HandBackError::Moving(_))
        ));
        m.open.notify_one();
        let w = ended(env, "mh-p-mvd").await;
        assert_eq!(w.step, ImageStep::Done, "{w:?}");
        env.runner.tick().await;
        eventually(|| ticket(env, &other).status != Status::Queued).await;
        eventually(|| comments(&ticket(env, &finished)).contains("cleaned up")).await;
    }

    #[tokio::test]
    async fn a_run_waiting_on_the_apply_lock_goes_back_to_queued() {
        // Two tickets of one project: whichever run takes the apply lock first holds it (its
        // create waits); the other, admitted before the move, waits on it. Both runs start in
        // the same tick, so either may win. The move begins: the waiter goes back to queued,
        // untouched, while the holder's create goes on.
        let m = mk(None, Some("sandbox_apply"), 2);
        let env = &m.env;
        plain(env, "mve");
        let a = queued_project(env, "mve", &[]);
        let b = queued_project(env, "mve", &[]);
        script_run(&env.fake, AutoReply::Hang);
        env.runner.tick().await;
        eventually(|| {
            ticket(env, &a).status == Status::Working && ticket(env, &b).status == Status::Working
        })
        .await;
        with_rust(env, "mve");
        osh_ok(env, "mh-p-mve");
        confirm(env, "mve").await;
        eventually(|| {
            ticket(env, &a).status == Status::Queued || ticket(env, &b).status == Status::Queued
        })
        .await;
        let (waiter, holder) = if ticket(env, &a).status == Status::Queued {
            (&a, &b)
        } else {
            (&b, &a)
        };
        // The holder is still in its create: only the waiter went back.
        assert_eq!(ticket(env, holder).status, Status::Working);
        assert_eq!(count(&m, "sandbox_apply"), 0, "{:?}", log(&m));
        let t = ticket(env, waiter);
        assert!(
            t.history
                .iter()
                .any(|h| h.text.contains(millhouse::runner::MOVE_REQUEUE_NOTE)),
            "{:#?}",
            t.history
        );
        // The holder's create goes on; its run reaches its first step and goes back to
        // queued too.
        m.open.notify_one();
        eventually(|| ticket(env, holder).status == Status::Queued).await;
        let w = ended(env, "mh-p-mve").await;
        assert_eq!(w.step, ImageStep::Done, "{w:?}");
    }

    async fn failed_at(m: &M, sandbox: &str, step: ImageStep) -> String {
        let w = ended(&m.env, sandbox).await;
        assert_eq!(w.step, step, "{w:?}");
        w.error.unwrap()
    }

    #[tokio::test]
    async fn a_failed_build_or_export_deletes_nothing_ends_the_move_and_the_run_goes_on() {
        for (name, tool, reply) in [
            (
                "mvf",
                "image_build",
                Err(OshError::Refused("verify failed: cc --version".into())),
            ),
            (
                "mvg",
                "sandbox_export",
                Err(OshError::Refused(
                    "export of mh-p-mvg failed: a file in the home could not be read".into(),
                )),
            ),
            (
                "mvh",
                "sandbox_export",
                // No proof in the reply: never an export.
                Ok(json!({"name": "mh-p-mvh", "archive": "/osh/transfers/a.tar"})),
            ),
            (
                "mvi",
                "sandbox_export",
                Err(OshError::TimedOut("no answer in 1 s".into())),
            ),
            (
                // osh's workspace is outside the home: not in the archive.
                "mvy",
                "sandbox_export",
                Ok(
                    json!({"name": "mh-p-mvy", "archive": "/osh/transfers/mh-p-mvy-1.tar",
                          "manifest": SUM, "files": 3, "bytes": 1024,
                          "workspace_in_home": false}),
                ),
            ),
            (
                "mvz",
                "kill-server",
                Ok(json!({"exit_code": 1, "stdout": "", "stderr": "lost server"})),
            ),
        ] {
            let m = mk(None, None, 1);
            let env = &m.env;
            let id = working(&m, name).await;
            let sandbox = format!("mh-p-{name}");
            if tool == "image_build" {
                env.fake.script(
                    "image_build",
                    vec![
                        Ok(json!({"image": "x", "built": false, "dockerfile": "x"})),
                        reply,
                    ],
                );
            } else if tool == "kill-server" {
                *m.osh.kill_reply.lock().unwrap() = Some(reply.unwrap());
            } else {
                env.fake.script(tool, vec![reply]);
            }
            env.fake.sim().auto(&id, done());
            confirm(env, name).await;
            let step = match tool {
                "image_build" => ImageStep::Build,
                "kill-server" => ImageStep::Park,
                _ => ImageStep::Export,
            };
            let e = failed_at(&m, &sandbox, step).await;
            assert!(e.contains("nothing was deleted"), "{name}: {e}");
            if name == "mvi" {
                assert!(e.contains("osh may still be working"), "{e}");
            }
            // An archive osh made is removed on this computer when the move ends here: a
            // new confirm makes a new one, so none piles up.
            let removals = calls_of(&env.fake, "transfer_remove");
            if name == "mvy" {
                assert!(e.contains("outside its home"), "{e}");
                assert_eq!(
                    removals,
                    [json!({"name": "mh-p-mvy", "archive": "mh-p-mvy-1.tar", "manifest": SUM})]
                );
                assert!(m.osh.archive_gone.load(Ordering::SeqCst));
            } else {
                assert!(removals.is_empty(), "{name}: {removals:?}");
            }
            if name == "mvz" {
                assert!(e.contains("lost server"), "{e}");
                assert_eq!(count(&m, "sandbox_export"), 0);
                // Its session was never closed: the run goes on in the turn it was in.
                eventually(|| {
                    env.state.get(&id).is_some() && ticket(env, &id).status == Status::Working
                })
                .await;
                assert!(env.fake.sim().deleted().is_empty());
                assert!(!has_marker(&home(env), &sandbox));
                continue;
            }
            assert!(env.fake.sim().deleted().is_empty(), "{name}");
            assert_eq!(count(&m, "sandbox_import"), 0, "{name}");
            assert!(!has_marker(&home(env), &sandbox), "{name}");
            assert_eq!(image_of(env, name), None, "{name}");
            if name == "mvf" {
                // Never parked: its turn goes on as it was.
                assert_eq!(ticket(env, &id).status, Status::Working);
                assert!(env.fake.sim().server_kills().is_empty());
                continue;
            }
            // The parked run goes on in the old sandbox, its session started again.
            env.runner.wait_idle().await;
            let t = ticket(env, &id);
            assert_eq!(t.status, Status::InReview, "{name}: {:#?}", t.history);
        }
    }

    /// The move of `name` stops at `tool` (osh refuses it once); the marker keeps the step
    /// and the archive, the ticket is told, nothing is deleted again on the retry, and the
    /// retry finishes.
    async fn kept_then_retried(name: &str, tool: &str, step: ImageStep, kept: MoveStep) {
        let m = mk(None, None, 1);
        let env = &m.env;
        let id = working(&m, name).await;
        let sandbox = format!("mh-p-{name}");
        let refusal = format!("{tool} refused by the test");
        match tool {
            "sandbox_delete" => env.fake.sim().refuse_delete(Some(&refusal)),
            "sandbox_apply" => env.fake.script(
                "sandbox_apply",
                vec![Err(OshError::Refused(refusal.clone())), created()],
            ),
            "sandbox_import" => env.fake.script(
                "sandbox_import",
                vec![
                    Err(OshError::Refused(format!(
                        "import into {sandbox} failed: manifest differs: the archive that \
                         reached the sandbox is not the one exported; the archive is kept at \
                         /osh/transfers/{sandbox}-1.tar"
                    ))),
                    imported(&sandbox),
                ],
            ),
            _ => unreachable!(),
        }
        // Only the move's own create is scripted to fail: the run's create came before.
        env.fake.sim().auto(&id, done());
        confirm(env, name).await;
        let e = failed_at(&m, &sandbox, step).await;
        assert!(!e.is_empty());
        let mk_ = read_marker(&home(env), &sandbox).unwrap().unwrap();
        assert_eq!(mk_.step, kept, "{mk_:?}");
        assert_eq!(
            mk_.archive.as_deref(),
            Some(format!("/osh/transfers/{sandbox}-1.tar").as_str())
        );
        assert_eq!(mk_.manifest.as_deref(), Some(SUM));
        assert!(mk_.error.is_some());
        let t = ticket(env, &id);
        let c = comments(&t);
        assert!(c.contains("Its home is kept in an archive"), "{c}");
        assert!(c.contains("confirm build"), "{c}");
        // Still parked: no run goes on, the image is not written.
        assert_eq!(t.status, Status::Working);
        assert!(env.state.get(&id).is_some());
        assert_eq!(image_of(env, name), None);
        // A stopped move still holds the sandbox: no ticket starts, no cleanup runs.
        let other = queued_project(env, name, &[]);
        let finished = queued_project(env, name, &[]);
        env.store
            .set_status(
                &finished,
                Status::Working,
                Some("runner: started"),
                "runner",
            )
            .unwrap();
        env.store
            .set_status(&finished, Status::Done, None, "owner")
            .unwrap();
        env.fake.script(
            "sandbox_exec",
            vec![Ok(json!({"exit_code": 0, "stdout": "", "stderr": ""}))],
        );
        env.runner.tick().await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(ticket(env, &other).status, Status::Queued);
        assert!(!comments(&ticket(env, &finished)).contains("cleaned up"));
        env.store.unqueue(&other, "owner").unwrap();
        // The box offers only to go on.
        env.fake.sim().refuse_delete(None);
        let applies = calls_of(&env.fake, "sandbox_apply").len();
        if tool == "sandbox_import" {
            // The new sandbox went away meanwhile: the retry makes it again.
            env.fake.script("sandbox_list", vec![sandboxes(&[])]);
        }
        let p = preview(env, name).await;
        assert_eq!(p.answers, ["build and move"], "{:?}", p.notes);
        assert!(
            p.notes.join("\n").contains("stopped after"),
            "{:?}",
            p.notes
        );
        let refused = env
            .runner
            .image_confirm(name, &p.confirm_code, "delete and recreate")
            .await;
        assert!(matches!(refused, Err(ImageFail::Invalid(_))), "{refused:?}");
        confirm(env, name).await;
        let w = ended(env, &sandbox).await;
        assert_eq!(w.step, ImageStep::Done, "{w:?}");
        // Deleted once in all: a retry past the delete never deletes again (a refused
        // delete is asked once more).
        let asked = if kept >= MoveStep::Deleted { 1 } else { 2 };
        assert_eq!(count(&m, "sandbox_delete"), asked, "{:?}", log(&m));
        assert_eq!(env.fake.sim().deleted(), std::slice::from_ref(&sandbox));
        assert!(!has_marker(&home(env), &sandbox));
        assert_eq!(image_of(env, name), Some(rust_tag()));
        if tool == "sandbox_import" {
            assert_eq!(calls_of(&env.fake, "sandbox_apply").len(), applies + 1);
        }
        env.runner.wait_idle().await;
        assert_eq!(ticket(env, &id).status, Status::InReview);
    }

    #[tokio::test]
    async fn a_refused_delete_keeps_the_marker_and_the_archive_and_a_retry_deletes_once() {
        kept_then_retried(
            "mvj",
            "sandbox_delete",
            ImageStep::Delete,
            MoveStep::Exported,
        )
        .await;
    }

    #[tokio::test]
    async fn a_failed_create_keeps_the_marker_and_a_retry_never_deletes_again() {
        kept_then_retried(
            "mvk",
            "sandbox_apply",
            ImageStep::Recreate,
            MoveStep::Deleted,
        )
        .await;
    }

    #[tokio::test]
    async fn a_manifest_mismatch_keeps_the_archive_and_the_marker_and_a_retry_imports_again() {
        kept_then_retried(
            "mvl",
            "sandbox_import",
            ImageStep::Import,
            MoveStep::Recreated,
        )
        .await;
    }

    /// `sandbox_delete` times out; osh lists the sandbox `listed` more times.
    struct SlowDelete {
        fake: Arc<FakeTransport>,
        listed: Arc<AtomicUsize>,
        deleting: Arc<AtomicBool>,
    }

    impl OshTransport for SlowDelete {
        async fn call(&self, tool: &str, args: Value) -> Result<Value, OshError> {
            if tool == "sandbox_delete" {
                self.deleting.store(true, Ordering::SeqCst);
                let _ = self.fake.call("sandbox_delete_timed_out", args).await;
                return Err(OshError::TimedOut("call timed out".into()));
            }
            if tool == "sandbox_list" && self.deleting.load(Ordering::SeqCst) {
                let n = self.listed.load(Ordering::SeqCst);
                let _ = self.fake.call("sandbox_list_after", json!({})).await;
                if n > 0 {
                    self.listed.store(n - 1, Ordering::SeqCst);
                    return sandboxes(&["mh-p-mvm", "mh-p-mvn"]);
                }
                return sandboxes(&[]);
            }
            self.fake.call(tool, args).await
        }
    }

    async fn slow_delete(name: &str, listed: usize) -> (Env<SlowDelete>, String) {
        let l = Arc::new(AtomicUsize::new(listed));
        let env = setup_transport(1, PERSONAL, move |fake, _| SlowDelete {
            fake,
            listed: l,
            deleting: Arc::default(),
        });
        env.runner.set_move_wait(Duration::from_secs(2));
        env.runner
            .set_gone_wait(Duration::from_millis(300), Duration::from_millis(10));
        plain(&env, name);
        let id = queued_project(&env, name, &[]);
        script_run(&env.fake, AutoReply::Hang);
        env.runner.tick().await;
        eventually(|| {
            env.state
                .get(&id)
                .and_then(|r| r.session)
                .is_some_and(|s| s.view.given.is_some())
        })
        .await;
        with_rust(&env, name);
        osh_ok(&env, &format!("mh-p-{name}"));
        env.fake
            .script("sandbox_delete_timed_out", vec![Ok(json!({}))]);
        env.fake.script("sandbox_list_after", vec![Ok(json!({}))]);
        env.fake.sim().auto(&id, done());
        confirm(&env, name).await;
        (env, id)
    }

    #[tokio::test]
    async fn a_delete_that_times_out_waits_until_osh_no_longer_lists_the_sandbox() {
        let (env, id) = slow_delete("mvm", 3).await;
        let w = ended(&env, "mh-p-mvm").await;
        assert_eq!(w.step, ImageStep::Done, "{w:?}");
        assert!(calls_of(&env.fake, "sandbox_list_after").len() >= 4);
        assert_eq!(calls_of(&env.fake, "sandbox_delete_timed_out").len(), 1);
        env.runner.wait_idle().await;
        assert_eq!(ticket(&env, &id).status, Status::InReview);
    }

    #[tokio::test]
    async fn a_delete_osh_may_still_finish_creates_nothing_while_it_is_listed() {
        let (env, id) = slow_delete("mvn", 10_000).await;
        let w = ended(&env, "mh-p-mvn").await;
        assert_eq!(w.step, ImageStep::Delete, "{w:?}");
        assert!(
            w.error
                .as_deref()
                .unwrap()
                .contains("osh may still be deleting"),
            "{w:?}"
        );
        // Only the run's own create before the move.
        assert_eq!(calls_of(&env.fake, "sandbox_apply").len(), 1);
        assert!(calls_of(&env.fake, "sandbox_import").is_empty());
        let mk_ = read_marker(&home(&env), "mh-p-mvn").unwrap().unwrap();
        assert_eq!(mk_.step, MoveStep::Exported);
        assert_eq!(ticket(&env, &id).status, Status::Working);
    }

    /// A second runner over the same files and osh: the restarted process.
    fn restarted(m: &M) -> Runner<Moves> {
        let env = &m.env;
        let state = RunnerState::open(env.dir.path().join("runner-state.json")).unwrap();
        let runner = Runner::new_with(
            env.store.clone(),
            OshClient::new(Moves {
                fake: env.fake.clone(),
                log: m.log.clone(),
                freeze: None,
                gone: Arc::default(),
                gate: None,
                seen: Arc::default(),
                osh: m.osh.clone(),
            }),
            env.cfg.clone(),
            state,
            POLL,
            RunnerExtras {
                status: env.status.clone(),
                projects_dir: Some(env.dir.path().join("projects")),
                shares_dir: Some(env.dir.path().join("shares")),
                ..Default::default()
            },
        );
        runner.set_gone_wait(Duration::from_millis(300), Duration::from_millis(10));
        runner
    }

    /// The move of `name` is cut short (the process gone) at the first call `freeze`; a
    /// restarted runner goes on from the marker: each step once in all, the run resumed.
    async fn restart_at(name: &str, freeze: &'static str, step: MoveStep) {
        // The run's own create comes first.
        let skip = usize::from(freeze == "sandbox_apply");
        let m = mk(Some((freeze, skip)), None, 1);
        let env = &m.env;
        let id = working(&m, name).await;
        let sandbox = format!("mh-p-{name}");
        env.fake.sim().auto(&id, done());
        confirm(env, name).await;
        eventually(|| m.gone.load(Ordering::SeqCst)).await;
        let mk_ = read_marker(&home(env), &sandbox).unwrap().unwrap();
        assert_eq!(mk_.step, step, "{mk_:?}");
        let runner = restarted(&m);
        runner.resume().await;
        let w = ended(env, &sandbox).await;
        assert_eq!(w.step, ImageStep::Done, "{name}: {w:?}");
        runner.wait_idle().await;
        for tool in ["sandbox_export", "sandbox_delete"] {
            assert_eq!(count(&m, tool), 1, "{name}: {tool}: {:?}", log(&m));
        }
        let imports = calls_of(&env.fake, "sandbox_import");
        assert_eq!(imports.len(), 1, "{name}: {imports:?}");
        assert_eq!(imports[0]["remove_archive"], false);
        assert_eq!(calls_of(&env.fake, "transfer_remove").len(), 1, "{name}");
        assert!(m.osh.archive_gone.load(Ordering::SeqCst), "{name}");
        assert_eq!(
            env.fake.sim().deleted(),
            std::slice::from_ref(&sandbox),
            "{name}"
        );
        assert!(!has_marker(&home(env), &sandbox));
        assert_eq!(image_of(env, name), Some(rust_tag()));
        let t = ticket(env, &id);
        assert_eq!(t.status, Status::InReview, "{name}: {:#?}", t.history);
        assert!(!comments(&t).contains("lost the run"), "{}", comments(&t));
    }

    #[tokio::test]
    async fn a_restart_during_the_build_goes_on_from_the_marker() {
        restart_at("mvo", "image_build", MoveStep::Begun).await;
    }

    #[tokio::test]
    async fn a_restart_while_the_sessions_close_goes_on_from_the_marker() {
        restart_at("mvp", "kill-server", MoveStep::Built).await;
    }

    #[tokio::test]
    async fn a_restart_during_the_export_archives_again_and_deletes_once() {
        restart_at("mvq", "sandbox_export", MoveStep::Parked).await;
    }

    #[tokio::test]
    async fn a_restart_at_the_delete_deletes_once() {
        restart_at("mvr", "sandbox_delete", MoveStep::Exported).await;
    }

    #[tokio::test]
    async fn a_restart_after_the_delete_never_deletes_again_and_creates_from_the_archive() {
        restart_at("mvs", "sandbox_apply", MoveStep::Deleted).await;
    }

    #[tokio::test]
    async fn a_restart_during_the_import_imports_from_the_kept_archive() {
        restart_at("mvt", "sandbox_import", MoveStep::Recreated).await;
    }

    #[tokio::test]
    async fn a_restart_after_the_import_removes_the_leftover_archive() {
        restart_at("mwf", "transfer_remove", MoveStep::Imported).await;
    }

    #[tokio::test]
    async fn an_unreadable_marker_at_a_start_deletes_nothing_and_says_so() {
        let m = mk(None, None, 1);
        let env = &m.env;
        plain(env, "mvu");
        let path = marker_path(&home(env), "mh-p-mvu");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "step = \"deleted\"\n").unwrap();
        osh_ok(env, "mh-p-mvu");
        let runner = restarted(&m);
        runner.resume().await;
        eventually(|| env.status.image_work("mh-p-mvu").is_some()).await;
        let w = env.status.image_work("mh-p-mvu").unwrap();
        assert!(w.error.unwrap().contains("cannot be read"));
        assert!(log(&m).is_empty(), "{:?}", log(&m));
        assert!(path.exists());
        // No ticket of the sandbox starts.
        let id = queued_project(env, "mvu", &[]);
        runner.tick().await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(ticket(env, &id).status, Status::Queued);
    }

    #[tokio::test]
    async fn build_and_move_is_only_offered_for_a_sandbox_that_exists_and_needs_its_code() {
        let m = mk(None, None, 1);
        let env = &m.env;
        with_rust(env, "mvv");
        osh_ok(env, "mh-p-other");
        let p = preview(env, "mvv").await;
        assert_eq!(p.answers, ["build", "run without it"]);
        let r = env
            .runner
            .image_confirm("mvv", &p.confirm_code, "build and move")
            .await;
        assert!(
            matches!(&r, Err(ImageFail::Invalid(e)) if e.contains("was not offered")),
            "{r:?}"
        );
        env.fake
            .script("sandbox_list", vec![sandboxes(&["mh-p-mvv"])]);
        let r = env
            .runner
            .image_confirm("mvv", "nope", "build and move")
            .await;
        assert!(matches!(r, Err(ImageFail::Invalid(_))), "{r:?}");
        assert!(!has_marker(&home(env), "mh-p-mvv"));
        assert_eq!(count(&m, "sandbox_export"), 0);
    }

    #[tokio::test]
    async fn a_move_and_a_removal_refuse_each_other() {
        let m = mk(None, None, 1);
        let env = &m.env;
        with_rust(env, "mvw");
        osh_ok(env, "mh-p-mvw");
        // Being removed: no move.
        let dir = env.dir.path().join("projects");
        std::fs::write(
            dir.join("mvw.removing"),
            "step = \"stop_runs\"\nstarted_at = \"2026-11-21T10:00:00Z\"\n",
        )
        .unwrap();
        let r = env.runner.image_preview("mvw").await;
        assert!(matches!(r, Err(ImageFail::Busy(_))), "{r:?}");
        std::fs::remove_file(dir.join("mvw.removing")).unwrap();
        // A move's marker written after the preview's check still sees a removal begun in
        // between: the move does not start.
        let p = preview(env, "mvw").await;
        std::fs::write(
            dir.join("mvw.removing"),
            "step = \"stop_runs\"\nstarted_at = \"2026-11-21T10:00:00Z\"\n",
        )
        .unwrap();
        let r = env
            .runner
            .image_confirm("mvw", &p.confirm_code, "build and move")
            .await;
        assert!(matches!(r, Err(ImageFail::Busy(_))), "{r:?}");
        assert!(!has_marker(&home(env), "mh-p-mvw"));
        assert_eq!(count(&m, "image_build"), 0);
    }

    #[tokio::test]
    async fn an_import_osh_finished_whose_reply_was_lost_is_imported_again_from_the_kept_archive() {
        let m = mk(None, None, 1);
        let env = &m.env;
        let id = working(&m, "mwa").await;
        // osh unpacks and proves the archive, then the reply is lost (osh restarted).
        m.osh.lose_imports.store(1, Ordering::SeqCst);
        env.fake.sim().auto(&id, done());
        confirm(env, "mwa").await;
        let e = failed_at(&m, "mh-p-mwa", ImageStep::Import).await;
        assert!(!e.is_empty());
        assert!(
            !m.osh.archive_gone.load(Ordering::SeqCst),
            "the archive stays until the import is on record"
        );
        confirm(env, "mwa").await;
        let w = ended(env, "mh-p-mwa").await;
        assert_eq!(w.step, ImageStep::Done, "{w:?}");
        assert!(m.osh.archive_gone.load(Ordering::SeqCst));
        env.runner.wait_idle().await;
        assert_eq!(ticket(env, &id).status, Status::InReview);
    }

    #[tokio::test]
    async fn a_removal_osh_did_not_answer_keeps_the_move_at_imported_and_resumes_nothing() {
        for (name, e) in [
            ("mwg", OshError::Unreachable("connection dropped".into())),
            ("mwh", OshError::TimedOut("no answer in 1200 s".into())),
            (
                "mwi",
                OshError::Refused("a transfer of mh-p-mwi is running".into()),
            ),
        ] {
            let m = mk(None, None, 1);
            let env = &m.env;
            let id = working(&m, name).await;
            let sandbox = format!("mh-p-{name}");
            env.fake.sim().transfers_on();
            env.fake.sim().fail_transfer("transfer_remove", e);
            env.fake.sim().auto(&id, done());
            confirm(env, name).await;
            let e = failed_at(&m, &sandbox, ImageStep::Import).await;
            assert!(e.contains("osh may still"), "{name}: {e}");
            let mk_ = read_marker(&home(env), &sandbox).unwrap().unwrap();
            assert_eq!(mk_.step, MoveStep::Imported, "{name}: {mk_:?}");
            // Nothing goes on: the run stays parked, the image is not written.
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert_eq!(starts(env, &id).len(), 1, "{name}");
            assert_eq!(ticket(env, &id).status, Status::Working, "{name}");
            assert_eq!(image_of(env, name), None, "{name}");
            assert_eq!(env.fake.sim().archives().len(), 1, "{name}");
            // Once osh answers, the retry removes it without importing again.
            confirm(env, name).await;
            let w = ended(env, &sandbox).await;
            assert_eq!(w.step, ImageStep::Done, "{name}: {w:?}");
            assert!(env.fake.sim().archives().is_empty(), "{name}");
            let tools: Vec<String> = env
                .fake
                .sim()
                .transfer_calls()
                .into_iter()
                .map(|(t, _)| t)
                .collect();
            assert_eq!(
                tools,
                [
                    "sandbox_export",
                    "sandbox_import",
                    "transfer_remove",
                    "transfer_remove"
                ],
                "{name}"
            );
            env.runner.wait_idle().await;
            assert_eq!(ticket(env, &id).status, Status::InReview, "{name}");
        }
    }

    #[tokio::test]
    async fn a_removal_osh_refuses_for_good_is_logged_and_the_move_goes_on() {
        let m = mk(None, None, 1);
        let env = &m.env;
        let id = working(&m, "mwj").await;
        env.fake.sim().transfers_on();
        env.fake.sim().fail_transfer(
            "transfer_remove",
            OshError::Refused("manifest differs: x is not the archive exported; it is kept".into()),
        );
        env.fake.sim().auto(&id, done());
        confirm(env, "mwj").await;
        let w = ended(env, "mh-p-mwj").await;
        assert_eq!(w.step, ImageStep::Done, "{w:?}");
        env.runner.wait_idle().await;
        assert_eq!(ticket(env, &id).status, Status::InReview);
    }

    #[tokio::test]
    async fn the_claude_token_check_never_runs_in_a_sandbox_being_moved() {
        let m = mk(None, Some("sandbox_export"), 1);
        let env = &m.env;
        let id = working(&m, "mwk").await;
        env.fake.sim().auto(&id, done());
        confirm(env, "mwk").await;
        eventually(|| {
            read_marker(&home(env), "mh-p-mwk")
                .ok()
                .flatten()
                .is_some_and(|m| m.step == MoveStep::Parked)
        })
        .await;
        env.fake.script(
            "claude_smoke",
            vec![Ok(json!({"exit_code": 0, "stdout": "{\"type\":\"result\",\"is_error\":false,\"result\":\"OK\"}", "stderr": ""}))],
        );
        env.fake
            .script("sandbox_list", vec![sandboxes(&["mh-p-mwk"])]);
        // Aimed at the sandbox (a failure's trigger), or any ready one (the start, `r`).
        let h = env
            .runner
            .check_claude_token("claude-code", Some("mh-p-mwk"))
            .await;
        assert_eq!(
            h.state,
            millhouse::claude_login::TokenState::Unknown,
            "{h:?}"
        );
        let h = env.runner.recheck_claude_token("claude-code").await;
        assert_eq!(
            h.state,
            millhouse::claude_login::TokenState::Unknown,
            "{h:?}"
        );
        assert!(h.reason.contains("no sandbox"), "{h:?}");
        assert!(env.fake.smokes().is_empty(), "{:?}", env.fake.smokes());
        m.open.notify_one();
        let w = ended(env, "mh-p-mwk").await;
        assert_eq!(w.step, ImageStep::Done, "{w:?}");
        // Back: the check runs there again.
        env.fake
            .script("sandbox_list", vec![sandboxes(&["mh-p-mwk"])]);
        env.runner.recheck_claude_token("claude-code").await;
        assert_eq!(env.fake.smokes(), ["mh-p-mwk"]);
    }

    #[tokio::test]
    async fn an_agent_setup_refresh_under_way_holds_the_move_before_the_sessions_close() {
        let m = mk(None, None, 1);
        let env = &m.env;
        let id = working(&m, "mwl").await;
        let op = millhouse::runner::migration::setup_op(&home(env), "mh-p-mwl").unwrap();
        env.fake.sim().auto(&id, done());
        confirm(env, "mwl").await;
        eventually(|| has_marker(&home(env), "mh-p-mwl")).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(count(&m, "kill-server"), 0, "{:?}", log(&m));
        // A refresh that begins now is refused.
        assert!(millhouse::runner::migration::setup_op(&home(env), "mh-p-mwl").is_err());
        drop(op);
        let w = ended(env, "mh-p-mwl").await;
        assert_eq!(w.step, ImageStep::Done, "{w:?}");
        assert!(millhouse::runner::migration::setup_op(&home(env), "mh-p-mwl").is_ok());
    }

    #[tokio::test]
    async fn an_answer_given_while_the_run_is_parked_is_typed_once_after_the_move() {
        let m = mk(None, Some("sandbox_export"), 1);
        let env = &m.env;
        plain(env, "mwb");
        let id = queued_project(env, "mwb", &[]);
        script_run(&env.fake, AutoReply::Ask("which db?".into()));
        env.runner.tick().await;
        eventually(|| {
            env.store.get(&id).unwrap().status == Status::NeedsYou
                && env.state.get(&id).is_some_and(|r| r.asked.is_some())
        })
        .await;
        with_rust(env, "mwb");
        osh_ok(env, "mh-p-mwb");
        env.fake.sim().auto(&id, done());
        confirm(env, "mwb").await;
        // Held at the export: the run is parked, its question still waits.
        eventually(|| count(&m, "kill-server") == 1).await;
        let t = ticket(env, &id);
        assert_eq!(t.status, Status::NeedsYou, "{:#?}", t.history);
        assert!(!comments(&t).contains("runner crashed"));
        env.runner.answer(&id, "postgres").await.unwrap();
        m.open.notify_one();
        let w = ended(env, "mh-p-mwb").await;
        assert_eq!(w.step, ImageStep::Done, "{w:?}");
        env.runner.wait_idle().await;
        let t = ticket(env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        assert_eq!(env.fake.sim().typed(&id), ["postgres"]);
    }

    #[tokio::test]
    async fn a_move_refused_because_the_image_is_being_made_leaves_no_marker() {
        // `mwc.a` and `mwc_a` share mh-p-mwc-a: a delete and recreate of one holds the
        // sandbox when the other's build and move is confirmed.
        let m = mk(None, Some("image_build"), 1);
        let env = &m.env;
        with_rust(env, "mwc.a");
        with_rust(env, "mwc_a");
        osh_ok(env, "mh-p-mwc-a");
        let first = preview(env, "mwc.a").await;
        let second = preview(env, "mwc_a").await;
        // The move's confirm passes its checks and waits on osh's sandbox list; the delete
        // and recreate takes the sandbox meanwhile.
        *m.osh.armed.lock().unwrap() = Some("sandbox_list");
        let r = env.runner.clone();
        let code = first.confirm_code.clone();
        let moving =
            tokio::spawn(async move { r.image_confirm("mwc.a", &code, "build and move").await });
        eventually(|| m.osh.armed.lock().unwrap().is_none()).await;
        env.runner
            .image_confirm("mwc_a", &second.confirm_code, "delete and recreate")
            .await
            .unwrap();
        m.osh.open.notify_one();
        let r = moving.await.unwrap();
        assert!(matches!(r, Err(ImageFail::Busy(_))), "{r:?}");
        assert!(!has_marker(&home(env), "mh-p-mwc-a"), "no stray marker");
        m.open.notify_one();
        eventually(|| {
            env.status
                .image_work("mh-p-mwc-a")
                .is_some_and(|w| !w.running)
        })
        .await;
        assert!(!has_marker(&home(env), "mh-p-mwc-a"));
        assert_eq!(count(&m, "sandbox_export"), 0);
    }

    #[tokio::test]
    async fn a_session_start_under_way_is_waited_for_before_the_sessions_close() {
        let m = mk(None, None, 1);
        let env = &m.env;
        plain(env, "mwd");
        let id = queued_project(env, "mwd", &[]);
        script_run(&env.fake, done());
        run_once(env).await;
        assert_eq!(ticket(env, &id).status, Status::InReview);
        with_rust(env, "mwd");
        osh_ok(env, "mh-p-mwd");
        // The owner opens the ticket's session; its first look waits.
        *m.osh.armed.lock().unwrap() = Some("has-session");
        let r = env.runner.clone();
        let i = id.clone();
        let opened = tokio::spawn(async move { r.ensure_session(&i).await });
        eventually(|| m.osh.armed.lock().unwrap().is_none()).await;
        confirm(env, "mwd").await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(count(&m, "kill-server"), 0, "{:?}", log(&m));
        m.osh.open.notify_one();
        let _ = opened.await.unwrap();
        let w = ended(env, "mh-p-mwd").await;
        assert_eq!(w.step, ImageStep::Done, "{w:?}");
        let l = log(&m);
        let opened_at = l.iter().position(|n| n == "has-session").unwrap();
        assert!(at(&m, "kill-server") > opened_at, "{l:?}");
    }

    #[tokio::test]
    async fn an_existing_sandbox_the_move_did_not_create_is_not_taken_as_recreated() {
        let m = mk(None, None, 1);
        let env = &m.env;
        let id = working(&m, "mwe").await;
        env.fake.script(
            "sandbox_apply",
            vec![Ok(json!({"action": "unchanged", "name": "mh-p-mwe"}))],
        );
        env.fake.sim().auto(&id, done());
        confirm(env, "mwe").await;
        let e = failed_at(&m, "mh-p-mwe", ImageStep::Recreate).await;
        assert!(e.contains("exists already"), "{e}");
        assert_eq!(count(&m, "sandbox_import"), 0);
        let mk_ = read_marker(&home(env), "mh-p-mwe").unwrap().unwrap();
        assert_eq!(mk_.step, MoveStep::Deleted);
        assert_eq!(image_of(env, "mwe"), None);
    }

    #[test]
    fn a_marker_written_by_hand_is_read_back() {
        let d = tempfile::tempdir().unwrap();
        let m = MoveMarker {
            sandbox: "mh-p-x".into(),
            project: "x".into(),
            projects: vec!["x".into()],
            context: Context::Personal,
            image: "mh-tc-1".into(),
            tag: "mh-tc-1:latest".into(),
            dockerfile: "FROM a\n".into(),
            verify: vec![],
            ids: vec!["rust".into()],
            step: MoveStep::Deleted,
            parked: vec![],
            archive: Some("/a.tar".into()),
            manifest: Some(SUM.into()),
            files: None,
            bytes: None,
            create_sent: false,
            error: None,
            started_at: time::OffsetDateTime::UNIX_EPOCH,
        };
        write_marker(d.path(), &m).unwrap();
        assert_eq!(read_marker(d.path(), "mh-p-x").unwrap(), Some(m));
    }
}
