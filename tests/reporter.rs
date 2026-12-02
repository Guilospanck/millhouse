//! Runs `python3 -I sandbox/mh.py` against a temp ticket folder.
use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use tempfile::TempDir;

fn fixture(name: &str) -> String {
    fs::read_to_string(format!("tests/fixtures/session/{name}")).unwrap()
}

fn mh(dir: &Path, args: &[&str], stdin: &str) -> (String, i32) {
    let mut child = Command::new("python3")
        .arg("-I")
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/sandbox/mh.py"))
        .args(args)
        .env("MILLHOUSE_TICKET_DIR", dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    (
        String::from_utf8(out.stdout).unwrap(),
        out.status.code().unwrap(),
    )
}

fn events(dir: &Path) -> Vec<Value> {
    fs::read_to_string(dir.join("events.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn sess(dir: &Path, name: &str) -> PathBuf {
    dir.join("session").join(name)
}

fn put(dir: &Path, name: &str, body: &str) {
    fs::create_dir_all(dir.join("session")).unwrap();
    fs::write(sess(dir, name), body).unwrap();
}

fn get(dir: &Path, name: &str) -> Option<String> {
    fs::read_to_string(sess(dir, name)).ok()
}

fn setup(step: &str, kind: &str) -> TempDir {
    let d = TempDir::new().unwrap();
    put(d.path(), "step", step);
    put(d.path(), "kind", kind);
    d
}

fn call(dir: &Path, tool: &str, args: Value) -> Value {
    let req = json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
        "params":{"name":tool,"arguments":args}});
    let (out, code) = mh(dir, &["mcp"], &format!("{req}\n"));
    assert_eq!(code, 0);
    let v: Value = serde_json::from_str(out.lines().next().unwrap()).unwrap();
    v["result"].clone()
}

fn text(r: &Value) -> String {
    r["content"][0]["text"].as_str().unwrap().to_string()
}

fn stop(dir: &Path, input: &str) -> (String, i32) {
    mh(dir, &["hook", "stop"], input)
}

fn stop_input(active: bool) -> String {
    json!({"hook_event_name":"Stop","stop_hook_active":active}).to_string()
}

fn write_next(dir: &Path, step: &str, kind: &str, prompt: &str) {
    put(
        dir,
        "next.json",
        &json!({"step":step,"kind":kind,"prompt":prompt}).to_string(),
    );
}

#[test]
fn step_done_pass_on_the_agent_step_needs_no_pr_url() {
    // The pull request is the last step's.
    for kind in ["agent", "follow_up"] {
        let d = setup("3", kind);
        let r = call(
            d.path(),
            "step_done",
            json!({"step":"3","result":"pass","summary":"ok"}),
        );
        assert_ne!(r["isError"], true, "{kind}: {r}");
        assert_eq!(events(d.path()).len(), 1, "{kind}");
    }
}

#[test]
fn step_done_pass_on_the_pull_request_step_needs_a_pr_url() {
    let d = setup("3", "pull_request");
    let r = call(
        d.path(),
        "step_done",
        json!({"step":"3","result":"pass","summary":"ok"}),
    );
    assert_eq!(r["isError"], true);
    assert!(text(&r).contains("needs `pr_url`"), "{}", text(&r));
    assert!(events(d.path()).is_empty());
    let r = call(
        d.path(),
        "step_done",
        json!({"step":"3","result":"fail","summary":"no"}),
    );
    assert_ne!(r["isError"], true, "{r}");
    let v = setup("3", "verdict");
    let r = call(
        v.path(),
        "step_done",
        json!({"step":"3","result":"pass","summary":"ok"}),
    );
    assert_ne!(r["isError"], true, "{r}");
}

#[test]
fn step_done_for_another_step_is_refused() {
    let d = setup("3", "agent");
    let r = call(
        d.path(),
        "step_done",
        json!({"step":"2","result":"fail","summary":"ok"}),
    );
    assert_eq!(r["isError"], true);
    assert!(text(&r).contains("current step is 3"), "{}", text(&r));
}

#[test]
fn step_done_records_and_marks_reported() {
    let d = setup("3", "agent");
    let r = call(
        d.path(),
        "step_done",
        json!({"step":"3","result":"pass","summary":"ok","pr_url":"https://x/pr/1"}),
    );
    assert_ne!(r["isError"], true, "{r}");
    assert_eq!(
        text(&r),
        "Recorded. Stop now; millhouse gives the next step."
    );
    let ev = events(d.path());
    assert_eq!(ev.len(), 1);
    assert_eq!(ev[0]["v"], 1);
    assert!(ev[0]["at"].as_str().unwrap().ends_with('Z'));
    assert_eq!(ev[0]["kind"], "step_done");
    assert_eq!(ev[0]["step"], "3");
    assert_eq!(ev[0]["result"], "pass");
    assert_eq!(ev[0]["summary"], "ok");
    assert_eq!(ev[0]["pr_url"], "https://x/pr/1");
    assert_eq!(get(d.path(), "reported").as_deref(), Some("3"));
}

#[test]
fn ask_owner_marks_asked_and_stuck_marks_reported() {
    let d = setup("3", "agent");
    let r = call(
        d.path(),
        "ask_owner",
        json!({"step":"3","question":"which?"}),
    );
    assert_eq!(
        text(&r),
        "Asked. Stop now and wait for the owner's answer, which comes as the next prompt."
    );
    assert_eq!(get(d.path(), "asked").as_deref(), Some("3"));
    assert_eq!(get(d.path(), "reported"), None);
    let r = call(
        d.path(),
        "step_stuck",
        json!({"step":"3","reason":"blocked"}),
    );
    assert_eq!(
        text(&r),
        "Recorded. Stop now; millhouse gives the next step."
    );
    assert_eq!(get(d.path(), "reported").as_deref(), Some("3"));
    let ev = events(d.path());
    assert_eq!(ev[0]["kind"], "ask_owner");
    assert_eq!(ev[0]["question"], "which?");
    assert_eq!(ev[1]["kind"], "step_stuck");
    assert_eq!(ev[1]["reason"], "blocked");
}

#[test]
fn summary_and_reason_are_cleaned_and_bounded() {
    let d = setup("3", "verdict");
    call(
        d.path(),
        "step_done",
        json!({"step":"3","result":"fail","summary":"a\nb"}),
    );
    assert_eq!(events(d.path())[0]["summary"], "a b");
    let long = "x".repeat(2001);
    for (tool, field) in [
        ("step_done", "summary"),
        ("step_stuck", "reason"),
        ("ask_owner", "question"),
    ] {
        let mut a = json!({"step":"3","result":"fail"});
        a[field] = json!(long);
        let r = call(d.path(), tool, a);
        assert_eq!(r["isError"], true, "{tool}");
        let mut a = json!({"step":"3","result":"fail"});
        a[field] = json!(" \n ");
        let r = call(d.path(), tool, a);
        assert_eq!(r["isError"], true, "{tool} empty");
    }
    let r = call(
        d.path(),
        "step_done",
        json!({"step":"3","result":"pass","summary":"ok","pr_url":"http://x"}),
    );
    assert_eq!(r["isError"], true);
    let r = call(
        d.path(),
        "step_done",
        json!({"step":"3","result":"pass","summary":"ok","pr_url":"https://x/a\nb"}),
    );
    assert_eq!(r["isError"], true);
    assert_eq!(events(d.path()).len(), 1);
}

#[test]
fn control_characters_are_dropped_like_clean_text() {
    let d = setup("3", "verdict");
    call(
        d.path(),
        "step_done",
        json!({"step":"3","result":"fail","summary":"a\u{1}b\tc\u{85}d\ne\u{7f}"}),
    );
    assert_eq!(events(d.path())[0]["summary"], "ab cd e");
}

/// The server writes its version when it starts, before it reads a request, so the
/// runner can tell a session that still runs an older reporter.
#[test]
fn the_server_records_its_version_when_it_starts() {
    use millhouse::session_ctl::REPORTER_VERSION;
    let d = TempDir::new().unwrap();
    let (out, code) = mh(d.path(), &["mcp"], "");
    assert_eq!((out.as_str(), code), ("", 0));
    assert_eq!(
        get(d.path(), "reporter"),
        Some(format!("{REPORTER_VERSION}\n"))
    );
    // It says so in its handshake too.
    let req = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}});
    let (out, _) = mh(d.path(), &["mcp"], &format!("{req}\n"));
    let v: Value = serde_json::from_str(out.lines().next().unwrap()).unwrap();
    assert_eq!(v["result"]["serverInfo"]["version"], REPORTER_VERSION);
}

#[test]
fn tools_list_names_the_three_tools() {
    let d = TempDir::new().unwrap();
    let input = format!(
        "{}\n{}\n{}\n{}\n",
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
        json!({"jsonrpc":"2.0","id":3,"method":"nope"}),
    );
    let (out, _) = mh(d.path(), &["mcp"], &input);
    let lines: Vec<Value> = out
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 3, "{out}");
    assert_eq!(lines[0]["result"]["protocolVersion"], "2025-06-18");
    let mut names: Vec<&str> = lines[1]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["ask_owner", "step_done", "step_stuck"]);
    assert_eq!(lines[2]["error"]["code"], -32601);
}

#[test]
fn stop_blocks_with_the_waiting_prompt_once_reported() {
    let d = setup("3", "agent");
    put(d.path(), "reported", "3");
    write_next(d.path(), "4", "verdict", "P");
    let (out, code) = stop(d.path(), &stop_input(false));
    assert_eq!(code, 0);
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v, json!({"decision":"block","reason":"P"}));
    assert_eq!(get(d.path(), "step").as_deref(), Some("4"));
    assert_eq!(get(d.path(), "reported"), None);
    assert_eq!(get(d.path(), "next.json"), None);
    let ev = events(d.path());
    assert_eq!(ev.last().unwrap()["kind"], "given");
    assert_eq!(ev.last().unwrap()["step"], "4");
}

#[test]
fn the_handover_writes_step_and_kind_before_given() {
    let d = setup("3", "agent");
    put(d.path(), "reported", "3");
    write_next(d.path(), "4", "verdict", "P");
    stop(d.path(), &stop_input(false));
    assert_eq!(get(d.path(), "step").as_deref(), Some("4"));
    assert_eq!(get(d.path(), "kind").as_deref(), Some("verdict"));
    let d = setup("3", "agent");
    write_next(d.path(), "4", "verdict", "P");
    mh(d.path(), &["next"], "");
    assert_eq!(get(d.path(), "step").as_deref(), Some("4"));
    assert_eq!(get(d.path(), "kind").as_deref(), Some("verdict"));
}

#[test]
fn stop_allows_while_steering_asked_or_held() {
    for marker in ["steering", "asked", "hold"] {
        let d = setup("3", "agent");
        put(d.path(), "nudged", "3");
        if marker == "asked" {
            put(d.path(), "asked", "3");
        } else {
            put(d.path(), marker, "");
            put(d.path(), "reported", "3");
            write_next(d.path(), "4", "verdict", "P");
        }
        let (out, code) = stop(d.path(), &stop_input(false));
        assert_eq!((out.as_str(), code), ("", 0), "{marker}");
        let ev = events(d.path());
        assert_eq!(ev.len(), 1, "{marker}");
        assert_eq!(ev[0]["kind"], "stop");
        assert_eq!(ev[0]["nudged"], false, "{marker}");
        assert_eq!(get(d.path(), "step").as_deref(), Some("3"), "{marker}");
    }
}

#[test]
fn stop_with_a_report_and_nothing_waiting_allows() {
    let d = setup("3", "agent");
    put(d.path(), "reported", "3");
    let (out, _) = stop(d.path(), &stop_input(false));
    assert_eq!(out, "");
    let ev = events(d.path());
    assert_eq!(ev[0]["reported"], true);
    assert_eq!(ev[0]["nudged"], false);
}

#[test]
fn stop_without_a_step_allows_and_says_so() {
    // Ruling C14: a turn busy when a run's reset removed the step still tells the runner
    // it stopped, so the run's first step can be typed.
    let d = TempDir::new().unwrap();
    let (out, code) = stop(d.path(), &stop_input(false));
    assert_eq!((out.as_str(), code), ("", 0));
    let ev = events(d.path());
    assert_eq!(ev.len(), 1, "{ev:?}");
    assert_eq!(ev[0]["kind"], "stop");
    assert_eq!(
        (&ev[0]["reported"], &ev[0]["nudged"], &ev[0]["blocked"]),
        (&json!(false), &json!(false), &json!(false))
    );
}

#[test]
fn stop_nudges_an_unreported_step_once() {
    let d = setup("3", "agent");
    // Task 1 (h): stop_hook_active is true at the stop of a block-handed turn; ignored.
    let (out, _) = stop(d.path(), &stop_input(true));
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["decision"], "block");
    assert_eq!(
        v["reason"],
        "Report step 3 with step_done, ask_owner or step_stuck before you stop."
    );
    assert_eq!(get(d.path(), "nudged").as_deref(), Some("3"));
    let (out, code) = stop(d.path(), &stop_input(true));
    assert_eq!((out.as_str(), code), ("", 0));
    let ev = events(d.path());
    assert_eq!(ev[0]["reported"], false);
    assert_eq!(ev[0]["nudged"], false);
    assert_eq!(ev[1]["reported"], false);
    assert_eq!(ev[1]["nudged"], true);
}

#[test]
fn stop_from_the_real_fixtures_nudges() {
    for f in ["hook-stop.json", "hook-stop-active.json"] {
        let d = setup("3", "agent");
        let (out, _) = stop(d.path(), &fixture(f));
        assert!(out.contains("\"block\""), "{f}");
    }
}

#[test]
fn prompt_next_is_not_steering() {
    for p in [
        "/next".to_string(),
        "/millhouse:next ".to_string(),
        serde_json::from_str::<Value>(&fixture("hook-prompt-next.json")).unwrap()["prompt"]
            .as_str()
            .unwrap()
            .to_string(),
    ] {
        let d = setup("3", "agent");
        let (out, code) = mh(
            d.path(),
            &["hook", "prompt"],
            &json!({"prompt":p}).to_string(),
        );
        assert_eq!((out.as_str(), code), ("", 0));
        let ev = events(d.path());
        assert_eq!(ev[0]["kind"], "prompt");
        assert_eq!(ev[0]["steering"], false);
        assert_eq!(ev[0]["answer"], false);
        assert!(ev[0].get("text").is_none());
        assert_eq!(get(d.path(), "steering"), None);
    }
}

#[test]
fn prompt_from_a_background_sub_agent_is_not_steering() {
    let d = setup("3", "agent");
    mh(
        d.path(),
        &["hook", "prompt"],
        &fixture("hook-prompt-task-notification.json"),
    );
    let ev = events(d.path());
    assert_eq!(ev[0]["steering"], false);
    assert_eq!(ev[0]["answer"], false);
    assert_eq!(get(d.path(), "steering"), None);
}

#[test]
fn prompt_while_asked_is_the_answer() {
    let d = setup("3", "agent");
    put(d.path(), "asked", "3");
    mh(
        d.path(),
        &["hook", "prompt"],
        &json!({"prompt":"yes"}).to_string(),
    );
    let ev = events(d.path());
    assert_eq!(ev[0]["answer"], true);
    assert_eq!(ev[0]["text"], "yes");
    assert_eq!(ev[0]["steering"], false);
    assert_eq!(get(d.path(), "asked"), None);
    assert_eq!(get(d.path(), "steering"), None);
}

#[test]
fn a_long_answer_is_cut_to_4000_chars() {
    let d = setup("3", "agent");
    put(d.path(), "asked", "3");
    let p = "é".repeat(5000);
    mh(
        d.path(),
        &["hook", "prompt"],
        &json!({"prompt":p}).to_string(),
    );
    let ev = events(d.path());
    assert_eq!(ev[0]["text"].as_str().unwrap().chars().count(), 4000);
}

#[test]
fn other_prompt_sets_steering() {
    let d = setup("3", "agent");
    mh(
        d.path(),
        &["hook", "prompt"],
        &fixture("hook-prompt-text.json"),
    );
    let ev = events(d.path());
    assert_eq!(ev[0]["steering"], true);
    assert_eq!(ev[0]["answer"], false);
    assert!(ev[0].get("text").is_none());
    assert!(sess(d.path(), "steering").exists());
}

#[test]
fn next_consumes_the_prompt_and_clears_steering() {
    let d = setup("3", "agent");
    put(d.path(), "steering", "");
    put(d.path(), "reported", "3");
    write_next(d.path(), "4", "verdict", "P");
    let (out, code) = mh(d.path(), &["next"], "");
    assert_eq!((out.as_str(), code), ("P", 0));
    assert_eq!(get(d.path(), "steering"), None);
    assert_eq!(get(d.path(), "next.json"), None);
    assert_eq!(get(d.path(), "reported"), None);
    let ev = events(d.path());
    assert_eq!(ev[0]["kind"], "given");
    assert_eq!(ev[0]["step"], "4");
    assert_eq!(ev[1]["kind"], "handed_back");
}

#[test]
fn next_with_nothing_waiting_says_so() {
    let d = setup("3", "agent");
    put(d.path(), "reported", "3");
    put(d.path(), "steering", "");
    let (out, code) = mh(d.path(), &["next"], "");
    assert_eq!(code, 0);
    assert!(out.contains("No step is waiting"), "{out}");
    assert_eq!(get(d.path(), "steering"), None);
    let ev = events(d.path());
    assert_eq!(ev.len(), 1, "{ev:?}");
    assert_eq!(ev[0]["kind"], "handed_back");
}

#[test]
fn session_start_and_stop_failure_are_recorded() {
    let d = TempDir::new().unwrap();
    mh(
        d.path(),
        &["hook", "session-start"],
        &fixture("hook-session-start.json"),
    );
    mh(
        d.path(),
        &["hook", "session-start"],
        &fixture("hook-session-start-clear.json"),
    );
    mh(
        d.path(),
        &["hook", "stop-failure"],
        &fixture("hook-stop-failure.json"),
    );
    let ev = events(d.path());
    assert_eq!(ev[0]["kind"], "session_start");
    assert_eq!(ev[0]["session_id"], "7d16c633-3ed5-4199-a350-1671f307ab35");
    assert_eq!(
        ev[0]["transcript"],
        "/sandbox/.claude/projects/-sandbox-work/7d16c633-3ed5-4199-a350-1671f307ab35.jsonl"
    );
    assert_eq!(ev[0]["source"], "startup");
    assert_eq!(ev[1]["source"], "clear");
    assert_eq!(ev[2]["kind"], "api_error");
    assert_eq!(ev[2]["error"]["error"], "model_not_found");
    assert!(ev[2]["error"].get("transcript_path").is_none());
    let (_, _) = mh(d.path(), &["hook", "stop-failure"], "not json");
    assert_eq!(events(d.path())[3]["error"]["raw"], "not json");
}

#[test]
fn files_lists_names_and_sizes_and_is_empty_when_missing() {
    let d = TempDir::new().unwrap();
    let sub = d.path().join("subagents");
    let (out, code) = mh(d.path(), &["files", sub.to_str().unwrap()], "");
    assert_eq!((out.as_str(), code), ("", 0));
    fs::create_dir_all(&sub).unwrap();
    fs::write(sub.join("agent-a.jsonl"), "12345").unwrap();
    fs::write(sub.join("agent-b.jsonl"), "").unwrap();
    fs::write(sub.join("agent-a.meta.json"), "{}").unwrap();
    let (out, _) = mh(d.path(), &["files", sub.to_str().unwrap()], "");
    let mut l: Vec<&str> = out.lines().collect();
    l.sort();
    assert_eq!(l, ["agent-a.jsonl 5", "agent-b.jsonl 0"]);
}

fn slice(path: &Path, offset: u64, max: u64) -> Vec<Value> {
    let (out, code) = mh(
        path.parent().unwrap(),
        &[
            "slice",
            path.to_str().unwrap(),
            &offset.to_string(),
            &max.to_string(),
        ],
        "",
    );
    assert_eq!(code, 0);
    out.lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[test]
fn slice_returns_whole_lines_and_the_next_offset() {
    let d = TempDir::new().unwrap();
    let f = d.path().join("s.jsonl");
    fs::write(&f, "{\"a\":1}\n{\"a\":2}\n{\"a\":3").unwrap();
    // each complete line is 8 bytes
    let l = slice(&f, 0, 100);
    assert_eq!(l.len(), 3);
    assert_eq!(l[0]["a"], 1);
    assert_eq!(l[2]["type"], "millhouse_slice");
    assert_eq!(l[2]["next"], 16);
    assert_eq!(l[2]["size"], 22);
    let l = slice(&f, 0, 10);
    assert_eq!(l.len(), 2);
    assert_eq!(l[1]["next"], 8);
    let l = slice(&f, 8, 100);
    assert_eq!(l[0]["a"], 2);
    assert_eq!(l[1]["next"], 16);
    let l = slice(&f, 16, 100);
    assert_eq!(l.len(), 1);
    assert_eq!(l[0]["next"], 16);
}

#[test]
fn slice_skips_a_line_over_the_limit() {
    let d = TempDir::new().unwrap();
    let f = d.path().join("s.jsonl");
    let big = "x".repeat(5 * 1024 * 1024);
    fs::write(&f, format!("{{\"a\":1}}\n{big}\n{{\"a\":2}}\n")).unwrap();
    let l = slice(&f, 0, 1_000_000);
    assert_eq!(l[0]["a"], 1);
    assert_eq!(l[1]["type"], "millhouse_note");
    assert_eq!(
        l[1]["text"],
        format!("line of {} bytes skipped", big.len() + 1)
    );
    assert_eq!(l[2]["a"], 2);
    assert_eq!(
        l[3]["next"].as_u64().unwrap(),
        l[3]["size"].as_u64().unwrap()
    );
}

#[test]
fn a_new_give_of_the_same_step_id_resets_the_nudge() {
    let d = setup("3", "agent");
    put(d.path(), "nudged", "3");
    put(d.path(), "asked", "3");
    put(d.path(), "reported", "3");
    write_next(d.path(), "3", "agent", "P");
    mh(d.path(), &["next"], "");
    assert_eq!(get(d.path(), "nudged"), None);
    assert_eq!(get(d.path(), "asked"), None);
    let (out, _) = stop(d.path(), &stop_input(false));
    assert!(out.contains("Report step 3"), "{out}");
    let d = setup("2", "agent");
    put(d.path(), "reported", "2");
    put(d.path(), "nudged", "3");
    write_next(d.path(), "3", "agent", "P");
    stop(d.path(), &stop_input(false));
    assert_eq!(get(d.path(), "nudged"), None);
}

#[test]
fn surrogate_in_tool_argument_is_an_error_not_a_crash() {
    let d = setup("3", "verdict");
    let bad = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"step_done","arguments":{"step":"3\ud800","result":"fail","summary":"a"}}}"#;
    let bad2 = r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"step_done","arguments":{"step":"3","result":"fail","summary":"a\ud800b"}}}"#;
    let ok = json!({"jsonrpc":"2.0","id":3,"method":"tools/list"});
    let (out, code) = mh(d.path(), &["mcp"], &format!("{bad}\n{bad2}\n{ok}\n"));
    assert_eq!(code, 0);
    let l: Vec<Value> = out
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(l.len(), 3, "{out}");
    assert_eq!(l[0]["result"]["isError"], true);
    assert_eq!(events(d.path())[0]["summary"], "ab");
    assert!(l[2]["result"]["tools"].is_array());
}

#[test]
fn non_object_params_is_an_error_not_a_crash() {
    let d = setup("3", "verdict");
    let input = format!(
        "{}\n{}\n{}\n",
        json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":[1]}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"step_done","arguments":[1]}}),
        json!({"jsonrpc":"2.0","id":3,"method":"tools/list"}),
    );
    let (out, code) = mh(d.path(), &["mcp"], &input);
    assert_eq!(code, 0);
    let l: Vec<Value> = out
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(l.len(), 3, "{out}");
    assert!(l[0].get("error").is_some());
    assert_eq!(l[1]["result"]["isError"], true);
    assert!(l[2]["result"]["tools"].is_array());
}

#[test]
fn overlong_pr_url_is_refused() {
    let d = setup("3", "agent");
    let url = format!("https://x/{}", "a".repeat(40_000));
    let r = call(
        d.path(),
        "step_done",
        json!({"step":"3","result":"pass","summary":"ok","pr_url":url}),
    );
    assert_eq!(r["isError"], true);
    assert!(events(d.path()).is_empty());
    assert_eq!(get(d.path(), "reported"), None);
    let r = call(
        d.path(),
        "step_done",
        json!({"step":"3","result":"pass","summary":"ok","pr_url":"https://x/é"}),
    );
    assert_eq!(r["isError"], true);
}

#[test]
fn stop_events_say_whether_the_hook_blocked() {
    // nudge
    let d = setup("3", "agent");
    stop(d.path(), &stop_input(false));
    assert_eq!(events(d.path())[0]["blocked"], true);
    // hand-over
    let d = setup("3", "agent");
    put(d.path(), "reported", "3");
    write_next(d.path(), "4", "verdict", "P");
    stop(d.path(), &stop_input(false));
    assert_eq!(events(d.path())[0]["blocked"], true);
    // real stops
    let d = setup("3", "agent");
    put(d.path(), "reported", "3");
    stop(d.path(), &stop_input(false));
    put(d.path(), "nudged", "3");
    remove(d.path(), "reported");
    stop(d.path(), &stop_input(false));
    let ev = events(d.path());
    assert_eq!(ev[0]["blocked"], false);
    assert_eq!(ev[1]["blocked"], false);
}

fn remove(dir: &Path, name: &str) {
    fs::remove_file(sess(dir, name)).unwrap();
}

#[test]
fn next_with_nothing_waiting_and_no_step_says_so() {
    let d = TempDir::new().unwrap();
    let (out, code) = mh(d.path(), &["next"], "");
    assert_eq!(code, 0);
    assert!(out.contains("No step is waiting"), "{out}");
}

/// A hand-back in the middle of a step: Claude is told to carry on with it, not to stop
/// (a stop there would spend the nudge, or block the ticket when it was spent already).
#[test]
fn next_mid_step_says_carry_on_with_the_current_step() {
    let d = setup("3", "agent");
    put(d.path(), "steering", "");
    put(d.path(), "nudged", "3");
    let (out, code) = mh(d.path(), &["next"], "");
    assert_eq!(code, 0);
    assert!(out.contains("Carry on with step 3"), "{out}");
    assert!(out.contains("step_done, ask_owner or step_stuck"), "{out}");
    assert!(!out.contains("stop now"), "{out}");
    assert_eq!(get(d.path(), "steering"), None);
    let ev = events(d.path());
    assert_eq!(ev.len(), 1, "{ev:?}");
    assert_eq!(ev[0]["kind"], "handed_back");
    // A step waiting on the owner's answer is not carried on.
    let d = setup("3", "agent");
    put(d.path(), "asked", "3");
    let (out, _) = mh(d.path(), &["next"], "");
    assert!(out.contains("No step is waiting"), "{out}");
}

/// Runs a hook and returns its stdout, exit code and stderr.
fn hook(dir: &Path, which: &str, stdin: &[u8]) -> (String, i32, String) {
    let mut child = Command::new("python3")
        .arg("-I")
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/sandbox/mh.py"))
        .args(["hook", which])
        .env("MILLHOUSE_TICKET_DIR", dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(stdin).unwrap();
    let out = child.wait_with_output().unwrap();
    (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        out.status.code().unwrap(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn a_lone_surrogate_in_hook_input_is_no_traceback() {
    // A prompt with a lone surrogate (a `\ud800` escape) while asked: the answer event is
    // written, with the surrogate replaced.
    let d = setup("3", "agent");
    put(d.path(), "asked", "3");
    let (_, code, err) = hook(d.path(), "prompt", br#"{"prompt":"yes \ud800 ok"}"#);
    assert_eq!((code, err.as_str()), (0, ""));
    let ev = events(d.path());
    assert_eq!(ev.len(), 1, "{ev:?}");
    assert_eq!(ev[0]["answer"], true);
    assert!(ev[0]["text"].as_str().unwrap().starts_with("yes "));
    // StopFailure with one: its api_error is written.
    let d = setup("3", "agent");
    let input = br#"{"hook_event_name":"StopFailure","error":"x \udc00","transcript_path":"/t"}"#;
    let (_, code, err) = hook(d.path(), "stop-failure", input);
    assert_eq!((code, err.as_str()), (0, ""));
    let ev = events(d.path());
    assert_eq!(ev.len(), 1, "{ev:?}");
    assert_eq!(ev[0]["kind"], "api_error");
    // Session start with one in its path.
    let d = setup("3", "agent");
    let input = br#"{"session_id":"7d16c633-3ed5-4199-a350-1671f307ab35","transcript_path":"/p/\ud800.jsonl","source":"startup"}"#;
    let (_, code, err) = hook(d.path(), "session-start", input);
    assert_eq!((code, err.as_str()), (0, ""));
    assert_eq!(events(d.path())[0]["kind"], "session_start");
}

#[test]
fn unreadable_stop_failure_input_still_writes_a_bounded_api_error() {
    // Not JSON, and every byte a control character: escaped it would pass 16 KB.
    let d = setup("3", "agent");
    let raw = vec![1u8; 20_000];
    let (_, code, err) = hook(d.path(), "stop-failure", &raw);
    assert_eq!((code, err.as_str()), (0, ""));
    let ev = events(d.path());
    assert_eq!(ev.len(), 1, "{ev:?}");
    assert_eq!(ev[0]["kind"], "api_error");
    assert!(ev[0]["error"]["raw"].as_str().unwrap().len() <= 2048);
}

#[test]
fn a_failing_hook_logs_to_the_ticket_folder_and_exits_0() {
    // The event file is a folder: no event can be written.
    let d = setup("3", "agent");
    fs::create_dir(d.path().join("events.jsonl")).unwrap();
    for which in ["stop", "prompt", "session-start", "stop-failure"] {
        let (out, code, err) = hook(d.path(), which, b"{}");
        assert_eq!((code, err.as_str()), (0, ""), "{which}");
        // A stop is let through (nothing printed: no block).
        if which == "stop" {
            assert_eq!(out, "", "{which}");
        }
    }
    let log = fs::read_to_string(d.path().join("hook-errors.log")).unwrap();
    assert!(log.contains("hook stop"), "{log}");
    assert!(log.contains("IsADirectoryError"), "{log}");
}

#[test]
fn bad_json_hook_input_is_no_traceback() {
    let d = setup("3", "agent");
    for which in ["stop", "prompt", "session-start"] {
        let (_, code, err) = hook(d.path(), which, b"{not json\xff");
        assert_eq!((code, err.as_str()), (0, ""), "{which}");
    }
}

/// The answer is on the server's view even when the event cannot be written: the
/// `asked` marker stays until the event is written.
#[test]
fn an_answer_whose_event_fails_keeps_the_asked_marker() {
    let d = setup("3", "agent");
    put(d.path(), "asked", "3");
    fs::create_dir(d.path().join("events.jsonl")).unwrap();
    let (_, code, _) = hook(d.path(), "prompt", br#"{"prompt":"yes"}"#);
    assert_eq!(code, 0);
    assert_eq!(get(d.path(), "asked").as_deref(), Some("3"));
}
