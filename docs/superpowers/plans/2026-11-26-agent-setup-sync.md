# Agent Setup Sync Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A sandbox millhouse creates gets the owner's Claude setup (skills, plugins, `CLAUDE.md`, tmux/workmux/git config) through osh's agent sync, and a "refresh agent setup" action (terminal app key `R` plus MCP tool) re-runs it for a project's sandboxes.

**Architecture:** Today the sync's apply phase exists only inside osh's terminal app: `sync_steps` (tui/src/app.rs:944) builds `openshell sandbox upload` and `openshell sandbox exec` steps that the TUI runs one by one, and the CLI `osh sync-agents` can only print (`--dry-run`, `--json`, `--preflight`, `--gen-profile`). There is no osh MCP tool for it. So osh gets a non-interactive `osh sync-agents --apply SANDBOX` that checks the policy, runs the steps and prints one JSON report; millhouse runs that CLI on the server's host (`osh.program`, through `exec::run_limited`, with a hard time limit) and turns the report into a ticket comment or a flash.

**Why the CLI and not an osh MCP tool:** (1) the sync reads the owner's host `~/.claude`, `~/.agents` and tmux config and uploads them; an MCP tool would give every client of osh's MCP port (agents included) that power, while the CLI is reachable only by whoever can already run commands as the owner; (2) the installs take minutes and osh's MCP calls are capped at 2 minutes (20 for `sandbox_apply`, `src/osh.rs:17-19`), so a tool would need job polling that the CLI does not; (3) millhouse already runs `osh` as a program (`cfg.osh.program`, `src/setup.rs:401`), and the "runner never calls the `openshell` CLI" rule stays true because only `osh` is called. Cost: the server must run on the machine that holds the owner's Claude setup and osh's default gateway, which is where the osh MCP server runs today.

**Tech Stack:** Rust (both crates), `serde_json`, existing `exec::run_limited`, osh `tui/core` (`cli.rs`, `agents.rs`), `tests/fake-openshell.sh` in osh core.

**Spec:** `/Users/guilospanck/repos/MyRepositories/millhouse/docs/superpowers/specs/2026-11-26-interactive-sessions-design.md` section 9b only.

## Global Constraints

- The sync runs for `claude-code` with the default items only (`osh sync-agents --apply SANDBOX --agent claude-code`, no `--only` from millhouse).
- No automatic updates: the sync runs when millhouse creates a sandbox (`sandbox_apply` reply `action: "created"`) and when the owner refreshes; never on `unchanged`.
- osh's sync never copies `settings.json`, `hooks`, `~/.claude.json` or `skills/synced`; this plan must not change that list.
- Millhouse's hooks, reporter MCP and `/next` command are passed per session, so a sync never overwrites them; this plan writes nothing into the sandbox itself.
- A failed or blocked sync never fails sandbox creation or blocks the ticket; it leaves a ticket comment starting `runner: agent setup: `.
- Millhouse never attaches a provider or changes a network policy for the sync; missing network access is reported, not fixed.
- The runner never calls the `openshell` CLI; only the `osh` program.
- Re-running the sync is idempotent: uploads overwrite, installs reinstall.
- osh repo (`/Users/guilospanck/repos/MyRepositories/oh-my-openshell`, crate dir `tui`): run `cargo fmt`, `cargo clippy --all-targets` (no warnings), `cargo test` before each commit. Millhouse: same. Work on a branch `agent-setup-sync` in each repo, not on `main`.
- Order: osh tasks (1-2) first; millhouse tasks (3-7) need the osh binary from task 2 on `PATH` only for task 7.

## Review Focus

- Network policy lacks what the installs need at sandbox creation: nothing is uploaded or installed, creation still succeeds, and the ticket comment names the missing hosts and the profiles that would fix it (Task 2 `apply_policy_missing_runs_no_step`; Task 5 `policy_missing_comments_and_run_continues`).
- `osh` on the host is older than this change (no `--apply`, usage error exit 2), is not installed, or hangs: a comment says which, the run continues (Task 3 `old_osh_says_upgrade`, `missing_program_is_failed`, `hang_is_killed_at_the_limit`).
- The secret scan flags a staged upload: that item is skipped and listed, the rest are applied (Task 2 `apply_skips_flagged_uploads`).
- A refresh while the sandbox is still being created, or two refreshes at once: they run one after the other, never together (Task 3 `syncs_of_one_sandbox_serialise`).
- Sandbox already exists (`unchanged`), or a project has no sandbox in one context: no sync, no error (Task 5 `unchanged_sandbox_is_not_synced`; Task 6 `refresh_skips_a_context_without_a_sandbox`). Staged copies in `/tmp/sync-agents-*` are removed on every path (Task 2 `apply_removes_stage_dir_on_failure`).

---

## osh repo

### Task 1: Move step building out of the terminal app

**Files:**
- Modify: `tui/core/src/cli.rs` (next to `sync_check`, ~2111): add `sync_steps`, `in_sandbox`
- Modify: `tui/src/app.rs:924-980` (`in_sandbox`, `sync_steps`): become wrappers over core
- Test: `tui/core/src/cli.rs` tests

**Interfaces:**
- Produces: `pub fn sync_steps(sandbox: &str, agent: &str, manifest: &SyncManifest, ids: &[String], skip: usize) -> Vec<Step>` in `osh_core::cli` (same logic as app.rs today: items in manifest order, only `claude-code`/`pi` per `agent` of `claude-code`|`pi`|`both`, `run` arrays become `sandbox exec` steps, `{src,dest}` become `sandbox upload ... --no-git-ignore`, `skip` drops leading steps).
- Consumes: `cli::with_gateway`, `core::sandbox::Step`.

- [ ] **Step 1: Write the failing test** `cli::tests::sync_steps_orders_uploads_and_runs_per_agent`: a manifest with one `run` item (agents `claude-code`: `["echo a"]`, `pi`: `["echo b"]`) and one `upload` item; `sync_steps("sb","claude-code",&m,&ids,0)` has the exec step for `echo a` and the upload step, none for `echo b`; `skip = 1` drops the first.
- [ ] **Step 2:** Run `cargo test -p osh-core sync_steps_orders` (crate name per `tui/core/Cargo.toml`). Expected: FAIL, function not found.
- [ ] **Step 3:** Move the body of `sync_steps` and `in_sandbox` (with its `SANDBOX_PATH` prefix) from `app.rs` to `cli.rs` with the signature above; in `app.rs` keep `pub fn sync_steps(plan: &SyncPlan) -> Vec<Step>` as a one-line call so the existing app tests are untouched.
- [ ] **Step 4:** Run `cargo test` in `tui`. Expected: all pass, including the existing app tests that use `sync_steps`.
- [ ] **Step 5: Commit** `refactor: build sync steps in core`.

### Task 2: `osh sync-agents --apply`

**Files:**
- Modify: `tui/core/src/cli.rs`: add `SyncApply`, `sync_apply`
- Modify: `tui/core/src/agents.rs`: `USAGE` (line 1465) and `cli_main` (line 1468): new mode `--apply SANDBOX`
- Modify: osh `README`/docs section that lists `sync-agents` flags (find with `grep -rn "preflight" --include=*.md`)
- Test: `tui/core/src/cli.rs` tests using `tui/core/tests/fake-openshell.sh` (see how `ops.rs:1388` points `PATH` at it)

**Interfaces:**
- Consumes: Task 1 `sync_steps`; `sync_manifest`, `sync_check`, `sandboxes()` (cli.rs:1135), `cli::run`, `cli::set_thread_gateway`.
- Produces:
  - `pub struct SyncApply { pub sandbox: String, pub status: ApplyStatus, pub applied: Vec<String>, pub skipped: Vec<(String, String)>, pub check: Option<SyncCheck>, pub failed_step: Option<FailedStep>, pub scan: String }`
  - `pub enum ApplyStatus { Applied, Nothing, Policy, Failed, NoSandbox }` (JSON `applied|nothing|policy|failed|no-sandbox`)
  - `pub struct FailedStep { pub index: usize, pub label: String, pub status: String, pub tail: Vec<String> }`
  - `pub fn sync_apply(dir: &Path, sandbox: &str, agent: &str, only: Option<&[String]>, gateway: &str) -> SyncApply`
  - `SyncApply::to_json(&self) -> String` and `SyncApply::exit_code(&self) -> i32` (0 applied/nothing, 1 failed, 3 policy, 4 no-sandbox).
  - CLI: `osh sync-agents --apply SANDBOX [--agent claude-code|pi|both] [--only ID,ID] [--gateway NAME] [--home DIR]`, prints the JSON on stdout, `--home` defaults to the sandbox's own `$HOME` (`sandbox_home`).
  - JSON keys (pinned, millhouse parses them): `sandbox`, `status`, `applied` (ids), `skipped` (`[{"id","reason"}]`, reason `secret-scan` or `host-only`), `missing` (`[{"host","binary"}]`), `fixes` (profile ids), `secret_fixes` (`[{"profile","keys"}]`), `unfixed` (`[{"host","binary"}]`), `failed_step` (`null` or `{"index","label","status","tail"}`), `scan` (`"clean"|"flagged"|"skipped"`, the last when gitleaks is missing; the apply goes on, as the terminal app does).

- [ ] **Step 1: Write failing tests** in `cli.rs`:
  - `apply_policy_missing_runs_no_step`: fake openshell returns a policy without `github.com`; status `Policy`, `check.missing` non-empty, fake's call log has no `upload`/`exec`; `exit_code() == 3`.
  - `apply_runs_default_items_in_order_and_is_applied`: policy allows all; status `Applied`, `applied` equals the ids of items with `default: true`, steps appear in the fake's log in manifest order.
  - `apply_twice_gives_the_same_report`: two calls give equal `to_json()` output and the same step log twice (idempotent).
  - `apply_skips_flagged_uploads`: manifest with one flagged upload id; it is in `skipped` with `secret-scan`, absent from `applied`, other items still run; `scan == "flagged"`.
  - `apply_stops_at_the_first_failed_step`: fake fails step 2; status `Failed`, `failed_step.index == 2` (1-based, as the terminal app shows), `tail` holds the last output lines, later steps not run, `exit_code() == 1`.
  - `apply_unknown_sandbox_is_no_sandbox`: name absent from `sandboxes()`; status `NoSandbox`, exit 4, nothing run.
  - `apply_removes_stage_dir_on_failure`: after a `Failed` and a `Policy` result, `SyncManifest.stage_dir` no longer exists.
  - In `agents.rs` tests: `cli_apply_without_sandbox_is_usage_error` (exit 2).
- [ ] **Step 2:** Run `cargo test -p osh-core apply_` and `cli_apply`. Expected: FAIL, items not defined.
- [ ] **Step 3: Implement `sync_apply`**: set the gateway for this thread; return `NoSandbox` when absent; `sync_manifest`; select ids = `only` or every `default` item of the manifest (never `host-only`); drop flagged ids (`SyncManifest::flagged_ids`) into `skipped`; `sync_check` on the remaining ids and return `Policy` before any step when `!ok`; otherwise run `sync_steps` with `cli::run(&step.prog, &step.args, &[])`, stopping at the first error; always `remove_dir_all(stage_dir)` last. No profile is attached or generated here.
- [ ] **Step 4: Wire `--apply`** in `cli_main` and `USAGE`; print `to_json()` and return `exit_code()`. Document the flag, the JSON keys and the exit codes in the osh docs.
- [ ] **Step 5:** Run `cargo test` in `tui`. Expected: all pass.
- [ ] **Step 6: Check idempotence on a real throwaway sandbox**: create one with osh (default `claude-code` image), run `osh sync-agents --apply NAME --agent claude-code` twice; both exit 0 (or the first exits 3 with the exact missing hosts, in which case attach the fix profile and rerun). Note whether `claude plugin install` of an installed plugin succeeds on the second run; if it fails, change that item's command in `agents.rs::plugins` to tolerate "already installed" and add a test for it. Delete the sandbox with osh afterwards.
- [ ] **Step 7: Commit** `feat: osh sync-agents --apply`.

---

## millhouse repo

### Task 3: `AgentSetup`, the report and the notice text

**Files:**
- Create: `src/agent_setup.rs`; register `pub mod agent_setup;` in `src/lib.rs`
- Modify: `src/config.rs` `OshConfig` (line 77): add `agent_sync: bool` (default `true`) and `agent_sync_secs: u64` (default `1200`)
- Test: `src/agent_setup.rs` tests, `src/config.rs` tests

**Interfaces:**
- Consumes: `exec::run_limited(program, args, limit) -> io::Result<Captured>`, `OshConfig.program`.
- Produces:
  - `pub enum SyncStatus { Applied, Nothing, Policy, Failed, NoSandbox }`
  - `pub struct SyncReport { pub sandbox: String, pub status: SyncStatus, pub applied: Vec<String>, pub skipped: Vec<(String, String)>, pub missing: Vec<(String, String)>, pub fixes: Vec<String>, pub unfixed: Vec<(String, String)>, pub failed_step: Option<(usize, String, Vec<String>)>, pub error: Option<String> }` (`error` is millhouse's own: program missing, timeout, old osh, unreadable JSON; then `status` is `Failed`)
  - `pub fn parse_report(sandbox: &str, code: Option<i32>, stdout: &str, stderr: &str) -> SyncReport` (exit 2 or unparseable stdout with usage text on stderr: `error` is `"osh does not support sync-agents --apply: upgrade osh"`)
  - `pub fn notice(r: &SyncReport) -> Option<String>`: `None` for `Applied` with nothing skipped and `Nothing`; otherwise text beginning `runner: agent setup: ` (policy: lists `host (binary)` pairs, the `fixes` profile names, and ends `Attach a profile (K in osh's terminal app on this sandbox), then refresh with R.`; failed: step label and last tail lines; skipped: ids and reasons; no-sandbox: `no sandbox yet`)
  - `#[derive(Clone)] pub struct AgentSetup` with `pub fn new(program: PathBuf, limit: Duration) -> AgentSetup`, `pub async fn sync(&self, sandbox: &str) -> SyncReport` (runs `osh sync-agents --apply <sandbox> --agent claude-code` through `spawn_blocking`; holds a per-sandbox `tokio::sync::Mutex` for the whole run)
  - `OshConfig::default().agent_sync == true`, `agent_sync_secs == 1200`.

- [ ] **Step 1: Write failing tests**: `parse_report_applied`, `parse_report_policy_lists_missing_and_fixes`, `parse_report_failed_step_keeps_tail`, `old_osh_says_upgrade` (stdout empty, code 2, stderr `usage: osh sync-agents ...`), `missing_program_is_failed` (`program` = nonexistent path: `error` names it), `hang_is_killed_at_the_limit` (a script that sleeps, limit 1 s: `error` says timed out, process gone), `syncs_of_one_sandbox_serialise` (a script that appends `start`/`end` lines to a file with a short sleep between; two concurrent `sync("a")` give `start end start end`; `sync("a")` and `sync("b")` may interleave), `notice_is_none_when_all_applied`, `notice_policy_names_hosts_and_fix_profiles`, config test `osh_agent_sync_defaults`.
- [ ] **Step 2:** Run `cargo test agent_setup` and `cargo test osh_agent_sync_defaults`. Expected: FAIL, module not found.
- [ ] **Step 3:** Implement the types and functions above. Stdout is the report only; stderr is used for the usage check and `error` text (already capped by `run_limited`).
- [ ] **Step 4:** Run the same tests. Expected: PASS.
- [ ] **Step 5: Commit** `feat: agent setup runner and report`.

### Task 4: Hand `AgentSetup` to the runner

**Files:**
- Modify: `src/runner.rs`: `RunnerExtras` (line 1136) gets `pub agent_setup: Option<AgentSetup>`; `Inner` stores it
- Modify: `src/main.rs` (Runner construction near line 447): `agent_setup: cfg.osh.agent_sync.then(|| AgentSetup::new(cfg.osh.program.clone(), Duration::from_secs(cfg.osh.agent_sync_secs)))`
- Test: `src/runner.rs` tests (`RunnerExtras::default()` keeps `None`, so existing tests are unchanged)

**Interfaces:**
- Consumes: Task 3 `AgentSetup`.
- Produces: `RunnerExtras.agent_setup: Option<AgentSetup>`; one `Arc<AgentSetup>`-style clone is also given to `Projects` in Task 6 (it is `Clone`, locks shared through an inner `Arc`).

- [ ] **Step 1: Write failing test** `extras_default_has_no_agent_setup`: `RunnerExtras::default().agent_setup.is_none()`.
- [ ] **Step 2:** Run it. Expected: FAIL, field missing.
- [ ] **Step 3:** Add the field and the `main.rs` wiring; build one `AgentSetup` in `main.rs` and clone it for both the runner and (Task 6) `Projects`.
- [ ] **Step 4:** Run `cargo test`. Expected: PASS.
- [ ] **Step 5: Commit** `feat: runner holds the agent setup runner`.

### Task 5: Sync after a sandbox is created

**Files:**
- Modify: `src/runner.rs` around the create loop (~3151-3180): after `create_sandbox` returns `Ok(reply)` with `reply["action"] == "created"` and `agent_setup` is set, run `self.sync_agent_setup(&t.id, &sandbox)` before `run_from`
- Test: `src/runner.rs` tests with `FakeTransport` and a fake `osh` script (reuse the script helper from Task 3 tests)

**Interfaces:**
- Consumes: Task 3 `AgentSetup::sync`, `notice`; `Runner::comment(id, text)`; `OshClient::create_sandbox` reply.
- Produces: `async fn sync_agent_setup(&self, id: &str, sandbox: &str)` on `Runner<T>`: calls `sync`, comments `notice(..)` when `Some`, never returns an error, never changes the run's `End`. It runs while the per-sandbox apply lock `one` is still held (move the `drop(one)` after it) so a second ticket of the project waits for the finished setup instead of preparing against a half-synced sandbox; the status line shows `setting up Claude in <sandbox>` through `self.inner.status.set_pre_wait`.

- [ ] **Step 1: Write failing tests**:
  - `created_sandbox_is_synced_once`: transport replies `{"action":"created"}`; the fake osh script is called once with `sync-agents --apply <name> --agent claude-code`.
  - `unchanged_sandbox_is_not_synced`: reply `{"action":"unchanged"}`; script not called.
  - `policy_missing_comments_and_run_continues`: script prints a `policy` report (exit 3); the ticket has one history line starting `runner: agent setup: ` naming the missing host, and the run reaches its first step (not `Blocked`).
  - `sync_failure_does_not_block_the_ticket`: script exits 1 with a `failed` report; same assertions with the failed step label in the comment.
  - `no_agent_setup_means_no_call`: `RunnerExtras::default()`; no script call.
  - `second_ticket_waits_for_the_sync`: two tickets of one project admitted together; the second's `sandbox_apply` is sent only after the script finished (order recorded in the fake transport).
- [ ] **Step 2:** Run `cargo test created_sandbox_is_synced_once` etc. Expected: FAIL.
- [ ] **Step 3:** Implement. Only the `created` action triggers; any other reply shape (missing `action`) counts as `unchanged`.
- [ ] **Step 4:** Run `cargo test runner`. Expected: PASS, no existing runner test changes.
- [ ] **Step 5: Commit** `feat: sync the owner's Claude setup into a new sandbox`.

### Task 6: Refresh action on the server (HTTP and MCP)

**Files:**
- Modify: `src/projects.rs`: `Projects` gets `agent_setup: Option<AgentSetup>` (`Projects::with_agent_setup(self, AgentSetup) -> Projects`) and `refresh_agent_setup`
- Modify: `src/http.rs`: route `POST /api/projects/{name}/agent-setup` (next to `/projects/existing`, line 427) with handler `refresh_agent_setup`
- Modify: `src/mcp.rs`: tool `refresh_agent_setup`, tracked like `add_project` (line 684)
- Modify: `src/main.rs`: `Projects::new(...).with_agent_setup(setup.clone())` (line 447)
- Test: `src/projects.rs`, `src/http.rs`, `src/mcp.rs` tests

**Interfaces:**
- Consumes: Task 3 `AgentSetup`, `notice`; `runner::sandbox_name(context, project)`; osh's sandbox list through a `Fn() -> Vec<String>` the caller passes.
- Produces:
  - `pub struct SandboxSync { pub sandbox: String, pub context: String, pub message: String }` (serialisable; `message` is `notice(..)` or `"agent setup applied (<n> items)"`)
  - `impl Projects { pub async fn refresh_agent_setup(&self, project: &str, existing: &[String]) -> Result<Vec<SandboxSync>, ProjectError> }`: for each context in the config, computes `sandbox_name`; skips names not in `existing` (the osh list) and those contexts get no row; errors `ProjectError::Invalid("agent setup sync is turned off ([osh] agent_sync)")` when `agent_setup` is `None`, and `NotFound` for an unknown project.
  - HTTP reply `200` with `[{"sandbox","context","message"}]`; MCP tool `refresh_agent_setup { project: string }` with description `Re-run the owner's Claude setup sync (skills, plugins, CLAUDE.md, tmux/git config) into the project's existing sandboxes. Takes minutes. A missing network policy is reported, not changed.` The server gets `existing` from the same `OshClient::sandbox_names()` the runner uses (`Projects` gets an `Arc<dyn Fn>` or the handler passes the list; pick whichever keeps `Projects` non-generic).

- [ ] **Step 1: Write failing tests**: `refresh_runs_each_context_with_a_sandbox`, `refresh_skips_a_context_without_a_sandbox`, `refresh_when_sync_is_off_is_invalid`, `refresh_unknown_project_is_not_found`, `refresh_while_creating_waits` (reuses the per-sandbox lock, order checked with the Task 3 script), http `post_agent_setup_returns_rows`, mcp `refresh_agent_setup_tool_is_listed_and_calls_projects`.
- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Implement. The HTTP handler and the MCP tool call the same `Projects` method; no extra state.
- [ ] **Step 4:** Run `cargo test`. Expected: PASS.
- [ ] **Step 5: Commit** `feat: refresh agent setup through the server`.

### Task 7: `R` key in the terminal app

**Files:**
- Modify: `src/tui/input.rs`: `Action::RefreshAgents` (enum at line 31), key `'R' => RefreshAgents` in the `match c` (line 187; `R` is unbound: used letters are j k h l J K n i c N H L F e q u t z S M Q G), a `KEYS` row `("R", "refresh the Claude setup (skills, plugins, CLAUDE.md) in the project's sandboxes")`
- Modify: `src/tui/client.rs`: `pub async fn refresh_agent_setup(&self, project: &str) -> Result<Vec<Value>, ApiErr>` (next to `create_project`, line 479)
- Modify: `src/tui/actions.rs`: trait method (like `create_project`, line 49) and `Action::RefreshAgents` arm (near `Action::Queue`, line 618)
- Test: `src/tui/input/tests.rs`, `src/tui/actions/tests.rs`

**Interfaces:**
- Consumes: Task 6 HTTP route.
- Produces: `Action::RefreshAgents`. Behaviour: uses the selected ticket's project, else the current project (`J`/`K`); no project: flash `no project selected`; on start flash `Refreshing the Claude setup in <project>'s sandboxes...`; when the call returns, flash the first row's `message` (or `<n> sandboxes refreshed`) and, if any row's message starts `runner: agent setup:`, also add it as a comment on the selected ticket when one is selected. The call runs off the UI loop like the other server actions so the board stays usable during the minutes it takes.

- [ ] **Step 1: Write failing tests**: input `r_capital_is_refresh_agents` (`R` maps to `Action::RefreshAgents`, lowercase `r` still maps to nothing), the existing keys-overlay test (input/tests.rs:161) still passes with the new row, actions `refresh_without_a_project_flashes`, `refresh_calls_the_server_with_the_project` (fake `Api` records the project name), `refresh_failure_is_flashed_not_fatal`.
- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Implement as described.
- [ ] **Step 4:** Run `cargo test tui`. Expected: PASS.
- [ ] **Step 5: Commit** `feat: R refreshes the agent setup`.

### Task 8: End to end on a real sandbox

No new code unless a bug shows. Needs Task 2's `osh` on `PATH` and a throwaway project.

- [ ] **Step 1:** Build and install osh from the `agent-setup-sync` branch; confirm `osh sync-agents --apply` prints usage-free JSON for a nonexistent name with `"status":"no-sandbox"` and exit 4.
- [ ] **Step 2:** Start a millhouse server on a scratch home with `[osh] agent_sync = true`. Queue a ticket for a throwaway project whose sandbox does not exist. Expect either the sandbox with skills and plugins installed (check `ls ~/.claude/skills` and `claude plugin list` inside through osh's `sandbox_exec`) and no comment, or, if the policy lacks hosts, a `runner: agent setup: ` comment naming them and a run that still started.
- [ ] **Step 3:** Press `R` twice in the terminal app; both report success and the sandbox is unchanged the second time (same `ls` output).
- [ ] **Step 4:** Set `agent_sync = false`, create another sandbox: no sync call, `R` flashes the "turned off" text.
- [ ] **Step 5:** Delete the throwaway sandboxes, and list what is still running (`ps -axo pid,etime,command | grep -E 'sleep|until |while |tail -f|watch ' | grep -v grep`, `jobs`); kill and report anything left.

## Self-Review

- Spec coverage (9b): reuse osh sync, no file copying in millhouse (Tasks 1-2, 3); default items for `claude-code` on creation (Task 5); no automatic updates and a refresh action as terminal key plus MCP tool (Tasks 6-7); never-overwrite list unchanged and per-session hooks untouched (Global Constraints, no task writes into the sandbox); builder check "does osh have a non-interactive apply": it does not, added in Tasks 1-2; policy check and generation (`--preflight`, `--gen-profile`) reused by `sync_apply`, generation left to the owner.
- Type consistency: `SyncApply`/`ApplyStatus` JSON keys in Task 2 match `SyncReport` parsing in Task 3; `AgentSetup::sync` used by Tasks 5 and 6; `Action::RefreshAgents` and `refresh_agent_setup` named the same in Tasks 6-7.
- Proportion: the plan is signatures, JSON keys and test names; bodies are left to the implementer.

## Decisions for the owner

1. When the policy lacks what the installs need, millhouse only reports it (ticket comment, then `K` in osh's terminal app and `R`). Alternative: let `--apply` also attach osh's anonymous profiles from `fixes` itself; rejected here because the network policy is the owner's gate.
2. The sync is on by default (`[osh] agent_sync = true`) and adds minutes to the first ticket of a new sandbox; set it to `false` to run it only through `R`.
3. The CLI uses osh's default gateway, as the osh MCP server does; a server that uses a non-default gateway would need a `--gateway` setting passed through (not in this plan).
