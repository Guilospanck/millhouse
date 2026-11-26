use millhouse::agent_setup::AgentSetup;
use millhouse::config::Config;
use millhouse::live::FirstLine;
use millhouse::osh::{FakeTransport, OshClient, OshError, OshTransport};
use millhouse::playbook::{
    Action, AttachmentNote, CLAUDE_STEP_SCRIPT, FOLLOW_UP, NOTE_SKIPPED, QUICK_TURN, TicketFiles,
    legacy_plan,
};
use millhouse::runner::{CANCELLED_NOTE, CreateWait, Runner, RunnerExtras, SETUP_TAG, setup_hint};
use millhouse::runner_state::{KeptSession, RunRecord, RunnerState, RunnerStatus, TicketState};
use millhouse::store::{Filter, NewTicket, Store, TicketEntry};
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
    let store = Store::open(tickets, 1024 * 1024).unwrap();
    let fake = Arc::new(FakeTransport::new());
    // Only the screenshot tests look at the listing.
    fake.answer_no_screenshots(true);
    // Only the question tests leave a question file.
    fake.answer_no_question(true);
    // The sandbox's sessions are simulated; their calls stay out of `calls()`.
    fake.sim().on();
    let state = RunnerState::open(dir.path().join("runner-state.json")).unwrap();
    let extras = RunnerExtras {
        status: status.clone(),
        playbooks_dir: playbooks.then(|| dir.path().join("playbooks")),
        transcripts: Some(Transcripts::new(&dir.path().join(TRANSCRIPTS_HOME))),
        projects_dir: Some(dir.path().join("projects")),
        shares_dir: Some(dir.path().join("shares")),
        usage: Some(millhouse::usage::Usage::open(dir.path()).unwrap()),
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

/// Where ticket `id`'s files are in its project's sandbox.
fn files(id: &str) -> TicketFiles {
    TicketFiles::for_ticket(id)
}

/// Whether `argv` is a `cat` of a ticket's result file (not its step result file).
fn reads_result(argv: &Value) -> bool {
    argv[0] == "cat"
        && argv[1]
            .as_str()
            .is_some_and(|f| f.ends_with("/result.json"))
}

/// Where a test runner saves transcripts, under the test's folder.
const TRANSCRIPTS_HOME: &str = "transcripts-home";

fn setup(max_concurrent: usize) -> Env {
    setup_with(max_concurrent, PERSONAL)
}

fn queued<T: OshTransport>(env: &Env<T>, priority: Priority, context: Context) -> String {
    let t = env
        .store
        .create(
            NewTicket {
                title: "Fix login".into(),
                project: "app".into(),
                context,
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

/// Script one full run: prepare and agent jobs, both exit 0, then `result`.
fn script_run(fake: &FakeTransport, result: Result<Value, OshError>) {
    fake.script("sandbox_apply", vec![Ok(json!({"name": "x"}))]);
    fake.script(
        "sandbox_exec",
        vec![job("j-prepare"), job("j-agent"), result],
    );
    fake.script("job_status", vec![running(), exited(0)]);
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

fn calls_of(fake: &FakeTransport, tool: &str) -> Vec<Value> {
    fake.calls()
        .into_iter()
        .filter(|(t, _)| t == tool)
        .map(|(_, a)| a)
        .collect()
}

#[tokio::test]
async fn queued_ticket_runs_all_stages_in_order_and_ends_in_review_with_pr_url() {
    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Personal);
    script_run(&env.fake, result_file(DONE));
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

    let execs = calls_of(&env.fake, "sandbox_exec");
    assert_eq!(execs.len(), 3, "{execs:#?}");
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
    // The agent removes its result and question files, starts in the ticket's checkout and
    // reads its prompt from the inbox: `sh -c <claude step script> sh <result file>
    // <question file> <dir> <inbox> <first line> claude -p ...`.
    let f = files(&id);
    assert_eq!(execs[1]["argv"][0], "sh");
    assert_eq!(execs[1]["argv"][2], json!(CLAUDE_STEP_SCRIPT));
    assert_eq!(execs[1]["argv"][4], json!(f.result()));
    assert_eq!(execs[1]["argv"][5], json!(f.question()));
    assert_eq!(execs[1]["argv"][6], json!(f.worktree()));
    assert_eq!(execs[1]["argv"][7], json!(f.inbox()));
    let first: Value = serde_json::from_str(execs[1]["argv"][8].as_str().unwrap()).unwrap();
    assert!(
        first["message"]["content"]
            .as_str()
            .unwrap()
            .contains("Users cannot log in.")
    );
    assert_eq!(execs[1]["argv"][9], "claude");
    assert_eq!(execs[1]["argv"][10], "-p");
    assert_eq!(execs[1]["wait_secs"], 0);
    assert_eq!(execs[2]["argv"], json!(["cat", f.result()]));
    for e in &execs {
        assert_eq!(e["name"], json!(sandbox));
    }
    let polled: Vec<Value> = calls_of(&env.fake, "job_status")
        .into_iter()
        .map(|a| a["job"].clone())
        .collect();
    assert_eq!(
        polled,
        vec![json!("j-prepare"), json!("j-prepare"), json!("j-agent")]
    );
    assert!(env.state.all().is_empty(), "record removed at the end");
}

#[tokio::test]
async fn toolchains_are_sent_when_configured() {
    let env = setup_with(
        1,
        "[contexts.personal]\nrepo_url_template = \"https://example.com/{project}.git\"\ntoolchains = [\"rust\"]\nimage = \"img:1\"\n",
    );
    queued(&env, Priority::Normal, Context::Personal);
    script_run(&env.fake, result_file(DONE));
    run_once(&env).await;
    let spec = &calls_of(&env.fake, "sandbox_apply")[0]["spec"];
    assert_eq!(spec["toolchains"], json!(["rust"]));
    assert_eq!(spec["image"], "img:1");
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
    env.fake.script(
        "sandbox_exec",
        vec![
            job("j-a1"),
            job("j-a2"),
            result_file(DONE),
            job("j-b1"),
            job("j-b2"),
            result_file(DONE),
        ],
    );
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
async fn stuck_result_blocks_with_reason() {
    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Personal);
    script_run(
        &env.fake,
        result_file(r#"{"status":"stuck","reason":"tests need a database"}"#),
    );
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
async fn missing_or_garbage_result_file_blocks() {
    for (reply, word) in [
        (
            Ok(
                json!({"exit_code": 1, "stdout": "", "stderr": "cat: /sandbox/result.json: No such file"}),
            ),
            "missing",
        ),
        (result_file("this is not json"), "not valid JSON"),
        (result_file(r#"{"status":"maybe"}"#), "maybe"),
        (result_file(r#"["done"]"#), "status"),
    ] {
        let env = setup(1);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, reply);
        run_once(&env).await;
        let t = ticket(&env, &id);
        let r = blocked_reason(&t);
        assert!(r.contains("result.json"), "{r}");
        assert!(r.contains(word), "{word}: {r}");
        assert_eq!(t.pr_url, None);
    }
}

#[tokio::test]
async fn done_without_https_url_blocks() {
    for body in [
        r#"{"status":"done"}"#,
        r#"{"status":"done","pr_url":""}"#,
        r#"{"status":"done","pr_url":"http://github.com/o/app/pull/7"}"#,
        r#"{"status":"done","pr_url":42}"#,
    ] {
        let env = setup(1);
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, result_file(body));
        run_once(&env).await;
        let t = ticket(&env, &id);
        let r = blocked_reason(&t);
        assert!(r.contains("pr_url"), "{body}: {r}");
        assert_eq!(t.pr_url, None);
    }
}

#[tokio::test]
async fn missing_context_section_blocks() {
    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Work);
    script_run(&env.fake, result_file(DONE));
    run_once(&env).await;
    let r = blocked_reason(&ticket(&env, &id));
    assert_eq!(r, "no [contexts.work] in config");
    // Only the wake's reachability check; nothing about this ticket reached osh.
    let tools: Vec<String> = env.fake.calls().into_iter().map(|(t, _)| t).collect();
    assert_eq!(tools, ["sandbox_list"]);
}

#[tokio::test]
async fn osh_down_leaves_tickets_queued_with_no_history_entries() {
    let env = setup(2);
    let a = queued(&env, Priority::Normal, Context::Personal);
    let b = queued(&env, Priority::Urgent, Context::Personal);
    script_run(&env.fake, result_file(DONE));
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
    script_run(&env.fake, result_file(DONE));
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
    env.fake.script(
        "sandbox_exec",
        vec![job("j-a"), job("j-b1"), job("j-b2"), result_file(DONE)],
    );
    env.fake.script("job_status", vec![exited(0)]);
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
    script_run(&env.fake, result_file(DONE));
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
    script_run(&env.fake, result_file(DONE));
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
async fn timeouts_while_polling_and_reading_the_result_are_retried() {
    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Personal);
    script_run(&env.fake, result_file(DONE));
    env.fake.script(
        "job_status",
        vec![timed_out(), running(), timed_out(), exited(0)],
    );
    env.fake.script(
        "sandbox_exec",
        vec![
            job("j-prepare"),
            job("j-agent"),
            timed_out(),
            result_file(DONE),
        ],
    );
    run_once(&env).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert_eq!(calls_of(&env.fake, "sandbox_exec").len(), 4);
}

#[tokio::test(start_paused = true)]
async fn timeout_at_exec_start_blocks_as_lost_contact() {
    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Personal);
    env.fake.script("sandbox_apply", vec![Ok(json!({}))]);
    env.fake.script(
        "sandbox_exec",
        vec![job("j-prepare"), timed_out(), job("j-again")],
    );
    env.fake.script("job_status", vec![exited(0)]);
    run_once(&env).await;
    assert_eq!(blocked_reason(&ticket(&env, &id)), lost_contact("agent"));
    assert_eq!(calls_of(&env.fake, "sandbox_exec").len(), 2);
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
    script_run(&env.fake, result_file(DONE));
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
    let r = blocked_reason(&ticket(&env, &id));
    // The store trims the note, so a cut that ends on a space loses it.
    assert_eq!(r, msg.chars().take(2000).collect::<String>().trim_end());
    assert!(
        r.starts_with("Access to Guilospanck/millhouse needs a token"),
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
    assert_eq!(blocked_reason(&ticket(&env, &id)), msg);
    assert!(calls_of(&env.fake, "sandbox_exec").is_empty());
}

#[tokio::test]
async fn no_token_value_appears_in_any_call_or_history() {
    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Personal);
    script_run(&env.fake, result_file(DONE));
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
    script_run(&env.fake, result_file(DONE));
    run_once(&env).await;
    queued(&env, Priority::Normal, Context::Personal);
    script_failed_prepare(&env.fake, exited(1), "boom");
    run_once(&env).await;
    queued(&env, Priority::Normal, Context::Personal);
    script_run(&env.fake, result_file(r#"{"status":"stuck","reason":"r"}"#));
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
    script_run(&env.fake, result_file(DONE));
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
    script_run(&env.fake, result_file(DONE));
    // 18 Bad in all, but never 10 without a good reply between them.
    let mut polls = vec![bad(); 9];
    polls.push(running());
    polls.extend(vec![bad(); 9]);
    polls.push(exited(0));
    env.fake.script("job_status", polls);
    run_once(&env).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    // 20 polls for prepare, 1 for the agent (the last reply repeats).
    assert_eq!(calls_of(&env.fake, "job_status").len(), 21);
    assert_eq!(calls_of(&env.fake, "sandbox_exec").len(), 3);
}

#[tokio::test(start_paused = true)]
async fn refused_poll_blocks_at_once_with_osh_message() {
    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Personal);
    script_run(&env.fake, result_file(DONE));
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
async fn refused_result_read_blocks_at_once_with_osh_message() {
    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Personal);
    script_run(
        &env.fake,
        Err(OshError::Refused("sandbox millhouse-x is stopped".into())),
    );
    // A retry would get a good result; there must be none.
    env.fake.script(
        "sandbox_exec",
        vec![
            job("j-prepare"),
            job("j-agent"),
            Err(OshError::Refused("sandbox millhouse-x is stopped".into())),
            result_file(DONE),
        ],
    );
    run_once(&env).await;
    let t = ticket(&env, &id);
    let r = blocked_reason(&t);
    assert!(r.contains("result.json"), "{r}");
    assert!(r.contains("sandbox millhouse-x is stopped"), "{r}");
    assert_eq!(calls_of(&env.fake, "sandbox_exec").len(), 3);
    assert_eq!(t.pr_url, None);
}

#[tokio::test(start_paused = true)]
async fn unreachable_for_many_polls_never_blocks() {
    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Personal);
    script_run(&env.fake, result_file(DONE));
    let mut polls = vec![unreachable(); 50];
    polls.push(exited(0));
    env.fake.script("job_status", polls);
    // The result read also rides out an outage.
    env.fake.script(
        "sandbox_exec",
        vec![
            job("j-prepare"),
            job("j-agent"),
            unreachable(),
            unreachable(),
            unreachable(),
            unreachable(),
            unreachable(),
            unreachable(),
            unreachable(),
            unreachable(),
            unreachable(),
            unreachable(),
            unreachable(),
            unreachable(),
            result_file(DONE),
        ],
    );
    run_once(&env).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert_eq!(calls_of(&env.fake, "job_status").len(), 52);
    assert_eq!(calls_of(&env.fake, "sandbox_exec").len(), 15);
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

/// A queued ticket with `tags`, plus one attachment when `attach`.
fn queued_with<T: OshTransport>(env: &Env<T>, tags: &[&str], attach: bool) -> String {
    let t = env
        .store
        .create(
            NewTicket {
                title: "Fix login".into(),
                project: "app".into(),
                context: Context::Personal,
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
/// given.
fn working_with_record<T: OshTransport>(
    env: &Env<T>,
    stage: Option<&str>,
    job: Option<&str>,
) -> String {
    let id = queued(env, Priority::Normal, Context::Personal);
    env.store
        .set_status(&id, Status::Working, Some("runner: started"), "runner")
        .unwrap();
    if let Some(stage) = stage {
        env.state
            .put(RunRecord {
                ticket: id.clone(),
                sandbox: sandbox_of(&id),
                stage: stage.into(),
                job: job.map(String::from),
                plan: None,
                asked: None,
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

/// The prompt of the first agent started: its inbox's first line.
fn agent_prompt_sent(fake: &FakeTransport) -> String {
    let agent = calls_of(fake, "sandbox_exec")
        .into_iter()
        .find(|a| a["argv"][9] == "claude")
        .expect("agent started");
    let first: Value = serde_json::from_str(agent["argv"][8].as_str().unwrap()).unwrap();
    first["message"]["content"].as_str().unwrap().to_string()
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
    queued(&env, Priority::Normal, Context::Personal);
    script_run(&env.fake, result_file(DONE));
    run_once(&env).await;
    let spec = &calls_of(&env.fake, "sandbox_apply")[0]["spec"];
    let path = share_of(&env, "mh-p-app");
    assert_eq!(
        spec["share"],
        json!({"path": path.to_str().unwrap(), "rw": false})
    );
    assert!(path.is_dir());
    let prompt = agent_prompt_sent(&env.fake);
    assert!(!prompt.contains("/sandbox/attachments") && !prompt.contains(NOTE_SKIPPED));
}

#[tokio::test(start_paused = true)]
async fn attachments_are_copied_under_the_ticket_id() {
    let env = setup(1);
    let id = queued_with(&env, &["bug"], true);
    script_run(&env.fake, result_file(DONE));
    run_once(&env).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    let copy = share_of(&env, "mh-p-app").join(&id).join("log.txt");
    assert_eq!(std::fs::read(copy).unwrap(), b"stack trace");
    let prompt = agent_prompt_sent(&env.fake);
    assert!(
        prompt.contains(&format!("/sandbox/attachments/{id}")),
        "{prompt}"
    );
    assert!(!prompt.contains(NOTE_SKIPPED));
}

#[tokio::test(start_paused = true)]
async fn share_folders_get_default_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let env = setup(1);
    let id = queued_with(&env, &["bug"], true);
    script_run(&env.fake, result_file(DONE));
    run_once(&env).await;
    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    // What a plain `create_dir` gives under this umask, as the store's folders get.
    let plain = env.dir.path().join("plain");
    std::fs::create_dir(&plain).unwrap();
    let share = share_of(&env, "mh-p-app");
    for dir in [share.parent().unwrap(), &share, &share.join(&id)] {
        assert_eq!(mode(dir), mode(&plain), "{dir:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn staging_replaces_the_ticket_folder_and_skips_symlinks() {
    let env = setup(1);
    let id = queued_with(&env, &["bug"], true);
    // A leftover from an earlier run, and a symlink in the ticket's attachments folder.
    let folder = share_of(&env, "mh-p-app").join(&id);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("gone.txt"), b"old").unwrap();
    let secret = env.dir.path().join("secret.txt");
    std::fs::write(&secret, b"secret").unwrap();
    let att = env.store.dir().join(format!("{id}.attachments"));
    std::os::unix::fs::symlink(&secret, att.join("link.txt")).unwrap();
    script_run(&env.fake, result_file(DONE));
    run_once(&env).await;
    assert!(folder.join("log.txt").is_file());
    assert!(!folder.join("gone.txt").exists());
    assert!(std::fs::symlink_metadata(folder.join("link.txt")).is_err());
}

#[tokio::test(start_paused = true)]
async fn work_and_personal_shares_differ() {
    let env = setup_with(1, &format!("{PERSONAL}{WORK}"));
    let id = env
        .store
        .create(
            NewTicket {
                title: "Fix login".into(),
                project: "app".into(),
                context: Context::Work,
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
    script_run(&env.fake, result_file(DONE));
    run_once(&env).await;
    let spec = &calls_of(&env.fake, "sandbox_apply")[0]["spec"];
    let path = share_of(&env, "mh-w-app");
    assert_eq!(spec["share"]["path"], json!(path.to_str().unwrap()));
    assert!(path.join(&id).join("log.txt").is_file());
    assert!(!share_of(&env, "mh-p-app").join(&id).exists());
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
async fn a_context_change_removes_the_copy_from_the_old_contexts_share() {
    let env = setup_with(1, &format!("{PERSONAL}{WORK}"));
    let id = queued_with(&env, &["bug"], true);
    script_run(&env.fake, result_file(DONE));
    run_once(&env).await;
    let personal = share_of(&env, "mh-p-app").join(&id);
    assert!(personal.join("log.txt").is_file());
    // Another ticket's folder in that share stays.
    let other = share_of(&env, "mh-p-app").join("T-9999");
    std::fs::create_dir_all(&other).unwrap();

    env.store
        .update(
            &id,
            millhouse::store::TicketPatch {
                context: Some(Context::Work),
                ..Default::default()
            },
            "owner",
        )
        .unwrap();
    env.store
        .set_status(&id, Status::Backlog, None, "owner")
        .unwrap();
    env.store.queue(&id, "owner").unwrap();
    script_run(&env.fake, result_file(DONE));
    run_once(&env).await;
    assert!(
        share_of(&env, "mh-w-app")
            .join(&id)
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
    script_run(&env.fake, result_file(DONE));
    run_once(&env).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    let spec = &calls_of(&env.fake, "sandbox_apply")[0]["spec"];
    assert!(spec.get("share").is_some(), "{spec}");
    assert!(!share_of(&env, "mh-p-app").join(&id).exists());
    let prompt = agent_prompt_sent(&env.fake);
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
    script_run(&env.fake, result_file(DONE));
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
    script_run(&env.fake, result_file(DONE));
    tokio::join!(env.runner.tick(), env.runner.tick());
    env.runner.wait_idle().await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert_eq!(calls_of(&env.fake, "sandbox_apply").len(), 1);
    assert_eq!(calls_of(&env.fake, "sandbox_exec").len(), 3);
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
    env.fake
        .script("sandbox_exec", vec![job("j-agent"), result_file(DONE)]);
    env.runner.resume().await;
    env.runner.wait_idle().await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert_eq!(t.pr_url.as_deref(), Some("https://github.com/o/app/pull/7"));
    // The sandbox is not created again and prepare does not run again.
    assert!(calls_of(&env.fake, "sandbox_apply").is_empty());
    let execs = calls_of(&env.fake, "sandbox_exec");
    assert_eq!(execs.len(), 2, "{execs:#?}");
    assert_eq!(execs[0]["argv"][7], "claude");
    assert_eq!(execs[0]["name"], json!(sandbox_of(&id)));
    let polled: Vec<Value> = calls_of(&env.fake, "job_status")
        .into_iter()
        .map(|a| a["job"].clone())
        .collect();
    assert_eq!(
        polled,
        vec![json!("j-prepare"), json!("j-prepare"), json!("j-agent")]
    );
    assert!(env.state.all().is_empty());

    // A job that ended while the runner was down: carry on from the next stage.
    let env = setup(1);
    let id = working_with_record(&env, Some("agent"), Some("j-agent"));
    env.fake.script("job_status", vec![exited(0)]);
    env.fake.script("sandbox_exec", vec![result_file(DONE)]);
    env.runner.resume().await;
    env.runner.wait_idle().await;
    assert_eq!(ticket(&env, &id).status, Status::InReview);
    let execs = calls_of(&env.fake, "sandbox_exec");
    assert_eq!(execs.len(), 1);
    assert_eq!(execs[0]["argv"], json!(["cat", "/sandbox/result.json"]));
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
    env.fake.script(
        "sandbox_exec",
        vec![job("j-prepare-2"), job("j-agent"), result_file(DONE)],
    );
    env.fake.script("job_status", vec![exited(0)]);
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

/// A reused sandbox holding an earlier run's `/sandbox/result.json`: the `cat` reads that
/// stale file unless a stage removed it first. Records whether the removal came before
/// the agent started.
struct StaleResultFile {
    fake: Arc<FakeTransport>,
    removed: std::sync::atomic::AtomicBool,
    removed_before_agent: Arc<std::sync::atomic::AtomicBool>,
}

impl OshTransport for StaleResultFile {
    async fn call(&self, tool: &str, args: Value) -> Result<Value, OshError> {
        if tool == "sandbox_exec" {
            let argv: Vec<String> = args["argv"]
                .as_array()
                .unwrap()
                .iter()
                .map(|a| a.as_str().unwrap().to_string())
                .collect();
            if removes_ticket_result(&argv) {
                self.removed.store(true, Ordering::SeqCst);
            }
            if argv.iter().any(|a| a == "claude") {
                self.removed_before_agent
                    .store(self.removed.load(Ordering::SeqCst), Ordering::SeqCst);
            }
            if argv.len() == 2 && argv[0] == "cat" && argv[1].ends_with("/result.json") {
                self.fake.call(tool, args).await?;
                return Ok(if self.removed.load(Ordering::SeqCst) {
                    json!({"exit_code": 1, "stdout": "", "stderr": "cat: /sandbox/result.json: No such file or directory"})
                } else {
                    json!({"exit_code": 0, "stdout": DONE, "stderr": ""})
                });
            }
        }
        self.fake.call(tool, args).await
    }
}

#[tokio::test(start_paused = true)]
async fn stale_result_file_in_a_reused_sandbox_never_counts() {
    let before_agent = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = before_agent.clone();
    let env = setup_transport(1, PERSONAL, move |fake, _| StaleResultFile {
        fake,
        removed: Default::default(),
        removed_before_agent: flag,
    });
    let id = queued(&env, Priority::Normal, Context::Personal);
    // The sandbox is reused, and the agent exits 0 without writing a result.
    env.fake.script(
        "sandbox_apply",
        vec![Ok(json!({"action": "unchanged", "name": sandbox_of(&id)}))],
    );
    env.fake.script(
        "sandbox_exec",
        vec![job("j-prepare"), job("j-agent"), result_file("unused")],
    );
    env.fake.script("job_status", vec![exited(0)]);
    run_once(&env).await;
    let t = ticket(&env, &id);
    let r = blocked_reason(&t);
    assert!(r.contains("missing"), "{r}");
    assert_eq!(t.pr_url, None);
    assert!(
        before_agent.load(Ordering::SeqCst),
        "the removal must run before the agent stage"
    );
    let execs = calls_of(&env.fake, "sandbox_exec");
    assert_eq!(execs.len(), 3, "{execs:#?}");
    let prepare: Vec<String> = serde_json::from_value(execs[0]["argv"].clone()).unwrap();
    assert!(removes_ticket_result(&prepare), "{prepare:?}");
    assert_eq!(prepare[7], files(&id).dir);
}

/// Whether `argv` is a new run's `prepare` given a ticket folder (`$4`), whose result file
/// it removes.
fn removes_ticket_result(argv: &[String]) -> bool {
    argv.len() == 9
        && argv[7].starts_with("/sandbox/tickets/")
        && argv[8] == "new"
        && argv[2].lines().any(|l| {
            l == r#"rm -f -- "$files/result.json" "$files/step-result.json" "$files/question.json""#
        })
}

const WORK: &str = "[contexts.work]\nrepo_url_template = \"https://work.example.com/{project}.git\"\nproviders = [\"claude-work\"]\n";

/// A ticket moved to another context gets another sandbox: osh leaves an existing one as
/// it is, credentials included, so a reused name would carry the old context's grants.
#[tokio::test(start_paused = true)]
async fn context_is_part_of_the_sandbox_name() {
    let env = setup_with(1, &format!("{PERSONAL}{WORK}"));
    let id = queued(&env, Priority::Normal, Context::Personal);
    script_failed_prepare(&env.fake, exited(1), "boom");
    run_once(&env).await;
    assert_eq!(ticket(&env, &id).status, Status::Blocked);

    env.store
        .update(
            &id,
            millhouse::store::TicketPatch {
                context: Some(Context::Work),
                ..Default::default()
            },
            "owner",
        )
        .unwrap();
    env.store.queue(&id, "owner").unwrap();
    script_run(&env.fake, result_file(DONE));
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
    for (execs, stage, n) in [
        (vec![unreachable(), job("j-again")], "prepare", 1),
        (
            vec![job("j-prepare"), unreachable(), job("j-again")],
            "agent",
            2,
        ),
    ] {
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
    let id = working_with_record(&env, Some("agent"), None);
    env.fake.script("sandbox_exec", vec![job("j-agent")]);
    env.fake.script("job_status", vec![exited(0)]);
    env.runner.resume().await;
    env.runner.wait_idle().await;
    assert_eq!(blocked_reason(&ticket(&env, &id)), lost_contact("agent"));
    assert!(env.fake.calls().is_empty(), "{:?}", env.fake.calls());
    assert!(env.state.all().is_empty());
    // And no later wake starts it.
    run_once(&env).await;
    assert!(calls_of(&env.fake, "sandbox_exec").is_empty());
}

#[tokio::test(start_paused = true)]
async fn finish_does_not_overwrite_a_status_the_owner_changed() {
    for (result, to, word) in [
        (DONE, Status::Backlog, "https://github.com/o/app/pull/7"),
        (
            r#"{"status":"stuck","reason":"needs a database"}"#,
            Status::Done,
            "needs a database",
        ),
    ] {
        let env = hooked(move |s, tool, args| {
            if tool == "sandbox_exec" && reads_result(&args["argv"]) {
                owner_moves_working(s, to);
            }
        });
        let id = queued(&env, Priority::Normal, Context::Personal);
        script_run(&env.fake, result_file(result));
        // The agent's output, so its transcript is saved (that ends after the run).
        script_output(&env.fake, "");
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
    let a = working_with_record(&env, Some("agent"), Some("j-agent"));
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
    env.fake.script(
        "sandbox_exec",
        vec![
            result_file(DONE),
            job("j-b1"),
            job("j-b2"),
            result_file(DONE),
        ],
    );
    env.fake.script("sandbox_apply", vec![Ok(json!({}))]);
    env.runner.wait_idle().await;
    assert_eq!(ticket(&env, &a).status, Status::InReview);
    run_once(&env).await;
    assert_eq!(ticket(&env, &b).status, Status::InReview);
    assert_eq!(calls_of(&env.fake, "sandbox_apply").len(), 1);
}

#[tokio::test(start_paused = true)]
async fn resume_past_a_lowered_limit_follows_every_job_but_waits_to_start_stages() {
    // Two runs were left going by a runner with a higher limit; this one allows one.
    let env = setup(1);
    let a = working_with_record(&env, Some("prepare"), Some("j-pa"));
    let b = working_with_record(&env, Some("prepare"), Some("j-pb"));
    env.fake.script(
        "job_status",
        vec![exited(0), exited(0), running(), exited(0), exited(0)],
    );
    env.fake.script(
        "sandbox_exec",
        vec![
            job("j-a-agent"),
            result_file(DONE),
            job("j-b-agent"),
            result_file(DONE),
        ],
    );
    env.runner.resume().await;
    env.runner.wait_idle().await;
    assert_eq!(ticket(&env, &a).status, Status::InReview);
    assert_eq!(ticket(&env, &b).status, Status::InReview);
    // Both prepare jobs were followed at once, but b's agent started only after a's run.
    let polled: Vec<Value> = calls_of(&env.fake, "job_status")
        .into_iter()
        .map(|a| a["job"].clone())
        .collect();
    assert!(polled[..2].contains(&json!("j-pa")), "{polled:?}");
    assert!(polled[..2].contains(&json!("j-pb")), "{polled:?}");
    let names: Vec<Value> = calls_of(&env.fake, "sandbox_exec")
        .into_iter()
        .map(|e| e["name"].clone())
        .collect();
    let (sa, sb) = (json!(sandbox_of(&a)), json!(sandbox_of(&b)));
    assert_eq!(names, [sa.clone(), sa, sb.clone(), sb]);
}

#[tokio::test(start_paused = true)]
async fn resumed_run_waiting_for_a_slot_stops_when_the_owner_moves_it() {
    let env = setup(1);
    let a = working_with_record(&env, Some("prepare"), Some("j-pa"));
    let b = working_with_record(&env, Some("prepare"), Some("j-pb"));
    // a's agent stays running, so b keeps waiting for the slot.
    env.fake
        .script("job_status", vec![exited(0), exited(0), running()]);
    env.fake.script("sandbox_exec", vec![job("j-a-agent")]);
    env.runner.resume().await;
    // a's agent has been polled, so both prepare jobs are done and b is waiting.
    eventually(|| {
        calls_of(&env.fake, "job_status")
            .iter()
            .any(|c| c["job"] == "j-a-agent")
    })
    .await;
    env.store
        .set_status(&b, Status::Backlog, None, "owner")
        .unwrap();
    env.fake.script("job_status", vec![exited(0)]);
    env.fake.script("sandbox_exec", vec![result_file(DONE)]);
    env.runner.wait_idle().await;
    let tb = ticket(&env, &b);
    assert_eq!(tb.status, Status::Backlog);
    assert_eq!(
        tb.history.last().unwrap().text,
        format!("comment: {CANCELLED_NOTE}")
    );
    assert_eq!(ticket(&env, &a).status, Status::InReview);
    assert!(env.state.all().is_empty());
}

/// A `working` ticket of `context` with a record for `stage` and job `j-agent`.
fn working_record_for<T: OshTransport>(env: &Env<T>, context: Context, stage: &str) -> String {
    let id = queued(env, Priority::Normal, context);
    env.store
        .set_status(&id, Status::Working, Some("runner: started"), "runner")
        .unwrap();
    env.state
        .put(RunRecord {
            ticket: id.clone(),
            sandbox: sandbox_of(&id),
            stage: stage.into(),
            job: Some("j-agent".into()),
            plan: None,
            asked: None,
        })
        .unwrap();
    id
}

fn script_cancel(fake: &FakeTransport) {
    fake.script(
        "job_cancel",
        vec![Ok(json!({"job": "j-agent", "state": "cancelled"}))],
    );
    fake.script("job_status", vec![running()]);
}

/// The recorded job was cancelled before anything else touched it; the sandbox is kept.
fn assert_only_cancelled(fake: &FakeTransport) {
    let tools: Vec<String> = fake.calls().into_iter().map(|(t, _)| t).collect();
    assert_eq!(tools, ["job_cancel"], "{tools:?}");
    assert_eq!(
        calls_of(fake, "job_cancel"),
        vec![json!({"job": "j-agent"})]
    );
}

#[tokio::test(start_paused = true)]
async fn resume_with_unknown_stage_cancels_the_recorded_job() {
    let env = setup(1);
    let id = working_record_for(&env, Context::Personal, "lint-from-an-old-playbook");
    script_cancel(&env.fake);
    env.runner.resume().await;
    env.runner.wait_idle().await;
    let r = blocked_reason(&ticket(&env, &id));
    assert!(r.starts_with(LOST_RUN), "{r}");
    assert!(r.contains("lint-from-an-old-playbook"), "{r}");
    assert_only_cancelled(&env.fake);
    assert!(env.state.all().is_empty());
}

#[tokio::test(start_paused = true)]
async fn resume_with_missing_context_section_cancels_the_recorded_job() {
    let env = setup(1);
    let id = working_record_for(&env, Context::Work, "agent");
    script_cancel(&env.fake);
    env.runner.resume().await;
    env.runner.wait_idle().await;
    assert_eq!(
        blocked_reason(&ticket(&env, &id)),
        "no [contexts.work] in config"
    );
    assert_only_cancelled(&env.fake);
    assert!(env.state.all().is_empty());
}

#[tokio::test(start_paused = true)]
async fn resume_store_read_failure_is_retried_then_cancels() {
    use std::os::unix::fs::PermissionsExt;
    let env = setup(1);
    let id = working_record_for(&env, Context::Personal, "agent");
    script_cancel(&env.fake);
    let file = env.dir.path().join(format!("tickets/{id}.md"));
    let mode = |m| std::fs::set_permissions(&file, std::fs::Permissions::from_mode(m)).unwrap();
    // `resume` has checked the ticket and spawned its run, which has not polled yet:
    // from here every read of the ticket file fails with an IO error.
    env.runner.resume().await;
    mode(0o000);
    let start = tokio::time::Instant::now();
    env.runner.wait_idle().await;
    let waited = start.elapsed();
    mode(0o600);
    // Three tries, a poll interval apart, before giving up.
    assert!(waited >= POLL * 2, "{waited:?}");
    assert_only_cancelled(&env.fake);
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
        let store = Store::open(dir.path().join("tickets"), 1024).unwrap();
        let (changes, _) = broadcast::channel(8);
        let status = RunnerStatus::default();
        let app = board(store.clone(), &changes, &status);
        let err = start(store, &cfg, dir.path(), changes, status.clone(), None, None)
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
        let store = Store::open(dir.path().join("tickets"), 1024).unwrap();
        let (changes, _) = broadcast::channel(8);
        let err = start(
            store,
            &cfg,
            dir.path(),
            changes,
            RunnerStatus::default(),
            None,
            None,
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
        let store = Store::open(dir.path().join("tickets"), 1024).unwrap();
        let (changes, _) = broadcast::channel(8);
        let status = RunnerStatus::default();
        let h = start(store, &cfg, &home, changes, status.clone(), None, None)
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
    use millhouse::playbook::{CLAUDE_STEP_SCRIPT, STEP_SCRIPT};
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::sync::atomic::AtomicBool;

    /// A command the runner sent, as the simulated osh sees it.
    #[derive(Debug, Clone, PartialEq)]
    enum Cmd {
        Prepare,
        /// A `run` step: its shell text.
        Run(String),
        /// The agent (`result.json`): its prompt.
        Agent(String),
        /// An instruction or skill step (`step-result.json`): its prompt.
        Claude(String),
        /// `cat <file>`.
        Cat(String),
        /// The inbox's line count, read when a Claude step is followed after a restart.
        Count,
        /// An owner's message appended to the inbox: its line.
        Append(String),
    }

    fn strs(v: &Value) -> Vec<String> {
        v.as_array()
            .unwrap()
            .iter()
            .map(|a| a.as_str().unwrap().to_string())
            .collect()
    }

    fn cmd(argv: &[String]) -> Cmd {
        if argv[0] == "cat" {
            return Cmd::Cat(argv[1].clone());
        }
        if argv[2] == millhouse::inbox::COUNT_SCRIPT {
            return Cmd::Count;
        }
        if argv[2] == millhouse::inbox::APPEND_SCRIPT {
            return Cmd::Append(argv[5].clone());
        }
        if argv[2] == CLAUDE_STEP_SCRIPT {
            assert_eq!(argv[9], "claude", "{argv:?}");
            let first: Value = serde_json::from_str(&argv[8]).unwrap();
            let prompt = first["message"]["content"].as_str().unwrap().to_string();
            return if argv[4].ends_with("/result.json") {
                Cmd::Agent(prompt)
            } else {
                Cmd::Claude(prompt)
            };
        }
        if argv[2] != STEP_SCRIPT {
            assert!(argv[2].contains("git clone"), "{argv:?}");
            return Cmd::Prepare;
        }
        match argv[7].as_str() {
            "sh" => Cmd::Run(argv[9].clone()),
            "claude" if argv[4].ends_with("/result.json") => Cmd::Agent(argv[9].clone()),
            "claude" => Cmd::Claude(argv[9].clone()),
            _ => panic!("unknown command {argv:?}"),
        }
    }

    type ExecFn = Box<dyn Fn(&Cmd) -> (i64, String) + Send + Sync>;
    /// Runs before each call; true: the call never answers (a runner that went away).
    type BeforeFn = Box<dyn Fn(&Sim, &str, &Value) -> bool + Send + Sync>;
    type Jobs = Arc<Mutex<HashMap<String, (i64, String)>>>;
    /// The entry of `Jobs` that holds the sandbox's question file (exit code 0: present).
    const QUESTION_KEY: &str = "question";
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
            // Recorded only.
            let _ = self.fake.call(tool, args.clone()).await;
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
            // The question file: the "question" entry of `jobs`, once a job wrote one.
            if tool == "sandbox_exec"
                && args["argv"][0] == "cat"
                && args["argv"][1]
                    .as_str()
                    .is_some_and(|f| f.ends_with("/question.json"))
            {
                let q = self.jobs.lock().unwrap().get(QUESTION_KEY).cloned();
                return Ok(match q {
                    Some((0, text)) => json!({"exit_code": 0, "stdout": text, "stderr": ""}),
                    _ => json!({"exit_code": 1, "stdout": "", "stderr": "cat: no such file"}),
                });
            }
            match tool {
                // The prompt alone in the inbox.
                "sandbox_exec" if cmd(&strs(&args["argv"])) == Cmd::Count => {
                    Ok(json!({"exit_code": 0, "stdout": "1\n", "stderr": ""}))
                }
                "sandbox_exec" => {
                    let (code, mut out) = (self.exec)(&cmd(&strs(&args["argv"])));
                    // A step's job removes the question file first; output starting
                    // `question:<json>` writes `<json>` to it and is the rest after that line.
                    let step = [STEP_SCRIPT, CLAUDE_STEP_SCRIPT].map(|s| json!(s));
                    if args["wait_secs"] == 0 && step.contains(&args["argv"][2]) {
                        let mut jobs = self.jobs.lock().unwrap();
                        let written = out
                            .strip_prefix("question:")
                            .map(|r| r.split_once('\n').unwrap_or((r, "")))
                            .map(|(q, rest)| (q.to_string(), rest.to_string()));
                        if let Some((q, rest)) = written {
                            jobs.insert(QUESTION_KEY.into(), (0, q));
                            out = rest;
                        } else if let Some(q) = jobs.get_mut(QUESTION_KEY) {
                            *q = (1, String::new());
                        }
                    }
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
                    // Like osh: at most 64 KB a reply, from the offset asked for.
                    osh_output_reply(
                        jobs[j].1.as_bytes(),
                        at("stdout_offset"),
                        at("stderr_offset"),
                    )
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

    fn done(n: u32) -> String {
        format!(r#"{{"status":"done","pr_url":"https://github.com/o/app/pull/{n}"}}"#)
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

    /// Every command passes; the result file reads `done(7)`, then `done(8)`, ...
    fn passing(results: Count) -> impl Fn(&Cmd) -> (i64, String) + Send + Sync + 'static {
        move |c| match c {
            Cmd::Cat(f) if f.ends_with("/result.json") => (0, done(6 + results.n() as u32)),
            Cmd::Cat(_) => (0, r#"{"status":"pass"}"#.into()),
            _ => (0, String::new()),
        }
    }

    fn cmds<T: OshTransport>(env: &Env<T>) -> Vec<Cmd> {
        calls_of(&env.fake, "sandbox_exec")
            .iter()
            .map(|a| cmd(&strs(&a["argv"])))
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

    /// `cargo test` fails with `out` on its first `fails` runs, then passes.
    fn flaky_tests(
        fails: usize,
        out: &'static str,
        results: Count,
    ) -> impl Fn(&Cmd) -> (i64, String) + Send + Sync + 'static {
        let runs = Count::default();
        let pass = passing(results);
        move |c| match c {
            Cmd::Run(t) if t == "cargo test" && runs.n() <= fails => (1, out.into()),
            c => pass(c),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn no_playbooks_runs_exactly_as_step_2() {
        // The folder does not exist.
        let env = sim(&[], passing(Count::default()));
        let id = queued(&env, Priority::Normal, Context::Personal);
        run_once(&env).await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        let c = cmds(&env);
        assert_eq!(c.len(), 3, "{c:?}");
        assert_eq!(c[0], Cmd::Prepare);
        assert!(matches!(&c[1], Cmd::Agent(_)));
        assert_eq!(c[2], Cmd::Cat(files(&id).result()));
        assert_eq!(
            calls_of(&env.fake, "sandbox_exec")[1]["argv"][2],
            json!(CLAUDE_STEP_SCRIPT)
        );

        // No retries: a stuck agent blocks with today's reason and no roadblock note.
        let env = sim(&[], |c| match c {
            Cmd::Cat(_) => (0, r#"{"status":"stuck","reason":"needs a db"}"#.into()),
            _ => (0, String::new()),
        });
        let id = queued(&env, Priority::Normal, Context::Personal);
        run_once(&env).await;
        let t = ticket(&env, &id);
        assert_eq!(blocked_reason(&t), "agent stuck: needs a db");
        assert!(notes(&t, ROADBLOCK).is_empty(), "{:#?}", t.history);
        assert_eq!(agents(&cmds(&env)).len(), 1);
        assert!(env.state.all().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn after_steps_run_after_the_result_check_in_order() {
        let env = sim(&[("base.toml", CARGO_TEST)], passing(Count::default()));
        let id = queued(&env, Priority::Normal, Context::Personal);
        run_once(&env).await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        assert_eq!(t.pr_url.as_deref(), Some("https://github.com/o/app/pull/7"));
        let c = cmds(&env);
        assert_eq!(c.len(), 4, "{c:?}");
        assert_eq!(c[0], Cmd::Prepare);
        assert!(matches!(&c[1], Cmd::Agent(_)));
        assert_eq!(c[2], Cmd::Cat(files(&id).result()));
        assert_eq!(c[3], Cmd::Run("cargo test".into()));
        assert!(env.state.all().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn failing_after_step_retries_with_a_fresh_agent_then_succeeds() {
        let env = sim(
            &[("base.toml", CARGO_TEST)],
            flaky_tests(1, "test login::works FAILED\n", Count::default()),
        );
        let id = queued(&env, Priority::Normal, Context::Personal);
        run_once(&env).await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        assert_eq!(t.pr_url.as_deref(), Some("https://github.com/o/app/pull/8"));
        let c = cmds(&env);
        let runs: Vec<&Cmd> = c.iter().filter(|c| matches!(c, Cmd::Run(_))).collect();
        assert_eq!(runs.len(), 2, "{c:?}");
        let a = agents(&c);
        assert_eq!(a.len(), 2, "{c:?}");
        assert!(a[1].starts_with(&a[0]));
        assert!(a[1].contains("cargo test"), "{}", a[1]);
        assert!(a[1].contains("test login::works FAILED"), "{}", a[1]);
        // Prepare runs once; the retry starts at the agent.
        assert_eq!(c.iter().filter(|c| **c == Cmd::Prepare).count(), 1);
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
    async fn stuck_agent_retries_and_blocks_after_attempts() {
        let env = sim(
            &[("base.toml", "[roadblock]\nattempts = 1\n")],
            |c| match c {
                Cmd::Cat(_) => (0, r#"{"status":"stuck","reason":"needs a db"}"#.into()),
                _ => (0, String::new()),
            },
        );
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

    const REVIEW: &str = "[[after]]\nname = \"review\"\ninstruction = \"Review the diff.\"\n";

    #[tokio::test(start_paused = true)]
    async fn instruction_verdict_fail_is_a_roadblock() {
        let verdicts = Count::default();
        let pass = passing(Count::default());
        let env = sim(&[("base.toml", REVIEW)], move |c| match c {
            Cmd::Cat(f) if f.ends_with("/step-result.json") && verdicts.n() == 1 => (
                0,
                r#"{"status":"fail","reason":"the diff is too big"}"#.into(),
            ),
            c => pass(c),
        });
        let id = queued(&env, Priority::Normal, Context::Personal);
        run_once(&env).await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        let c = cmds(&env);
        let a = agents(&c);
        assert_eq!(a.len(), 2, "{c:?}");
        assert!(a[1].contains("the diff is too big") && a[1].contains("`review`"));
        // Each instruction run is followed by its verdict read.
        let claude: Vec<usize> = (0..c.len())
            .filter(|&i| matches!(c[i], Cmd::Claude(_)))
            .collect();
        assert_eq!(claude.len(), 2, "{c:?}");
        for i in claude {
            assert_eq!(c[i + 1], Cmd::Cat(files(&id).step_result()));
        }
        let n = notes(&t, "runner: try 1 hit a roadblock");
        assert!(n[0].contains("review") && n[0].contains("the diff is too big"));
    }

    #[tokio::test(start_paused = true)]
    async fn instruction_without_verdict_file_is_a_roadblock() {
        let pass = passing(Count::default());
        let env = sim(
            &[("base.toml", &format!("{REVIEW}[roadblock]\nattempts = 1\n"))],
            move |c| match c {
                Cmd::Cat(f) if f.ends_with("/step-result.json") => (1, "cat: no such file".into()),
                c => pass(c),
            },
        );
        let id = queued(&env, Priority::Normal, Context::Personal);
        run_once(&env).await;
        let t = ticket(&env, &id);
        let r = blocked_reason(&t);
        assert!(r.starts_with("gave up after 2 tries: "), "{r}");
        assert!(
            r.contains("/step-result.json") && r.contains("missing"),
            "{r}"
        );
        assert_eq!(agents(&cmds(&env)).len(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn failing_before_step_blocks_without_retry() {
        let pass = passing(Count::default());
        let env = sim(
            &[("base.toml", "[[before]]\nrun = \"make deps\"\n")],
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
    async fn verdict_read_error_in_a_before_step_blocks_without_retry() {
        let pass = passing(Count::default());
        let env = sim(
            &[(
                "base.toml",
                "[[before]]\ninstruction = \"Check the setup.\"\n[roadblock]\nattempts = 2\n",
            )],
            move |c| match c {
                Cmd::Cat(f) if f.ends_with("/step-result.json") => {
                    (999, "osh refuses the read".into())
                }
                c => pass(c),
            },
        );
        let id = queued(&env, Priority::Normal, Context::Personal);
        run_once(&env).await;
        let t = ticket(&env, &id);
        let r = blocked_reason(&t);
        assert!(r.contains("osh refuses the read"), "{r}");
        assert!(!r.starts_with("gave up"), "{r}");
        assert!(agents(&cmds(&env)).is_empty());
        assert!(notes(&t, ROADBLOCK).is_empty(), "{:#?}", t.history);
    }

    #[tokio::test(start_paused = true)]
    async fn resumed_run_that_gives_up_still_saves_screenshots() {
        let jobs = Jobs::default();
        {
            let mut j = jobs.lock().unwrap();
            // The in-flight agent job ended badly while the runner was down; screenshots exist.
            j.insert("j-agent".into(), (1, "agent crashed".into()));
            j.insert("shots".into(), (0, String::new()));
        }
        let env = sim_full(
            &[],
            RunnerStatus::default(),
            jobs,
            passing(Count::default()),
            |_, _, _| false,
        );
        let id = working_with_record(&env, Some("agent"), Some("j-agent"));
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
        let tests = flaky_tests(1, "boom", Count::default());
        let env = sim(
            &[(
                "base.toml",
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
        // At each poll of a job: the step shown then, its job and whether it is Claude's.
        type Seen = Arc<Mutex<Vec<(String, bool, Option<String>, String)>>>;
        let seen: Seen = Default::default();
        let (st, sn) = (status.clone(), seen.clone());
        let env = sim_full(
            &[("base.toml", CARGO_TEST)],
            status.clone(),
            Jobs::default(),
            passing(Count::default()),
            move |_, tool, args| {
                if tool == "job_status" {
                    for (_, p) in st.steps() {
                        let polled = args["job"].as_str().unwrap().to_string();
                        sn.lock().unwrap().push((p.step, p.claude, p.job, polled));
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
        for (step, _, job, polled) in &seen {
            assert_eq!(job.as_deref(), Some(polled.as_str()), "{step}");
        }
        let kinds: Vec<(String, bool)> = seen.iter().map(|s| (s.0.clone(), s.1)).collect();
        assert!(kinds.contains(&("cargo test".into(), false)), "{kinds:?}");
        assert!(kinds.iter().any(|(_, claude)| *claude), "{kinds:?}");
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
        let pass = passing(Count::default());
        let jobs = Jobs::default();
        let env = sim_full(
            &[("base.toml", CARGO_TEST)],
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
                            let sub = live(job.clone(), p.claude);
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
        let pass = passing(Count::default());
        let env = sim(
            &[(
                "base.toml",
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
        let env = sim(
            &[("bad.toml", "[[atfer]]\nrun = \"x\"\n")],
            passing(Count::default()),
        );
        let id = queued(&env, Priority::Normal, Context::Personal);
        run_once(&env).await;
        let t = ticket(&env, &id);
        let r = blocked_reason(&t);
        assert!(r.starts_with("playbook bad.toml: "), "{r}");
        assert!(calls_of(&env.fake, "sandbox_apply").is_empty());
        assert!(!t.history.iter().any(|h| h.text.contains("→ working")));
        assert!(env.state.all().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn editing_playbooks_mid_run_does_not_change_the_run() {
        let dir: Arc<Mutex<Option<std::path::PathBuf>>> = Arc::default();
        let d = dir.clone();
        let pass = passing(Count::default());
        let env = sim(&[("base.toml", CARGO_TEST)], move |c| {
            if matches!(c, Cmd::Agent(_)) {
                let p = d.lock().unwrap().clone().unwrap();
                std::fs::write(p.join("base.toml"), "[[after]]\nrun = \"make lint\"\n").unwrap();
                std::fs::write(p.join("more.toml"), "[[before]]\nrun = \"echo hi\"\n").unwrap();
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
    fn restarted(env: &Env<Sim>, jobs: Jobs, results: Count, tests: Count) -> Env<Sim> {
        let pass = passing(results);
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
        fake.answer_no_question(true);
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

    #[tokio::test]
    async fn restart_after_roadblock_resumes_the_appended_retry() {
        let jobs = Jobs::default();
        let results = Count::default();
        let agent_starts = Count::default();
        let frozen = Arc::new(AtomicBool::new(false));
        let (f1, f2, a) = (frozen.clone(), frozen.clone(), agent_starts.clone());
        let tests = flaky_tests(1, "boom", results.clone());
        let env = sim_full(
            &[("base.toml", CARGO_TEST)],
            RunnerStatus::default(),
            jobs.clone(),
            move |c| {
                if matches!(c, Cmd::Agent(_)) && a.n() == 2 {
                    f1.store(true, Ordering::SeqCst);
                }
                tests(c)
            },
            // The first runner goes away once the retry agent's job has started.
            move |_, tool, _| tool == "job_status" && f2.load(Ordering::SeqCst),
        );
        let id = queued(&env, Priority::Normal, Context::Personal);
        env.runner.tick().await;
        eventually(|| {
            env.state
                .get(&id)
                .is_some_and(|r| r.stage == "agent (try 2)" && r.job.is_some())
        })
        .await;
        let rec = env.state.get(&id).unwrap();
        let plan = rec.plan.as_ref().expect("saved plan");
        assert_eq!(plan.attempt, 2);
        assert_eq!(plan.steps[plan.index].name, "agent (try 2)");
        let first = cmds(&env);

        // Playbooks edited while the runner was down never reach the resumed run.
        write_playbooks(&env, &[("base.toml", "[[after]]\nrun = \"make lint\"\n")]);
        let tests_after = Count::default();
        let env2 = restarted(&env, jobs, results, tests_after.clone());
        env2.runner.resume().await;
        env2.runner.wait_idle().await;
        let t = ticket(&env2, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        assert_eq!(t.pr_url.as_deref(), Some("https://github.com/o/app/pull/8"));
        // The second runner counted the retry's inbox and followed its job, then read the
        // result and ran the tests.
        assert_eq!(
            calls_of(&env2.fake, "job_status")[0]["job"],
            json!(rec.job.clone().unwrap())
        );
        let second = cmds(&env2);
        assert_eq!(
            second,
            [
                Cmd::Count,
                Cmd::Cat(files(&id).result()),
                Cmd::Run("cargo test".into())
            ]
        );
        assert_eq!(agents(&first).len() + agents(&second).len(), 2);
        assert_eq!(tests_after.get(), 1);
        assert!(env2.state.all().is_empty());
    }

    #[tokio::test]
    async fn restart_during_check_result_rereads_the_result() {
        let jobs = Jobs::default();
        let results = Count::default();
        let frozen = Arc::new(AtomicBool::new(false));
        let f = frozen.clone();
        let env = sim_full(
            &[("base.toml", CARGO_TEST)],
            RunnerStatus::default(),
            jobs.clone(),
            passing(results.clone()),
            // The first runner goes away while reading the result.
            move |_, tool, args| {
                let read = tool == "sandbox_exec" && reads_result(&args["argv"]);
                if read {
                    f.store(true, Ordering::SeqCst);
                }
                read
            },
        );
        let id = queued(&env, Priority::Normal, Context::Personal);
        env.runner.tick().await;
        eventually(|| frozen.load(Ordering::SeqCst)).await;
        let rec = env.state.get(&id).unwrap();
        assert_eq!(
            (rec.stage.as_str(), rec.job.as_deref()),
            ("check-result", None)
        );

        let tests = Count::default();
        let env2 = restarted(&env, jobs, results, tests.clone());
        env2.runner.resume().await;
        env2.runner.wait_idle().await;
        let t = ticket(&env2, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        assert_eq!(
            cmds(&env2),
            [Cmd::Cat(files(&id).result()), Cmd::Run("cargo test".into())]
        );
        // Only the tests' own job is followed: nothing from before the restart.
        let polled = calls_of(&env2.fake, "job_status");
        assert_eq!(polled.len(), 1, "{polled:?}");
        assert_eq!(tests.get(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn step_2_record_resumes_with_the_legacy_list() {
        let jobs = Jobs::default();
        jobs.lock()
            .unwrap()
            .insert("j-agent".into(), (0, String::new()));
        let seen: Arc<Mutex<Option<RunRecord>>> = Arc::default();
        let (s, state_slot): (_, Arc<Mutex<Option<RunnerState>>>) = (seen.clone(), Arc::default());
        let st = state_slot.clone();
        let env = sim_full(
            // Playbooks are never read on resume.
            &[("base.toml", CARGO_TEST)],
            RunnerStatus::default(),
            jobs,
            passing(Count::default()),
            move |_, tool, args| {
                if tool == "sandbox_exec" && args["argv"][0] == "cat" {
                    let state = st.lock().unwrap().clone().unwrap();
                    *s.lock().unwrap() = state.all().into_iter().next();
                }
                false
            },
        );
        *state_slot.lock().unwrap() = Some(env.state.clone());
        let id = working_with_record(&env, Some("agent"), Some("j-agent"));
        env.runner.resume().await;
        env.runner.wait_idle().await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        // A record without a plan is rebuilt in the sandbox root, where its run began.
        assert_eq!(cmds(&env), [Cmd::Cat(TicketFiles::legacy().result())]);
        // While it ran, the record held the rebuilt list, with a start time.
        let rec = seen.lock().unwrap().clone().expect("record during the run");
        let plan = rec.plan.expect("rebuilt plan");
        let names: Vec<&str> = plan.steps.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["prepare", "agent", "check-result"]);
        assert_eq!(plan.index, 2);
        assert_eq!(plan.started.len(), 15, "{}", plan.started);
        assert_eq!(&plan.started[8..9], "T");
        assert!(
            plan.started
                .chars()
                .enumerate()
                .all(|(i, c)| i == 8 || c.is_ascii_digit())
        );
    }

    #[tokio::test(start_paused = true)]
    async fn owner_moving_the_ticket_during_a_retry_cancels() {
        let agent_starts = Count::default();
        let moved_at: Arc<Mutex<Option<usize>>> = Arc::default();
        let m = moved_at.clone();
        let env = sim_full(
            &[("base.toml", CARGO_TEST)],
            RunnerStatus::default(),
            Jobs::default(),
            flaky_tests(1, "boom", Count::default()),
            // The owner moves the ticket as the retry agent starts.
            move |sim, tool, args| {
                if tool == "sandbox_exec"
                    && args["wait_secs"] == 0
                    && matches!(cmd(&strs(&args["argv"])), Cmd::Agent(_))
                    && agent_starts.n() == 2
                {
                    owner_moves_working(&sim.store, Status::Backlog);
                    *m.lock().unwrap() = Some(calls_of(&sim.fake, "sandbox_exec").len());
                }
                false
            },
        );
        let id = queued(&env, Priority::Normal, Context::Personal);
        run_once(&env).await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::Backlog, "{:#?}", t.history);
        let at = moved_at.lock().unwrap().expect("owner moved the ticket");
        // The retry agent's own start is the last exec; its job is cancelled.
        let c = cmds(&env);
        assert_eq!(c.len(), at + 1, "{c:?}");
        assert!(matches!(c[at], Cmd::Agent(_)));
        let cancelled = calls_of(&env.fake, "job_cancel");
        assert_eq!(cancelled.len(), 1, "{cancelled:?}");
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
            &[("base.toml", CARGO_TEST)],
            status,
            Jobs::default(),
            flaky_tests(1, "boom", Count::default()),
            move |_, tool, args| {
                if tool == "job_status" || (tool == "sandbox_exec" && args["argv"][0] == "cat") {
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
            ("prepare", 1, 4, 1),
            ("agent", 2, 4, 1),
            ("check-result", 3, 4, 1),
            ("cargo test", 4, 4, 1),
            ("agent (try 2)", 5, 7, 2),
            ("check-result", 6, 7, 2),
            ("cargo test", 7, 7, 2),
        ]
        .into_iter()
        .map(|(a, b, c, d)| (a.to_string(), b, c, d))
        .collect();
        assert_eq!(got, want);
        assert!(env.status.steps().is_empty(), "cleared at the end");
    }

    // ---- Claude usage budgets ----

    mod budgets {
        use super::*;
        use std::collections::VecDeque;
        use tokio::time::{Instant, sleep};

        /// Poll interval of these runners: a usage-limit wait is 15 minutes or more.
        const SLOW: Duration = Duration::from_secs(1);
        const MIN: Duration = Duration::from_secs(60);
        const PAUSE: Duration = Duration::from_secs(15 * 60);
        /// How late a wait may end: a few poll intervals.
        const SLACK: Duration = Duration::from_secs(10);
        const LIMIT_NOTE: &str = "Claude usage limit reached";

        fn report(turns: u32, cost: f64, result: &str) -> String {
            json!({"type": "result", "subtype": "success", "is_error": false,
                "num_turns": turns, "total_cost_usd": cost, "result": result})
            .to_string()
        }

        fn failed_report(subtype: &str, turns: u32, cost: f64, result: &str) -> String {
            json!({"type": "result", "subtype": subtype, "is_error": true,
                "num_turns": turns, "total_cost_usd": cost, "result": result})
            .to_string()
        }

        /// What Claude Code 2.1.329 prints when the subscription limit refuses the call.
        fn limit_hit() -> (i64, String) {
            let r = "You've hit your session limit · resets 3pm (Europe/Berlin)";
            let v = json!({"type": "result", "subtype": "success", "is_error": true,
                "api_error": "usage_limit_reached", "api_error_status": 429,
                "num_turns": 1, "total_cost_usd": 0.0, "result": r});
            (1, v.to_string())
        }

        fn ok_run() -> (i64, String) {
            (0, report(3, 0.1, "done"))
        }

        type Starts = Arc<Mutex<Vec<(Cmd, Instant)>>>;

        /// Claude steps (agent and instruction) answer in turn from `outs`, then with
        /// `ok_run()`; each start is recorded. Other commands pass.
        fn claude_calls(
            outs: Vec<(i64, String)>,
            starts: Starts,
        ) -> impl Fn(&Cmd) -> (i64, String) + Send + Sync + 'static {
            let outs = Mutex::new(VecDeque::from(outs));
            let pass = passing(Count::default());
            move |c| match c {
                Cmd::Agent(_) | Cmd::Claude(_) => {
                    starts.lock().unwrap().push((c.clone(), Instant::now()));
                    outs.lock().unwrap().pop_front().unwrap_or_else(ok_run)
                }
                c => pass(c),
            }
        }

        /// The job a call starts, if it starts one of the run's steps.
        fn started(tool: &str, args: &Value) -> Option<Cmd> {
            (tool == "sandbox_exec"
                && args["wait_secs"] == 0
                && !args["argv"][4]
                    .as_str()
                    .is_some_and(|d| d.ends_with("/screenshots")))
            .then(|| cmd(&strs(&args["argv"])))
        }

        #[allow(clippy::type_complexity)]
        fn budget_sim(
            max: usize,
            contexts: &str,
            files: &[(&str, &str)],
            status: RunnerStatus,
            jobs: Jobs,
            exec: impl Fn(&Cmd) -> (i64, String) + Send + Sync + 'static,
            before: impl Fn(&Sim, &str, &Value) -> bool + Send + Sync + 'static,
        ) -> Env<Sim> {
            let env = setup_full(max, contexts, true, status, SLOW, move |fake, store| Sim {
                fake,
                store: store.clone(),
                jobs,
                exec: Box::new(exec),
                before: Box::new(before),
            });
            write_playbooks(&env, files);
            env
        }

        fn bsim(
            files: &[(&str, &str)],
            exec: impl Fn(&Cmd) -> (i64, String) + Send + Sync + 'static,
        ) -> Env<Sim> {
            budget_sim(
                1,
                PERSONAL,
                files,
                RunnerStatus::default(),
                Jobs::default(),
                exec,
                |_, _, _| false,
            )
        }

        /// The start times of the agent runs (`agent`) or of every Claude step.
        fn times(starts: &Starts, agents_only: bool) -> Vec<Instant> {
            starts
                .lock()
                .unwrap()
                .iter()
                .filter(|(c, _)| !agents_only || matches!(c, Cmd::Agent(_)))
                .map(|(_, t)| *t)
                .collect()
        }

        fn assert_gap(a: Instant, b: Instant, want: Duration) {
            let gap = b - a;
            assert!(gap >= want && gap < want + SLACK, "{gap:?}, want {want:?}");
        }

        #[tokio::test(start_paused = true)]
        async fn usage_is_recorded_per_claude_step_and_summed() {
            let status = RunnerStatus::default();
            let slot: Arc<Mutex<Option<RunnerState>>> = Arc::default();
            let seen: Arc<Mutex<Vec<(f64, f64)>>> = Arc::default();
            let (st, sl, se) = (status.clone(), slot.clone(), seen.clone());
            let outs = vec![
                (0, report(3, 0.5, "opened the pull request")),
                (0, report(2, 0.25, "looks fine")),
            ];
            let env = budget_sim(
                1,
                PERSONAL,
                &[("base.toml", &format!("{REVIEW}{CARGO_TEST}"))],
                status,
                Jobs::default(),
                claude_calls(outs, Starts::default()),
                move |_, tool, args| {
                    if let Some(Cmd::Run(_)) = started(tool, args) {
                        let state = sl.lock().unwrap().clone().unwrap();
                        let rec = state.all()[0].plan.clone().unwrap().spent_usd;
                        let shown = st.steps()[0].1.spent_usd;
                        se.lock().unwrap().push((rec, shown));
                    }
                    false
                },
            );
            *slot.lock().unwrap() = Some(env.state.clone());
            let id = queued(&env, Priority::Normal, Context::Personal);
            run_once(&env).await;
            let t = ticket(&env, &id);
            assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
            assert_eq!(
                notes(&t, " turns, ~$"),
                [
                    "comment: runner: agent: 3 turns, ~$0.50 (estimate)",
                    "comment: runner: review: 2 turns, ~$0.25 (estimate)",
                ]
            );
            // Saved with the record and shown on the status before the `run` step.
            assert_eq!(*seen.lock().unwrap(), [(0.75, 0.75)]);
            assert!(notes(&t, "no usage report").is_empty(), "{:#?}", t.history);
        }

        #[tokio::test(start_paused = true)]
        async fn max_turns_report_is_a_roadblock_named_turn_limit() {
            let out = failed_report("error_max_turns", 30, 0.4, "");
            let env = bsim(
                &[("base.toml", CARGO_TEST)],
                claude_calls(vec![(1, out)], Starts::default()),
            );
            let id = queued(&env, Priority::Normal, Context::Personal);
            run_once(&env).await;
            let t = ticket(&env, &id);
            assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
            assert_eq!(
                notes(&t, ROADBLOCK),
                ["comment: runner: try 1 hit a roadblock: agent hit its turn limit (30 turns)"]
            );
            let a = agents(&cmds(&env));
            assert_eq!(a.len(), 2);
            assert!(
                a[1].contains("agent hit its turn limit (30 turns)"),
                "{}",
                a[1]
            );
        }

        #[tokio::test(start_paused = true)]
        async fn max_budget_report_is_a_roadblock_named_budget() {
            let out = failed_report("error_max_budget_usd", 12, 2.0, "");
            let env = bsim(
                &[("base.toml", CARGO_TEST)],
                claude_calls(vec![(1, out)], Starts::default()),
            );
            let id = queued(&env, Priority::Normal, Context::Personal);
            run_once(&env).await;
            let t = ticket(&env, &id);
            assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
            assert_eq!(
                notes(&t, ROADBLOCK),
                ["comment: runner: try 1 hit a roadblock: agent hit its budget (~$2.00, estimate)"]
            );
            assert_eq!(agents(&cmds(&env)).len(), 2);
        }

        #[tokio::test(start_paused = true)]
        async fn run_budget_used_blocks_instead_of_retrying() {
            let claude = claude_calls(vec![(0, report(3, 1.5, "done"))], Starts::default());
            let env = bsim(
                &[(
                    "base.toml",
                    &format!("[budget]\nrun_max_usd = 1.0\n{CARGO_TEST}"),
                )],
                move |c| match c {
                    Cmd::Run(_) => (1, "boom".into()),
                    c => claude(c),
                },
            );
            let id = queued(&env, Priority::Normal, Context::Personal);
            run_once(&env).await;
            let t = ticket(&env, &id);
            assert_eq!(
                blocked_reason(&t),
                "run budget used (~$1.50 of $1.00, estimate): stage cargo test failed with exit code 1: boom"
            );
            assert_eq!(agents(&cmds(&env)).len(), 1);
            assert!(env.state.all().is_empty());
        }

        #[tokio::test(start_paused = true)]
        async fn limit_hit_waits_then_reruns_the_same_step() {
            let starts = Starts::default();
            // No playbook: no retries, so a hit taken as a roadblock would block.
            let env = bsim(&[], claude_calls(vec![limit_hit()], starts.clone()));
            let id = queued(&env, Priority::Normal, Context::Personal);
            env.runner.tick().await;
            sleep(5 * MIN).await;
            let t = ticket(&env, &id);
            assert_eq!(t.status, Status::Working, "{:#?}", t.history);
            let n = notes(&t, LIMIT_NOTE);
            assert_eq!(n.len(), 1, "{:#?}", t.history);
            let paused = env.status.pauses();
            assert_eq!(paused.len(), 1);
            assert_eq!(paused[0].0, "personal");
            let until = paused[0].1;
            assert_eq!(
                n[0],
                format!(
                    "comment: runner: agent: {LIMIT_NOTE}; waiting until {:02}:{:02} UTC",
                    until.hour(),
                    until.minute()
                )
            );
            let steps = env.status.steps();
            assert_eq!(steps[0].1.step, "agent");
            assert_eq!(steps[0].1.waiting_until, Some(until));
            assert_eq!(times(&starts, true).len(), 1);

            env.runner.wait_idle().await;
            let t = ticket(&env, &id);
            assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
            let s = times(&starts, true);
            assert_eq!(s.len(), 2);
            assert_gap(s[0], s[1], PAUSE);
            let c = cmds(&env);
            assert_eq!(c.iter().filter(|c| **c == Cmd::Prepare).count(), 1);
            assert!(notes(&t, ROADBLOCK).is_empty(), "{:#?}", t.history);
            assert_eq!(notes(&t, " turns, ~$").len(), 2);
            // The clean rerun started after the hit: the pause is over.
            assert!(env.status.pauses().is_empty());
            assert!(env.state.all().is_empty());
        }

        #[tokio::test(start_paused = true)]
        async fn limit_hit_pauses_only_that_context() {
            // One slot: the waiting ticket gives it up.
            let env = budget_sim(
                1,
                &format!("{PERSONAL}{WORK}"),
                &[],
                RunnerStatus::default(),
                Jobs::default(),
                claude_calls(vec![limit_hit()], Starts::default()),
                |_, _, _| false,
            );
            let a = queued(&env, Priority::Normal, Context::Personal);
            env.runner.tick().await;
            sleep(MIN).await;
            assert_eq!(notes(&ticket(&env, &a), LIMIT_NOTE).len(), 1);
            let w = queued(&env, Priority::Normal, Context::Work);
            let b = queued(&env, Priority::Urgent, Context::Personal);
            env.runner.tick().await;
            sleep(MIN).await;
            assert_eq!(ticket(&env, &w).status, Status::InReview);
            assert_eq!(ticket(&env, &b).status, Status::Queued);
            assert_eq!(ticket(&env, &a).status, Status::Working);
            env.runner.wait_idle().await;
            assert_eq!(ticket(&env, &a).status, Status::InReview);
            assert_eq!(ticket(&env, &b).status, Status::Queued);
            run_once(&env).await;
            assert_eq!(ticket(&env, &b).status, Status::InReview);
        }

        #[tokio::test(start_paused = true)]
        async fn simultaneous_hits_double_once() {
            let starts = Starts::default();
            let env = budget_sim(
                2,
                PERSONAL,
                &[],
                RunnerStatus::default(),
                Jobs::default(),
                claude_calls(vec![limit_hit(); 4], starts.clone()),
                |_, _, _| false,
            );
            let a = queued(&env, Priority::Normal, Context::Personal);
            let b = queued(&env, Priority::Normal, Context::Personal);
            run_once(&env).await;
            for id in [&a, &b] {
                let t = ticket(&env, id);
                assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
                assert_eq!(notes(&t, LIMIT_NOTE).len(), 2, "{:#?}", t.history);
            }
            let s = times(&starts, true);
            assert_eq!(s.len(), 6);
            assert_gap(s[0], s[1], Duration::ZERO);
            // Two hits at once: one 15-minute pause.
            assert_gap(s[1], s[2], PAUSE);
            assert_gap(s[2], s[3], Duration::ZERO);
            // Two more at once: doubled once, to 30 minutes.
            assert_gap(s[3], s[4], 2 * PAUSE);
            assert_gap(s[4], s[5], Duration::ZERO);
        }

        #[tokio::test(start_paused = true)]
        async fn pause_resets_after_a_clean_step_started_after_the_hit() {
            let starts = Starts::default();
            // agent: hit, then clean; review: hit, then clean.
            let outs = vec![limit_hit(), ok_run(), limit_hit()];
            let env = bsim(&[("base.toml", REVIEW)], claude_calls(outs, starts.clone()));
            let id = queued(&env, Priority::Normal, Context::Personal);
            run_once(&env).await;
            let t = ticket(&env, &id);
            assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
            let s = times(&starts, false);
            assert_eq!(s.len(), 4);
            assert_gap(s[0], s[1], PAUSE);
            // The clean agent run reset the pause: 15 minutes again, not 30.
            assert_gap(s[2], s[3], PAUSE);
            assert!(env.status.pauses().is_empty());
        }

        fn paused_runtime() -> tokio::runtime::Runtime {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .start_paused(true)
                .build()
                .unwrap()
        }

        /// Make every `slow:` job of `jobs` run its full count of polls again: the jobs
        /// are still running when a restarted runner first looks.
        fn rearm(jobs: &Jobs) {
            let mut j = jobs.lock().unwrap();
            let slow: Vec<(String, i64)> = j
                .iter()
                .filter_map(|(k, (_, out))| {
                    let n = out.strip_prefix("slow:")?.lines().next()?.parse().ok()?;
                    Some((format!("polls:{k}"), n))
                })
                .collect();
            for (k, n) in slow {
                j.insert(k, (n, String::new()));
            }
        }

        /// Two personal tickets with these agent outputs, run by a first process that goes
        /// away once both have a limit note or `until` holds; then a second process.
        fn two_then_restart(outs: Vec<(i64, String)>, notes_before: usize) -> (Env<Sim>, Jobs) {
            let jobs = Jobs::default();
            let env = budget_sim(
                2,
                PERSONAL,
                &[],
                RunnerStatus::default(),
                jobs.clone(),
                claude_calls(outs, Starts::default()),
                |_, _, _| false,
            );
            queued(&env, Priority::Normal, Context::Personal);
            queued(&env, Priority::Normal, Context::Personal);
            let first = paused_runtime();
            first.block_on(async {
                env.runner.tick().await;
                let count = || -> usize {
                    env.store
                        .list(&Filter::default())
                        .into_iter()
                        .filter_map(|e| match e {
                            TicketEntry::Ok { ticket, .. } => {
                                Some(notes(&ticket, LIMIT_NOTE).len())
                            }
                            TicketEntry::Broken { .. } => None,
                        })
                        .sum()
                };
                for _ in 0..60 {
                    if count() >= notes_before {
                        break;
                    }
                    sleep(SLOW).await;
                }
                assert_eq!(count(), notes_before);
                sleep(3 * SLOW).await;
            });
            first.shutdown_background();
            assert_eq!(env.state.all().len(), 2);
            rearm(&jobs);
            (env, jobs)
        }

        fn ids(env: &Env<Sim>) -> Vec<String> {
            env.state.all().into_iter().map(|r| r.ticket).collect()
        }

        #[test]
        fn restart_with_two_tickets_waiting_pauses_once() {
            // One hit job ends later than the other after the restart.
            let late = (1, format!("slow:5\n{}", limit_hit().1));
            let (env, jobs) = two_then_restart(vec![limit_hit(), late], 2);
            let tickets = ids(&env);
            paused_runtime().block_on(async {
                let starts = Starts::default();
                let env2 = restarted_with(&env, jobs, SLOW, claude_calls(vec![], starts.clone()));
                let t0 = Instant::now();
                env2.runner.resume().await;
                env2.runner.wait_idle().await;
                for id in &tickets {
                    let t = ticket(&env2, id);
                    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
                }
                // Both hits come from jobs started before this process: one 15-minute pause.
                let s = times(&starts, true);
                assert_eq!(s.len(), 2);
                for at in s {
                    let gap = at - t0;
                    assert!(gap >= PAUSE && gap < PAUSE + SLACK, "{gap:?}");
                }
            });
        }

        #[test]
        fn resumed_clean_step_keeps_a_pause_made_after_the_restart() {
            // One agent hits the limit; the other is still running at the restart and
            // ends clean after the restarted runner has seen the hit again.
            let clean = (0, format!("slow:30\n{}", report(3, 0.1, "done")));
            let (env, jobs) = two_then_restart(vec![limit_hit(), clean], 1);
            let tickets = ids(&env);
            paused_runtime().block_on(async {
                let env2 =
                    restarted_with(&env, jobs, SLOW, claude_calls(vec![], Starts::default()));
                env2.runner.resume().await;
                sleep(2 * MIN).await;
                let done: Vec<&String> = tickets
                    .iter()
                    .filter(|id| ticket(&env2, id).status == Status::InReview)
                    .collect();
                assert_eq!(done.len(), 1, "the clean one ended");
                assert!(notes(&ticket(&env2, done[0]), LIMIT_NOTE).is_empty());
                assert_eq!(env2.status.pauses().len(), 1, "the pause is still on");
                env2.runner.wait_idle().await;
                for id in &tickets {
                    assert_eq!(ticket(&env2, id).status, Status::InReview);
                }
            });
        }

        #[test]
        fn restart_while_waiting_for_the_limit_reruns_the_step_once() {
            let jobs = Jobs::default();
            let env = budget_sim(
                1,
                PERSONAL,
                &[],
                RunnerStatus::default(),
                jobs.clone(),
                claude_calls(vec![(1, limit_hit().1)], Starts::default()),
                |_, _, _| false,
            );
            let id = queued(&env, Priority::Normal, Context::Personal);
            // The first process hits the limit and goes away while it waits.
            let first = paused_runtime();
            first.block_on(async {
                env.runner.tick().await;
                for _ in 0..60 {
                    if !notes(&ticket(&env, &id), LIMIT_NOTE).is_empty() {
                        break;
                    }
                    sleep(SLOW).await;
                }
                let t = ticket(&env, &id);
                assert_eq!(notes(&t, LIMIT_NOTE).len(), 1, "{:#?}", t.history);
                sleep(MIN).await;
            });
            first.shutdown_background();
            let rec = env.state.get(&id).expect("record while waiting");
            let plan = rec.plan.clone().unwrap();
            assert_eq!(plan.steps[plan.index].name, "agent");
            assert_eq!(rec.stage, "agent");
            assert!(rec.job.is_some(), "{rec:?}");
            assert_eq!(ticket(&env, &id).status, Status::Working);

            let second = paused_runtime();
            second.block_on(async {
                let starts = Starts::default();
                let env2 = restarted_with(&env, jobs, SLOW, claude_calls(vec![], starts.clone()));
                let t0 = Instant::now();
                env2.runner.resume().await;
                env2.runner.wait_idle().await;
                let t = ticket(&env2, &id);
                assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
                // It followed the ended job, saw the hit again, waited, then ran it once.
                assert_eq!(
                    calls_of(&env2.fake, "job_status")[0]["job"],
                    json!(rec.job.clone().unwrap())
                );
                assert_eq!(agents(&cmds(&env2)).len(), 1);
                assert_eq!(notes(&t, LIMIT_NOTE).len(), 2, "{:#?}", t.history);
                assert_gap(t0, times(&starts, true)[0], PAUSE);
                assert!(env2.state.all().is_empty());
            });
        }

        #[tokio::test(start_paused = true)]
        async fn owner_moving_a_waiting_ticket_cancels() {
            let starts = Starts::default();
            let env = bsim(&[], claude_calls(vec![limit_hit()], starts.clone()));
            let id = queued(&env, Priority::Normal, Context::Personal);
            env.runner.tick().await;
            sleep(MIN).await;
            assert_eq!(notes(&ticket(&env, &id), LIMIT_NOTE).len(), 1);
            owner_moves_working(&env.store, Status::Backlog);
            let t0 = Instant::now();
            env.runner.wait_idle().await;
            assert!(t0.elapsed() < SLACK, "{:?}", t0.elapsed());
            let t = ticket(&env, &id);
            assert_eq!(t.status, Status::Backlog, "{:#?}", t.history);
            assert_eq!(
                t.history.last().unwrap().text,
                format!("comment: {CANCELLED_NOTE}")
            );
            assert_eq!(times(&starts, true).len(), 1);
            // The job had ended: nothing to cancel.
            assert!(calls_of(&env.fake, "job_cancel").is_empty());
            assert!(env.state.all().is_empty());
            assert!(env.status.steps().is_empty());
        }

        #[tokio::test(start_paused = true)]
        async fn missing_report_is_noted_and_judged_as_before() {
            // The report is looked for in the last 4 MB only.
            let cases = [
                (0, "plain text, no report".to_string(), "no JSON report"),
                (0, "x".repeat(5 << 20), "no JSON report"),
            ];
            for (code, out, why) in cases {
                let env = bsim(&[], claude_calls(vec![(code, out)], Starts::default()));
                let id = queued(&env, Priority::Normal, Context::Personal);
                run_once(&env).await;
                let t = ticket(&env, &id);
                assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
                let n = notes(&t, "no usage report");
                assert_eq!(n.len(), 1, "{:#?}", t.history);
                assert!(n[0].starts_with("comment: runner: agent: no usage report ("));
                assert!(n[0].contains(why), "{}", n[0]);
            }
            // A failed step without a report: today's reason, from the job's output.
            let env = bsim(
                &[],
                claude_calls(vec![(1, "plain crash text".into())], Starts::default()),
            );
            let id = queued(&env, Priority::Normal, Context::Personal);
            run_once(&env).await;
            assert_eq!(
                blocked_reason(&ticket(&env, &id)),
                "stage agent failed with exit code 1: plain crash text"
            );
        }

        #[tokio::test(start_paused = true)]
        async fn failure_reason_uses_report_result_text() {
            let out = || {
                let r = "cannot reach the database";
                (1, failed_report("error_during_execution", 4, 0.2, r))
            };
            let env = bsim(&[], claude_calls(vec![out()], Starts::default()));
            let id = queued(&env, Priority::Normal, Context::Personal);
            run_once(&env).await;
            assert_eq!(
                blocked_reason(&ticket(&env, &id)),
                "stage agent failed with exit code 1: cannot reach the database"
            );
            // The retry agent is told the same text, not the raw report.
            let env = bsim(
                &[("base.toml", CARGO_TEST)],
                claude_calls(vec![out()], Starts::default()),
            );
            let id = queued(&env, Priority::Normal, Context::Personal);
            run_once(&env).await;
            assert_eq!(ticket(&env, &id).status, Status::InReview);
            let a = agents(&cmds(&env));
            assert_eq!(a.len(), 2);
            assert!(a[1].contains("cannot reach the database"), "{}", a[1]);
            assert!(!a[1].contains("total_cost_usd"), "{}", a[1]);
        }

        // ---- Agent questions ----

        mod transcripts {
            use super::*;
            use millhouse::transcripts::StepMeta;

            fn home<T: OshTransport>(env: &Env<T>) -> std::path::PathBuf {
                env.dir.path().join(TRANSCRIPTS_HOME)
            }

            /// The saved steps of the ticket's one run.
            fn saved<T: OshTransport>(env: &Env<T>, id: &str) -> (String, Vec<StepMeta>) {
                let runs = Transcripts::new(&home(env)).runs(id);
                assert_eq!(runs.len(), 1, "{runs:?}");
                (runs[0].started.clone(), runs[0].steps.clone())
            }

            fn agent_out(out: String) -> impl Fn(&Cmd) -> (i64, String) + Send + Sync + 'static {
                let pass = passing(Count::default());
                move |c| match c {
                    Cmd::Agent(_) => (0, out.clone()),
                    c => pass(c),
                }
            }

            async fn run_to_end(env: &Env<Sim>) -> String {
                let id = queued(env, Priority::Normal, Context::Personal);
                env.runner.tick().await;
                env.runner.wait_idle().await;
                id
            }

            const STREAM_HEAD: &str = concat!(
                r#"{"type":"system","subtype":"init"}"#,
                "\n",
                r#"{"type":"assistant","message":{"content":[{"type":"text","text":"hi"}]}}"#,
                "\n"
            );

            #[tokio::test(start_paused = true)]
            async fn a_claude_step_saves_its_transcript_and_reads_the_report_from_the_last_line() {
                let out = format!("{STREAM_HEAD}{}\n", report(3, 0.5, "done"));
                let env = bsim(&[], agent_out(out.clone()));
                let id = run_to_end(&env).await;
                let t = ticket(&env, &id);
                assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
                assert!(
                    !notes(&t, "agent: 3 turns, ~$0.5").is_empty(),
                    "{:#?}",
                    t.history
                );
                assert!(notes(&t, "transcript not saved").is_empty());
                let (started, steps) = saved(&env, &id);
                let agent: Vec<_> = steps.iter().filter(|s| s.name == "agent").collect();
                assert_eq!(agent.len(), 1, "{steps:?}");
                let s = agent[0];
                assert_eq!((s.turns, s.cost_usd), (Some(3), Some(0.5)));
                assert_eq!(s.outcome.as_deref(), Some("success"));
                assert_eq!(s.attempt, 1);
                // `index` counts steps from 1, like the live view; the file prefix from 0.
                let step0 = s.file[..2].parse::<usize>().unwrap();
                assert_eq!(s.index, step0 + 1, "{s:?}");
                assert_eq!(s.bytes, out.len() as u64);
                let tr = Transcripts::new(&home(&env));
                assert_eq!(tr.read(&id, &started, &s.file).unwrap(), out);
                // Run steps are not saved.
                assert!(steps.iter().all(|s| s.name != "prepare"), "{steps:?}");
            }

            #[tokio::test(start_paused = true)]
            async fn claude_step_rate_limit_is_recorded_for_context() {
                let event = json!({"type":"rate_limit_event","rate_limit_info":{
                    "status":"allowed","resetsAt":1795820400,"rateLimitType":"seven_day",
                    "unifiedWindows":{"seven_day":{"utilization":0.02,
                        "resetsAt":1795820400,"status":"allowed"}}}});
                let out = format!("{STREAM_HEAD}{event}\n{}\n", report(3, 0.5, "done"));
                let env = bsim(&[], agent_out(out));
                let id = run_to_end(&env).await;
                let t = ticket(&env, &id);
                assert!(notes(&t, "transcript not saved").is_empty());
                let all = millhouse::usage::Usage::open(env.dir.path()).unwrap().all();
                assert_eq!(all.len(), 1, "{all:?}");
                let w = &all["personal"].windows["seven_day"];
                assert_eq!((w.utilization, w.resets_at), (0.02, 1795820400));
                assert_eq!(w.status, "allowed");
            }

            #[tokio::test(start_paused = true)]
            async fn an_error_report_is_saved_as_an_error() {
                // An API error: subtype `success` with `is_error`, as the live view shows it.
                let out = format!(
                    "{STREAM_HEAD}{}\n",
                    failed_report("success", 1, 0.1, "API Error: 500")
                );
                let env = bsim(&[], agent_out(out));
                let id = run_to_end(&env).await;
                let (_, steps) = saved(&env, &id);
                let s = steps.iter().find(|s| s.name == "agent").unwrap();
                assert_eq!(s.outcome.as_deref(), Some("error"), "{steps:?}");
            }

            #[tokio::test(start_paused = true)]
            async fn a_report_is_found_after_many_chunks() {
                // About 200 KB in lines of 100 characters: lines cross the 64 KB replies.
                let line = format!(
                    "{{\"type\":\"assistant\",\"pad\":\"{}\"}}\n",
                    "x".repeat(70)
                );
                let mut out = line.repeat(2200);
                out.push_str(&report(4, 1.25, "done"));
                out.push('\n');
                assert!(out.len() > 3 * 65536);
                let env = bsim(&[], agent_out(out.clone()));
                let id = run_to_end(&env).await;
                let t = ticket(&env, &id);
                assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
                assert!(
                    !notes(&t, "agent: 4 turns, ~$1.25").is_empty(),
                    "{:#?}",
                    t.history
                );
                let (started, steps) = saved(&env, &id);
                let s = steps.iter().find(|s| s.name == "agent").unwrap();
                assert_eq!(s.bytes, out.len() as u64);
                let back = Transcripts::new(&home(&env))
                    .read(&id, &started, &s.file)
                    .unwrap();
                assert!(back == out, "saved text differs");
            }

            #[tokio::test(start_paused = true)]
            async fn a_transcript_write_error_is_a_note_and_the_run_goes_on() {
                use std::os::unix::fs::PermissionsExt;
                let out = format!("{STREAM_HEAD}{}\n", report(3, 0.5, "done"));
                let env = bsim(&[], agent_out(out));
                std::fs::create_dir(home(&env)).unwrap();
                std::fs::set_permissions(home(&env), std::fs::Permissions::from_mode(0o500))
                    .unwrap();
                let id = run_to_end(&env).await;
                std::fs::set_permissions(home(&env), std::fs::Permissions::from_mode(0o700))
                    .unwrap();
                let t = ticket(&env, &id);
                assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
                let n = notes(&t, "transcript not saved");
                assert_eq!(
                    n,
                    ["comment: runner: agent: transcript not saved (permission denied)"]
                );
                // The report was still read.
                assert!(
                    !notes(&t, "agent: 3 turns, ~$0.5").is_empty(),
                    "{:#?}",
                    t.history
                );
                assert!(Transcripts::new(&home(&env)).runs(&id).is_empty());
            }

            #[tokio::test(start_paused = true)]
            async fn a_saved_plan_with_json_output_still_reads_its_report() {
                // `--output-format json` prints the report alone, with no final newline.
                let env = bsim(&[], agent_out(report(2, 0.25, "done")));
                let id = run_to_end(&env).await;
                let t = ticket(&env, &id);
                assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
                assert!(
                    !notes(&t, "agent: 2 turns, ~$0.25").is_empty(),
                    "{:#?}",
                    t.history
                );
                let (_, steps) = saved(&env, &id);
                assert_eq!(
                    steps.iter().find(|s| s.name == "agent").unwrap().turns,
                    Some(2)
                );
            }

            // ---- The report from the end of the output, the transcript saved after ----

            use tokio::sync::watch;

            /// osh through which the runner's saves read: calls wait while the gate is shut.
            struct Gated {
                sim: Sim,
                open: watch::Receiver<bool>,
            }

            impl OshTransport for Gated {
                async fn call(&self, tool: &str, args: Value) -> Result<Value, OshError> {
                    let mut open = self.open.clone();
                    let shut = open.wait_for(|o| *o).await.is_err();
                    assert!(!shut, "the gate went away while shut");
                    self.sim.call(tool, args).await
                }
            }

            /// The runner's transcript saves read `jobs` through an osh client of their own,
            /// as the followers' one; its calls are recorded in the returned fake, and wait
            /// while `gate` holds false.
            fn own_save_osh(
                env: &Env<Sim>,
                jobs: &Jobs,
                gate: watch::Receiver<bool>,
            ) -> Arc<FakeTransport> {
                let fake = Arc::new(FakeTransport::new());
                let sim = Sim {
                    fake: fake.clone(),
                    store: env.store.clone(),
                    jobs: jobs.clone(),
                    exec: Box::new(|_| (0, String::new())),
                    before: Box::new(|_, _, _| false),
                };
                let osh = OshClient::new(Gated { sim, open: gate });
                env.runner.set_save_osh(Arc::new(osh));
                fake
            }

            fn tail_env(out: String, jobs: &Jobs) -> Env<Sim> {
                budget_sim(
                    1,
                    PERSONAL,
                    &[],
                    RunnerStatus::default(),
                    jobs.clone(),
                    agent_out(out),
                    |_, _, _| false,
                )
            }

            /// The runner's `job_output` calls after the agent's start and before the next
            /// command it sends.
            fn reads_before_next(env: &Env<Sim>) -> Vec<Value> {
                let calls = env.fake.calls();
                let agent = calls
                    .iter()
                    .position(|(t, a)| {
                        t == "sandbox_exec"
                            && a["wait_secs"] == 0
                            && matches!(cmd(&strs(&a["argv"])), Cmd::Agent(_))
                    })
                    .expect("the agent started");
                // The inbox scan's forward reads when the job ends come before the
                // report's, which start with the size probe.
                calls[agent + 1..]
                    .iter()
                    .take_while(|(t, _)| t != "sandbox_exec")
                    .filter(|(t, _)| t == "job_output")
                    .map(|(_, a)| a.clone())
                    .skip_while(|a| a["stdout_offset"] != json!(PROBE_OFFSET))
                    .collect()
            }

            /// Lines of about 100 bytes, `bytes` in all at least.
            fn lines(bytes: usize) -> String {
                let line = format!(
                    "{{\"type\":\"assistant\",\"pad\":\"{}\"}}\n",
                    "x".repeat(70)
                );
                line.repeat(bytes.div_ceil(line.len()))
            }

            fn assert_report(env: &Env<Sim>, id: &str, note: &str) {
                let t = ticket(env, id);
                assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
                assert!(!notes(&t, note).is_empty(), "{:#?}", t.history);
                assert!(notes(&t, "no usage report").is_empty(), "{:#?}", t.history);
            }

            /// The agent's saved step, its text checked against `out`.
            fn saved_agent(env: &Env<Sim>, id: &str, out: &str) -> StepMeta {
                let (started, steps) = saved(env, id);
                let s = steps
                    .iter()
                    .find(|s| s.name == "agent")
                    .expect("agent saved");
                assert_eq!(s.bytes, out.len() as u64);
                let back = Transcripts::new(&home(env))
                    .read(id, &started, &s.file)
                    .unwrap();
                assert!(back == out, "saved text differs");
                s.clone()
            }

            #[tokio::test(start_paused = true)]
            async fn report_read_from_the_tail_in_few_calls() {
                let mut out = lines(3 << 20);
                out.push_str(&report(4, 1.25, "done"));
                out.push('\n');
                let jobs = Jobs::default();
                let env = tail_env(out.clone(), &jobs);
                let (_open, gate) = watch::channel(true);
                let saver = own_save_osh(&env, &jobs, gate);
                let id = run_to_end(&env).await;
                assert_report(&env, &id, "agent: 4 turns, ~$1.25");
                let reads = reads_before_next(&env);
                assert!(
                    !reads.is_empty() && reads.len() <= 4,
                    "{} reads",
                    reads.len()
                );
                // The whole output was read for the transcript, through the save client.
                assert!(calls_of(&saver, "job_output").len() >= (3 << 20) / 65536);
                saved_agent(&env, &id, &out);
            }

            #[tokio::test(start_paused = true)]
            async fn result_line_across_a_chunk_boundary_is_found() {
                let r = report(5, 2.5, "done");
                let mut out = lines(500_000);
                out.push_str(&r);
                out.push('\n');
                // The result line starts 100 bytes before the 64 KB mark from the end.
                let want = 65536 + 100 - r.len() - 1;
                let mut after = lines(want - 200);
                after.truncate(after[..want - 200].rfind('\n').unwrap() + 1);
                after.push_str(&"z".repeat(want - after.len() - 1));
                after.push('\n');
                let start = out.len() - r.len() - 1;
                out.push_str(&after);
                assert_eq!(out.len() - start, 65536 + 100);
                let jobs = Jobs::default();
                let env = tail_env(out.clone(), &jobs);
                let id = run_to_end(&env).await;
                assert_report(&env, &id, "agent: 5 turns, ~$2.5");
                let s = saved_agent(&env, &id, &out);
                assert_eq!((s.turns, s.cost_usd), (Some(5), Some(2.5)));
            }

            #[tokio::test(start_paused = true)]
            async fn trailing_partial_line_after_result_is_ignored() {
                let out = format!(
                    "{STREAM_HEAD}{}\n{}",
                    report(3, 0.5, "done"),
                    r#"{"type":"sys"#
                );
                let jobs = Jobs::default();
                let env = tail_env(out.clone(), &jobs);
                let id = run_to_end(&env).await;
                assert_report(&env, &id, "agent: 3 turns, ~$0.5");
                let s = saved_agent(&env, &id, &out);
                assert_eq!(s.outcome.as_deref(), Some("success"));
            }

            #[tokio::test(start_paused = true)]
            async fn size_probe_refused_falls_back_to_forward_read() {
                let mut out = format!("{STREAM_HEAD}{}", lines(200_000));
                out.push_str(&report(6, 0.75, "done"));
                out.push('\n');
                let jobs = Jobs::default();
                jobs.lock()
                    .unwrap()
                    .insert(NO_PROBE.into(), (0, String::new()));
                let env = tail_env(out.clone(), &jobs);
                let id = run_to_end(&env).await;
                assert_report(&env, &id, "agent: 6 turns, ~$0.75");
                let reads = reads_before_next(&env);
                assert_eq!(reads[0]["stdout_offset"], json!(PROBE_OFFSET), "{reads:?}");
                // Then from the start, as before.
                assert_eq!(reads[1]["stdout_offset"], 0, "{reads:?}");
                saved_agent(&env, &id, &out);
            }

            /// Wait, one poll interval at a time, until `f` holds.
            async fn until(what: &str, mut f: impl AsyncFnMut() -> bool) {
                for _ in 0..600 {
                    if f().await {
                        return;
                    }
                    sleep(SLOW).await;
                }
                panic!("{what}: not reached");
            }

            #[tokio::test(start_paused = true)]
            async fn transcript_saved_after_the_step_without_holding_the_slot() {
                let out = format!("{STREAM_HEAD}{}\n", report(3, 0.5, "done"));
                let jobs = Jobs::default();
                let env = tail_env(out.clone(), &jobs);
                let (open, gate) = watch::channel(false);
                let saver = own_save_osh(&env, &jobs, gate);
                let a = queued(&env, Priority::Normal, Context::Personal);
                let b = queued(&env, Priority::Normal, Context::Personal);
                env.runner.tick().await;
                until("the first run's end", async || {
                    ticket(&env, &a).status == Status::InReview
                })
                .await;
                assert_eq!(ticket(&env, &b).status, Status::Queued);
                // The one slot frees while the first save still waits for osh.
                until("the second run's end", async || {
                    env.runner.tick().await;
                    ticket(&env, &b).status == Status::InReview
                })
                .await;
                let tr = Transcripts::new(&home(&env));
                assert!(tr.runs(&a).is_empty(), "{:?}", tr.runs(&a));
                assert!(calls_of(&saver, "job_output").is_empty());
                open.send(true).unwrap();
                env.runner.wait_idle().await;
                for id in [&a, &b] {
                    let s = saved_agent(&env, id, &out);
                    assert_eq!((s.turns, s.cost_usd), (Some(3), Some(0.5)));
                    assert_eq!(s.outcome.as_deref(), Some("success"));
                    assert!(notes(&ticket(&env, id), "transcript not saved").is_empty());
                }
            }

            #[tokio::test(start_paused = true)]
            async fn two_saves_of_one_run_both_listed() {
                let out = format!("{STREAM_HEAD}{}\n", report(2, 0.25, "done"));
                let jobs = Jobs::default();
                let pass = passing(Count::default());
                let o = out.clone();
                let env = budget_sim(
                    1,
                    PERSONAL,
                    &[(
                        "base.toml",
                        "[[before]]\ninstruction = \"Check the setup.\"\n",
                    )],
                    RunnerStatus::default(),
                    jobs.clone(),
                    move |c| match c {
                        Cmd::Agent(_) | Cmd::Claude(_) => (0, o.clone()),
                        c => pass(c),
                    },
                    |_, _, _| false,
                );
                let (open, gate) = watch::channel(false);
                own_save_osh(&env, &jobs, gate);
                let id = queued(&env, Priority::Normal, Context::Personal);
                env.runner.tick().await;
                until("the run's end", async || {
                    ticket(&env, &id).status == Status::InReview
                })
                .await;
                // Both saves wait; both go on at once.
                open.send(true).unwrap();
                env.runner.wait_idle().await;
                let (_, steps) = saved(&env, &id);
                assert_eq!(steps.len(), 2, "{steps:?}");
                assert_ne!(steps[0].index, steps[1].index);
                assert!(steps.iter().any(|s| s.name == "agent"), "{steps:?}");
                assert!(steps.iter().all(|s| s.turns == Some(2)), "{steps:?}");
            }

            #[tokio::test(start_paused = true)]
            async fn rate_limit_after_the_save_cap_is_still_recorded() {
                let event = |u: f64| {
                    json!({"type":"rate_limit_event","rate_limit_info":{
                        "status":"allowed","resetsAt":1795820400,"unifiedWindows":{
                        "seven_day":{"utilization":u,"resetsAt":1795820400,
                        "status":"allowed"}}}})
                };
                // An early reading, the cut at 32 MB, the newest reading at about 34 MB,
                // then more than the 4 MB window of the end, then the report.
                let mut out = format!("{}\n", event(0.1));
                out.push_str(&lines(34 << 20));
                out.push_str(&format!("{}\n", event(0.4)));
                out.push_str(&lines(6 << 20));
                out.push_str(&format!("{}\n", report(7, 3.0, "done")));
                let jobs = Jobs::default();
                let env = tail_env(out, &jobs);
                let (_open, gate) = watch::channel(true);
                own_save_osh(&env, &jobs, gate);
                run_to_end(&env).await;
                let all = millhouse::usage::Usage::open(env.dir.path()).unwrap().all();
                assert_eq!(all["personal"].windows["seven_day"].utilization, 0.4);
            }

            #[tokio::test(start_paused = true)]
            async fn rate_limit_before_the_save_cap_survives_a_cut() {
                let event = json!({"type":"rate_limit_event","rate_limit_info":{
                    "status":"allowed","resetsAt":1795820400,"unifiedWindows":{
                    "seven_day":{"utilization":0.1,"resetsAt":1795820400,
                    "status":"allowed"}}}});
                let mut out = format!("{event}\n");
                out.push_str(&lines(40 << 20));
                out.push_str(&format!("{}\n", report(7, 3.0, "done")));
                let jobs = Jobs::default();
                let env = tail_env(out, &jobs);
                let (_open, gate) = watch::channel(true);
                own_save_osh(&env, &jobs, gate);
                run_to_end(&env).await;
                let all = millhouse::usage::Usage::open(env.dir.path()).unwrap().all();
                assert_eq!(all["personal"].windows["seven_day"].utilization, 0.1);
            }

            #[tokio::test(start_paused = true)]
            async fn saved_transcript_is_capped_while_reading_goes_on_to_the_end() {
                const CAP: usize = 32 << 20;
                let mut out = lines(40 << 20);
                out.push_str(&report(7, 3.0, "done"));
                out.push('\n');
                let jobs = Jobs::default();
                let env = tail_env(out.clone(), &jobs);
                let (_open, gate) = watch::channel(true);
                let saver = own_save_osh(&env, &jobs, gate);
                let id = run_to_end(&env).await;
                assert_report(&env, &id, "agent: 7 turns, ~$3");
                let reads = calls_of(&saver, "job_output");
                // Reads go on past the cap, to the end of the output, only to track the
                // newest rate limit reading; none is beyond the output.
                let last = reads
                    .iter()
                    .map(|a| a["stdout_offset"].as_u64().unwrap())
                    .max()
                    .unwrap();
                assert!(last >= (out.len() - 65536) as u64, "stopped at {last}");
                assert!(last <= out.len() as u64, "read past the end");
                let (started, steps) = saved(&env, &id);
                let s = steps.iter().find(|s| s.name == "agent").unwrap();
                let back = Transcripts::new(&home(&env))
                    .read(&id, &started, &s.file)
                    .unwrap();
                let note = r#"{"type":"millhouse_note","text":"transcript cut at 32 MB"}"#;
                assert!(back.ends_with(&format!("{note}\n")), "no cap note");
                assert!(back.len() <= CAP + note.len() + 2, "{}", back.len());
                assert_eq!((s.turns, s.cost_usd), (Some(7), Some(3.0)));
            }
        }

        mod questions {
            use super::*;
            use millhouse::playbook::answer_argv;
            use millhouse::runner::AnswerError;

            const Q: &str = r#"{"question":"Which database?","choices":["sqlite","postgres"]}"#;
            const Q2: &str = r#"{"question":"Which port?"}"#;
            const LOST: &str = "could not continue the session after the answer";

            /// One Claude run: its exit code and output, and whether it wrote its result file.
            struct Out {
                code: i64,
                out: String,
                result: bool,
            }

            /// A run that leaves question file `q` and a report costing `cost`, with session
            /// `session`.
            fn asks(q: &str, cost: f64, session: Option<&str>) -> Out {
                let mut v = json!({"type": "result", "subtype": "success", "is_error": false,
                    "num_turns": 2, "total_cost_usd": cost, "result": "I need a decision"});
                if let Some(s) = session {
                    v["session_id"] = json!(s);
                }
                Out {
                    code: 0,
                    out: format!("question:{q}\n{v}"),
                    result: false,
                }
            }

            fn finishes(cost: f64) -> Out {
                Out {
                    code: 0,
                    out: report(3, cost, "done"),
                    result: true,
                }
            }

            /// Claude steps answer from `outs` in turn, then with `finishes(0.1)`. The result
            /// file exists while the last Claude run wrote one.
            fn ask_calls(outs: Vec<Out>) -> impl Fn(&Cmd) -> (i64, String) + Send + Sync + 'static {
                let outs = Mutex::new(VecDeque::from(outs));
                let result = AtomicBool::new(false);
                move |c| match c {
                    Cmd::Agent(_) | Cmd::Claude(_) => {
                        let o = outs
                            .lock()
                            .unwrap()
                            .pop_front()
                            .unwrap_or_else(|| finishes(0.1));
                        result.store(o.result, Ordering::SeqCst);
                        (o.code, o.out)
                    }
                    Cmd::Cat(_) if !result.load(Ordering::SeqCst) => {
                        (1, "cat: no such file".into())
                    }
                    Cmd::Cat(f) if f.ends_with("/result.json") => (0, done(7)),
                    Cmd::Cat(_) => (0, r#"{"status":"pass"}"#.into()),
                    _ => (0, String::new()),
                }
            }

            fn qenv(max: usize, files: &[(&str, &str)], outs: Vec<Out>, jobs: Jobs) -> Env<Sim> {
                budget_sim(
                    max,
                    PERSONAL,
                    files,
                    RunnerStatus::default(),
                    jobs,
                    ask_calls(outs),
                    |_, _, _| false,
                )
            }

            /// Wait, one poll interval at a time, until `f` holds.
            async fn until(what: &str, f: impl Fn() -> bool) {
                for _ in 0..600 {
                    if f() {
                        return;
                    }
                    sleep(SLOW).await;
                }
                panic!("{what}: not reached");
            }

            async fn asked<T: OshTransport>(env: &Env<T>, id: &str, text: &str) {
                until("the question", || {
                    let t = ticket(env, id);
                    t.status == Status::NeedsYou && t.question.is_some_and(|q| q.text == text)
                })
                .await;
            }

            /// The owner moves the waiting ticket away; the run ends.
            async fn end_wait<T: OshTransport>(env: &Env<T>, id: &str) {
                env.store
                    .set_status(id, Status::Backlog, None, "owner")
                    .unwrap();
                env.runner.wait_idle().await;
            }

            /// The argv of every agent run started.
            fn agent_argvs(env: &Env<Sim>) -> Vec<Vec<String>> {
                calls_of(&env.fake, "sandbox_exec")
                    .iter()
                    .filter(|a| a["wait_secs"] == 0)
                    .map(|a| strs(&a["argv"]))
                    .filter(|a| matches!(cmd(a), Cmd::Agent(_)))
                    .collect()
            }

            fn cost_note(turns: u32, cost: &str) -> String {
                format!("comment: runner: agent: {turns} turns, ~${cost} (estimate)")
            }

            #[tokio::test(start_paused = true)]
            async fn a_step_run_again_after_an_answer_saves_a_second_file() {
                let env = qenv(1, &[], vec![asks(Q, 0.4, Some("s-1"))], Jobs::default());
                let id = queued(&env, Priority::Normal, Context::Personal);
                env.runner.tick().await;
                asked(&env, &id, "Which database?").await;
                env.runner.answer(&id, "sqlite").await.unwrap();
                env.runner.wait_idle().await;
                let home = env.dir.path().join(TRANSCRIPTS_HOME);
                let runs = Transcripts::new(&home).runs(&id);
                assert_eq!(runs.len(), 1, "{runs:?}");
                let agent: Vec<_> = runs[0].steps.iter().filter(|s| s.name == "agent").collect();
                assert_eq!(agent.len(), 2, "{:?}", runs[0].steps);
                assert_ne!(agent[0].file, agent[1].file);
                assert_ne!(agent[0].job, agent[1].job);
            }

            #[tokio::test(start_paused = true)]
            async fn a_question_moves_the_ticket_to_needs_you_and_frees_the_slot() {
                let env = qenv(1, &[], vec![asks(Q, 0.4, Some("s-1"))], Jobs::default());
                let a = queued(&env, Priority::Normal, Context::Personal);
                env.runner.tick().await;
                asked(&env, &a, "Which database?").await;
                let t = ticket(&env, &a);
                let q = t.question.clone().unwrap();
                assert_eq!(q.step, "agent");
                assert_eq!(q.choices, ["sqlite", "postgres"]);
                assert_eq!(notes(&t, "asks:"), ["agent asks: Which database?"]);
                let rec = env.state.get(&a).expect("record while waiting");
                let x = rec.asked.clone().expect("asked on the record");
                assert_eq!(rec.stage, "agent");
                assert_eq!(rec.job.as_deref(), Some(x.job.as_str()));
                assert_eq!(x.session_id, "s-1");
                assert_eq!(x.text, "Which database?");
                assert_eq!(x.answer, None);
                assert_eq!(x.session_cost_usd, 0.4);
                sleep(3 * SLOW).await;
                let steps = env.status.steps();
                assert_eq!(steps[0].1.question.as_deref(), Some("Which database?"));
                // The slot is free: another ticket runs to the end meanwhile.
                let b = queued(&env, Priority::Normal, Context::Personal);
                env.runner.tick().await;
                until("b ran", || ticket(&env, &b).status == Status::InReview).await;
                assert_eq!(ticket(&env, &a).status, Status::NeedsYou);
                end_wait(&env, &a).await;
            }

            #[tokio::test(start_paused = true)]
            async fn an_answer_resumes_the_same_step_with_the_session() {
                const ANSWERED: &str = "The owner answered your question: sqlite";
                let jobs = Jobs::default();
                // The resumed job runs until the runner ends it.
                let reading = Out {
                    code: 0,
                    out: format!("slow:1000\n{}", replay(ANSWERED)),
                    result: true,
                };
                let env = qenv(
                    1,
                    &[],
                    vec![asks(Q, 0.4, Some("s-1")), reading],
                    jobs.clone(),
                );
                let id = queued(&env, Priority::Normal, Context::Personal);
                env.runner.tick().await;
                asked(&env, &id, "Which database?").await;
                let before: std::collections::HashSet<String> =
                    jobs.lock().unwrap().keys().cloned().collect();
                let t = env.runner.answer(&id, "sqlite").await.unwrap();
                assert_eq!(t.status, Status::Working);
                assert_eq!(t.question, None);
                // Once the resumed job's first line is replayed, a message to it is taken.
                let resumed = || {
                    env.status
                        .step_of(&id)
                        .and_then(|p| p.job)
                        .filter(|j| !before.contains(j))
                };
                let reads = |j: &str| {
                    calls_of(&env.fake, "job_output")
                        .iter()
                        .filter(|a| a["job"] == j)
                        .count()
                };
                until("the resumed job is read", || {
                    resumed().is_some_and(|j| reads(&j) >= 2)
                })
                .await;
                // The resumed step's first line is the owner's answer.
                assert_eq!(
                    env.status.step_of(&id).map(|p| p.first_line),
                    Some(millhouse::live::FirstLine::Owner)
                );
                env.runner
                    .message(&id, say("also add tests"))
                    .await
                    .unwrap();
                let job = resumed().unwrap();
                let read_all = format!(
                    "slow:1000\n{}{}{}\n",
                    replay(ANSWERED),
                    replay("also add tests"),
                    report(3, 0.1, "done")
                );
                jobs.lock().unwrap().insert(job, (0, read_all));
                env.runner.wait_idle().await;
                let t = ticket(&env, &id);
                assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
                assert!(
                    t.history
                        .iter()
                        .any(|h| h.actor == "owner" && h.text == "answered: sqlite"),
                    "{:#?}",
                    t.history
                );
                let a = agent_argvs(&env);
                assert_eq!(a.len(), 2);
                assert_eq!(a[1], answer_argv(&a[0], "s-1", "sqlite").unwrap());
                let first: Value = serde_json::from_str(&a[1][8]).unwrap();
                assert_eq!(first["message"]["content"], ANSWERED);
                assert!(
                    t.history
                        .iter()
                        .all(|h| !h.text.contains("message to the agent")),
                    "{:#?}",
                    t.history
                );
                let c = cmds(&env);
                assert_eq!(c.iter().filter(|c| **c == Cmd::Prepare).count(), 1);
                assert!(env.state.all().is_empty());
                assert!(env.status.steps().is_empty());
            }

            #[tokio::test(start_paused = true)]
            async fn only_the_resumed_calls_own_cost_is_added_to_the_run_total() {
                let slot: Arc<Mutex<Option<RunnerState>>> = Arc::default();
                let seen: Arc<Mutex<Vec<f64>>> = Arc::default();
                let (sl, se) = (slot.clone(), seen.clone());
                let env = budget_sim(
                    1,
                    PERSONAL,
                    &[],
                    RunnerStatus::default(),
                    Jobs::default(),
                    ask_calls(vec![asks(Q, 0.40, Some("s-1")), finishes(0.51)]),
                    move |_, tool, args| {
                        if tool == "sandbox_exec" && reads_result(&args["argv"]) {
                            let state = sl.lock().unwrap().clone().unwrap();
                            let spent = state.all()[0].plan.clone().unwrap().spent_usd;
                            se.lock().unwrap().push(spent);
                        }
                        false
                    },
                );
                *slot.lock().unwrap() = Some(env.state.clone());
                let id = queued(&env, Priority::Normal, Context::Personal);
                env.runner.tick().await;
                asked(&env, &id, "Which database?").await;
                env.runner.answer(&id, "sqlite").await.unwrap();
                env.runner.wait_idle().await;
                let t = ticket(&env, &id);
                assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
                assert_eq!(
                    notes(&t, " turns, ~$"),
                    [cost_note(2, "0.40"), cost_note(3, "0.11")]
                );
                let last = *seen.lock().unwrap().last().unwrap();
                assert!((last - 0.51).abs() < 1e-9, "{last}");
            }

            #[test]
            fn a_restart_while_the_resumed_job_runs_still_subtracts_the_session_cost() {
                let jobs = Jobs::default();
                let slow = Out {
                    code: 0,
                    out: format!("slow:30\n{}", report(3, 0.51, "done")),
                    result: true,
                };
                let env = qenv(1, &[], vec![asks(Q, 0.4, Some("s-1")), slow], jobs.clone());
                let id = queued(&env, Priority::Normal, Context::Personal);
                let first = paused_runtime();
                first.block_on(async {
                    env.runner.tick().await;
                    asked(&env, &id, "Which database?").await;
                    env.runner.answer(&id, "sqlite").await.unwrap();
                    until("the resumed job", || {
                        env.state.get(&id).is_some_and(|r| {
                            r.job.is_some()
                                && r.asked
                                    .as_ref()
                                    .is_some_and(|a| r.job.as_deref() != Some(a.job.as_str()))
                        })
                    })
                    .await;
                    sleep(3 * SLOW).await;
                });
                first.shutdown_background();
                rearm(&jobs);
                let rec = env.state.get(&id).unwrap();
                assert_eq!(
                    rec.asked.as_ref().unwrap().answer.as_deref(),
                    Some("sqlite")
                );
                paused_runtime().block_on(async {
                    let starts = Starts::default();
                    let env2 =
                        restarted_with(&env, jobs, SLOW, claude_calls(vec![], starts.clone()));
                    env2.runner.resume().await;
                    env2.runner.wait_idle().await;
                    let t = ticket(&env2, &id);
                    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
                    assert_eq!(
                        calls_of(&env2.fake, "job_status")[0]["job"],
                        json!(rec.job.clone().unwrap())
                    );
                    assert!(starts.lock().unwrap().is_empty(), "no job started again");
                    assert_eq!(
                        notes(&t, " turns, ~$"),
                        [cost_note(2, "0.40"), cost_note(3, "0.11")]
                    );
                    assert!(env2.state.all().is_empty());
                });
            }

            #[tokio::test(start_paused = true)]
            async fn a_second_question_in_the_same_run_works() {
                let outs = vec![
                    asks(Q, 0.4, Some("s-1")),
                    asks(Q2, 0.6, Some("s-1")),
                    finishes(0.7),
                ];
                let env = qenv(1, &[], outs, Jobs::default());
                let id = queued(&env, Priority::Normal, Context::Personal);
                env.runner.tick().await;
                asked(&env, &id, "Which database?").await;
                env.runner.answer(&id, "sqlite").await.unwrap();
                asked(&env, &id, "Which port?").await;
                let rec = env.state.get(&id).unwrap();
                let x = rec.asked.clone().unwrap();
                assert_eq!(rec.job.as_deref(), Some(x.job.as_str()));
                assert_eq!((x.answer, x.session_cost_usd), (None, 0.6));
                env.runner.answer(&id, "8080").await.unwrap();
                env.runner.wait_idle().await;
                let t = ticket(&env, &id);
                assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
                let a = agent_argvs(&env);
                assert_eq!(a.len(), 3);
                assert_eq!(a[2], answer_argv(&a[0], "s-1", "8080").unwrap());
                assert_eq!(a[2].iter().filter(|x| *x == "--resume").count(), 1);
                assert_eq!(notes(&t, "asks:").len(), 2);
                assert_eq!(
                    notes(&t, " turns, ~$"),
                    [
                        cost_note(2, "0.40"),
                        cost_note(2, "0.20"),
                        cost_note(3, "0.10")
                    ]
                );
            }

            #[tokio::test(start_paused = true)]
            async fn a_result_beats_a_stray_question() {
                let both = Out {
                    code: 0,
                    out: format!("question:{Q}\n{}", report(3, 0.2, "done")),
                    result: true,
                };
                let env = qenv(1, &[], vec![both], Jobs::default());
                let id = queued(&env, Priority::Normal, Context::Personal);
                run_once(&env).await;
                let t = ticket(&env, &id);
                assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
                assert_eq!(
                    notes(&t, "question ignored"),
                    [
                        "comment: runner: agent left a question but finished; question ignored: Which database?"
                    ]
                );
                assert!(notes(&t, "asks:").is_empty());
            }

            #[tokio::test(start_paused = true)]
            async fn an_unreadable_question_is_a_roadblock() {
                let bad = Out {
                    code: 0,
                    out: format!("question:not json\n{}", report(3, 0.2, "?")),
                    result: false,
                };
                let env = qenv(1, &[], vec![bad], Jobs::default());
                let id = queued(&env, Priority::Normal, Context::Personal);
                run_once(&env).await;
                assert_eq!(
                    blocked_reason(&ticket(&env, &id)),
                    "asked a question the runner could not read"
                );
                assert!(env.state.all().is_empty());
            }

            #[tokio::test(start_paused = true)]
            async fn the_retry_after_an_unreadable_question_is_told_why() {
                let bad = Out {
                    code: 0,
                    out: format!("question:not json\n{}", report(3, 0.2, "?")),
                    result: false,
                };
                let env = qenv(1, &[("base.toml", CARGO_TEST)], vec![bad], Jobs::default());
                let id = queued(&env, Priority::Normal, Context::Personal);
                run_once(&env).await;
                let t = ticket(&env, &id);
                assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
                assert_eq!(
                    notes(&t, ROADBLOCK),
                    [
                        "comment: runner: try 1 hit a roadblock: asked a question the runner could not read"
                    ]
                );
                let a = agents(&cmds(&env));
                assert_eq!(a.len(), 2, "{a:?}");
                assert!(
                    a[1].contains(
                        "asked a question the runner could not read: question file is not valid JSON"
                    ),
                    "{}",
                    a[1]
                );
            }

            #[tokio::test(start_paused = true)]
            async fn a_question_without_session_id_is_a_roadblock() {
                let env = qenv(1, &[], vec![asks(Q, 0.4, None)], Jobs::default());
                let id = queued(&env, Priority::Normal, Context::Personal);
                run_once(&env).await;
                let t = ticket(&env, &id);
                assert_eq!(
                    blocked_reason(&t),
                    "asked a question, but its report has no session id"
                );
                assert!(notes(&t, "asks:").is_empty());
            }

            #[tokio::test(start_paused = true)]
            async fn moving_the_ticket_out_of_needs_you_cancels_the_run() {
                let env = qenv(1, &[], vec![asks(Q, 0.4, Some("s-1"))], Jobs::default());
                let id = queued(&env, Priority::Normal, Context::Personal);
                env.runner.tick().await;
                asked(&env, &id, "Which database?").await;
                let t0 = Instant::now();
                end_wait(&env, &id).await;
                assert!(t0.elapsed() < SLACK, "{:?}", t0.elapsed());
                let t = ticket(&env, &id);
                assert_eq!(t.status, Status::Backlog, "{:#?}", t.history);
                assert_eq!(t.question, None);
                assert_eq!(
                    t.history.last().unwrap().text,
                    format!("comment: {CANCELLED_NOTE}")
                );
                assert_eq!(agent_argvs(&env).len(), 1);
                assert!(calls_of(&env.fake, "job_cancel").is_empty());
                assert!(env.state.all().is_empty());
                assert!(env.status.steps().is_empty());
            }

            /// A first process that runs ticket `id` until it asks, then goes away.
            fn ask_then_stop(env: &Env<Sim>, id: &str) {
                let first = paused_runtime();
                first.block_on(async {
                    env.runner.tick().await;
                    asked(env, id, "Which database?").await;
                    sleep(3 * SLOW).await;
                });
                first.shutdown_background();
            }

            #[test]
            fn a_restart_while_waiting_waits_again_and_starts_no_job() {
                let jobs = Jobs::default();
                let env = qenv(1, &[], vec![asks(Q, 0.4, Some("s-1"))], jobs.clone());
                let id = queued(&env, Priority::Normal, Context::Personal);
                ask_then_stop(&env, &id);
                let first = agent_argvs(&env);
                paused_runtime().block_on(async {
                    let env2 = restarted_with(&env, jobs, SLOW, ask_calls(vec![]));
                    env2.runner.resume().await;
                    sleep(MIN).await;
                    assert_eq!(ticket(&env2, &id).status, Status::NeedsYou);
                    assert!(env2.fake.calls().is_empty(), "{:?}", env2.fake.calls());
                    let steps = env2.status.steps();
                    assert_eq!(steps[0].1.question.as_deref(), Some("Which database?"));
                    // It holds no slot: another ticket runs meanwhile.
                    let b = queued(&env2, Priority::Normal, Context::Personal);
                    env2.runner.tick().await;
                    until("b ran", || ticket(&env2, &b).status == Status::InReview).await;
                    env2.runner.answer(&id, "sqlite").await.unwrap();
                    env2.runner.wait_idle().await;
                    let t = ticket(&env2, &id);
                    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
                    let resumed = answer_argv(&first[0], "s-1", "sqlite").unwrap();
                    let a = agent_argvs(&env2);
                    assert_eq!(a.iter().filter(|a| **a == resumed).count(), 1, "{a:?}");
                    assert_eq!(notes(&t, "asks:").len(), 1);
                });
            }

            #[test]
            fn a_restart_after_the_answer_starts_the_resumed_job_once() {
                let jobs = Jobs::default();
                let env = qenv(1, &[], vec![asks(Q, 0.4, Some("s-1"))], jobs.clone());
                let id = queued(&env, Priority::Normal, Context::Personal);
                ask_then_stop(&env, &id);
                let first = agent_argvs(&env);
                // Answered while no run follows the ticket (the process is gone).
                paused_runtime()
                    .block_on(env.runner.answer(&id, "sqlite"))
                    .unwrap();
                paused_runtime().block_on(async {
                    let env2 = restarted_with(&env, jobs, SLOW, ask_calls(vec![]));
                    env2.runner.resume().await;
                    env2.runner.wait_idle().await;
                    let t = ticket(&env2, &id);
                    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
                    assert_eq!(
                        agent_argvs(&env2),
                        [answer_argv(&first[0], "s-1", "sqlite").unwrap()]
                    );
                    assert!(env2.state.all().is_empty());
                });
            }

            #[test]
            fn a_restart_during_the_resumed_start_blocks_like_any_lost_start() {
                let jobs = Jobs::default();
                let env = qenv(1, &[], vec![asks(Q, 0.4, Some("s-1"))], jobs.clone());
                let id = queued(&env, Priority::Normal, Context::Personal);
                ask_then_stop(&env, &id);
                // The record as it is while the resumed job's start request is out.
                let mut rec = env.state.get(&id).unwrap();
                rec.job = None;
                rec.asked.as_mut().unwrap().answer = Some("sqlite".into());
                env.state.put(rec).unwrap();
                env.store.answer_if(&id, "sqlite", "owner").unwrap();
                paused_runtime().block_on(async {
                    let env2 = restarted_with(&env, jobs, SLOW, ask_calls(vec![]));
                    env2.runner.resume().await;
                    env2.runner.wait_idle().await;
                    assert_eq!(blocked_reason(&ticket(&env2, &id)), lost_contact("agent"));
                    assert!(agent_argvs(&env2).is_empty());
                    assert!(env2.state.all().is_empty());
                });
            }

            #[tokio::test(start_paused = true)]
            async fn a_lost_session_is_a_roadblock_with_question_and_answer() {
                let gone = failed_report(
                    "error_during_execution",
                    0,
                    0.0,
                    "No conversation found with session ID: s-1",
                );
                let cases = [
                    Out {
                        code: 1,
                        out: gone,
                        result: false,
                    },
                    // osh refuses to start it: the sandbox is gone.
                    Out {
                        code: 999,
                        out: "no such sandbox".into(),
                        result: false,
                    },
                ];
                for lost in cases {
                    let outs = vec![asks(Q, 0.4, Some("s-1")), lost];
                    let env = qenv(1, &[("base.toml", CARGO_TEST)], outs, Jobs::default());
                    let id = queued(&env, Priority::Normal, Context::Personal);
                    env.runner.tick().await;
                    asked(&env, &id, "Which database?").await;
                    env.runner.answer(&id, "sqlite").await.unwrap();
                    env.runner.wait_idle().await;
                    let t = ticket(&env, &id);
                    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
                    assert_eq!(
                        notes(&t, ROADBLOCK),
                        [format!("comment: runner: try 1 hit a roadblock: {LOST}")]
                    );
                    let a = agents(&cmds(&env));
                    assert_eq!(a.len(), 3, "{a:?}");
                    assert!(
                        a[2].contains("question: Which database? / answer: sqlite"),
                        "{}",
                        a[2]
                    );
                    assert!(!a[2].contains("--resume"));
                }
            }

            #[tokio::test(start_paused = true)]
            async fn a_lost_session_in_a_before_step_blocks_at_once() {
                let gone = failed_report("error_during_execution", 0, 0.0, "No conversation");
                let outs = vec![
                    asks(Q, 0.4, Some("s-1")),
                    Out {
                        code: 1,
                        out: gone,
                        result: false,
                    },
                ];
                let files = [(
                    "base.toml",
                    "[[before]]\ninstruction = \"Check the setup.\"\n[roadblock]\nattempts = 2\n",
                )];
                let env = qenv(1, &files, outs, Jobs::default());
                let id = queued(&env, Priority::Normal, Context::Personal);
                env.runner.tick().await;
                asked(&env, &id, "Which database?").await;
                env.runner.answer(&id, "sqlite").await.unwrap();
                env.runner.wait_idle().await;
                let t = ticket(&env, &id);
                assert_eq!(blocked_reason(&t), LOST, "{:#?}", t.history);
                assert!(agents(&cmds(&env)).is_empty());
                assert!(notes(&t, ROADBLOCK).is_empty(), "{:#?}", t.history);
                assert!(env.state.all().is_empty());
            }

            #[test]
            fn a_question_from_a_plan_saved_before_questions_is_ignored() {
                let jobs = Jobs::default();
                let mut slow = asks(Q, 0.4, Some("s-1"));
                slow.out = slow.out.replacen('\n', "\nslow:30\n", 1);
                let env = qenv(1, &[("base.toml", CARGO_TEST)], vec![slow], jobs.clone());
                let id = queued(&env, Priority::Normal, Context::Personal);
                let first = paused_runtime();
                first.block_on(async {
                    env.runner.tick().await;
                    until("the agent job", || {
                        env.state
                            .get(&id)
                            .is_some_and(|r| r.stage == "agent" && r.job.is_some())
                    })
                    .await;
                    sleep(3 * SLOW).await;
                });
                first.shutdown_background();
                rearm(&jobs);
                // The record as a runner from before questions saved it.
                let mut rec = env.state.get(&id).unwrap();
                rec.plan.as_mut().unwrap().hooks = false;
                env.state.put(rec).unwrap();
                paused_runtime().block_on(async {
                    let env2 = restarted_with(&env, jobs, SLOW, ask_calls(vec![]));
                    env2.runner.resume().await;
                    let idle = tokio::time::timeout(10 * MIN, env2.runner.wait_idle()).await;
                    let t = ticket(&env2, &id);
                    assert!(idle.is_ok(), "{:#?}", t.history);
                    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
                    assert!(notes(&t, "asks:").is_empty(), "{:#?}", t.history);
                    let r = notes(&t, ROADBLOCK);
                    assert_eq!(r.len(), 1, "{:#?}", t.history);
                    assert!(!r[0].contains("question"), "{}", r[0]);
                    let a = agent_argvs(&env2);
                    assert_eq!(a.len(), 1, "{a:?}");
                    assert!(!a[0].iter().any(|x| x == "--settings"), "{:?}", a[0]);
                    assert!(!a[0][9].contains("question.json"));
                });
            }

            #[test]
            fn a_restart_before_the_question_reaches_the_ticket_asks_it() {
                let jobs = Jobs::default();
                let env = qenv(1, &[], vec![asks(Q, 0.4, Some("s-1"))], jobs.clone());
                let a = queued(&env, Priority::Normal, Context::Personal);
                ask_then_stop(&env, &a);
                // Ticket `b` as a restart leaves it between saving the asking record and
                // putting the question on the ticket: `working`, with a waiting record.
                let b = working_with_record(&env, None, None);
                let mut rec = env.state.get(&a).unwrap();
                env.state.remove(&a).unwrap();
                env.store
                    .set_status(&a, Status::Backlog, None, "owner")
                    .unwrap();
                rec.ticket = b.clone();
                rec.sandbox = sandbox_of(&b);
                env.state.put(rec).unwrap();
                paused_runtime().block_on(async {
                    let env2 = restarted_with(&env, jobs, SLOW, ask_calls(vec![]));
                    env2.runner.resume().await;
                    asked(&env2, &b, "Which database?").await;
                    sleep(3 * SLOW).await;
                    let t = ticket(&env2, &b);
                    assert_eq!(t.status, Status::NeedsYou);
                    assert_eq!(t.question.as_ref().unwrap().choices, ["sqlite", "postgres"]);
                    assert_eq!(notes(&t, "asks:"), ["agent asks: Which database?"]);
                    assert!(env2.fake.calls().is_empty(), "{:?}", env2.fake.calls());
                    end_wait(&env2, &b).await;
                });
            }

            #[test]
            fn an_answer_lost_before_a_restart_is_dropped_and_can_be_given_again() {
                let jobs = Jobs::default();
                let env = qenv(1, &[], vec![asks(Q, 0.4, Some("s-1"))], jobs.clone());
                let id = queued(&env, Priority::Normal, Context::Personal);
                ask_then_stop(&env, &id);
                let first = agent_argvs(&env);
                // The answer reached the record but not the ticket.
                let mut rec = env.state.get(&id).unwrap();
                rec.asked.as_mut().unwrap().answer = Some("sqlite".into());
                env.state.put(rec).unwrap();
                paused_runtime().block_on(async {
                    let env2 = restarted_with(&env, jobs, SLOW, ask_calls(vec![]));
                    env2.runner.resume().await;
                    sleep(3 * SLOW).await;
                    assert_eq!(ticket(&env2, &id).status, Status::NeedsYou);
                    let rec = env2.state.get(&id).unwrap();
                    assert_eq!(rec.asked.as_ref().unwrap().answer, None);
                    assert!(env2.fake.calls().is_empty(), "{:?}", env2.fake.calls());
                    env2.runner.answer(&id, "postgres").await.unwrap();
                    env2.runner.wait_idle().await;
                    let t = ticket(&env2, &id);
                    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
                    assert_eq!(
                        agent_argvs(&env2),
                        [answer_argv(&first[0], "s-1", "postgres").unwrap()]
                    );
                });
            }

            #[tokio::test(start_paused = true)]
            async fn answer_is_refused_without_a_waiting_run() {
                let env = qenv(1, &[], vec![asks(Q, 0.4, Some("s-1"))], Jobs::default());
                let id = queued(&env, Priority::Normal, Context::Personal);
                let r = &env.runner;
                assert_eq!(
                    r.answer(&id, "x").await.unwrap_err(),
                    AnswerError::NotWaiting
                );
                assert_eq!(r.answer(&id, " \n").await.unwrap_err(), AnswerError::Empty);
                let long = "a".repeat(4001);
                assert_eq!(
                    r.answer(&id, &long).await.unwrap_err(),
                    AnswerError::TooLong
                );
                r.tick().await;
                asked(&env, &id, "Which database?").await;
                // A waiting ticket whose run has no record.
                let rec = env.state.get(&id).unwrap();
                env.state.remove(&id).unwrap();
                assert_eq!(r.answer(&id, "x").await.unwrap_err(), AnswerError::NoRun);
                assert_eq!(ticket(&env, &id).status, Status::NeedsYou);
                env.state.put(rec).unwrap();
                let max = "é".repeat(4000);
                r.answer(&id, &max).await.unwrap();
                assert_eq!(
                    r.answer(&id, "again").await.unwrap_err(),
                    AnswerError::NotWaiting
                );
                r.wait_idle().await;
                assert_eq!(ticket(&env, &id).status, Status::InReview);
            }

            #[tokio::test(start_paused = true)]
            async fn an_answer_the_ticket_refuses_is_never_used() {
                let env = qenv(1, &[], vec![asks(Q, 0.4, Some("s-1"))], Jobs::default());
                let id = queued(&env, Priority::Normal, Context::Personal);
                env.runner.tick().await;
                asked(&env, &id, "Which database?").await;
                let waiting = env.state.get(&id).unwrap();
                // The owner moves the ticket by hand just before the answer reaches it: the
                // answer is saved on the record, then refused by the ticket.
                env.store
                    .set_status(&id, Status::Working, None, "owner")
                    .unwrap();
                assert_eq!(
                    env.runner.answer(&id, "sqlite").await.unwrap_err(),
                    AnswerError::NotWaiting
                );
                assert_eq!(env.state.get(&id), Some(waiting.clone()));
                // The run asks again instead of resuming with the refused answer.
                asked(&env, &id, "Which database?").await;
                sleep(3 * SLOW).await;
                assert_eq!(agent_argvs(&env).len(), 1);
                assert_eq!(env.state.get(&id), Some(waiting));
                let t = ticket(&env, &id);
                assert_eq!(notes(&t, "asks:").len(), 2, "{:#?}", t.history);
                assert!(!t.history.iter().any(|h| h.text.starts_with("answered:")));
                env.runner.answer(&id, "postgres").await.unwrap();
                env.runner.wait_idle().await;
                assert_eq!(ticket(&env, &id).status, Status::InReview);
                let a = agent_argvs(&env);
                assert_eq!(a.len(), 2);
                assert_eq!(a[1], answer_argv(&a[0], "s-1", "postgres").unwrap());
            }

            #[tokio::test(start_paused = true)]
            async fn a_usage_limit_hit_wins_over_a_question() {
                let hit = Out {
                    code: 1,
                    out: format!("question:{Q}\n{}", limit_hit().1),
                    result: false,
                };
                let env = qenv(1, &[], vec![hit], Jobs::default());
                let id = queued(&env, Priority::Normal, Context::Personal);
                env.runner.tick().await;
                sleep(5 * MIN).await;
                let t = ticket(&env, &id);
                assert_eq!(t.status, Status::Working, "{:#?}", t.history);
                assert_eq!(notes(&t, LIMIT_NOTE).len(), 1);
                env.runner.wait_idle().await;
                let t = ticket(&env, &id);
                assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
                assert!(notes(&t, "asks:").is_empty(), "{:#?}", t.history);
                let a = agent_argvs(&env);
                assert_eq!(a.len(), 2);
                assert_eq!(a[0], a[1], "the same prompt again");
            }

            #[tokio::test(start_paused = true)]
            async fn a_usage_limit_hit_on_the_resumed_job_reruns_the_resumed_job() {
                let hit = Out {
                    code: 1,
                    out: limit_hit().1,
                    result: false,
                };
                let env = qenv(
                    1,
                    &[],
                    vec![asks(Q, 0.4, Some("s-1")), hit],
                    Jobs::default(),
                );
                let id = queued(&env, Priority::Normal, Context::Personal);
                env.runner.tick().await;
                asked(&env, &id, "Which database?").await;
                env.runner.answer(&id, "sqlite").await.unwrap();
                env.runner.wait_idle().await;
                let t = ticket(&env, &id);
                assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
                assert_eq!(notes(&t, LIMIT_NOTE).len(), 1);
                let a = agent_argvs(&env);
                assert_eq!(a.len(), 3);
                let resumed = answer_argv(&a[0], "s-1", "sqlite").unwrap();
                assert_eq!((&a[1], &a[2]), (&resumed, &resumed));
            }

            #[tokio::test(start_paused = true)]
            async fn needs_you_tickets_are_not_claimed() {
                let jobs = Jobs::default();
                let env = qenv(2, &[], vec![asks(Q, 0.4, Some("s-1"))], jobs.clone());
                let id = queued(&env, Priority::Normal, Context::Personal);
                env.runner.tick().await;
                asked(&env, &id, "Which database?").await;
                for _ in 0..3 {
                    env.runner.tick().await;
                    sleep(SLOW).await;
                }
                // A runner that does not know the run (none resumed) leaves it alone too.
                let other = restarted_with(&env, jobs, SLOW, ask_calls(vec![]));
                other.runner.tick().await;
                other.runner.wait_idle().await;
                assert!(other.fake.calls().is_empty(), "{:?}", other.fake.calls());
                assert_eq!(ticket(&env, &id).status, Status::NeedsYou);
                assert_eq!(cmds(&env).iter().filter(|c| **c == Cmd::Prepare).count(), 1);
                end_wait(&env, &id).await;
            }
        }
    }

    /// The README's example `after` steps: an instruction, then a skill.
    const README_AFTER: &str = "[[after]]\ninstruction = \"Check that README.md still describes the change.\"\n\n[[after]]\nskill = \"pre-pr\"\n";

    /// The agent reports session `s-agent`, each instruction or skill step its own `s-skill`.
    fn agent_and_skill_sessions(c: &Cmd) -> (i64, String) {
        match c {
            Cmd::Agent(_) => (0, result_in_session("s-agent")),
            Cmd::Claude(_) => (0, result_in_session("s-skill")),
            c => passing(Count::default())(c),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn the_kept_session_is_the_agents_not_an_after_steps() {
        let env = sim(&[("base.toml", README_AFTER)], agent_and_skill_sessions);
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
        let kept = env.state.ticket(&id).session.unwrap();
        assert_eq!((kept.id.as_str(), kept.step.as_str()), ("s-agent", "agent"));
        // A follow-up resumes the agent's session, and its own `after` steps leave it.
        assert_eq!(
            env.runner.message(&id, say("fix the typo")).await,
            Ok(Sent::Started)
        );
        run_once(&env).await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        let resumed: Vec<String> = calls_of(&env.fake, "sandbox_exec")
            .iter()
            .map(|a| strs(&a["argv"]))
            .filter_map(|a| {
                let at = a.iter().position(|x| x == "--resume")?;
                Some(a[at + 1].clone())
            })
            .collect();
        assert_eq!(resumed, vec!["s-agent"]);
        let kept = env.state.ticket(&id).session.unwrap();
        assert_eq!(
            (kept.id.as_str(), kept.step.as_str()),
            ("s-agent", "follow-up")
        );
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
            job("j-agent"),
            result_file(DONE),
            Ok(listing(lines)),
            job("j-shot"),
        ],
    );
    fake.script("job_status", vec![running(), exited(0)]);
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
    assert_eq!(execs.len(), 5, "{execs:#?}");
    let shots = files(&id).screenshots();
    assert_eq!(execs[3]["argv"][4], json!(shots));
    assert_eq!(execs[3]["wait_secs"], 30);
    let read = &execs[4]["argv"];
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
    // Listing plus 19 reads, after prepare, agent and the result read.
    assert_eq!(calls_of(&env.fake, "sandbox_exec").len(), 3 + 1 + 19);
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
    assert!(calls_of(&env.fake, "job_output").is_empty());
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
            job("j-agent"),
            result_file(DONE),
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

/// A queued ticket of `project` with `tags`.
fn queued_project<T: OshTransport>(
    env: &Env<T>,
    project: &str,
    context: Context,
    tags: &[&str],
) -> String {
    let t = env
        .store
        .create(
            NewTicket {
                title: "Set up".into(),
                project: project.into(),
                context,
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
    let id = queued_project(&env, "foo", Context::Personal, &[]);
    script_run(&env.fake, result_file(DONE));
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
    let id = queued_project(&env, "foo", Context::Personal, &[]);
    script_run(&env.fake, result_file(DONE));
    run_once(&env).await;
    assert_eq!(ticket(&env, &id).status, Status::InReview);
    let (spec, argv) = cloned_urls(&env.fake);
    assert_eq!(spec, "https://example.com/foo.git");
    assert_eq!(argv, "https://example.com/foo.git");
}

#[tokio::test]
async fn ticket_context_wins_over_the_project_file() {
    let work = "[contexts.work]\nrepo_url_template = \"https://work.example.com/{project}.git\"\ntoken_env_var = \"WORK_TOKEN\"\n";
    let env = setup_with(1, &format!("{PERSONAL}{work}"));
    project_file(&env, "foo", &format!("context = \"work\"\n{CREATED}"));
    let id = queued_project(&env, "foo", Context::Personal, &[]);
    script_run(&env.fake, result_file(DONE));
    run_once(&env).await;
    assert_eq!(ticket(&env, &id).status, Status::InReview);
    let spec = &calls_of(&env.fake, "sandbox_apply")[0]["spec"];
    assert_eq!(spec["name"], json!("mh-p-foo"));
    assert_eq!(
        spec["repo"],
        json!({"url": "https://example.com/foo.git", "env_var": "MILLHOUSE_GITHUB_TOKEN"})
    );
}

#[tokio::test]
async fn project_with_path_chars_uses_the_template() {
    let env = setup(1);
    // `<dir>/projects/../x.toml`: never read.
    std::fs::write(
        env.dir.path().join("x.toml"),
        format!("context = \"personal\"\nrepo_url = \"https://evil.example.com/x.git\"\n{CREATED}"),
    )
    .unwrap();
    std::fs::create_dir_all(env.dir.path().join("projects")).unwrap();
    let id = queued_project(&env, "../x", Context::Personal, &[]);
    script_run(&env.fake, result_file(DONE));
    run_once(&env).await;
    assert_eq!(ticket(&env, &id).status, Status::InReview);
    let (spec, argv) = cloned_urls(&env.fake);
    assert_eq!(spec, "https://example.com/../x.git");
    assert_eq!(argv, "https://example.com/../x.git");
}

#[tokio::test]
async fn broken_project_file_blocks_the_run() {
    let env = setup(1);
    project_file(&env, "foo", "nope");
    let id = queued_project(&env, "foo", Context::Personal, &[]);
    run_once(&env).await;
    let r = blocked_reason(&ticket(&env, &id));
    assert!(r.starts_with("project foo: "), "{r}");
    assert!(calls_of(&env.fake, "sandbox_apply").is_empty());
}

#[tokio::test]
async fn setup_ticket_prepare_failure_gets_the_token_hint() {
    let env = setup(1);
    let id = queued_project(&env, "foo", Context::Personal, &[SETUP_TAG]);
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
    let id = queued_project(&env, "foo", Context::Personal, &[]);
    script_failed_prepare(&env.fake, exited(128), "fatal: repository not found");
    run_once(&env).await;
    let r = blocked_reason(&ticket(&env, &id));
    assert!(r.contains("fatal: repository not found"), "{r}");
    assert!(!r.contains("personal-access-tokens"), "{r}");
}

#[tokio::test]
async fn setup_hint_survives_a_long_prepare_output() {
    let env = setup(1);
    let id = queued_project(&env, "foo", Context::Personal, &[SETUP_TAG]);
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
    let id = queued_project(&env, "foo", Context::Personal, &[SETUP_TAG]);
    env.store
        .set_status(&id, Status::Working, Some("runner: started"), "runner")
        .unwrap();
    env.state
        .put(RunRecord {
            ticket: id.clone(),
            sandbox: sandbox_of(&id),
            stage: "prepare".into(),
            job: Some("j-prepare".into()),
            plan: None,
            asked: None,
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
    let id = queued_project(&env, "foo", Context::Personal, &[]);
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
    script_run(&env.fake, result_file(DONE));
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
            format!("/sandbox/tickets/{id}"),
            id
        ])
    );
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::Done);
    assert_eq!(cleaned_lines(&t), ["comment: runner: cleaned up"]);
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
    script_run(&env.fake, result_file(DONE));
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
    let mine = share_of(&env, "mh-p-app").join(&id);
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
                context: Context::Personal,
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
    let mine = share.join(&id);
    std::fs::create_dir_all(&mine).unwrap();
    std::fs::write(mine.join("a.txt"), "x").unwrap();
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
    std::os::unix::fs::symlink(&outside, share.join(&id2)).unwrap();
    sandbox_present(&env);
    cleanup_replies(&env, cleanup_ok());
    run_once(&env).await;
    assert!(std::fs::symlink_metadata(share.join(&id2)).is_err());
    assert!(outside.join("keep.txt").exists());
}

#[tokio::test]
async fn permanent_failure_is_noted_once_and_not_retried() {
    let env = setup(1);
    let id = done_ticket(&env).await;
    let mine = share_of(&env, "mh-p-app").join(&id);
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
    let mine = share_of(&env, "mh-p-app").join(&id);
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

/// A `done` ticket the runner once claimed, with no project: nothing to clean.
fn write_done_without_project(env: &Env, id: &str) {
    let text = String::from(
        "+++\ntitle = \"x\"\nstatus = \"done\"\n\n[[history]]\nat = \"2026-01-01T00:00:00Z\"\nactor = \"runner\"\ntext = \"set status queued → working: runner: started\"\n\n[[history]]\nat = \"2026-01-01T00:00:01Z\"\nactor = \"owner\"\ntext = \"set status in_review → done\"\n+++\nd\n",
    );
    std::fs::write(
        env.dir.path().join("tickets").join(format!("{id}.md")),
        text,
    )
    .unwrap();
}

/// A project name with spaces around it is run in the trimmed name's sandbox, so cleanup
/// uses the trimmed name too.
#[tokio::test]
async fn cleanup_trims_the_project_name() {
    let env = setup(1);
    let id = "T-9100";
    let text = String::from(
        "+++\ntitle = \"x\"\nstatus = \"done\"\nproject = \" app \"\ncontext = \"personal\"\n\n[[history]]\nat = \"2026-01-01T00:00:00Z\"\nactor = \"runner\"\ntext = \"set status queued → working: runner: started\"\n\n[[history]]\nat = \"2026-01-01T00:00:01Z\"\nactor = \"owner\"\ntext = \"set status in_review → done\"\n+++\nd\n",
    );
    std::fs::write(
        env.dir.path().join("tickets").join(format!("{id}.md")),
        text,
    )
    .unwrap();
    let mine = share_of(&env, "mh-p-app").join(id);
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
        write_done_without_project(&env, &format!("T-90{n:02}"));
    }
    let id = done_ticket(&env).await;
    sandbox_present(&env);
    cleanup_replies(&env, cleanup_ok());
    run_once(&env).await;
    assert_eq!(cleanup_calls(&env).len(), 1);
    assert_eq!(cleaned_lines(&ticket(&env, &id)).len(), 1);
    for n in 1..=4 {
        assert!(cleaned_lines(&ticket(&env, &format!("T-90{n:02}"))).is_empty());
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
    script_run(&env.fake, result_file(DONE));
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

/// A replayed stream-json user message, as claude echoes one it read from its inbox.
fn replay(text: &str) -> String {
    format!(
        "{}\n",
        json!({"type":"user","isReplay":true,"message":{"role":"user","content":text}})
    )
}

/// A `result` line with outcome `subtype`, an error unless it is `success`.
fn result_line(subtype: &str) -> String {
    format!(
        "{}\n",
        json!({"type":"result","subtype":subtype,"is_error":subtype != "success",
            "num_turns":3,"total_cost_usd":0.5,"result":"did it"})
    )
}

/// A run whose prepare job exits 0 and whose agent jobs, all `j-agent`, keep running.
fn script_inbox_run(fake: &FakeTransport) {
    fake.script("sandbox_apply", vec![Ok(json!({"name": "x"}))]);
    fake.script(
        "sandbox_exec",
        vec![job("j-prepare"), job("j-agent"), result_file(DONE)],
    );
    fake.script("job_status", vec![running(), exited(0), running()]);
    script_agent_cancel(fake);
}

fn script_agent_cancel(fake: &FakeTransport) {
    fake.script(
        "job_cancel",
        vec![Ok(json!({"job": "j-agent", "state": "cancelled"}))],
    );
}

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

fn job_cancelled() -> Result<Value, OshError> {
    Ok(json!({"job": "j-agent", "state": "cancelled"}))
}

fn has_note(t: &Ticket, text: &str) -> bool {
    t.history.iter().any(|h| h.text == text)
}

#[tokio::test(start_paused = true)]
async fn a_step_ends_when_its_result_follows_every_replay() {
    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Personal);
    script_inbox_run(&env.fake);
    env.fake.output(
        "j-agent",
        &format!("{}{}", replay("the prompt"), result_line("success")),
    );
    bounded(run_once(&env)).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert_eq!(
        calls_of(&env.fake, "job_cancel"),
        vec![json!({"job": "j-agent"})]
    );
    assert!(
        has_note(&t, "comment: runner: agent: 3 turns, ~$0.50 (estimate)"),
        "{:#?}",
        t.history
    );
}

#[tokio::test(start_paused = true)]
async fn an_error_result_is_judged_as_a_failed_exit() {
    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Personal);
    script_inbox_run(&env.fake);
    env.fake.output(
        "j-agent",
        &format!(
            "{}{}",
            replay("the prompt"),
            result_line("error_during_execution")
        ),
    );
    bounded(run_once(&env)).await;
    // Without playbooks there is no retry: the roadblock blocks the ticket.
    let why = blocked_reason(&ticket(&env, &id));
    assert!(
        why.starts_with("stage agent failed with exit code 1"),
        "{why}"
    );
    assert_eq!(
        calls_of(&env.fake, "job_cancel"),
        vec![json!({"job": "j-agent"})]
    );
}

#[tokio::test(start_paused = true)]
async fn a_step_followed_again_after_a_restart_counts_the_inbox_and_ends_on_its_result() {
    use millhouse::inbox::COUNT_SCRIPT;
    let counted = |out: &str| Ok(json!({"exit_code": 0, "stdout": out, "stderr": ""}));
    let both = format!(
        "{}{}{}",
        replay("the prompt"),
        replay("a message"),
        result_line("success")
    );
    let prompt_only = format!("{}{}", replay("the prompt"), result_line("success"));

    // Two lines in the inbox, both replayed, then the result: the step ends.
    let env = setup(1);
    let id = working_at_agent(&env, |_| {});
    env.fake
        .script("sandbox_exec", vec![counted("2\n"), result_file(DONE)]);
    env.fake.script("job_status", vec![running()]);
    script_agent_cancel(&env.fake);
    env.fake.output("j-agent", &both);
    env.runner.resume().await;
    bounded(env.runner.wait_idle()).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert_eq!(
        calls_of(&env.fake, "sandbox_exec")[0]["argv"],
        json!(["sh", "-c", COUNT_SCRIPT, "sh", files(&id).inbox()])
    );
    assert_eq!(calls_of(&env.fake, "job_cancel").len(), 1);

    // The second line not replayed yet: the result does not end the step.
    let env = setup(1);
    let id = working_at_agent(&env, |_| {});
    env.fake
        .script("sandbox_exec", vec![counted("2\n"), result_file(DONE)]);
    env.fake.script("job_status", vec![running()]);
    script_agent_cancel(&env.fake);
    env.fake.output("j-agent", &prompt_only);
    env.runner.resume().await;
    eventually(|| calls_of(&env.fake, "job_output").len() >= 5).await;
    assert!(calls_of(&env.fake, "job_cancel").is_empty());
    // Claude reads the second line and answers it.
    let more = format!(
        "{prompt_only}{}{}",
        replay("a message"),
        result_line("success")
    );
    env.fake.output("j-agent", &more);
    bounded(env.runner.wait_idle()).await;
    assert_eq!(ticket(&env, &id).status, Status::InReview);
    assert_eq!(calls_of(&env.fake, "job_cancel").len(), 1);

    // The count cannot be read: the prompt alone is counted, with a note.
    let env = setup(1);
    let id = working_at_agent(&env, |_| {});
    let no_count = Ok(json!({"exit_code": 1, "stdout": "", "stderr": "no such file"}));
    env.fake
        .script("sandbox_exec", vec![no_count, result_file(DONE)]);
    env.fake.script("job_status", vec![running()]);
    script_agent_cancel(&env.fake);
    env.fake.output("j-agent", &prompt_only);
    env.runner.resume().await;
    bounded(env.runner.wait_idle()).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert!(
        has_note(
            &t,
            "comment: runner: agent: could not count the inbox after a restart"
        ),
        "{:#?}",
        t.history
    );
}

#[tokio::test(start_paused = true)]
async fn a_plan_saved_before_the_inbox_runs_as_before() {
    let env = setup(1);
    let id = working_at_agent(&env, |plan| {
        let t = Ticket::parse("t-0", "+++\ntitle = \"x\"\n+++\nd\n").unwrap();
        let old = legacy_plan(&t, "u", "app", &AttachmentNote::None, None);
        plan.steps[1].action = old.steps[1].action.clone();
    });
    env.fake.script(
        "job_status",
        vec![running(), running(), running(), exited(0)],
    );
    env.fake.script("sandbox_exec", vec![result_file(DONE)]);
    env.fake.output("j-agent", &result_line("success"));
    env.runner.resume().await;
    bounded(env.runner.wait_idle()).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert!(calls_of(&env.fake, "job_cancel").is_empty());
    let tools: Vec<String> = env.fake.calls().into_iter().map(|(t, _)| t).collect();
    let last_poll = tools.iter().rposition(|t| t == "job_status").unwrap();
    let first_read = tools.iter().position(|t| t == "job_output").unwrap();
    assert!(first_read > last_poll, "{tools:?}");
    // Its usage report is still read once it exits.
    assert!(
        has_note(&t, "comment: runner: agent: 3 turns, ~$0.50 (estimate)"),
        "{:#?}",
        t.history
    );
}

#[tokio::test(start_paused = true)]
async fn a_job_found_cancelled_after_its_result_is_judged_by_the_result() {
    // The runner cancelled the job after its result, then restarted before moving on.
    let env = setup(1);
    let id = working_at_agent(&env, |_| {});
    let counted = Ok(json!({"exit_code": 0, "stdout": "1\n", "stderr": ""}));
    env.fake
        .script("sandbox_exec", vec![counted, result_file(DONE)]);
    env.fake.script("job_status", vec![job_cancelled()]);
    env.fake.output(
        "j-agent",
        &format!("{}{}", replay("the prompt"), result_line("success")),
    );
    env.runner.resume().await;
    bounded(env.runner.wait_idle()).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert!(calls_of(&env.fake, "job_cancel").is_empty());
    assert!(
        has_note(&t, "comment: runner: agent: 3 turns, ~$0.50 (estimate)"),
        "{:#?}",
        t.history
    );
}

#[tokio::test(start_paused = true)]
async fn a_step_that_exits_by_itself_is_judged_as_today_and_counts_its_last_replays() {
    // Two lines in the inbox, both replayed after the last poll; claude then hit its turn
    // limit and exited 1.
    let env = setup(1);
    let id = working_at_agent(&env, |plan| plan.attempts = 0);
    let counted = Ok(json!({"exit_code": 0, "stdout": "2\n", "stderr": ""}));
    env.fake.script("sandbox_exec", vec![counted]);
    env.fake.script("job_status", vec![exited(1)]);
    env.fake.output(
        "j-agent",
        &format!(
            "{}{}{}",
            replay("the prompt"),
            replay("a message"),
            result_line("error_max_turns")
        ),
    );
    env.runner.resume().await;
    bounded(env.runner.wait_idle()).await;
    let t = ticket(&env, &id);
    let why = blocked_reason(&t);
    assert!(why.contains("hit its turn limit (3 turns)"), "{why}");
    assert!(calls_of(&env.fake, "job_cancel").is_empty());
    assert!(
        !t.history.iter().any(|h| h.text.contains("unread")),
        "{:#?}",
        t.history
    );
}

// ---- Typing to the running agent ----

use millhouse::inbox::{APPEND_SCRIPT, user_line};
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

/// The owner's message `text` asking for a quick turn.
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

/// How many times the runner read `j-agent`'s output.
fn agent_reads(fake: &FakeTransport) -> usize {
    calls_of(fake, "job_output")
        .iter()
        .filter(|a| a["job"] == "j-agent")
        .count()
}

/// The argv of every inbox append sent to the sandbox.
fn appends(fake: &FakeTransport) -> Vec<Value> {
    calls_of(fake, "sandbox_exec")
        .into_iter()
        .filter(|a| a["argv"][2] == APPEND_SCRIPT)
        .map(|a| a["argv"].clone())
        .collect()
}

/// Whether `t` has the owner comment `text`.
fn has_owner_note(t: &Ticket, text: &str) -> bool {
    t.history
        .iter()
        .any(|h| h.actor == "owner" && h.text == format!("comment: {text}"))
}

fn mentions_messages(t: &Ticket) -> bool {
    t.history
        .iter()
        .any(|h| h.text.contains("message to the agent"))
}

/// Start the run of a new queued ticket whose agent job has printed `out`; return once
/// the runner has read that output and judged it.
async fn agent_reading<T: OshTransport>(env: &Env<T>, out: &str) -> String {
    let id = queued(env, Priority::Normal, Context::Personal);
    script_inbox_run(&env.fake);
    env.fake.output("j-agent", out);
    env.runner.tick().await;
    // The second read starts only after the first one was judged.
    eventually(|| agent_reads(&env.fake) >= 2).await;
    id
}

#[tokio::test(start_paused = true)]
async fn a_message_mid_turn_ends_the_step_after_one_result() {
    let env = setup(1);
    let id = agent_reading(&env, &replay("the prompt")).await;
    assert_eq!(
        env.runner.message(&id, say("also fix the README")).await,
        Ok(Sent::Sent)
    );
    assert_eq!(
        appends(&env.fake),
        vec![json!([
            "sh",
            "-c",
            APPEND_SCRIPT,
            "sh",
            files(&id).inbox(),
            user_line("also fix the README")
        ])]
    );
    env.fake.output(
        "j-agent",
        &format!(
            "{}{}{}",
            replay("the prompt"),
            replay("also fix the README"),
            result_line("success")
        ),
    );
    bounded(env.runner.wait_idle()).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert_eq!(calls_of(&env.fake, "job_cancel").len(), 1);
    assert!(!mentions_messages(&t), "{:#?}", t.history);
}

#[tokio::test(start_paused = true)]
async fn a_result_with_an_unread_message_keeps_the_step_running() {
    let env = setup(1);
    let id = agent_reading(&env, &replay("the prompt")).await;
    env.runner.message(&id, say("m")).await.unwrap();
    let first = format!("{}{}", replay("the prompt"), result_line("success"));
    env.fake.output("j-agent", &first);
    let n = agent_reads(&env.fake);
    eventually(|| agent_reads(&env.fake) >= n + 5).await;
    assert!(calls_of(&env.fake, "job_cancel").is_empty());
    env.fake.output(
        "j-agent",
        &format!("{first}{}{}", replay("m"), result_line("success")),
    );
    bounded(env.runner.wait_idle()).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert_eq!(calls_of(&env.fake, "job_cancel").len(), 1);
    assert!(!mentions_messages(&t), "{:#?}", t.history);
}

/// osh whose `job_cancel` waits while `open` holds false; `asked` is set once one comes.
struct GateCancel {
    fake: Arc<FakeTransport>,
    open: tokio::sync::watch::Receiver<bool>,
    asked: Arc<AtomicBool>,
}

impl OshTransport for GateCancel {
    async fn call(&self, tool: &str, args: Value) -> Result<Value, OshError> {
        if tool == "job_cancel" {
            self.asked.store(true, Ordering::SeqCst);
            let mut open = self.open.clone();
            let shut = open.wait_for(|o| *o).await.is_err();
            assert!(!shut, "the gate went away while shut");
        }
        self.fake.call(tool, args).await
    }
}

#[tokio::test(start_paused = true)]
async fn a_message_after_the_end_decision_is_queued_for_what_comes_next() {
    let (open, gate) = tokio::sync::watch::channel(false);
    let asked = Arc::new(AtomicBool::new(false));
    let a = asked.clone();
    let env = setup_transport(1, PERSONAL, move |fake, _| GateCancel {
        fake,
        open: gate,
        asked: a,
    });
    let id = queued(&env, Priority::Normal, Context::Personal);
    script_inbox_run(&env.fake);
    env.fake.output(
        "j-agent",
        &format!("{}{}", replay("the prompt"), result_in_session("s-1")),
    );
    env.runner.tick().await;
    eventually(|| asked.load(Ordering::SeqCst)).await;
    assert_eq!(env.runner.message(&id, say("late")).await, Ok(Sent::Queued));
    open.send(true).unwrap();
    bounded(env.runner.wait_idle()).await;
    // The run ends in review with the message queued: a follow-up starts for it.
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::Queued, "{:#?}", t.history);
    assert!(t.history.last().unwrap().text.ends_with(FOLLOW_UP_NOTE));
    assert!(!mentions_messages(&t), "{:#?}", t.history);
    assert!(appends(&env.fake).is_empty());
    let s = env.state.ticket(&id);
    assert_eq!(s.start, Some(Mode::FollowUp));
    assert_eq!(queue_texts(&env, &id), vec!["late"]);
    // The follow-up's first line is the message.
    script_inbox_run(&env.fake);
    let first = "The owner sent you a message after your work ended: late";
    env.fake.output(
        "j-agent",
        &format!("{}{}", replay(first), result_in_session("s-1")),
    );
    bounded(run_once(&env)).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert!(resumes_s1(&exec_argvs(&env)[4]), "{:#?}", exec_argvs(&env));
    assert!(env.state.ticket(&id).queue.is_empty());
    assert!(!mentions_messages(&t), "{:#?}", t.history);
}

#[tokio::test(start_paused = true)]
async fn a_message_before_the_prompt_is_replayed_is_queued() {
    let env = setup(1);
    let id = agent_reading(&env, "").await;
    assert_eq!(
        env.runner.message(&id, say("too soon")).await,
        Ok(Sent::Queued)
    );
    let n = agent_reads(&env.fake);
    eventually(|| agent_reads(&env.fake) >= n + 3).await;
    assert!(appends(&env.fake).is_empty());
    env.fake.output("j-agent", &replay("the prompt"));
    eventually(|| !appends(&env.fake).is_empty()).await;
    assert_eq!(appends(&env.fake)[0][5], user_line("too soon"));
    env.fake.output(
        "j-agent",
        &format!(
            "{}{}{}",
            replay("the prompt"),
            replay("too soon"),
            result_line("success")
        ),
    );
    bounded(env.runner.wait_idle()).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert_eq!(appends(&env.fake).len(), 1);
    assert!(!mentions_messages(&t), "{:#?}", t.history);
}

#[tokio::test(start_paused = true)]
async fn a_message_during_a_non_agent_step_is_queued() {
    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Personal);
    script_inbox_run(&env.fake);
    // `prepare` keeps running.
    env.fake.script("job_status", vec![running()]);
    env.runner.tick().await;
    eventually(|| calls_of(&env.fake, "job_status").len() >= 2).await;
    assert_eq!(ticket(&env, &id).status, Status::Working);
    assert_eq!(
        env.runner.message(&id, say("also run lint")).await,
        Ok(Sent::Queued)
    );
    assert_eq!(queue_texts(&env, &id), vec!["also run lint"]);
    env.fake.script("job_status", vec![exited(0), running()]);
    env.fake.output("j-agent", &replay("the prompt"));
    eventually(|| !appends(&env.fake).is_empty()).await;
    assert_eq!(appends(&env.fake), vec![lint_appended(&id)]);
    env.fake.output(
        "j-agent",
        &format!(
            "{}{}{}",
            replay("the prompt"),
            replay("also run lint"),
            result_line("success")
        ),
    );
    bounded(env.runner.wait_idle()).await;
    assert_eq!(ticket(&env, &id).status, Status::InReview);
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
        Ok(Sent::Queued)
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
    // claude takes a leading `/` as one of its commands and never replays the line, so
    // the step would wait for it forever.
    for text in ["/btw how much is 5x2", "  /help"] {
        assert_eq!(
            env.runner.message(&id, say(text)).await,
            Err(MessageError::SlashCommand),
            "{text}"
        );
    }
    assert_eq!(
        env.runner.message(&id, say("use a/b and then /tmp")).await,
        Ok(Sent::Queued)
    );
    assert_eq!(
        env.runner.message(&id, say(&"a".repeat(4001))).await,
        Err(MessageError::TooLong)
    );
    assert!(matches!(
        env.runner.message("T-9999", say("hi")).await,
        Err(MessageError::Store(_))
    ));
    // the 4000-character one and the one with `/` inside; nothing refused was kept
    assert_eq!(env.state.ticket(&id).queue.len(), 2);
    assert!(appends(&env.fake).is_empty());
}

#[tokio::test]
async fn a_bad_agent_id_is_refused() {
    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Personal);
    let long = "x".repeat(65);
    for bad in ["a b", "", "a/b", long.as_str()] {
        let m = Message {
            agent: Some(bad.to_string()),
            ..say("hi")
        };
        let e = env.runner.message(&id, m).await.unwrap_err();
        assert_eq!(e, MessageError::BadAgent, "{bad:?}");
        assert_eq!(e.to_string(), "the sub-agent id is not valid");
    }
    assert!(env.state.ticket(&id).queue.is_empty());
    let good = Message {
        agent: Some("a6f2fde616f365df0".into()),
        ..say("hi")
    };
    assert_eq!(env.runner.message(&id, good).await, Ok(Sent::Queued));
    let s = env.state.ticket(&id);
    assert_eq!(s.queue[0].target.as_deref(), Some("a6f2fde616f365df0"));
}

#[tokio::test(start_paused = true)]
async fn a_message_to_a_queued_ticket_waits_for_its_run() {
    for session in [false, true] {
        let env = setup(1);
        let id = queued(&env, Priority::Normal, Context::Personal);
        if session {
            env.state
                .update_ticket(&id, |s| s.session = Some(kept_s1()))
                .unwrap();
        }
        for mode in [say("also run lint"), quick("also run lint")] {
            env.state.update_ticket(&id, |s| s.queue.clear()).unwrap();
            assert_eq!(env.runner.message(&id, mode).await, Ok(Sent::Queued));
            let t = ticket(&env, &id);
            assert_eq!(t.status, Status::Queued, "{:#?}", t.history);
            assert_eq!(env.state.ticket(&id).start, None);
            assert_eq!(queue_texts(&env, &id), vec!["also run lint"]);
        }
        script_inbox_run(&env.fake);
        env.runner.tick().await;
        eventually(|| agent_reads(&env.fake) >= 2).await;
        assert!(appends(&env.fake).is_empty());
        env.fake.output("j-agent", &replay("the prompt"));
        eventually(|| !appends(&env.fake).is_empty()).await;
        assert_eq!(appends(&env.fake), vec![lint_appended(&id)]);
        // An ordinary run, not a follow-up.
        assert!(!resumes_s1(&exec_argvs(&env)[1]));
        env.fake.output(
            "j-agent",
            &format!(
                "{}{}{}",
                replay("the prompt"),
                replay("also run lint"),
                result_line("success")
            ),
        );
        bounded(env.runner.wait_idle()).await;
        assert_eq!(ticket(&env, &id).status, Status::InReview);
    }
}

/// A ticket after an earlier run, now `from`, with the kept session `s-1`.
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
        script_inbox_run(&env.fake);
        env.fake.output("j-agent", &follow_up_output());
        bounded(run_once(&env)).await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{from:?}: {:#?}", t.history);
        assert!(resumes_s1(&exec_argvs(&env)[1]), "{from:?}");
        assert!(env.state.ticket(&id).queue.is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn a_message_to_an_in_review_ticket_with_mode_quick_starts_a_quick_turn() {
    let env = setup(1);
    let id = after_a_run(&env, Status::InReview);
    let lines = status_lines(&ticket(&env, &id));
    script_quick(&env.fake, "");
    env.fake.output("j-q", &quick_output());
    assert_eq!(
        env.runner.message(&id, quick("why X?")).await,
        Ok(Sent::Started)
    );
    // The runner starts the turn itself: nothing changed on the board to wake it.
    bounded(env.runner.wait_idle()).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert_eq!(status_lines(&t), lines, "{:#?}", t.history);
    let a = exec_argvs(&env);
    assert!(resumes_s1(&a[0]), "{a:?}");
    let s = env.state.ticket(&id);
    assert_eq!(s.start, None);
    assert!(s.queue.is_empty(), "{:?}", s.queue);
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
        images: vec![millhouse::inbox::NewImage {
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
    let dir = env.dir.path().join("shares/.message-images").join(id);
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
        .join(id)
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

/// A replay of a message with one image, as claude prints it.
fn image_replay(text: &str) -> String {
    format!(
        "{}\n",
        json!({"type":"user","isReplay":true,"message":{"role":"user","content":[
            {"type":"text","text":"[image: shot.png]"},
            {"type":"image","source":{"type":"base64","media_type":"image/png","data":png_b64()}},
            {"type":"text","text":text}]}})
    )
}

#[tokio::test(start_paused = true)]
async fn a_message_with_an_image_goes_in_by_its_path_never_its_data() {
    use millhouse::inbox::APPEND_IMAGES_SCRIPT;
    let env = setup(1);
    let id = agent_reading(&env, &replay("the prompt")).await;
    assert_eq!(
        env.runner
            .message(&id, with_image(say("what is this?")))
            .await,
        Ok(Sent::Sent)
    );
    let a: Vec<Value> = calls_of(&env.fake, "sandbox_exec")
        .into_iter()
        .filter(|a| a["argv"][2] == APPEND_IMAGES_SCRIPT)
        .map(|a| a["argv"].clone())
        .collect();
    assert_eq!(a.len(), 1, "{a:?}");
    let argv: Vec<&str> = a[0]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_str().unwrap())
        .collect();
    assert_eq!(argv[4], files(&id).inbox());
    let kept = kept_images(&env, &id);
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert!(kept[0].ends_with(".png"), "{kept:?}");
    let path = format!("/sandbox/attachments/{id}/messages/{}", kept[0]);
    assert_eq!(argv[6], path);
    assert!(argv[5].contains("[image: shot.png]"), "{argv:?}");
    assert!(argv[7].contains("what is this?"), "{argv:?}");
    no_image_data(&env.fake);
    // Copied into the share for the sandbox to read, and removed once the line is written.
    assert!(!shared_image(&env, &id, &kept[0]).exists());
    env.fake.output(
        "j-agent",
        &format!(
            "{}{}{}",
            replay("the prompt"),
            image_replay("what is this?"),
            result_line("success")
        ),
    );
    bounded(env.runner.wait_idle()).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert!(!mentions_messages(&t), "{:#?}", t.history);
    // Written and read: its kept file goes at the run's end.
    assert!(kept_images(&env, &id).is_empty());
}

#[tokio::test(start_paused = true)]
async fn an_unread_message_with_an_image_is_noted_with_it() {
    let env = setup(1);
    let id = agent_reading(&env, &replay("the prompt")).await;
    env.runner
        .message(&id, with_image(say("look")))
        .await
        .unwrap();
    // The step ends before claude read it: the owner comment names the image.
    env.fake.output(
        "j-agent",
        &format!("{}{}", replay("the prompt"), result_line("success")),
    );
    env.fake.script("job_status", vec![exited(0)]);
    bounded(env.runner.wait_idle()).await;
    let t = ticket(&env, &id);
    assert!(
        t.history
            .iter()
            .any(|h| h.text.contains("look [image: shot.png 1 KB]")),
        "{:#?}",
        t.history
    );
    assert!(kept_images(&env, &id).is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_queued_message_keeps_its_image_for_its_follow_up() {
    use millhouse::playbook::CLAUDE_IMAGE_STEP_SCRIPT;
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
    script_inbox_run(&env.fake);
    env.fake.output(
        "j-agent",
        &format!(
            "{}{}\n",
            image_replay("The owner sent you a message after your work ended: fix the typo"),
            json!({"type":"result","subtype":"success","is_error":false,"num_turns":3,
                "total_cost_usd":0.6,"result":"fixed","session_id":"s-1"})
        ),
    );
    bounded(run_once(&env)).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    let a = &exec_argvs(&env)[1];
    assert!(resumes_s1(a), "{a:?}");
    assert_eq!(a[2], CLAUDE_IMAGE_STEP_SCRIPT);
    let path = format!("/sandbox/attachments/{id}/messages/{}", kept[0]);
    assert!(a.contains(&path), "{a:?}");
    no_image_data(&env.fake);
    assert!(env.state.ticket(&id).queue.is_empty());
    assert!(kept_images(&env, &id).is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_quick_turn_takes_the_image_on_its_first_line() {
    use millhouse::playbook::CLAUDE_IMAGE_STEP_SCRIPT;
    let env = setup(1);
    let id = after_a_run(&env, Status::InReview);
    script_quick(&env.fake, "");
    env.fake.output("j-q", &quick_output());
    assert_eq!(
        env.runner.message(&id, with_image(quick("why X?"))).await,
        Ok(Sent::Started)
    );
    bounded(env.runner.wait_idle()).await;
    let a = &exec_argvs(&env)[0];
    assert!(resumes_s1(a), "{a:?}");
    assert_eq!(a[2], CLAUDE_IMAGE_STEP_SCRIPT);
    assert!(
        a.iter()
            .any(|x| x.starts_with(&format!("/sandbox/attachments/{id}/messages/")))
    );
    no_image_data(&env.fake);
    assert!(kept_images(&env, &id).is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_queued_message_with_an_image_is_written_once_the_prompt_is_read() {
    use millhouse::inbox::APPEND_IMAGES_SCRIPT;
    let env = setup(1);
    let id = agent_reading(&env, "").await;
    assert_eq!(
        env.runner.message(&id, with_image(say("too soon"))).await,
        Ok(Sent::Queued)
    );
    let file = env.state.ticket(&id).queue[0].images[0].file.clone();
    let image_appends = || {
        calls_of(&env.fake, "sandbox_exec")
            .into_iter()
            .filter(|a| a["argv"][2] == APPEND_IMAGES_SCRIPT)
            .map(|a| a["argv"].clone())
            .collect::<Vec<_>>()
    };
    env.fake.output("j-agent", &replay("the prompt"));
    eventually(|| !image_appends().is_empty()).await;
    let a = &image_appends()[0];
    assert_eq!(a[6], format!("/sandbox/attachments/{id}/messages/{file}"));
    // Its share copy goes once the line is written.
    assert!(!shared_image(&env, &id, &file).exists());
    no_image_data(&env.fake);
    env.fake.output(
        "j-agent",
        &format!(
            "{}{}{}",
            replay("the prompt"),
            image_replay("too soon"),
            result_line("success")
        ),
    );
    bounded(env.runner.wait_idle()).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert_eq!(image_appends().len(), 1);
    assert!(kept_images(&env, &id).is_empty());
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
    use millhouse::playbook::CLAUDE_IMAGE_STEP_SCRIPT;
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
    let dir = env.dir.path().join("shares/.message-images").join(&id);
    std::fs::write(dir.join("1-1.png"), PNG).unwrap();
    let runner = restarted_runner(&env);
    runner.resume().await;
    assert_eq!(kept_images(&env, &id), kept);
    script_inbox_run(&env.fake);
    env.fake.output(
        "j-agent",
        &format!(
            "{}{}\n",
            image_replay("The owner sent you a message after your work ended: fix the typo"),
            json!({"type":"result","subtype":"success","is_error":false,"num_turns":3,
                "total_cost_usd":0.6,"result":"fixed","session_id":"s-1"})
        ),
    );
    runner.tick().await;
    bounded(runner.wait_idle()).await;
    assert_eq!(ticket(&env, &id).status, Status::InReview);
    let a = &exec_argvs(&env)[1];
    assert_eq!(a[2], CLAUDE_IMAGE_STEP_SCRIPT);
    assert!(a.contains(&format!("/sandbox/attachments/{id}/messages/{}", kept[0])));
    assert!(kept_images(&env, &id).is_empty());
    // The run's end took the share copy too.
    assert!(!shared_image(&env, &id, &kept[0]).exists());
}

#[tokio::test(start_paused = true)]
async fn an_image_only_quick_turn_runs() {
    use millhouse::playbook::CLAUDE_IMAGE_STEP_SCRIPT;
    let env = setup(1);
    let id = after_a_run(&env, Status::InReview);
    script_quick(&env.fake, "");
    env.fake.output("j-q", &quick_output());
    assert_eq!(
        env.runner.message(&id, with_image(quick(""))).await,
        Ok(Sent::Started)
    );
    bounded(env.runner.wait_idle()).await;
    let a = &exec_argvs(&env)[0];
    assert_eq!(a[2], CLAUDE_IMAGE_STEP_SCRIPT);
    let first: Vec<&String> = a.iter().skip(8).take_while(|x| *x != "--").collect();
    assert_eq!(first.len(), 3, "{first:?}");
    assert!(first[0].contains("[image: shot.png]"), "{first:?}");
    assert!(env.state.ticket(&id).queue.is_empty());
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
                .join(&id)
                .join(f),
        )
        .unwrap();
    }
    script_inbox_run(&env.fake);
    env.fake.output("j-agent", &follow_up_output());
    bounded(run_once(&env)).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert_eq!(exec_argvs(&env)[1][2], CLAUDE_STEP_SCRIPT);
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
    // To a sub-agent: refused, images go to main only.
    let mut m = with_image(say("hi"));
    m.agent = Some("a1".into());
    let e = env.runner.message(&id, m).await.unwrap_err();
    assert!(matches!(e, MessageError::Image(_)), "{e:?}");
    assert_eq!(
        e.to_string(),
        "images go to the main agent only; send them without a sub-agent"
    );
    // Text that starts with `/` stays refused with an image.
    assert_eq!(
        env.runner.message(&id, with_image(say("/btw x"))).await,
        Err(MessageError::SlashCommand)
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
        Ok(Sent::Queued)
    );
    assert_eq!(queue_texts(&env, &id), vec!["fix the typo", "and the docs"]);
    let t = ticket(&env, &id);
    let notes = t
        .history
        .iter()
        .filter(|h| h.text.ends_with(FOLLOW_UP_NOTE))
        .count();
    assert_eq!(notes, 1, "{:#?}", t.history);
    script_inbox_run(&env.fake);
    env.fake.output("j-agent", "");
    env.runner.tick().await;
    eventually(|| agent_reads(&env.fake) >= 3).await;
    assert!(appends(&env.fake).is_empty());
    let first = replay("The owner sent you a message after your work ended: fix the typo");
    env.fake.output("j-agent", &first);
    eventually(|| !appends(&env.fake).is_empty()).await;
    assert_eq!(appends(&env.fake)[0][5], user_line("and the docs"));
    env.fake.output(
        "j-agent",
        &format!(
            "{first}{}{}",
            replay("and the docs"),
            result_in_session("s-1")
        ),
    );
    bounded(env.runner.wait_idle()).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert!(resumes_s1(&exec_argvs(&env)[1]));
    assert_eq!(appends(&env.fake).len(), 1);
    assert!(env.state.ticket(&id).queue.is_empty());
    assert!(!mentions_messages(&t), "{:#?}", t.history);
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
    let tickets = env.dir.path().join("tickets");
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
        script_inbox_run(&env.fake);
        let first = replay("The owner sent you a message after your work ended: fix the typo");
        env.fake.output("j-agent", &first);
        env.runner.tick().await;
        eventually(|| !appends(&env.fake).is_empty()).await;
        assert_eq!(appends(&env.fake)[0][5], user_line("and the docs"));
        env.fake.output(
            "j-agent",
            &format!(
                "{first}{}{}",
                replay("and the docs"),
                result_in_session("s-1")
            ),
        );
        bounded(env.runner.wait_idle()).await;
        assert!(resumes_s1(&exec_argvs(&env)[1]), "{to:?}");
        assert!(env.state.ticket(&id).queue.is_empty());

        // A quick turn takes the first one, the leftover starts the next turn.
        let env = setup(1);
        let id = follow_up_moved_away(&env, to).await;
        assert_eq!(
            env.runner.message(&id, quick("and the docs")).await,
            Ok(Sent::Started),
            "{to:?}"
        );
        let s = env.state.ticket(&id);
        assert_eq!(s.start, Some(Mode::Quick), "{to:?}");
        assert_eq!(queue_texts(&env, &id), vec!["fix the typo", "and the docs"]);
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

#[tokio::test(start_paused = true)]
async fn a_message_waits_behind_queued_ones_so_the_order_holds() {
    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Personal);
    env.state
        .update_ticket(&id, |s| s.queue.push(q("first")))
        .unwrap();
    let no_inbox = Ok(json!({"exit_code": 3, "stdout": "", "stderr": "no inbox\n"}));
    env.fake
        .script("sandbox_apply", vec![Ok(json!({"name": "x"}))]);
    env.fake.script(
        "sandbox_exec",
        vec![job("j-prepare"), job("j-agent"), no_inbox],
    );
    env.fake
        .script("job_status", vec![running(), exited(0), running()]);
    script_agent_cancel(&env.fake);
    env.fake.output("j-agent", &replay("the prompt"));
    env.runner.tick().await;
    // The inbox admits now, but the first message cannot be written yet.
    eventually(|| !appends(&env.fake).is_empty()).await;
    assert_eq!(
        env.runner.message(&id, say("second")).await,
        Ok(Sent::Queued)
    );
    assert_eq!(queue_texts(&env, &id), vec!["first", "second"]);
    env.fake.script("sandbox_exec", vec![result_file(DONE)]);
    eventually(|| env.state.ticket(&id).queue.is_empty()).await;
    let lines: Vec<Value> = appends(&env.fake).iter().map(|a| a[5].clone()).collect();
    let n = lines.len();
    assert_eq!(
        lines[n - 2..],
        [json!(user_line("first")), json!(user_line("second"))]
    );
    assert_eq!(
        lines.iter().filter(|l| **l == user_line("second")).count(),
        1
    );
    env.fake.output(
        "j-agent",
        &format!(
            "{}{}{}{}",
            replay("the prompt"),
            replay("first"),
            replay("second"),
            result_line("success")
        ),
    );
    bounded(env.runner.wait_idle()).await;
    assert_eq!(ticket(&env, &id).status, Status::InReview);
}

#[tokio::test(start_paused = true)]
async fn an_append_osh_cannot_do_is_not_counted() {
    let env = setup(1);
    let id = agent_reading(&env, &replay("the prompt")).await;
    let no_inbox = Ok(json!({"exit_code": 3, "stdout": "", "stderr": "no inbox\n"}));
    let silent = Ok(json!({"exit_code": 3, "stdout": "", "stderr": " \n"}));
    env.fake.script(
        "sandbox_exec",
        vec![
            Err(OshError::TimedOut("call timed out".into())),
            // The recount: the prompt alone, so the line did not land.
            counted("1\n"),
            no_inbox,
            silent,
            result_file(DONE),
        ],
    );
    assert_eq!(
        env.runner.message(&id, say("lost")).await,
        Err(MessageError::Unsent(
            "osh did not answer in time: call timed out".into()
        ))
    );
    assert_eq!(
        env.runner.message(&id, say("lost too")).await,
        Err(MessageError::Unsent("no inbox".into()))
    );
    assert_eq!(
        env.runner.message(&id, say("lost again")).await,
        Err(MessageError::Unsent("exit code 3".into()))
    );
    assert_eq!(appends(&env.fake).len(), 3);
    assert_eq!(
        calls_of(&env.fake, "sandbox_exec")
            .iter()
            .filter(|a| a["argv"][2] == millhouse::inbox::COUNT_SCRIPT)
            .map(|a| a["argv"].clone())
            .collect::<Vec<_>>(),
        vec![json!([
            "sh",
            "-c",
            millhouse::inbox::COUNT_SCRIPT,
            "sh",
            files(&id).inbox()
        ])]
    );
    env.fake.output(
        "j-agent",
        &format!("{}{}", replay("the prompt"), result_line("success")),
    );
    bounded(env.runner.wait_idle()).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert_eq!(calls_of(&env.fake, "job_cancel").len(), 1);
    assert!(!mentions_messages(&t), "{:#?}", t.history);
}

#[tokio::test(start_paused = true)]
async fn messages_unread_when_the_step_ends_are_kept_as_comments() {
    let env = setup(1);
    let id = agent_reading(&env, &replay("the prompt")).await;
    env.runner.message(&id, say("m1")).await.unwrap();
    env.fake.output(
        "j-agent",
        &format!("{}{}", replay("the prompt"), result_line("success")),
    );
    env.fake.script("job_status", vec![exited(0)]);
    bounded(env.runner.wait_idle()).await;
    let t = ticket(&env, &id);
    assert!(
        has_owner_note(
            &t,
            "message to the agent, not read before the step ended: m1"
        ),
        "{:#?}",
        t.history
    );
    assert!(calls_of(&env.fake, "job_cancel").is_empty());
}

/// An exec reply with `out` as stdout.
fn counted(out: &str) -> Result<Value, OshError> {
    Ok(json!({"exit_code": 0, "stdout": out, "stderr": ""}))
}

#[tokio::test(start_paused = true)]
async fn a_lost_reply_whose_line_landed_counts_the_message() {
    let env = setup(1);
    let id = agent_reading(&env, &replay("the prompt")).await;
    env.fake.script(
        "sandbox_exec",
        vec![
            Err(OshError::TimedOut("call timed out".into())),
            // The recount: the prompt and m1.
            counted("2\n"),
            result_file(DONE),
        ],
    );
    env.runner.message(&id, say("m1")).await.unwrap();
    env.runner.message(&id, say("m2")).await.unwrap();
    // Claude read m1 and answered it; m2 is still waited for.
    let first = format!(
        "{}{}{}",
        replay("the prompt"),
        replay("m1"),
        result_line("success")
    );
    env.fake.output("j-agent", &first);
    let n = agent_reads(&env.fake);
    eventually(|| agent_reads(&env.fake) >= n + 5).await;
    assert!(calls_of(&env.fake, "job_cancel").is_empty());
    env.fake.output(
        "j-agent",
        &format!("{first}{}{}", replay("m2"), result_line("success")),
    );
    bounded(env.runner.wait_idle()).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert_eq!(calls_of(&env.fake, "job_cancel").len(), 1);
    assert!(!mentions_messages(&t), "{:#?}", t.history);
}

#[tokio::test(start_paused = true)]
async fn a_lost_reply_that_cannot_be_counted_waits_for_the_message() {
    let env = setup(1);
    let id = agent_reading(&env, &replay("the prompt")).await;
    let no_count = Ok(json!({"exit_code": 1, "stdout": "", "stderr": "no such file"}));
    env.fake.script(
        "sandbox_exec",
        vec![
            Err(OshError::TimedOut("call timed out".into())),
            no_count,
            result_file(DONE),
        ],
    );
    let e = env.runner.message(&id, say("m1")).await.unwrap_err();
    assert_eq!(
        e.to_string(),
        "the message may not have been sent: osh did not answer in time: call timed out"
    );
    let first = format!("{}{}", replay("the prompt"), result_line("success"));
    env.fake.output("j-agent", &first);
    let n = agent_reads(&env.fake);
    eventually(|| agent_reads(&env.fake) >= n + 5).await;
    assert!(calls_of(&env.fake, "job_cancel").is_empty());
    // The job ends by itself before m1 is replayed: it is kept as a comment.
    env.fake.script("job_status", vec![exited(0)]);
    bounded(env.runner.wait_idle()).await;
    let t = ticket(&env, &id);
    assert!(
        has_owner_note(
            &t,
            "message to the agent, not read before the step ended: m1"
        ),
        "{:#?}",
        t.history
    );
}

/// osh whose inbox appends wait while `open` holds false; `asked` is set once one comes.
struct GateAppend {
    fake: Arc<FakeTransport>,
    open: tokio::sync::watch::Receiver<bool>,
    asked: Arc<AtomicBool>,
}

impl OshTransport for GateAppend {
    async fn call(&self, tool: &str, args: Value) -> Result<Value, OshError> {
        if tool == "sandbox_exec" && args["argv"][2] == APPEND_SCRIPT {
            self.asked.store(true, Ordering::SeqCst);
            let mut open = self.open.clone();
            let shut = open.wait_for(|o| *o).await.is_err();
            assert!(!shut, "the gate went away while shut");
        }
        self.fake.call(tool, args).await
    }
}

#[tokio::test(start_paused = true)]
async fn a_message_whose_caller_stops_waiting_is_still_written_and_waited_for() {
    let (open, gate) = tokio::sync::watch::channel(false);
    let asked = Arc::new(AtomicBool::new(false));
    let a = asked.clone();
    let env = setup_transport(1, PERSONAL, move |fake, _| GateAppend {
        fake,
        open: gate,
        asked: a,
    });
    let id = agent_reading(&env, &replay("the prompt")).await;
    let (r, id2) = (env.runner.clone(), id.clone());
    // The HTTP request is dropped while the append is with osh.
    let caller = tokio::spawn(async move { r.message(&id2, say("m")).await });
    eventually(|| asked.load(Ordering::SeqCst)).await;
    caller.abort();
    assert!(caller.await.is_err());
    open.send(true).unwrap();
    let first = format!("{}{}", replay("the prompt"), result_line("success"));
    env.fake.output("j-agent", &first);
    let n = agent_reads(&env.fake);
    eventually(|| agent_reads(&env.fake) >= n + 5).await;
    assert!(calls_of(&env.fake, "job_cancel").is_empty());
    env.fake.output(
        "j-agent",
        &format!("{first}{}{}", replay("m"), result_line("success")),
    );
    bounded(env.runner.wait_idle()).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert_eq!(appends(&env.fake).len(), 1);
    assert!(!mentions_messages(&t), "{:#?}", t.history);
}

fn count_calls(fake: &FakeTransport) -> usize {
    calls_of(fake, "sandbox_exec")
        .iter()
        .filter(|a| a["argv"][2] == millhouse::inbox::COUNT_SCRIPT)
        .count()
}

#[tokio::test(start_paused = true)]
async fn a_lost_reply_is_counted_a_few_times_only_while_osh_is_down() {
    let env = setup(1);
    let id = agent_reading(&env, &replay("the prompt")).await;
    env.fake.script(
        "sandbox_exec",
        vec![
            Err(OshError::TimedOut("call timed out".into())),
            // The last reply repeats: osh stays down.
            unreachable(),
        ],
    );
    bounded(async {
        let e = env.runner.message(&id, say("m1")).await.unwrap_err();
        assert!(matches!(e, MessageError::MaybeUnsent(_)), "{e:?}");
    })
    .await;
    assert_eq!(count_calls(&env.fake), 3);
    env.fake.script("sandbox_exec", vec![result_file(DONE)]);
    env.store
        .set_status(&id, Status::Backlog, None, "owner")
        .unwrap();
    bounded(env.runner.wait_idle()).await;
}

#[tokio::test(start_paused = true)]
async fn a_message_whose_line_never_landed_ends_the_step_after_a_recount() {
    let env = setup(1);
    let id = agent_reading(&env, &replay("the prompt")).await;
    let no_count = Ok(json!({"exit_code": 1, "stdout": "", "stderr": "no such file"}));
    env.fake.script(
        "sandbox_exec",
        vec![
            Err(OshError::TimedOut("call timed out".into())),
            no_count,
            // The backstop's recount: the prompt alone.
            counted("1\n"),
            result_file(DONE),
        ],
    );
    let e = env.runner.message(&id, say("m1")).await.unwrap_err();
    assert!(matches!(e, MessageError::MaybeUnsent(_)), "{e:?}");
    env.fake.output(
        "j-agent",
        &format!("{}{}", replay("the prompt"), result_line("success")),
    );
    bounded(env.runner.wait_idle()).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert_eq!(calls_of(&env.fake, "job_cancel").len(), 1);
    assert_eq!(count_calls(&env.fake), 2);
    assert!(
        has_owner_note(
            &t,
            "message to the agent, not read before the step ended: m1"
        ),
        "{:#?}",
        t.history
    );
}

#[tokio::test(start_paused = true)]
async fn a_failed_follow_of_an_inbox_step_cancels_its_job_once() {
    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Personal);
    script_inbox_run(&env.fake);
    let mut polls = vec![running(), exited(0), running()];
    polls.push(bad());
    env.fake.script("job_status", polls);
    env.fake.script("job_cancel", vec![bad()]);
    env.fake.output("j-agent", &replay("the prompt"));
    bounded(run_once(&env)).await;
    let r = blocked_reason(&ticket(&env, &id));
    assert!(r.contains("cannot follow job"), "{r}");
    let cancels = calls_of(&env.fake, "job_cancel");
    assert_eq!(cancels.len(), 1, "{cancels:?}");
    assert_eq!(cancels[0]["job"], "j-agent");
}

// ---- Kept session and queue ----

/// A `result` line that also names the Claude session.
fn result_in_session(session: &str) -> String {
    format!(
        "{}\n",
        json!({"type":"result","subtype":"success","is_error":false,"num_turns":3,
            "total_cost_usd":0.5,"result":"did it","session_id":session})
    )
}

/// A run to `in_review` whose agent step reports session `s-9`.
async fn run_with_session(env: &Env) -> String {
    let id = queued(env, Priority::Normal, Context::Personal);
    script_inbox_run(&env.fake);
    env.fake.output(
        "j-agent",
        &format!("{}{}", replay("the prompt"), result_in_session("s-9")),
    );
    bounded(run_once(env)).await;
    assert_eq!(ticket(env, &id).status, Status::InReview);
    id
}

fn kept_s9() -> KeptSession {
    KeptSession {
        id: "s-9".into(),
        step: "agent".into(),
        cost_usd: 0.5,
    }
}

#[tokio::test(start_paused = true)]
async fn a_run_keeps_the_agent_steps_session() {
    let env = setup(1);
    let id = run_with_session(&env).await;
    assert_eq!(env.state.ticket(&id).session, Some(kept_s9()));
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
    let id = run_with_session(&env).await;
    let reopened = RunnerState::open(env.dir.path().join("runner-state.json")).unwrap();
    assert_eq!(reopened.ticket(&id).session, Some(kept_s9()));
    let status = RunnerStatus::default();
    let runner = Runner::new_with(
        env.store.clone(),
        OshClient::new(env.fake.clone()),
        env.cfg.clone(),
        reopened.clone(),
        POLL,
        RunnerExtras {
            status: status.clone(),
            ..Default::default()
        },
    );
    runner.resume().await;
    assert_eq!(reopened.ticket(&id).session, Some(kept_s9()));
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

fn q(text: &str) -> Queued {
    Queued {
        text: text.into(),
        target: None,
        queued_at: time::OffsetDateTime::UNIX_EPOCH,
        images: vec![],
    }
}

fn lint_appended(id: &str) -> Value {
    json!([
        "sh",
        "-c",
        APPEND_SCRIPT,
        "sh",
        files(id).inbox(),
        user_line("also run lint")
    ])
}

#[tokio::test(start_paused = true)]
async fn queued_messages_go_in_after_the_prompt_replay() {
    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Personal);
    env.state
        .update_ticket(&id, |s| s.queue.push(q("also run lint")))
        .unwrap();
    script_inbox_run(&env.fake);
    env.runner.tick().await;
    // Nothing goes in before the prompt is replayed.
    eventually(|| agent_reads(&env.fake) >= 3).await;
    assert!(appends(&env.fake).is_empty());
    env.fake.output("j-agent", &replay("the prompt"));
    eventually(|| !appends(&env.fake).is_empty()).await;
    assert_eq!(appends(&env.fake), vec![lint_appended(&id)]);
    assert!(env.state.ticket(&id).queue.is_empty());
    // The prompt's result alone does not end the step: the message is not read yet.
    let first = format!("{}{}", replay("the prompt"), result_line("success"));
    env.fake.output("j-agent", &first);
    let n = agent_reads(&env.fake);
    eventually(|| agent_reads(&env.fake) >= n + 5).await;
    assert!(calls_of(&env.fake, "job_cancel").is_empty());
    env.fake.output(
        "j-agent",
        &format!(
            "{first}{}{}",
            replay("also run lint"),
            result_line("success")
        ),
    );
    bounded(env.runner.wait_idle()).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert_eq!(appends(&env.fake).len(), 1);
    assert_eq!(calls_of(&env.fake, "job_cancel").len(), 1);
    assert!(!mentions_messages(&t), "{:#?}", t.history);
}

#[tokio::test(start_paused = true)]
async fn the_queue_survives_a_restart() {
    let env = setup(1);
    let id = working_at_agent(&env, |_| {});
    env.state
        .update_ticket(&id, |s| s.queue.push(q("also run lint")))
        .unwrap();
    let state = RunnerState::open(env.dir.path().join("runner-state.json")).unwrap();
    assert_eq!(state.ticket(&id).queue, vec![q("also run lint")]);
    let runner = Runner::new_with(
        env.store.clone(),
        OshClient::new(env.fake.clone()),
        env.cfg.clone(),
        state.clone(),
        POLL,
        RunnerExtras::default(),
    );
    let counted = Ok(json!({"exit_code": 0, "stdout": "1\n", "stderr": ""}));
    env.fake
        .script("sandbox_exec", vec![counted, result_file(DONE)]);
    env.fake.script("job_status", vec![running()]);
    script_agent_cancel(&env.fake);
    let first = format!("{}{}", replay("the prompt"), result_line("success"));
    env.fake.output("j-agent", &first);
    runner.resume().await;
    eventually(|| !appends(&env.fake).is_empty()).await;
    assert_eq!(appends(&env.fake), vec![lint_appended(&id)]);
    env.fake.output(
        "j-agent",
        &format!(
            "{first}{}{}",
            replay("also run lint"),
            result_line("success")
        ),
    );
    bounded(runner.wait_idle()).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert!(state.ticket(&id).queue.is_empty());
    assert!(!mentions_messages(&t), "{:#?}", t.history);
}

/// A ticket whose run is past its last Claude step (at `check-result`), with a queued
/// message and a kept session; resumed, its result reads `result`.
async fn queue_left_at_the_end(env: &Env, result: &str) -> String {
    let id = working_at_agent(env, |plan| {
        // No retry: a stuck result blocks.
        plan.attempts = 0;
        plan.index = plan
            .steps
            .iter()
            .position(|s| s.name == "check-result")
            .unwrap();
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
    env.fake.script("sandbox_exec", vec![result_file(result)]);
    env.runner.resume().await;
    bounded(env.runner.wait_idle()).await;
    id
}

const FOLLOW_UP_NOTE: &str = "runner: follow-up run for the owner's message";

#[tokio::test(start_paused = true)]
async fn a_queue_left_at_the_end_starts_a_follow_up() {
    let env = setup(1);
    let id = queue_left_at_the_end(&env, DONE).await;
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
    let id = queue_left_at_the_end(&env, r#"{"status":"stuck","reason":"no db"}"#).await;
    let t = ticket(&env, &id);
    let why = blocked_reason(&t);
    assert!(why.contains("no db"), "{why}");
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
    let images = env.dir.path().join("shares/.message-images").join(&id);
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

#[tokio::test(start_paused = true)]
async fn a_message_written_but_not_taken_off_the_queue_is_never_written_twice() {
    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Personal);
    env.state
        .update_ticket(&id, |s| s.queue.push(q("also run lint")))
        .unwrap();
    script_inbox_run(&env.fake);
    env.runner.tick().await;
    eventually(|| agent_reads(&env.fake) >= 3).await;
    // The state file cannot be written: a folder sits where its temp file goes.
    let tmp = env.dir.path().join("runner-state.json.tmp");
    std::fs::create_dir(&tmp).unwrap();
    env.fake.output("j-agent", &replay("the prompt"));
    eventually(|| !appends(&env.fake).is_empty()).await;
    let n = agent_reads(&env.fake);
    eventually(|| agent_reads(&env.fake) >= n + 5).await;
    assert_eq!(appends(&env.fake), vec![lint_appended(&id)]);
    assert_eq!(env.state.ticket(&id).queue, vec![q("also run lint")]);
    // Once the file can be written, the message comes off the queue, still written once.
    std::fs::remove_dir(&tmp).unwrap();
    eventually(|| env.state.ticket(&id).queue.is_empty()).await;
    env.fake.output(
        "j-agent",
        &format!(
            "{}{}{}{}",
            replay("the prompt"),
            result_line("success"),
            replay("also run lint"),
            result_line("success")
        ),
    );
    bounded(env.runner.wait_idle()).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert_eq!(appends(&env.fake).len(), 1);
}

// ---- Follow-up runs ----

const FOLLOW_UP_LOST: &str = "could not continue the agent's session for the owner's message";

fn kept_s1() -> KeptSession {
    KeptSession {
        id: "s-1".into(),
        step: "agent".into(),
        cost_usd: 0.4,
    }
}

/// A ticket that has been `from` after an earlier run, now `queued` for a follow-up: the
/// kept session `s-1` (~$0.40 so far), "fix the typo" queued, `start = FollowUp`.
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

/// The follow-up job's output: its first line replayed, then a result whose session
/// total is $0.60.
fn follow_up_output() -> String {
    format!(
        "{}{}\n",
        replay("The owner sent you a message after your work ended: fix the typo"),
        json!({"type":"result","subtype":"success","is_error":false,"num_turns":3,
            "total_cost_usd":0.6,"result":"fixed","session_id":"s-1"})
    )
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

fn resumes_s1(argv: &[String]) -> bool {
    argv.windows(2).any(|w| w[0] == "--resume" && w[1] == "s-1")
}

#[tokio::test(start_paused = true)]
async fn a_follow_up_run_passes_and_ends_in_review() {
    for from in [Status::InReview, Status::Blocked, Status::Backlog] {
        let env = setup(1);
        let id = follow_up_ticket(&env, from);
        script_inbox_run(&env.fake);
        env.fake.output("j-agent", &follow_up_output());
        bounded(run_once(&env)).await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{from:?}: {:#?}", t.history);
        let a = exec_argvs(&env);
        assert_eq!(a.len(), 3, "{a:#?}");
        assert!(a[0][2].contains("git worktree add"), "{:?}", a[0]);
        assert_eq!(a[1][2], CLAUDE_STEP_SCRIPT);
        assert!(resumes_s1(&a[1]), "{:?}", a[1]);
        assert!(reads_result(&json!(a[2])), "{:?}", a[2]);
        assert!(
            has_note(&t, "comment: runner: follow-up: 3 turns, ~$0.20 (estimate)"),
            "{:#?}",
            t.history
        );
        let s = env.state.ticket(&id);
        assert_eq!(s.start, None);
        assert!(s.queue.is_empty(), "{:?}", s.queue);
        assert_eq!(s.session.as_ref().map(|k| k.cost_usd), Some(0.6));
        assert!(appends(&env.fake).is_empty());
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
    script_inbox_run(&env.fake);
    env.fake.output("j-agent", &follow_up_output());
    let (seen, h) = record_steps(&env, &id);
    bounded(run_once(&env)).await;
    h.abort();
    let seen = seen.lock().unwrap().clone();
    let of = |n: &str| seen.iter().find(|s| s.0 == n).map(|s| s.1);
    assert_eq!(of(FOLLOW_UP), Some(FirstLine::Owner), "{seen:?}");
    assert_eq!(of("prepare"), Some(FirstLine::Prompt), "{seen:?}");
}

#[tokio::test(start_paused = true)]
async fn a_quick_turn_is_shown_with_its_first_line_as_the_owners() {
    let env = setup(1);
    let id = quick_ticket(&env);
    script_quick(&env.fake, "");
    env.fake.output("j-q", &quick_output());
    let (seen, h) = record_steps(&env, &id);
    bounded(run_once(&env)).await;
    h.abort();
    let seen = seen.lock().unwrap().clone();
    assert!(
        seen.iter()
            .any(|s| s.0 == QUICK_TURN && s.1 == FirstLine::Owner),
        "{seen:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_follow_up_that_blocks_ends_blocked() {
    let env = setup(1);
    let id = follow_up_ticket(&env, Status::InReview);
    env.fake
        .script("sandbox_apply", vec![Ok(json!({"name": "x"}))]);
    env.fake.script(
        "sandbox_exec",
        vec![
            job("j-prepare"),
            job("j-agent"),
            result_file(r#"{"status":"stuck","reason":"cannot find the typo"}"#),
        ],
    );
    env.fake
        .script("job_status", vec![running(), exited(0), running()]);
    script_agent_cancel(&env.fake);
    env.fake.output("j-agent", &follow_up_output());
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
        RunnerExtras::default(),
    );
    runner.resume().await;
    assert_eq!(state.ticket(&id).start, Some(Mode::FollowUp));
    script_inbox_run(&env.fake);
    env.fake.output("j-agent", &follow_up_output());
    runner.tick().await;
    bounded(runner.wait_idle()).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    let a = exec_argvs(&env);
    assert!(resumes_s1(&a[1]), "{:?}", a[1]);
    assert!(!has_note(
        &t,
        "comment: runner: agent: 3 turns, ~$0.60 (estimate)"
    ));
    assert_eq!(state.ticket(&id).start, None);
}

#[tokio::test(start_paused = true)]
async fn a_follow_up_whose_session_is_gone_is_a_roadblock() {
    let env = setup(1);
    let id = follow_up_ticket(&env, Status::InReview);
    let gone = json!({"type":"result","subtype":"error_during_execution","is_error":true,
        "num_turns":0,"total_cost_usd":0.0,
        "result":"No conversation found with session ID: s-1"});
    env.fake
        .script("sandbox_apply", vec![Ok(json!({"name": "x"}))]);
    // Its report says so: no other call is needed.
    env.fake
        .script("sandbox_exec", vec![job("j-prepare"), job("j-agent")]);
    env.fake
        .script("job_status", vec![running(), exited(0), exited(1)]);
    env.fake.output("j-agent", &format!("{gone}\n"));
    bounded(run_once(&env)).await;
    assert_eq!(blocked_reason(&ticket(&env, &id)), FOLLOW_UP_LOST);
    // The message was never read: it stays queued for the ticket's next run.
    let s = env.state.ticket(&id);
    assert_eq!(s.queue, vec![q("fix the typo")]);
    assert_eq!(s.start, None);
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
    script_inbox_run(&env.fake);
    env.fake.output(
        "j-agent",
        &format!("{}{}", replay("the prompt"), result_line("success")),
    );
    env.runner.tick().await;
    eventually(|| !appends(&env.fake).is_empty()).await;
    env.fake.output(
        "j-agent",
        &format!(
            "{}{}{}{}",
            replay("the prompt"),
            result_line("success"),
            replay("fix the typo"),
            result_line("success")
        ),
    );
    bounded(env.runner.wait_idle()).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert!(
        has_note(&t, "comment: runner: follow-up dropped: no agent session"),
        "{:#?}",
        t.history
    );
    let a = exec_argvs(&env);
    assert!(!a[1].iter().any(|x| x == "--resume"), "{:?}", a[1]);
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

/// A follow-up whose job exits 1 printing `out`, with no result file left.
async fn follow_up_failing(env: &Env, out: &str) -> String {
    let id = follow_up_ticket(env, Status::InReview);
    env.fake
        .script("sandbox_apply", vec![Ok(json!({"name": "x"}))]);
    let no_file = Ok(json!({"exit_code": 1, "stdout": "", "stderr": "No such file"}));
    env.fake.script(
        "sandbox_exec",
        vec![job("j-prepare"), job("j-agent"), no_file],
    );
    env.fake
        .script("job_status", vec![running(), exited(0), exited(1)]);
    env.fake.output("j-agent", out);
    bounded(run_once(env)).await;
    id
}

#[tokio::test(start_paused = true)]
async fn a_follow_up_whose_session_is_gone_without_a_report_is_a_roadblock() {
    let env = setup(1);
    let id = follow_up_failing(&env, "No conversation found with session ID: s-1\n").await;
    assert_eq!(blocked_reason(&ticket(&env, &id)), FOLLOW_UP_LOST);
    let reads = calls_of(&env.fake, "sandbox_exec");
    assert!(reads_result(&reads[2]["argv"]), "{reads:#?}");
    assert_eq!(env.state.ticket(&id).queue, vec![q("fix the typo")]);
}

#[tokio::test(start_paused = true)]
async fn a_follow_up_that_fails_after_working_is_a_failed_step() {
    let env = setup(1);
    let failed = json!({"type":"result","subtype":"error_during_execution","is_error":true,
        "num_turns":12,"total_cost_usd":0.9,"result":"API Error: overloaded"});
    let out = format!(
        "{}{failed}\n",
        replay("The owner sent you a message after your work ended: fix the typo")
    );
    let id = follow_up_failing(&env, &out).await;
    let why = blocked_reason(&ticket(&env, &id));
    assert_ne!(why, FOLLOW_UP_LOST);
    assert!(
        why.starts_with("stage follow-up failed with exit code 1"),
        "{why}"
    );
    assert!(why.contains("API Error: overloaded"), "{why}");
    // The message was delivered: it is not queued again.
    assert!(env.state.ticket(&id).queue.is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_follow_up_killed_after_working_is_a_failed_step() {
    let env = setup(1);
    let out = format!(
        "{}Killed\n",
        replay("The owner sent you a message after your work ended: fix the typo")
    );
    let id = follow_up_failing(&env, &out).await;
    let why = blocked_reason(&ticket(&env, &id));
    assert!(
        why.starts_with("stage follow-up failed with exit code 1"),
        "{why}"
    );
    assert!(env.state.ticket(&id).queue.is_empty());
}

// ---- Quick turns ----

use millhouse::runner_state::QuickTurn;

const QUICK_CHANGED: &str = "files changed; a follow-up run would check and push them";
const QUICK_FIRST: &str = "The owner sent you a message after your work ended: why X?";

/// An `in_review` ticket after an earlier run: the kept session `s-1` (~$0.40 so far),
/// "why X?" queued, `start = Quick`.
fn quick_ticket<T: OshTransport>(env: &Env<T>) -> String {
    let id = queued(env, Priority::Normal, Context::Personal);
    env.store
        .set_status(&id, Status::InReview, None, "runner")
        .unwrap();
    env.store
        .set_pr_url(&id, "https://github.com/o/app/pull/7", "runner")
        .unwrap();
    env.state
        .update_ticket(&id, |s| {
            s.session = Some(kept_s1());
            s.queue.push(q("why X?"));
            s.start = Some(Mode::Quick);
        })
        .unwrap();
    id
}

/// The quick turn's output: its first line `first` replayed, then a result whose session
/// total is $0.60.
fn quick_output_for(first: &str) -> String {
    format!(
        "{}{}\n",
        replay(first),
        json!({"type":"result","subtype":"success","is_error":false,"num_turns":3,
            "total_cost_usd":0.6,"result":"because Y","session_id":"s-1"})
    )
}

fn quick_output() -> String {
    quick_output_for(QUICK_FIRST)
}

/// `git status --porcelain` printing `out`.
fn git_status(out: &str) -> Result<Value, OshError> {
    Ok(json!({"exit_code": 0, "stdout": out, "stderr": ""}))
}

/// The quick turn's job `j-q` keeps running until its result follows its first line;
/// `git status` then prints `changes`.
fn script_quick(fake: &FakeTransport, changes: &str) {
    fake.script("sandbox_exec", vec![job("j-q"), git_status(changes)]);
    fake.script("job_status", vec![running()]);
    fake.script(
        "job_cancel",
        vec![Ok(json!({"job": "j-q", "state": "cancelled"}))],
    );
}

fn status_lines(t: &Ticket) -> usize {
    t.history.iter().filter(|h| h.text.contains("→")).count()
}

fn is_git_status(argv: &[String], id: &str) -> bool {
    argv == ["git", "-C", &files(id).worktree(), "status", "--porcelain"]
}

#[tokio::test(start_paused = true)]
async fn a_quick_turn_keeps_the_status() {
    let env = setup(1);
    let id = quick_ticket(&env);
    let lines = status_lines(&ticket(&env, &id));
    script_quick(&env.fake, "");
    env.fake.output("j-q", &quick_output());
    bounded(run_once(&env)).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert_eq!(status_lines(&t), lines, "{:#?}", t.history);
    assert!(calls_of(&env.fake, "sandbox_apply").is_empty());
    let a = exec_argvs(&env);
    assert_eq!(a.len(), 2, "{a:#?}");
    assert_eq!(a[0][2], CLAUDE_STEP_SCRIPT);
    assert_eq!(a[0][4], files(&id).quick_result());
    assert!(resumes_s1(&a[0]), "{:?}", a[0]);
    assert!(!a[0].iter().any(|x| x == "--settings"), "{:?}", a[0]);
    assert!(is_git_status(&a[1], &id), "{:?}", a[1]);
    assert!(
        has_note(
            &t,
            "comment: runner: quick turn: 3 turns, ~$0.20 (estimate)"
        ),
        "{:#?}",
        t.history
    );
    let s = env.state.ticket(&id);
    assert_eq!(s.start, None);
    assert_eq!(s.quick, None);
    assert!(s.queue.is_empty(), "{:?}", s.queue);
    assert_eq!(s.session.as_ref().map(|k| k.cost_usd), Some(0.6));
    assert!(env.state.get(&id).is_none());
    assert!(env.status.steps().is_empty());
    assert_eq!(env.status.chat_of(&id).and_then(|c| c.notice), None);
}

#[tokio::test(start_paused = true)]
async fn a_quick_turn_that_changed_files_says_so() {
    let env = setup(1);
    let id = quick_ticket(&env);
    script_quick(&env.fake, " M src/x.rs\n");
    env.fake.output("j-q", &quick_output());
    bounded(run_once(&env)).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert!(
        has_note(&t, &format!("comment: runner: quick turn: {QUICK_CHANGED}")),
        "{:#?}",
        t.history
    );
    let chats = env.status.chats();
    assert_eq!(
        chats
            .iter()
            .find(|(k, _)| *k == id)
            .and_then(|(_, c)| c.notice.as_deref()),
        Some(QUICK_CHANGED)
    );
}

#[tokio::test(start_paused = true)]
async fn a_quick_turn_takes_a_slot() {
    let env = setup(1);
    let id = quick_ticket(&env);
    script_quick(&env.fake, "");
    env.fake.script("sandbox_apply", vec![unreachable()]);
    env.runner.tick().await;
    eventually(|| !calls_of(&env.fake, "job_status").is_empty()).await;
    let other = queued(&env, Priority::Urgent, Context::Personal);
    env.runner.tick().await;
    assert_eq!(ticket(&env, &other).status, Status::Queued);
    assert!(calls_of(&env.fake, "sandbox_apply").is_empty());
    env.fake.output("j-q", &quick_output());
    bounded(env.runner.wait_idle()).await;
    assert_eq!(ticket(&env, &id).status, Status::InReview);
    bounded(run_once(&env)).await;
    let t = ticket(&env, &other);
    assert!(
        t.history.iter().any(|h| h.text.contains("runner: started")),
        "{:#?}",
        t.history
    );
}

/// A ticket whose quick turn, job `j-q`, was in flight when the runner stopped; `out`
/// is that job's output.
async fn quick_cut(out: &str) -> (Env, String) {
    quick_cut_with(Some("j-q"), &[], out).await
}

/// As `quick_cut`, for a turn with job `job` (none: osh may or may not have started it)
/// and the messages `typed` into it after its first line.
async fn quick_cut_with(job: Option<&str>, typed: &[&str], out: &str) -> (Env, String) {
    let env = setup(1);
    let id = quick_ticket(&env);
    let turn = QuickTurn {
        job: job.map(String::from),
        text: "why X?".into(),
        typed: typed.iter().map(|t| t.to_string()).collect(),
    };
    env.state
        .update_ticket(&id, |s| {
            s.queue.clear();
            s.start = None;
            s.quick = Some(turn);
        })
        .unwrap();
    env.fake.output("j-q", out);
    env.fake.script(
        "job_cancel",
        vec![Ok(json!({"job": "j-q", "state": "cancelled"}))],
    );
    env.runner.resume().await;
    bounded(env.runner.wait_idle()).await;
    (env, id)
}

const QUICK_UNREAD: &str =
    "message to the agent, not read before the quick turn was cut by a restart: why X?";

#[tokio::test(start_paused = true)]
async fn a_quick_turn_cut_by_a_restart_keeps_an_unread_message() {
    let (env, id) = quick_cut("").await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert!(has_owner_note(&t, QUICK_UNREAD), "{:#?}", t.history);
    assert!(
        has_note(&t, "comment: runner: quick turn cut by a restart"),
        "{:#?}",
        t.history
    );
    let cancels = calls_of(&env.fake, "job_cancel");
    assert_eq!(cancels.len(), 1, "{cancels:#?}");
    assert_eq!(cancels[0]["job"], "j-q");
    assert_eq!(env.state.ticket(&id).quick, None);

    let (env, id) = quick_cut(&replay(QUICK_FIRST)).await;
    let t = ticket(&env, &id);
    assert!(!mentions_messages(&t), "{:#?}", t.history);
    assert!(has_note(&t, "comment: runner: quick turn cut by a restart"));
    assert_eq!(calls_of(&env.fake, "job_cancel").len(), 1);
    assert_eq!(env.state.ticket(&id).quick, None);
}

#[tokio::test(start_paused = true)]
async fn moving_the_ticket_during_a_quick_turn_cancels_it() {
    let cases = [Status::Done, Status::Queued, Status::Backlog]
        .into_iter()
        .flat_map(|to| [(to, false), (to, true)]);
    for (to, read) in cases {
        let env = setup(1);
        let id = quick_ticket(&env);
        script_quick(&env.fake, "");
        // Claude has read the first line, or nothing yet; no result either way.
        let out = if read {
            replay(QUICK_FIRST)
        } else {
            String::new()
        };
        env.fake.output("j-q", &out);
        env.runner.tick().await;
        eventually(|| !calls_of(&env.fake, "job_status").is_empty()).await;
        env.store.set_status(&id, to, None, "owner").unwrap();
        let lines = status_lines(&ticket(&env, &id));
        bounded(env.runner.wait_idle()).await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, to, "{to:?}: {:#?}", t.history);
        assert_eq!(status_lines(&t), lines, "{to:?}: {:#?}", t.history);
        let cancels = calls_of(&env.fake, "job_cancel");
        assert_eq!(cancels.len(), 1, "{to:?}: {cancels:#?}");
        assert_eq!(cancels[0]["job"], "j-q");
        assert!(!exec_argvs(&env).iter().any(|a| is_git_status(a, &id)));
        let s = env.state.ticket(&id);
        assert_eq!(s.quick, None);
        assert_eq!(s.start, None);
        assert!(env.status.steps().is_empty());
        // An unread message goes to the coming run of a queued ticket, else it is kept
        // as an owner comment; a read one is not kept.
        let note = "message to the agent, not read before the quick turn was cancelled: why X?";
        let (queue, kept) = match (read, to) {
            (true, _) => (vec![], false),
            (false, Status::Queued) => (vec![q("why X?")], false),
            (false, _) => (vec![], true),
        };
        assert_eq!(s.queue, queue, "{to:?} read={read}");
        assert_eq!(
            has_owner_note(&t, note),
            kept,
            "{to:?} read={read}: {:#?}",
            t.history
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_quick_turn_whose_session_is_gone_keeps_the_message() {
    let env = setup(1);
    let id = quick_ticket(&env);
    let lines = status_lines(&ticket(&env, &id));
    let gone = json!({"type":"result","subtype":"error_during_execution","is_error":true,
        "num_turns":0,"total_cost_usd":0.0,
        "result":"No conversation found with session ID: s-1"});
    env.fake.script("sandbox_exec", vec![job("j-q")]);
    env.fake.script("job_status", vec![exited(1)]);
    env.fake.output("j-q", &format!("{gone}\n"));
    bounded(run_once(&env)).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert_eq!(status_lines(&t), lines, "{:#?}", t.history);
    assert!(
        has_note(
            &t,
            "comment: runner: quick turn: could not continue the agent's session"
        ),
        "{:#?}",
        t.history
    );
    assert!(
        has_owner_note(&t, "message to the agent, not read: why X?"),
        "{:#?}",
        t.history
    );
    let s = env.state.ticket(&id);
    assert!(s.queue.is_empty(), "{:?}", s.queue);
    assert_eq!((s.start, s.quick), (None, None));
    assert_eq!(exec_argvs(&env).len(), 1);
}

/// What Claude Code prints when the subscription limit refuses the call.
fn quick_limit_hit() -> String {
    let v = json!({"type": "result", "subtype": "success", "is_error": true,
        "api_error": "usage_limit_reached", "api_error_status": 429,
        "num_turns": 1, "total_cost_usd": 0.0,
        "result": "You've hit your session limit · resets 3pm (Europe/Berlin)"});
    format!("{}{v}\n", replay(QUICK_FIRST))
}

#[tokio::test(start_paused = true)]
async fn a_quick_turn_respects_a_usage_limit_pause() {
    let env = setup(1);
    let id = quick_ticket(&env);
    script_quick(&env.fake, "");
    env.fake.output("j-q", &quick_limit_hit());
    bounded(run_once(&env)).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert!(
        t.history.iter().any(|h| h.actor == "runner"
            && h.text
                .starts_with("comment: runner: quick turn: Claude usage limit reached")),
        "{:#?}",
        t.history
    );
    assert!(!env.status.pauses().is_empty());
    assert!(env.state.get(&id).is_none());
    // The message waits for the pause to end; until then no quick turn starts.
    let s = env.state.ticket(&id);
    assert_eq!(s.start, Some(Mode::Quick));
    assert_eq!(s.queue, vec![q("why X?")]);
    assert_eq!(s.quick, None);
    let n = exec_argvs(&env).len();
    bounded(run_once(&env)).await;
    assert_eq!(exec_argvs(&env).len(), n);
    assert_eq!(env.state.ticket(&id).start, Some(Mode::Quick));
}

#[tokio::test(start_paused = true)]
async fn a_quick_turn_that_hits_its_budget_keeps_the_status() {
    let env = setup(1);
    let id = quick_ticket(&env);
    let lines = status_lines(&ticket(&env, &id));
    script_quick(&env.fake, "");
    let over = json!({"type":"result","subtype":"error_max_budget_usd","is_error":true,
        "num_turns":4,"total_cost_usd":2.0,"result":"","session_id":"s-1"});
    env.fake
        .output("j-q", &format!("{}{over}\n", replay(QUICK_FIRST)));
    bounded(run_once(&env)).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert_eq!(status_lines(&t), lines, "{:#?}", t.history);
    assert!(
        has_note(
            &t,
            "comment: runner: quick turn hit its budget (~$2.00, estimate)"
        ),
        "{:#?}",
        t.history
    );
    assert_eq!(env.state.ticket(&id).quick, None);
}

#[tokio::test(start_paused = true)]
async fn a_run_of_the_ticket_waits_for_its_quick_turn() {
    let env = setup(2);
    let id = quick_ticket(&env);
    script_quick(&env.fake, "");
    env.fake.script("sandbox_apply", vec![unreachable()]);
    env.runner.tick().await;
    eventually(|| !calls_of(&env.fake, "job_status").is_empty()).await;
    // The owner queues the ticket: its run never starts beside the quick turn.
    env.store
        .set_status(&id, Status::Queued, None, "owner")
        .unwrap();
    env.runner.tick().await;
    bounded(env.runner.wait_idle()).await;
    bounded(run_once(&env)).await;
    let calls = env.fake.calls();
    let at = |tool: &str| calls.iter().position(|(t, _)| t == tool);
    let (cancel, apply) = (at("job_cancel"), at("sandbox_apply"));
    assert!(cancel.is_some() && apply.is_some(), "{calls:#?}");
    assert!(cancel < apply, "{calls:#?}");
}

#[tokio::test(start_paused = true)]
async fn a_question_in_a_quick_turn_becomes_a_runner_comment() {
    let env = setup(1);
    let id = quick_ticket(&env);
    env.fake.answer_no_question(false);
    script_quick(&env.fake, "");
    env.fake.script(
        "sandbox_exec",
        vec![
            job("j-q"),
            result_file(r#"{"question":"which db?"}"#),
            git_status(""),
        ],
    );
    env.fake.output("j-q", &quick_output());
    bounded(run_once(&env)).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert!(t.question.is_none());
    assert!(
        has_note(
            &t,
            "comment: runner: quick turn: the agent asked: which db?"
        ),
        "{:#?}",
        t.history
    );
    let a = exec_argvs(&env);
    assert_eq!(a[1], ["cat", &files(&id).question()]);
}

#[tokio::test(start_paused = true)]
async fn messages_left_after_a_quick_turn_start_the_next_one() {
    let env = setup(1);
    let id = quick_ticket(&env);
    env.state
        .update_ticket(&id, |s| s.queue.push(q("and Y?")))
        .unwrap();
    script_quick(&env.fake, "");
    // The job ends at the first look: "and Y?" never went in.
    env.fake.script("job_status", vec![exited(0)]);
    env.fake.output("j-q", &quick_output());
    bounded(run_once(&env)).await;
    let s = env.state.ticket(&id);
    assert_eq!(s.queue, vec![q("and Y?")]);
    assert_eq!(s.start, Some(Mode::Quick));
    assert_eq!(env.status.chat_of(&id).unwrap().start, Some(Mode::Quick));
    env.fake
        .script("sandbox_exec", vec![job("j-q2"), git_status("")]);
    env.fake.output(
        "j-q2",
        &quick_output_for("The owner sent you a message after your work ended: and Y?"),
    );
    bounded(run_once(&env)).await;
    let a = exec_argvs(&env);
    assert_eq!(a.len(), 4, "{a:#?}");
    assert!(resumes_s1(&a[2]), "{:?}", a[2]);
    let s = env.state.ticket(&id);
    assert!(s.queue.is_empty(), "{:?}", s.queue);
    assert_eq!(s.start, None);
    assert_eq!(ticket(&env, &id).status, Status::InReview);
}

#[tokio::test(start_paused = true)]
async fn a_quick_start_survives_a_restart() {
    let env = setup(1);
    let id = quick_ticket(&env);
    env.runner.resume().await;
    assert_eq!(env.state.ticket(&id).start, Some(Mode::Quick));
}

const QUICK_UNCLEAR: &str = "runner: quick turn: lost contact with osh while starting it; \
     it may be running unwatched in the sandbox, check it";
const QUICK_UNCLEAR_RESTART: &str = "runner: quick turn: the runner restarted while starting \
     it; it may be running unwatched in the sandbox, check it";
const QUICK_MAYBE_READ: &str =
    "message to the agent, maybe read (the quick turn may be running unwatched): why X?";

#[tokio::test(start_paused = true)]
async fn a_quick_turn_osh_may_have_started_is_never_started_again() {
    for e in [unreachable(), timed_out()] {
        let env = setup(1);
        let id = quick_ticket(&env);
        env.state
            .update_ticket(&id, |s| s.queue.push(q("and Y?")))
            .unwrap();
        env.fake.script("sandbox_exec", vec![e]);
        bounded(run_once(&env)).await;
        bounded(run_once(&env)).await;
        let t = ticket(&env, &id);
        assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
        assert_eq!(calls_of(&env.fake, "sandbox_exec").len(), 1);
        assert!(
            has_note(&t, &format!("comment: {QUICK_UNCLEAR}")),
            "{:#?}",
            t.history
        );
        assert!(has_owner_note(&t, QUICK_MAYBE_READ), "{:#?}", t.history);
        // The message is never sent again; the one behind it waits for the owner.
        let s = env.state.ticket(&id);
        assert_eq!(s.queue, vec![q("and Y?")]);
        assert_eq!((s.start, s.quick), (None, None));
    }
    // A plain refusal did not start it: the message stays first in the queue.
    let env = setup(1);
    let id = quick_ticket(&env);
    env.fake
        .script("sandbox_exec", vec![Err(OshError::Refused("no".into()))]);
    bounded(run_once(&env)).await;
    let t = ticket(&env, &id);
    assert!(
        has_note(
            &t,
            "comment: runner: quick turn could not start: osh refused: no"
        ),
        "{:#?}",
        t.history
    );
    assert!(!mentions_messages(&t), "{:#?}", t.history);
    let s = env.state.ticket(&id);
    assert_eq!(s.queue, vec![q("why X?")]);
    assert_eq!((s.start, s.quick), (None, None));
}

/// Passes calls to the fake, but a job start never answers.
struct NoJobReply {
    fake: Arc<FakeTransport>,
}

impl OshTransport for NoJobReply {
    async fn call(&self, tool: &str, args: Value) -> Result<Value, OshError> {
        let start = tool == "sandbox_exec" && args["wait_secs"] == 0;
        let r = self.fake.call(tool, args).await;
        if start {
            std::future::pending::<()>().await;
        }
        r
    }
}

#[tokio::test(start_paused = true)]
async fn a_quick_turn_is_marked_before_its_job_is_asked_for() {
    let env = setup_transport(1, PERSONAL, |fake, _| NoJobReply { fake });
    let id = quick_ticket(&env);
    env.runner.tick().await;
    eventually(|| !calls_of(&env.fake, "sandbox_exec").is_empty()).await;
    let s = env.state.ticket(&id);
    let marked = QuickTurn {
        job: None,
        text: "why X?".into(),
        typed: vec![],
    };
    assert_eq!(s.quick, Some(marked));
    assert!(s.queue.is_empty(), "{:?}", s.queue);
    assert_eq!(s.start, None);
}

#[tokio::test(start_paused = true)]
async fn a_quick_turn_cut_by_a_restart_while_starting_is_never_started_again() {
    let (env, id) = quick_cut_with(None, &[], "").await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert!(
        has_note(&t, &format!("comment: {QUICK_UNCLEAR_RESTART}")),
        "{:#?}",
        t.history
    );
    assert!(has_owner_note(&t, QUICK_MAYBE_READ), "{:#?}", t.history);
    assert!(calls_of(&env.fake, "job_cancel").is_empty());
    assert!(calls_of(&env.fake, "sandbox_exec").is_empty());
    let s = env.state.ticket(&id);
    assert_eq!((s.start, s.quick), (None, None));
    assert!(s.queue.is_empty(), "{:?}", s.queue);
}

fn cut_unread(text: &str) -> String {
    format!("message to the agent, not read before the quick turn was cut by a restart: {text}")
}

#[tokio::test(start_paused = true)]
async fn a_quick_turn_cut_by_a_restart_keeps_unread_messages_typed_into_it() {
    let typed = ["and Y?", "and Z?"];
    let out = format!("{}{}", replay(QUICK_FIRST), replay("and Y?"));
    let (env, id) = quick_cut_with(Some("j-q"), &typed, &out).await;
    let t = ticket(&env, &id);
    assert!(
        has_owner_note(&t, &cut_unread("and Z?")),
        "{:#?}",
        t.history
    );
    assert!(
        !has_owner_note(&t, &cut_unread("and Y?")),
        "{:#?}",
        t.history
    );
    assert!(
        !has_owner_note(&t, &cut_unread("why X?")),
        "{:#?}",
        t.history
    );
    assert_eq!(env.state.ticket(&id).quick, None);

    let (env, id) = quick_cut_with(Some("j-q"), &typed, "").await;
    let t = ticket(&env, &id);
    for text in ["why X?", "and Y?", "and Z?"] {
        assert!(
            has_owner_note(&t, &cut_unread(text)),
            "{text}: {:#?}",
            t.history
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_message_typed_into_a_quick_turn_is_kept_with_it() {
    let env = setup(1);
    let id = quick_ticket(&env);
    script_quick(&env.fake, "");
    env.fake.output("j-q", &replay(QUICK_FIRST));
    env.runner.tick().await;
    // The inbox takes messages once the first line is replayed.
    eventually(|| {
        calls_of(&env.fake, "job_output")
            .iter()
            .filter(|a| a["job"] == "j-q")
            .count()
            >= 3
    })
    .await;
    assert_eq!(
        env.runner.message(&id, quick("and Y?")).await,
        Ok(Sent::Sent)
    );
    let quick_turn = env.state.ticket(&id).quick.unwrap();
    assert_eq!(quick_turn.job.as_deref(), Some("j-q"));
    assert_eq!(quick_turn.typed, vec!["and Y?"]);
    let out = format!(
        "{}{}{}",
        replay(QUICK_FIRST),
        replay("and Y?"),
        result_in_session("s-1")
    );
    env.fake.output("j-q", &out);
    bounded(env.runner.wait_idle()).await;
    assert_eq!(env.state.ticket(&id).quick, None);
}

#[tokio::test(start_paused = true)]
async fn a_quick_turn_that_panics_lets_later_messages_start_a_turn() {
    let env = setup_transport(1, PERSONAL, |fake, _| PanicOnce {
        fake,
        tool: "job_status",
        done: Default::default(),
    });
    let id = quick_ticket(&env);
    script_quick(&env.fake, "");
    bounded(run_once(&env)).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert!(
        t.history.iter().any(|h| h.actor == "runner"
            && h.text
                .starts_with("comment: runner: quick turn: runner crashed")),
        "{:#?}",
        t.history
    );
    let unread = "message to the agent, not read before the quick turn crashed: why X?";
    assert!(has_owner_note(&t, unread), "{:#?}", t.history);
    let cancels = calls_of(&env.fake, "job_cancel");
    assert_eq!(cancels.len(), 1, "{cancels:#?}");
    assert_eq!(cancels[0]["job"], "j-q");
    assert_eq!(env.state.ticket(&id).quick, None);
    assert_eq!(
        env.runner.message(&id, quick("again")).await,
        Ok(Sent::Started)
    );
}

// ---- Messages to a sub-agent ----

const SUB: &str = "a6f2fde616f365df0";

/// Main's call of tool `name` with `input`, as tool use `id`.
fn main_call(id: &str, name: &str, input: Value) -> String {
    format!(
        "{}\n",
        json!({"type":"assistant","parent_tool_use_id":null,"message":{"content":[
            {"type":"tool_use","id":id,"name":name,"input":input}]}})
    )
}

/// The result of tool use `id`: sub-agent `agent` started, as claude 2.1.331 words it.
fn agent_started(id: &str, agent: &str) -> String {
    let text = format!(
        "Async agent launched successfully.\nagentId: {agent} (internal ID - do not mention \
         to user. Use SendMessage with to: '{agent}', summary: '<5-10 word recap>' to \
         continue this agent.)"
    );
    format!(
        "{}\n",
        json!({"type":"user","parent_tool_use_id":null,"message":{"content":[
            {"type":"tool_result","tool_use_id":id,"content":[{"type":"text","text":text}]}]}})
    )
}

/// The prompt's replay, then main starting sub-agent `SUB` described as "find auth".
fn prompt_and_sub_agent() -> String {
    format!(
        "{}{}{}",
        replay("the prompt"),
        main_call(
            "t1",
            "Agent",
            json!({"description":"find auth","prompt":"look"})
        ),
        agent_started("t1", SUB)
    )
}

fn to_sub(text: &str) -> Message {
    Message {
        agent: Some(SUB.into()),
        ..say(text)
    }
}

fn relayed_line(id: &str, name: &str, text: &str) -> Value {
    json!([
        "sh",
        "-c",
        APPEND_SCRIPT,
        "sh",
        files(id).inbox(),
        user_line(&millhouse::inbox::relay_text(name, SUB, text))
    ])
}

#[tokio::test(start_paused = true)]
async fn a_message_to_a_sub_agent_is_relayed_through_main() {
    let env = setup(1);
    let id = agent_reading(&env, &prompt_and_sub_agent()).await;
    assert_eq!(
        env.runner.message(&id, to_sub("use the cookie")).await,
        Ok(Sent::Sent)
    );
    assert_eq!(
        appends(&env.fake),
        vec![relayed_line(&id, "find auth", "use the cookie")]
    );
    let relay = millhouse::inbox::relay_text("find auth", SUB, "use the cookie");
    env.fake.output(
        "j-agent",
        &format!(
            "{}{}{}{}",
            prompt_and_sub_agent(),
            replay(&relay),
            main_call(
                "s1",
                "SendMessage",
                json!({"to":SUB,"message":"use the cookie"})
            ),
            result_line("success")
        ),
    );
    bounded(env.runner.wait_idle()).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert!(
        !t.history.iter().any(|h| h.text.contains("message to")),
        "{:#?}",
        t.history
    );
}

#[tokio::test(start_paused = true)]
async fn an_unforwarded_relay_becomes_a_comment_at_step_end() {
    let env = setup(1);
    let id = agent_reading(&env, &prompt_and_sub_agent()).await;
    env.runner
        .message(&id, to_sub("use the cookie"))
        .await
        .unwrap();
    let relay = millhouse::inbox::relay_text("find auth", SUB, "use the cookie");
    env.fake.output(
        "j-agent",
        &format!(
            "{}{}{}",
            prompt_and_sub_agent(),
            replay(&relay),
            result_line("success")
        ),
    );
    bounded(env.runner.wait_idle()).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert!(
        has_owner_note(
            &t,
            "message to sub-agent find auth, not forwarded before the step ended: use the cookie"
        ),
        "{:#?}",
        t.history
    );
    assert!(!mentions_messages(&t), "{:#?}", t.history);
}

#[tokio::test(start_paused = true)]
async fn a_queued_relay_keeps_its_target() {
    let env = setup(1);
    let id = queued(&env, Priority::Normal, Context::Personal);
    script_inbox_run(&env.fake);
    env.runner.tick().await;
    eventually(|| agent_reads(&env.fake) >= 2).await;
    // Before the prompt's replay the message waits, with its target.
    assert_eq!(
        env.runner.message(&id, to_sub("use the cookie")).await,
        Ok(Sent::Queued)
    );
    let queue = env.state.ticket(&id).queue;
    assert_eq!(queue.len(), 1);
    assert_eq!(queue[0].target.as_deref(), Some(SUB));
    // The step shows the sub-agent before the flush: the relay names it.
    env.fake.output("j-agent", &prompt_and_sub_agent());
    eventually(|| !appends(&env.fake).is_empty()).await;
    assert_eq!(
        appends(&env.fake),
        vec![relayed_line(&id, "find auth", "use the cookie")]
    );
    let relay = millhouse::inbox::relay_text("find auth", SUB, "use the cookie");
    env.fake.output(
        "j-agent",
        &format!(
            "{}{}{}{}",
            prompt_and_sub_agent(),
            replay(&relay),
            main_call(
                "s1",
                "SendMessage",
                json!({"to":SUB,"message":"use the cookie"})
            ),
            result_line("success")
        ),
    );
    bounded(env.runner.wait_idle()).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert!(env.state.ticket(&id).queue.is_empty());
}

#[tokio::test(start_paused = true)]
async fn the_sub_agent_names_seen_are_kept() {
    let env = setup(1);
    let id = agent_reading(&env, &prompt_and_sub_agent()).await;
    env.fake.output(
        "j-agent",
        &format!(
            "{}{}{}{}",
            prompt_and_sub_agent(),
            main_call("t2", "Agent", json!({"prompt":"look again"})),
            agent_started("t2", "b7c0ffee"),
            result_line("success")
        ),
    );
    bounded(env.runner.wait_idle()).await;
    assert_eq!(ticket(&env, &id).status, Status::InReview);
    let kept = env.state.ticket(&id);
    assert_eq!(
        kept.agents,
        vec![
            (SUB.to_string(), "find auth".to_string()),
            ("b7c0ffee".to_string(), "sub-agent 2".to_string())
        ]
    );
    // A message to one not seen is named as the next one would be.
    assert_eq!(kept.agent_name("zz"), "sub-agent 3");
}

#[tokio::test(start_paused = true)]
async fn a_send_before_the_relay_was_read_does_not_forward_it() {
    let env = setup(1);
    let id = agent_reading(&env, &prompt_and_sub_agent()).await;
    env.runner
        .message(&id, to_sub("use the cookie"))
        .await
        .unwrap();
    let relay = millhouse::inbox::relay_text("find auth", SUB, "use the cookie");
    env.fake.output(
        "j-agent",
        &format!(
            "{}{}{}{}",
            prompt_and_sub_agent(),
            main_call("s1", "SendMessage", json!({"to":SUB,"message":"go on"})),
            replay(&relay),
            result_line("success")
        ),
    );
    bounded(env.runner.wait_idle()).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    assert!(
        has_owner_note(
            &t,
            "message to sub-agent find auth, not forwarded before the step ended: use the cookie"
        ),
        "{:#?}",
        t.history
    );
}

#[tokio::test(start_paused = true)]
async fn two_relays_and_one_forward_keep_the_second_as_a_comment() {
    let env = setup(1);
    let id = agent_reading(&env, &prompt_and_sub_agent()).await;
    for text in ["first", "second"] {
        assert_eq!(env.runner.message(&id, to_sub(text)).await, Ok(Sent::Sent));
    }
    let relay = |t| millhouse::inbox::relay_text("find auth", SUB, t);
    env.fake.output(
        "j-agent",
        &format!(
            "{}{}{}{}{}",
            prompt_and_sub_agent(),
            replay(&relay("first")),
            replay(&relay("second")),
            main_call("s1", "SendMessage", json!({"to":SUB,"message":"first"})),
            result_line("success")
        ),
    );
    bounded(env.runner.wait_idle()).await;
    let t = ticket(&env, &id);
    assert_eq!(t.status, Status::InReview, "{:#?}", t.history);
    let notes: Vec<&str> = t
        .history
        .iter()
        .filter(|h| h.text.contains("not forwarded"))
        .map(|h| h.text.as_str())
        .collect();
    assert_eq!(
        notes,
        vec![
            "comment: message to sub-agent find auth, not forwarded before the step ended: second"
        ]
    );
}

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
    script_run(&env.fake, result_file(DONE));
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
        script_run(&env.fake, result_file(DONE));
        env.fake.script("sandbox_apply", vec![Ok(reply)]);
        run_once(&env).await;
        assert!(sync_calls(osh.path()).is_empty());
    }
}

#[tokio::test]
async fn policy_missing_comments_and_run_continues() {
    let (env, _osh) = setup_synced(&format!("echo '{POLICY_REPORT}'\nexit 3"));
    let id = queued(&env, Priority::Normal, Context::Personal);
    script_run(&env.fake, result_file(DONE));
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
    script_run(&env.fake, result_file(DONE));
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
    script_run(&env.fake, result_file(DONE));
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
