# Remove a Project Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Remove a registered project completely (its runs, tickets, osh sandbox, saved runs, runner state, share folder, message images, token record and osh's copy of its token) through one server operation used by the terminal app, `millhouse project remove` and the MCP tool `remove_project`.

**Architecture:** A durable marker `projects/<name>.removing` makes the store, the runner and the clients refuse anything that would start or move work in the project; the runner sees it in `left_working`/`left_asking` and cancels through its existing paths. `Projects::remove` (new submodule `src/projects/removal.rs`) runs the steps in order and talks to the runner through a new `RunnerStatus` hook (`ProjectTeardown`), the way the board already reaches the runner for answers and messages. A one-time confirm code from `Projects::removal_preview` guards every removal.

**Tech Stack:** Rust, tokio, axum, rmcp, ratatui, osh MCP (`sandbox_delete`), `osh mcp secret remove`.

**Spec:** `docs/superpowers/specs/2026-12-08-remove-project-design.md`

## Global Constraints

- Work directly on `main`; no branches, no worktrees. Commit once per task. Never push. Never use `--no-verify` (or any flag that skips a hook).
- Run only the targeted tests named in each task; `just check` runs once, at the end (Task 11).
- Wrap every `cargo` / `just` run in `gtimeout -k 5 <secs>` (600 s for a test run, 1200 s for `just check`).
- Every commit message ends with these two lines (after a blank line):
  ```
  Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
  Claude-Session: https://claude.ai/code/session_016Q2u3pepjqecm9o4Tjrp9k
  ```
- The GitHub repository, its branches and pull requests are never touched. No archive, no undo, no bulk removal.
- Refusal text while marked: `project <name> is being removed` (one function, `projects::being_removed`).
- Code refusal text: `preview again: the confirm code is missing, wrong or expired`. Code: 8 lowercase hex chars, random (`getrandom`), valid 5 minutes, in memory only, one per project (a new preview replaces the old), spent by any removal attempt for that project.
- The ticket number counter (`ticket-numbers.toml`) is never changed by a removal.
- Error text sent to a client never holds an absolute local path: name files relative to their root (`tickets/bob`, `runs/bob-T-0001`, `shares/mh-p-bob`, `projects/bob.toml`, `runner-state.json`, `github-tokens.toml`).
- Preview lines are fixed copy (Task 6 has them verbatim); every client prints the server's `deletes`/`keeps` lines and never builds its own.

## Review Focus

1. A server restart in the middle of a removal: resumed records of the marked project must stop, never run a step. Test: Task 4 `resume_of_a_removing_project_runs_nothing`.
2. A `done` ticket of the project still waiting for its sandbox cleanup while the sandbox is deleted: `clean_done` must leave the marked project alone. Test: Task 4 `clean_done_skips_a_removing_project`.
3. Re-adding a project under the removed name: numbering continues at the kept counter and no leftover (marker, runs, state) shows up. Test: Task 7 `readding_the_name_continues_the_numbers`.
4. Names that share a sandbox (`a.b` / `a_b` both give `mh-p-a-b`) or a token secret: the other project's sessions, folders and attachment copies stay. Tests: Task 5 `clear_sandbox_shared_*`, `forget_project_shared_*`; Task 7 `shared_sandbox_and_secret_are_kept`.
5. A client that goes away mid-removal (CLI timeout, TUI quit): the server finishes on its own task. Test: Task 7 `a_dropped_request_still_finishes`.

---

### Task 1: osh `sandbox_delete` wrapper and simulator (model: sonnet)

**Files:**
- Modify: `src/osh.rs` (new method next to `repo_grant`; tests in its `mod tests`)
- Modify: `src/osh/sim.rs` (answer `sandbox_delete` in `SessionSim::answer`)

**Interfaces:**
- Produces:
  - `#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum SandboxDeleted { Deleted, AlreadyGone }` in `src/osh.rs`
  - `impl<T: OshTransport> OshClient<T> { pub async fn sandbox_delete(&self, name: &str) -> Result<SandboxDeleted, OshError> }` — calls tool `sandbox_delete` with `{"name": name}`; `deleted: true` → `Deleted`, `already_gone: true` → `AlreadyGone`, anything else → `OshError::Bad("sandbox_delete: no deleted or already_gone in the reply")`. Contract: oh-my-openshell `tui/core/src/ops.rs` `sandbox_delete`.
  - `SessionSim` (when on): `sandbox_delete {name}` ends every sim ticket whose project gives that name under either context (`TicketId::from_flat(key)` then `runner::sandbox_name(Personal|Work, project) == name`): `alive = false`, `tail = None`, `stop_due = false`. First call for a name answers `{"name": n, "deleted": true}`, later calls `{"name": n, "deleted": false, "already_gone": true}`.
  - `pub fn refuse_delete(&self, msg: Option<&str>)` — while `Some`, every `sandbox_delete` answers `Err(OshError::Refused(msg))`.
  - `pub fn deleted(&self) -> Vec<String>` — sandbox names deleted so far, in order.

- [ ] **Step 1: Write the failing tests** (in `src/osh.rs` `mod tests`)

```rust
#[tokio::test]
async fn sandbox_delete_reads_deleted_and_already_gone() {
    // script "sandbox_delete": [{"name":"mh-p-bob","deleted":true}] -> Ok(Deleted),
    //   and calls()[0] == ("sandbox_delete", json!({"name": "mh-p-bob"}))
    // [{"name":"mh-p-bob","deleted":false,"already_gone":true}] -> Ok(AlreadyGone)
    // [{"ok":true}] -> Err(OshError::Bad(_))
    // [Err(Refused("busy"))] -> Err(OshError::Refused("busy"))
}

#[tokio::test]
async fn sim_sandbox_delete_ends_its_projects_sessions() {
    // FakeTransport with sim().on(); sim().start_meanwhile("bob/T-0001", "u1") and
    // start_meanwhile("bobby/T-0001", "u2").
    // sandbox_delete("mh-p-bob") == Ok(Deleted); sim().deleted() == ["mh-p-bob"]
    // exec_wait("mh-p-bob", tmux has-session -t =bob-T-0001).exit_code == 1
    // exec_wait("mh-p-bobby", tmux has-session -t =bobby-T-0001).exit_code == 0
    // second sandbox_delete("mh-p-bob") == Ok(AlreadyGone)
    // sim().refuse_delete(Some("busy")); sandbox_delete("mh-p-x") == Err(Refused("busy"))
}
```

- [ ] **Step 2: Run to verify they fail**

Run: `gtimeout -k 5 600 cargo test --lib sandbox_delete`
Expected: FAIL to compile (`sandbox_delete` not found).

- [ ] **Step 3: Implement** `SandboxDeleted`, `OshClient::sandbox_delete`, and the sim's `sandbox_delete` arm, `refuse_delete`, `deleted` (new `SessionSim` fields `refuse_delete: Mutex<Option<String>>`, `deleted: Mutex<Vec<String>>`). The sim arm goes in the first `match tool` of `SessionSim::answer`, before `"sandbox_exec" => {}`.

- [ ] **Step 4: Run to verify they pass**

Run: `gtimeout -k 5 600 cargo test --lib sandbox_delete`
Expected: PASS (2 tests).

- [ ] **Step 5: Commit**

```bash
git add src/osh.rs src/osh/sim.rs
git commit -m "feat(osh): sandbox_delete wrapper and simulator support" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
Claude-Session: https://claude.ai/code/session_016Q2u3pepjqecm9o4Tjrp9k"
```

---

### Task 2: Removal marker and store guards (model: opus)

**Files:**
- Modify: `src/projects.rs` (marker types and functions, `ProjectEntry.removing`, `list`)
- Modify: `src/store.rs` (`removing`, guards, `remove_project`, `next_number`; tests in its `mod tests`)
- Test: `src/projects.rs` `mod tests`

**Interfaces:**
- Produces (in `src/projects.rs`):
  - `#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)] #[serde(rename_all = "snake_case")] pub enum RemovalStep { StopRuns, Sandbox, Secret, Files }` with `pub fn label(self) -> &'static str`: `stopping agents`, `deleting the sandbox`, `removing the token secret`, `deleting files`.
  - `#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)] pub struct RemovingMark { pub step: RemovalStep, #[serde(default, skip_serializing_if = "Option::is_none")] pub error: Option<String>, #[serde(with = "time::serde::rfc3339")] pub started_at: OffsetDateTime }`
  - `pub fn removing_path(dir: &Path, name: &str) -> PathBuf` → `dir/<name>.removing` (never a `.toml`, so `project_names` ignores it)
  - `pub fn is_removing(dir: &Path, name: &str) -> bool` — `false` for an invalid name; `symlink_metadata` exists
  - `pub fn read_removing(dir: &Path, name: &str) -> Option<RemovingMark>` — absent → `None`; unreadable or not TOML → `Some(RemovingMark { step: StopRuns, error: Some("the removal marker cannot be read".into()), started_at: UNIX_EPOCH })`
  - `pub fn write_removing(dir: &Path, name: &str, m: &RemovingMark) -> io::Result<()>` — 0600 temp file + rename, as `write_project`
  - `pub fn clear_removing(dir: &Path, name: &str) -> io::Result<()>` — `NotFound` is `Ok`
  - `pub fn being_removed(name: &str) -> String` → `project {name} is being removed`
  - `ProjectEntry` gains `#[serde(skip_serializing_if = "Option::is_none")] pub removing: Option<RemovingMark>`, filled by `list()` for every listed entry (readable or broken).
- Produces (in `src/store.rs`):
  - `pub fn removing(&self, project: &str) -> bool` — `projects_dir` set and `projects::is_removing`
  - Guards returning `StoreError::Invalid(being_removed(p))`: `create` (after `registered_project`); `update_locked` when a move is asked, for the old project and for the target; `set_status_locked` when `status == Queued`; `answer_if`. Other status changes stay allowed (the owner can still close a ticket).
  - `pub fn remove_project(&self, project: &str) -> Result<()>` — under the write lock: invalid name → `Invalid`; the entry named exactly `project` in the tickets folder (`has_entry`) is removed (a real folder with `remove_dir_all`, a symlink with `remove_file`, never followed); absent is `Ok`; every `seen` key starting with `"{project}/"` is dropped.
  - `pub fn next_number(&self, project: &str) -> Result<u64>` — what `allocate_number` would hand out, without writing: `max(counter or 1, highest file/attachments number + 1)`, counter read with `ticket_numbers::read`. Extract the floor computation of `allocate_number` into `fn number_floor(&self, project: &str) -> Result<u64>` and use it in both.

- [ ] **Step 1: Write the failing tests**

In `src/store.rs` `mod tests` (store opened `.with_projects_dir(dir)`, `bob.toml` and `ann.toml` written there):

```rust
#[test]
fn a_removing_project_refuses_create_queue_answer_and_moves() {
    // t = bob ticket in backlog; a = ann ticket in backlog; q = bob ticket asked (ask_if → needs_you)
    // projects::write_removing(dir, "bob", &mark) then:
    // create(project "bob") -> Err(Invalid(m)) with m == "project bob is being removed"
    // queue(t) -> same; update(t, project "ann") -> same; update(a, project "bob") -> same
    // answer_if(q, "yes", "me") -> same
    // set_status(t, Done, None, "me") -> Ok
    // projects::clear_removing(dir, "bob"); queue(t) -> Ok
}

#[test]
fn remove_project_deletes_only_that_folder() {
    // tickets in bob and bobby; remove_project("bob") -> Ok; tickets/bob gone,
    // list() holds only bobby's; remove_project("bob") again -> Ok;
    // a symlink tickets/link -> other dir: remove_project("link") removes the link, the target stays
    // remove_project("../x") -> Err(Invalid(_))
}

#[test]
fn next_number_peeks_without_allocating() {
    // 2 bob tickets -> next_number("bob") == 3, twice; after remove_project("bob") still 3;
    // create in bob -> id "bob/T-0003"
}
```

In `src/projects.rs` `mod tests`:

```rust
#[test]
fn removing_marker_round_trips_and_is_not_a_project() {
    // write_removing(dir,"bob",&m{Sandbox, Some("osh refused: busy")}); read_removing == Some(m)
    // project_names(dir) == ["bob"] (bob.toml written too); is_removing true; clear_removing; false
    // garbage file bob.removing -> read_removing error == Some("the removal marker cannot be read")
}

#[test]
fn list_shows_a_removing_project() {
    // list() entry bob: removing == Some(m); serde_json of the entry has
    // "removing": {"step": "sandbox", "error": "osh refused: busy", ...}; ann has no "removing" key
}
```

- [ ] **Step 2: Run to verify they fail**

Run: `gtimeout -k 5 600 cargo test --lib -- removing remove_project next_number`
Expected: FAIL to compile.

- [ ] **Step 3: Implement** the projects.rs items and the store items above. Every existing `ProjectEntry { .. }` literal gets `removing: None` (or the read mark).

- [ ] **Step 4: Run to verify they pass**

Run: `gtimeout -k 5 600 cargo test --lib -- removing remove_project next_number`
Expected: PASS (5 tests).

- [ ] **Step 5: Commit** (`git add src/projects.rs src/store.rs`; message `feat(projects): removal marker; the store refuses work in a project being removed` + the two trailer lines).

---

### Task 3: Per-project data deletion helpers (model: opus)

**Files:**
- Modify: `src/transcripts.rs`, `src/runner_state.rs`, `src/github_token.rs` (tests in each `mod tests`)

**Interfaces:**
- Produces:
  - `Transcripts::has_project(&self, project: &str) -> bool` — some `runs/<flat>` entry whose `TicketId::from_flat(name).project == project`
  - `Transcripts::remove_project(&self, project: &str) -> Vec<String>` — removes every such `runs/<flat>` (link removed, never followed); returns the ones that could not be removed as `runs/<flat>`; a missing `runs/` is empty. Entries that are no flat ticket name are left alone.
  - `RunnerState::remove_project(&self, project: &str) -> io::Result<Vec<String>>` — drops every run record and kept ticket state whose id parses to `project`, persisted once (nothing to drop: no write); returns the dropped ids sorted, without duplicates.
  - `github_token::forget_stored(home: &Path, project: &str) -> io::Result<()>` — drops the project's entry from `github-tokens.toml`; no file or no entry is `Ok` with no write. Move the write half of `record_stored` (same lock, temp file, 0600, rename) into `fn write_stored(home: &Path, all: Vec<StoredToken>) -> io::Result<()>` used by both.

- [ ] **Step 1: Write the failing tests**

```rust
// transcripts.rs
#[test]
fn remove_project_deletes_only_its_tickets_runs() {
    // dirs runs/bob-T-0001/x, runs/bob-T-0002, runs/bobby-T-0001, runs/a_db-T-0001 (a.b),
    // runs/a__b-T-0001 (a_b), runs/notes
    // has_project("bob") true; remove_project("bob") == []; bob-* gone, bobby-T-0001 and notes stay
    // remove_project("a.b") == []; a_db-T-0001 gone, a__b-T-0001 stays; has_project("bob") false
}

// runner_state.rs
#[test]
fn remove_project_drops_runs_and_kept_state_of_its_tickets() {
    // put records bob/T-0001 and bobby/T-0001; update_ticket("bob/T-0002", queue one message)
    // remove_project("bob") == ["bob/T-0001", "bob/T-0002"]
    // RunnerState::open(same path): all() has only bobby/T-0001; ticket("bob/T-0002") == default
    // remove_project("nope") == [] and the file's mtime is unchanged
}

// github_token.rs
#[test]
fn forget_stored_drops_only_that_project() {
    // record_stored bob and ann; forget_stored(home,"bob"); read_stored == [ann];
    // forget_stored(home,"bob") again Ok; empty home Ok and no file made
}
```

- [ ] **Step 2: Run to verify they fail**

Run: `gtimeout -k 5 600 cargo test --lib -- remove_project_d forget_stored`
Expected: FAIL to compile.

- [ ] **Step 3: Implement** the four functions.

- [ ] **Step 4: Run to verify they pass** — same command, PASS (3 tests).

- [ ] **Step 5: Commit** (`git add src/transcripts.rs src/runner_state.rs src/github_token.rs`; message `feat: delete a project's saved runs, runner state and token record` + trailers).

---

### Task 4: The runner stops and refuses a removing project's work (model: opus)

**Files:**
- Modify: `src/runner.rs`, `src/images.rs` (`MessageError::Removing`), `src/http.rs` (`AnswerError::Removing` → 409)
- Test: `tests/runner.rs`

**Interfaces:**
- Consumes: `projects::is_removing`, `projects::being_removed` (Task 2).
- Produces:
  - `fn project_removing(&self, project: &str) -> bool` on `Runner` — `inner.projects_dir` set and `projects::is_removing` (the runner reads its own `projects_dir`; the test store has none).
  - `left_working` and `left_asking` also answer `true` when the ticket's project is removing. That ends every wait that polls them (job follow, session step, usage-limit pause `wait_pause`, slot `wait_slot`, sandbox create wait, screenshots) through the existing `End::Cancelled` / `Followed::Moved` paths.
  - `tick` drops queued tickets of a removing project before claiming; `clean_done` skips them; `type_held_later` returns when the ticket's project is removing.
  - `AnswerError::Removing(String)` and `MessageError::Removing(String)` (the project), both displayed as `being_removed(p)`; `Runner::answer` and `Runner::message` return them first thing when the ticket's project is removing. `src/http.rs` `answer_ticket` maps `AnswerError::Removing` to 409 (`message_agent` already sends other `MessageError`s as 409).
  - `Inner.saves` becomes `Mutex<Vec<(String, JoinHandle<()>)>>` (ticket id, handle); `spawn_save` and `wait_idle` follow.
  - `pub fn runs_of(&self, project: &str) -> Vec<String>` — sorted ids in `running`, `typers` and unfinished `saves` whose `TicketId` project is `project`.
  - `pub const PROJECT_STOP_WAIT: Duration = Duration::from_secs(crate::osh::CALL_TIMEOUT.as_secs() + 30);` — an osh call in flight ends before its run sees the mark.
  - `pub async fn stop_project(&self, project: &str, limit: Duration) -> Result<(), String>` — call with the marker written. Aborts the project's saves (their `.part` files go with step 4), then polls `runs_of(project)` every `min(poll, 200 ms)` until empty (`Ok`) or `limit` passed: `Err(format!("{n} run(s) of {project} still going after {s} s: {ids}"))`, ids comma-separated.

- [ ] **Step 1: Write the failing tests** (in `tests/runner.rs`; mark with `millhouse::projects::write_removing(&env.dir.path().join("projects"), "app", &mark)`; projects registered with `register`)

```rust
#[tokio::test] async fn a_removing_project_is_not_admitted()
// queued app ticket; mark; run_once -> ticket still Queued, no "sandbox_apply" in calls_of

#[tokio::test] async fn stop_project_cancels_a_running_step_and_waits_for_it()
// app ticket with sim AutoReply::Hang and an "other" project's ticket with Hang (max_concurrent 2);
// tick; eventually runs_of("app") non-empty; mark app;
// stop_project("app", 10 s) == Ok; runs_of("app") empty; runs_of("other") still non-empty

#[tokio::test] async fn stop_project_ends_a_usage_limit_wait()
// fixture of usage_limit_pauses_the_context_then_gives_the_step_again with replies
// [ApiError(rate_limit), Hang]; eventually env.status.pauses() non-empty and runs_of non-empty;
// mark; stop_project("app", 10 s) == Ok

#[tokio::test] async fn stop_project_times_out_naming_the_runs()
// Hang run, NOT marked; stop_project("app", 300 ms) -> Err(m), m contains "app/T-0001" and "still going"

#[tokio::test] async fn answer_and_message_are_refused_while_removing()
// app ticket asks (AutoReply::Ask) and waits (needs_you); mark;
// runner.answer(id, "yes") == Err(AnswerError::Removing("app".into()))
// runner.message(id, Message{text:"hi", ..}) -> Err(MessageError::Removing(p)) with p == "app";
// Display of both == "project app is being removed"

#[tokio::test] async fn resume_of_a_removing_project_runs_nothing()            // Review Focus 1
// a working app ticket with a saved run record whose job is running (as the existing resume
// tests build one); mark; resume(); eventually runs_of("app") empty; no new "sandbox_exec"
// start of a step after the mark (calls_of count unchanged after resume settles)

#[tokio::test] async fn clean_done_skips_a_removing_project()                 // Review Focus 2
// done app ticket that needs_cleanup (as the existing clean_done tests make one); mark;
// tick -> no CLEANUP_SCRIPT sandbox_exec, no "runner: cleaned up" comment
```

- [ ] **Step 2: Run to verify they fail**

Run: `gtimeout -k 5 600 cargo test --test runner -- removing stop_project`
Expected: FAIL to compile (`stop_project`, `runs_of`, `Removing` not found).

- [ ] **Step 3: Implement** the items above. In `http.rs`, the new `AnswerError::Removing(_)` arm joins `NotWaiting | NoRun` (409).

- [ ] **Step 4: Run to verify they pass**

Run: `gtimeout -k 5 600 cargo test --test runner -- removing stop_project clean_done usage_limit resume`
Expected: PASS, including the existing `clean_done`, `usage_limit` and `resume` tests.

- [ ] **Step 5: Commit** (`git add src/runner.rs src/images.rs src/http.rs tests/runner.rs`; message `feat(runner): stop and refuse the runs of a project being removed` + trailers).

---

### Task 5: Runner sandbox teardown, forget, and the status hook (model: opus)

**Files:**
- Modify: `src/runner.rs` (`clear_sandbox`, `forget_project`, wiring in `start_with`)
- Modify: `src/runner_state.rs` (`Teardown`, `ProjectTeardown`, new `RunnerStatus` field)
- Modify: `src/playbook.rs` (`REMOVE_CLONE_SCRIPT` next to `CLEANUP_SCRIPT`)
- Test: `tests/runner.rs`, `src/playbook.rs` `mod tests`

**Interfaces:**
- Consumes: `OshClient::sandbox_delete` (Task 1), `RunnerState::remove_project` (Task 3), `stop_project`, `PROJECT_STOP_WAIT` (Task 4).
- Produces (in `src/runner_state.rs`):
  ```rust
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub enum Teardown {
      Stop { project: String },
      Sandbox { project: String, sandbox: String, shared: bool, tickets: Vec<String> },
      Forget { project: String, sandbox: String, shared: bool },
  }
  pub type TeardownFuture = Pin<Box<dyn Future<Output = Result<(), String>> + Send>>;
  pub type ProjectTeardown = Arc<dyn Fn(Teardown) -> TeardownFuture + Send + Sync>;
  impl RunnerStatus {
      pub fn set_project_teardown(&self, t: Option<ProjectTeardown>);
      pub fn project_teardown(&self) -> Option<ProjectTeardown>;
  }
  ```
  (a new tuple field after the pane imager; `Default` gets `Arc::default()`).
- Produces (in `src/runner.rs`):
  - `pub async fn clear_sandbox(&self, project: &str, sandbox: &str, shared: bool, tickets: &[String]) -> Result<(), String>`
    - `shared == false`: `osh.sandbox_delete(sandbox)`; `Deleted` or `AlreadyGone` → `Ok`; error → `Err(format!("osh could not delete the sandbox {sandbox}: {e}"))`.
    - `shared == true`: sandbox not in `osh.sandbox_names()` → `Ok`. Else for each id of `tickets` whose project is `project`: `CLEANUP_SCRIPT` with the same argv as `clean_done` (it kills the tmux session, removes the worktree, the ticket folder and the branch); then `REMOVE_CLONE_SCRIPT` with `project`. Exit 0 → go on; exit 4 → `Err("the sandbox's git lock is busy; run the removal again")`; other exit → `Err(reason_head("cleaning the shared sandbox failed: ", stderr))`; osh error → `Err(e.to_string())`.
  - `pub async fn forget_project(&self, project: &str, sandbox: &str, shared: bool) -> Result<(), String>` — collects failures, keeps going:
    - `state.remove_project(project)` (failure: `runner-state.json`); for each dropped id `status.set_chat(id, None)` and `status.clear_step(id)`;
    - every `<shares>/.message-images/<flat>` of the project (`TicketId::from_flat`) via `remove_share_entry` (failure: `shares/.message-images/<flat>`);
    - not shared: `<shares>/<sandbox>/` whole (failure: `shares/<sandbox>`); shared: only the project's `<shares>/<sandbox>/attachments/<flat>` entries (failure: `shares/<sandbox>/attachments/<flat>`).
    - Any failure → `Err(names.join(", "))`. No shares folder → those parts are skipped.
  - In `start_with`, next to `set_pane_imager`: `status.set_project_teardown(Some(...))` dispatching `Stop` → `stop_project(p, PROJECT_STOP_WAIT)`, `Sandbox` → `clear_sandbox`, `Forget` → `forget_project`.
- Produces (in `src/playbook.rs`):
  ```rust
  /// $1 the project. Removes the project's clone `/sandbox/$1` under the git lock (exit 4 when busy).
  pub const REMOVE_CLONE_SCRIPT: &str = concat!(
      r#"set -eu
  case "$1" in ""|.*|*/*|tickets|attachments) echo "bad project name" >&2; exit 2;; esac
  mkdir -p /sandbox/.millhouse
  "#,
      cleanup_lock!(),
      r#"rm -rf -- "/sandbox/$1"
  trap - EXIT
  unlock
  "#
  );
  ```

- [ ] **Step 1: Write the failing tests**

```rust
// tests/runner.rs
#[tokio::test] async fn clear_sandbox_deletes_with_osh_and_takes_already_gone()
// sim on; start_meanwhile("bob/T-0001"); clear_sandbox("bob","mh-p-bob",false,&[]) == Ok;
// sim().deleted() == ["mh-p-bob"]; second call == Ok (already gone)

#[tokio::test] async fn clear_sandbox_failure_is_an_error()
// sim().refuse_delete(Some("busy")); Err(m), m contains "mh-p-bob" and "busy"

#[tokio::test] async fn clear_sandbox_shared_cleans_only_the_projects_tickets_and_clone()
// script sandbox_list [{"name":"mh-p-a-b","phase":"Ready"}]; sandbox_exec exit 0;
// clear_sandbox("a.b","mh-p-a-b",true,&["a.b/T-0001".into(),"a_b/T-0001".into()]) == Ok;
// calls_of(fake,"sandbox_exec") argv: [sh,-c,CLEANUP_SCRIPT,sh,"a.b","millhouse/a.b/T-0001",
//   "/sandbox/tickets/a_db-T-0001","a_db-T-0001"] then [sh,-c,REMOVE_CLONE_SCRIPT,sh,"a.b"];
// nothing for a_b/T-0001; no "sandbox_delete" call

#[tokio::test] async fn clear_sandbox_shared_lock_busy_is_an_error()
// sandbox_exec exit 4 -> Err containing "busy"

#[tokio::test] async fn forget_project_drops_state_images_and_share()
// shares/mh-p-bob/attachments/bob-T-0001/f, shares/.message-images/bob-T-0001/i.png,
// shares/.message-images/bobby-T-0001/i.png; state.update_ticket("bob/T-0001", one queued msg);
// forget_project("bob","mh-p-bob",false) == Ok; shares/mh-p-bob gone; bobby images stay;
// state.ticket("bob/T-0001") == default

#[tokio::test] async fn forget_project_shared_keeps_the_others_copies()
// shares/mh-p-a-b/attachments/{a_db-T-0001, a__b-T-0001}; forget_project("a.b","mh-p-a-b",true)
// == Ok; a_db-T-0001 gone, a__b-T-0001 and the folder stay

#[tokio::test] async fn start_with_sets_the_project_teardown()
// after start_with (as the existing start_with tests do): status.project_teardown().is_some()

// src/playbook.rs mod tests
#[test] fn remove_clone_script_refuses_odd_names()
// `sh -c REMOVE_CLONE_SCRIPT sh <name>` for "", ".x", "a/b", "tickets", "attachments" exits 2
// with "bad project name" (the case line runs before anything touches the disk)
```

- [ ] **Step 2: Run to verify they fail**

Run: `gtimeout -k 5 600 cargo test --test runner -- clear_sandbox forget_project start_with_sets`
Expected: FAIL to compile.

- [ ] **Step 3: Implement** the items above.

- [ ] **Step 4: Run to verify they pass**

Run: `gtimeout -k 5 600 cargo test --test runner -- clear_sandbox forget_project start_with` and `gtimeout -k 5 600 cargo test --lib remove_clone_script`
Expected: PASS.

- [ ] **Step 5: Commit** (`git add src/runner.rs src/runner_state.rs src/playbook.rs tests/runner.rs`; message `feat(runner): delete or clean a removed project's sandbox and forget its data` + trailers).

---

### Task 6: Confirm codes and the removal preview (model: opus)

**Files:**
- Create: `src/projects/removal.rs` (declared `mod removal;` in `src/projects.rs`, items re-exported with `pub use removal::{...}`)
- Modify: `src/projects.rs` (`Inner` fields, `with_runner`), `src/github_token.rs` (`TokenStore::remove`, `OshSecrets::remove`), `tests/api.rs` (`FakeStore::remove`), `src/main.rs` (`.with_runner(status.clone())` on `projects`)
- Test: `src/projects/removal.rs` `mod tests`, `tests/projects.rs`, `src/github_token.rs` `mod tests`

**Interfaces:**
- Consumes: Task 2 marker functions, `Store::next_number`; Task 3 `Transcripts::has_project`.
- Produces:
  - `TokenStore::remove(&self, name: &str) -> Result<(), String>`; `OshSecrets` runs `osh mcp secret remove <NAME>` with `run_limited` and `self.limit`: exit 0 → `Ok`; exit 1 with stderr containing `no secret named` → `Ok`; timeout → `Err("osh mcp secret remove did not finish in {s} s")`; other exit → `Err("osh mcp secret remove exited with {c}: {stderr}")`; killed → `Err("osh mcp secret remove was killed")`.
  - `pub const CODE_LIFE: Duration = Duration::from_secs(5 * 60);`
  - `pub const CODE_REFUSED: &str = "preview again: the confirm code is missing, wrong or expired";`
  - `pub const REVOKE_LINE: &str = "the GitHub token itself: revoke it at https://github.com/settings/personal-access-tokens";`
  - `#[derive(Default)] pub struct ConfirmCodes` with `pub fn issue(&mut self, project: &str, now: Instant) -> Result<String, String>` (8 lowercase hex from 4 `getrandom` bytes; replaces the project's older code) and `pub fn take(&mut self, project: &str, code: &str, now: Instant) -> bool` (always removes the project's entry; `true` only when equal by `subtle::ConstantTimeEq` and `now - issued < CODE_LIFE`).
  - `#[derive(Debug, Clone, Serialize)] pub struct RemovalPreview { pub project: String, pub context: Context, pub tickets: usize, pub running: usize, pub sandbox: String, pub confirm_code: String, #[serde(skip_serializing_if = "Option::is_none")] pub repo_url: Option<String>, pub deletes: Vec<String>, pub keeps: Vec<String>, #[serde(skip_serializing_if = "Option::is_none")] pub unfinished: Option<String> }`
  - `pub(crate) struct Facts { project, context, tickets: usize, ticket_ids: Vec<String>, running: usize, sandbox: String, sandbox_shared_with: Option<String>, repo_url: Option<String>, secret: Option<String>, secret_stored: bool, secret_shared_with: Option<String>, has_runs: bool, next_number: u64, unfinished: Option<String> }`
  - `pub(crate) fn lines(f: &Facts) -> (Vec<String>, Vec<String>)` — `(deletes, keeps)`, exact copy:
    - deletes, in order, each only when it applies: `{n} tickets and their attachments` (`1 ticket and its attachments` for one; none for 0); `{r} running agents are stopped` (`1 running agent is stopped`); `the sandbox {sandbox} and everything in it` (not shared); `saved runs and transcripts` (has_runs); `osh's copy of the GitHub token {SECRET}` (stored, not shared).
    - keeps, in order: `the GitHub repo {url}` (on github.com; `the repo {url}` otherwise; none without a URL); `the sandbox {sandbox} is kept: project {other} uses it too` (shared); `osh's copy of the GitHub token {SECRET} is kept: project {other} uses it too` (stored and shared); `REVOKE_LINE` (stored); `the ticket number counter (a new {project} project continues at T-{n:04})`.
  - `impl Projects { pub fn with_runner(self, status: RunnerStatus) -> Projects; pub async fn removal_preview(&self, name: &str) -> Result<RemovalPreview, ProjectError>; pub(crate) async fn facts(&self, name: &str) -> Result<Facts, ProjectError> }`
  - New `Inner` fields: `runner: Option<RunnerStatus>`, `codes: std::sync::Mutex<ConfirmCodes>`, `removals: std::sync::Mutex<BTreeMap<String, RemovalStep>>` (removals running now, with their step; Task 7 fills it), `shares: PathBuf` (`runner::shares_dir(home)`).
- `facts` rules: the file is read with `read_project` (exact name; none → `ProjectError::NotFound(format!("no project {name}"))`). `tickets`/`ticket_ids`: store entries (ok and broken) of the project. `running`: those ids with `runner.is_active(id)` (0 without a runner). `sandbox_shared_with`: the first other registered project, by name, whose readable file gives the same `sandbox_name`. `repo_url`: `ContextConfig::repo_url_or(file.repo_url, name)` (none without the context's config). `secret`: `gh::url_secret(url)`; `secret_shared_with`: the first other project whose URL gives the same secret. `secret_stored`: GitHub hooks set and `store.names()` holds it (an error counts as stored; no hooks → false). `has_runs`: `Transcripts::new(home).has_project`. `next_number`: `store.next_number`. `unfinished`: a removal running now (`removals`) → `a removal of {name} is running now: {step label}`; else a marker → `a removal was started and did not finish: {error}` (no error → `it stopped while {step label}`).

- [ ] **Step 1: Write the failing tests**

```rust
// src/projects/removal.rs
#[test] fn lines_match_the_spec_example() {
    // Facts{ project "bob", tickets 12, running 2, sandbox "mh-p-bob",
    //   repo "https://github.com/Guilospanck/bob.git", secret "BOB_GITHUB_TOKEN", stored, has_runs,
    //   next_number 13, nothing shared }
    // deletes == ["12 tickets and their attachments", "2 running agents are stopped",
    //   "the sandbox mh-p-bob and everything in it", "saved runs and transcripts",
    //   "osh's copy of the GitHub token BOB_GITHUB_TOKEN"]
    // keeps == ["the GitHub repo https://github.com/Guilospanck/bob.git", REVOKE_LINE,
    //   "the ticket number counter (a new bob project continues at T-0013)"]
}
#[test] fn lines_leave_out_what_does_not_exist()
// tickets 0, running 0, no runs, not stored -> deletes == ["the sandbox mh-p-bob and everything in it"];
// keeps == [repo line, counter line]; tickets 1, running 1 -> singular lines
#[test] fn shared_sandbox_and_secret_are_kept_with_who_uses_them()
// sandbox_shared_with Some("a_b"), secret_shared_with Some("x2"), stored ->
// no sandbox or secret line in deletes; keeps holds
// "the sandbox mh-p-a-b is kept: project a_b uses it too",
// "osh's copy of the GitHub token X_GITHUB_TOKEN is kept: project x2 uses it too", REVOKE_LINE
#[test] fn codes_are_one_time_and_expire()
// c = issue("bob", t0): 8 chars, all in 0-9a-f; take("bob", &c, t0) true; again false
// c = issue; take("bob","wrong",t0) false; take("bob",&c,t0) false (spent by the wrong try)
// c1 = issue; c2 = issue; take(c1) false; c2 = issue; take("bob",&c2,t0) true
// c = issue("bob"); take("ann",&c,t0) false; take("bob",&c,t0+CODE_LIFE) false
// c = issue("bob",t0); take("bob",&c,t0+CODE_LIFE-1s) true

// tests/projects.rs
#[tokio::test] async fn removal_preview_lists_and_gives_a_code()
// add bob (personal, template github acme), 2 tickets; preview: tickets 2, sandbox "mh-p-bob",
// confirm_code.len() == 8, deletes[0] == "2 tickets and their attachments",
// keeps.last() == "the ticket number counter (a new bob project continues at T-0003)",
// keeps[0] == "the GitHub repo https://github.com/acme/bob.git"; preview("nope") -> NotFound
#[tokio::test] async fn removal_preview_of_a_marked_project_says_it_did_not_finish()
// write_removing(bob, Sandbox, error "osh refused: busy") ->
// unfinished == Some("a removal was started and did not finish: osh refused: busy")
#[tokio::test] async fn removal_preview_names_a_project_sharing_the_sandbox()
// add a.b and a_b -> keeps contains "the sandbox mh-p-a-b is kept: project a_b uses it too"

// src/github_token.rs
#[test] fn secret_remove_runs_osh_and_takes_a_missing_secret()
// fake osh script recording argv: argv == "mcp secret remove APP_GITHUB_TOKEN", Ok;
// script `echo "osh: mcp: no secret named X" >&2; exit 1` -> Ok;
// script `echo boom >&2; exit 2` -> Err containing "exited with 2: boom"
```

- [ ] **Step 2: Run to verify they fail**

Run: `gtimeout -k 5 600 cargo test --lib -- lines_ shared_sandbox_and_secret codes_are secret_remove` and `gtimeout -k 5 600 cargo test --test projects removal_preview`
Expected: FAIL to compile.

- [ ] **Step 3: Implement** the items above; wire `.with_runner(status.clone())` on `projects` in `src/main.rs` `serve`.

- [ ] **Step 4: Run to verify they pass** — same commands, PASS.

- [ ] **Step 5: Commit** (`git add src/projects.rs src/projects/removal.rs src/github_token.rs src/main.rs tests/api.rs tests/projects.rs`; message `feat(projects): removal preview with a one-time confirm code` + trailers).

---

### Task 7: The removal operation (model: opus)

**Files:**
- Modify: `src/projects/removal.rs`, `src/projects.rs` (`ProjectError` variants), `src/http.rs` (`From<ProjectError>` arms, needed to compile)
- Test: `tests/projects.rs`

**Interfaces:**
- Consumes: everything from Tasks 2 to 6; `RunnerStatus::project_teardown`, `Teardown`.
- Produces:
  - `ProjectError::Removing(String)` (a removal of this project is already running) and `ProjectError::RemoveFailed { step: RemovalStep, reason: String }`, displayed as `{step label} failed: {reason}; the project stays marked as being removed; run the removal again`. In `http.rs`: `Removing` → 409; `RemoveFailed` with `Sandbox | Secret` → 502, with `StopRuns | Files` → 500; both send their text.
  - `#[derive(Debug, Clone, Serialize)] pub struct Removed { pub project: String, pub done: Vec<String> }` — `done` is the `deletes` lines computed at the start.
  - `pub async fn remove(&self, name: &str, confirm: &str, code: &str) -> Result<Removed, ProjectError>` — runs on a `tokio::spawn`ed task (as `create`), so a dropped request cannot stop it between steps.
- Algorithm (order matters; not determined by the tests alone):
  1. `read_project` exact → none: `NotFound(format!("no project {name}"))` (the code is not touched).
  2. `let ok = codes.take(name, code, Instant::now())` — spent whatever follows.
  3. `confirm != name` → `Invalid(format!("confirm must be exactly the project name {name}"))`; `!ok` → `Invalid(CODE_REFUSED)`.
  4. Insert `name` into `removals` (already there → `Removing(format!("a removal of {name} is already running"))`); a guard removes it on every exit.
  5. `facts(name)`; `done = lines(&facts).0`.
  6. Each step: write the marker `RemovingMark { step, error: None, started_at }` (`started_at` kept from an existing marker), update `removals`, `changed()`, then run it. A failure: write the marker with `error: Some(reason)`, `changed()`, return `RemoveFailed { step, reason }`.
     - `StopRuns`: no teardown hook → reason `the runner is not running; start the server's runner and run the removal again`; else `Teardown::Stop { project }`.
     - `Sandbox`: `Teardown::Sandbox { project, sandbox, shared: sandbox_shared_with.is_some(), tickets: ticket_ids }`.
     - `Secret`: when `secret` is some, not shared, and GitHub hooks are set: `store.remove(secret)` on a blocking task. Otherwise nothing.
     - `Files`: `Teardown::Forget { project, sandbox, shared }`, `Transcripts::new(home).remove_project`, `store.remove_project(name)` (failure `tickets/{name}`), `github_token::forget_stored` (failure `github-tokens.toml`); every failure is collected and the others still run. Any failure → reason `could not delete: {names}`. Only when none failed: remove `projects/{name}.toml` (failure `projects/{name}.toml`), then `clear_removing` (failure `projects/{name}.removing`).
  7. `changed()`; `Ok(Removed { project, done })`.

- [ ] **Step 1: Write the failing tests** (in `tests/projects.rs`; a test `RunnerStatus` whose teardown hook records each `Teardown` and answers from a per-variant `Result` the test sets; a test `TokenStore` recording `remove` calls, installed with `with_github_tokens`; GitHub check and grant as no-op fakes)

```rust
#[tokio::test] async fn remove_runs_the_steps_in_order_and_deletes_the_data()
// add bob; 2 tickets; runs/bob-T-0001 dir; record_stored bob; preview -> code
// remove("bob","bob",&code) == Ok(r); r.done == preview.deletes
// teardown calls == [Stop{bob}, Sandbox{bob,"mh-p-bob",false,[bob/T-0001,bob/T-0002]}, Forget{bob,"mh-p-bob",false}]
// secret removes == ["BOB_GITHUB_TOKEN"]; tickets/bob, runs/bob-T-0001, projects/bob.toml,
// projects/bob.removing all gone; ticket-numbers.toml still has bob = 3;
// read_stored has no bob; changes receiver got at least one message; list() has no bob
#[tokio::test] async fn wrong_reused_and_expired_codes_and_confirm_are_refused()
// confirm "Bob" -> Invalid containing "confirm must be exactly the project name bob";
// same code again -> Invalid(CODE_REFUSED) (spent); new preview, code "00000000" -> CODE_REFUSED,
// then the right code -> CODE_REFUSED; no teardown call, no marker, bob.toml still there
// remove("nope", ...) -> NotFound
#[tokio::test] async fn a_failed_sandbox_step_keeps_files_and_the_mark_and_a_rerun_finishes()
// Sandbox answers Err("osh refused: busy") -> Err(RemoveFailed{step: Sandbox, reason}) with
// reason containing "busy"; bob.toml and tickets remain; read_removing(bob) ==
// {step: Sandbox, error: Some(reason)}; list() entry bob has removing set; no secret removed;
// store.create(bob) -> Err containing "project bob is being removed";
// Sandbox -> Ok; new preview: unfinished starts with "a removal was started and did not finish: ";
// remove -> Ok; everything gone
#[tokio::test] async fn a_failure_inside_file_deletion_names_what_is_left()
// make tickets/ read-only (0o500) so tickets/bob cannot go -> Err(RemoveFailed{step: Files, reason})
// reason contains "tickets/bob" and no absolute path (does not contain the tempdir path);
// projects/bob.toml still there, marker step files; restore 0o700, new preview, remove -> Ok
#[tokio::test] async fn runner_off_fails_at_stop()
// no teardown hook -> RemoveFailed{step: StopRuns, reason contains "the runner is not running"};
// nothing deleted, marker written
#[tokio::test] async fn shared_sandbox_and_secret_are_kept()                    // Review Focus 4
// add a.b and a_b -> remove a.b: Sandbox{shared:true, tickets:[a.b ids only]}, Forget{shared:true};
// add x1 and x2 with repo_url "https://github.com/acme/shared.git" -> remove x1: no secret remove,
// x2.toml stays
#[tokio::test] async fn concurrent_removal_is_refused()
// Stop hook waits on a tokio Notify; spawn remove #1; eventually preview shows
// unfinished == "a removal of bob is running now: stopping agents"; remove #2 with that new code
// -> Err(Removing(_)); notify; #1 -> Ok
#[tokio::test] async fn readding_the_name_continues_the_numbers()               // Review Focus 3
// remove bob (2 tickets) -> add bob again -> list() entry bob has no removing; create a ticket
// -> "bob/T-0003"; no runs/bob-* dir
#[tokio::test] async fn a_dropped_request_still_finishes()                      // Review Focus 5
// Stop hook waits on a Notify; start remove(...) and drop its future once the marker exists;
// notify; eventually projects/bob.toml is gone
```

- [ ] **Step 2: Run to verify they fail**

Run: `gtimeout -k 5 600 cargo test --test projects -- remove readding concurrent runner_off shared_sandbox a_dropped a_failure a_failed wrong_reused`
Expected: FAIL to compile (`remove` not found).

- [ ] **Step 3: Implement** the variants, `Removed`, `remove` and the `http.rs` arms.

- [ ] **Step 4: Run to verify they pass** — same command, PASS (9 tests); also `gtimeout -k 5 600 cargo test --test projects removal_preview` still passes.

- [ ] **Step 5: Commit** (`git add src/projects.rs src/projects/removal.rs src/http.rs tests/projects.rs`; message `feat(projects): remove a project in one server operation` + trailers).

---

### Task 8: HTTP routes and the MCP tool (model: sonnet)

**Files:**
- Modify: `src/http.rs` (two routes and handlers), `src/mcp.rs` (tool)
- Test: `tests/api.rs`, `tests/mcp.rs`

**Interfaces:**
- Consumes: `Projects::removal_preview`, `Projects::remove`, `RemovalPreview`, `Removed` (Tasks 6, 7).
- Produces:
  - `GET /api/projects/{name}/removal` → 200 `RemovalPreview` JSON; 404 for an unregistered name.
  - `DELETE /api/projects/{name}` with body `#[derive(Deserialize)] #[serde(deny_unknown_fields)] struct RemoveBody { confirm: String, code: String }` (`DefaultBodyLimit::max(4096)`) → 200 `Removed` JSON; errors through `From<ProjectError>`. Route: `.route("/projects/{name}", delete(remove_project))`.
  - MCP `#[derive(Deserialize, JsonSchema)] #[serde(deny_unknown_fields)] pub struct RemoveProjectParams { pub name: String, #[serde(default)] pub confirm: Option<String>, #[serde(default)] pub code: Option<String> }`; tool `remove_project`, description (exact): `Remove a project for good: stops its agents and deletes its tickets, its osh sandbox, saved runs and osh's copy of its GitHub token; the GitHub repo is kept. First call it with only name: that deletes nothing and returns what would be deleted and kept, with a confirm_code. Show that to the owner; only when the owner agrees, call it again with confirm set to the name and code set to the confirm_code (valid 5 minutes, once).`
    - neither `confirm` nor `code`: the preview JSON plus `"next": "show this to the owner; to remove it, call remove_project again with confirm set to \"<name>\" and code set to \"<confirm_code>\""`.
    - both: `remove(name, confirm, code)` → `ok_json(&Removed)` or `project_fail(e)`.
    - one of them: `fail("give both confirm and code from a preview, or neither; nothing was removed")`.
    - Tracked as `self.tracked("remove_project", None, fut)`.

- [ ] **Step 1: Write the failing tests**

```rust
// tests/api.rs, next to app_with_tokens: an app with Projects (with a runner status whose
// teardown answers Ok) and one registered project bob with one ticket
#[tokio::test] async fn removal_preview_then_delete_removes_the_project()
// GET /api/projects/nope/removal -> 404
// GET /api/projects/bob/removal -> 200, v["sandbox"] == "mh-p-bob", v["confirm_code"] 8 chars,
//   v["deletes"][0] == "1 ticket and its attachments"
// DELETE /api/projects/bob {"confirm":"Bob","code":c} -> 400
// DELETE again with confirm "bob" and c -> 400, error == CODE_REFUSED
// new preview; DELETE {"confirm":"bob","code":c2,"x":1} -> 400 (unknown field)
// new preview; DELETE ok -> 200, v["project"] == "bob"; GET /api/projects has no bob
#[tokio::test] async fn a_failed_removal_says_the_step()
// teardown Sandbox answers Err("osh refused: busy") -> DELETE -> 502,
//   error starts with "deleting the sandbox failed: "
#[tokio::test] async fn answer_to_a_removing_projects_ticket_is_a_conflict()
// a status whose answerer returns Err(AnswerError::Removing("bob")) -> POST .../answer -> 409,
//   error == "project bob is being removed"

// tests/mcp.rs
// add "remove_project" to the tool-name list of the existing listing test
#[tokio::test] async fn remove_project_previews_then_removes()
// add_project bar; remove_project {name:"bar"} -> v["confirm_code"], v["next"] ==
//   "show this to the owner; to remove it, call remove_project again with confirm set to \"bar\" and code set to \"<code>\""
// remove_project {name:"bar", code:c} -> is_error, text contains "nothing was removed"
// remove_project {name:"bar", confirm:"bar", code:c} -> ok (needs a teardown hook on the server's
//   RunnerStatus: set one answering Ok in the test's start helper); list_projects has no bar
```

- [ ] **Step 2: Run to verify they fail**

Run: `gtimeout -k 5 600 cargo test --test api -- removal a_failed_removal removing_projects` and `gtimeout -k 5 600 cargo test --test mcp -- remove_project tools`
Expected: FAIL (404 for the new routes, unknown tool).

- [ ] **Step 3: Implement** the routes, handlers and tool.

- [ ] **Step 4: Run to verify they pass** — same commands, PASS.

- [ ] **Step 5: Commit** (`git add src/http.rs src/mcp.rs tests/api.rs tests/mcp.rs`; message `feat: removal routes and the remove_project MCP tool` + trailers).

---

### Task 9: `millhouse project remove` (model: sonnet)

**Files:**
- Modify: `src/reset.rs` (extract the typed confirmation), `src/main.rs` (subcommand and flow; tests in its `mod tests`)

**Interfaces:**
- Produces:
  - `pub fn ask_typed(word: &str, input: &mut dyn BufRead, out: &mut dyn Write) -> io::Result<bool>` in `src/reset.rs`: writes `type {word} to continue: `, flushes, reads a line, `line.trim() == word`. `reset::run` uses it with `"reset"` (its own `aborted; nothing was done` line stays).
  - `ProjectCmd::Remove { name: String, #[arg(long)] yes: bool }` with doc: `Remove a project: stops its agents and deletes its tickets, its osh sandbox, saved runs and osh's copy of its GitHub token (the GitHub repo is kept). Asks you to type the name first.` and `yes` doc `Do not ask (needed when stdin is not a terminal).`
  - `const REMOVE_WAIT: Duration = Duration::from_secs(360);` (above the server's stop wait, osh call limit and secret limit together).
  - `fn removal_text(v: &serde_json::Value) -> String` — lines: `remove project {project} ({context})`, then `unfinished` if present, then `deletes:` and `  - {line}` each, then `keeps:` and `  - {line}` each.
  - `fn remove_refusal(yes: bool, interactive: bool) -> Option<&'static str>` → `Some("refusing: stdin is not a terminal; pass --yes to remove without asking")` when `!yes && !interactive`.
  - `async fn remove_project(name: &str, yes: bool) -> std::io::Result<ExitCode>`: refusal → print to stderr, exit 2. `valid_name(name)` false → error. GET `/api/projects/{name}/removal` (`ANSWER_WAIT`); print `removal_text`; unless `yes`, `reset::ask_typed(name, ...)` false → print `aborted; nothing was done`, exit 1. DELETE `/api/projects/{name}` with `{"confirm": name, "code": v["confirm_code"]}` (`REMOVE_WAIT`); `Ok` → `removed {name}`, exit 0; `Err(e)` → stderr `{e}`, exit 1. Interactive is `std::io::stdin().is_terminal()`, as `reset`.

- [ ] **Step 1: Write the failing tests** (`src/main.rs` `mod tests`)

```rust
#[test] fn removal_text_prints_the_servers_lines()
// v = the spec's example preview JSON -> text contains "remove project bob (personal)",
// "deletes:\n  - 12 tickets and their attachments", "keeps:\n  - the GitHub repo https://github.com/Guilospanck/bob.git"
#[test] fn remove_needs_a_terminal_or_yes()
// remove_refusal(false,false) is Some(..) containing "pass --yes"; (true,false), (false,true) None
#[test] fn ask_typed_needs_the_exact_word()
// reset::ask_typed("bob", "bob\n") true and out contains "type bob to continue: ";
// "Bob\n" false; "" false
#[tokio::test] async fn api_request_sends_delete_with_its_body()
// like api_request_sends_method_path_and_json_body with "DELETE", "/api/projects/bob",
// {"confirm":"bob","code":"3f9c1a7e"}: request starts with "DELETE /api/projects/bob HTTP/1.1"
// and carries the JSON body
```

- [ ] **Step 2: Run to verify they fail**

Run: `gtimeout -k 5 600 cargo test --bin millhouse -- removal_text remove_needs api_request_sends_delete` and `gtimeout -k 5 600 cargo test --lib ask_typed`
Expected: FAIL to compile.

- [ ] **Step 3: Implement** the items; dispatch `ProjectCmd::Remove` in `project()`.

- [ ] **Step 4: Run to verify they pass** — same commands plus `gtimeout -k 5 600 cargo test --lib confirmation_must_be_reset`, PASS.

- [ ] **Step 5: Commit** (`git add src/reset.rs src/main.rs`; message `feat(cli): millhouse project remove` + trailers).

---

### Task 10: Terminal app popup (model: sonnet)

**Files:**
- Create: `src/tui/remove_box.rs` (state and keys, no drawing, no I/O; `pub mod remove_box;` in `src/tui/mod.rs`)
- Modify: `src/tui/client.rs`, `src/tui/actions.rs`, `src/tui/actions/overlays.rs`, `src/tui/input.rs`, `src/tui/view/overlay.rs`, `src/tui/view/left.rs`, `src/tui/view.rs` (toast color), `src/tui/toasts.rs`, `src/tui/run.rs`
- Test: `src/tui/actions/tests.rs`, `src/tui/view/overlay.rs` tests, `src/tui/input/tests.rs`

**Interfaces:**
- Consumes: the routes of Task 8; `projects::RemovalStep` (`label`, serde names) for progress.
- Produces:
  - `client.rs`: `const REMOVE_WAIT: Duration = Duration::from_secs(360);` `Api::removal_preview(&self, project: &str) -> Result<Value, ApiErr>` (GET, `file_name_ok` check as the other project calls) and `Api::remove_project(&self, project: &str, code: &str) -> Result<Value, ApiErr>` (DELETE with `{"confirm": project, "code": code}`, `REMOVE_WAIT`). `ApiLike` gets both (the `&Fake` in tests logs `removal_preview {p}` / `remove_project {p} {code}` and answers a canned preview / `{"project": p}`).
  - `remove_box.rs`:
    ```rust
    pub enum RemoveState { Asking, Removing, Failed(String) }
    pub enum RemoveOut { None, Cancel, Confirm }
    pub struct RemoveBox { pub project: String, pub code: String, pub deletes: Vec<String>,
        pub keeps: Vec<String>, pub unfinished: Option<String>, pub typed: String,
        pub wrong: bool, pub state: RemoveState }
    impl RemoveBox {
        pub fn from_preview(v: &Value) -> Option<RemoveBox>; // None without project or confirm_code
        pub fn key(&mut self, k: KeyEvent) -> RemoveOut;
    }
    ```
    Keys: `Asking`: `esc` → `Cancel`; `enter` → `Confirm` when `typed == project`, else `wrong = true`; `backspace` pops; a `typable` char is pushed (at most 100); typing or backspace clears `wrong`. `Removing`: `esc` → `Cancel` (the server goes on; the outcome is flashed), others `None`. `Failed`: any key → `Cancel`.
  - `actions.rs`: `Overlay::Remove(RemoveBox)`; `Job::RemoveProject { project: String, code: String }` (run by `run_api_job`: `Ok(_)` → `Ok(project)`, `Err(e)` → `Err(clean(&e.message))`; `run_tmux_job` lists it as not a tmux job; `run.rs` `spawn_job` sends it to `run_api_job`); `DoneKind::Remove`.
  - `input.rs`: `Action::RemoveProject`; `'D' if ctx.focus == Part::Left => RemoveProject`; `KEYS` row `("D", "on the projects part: remove the project (asks first)")`.
  - `Action::RemoveProject` handler: needs `app.project` (else flash `no project selected`); awaits `self.api.removal_preview(&p)` inline (as the answer box does); `Ok` → `Overlay::Remove(box)`; `Err` → flash its message.
  - Overlay keys: `Confirm` → push `Job::RemoveProject { project, code }`, `state = Removing`, keep open; `Cancel` → close; `None` → keep.
  - `finish` arm `DoneKind::Remove`: `Ok(name)` → close a `Remove` overlay for `name`; push toast `Toast { kind: Kind::Removed, text: format!("removed {name}"), target: Target::Project(name) }`; `needs_reload = true`; when `app.project == Some(name)`, move to the next name in `project_names(app)` after it (else the one before, else `None`) and set `app.ticket = None`. `Err(m)` → a `Remove` overlay in `Removing` gets `state = Failed(m)`; with none open, flash `m`.
  - `toasts.rs`: `Kind::Removed`; `view.rs` gives it the `DONE` color.
  - View (`overlay.rs`): title `remove {project}`; `unfinished` in `FAILED` color; `deletes:` then `  - {line}`; `keeps:` then `  - {line}`; blank; then by state — `Asking`: `type {project} to remove it: {typed}{CURSOR}` (`FAILED` style when `wrong`) and faint `enter removes · esc cancels`; `Removing`: one row per `RemovalStep` label (`stopping agents`, `deleting the sandbox`, `removing the token secret`, `deleting files`), the current step (from the project's `removing.step` in `app.projects`, `StopRuns` before the first reload) marked `…`, earlier ones `✓`, and faint `esc closes; the removal goes on`; `Failed(m)`: `m` in `FAILED` and faint `any key closes`.
  - `left.rs`: a project row whose entry has `removing` shows ` removing` in faint text after the name.

- [ ] **Step 1: Write the failing tests**

```rust
// actions/tests.rs
#[tokio::test] async fn d_on_a_project_opens_the_remove_box_with_the_preview_lines()
// focus Left, app.project "bob"; key 'D' -> log has "removal_preview bob";
// overlay is Remove with deletes/keeps from the fake preview
#[tokio::test] async fn remove_box_needs_the_exact_name()
// type "Bob" + enter -> still Asking, wrong; backspace x3, type "bob" + enter ->
// ui.jobs == [Job::RemoveProject{project:"bob", code:"3f9c1a7e"}], state Removing
#[tokio::test] async fn esc_cancels_and_removes_nothing()
// esc -> overlay None, no job, no "remove_project" in the log
#[test] fn a_finished_removal_closes_with_a_toast_and_moves_the_board()
// app.projects [ann, bob, cid], app.project bob, Remove overlay Removing ->
// finish(Remove, Ok("bob")) -> overlay None, a shown toast text "removed bob", app.project == Some("cid")
#[test] fn a_failed_removal_stays_open_on_the_error()
// finish(Remove, Err("deleting the sandbox failed: busy")) -> state Failed(that text); any key closes
#[tokio::test] async fn run_api_job_removes_the_project()
// run_api_job(&&fake, &Job::RemoveProject{..}) -> Msg::Done{kind: Remove, result: Ok("bob")}

// view/overlay.rs tests
#[test] fn remove_box_shows_deletes_keeps_and_the_prompt()
// screen contains "remove bob", "12 tickets and their attachments", "type bob to remove it:"
#[test] fn remove_box_shows_progress_while_removing()
// app.projects bob with removing.step "sandbox" -> screen contains "✓ stopping agents" and
// "… deleting the sandbox"

// input/tests.rs
#[test] fn capital_d_removes_on_the_projects_part_only()
// 'D' with focus Left -> Some(RemoveProject); focus Board -> None; KEYS has a "D" row
```

- [ ] **Step 2: Run to verify they fail**

Run: `gtimeout -k 5 600 cargo test --lib -- remove_box d_on_a_project esc_cancels a_finished_removal a_failed_removal run_api_job_removes capital_d`
Expected: FAIL to compile.

- [ ] **Step 3: Implement** the items above.

- [ ] **Step 4: Run to verify they pass** — same command, PASS (9 tests).

- [ ] **Step 5: Commit** (`git add src/tui`; message `feat(tui): D removes a project after a typed confirmation` + trailers).

---

### Task 11: README and the final gate (model: haiku)

**Files:**
- Modify: `README.md` ("Projects"; the terminal app's key list if it has one)

**Interfaces:**
- Consumes: the names and copy of Tasks 6 to 10.

- [ ] **Step 1: Edit "Projects"** in `README.md`:
  - A bullet after "Add": `Remove: stops every run of the project's tickets, deletes its osh sandbox (osh's sandbox_delete, which also drops the repo providers osh made for it; the agents' tmux sessions end with it), its tickets and attachments, saved runs, runner state, the sandbox's share folder, message images, its github-tokens.toml entry and osh's copy of its GitHub token. The GitHub repo, its branches and pull requests are kept, and so is the ticket number counter (a project added again under that name continues the numbering). A sandbox or token secret another registered project uses too is kept, and the preview says which project uses it. You see the list first and confirm by typing the name; each removal needs a fresh preview's one-time code (5 minutes). While a removal runs, or after one stopped on an error, the project is marked removing: nothing can be created, queued, answered, messaged or moved into or out of it, and the runner starts none of its tickets. Run the removal again to finish it. Revoke the token itself on GitHub.`
  - Commands: `- millhouse project remove <name> [--yes]`: prints what is deleted and kept, asks you to type the name (exit 1 on anything else); without a terminal it refuses (exit 2) unless `--yes`; exit 0 once the project is gone.
  - Routes: add `GET /api/projects/{name}/removal` (preview with a one-time `confirm_code`), `DELETE /api/projects/{name}` with `{"confirm": "<name>", "code": "<confirm_code>"}`. MCP tools: add `remove_project` (call with only `name` for the preview, then with `confirm` and `code`).
  - "Terminal app": where keys are listed, add `D` on the projects part: remove the project (asks first). "Stop and reset" stays as it is.

- [ ] **Step 2: Run the gate once**

Run: `gtimeout -k 5 1200 just check`
Expected: fmt check, lint and all tests pass. Fix any finding in the file that caused it (never skip a check), rerun.

- [ ] **Step 3: Commit** (`git add README.md` plus any fixed files; message `docs: removing a project` + trailers).

---

## Self-Review Notes

- Spec coverage: preview route and fields (Task 6, 8); one-time code (6, 7); shared sandbox (5, 6, 7); token secret (6, 7); removal steps 1 to 5 and failures (2, 4, 5, 7); marker refusals and `removing` in the list (2, 4); popup with progress, toast and board move (10); command (9); MCP tool (8); docs (11); simulator tests for `sandbox_delete`, `already_gone` and a failure that leaves files (1, 5, 7); expired, reused and wrong codes (6, 7, 8).
- Types used across tasks: `RemovalStep`, `RemovingMark`, `Teardown`, `ProjectTeardown`, `SandboxDeleted`, `ConfirmCodes`, `RemovalPreview`, `Removed`, `ProjectError::{Removing, RemoveFailed}`, `AnswerError::Removing`, `MessageError::Removing`, `RemoveBox`, `Job::RemoveProject`, `DoneKind::Remove`, `Action::RemoveProject`, `Kind::Removed`.
