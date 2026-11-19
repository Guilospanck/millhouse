use millhouse::config::Config;
use millhouse::osh::{FakeTransport, OshClient, OshError, OshTransport};
use millhouse::playbook::before_stages;
use millhouse::runner::Runner;
use millhouse::runner_state::RunnerState;
use millhouse::store::{NewTicket, Store};
use millhouse::ticket::{Context, Priority, Status, Ticket};
use serde_json::{Value, json};
use std::sync::Arc;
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
}

fn setup_with(max_concurrent: usize, contexts: &str) -> Env {
    setup_transport(max_concurrent, contexts, |f| f)
}

/// `wrap` builds the runner's transport around the scripted fake.
fn setup_transport<T: OshTransport>(
    max_concurrent: usize,
    contexts: &str,
    wrap: impl FnOnce(Arc<FakeTransport>) -> T,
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
    let state = RunnerState::open(dir.path().join("runner-state.json")).unwrap();
    let runner = Runner::new(
        store.clone(),
        OshClient::new(wrap(fake.clone())),
        cfg,
        state.clone(),
        POLL,
    );
    Env {
        dir,
        store,
        fake,
        state,
        runner,
    }
}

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

    let sandbox = format!("millhouse-{}", id.to_lowercase());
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
    let prepare = &before_stages("https://example.com/app.git", "app", &id)[0];
    assert_eq!(execs[0]["argv"], json!(prepare.argv));
    assert_eq!(execs[0]["wait_secs"], 0);
    assert_eq!(execs[1]["argv"][0], "claude");
    assert_eq!(execs[1]["argv"][1], "-p");
    assert!(
        execs[1]["argv"][2]
            .as_str()
            .unwrap()
            .contains("Users cannot log in.")
    );
    assert_eq!(execs[1]["wait_secs"], 0);
    assert_eq!(execs[2]["argv"], json!(["cat", "/sandbox/result.json"]));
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
        .map(|id| format!("millhouse-{}", id.to_lowercase()))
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
    assert_eq!(rec.sandbox, format!("millhouse-{}", a.to_lowercase()));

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

#[tokio::test]
async fn reason_is_cut_to_the_last_500_chars() {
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
    let msg = format!("{}TAIL", "y".repeat(1000));
    env.fake
        .script("sandbox_apply", vec![Err(OshError::Refused(msg.clone()))]);
    run_once(&env).await;
    let r = blocked_reason(&ticket(&env, &id));
    let last: String = msg.chars().skip(msg.chars().count() - 500).collect();
    assert_eq!(r, last);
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
    let env = setup_transport(1, PERSONAL, |fake| PanicOnce {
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
