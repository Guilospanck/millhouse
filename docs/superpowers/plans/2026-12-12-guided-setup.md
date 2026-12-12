# Guided First-Run Setup Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `millhouse` (and `millhouse setup` in a terminal) walks a new user through the five required steps and one optional step in a terminal-app screen (variant A), records each result, and then opens the board; every command that acts on millhouse first runs a fast "is setup done" check.

**Architecture:** A state file (`src/setup_state.rs`) records each step's result and backs the quick check that `main.rs` runs before gated commands. The step logic (`src/setup/guided.rs`) reuses today's checks in `src/setup.rs` one step at a time, behind fakeable traits. The screen is a new TUI mode (`src/tui/setup/`): a key-driven model, a view drawn to match the mockup copy exactly, and a run loop that does each step on a worker thread and runs `osh setup` in a local pseudo-terminal pane (`src/tui/pane/local.rs`) drawn by the same vt renderer as agent sessions.

**Tech Stack:** Rust 2024, tokio, ratatui 0.30, crossterm 0.29, portable-pty 0.9, vt100 + tui-term, serde/serde_json, time, clap.

**Spec:** `docs/superpowers/specs/2026-12-12-guided-setup-design.md` (its "Decisions after the builder check" are binding). Screen copy: `tests/fixtures/setup-screens.txt` (variant A, six screens, 120x34 each, taken from the mockup page).

## Global Constraints

- Work on `main`; no branches, no worktrees. One commit per task. Never push. Never use `--no-verify` or any flag that skips a hook.
- Run only the targeted tests named in each task; `just check` runs once, in the last task.
- Wrap every `cargo` and `just` run in `gtimeout -k 5 <secs>`: 600 for a test run, 1200 for `just check`. Any test that waits on a process or a channel has its own `tokio::time::timeout` (10 s at most).
- Never touch the owner's running server on 127.0.0.1:7878, `~/.config/millhouse` or the owner's osh setup. Every test and every manual run of the built binary uses a temp `MILLHOUSE_HOME`, a config with a free port (never 7878), and fake `osh`/`claude` programs (shell scripts in a temp dir, or `FakeShell`). The only real-osh command allowed is `osh --version`.
- Secrets (the Claude token, the osh bearer token, the board token): never on a command line, never written to millhouse's files or logs (the state file included), never drawn on screen, never in `Debug` output. osh's stderr after a credential call is passed through `crate::github_token::redact(msg, token)` before it is kept. (The board token already lives in `<home>/token`; `millhouse web --print` prints it only because the user asked.)
- "Interactive" means stdin and stdout are both terminals. A command run without one never opens a screen and never waits for input.
- Commit message trailer, after a blank line:
  ```
  Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
  Claude-Session: https://claude.ai/code/session_016Q2u3pepjqecm9o4Tjrp9k
  ```
- Screen copy, glyphs and keys are exactly those of `tests/fixtures/setup-screens.txt`. Colours come from `src/tui/theme.rs` only (no new colours): `✓` and filled bar cells `DONE`, `◉` `NEEDS_YOU`, `✕` `FAILED`, spinner `WORKING`, `·` `–` `░` labels and hint words `FAINT`, keys and titles `bold(BRIGHT)`, body text `BRIGHT`, commands in body text `CODE`, the selected row `SELECTION` background with a bold bright `> `, the setup list frame `FRAME`, the step part frame `FRAME_FOCUS`.
- Step names (also the state file keys): `osh sandboxes` (`osh_sandboxes`), `osh MCP server` (`osh_mcp`), `attachments folder` (`attachments`), `Claude for agents` (`claude_agents`), `millhouse server` (`millhouse_server`), `connect your Claude` (`connect_claude`, optional).
- State file: `<home>/setup-state.json`, mode 0600, written via temp file and rename.
- Stop every background shell you start before you report. Record progress in the ledger `docs/superpowers/plans/2026-12-12-guided-setup-ledger.md` (one line per task: status, commit, test counts) and commit it with the task.

## Review Focus

1. An existing install upgraded to this version has no `setup-state.json`: every gated command would say setup is not finished. `millhouse setup --yes` (what `just restart-server` runs) and the guided setup must record what passes, and `serve` records `millhouse_server`, so the owner's usual flow keeps working after one setup run. Tests: Task 2 `record_checks_maps_todays_checks_to_steps`, Task 8 `an_old_home_passes_the_check_after_plain_setup`.
2. `osh mcp token` prints the osh bearer token on stdout. The "what setup ran" lines (kept in the state file and drawn on the failed screen) must never hold command output except the first line of `osh mcp status` and `osh doctor`. Test: Task 3 `ran_keeps_output_only_of_status_and_doctor`.
3. A pasted Claude token must not reach the state file, the "ran" lines, an error text (osh may echo it on stderr) or any `Debug` print. Tests: Task 3 `provider_add_sends_the_token_on_stdin_only`, `provider_add_error_is_redacted`; Task 5 `store_token_effect_debug_shows_no_token`.
4. The terminal is resized, or is very small, while `osh setup` runs in the pane: the pseudo-terminal gets the new size, and below 40x10 the screen shows one line asking for a larger window instead of panicking. Tests: Task 4 `resize_reaches_the_child`, Task 6 `a_tiny_terminal_shows_one_line`.
5. Quitting while `osh setup` runs in the pane (`q`, `ctrl-c`, SIGTERM): the child is killed and the terminal restored; `q` asks once more first. Tests: Task 4 `dropping_the_input_kills_the_child`, Task 5 `q_while_the_pane_runs_asks_again`, Task 7 `quit_with_the_pane_running_kills_it`.

---

### Task 1: Verify how `osh mcp provider add` reads the credential (model: sonnet)

Decision 2's spike. Do not run any osh command except `osh --version`; do not create an osh home.

**Files:**
- Create: `docs/superpowers/plans/2026-12-12-guided-setup-ledger.md`

**Interfaces:**
- Produces: the ledger line `SPIKE=stdin` or `SPIKE=prompt`. Tasks 3, 5, 6 and 7 read it and build the matching branch.

- [ ] **Step 1: Find the source of the installed osh.** `osh --version` (wrap in `gtimeout -k 5 20`) must match the tag checked out in `~/repos/MyRepositories/oh-my-openshell` (`git -C ... describe --tags`). When the planner looked: `osh 0.8.0` and tag `v0.8.0`.
- [ ] **Step 2: Read the code.** `tui/src/mcpcmd.rs`: `provider_add_cmd` (around line 558) asks `osh_core::ops::provider_keys` for the keys (`providers/claude-code.yaml` has one: `CLAUDE_CODE_OAUTH_TOKEN`) and reads each with `read_hidden`, which (around line 460) does `stdin().read_line` when stdin is not a terminal, then trims it and refuses an empty value (exit 2). `provider_keys` refuses with exit 1 and `provider claude-code already exists: ...` when the provider is there. The planner read this as: piped stdin works, one line, no prompt is printed.
- [ ] **Step 3: Confirm the binary has the same strings.** `strings "$(readlink -f "$(which osh)")" | grep -c "input is hidden"` is at least 1 and `grep "the credential is asked for, never an argument"` matches.
- [ ] **Step 4: Record the result** in the ledger: `SPIKE=stdin` (expected) with the file and line numbers read, or `SPIKE=prompt` with the reason. With `SPIKE=prompt`, the Task 3/5/6/7 notes marked "Spike prompt" replace the token box.
- [ ] **Step 5: Commit** the ledger: `docs: guided setup spike, osh provider add reads stdin`.

---

### Task 2: Setup state file and the quick check (model: sonnet)

**Files:**
- Create: `src/setup_state.rs` (tests in its `mod tests`)
- Modify: `src/lib.rs` (`pub mod setup_state;`)
- Modify: `src/setup.rs` (make `write_secret_file`, `token_file_good` and `resolve_program` `pub(crate)`)

**Interfaces:**
- Consumes: `crate::setup::{Check, CheckState, render}`; `crate::config::{Config, OSH_TOKEN_FILE}`.
- Produces (all `pub` in `src/setup_state.rs`):
  - `const SETUP_STATE_FILE: &str = "setup-state.json"`
  - `#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)] #[serde(rename_all = "snake_case")] enum StepId { OshSandboxes, OshMcp, Attachments, ClaudeAgents, MillhouseServer, ConnectClaude }` with `const REQUIRED: [StepId; 5]`, `const ALL: [StepId; 6]`, `fn name(self) -> &'static str` (the Global Constraints names), `fn required(self) -> bool`, `fn number(self) -> Option<usize>` (1 to 5 for required).
  - `#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)] struct Ran { pub cmd: String, pub note: String }`
  - `#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)] #[serde(tag = "result", rename_all = "snake_case")] enum StepResult { Passed { at }, Failed { at, error: String, #[serde(default)] ran: Vec<Ran> }, Skipped { at } }`, every `at: OffsetDateTime` with `#[serde(with = "time::serde::rfc3339")]`.
  - `#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)] struct SetupState { #[serde(default)] pub steps: BTreeMap<StepId, StepResult> }` with `fn load(home: &Path) -> SetupState` (missing, unreadable or unparsable file: empty state), `fn save(&self, home: &Path) -> io::Result<()>`, `fn passed(&self, s: StepId) -> bool`.
  - `fn record(home: &Path, step: StepId, result: Option<StepResult>) -> io::Result<()>` — load, set (or remove on `None`), save.
  - `#[derive(Debug, Clone, Copy, PartialEq, Eq)] enum Need { BeforeServer, All }` (`BeforeServer`: steps 1 to 4).
  - `#[derive(Debug, Clone, PartialEq, Eq)] struct Missing { pub step: StepId, pub why: String }`
  - `fn quick_check(home: &Path, need: Need, path: Option<&OsStr>) -> Option<Missing>`
  - `fn not_finished_text(m: &Missing) -> String` and `fn finish_question(m: &Missing) -> String`
  - `fn record_checks(home: &Path, checks: &[Check], now: OffsetDateTime) -> io::Result<()>`

- [ ] **Step 1: Write the failing tests** (temp homes only):

```rust
#[test] fn state_round_trips_and_is_0600()            // save then load equals; mode & 0o777 == 0o600
#[test] fn a_corrupt_state_file_reads_as_empty()      // "not json" -> SetupState::default()
#[test] fn record_none_removes_the_step()
#[test] fn quick_check_needs_osh_on_the_path() {
    // all five passed in the state, good osh-token, PATH without osh
    assert_eq!(quick_check(h, Need::All, Some(empty_path)),
        Some(Missing { step: StepId::OshSandboxes, why: "osh is not installed".into() }));
}
#[test] fn quick_check_names_the_first_step_not_passed()   // 1,2 passed -> Attachments, why "not done yet"
#[test] fn quick_check_says_what_failed_last_time()        // Failed{error:"a\nb"} -> why "failed last time: a"
#[test] fn quick_check_before_server_ignores_step_five()   // 1-4 passed: BeforeServer None, All Some(MillhouseServer)
#[test] fn quick_check_wants_a_good_osh_token()            // 1-5 passed, osh-token mode 0644 -> OshMcp, "osh-token is missing or not mode 600"
#[test] fn quick_check_runs_no_program()                   // osh on PATH is a script that touches a marker file: marker absent after the check
#[test] fn texts_are_exact() {
    let m = Missing { step: StepId::OshMcp, why: "not done yet".into() };
    assert_eq!(not_finished_text(&m), "setup isn't finished: osh MCP server (not done yet)\nrun: millhouse setup (in a terminal)");
    assert_eq!(finish_question(&m), "Setup isn't finished: osh MCP server. Finish it now? [Y/n] ");
}
#[test] fn record_checks_maps_todays_checks_to_steps() {
    // osh_setup ok, osh_server fixed, osh_token ok, repo_secret you, provider you, image ok, shares fixed
    // -> OshSandboxes, OshMcp, Attachments Passed; ClaudeAgents Failed with error "provider: you: <fix>";
    //    MillhouseServer and ConnectClaude untouched; repo_secret and image never affect a step
}
#[test] fn record_checks_leaves_steps_it_did_not_reach()   // only osh_setup failed -> OshSandboxes Failed, a Passed OshMcp entry stays
```

- [ ] **Step 2: Run them and see them fail:** `gtimeout -k 5 600 cargo test --lib setup_state` — FAIL, module missing.
- [ ] **Step 3: Implement.** `quick_check` reads `config.toml` with `Config::load` when it exists (an unreadable config: use the defaults and let the command report its own config error), resolves `cfg.osh.program` with `resolve_program(program, path)`, then walks `REQUIRED` (only the first four for `BeforeServer`), and after `OshMcp` passed checks `token_file_good(home.join(&cfg.osh.token_file))`. It runs no program and reads nothing else. `record_checks` groups checks by step: `osh_setup` -> 1; `osh_server`, `osh_server_age` (optional), `osh_token` -> 2; `shares` -> 3; `provider` -> 4. A step with none of its checks present is left alone; any present check not `Ok`/`Fixed` records `Failed` with that check's `render` line (trimmed) as the error; all present and none missing records `Passed`.
- [ ] **Step 4: Run them and see them pass:** same command — PASS.
- [ ] **Step 5: Commit** `feat(setup): setup state file and the quick check`.

---

### Task 3: The guided steps, one at a time (model: opus)

The step logic behind the screen. No drawing, no terminal.

**Files:**
- Create: `src/setup/guided.rs` (declared `pub mod guided;` at the top of `src/setup.rs`, so it can call the private checks) with tests in `src/setup/guided/tests.rs`

**Interfaces:**
- Consumes: from `src/setup.rs` (as `super::`): `Shell`, `RealShell`, `FakeShell`, `Output`, `OptionsSource`, `RealOptions`, `FakeOptions`, `ServerProbe`, `RealProbe`, `FakeProbe`, `SetupOpts`, `Check`, `CheckState`, `osh_doctor`, `check_server`, `check_server_age`, `check_token`, `check_shares`, `missing_providers`, `provider_fix`, `image_problems`, `could_not_run_osh`, `token_file_good`, `resolve_program`, `INSTALL_OSH`. From Task 2: `StepId`, `Ran`. `crate::exec::{run_limited, run_limited_stdin}`, `crate::mcp_admin::{detach, Detached, claude_state, add}`, `crate::config::server_running`, `crate::github_token::redact`.
- Produces (all `pub`):
  - `trait ProviderAdd: Send + Sync { fn add(&self, name: &str, credential: &str) -> Result<(), String>; }` and `struct OshProviderAdd { pub program: String, pub limit: Duration }` (limit 60 s): `run_limited_stdin(program, ["mcp","provider","add",name], credential bytes, limit)`; exit 0 is `Ok`; otherwise `Err("osh mcp provider add exited with <c>: <last stderr line>")` with the line passed through `redact(line, credential)`; a timeout says `did not finish in 60 s`.
  - `trait ServerStart: Send + Sync { fn running(&self, home: &Path) -> bool; fn start(&self, home: &Path) -> Result<(), String>; }` and `struct RealServer` (`server_running`; `detach(home, None, 10 s)`: `Started`/`AlreadyRunning` is `Ok`, `Failed(r)` is `Err(r)`).
  - `trait ClaudeLink: Send + Sync { fn registered(&self, home: &Path) -> Result<bool, String>; fn add(&self, home: &Path) -> Result<String, String>; }` and `struct RealClaude { pub program: String }` (`registered`: `run_limited(program, ["mcp","get","millhouse"], 8 s)` then `claude_state(&out, &format!("http://127.0.0.1:{port}/mcp"))`, true when `registered && points_here`; `add`: `mcp_admin::add(home, program)`).
  - `struct GuidedEnv<O> { pub cfg: Config, pub home: PathBuf, pub shell: Box<dyn Shell + Send + Sync>, pub probe: Arc<dyn ServerProbe + Send + Sync>, pub options: O, pub provider: Box<dyn ProviderAdd>, pub server: Box<dyn ServerStart>, pub claude: Box<dyn ClaudeLink> }` and `impl GuidedEnv<RealOptions> { pub fn real(home: &Path, tickets_dir: Option<PathBuf>) -> io::Result<Self> }` (`Config::load_or_init`, as today's `setup`).
  - `#[derive(Debug, Clone, PartialEq)] enum NeedsYou { InstallOsh, RunOshSetup { missing: String }, ClaudeToken, OtherProviders { fix: String }, NotConnected { why: Option<String> } }` (Spike prompt: `ClaudeToken` becomes `ProviderPrompt`).
  - `#[derive(Debug, Clone, PartialEq)] enum Outcome { Passed { note: Option<String> }, NeedsYou(NeedsYou), Failed(String) }`
  - `#[derive(Debug, Clone, PartialEq)] struct Report { pub outcome: Outcome, pub ran: Vec<Ran> }`
  - `async fn verify<O: OptionsSource>(env: &GuidedEnv<O>, step: StepId) -> Report` — checks only, changes nothing.
  - `async fn act<O: OptionsSource>(env: &GuidedEnv<O>, step: StepId) -> Report` — does the step's work.
  - `async fn store_claude_token<O: OptionsSource>(env: &GuidedEnv<O>, token: &str) -> Report`
  - `const CLAUDE_TOKEN_PREFIX: &str = "sk-ant-oat01-";`

What each step does (consent is the user's `enter` on the step, so checks run with `SetupOpts { yes: true, interactive: false, confirm: Box::new(|_| true), probe: <wrapper around env.probe> }`):

| step | `verify` | `act` |
|---|---|---|
| osh sandboxes | osh program not found -> `NeedsYou(InstallOsh)`; `osh_doctor` `None` -> `Passed`; `Some(m)` -> `NeedsYou(RunOshSetup{m})` | same as `verify` (the screen runs `osh setup` in the pane) |
| osh MCP server | `osh mcp status` on and `token_file_good` -> `Passed`; otherwise "not yet" (rule below) | `check_server`; when it was `Ok`, `check_server_age`; then `check_token`. First `Failed` or `NeedsYou` check -> `Failed(<its why or fix>)`; all fine -> `Passed` |
| attachments folder | `osh config get mcp.allow_share` prints `true` and `osh config get mcp.share_roots` holds the shares folder -> `Passed` | `check_shares` |
| Claude for agents | `options.sandbox_options()`; `missing_providers`: nothing missing -> `Passed{note}`; `claude-code` in need -> `NeedsYou(ClaudeToken)`; else `NeedsYou(OtherProviders{provider_fix})`. The note comes from `image_problems`: unbuilt tags -> `"<tags> not built yet: osh builds it on the first run"`; never a failure (decision 3) | same as `verify` |
| millhouse server | `server.running` -> `Passed` | `server.start`, then `Passed` or `Failed(reason)` |
| connect your Claude | `claude.registered`: `Ok(true)` -> `Passed`; `Ok(false)` -> `NeedsYou(NotConnected{None})`; `Err(e)` -> `NeedsYou(NotConnected{Some(e)})` | `claude.add`: `Ok` -> `Passed`, `Err(e)` -> `Failed(e)` |

Rule for a `verify` that finds a step not done and has no `NeedsYou` for it (steps 2, 3, 5): it returns `Outcome::Failed(String::new())`; the model reads an empty error from `verify` as "not yet". `store_claude_token` calls `provider.add("claude-code", token)`, keeps `Ran { cmd: "osh mcp provider add claude-code", note: "token sent on stdin" }` (or the redacted error), then returns `verify(ClaudeAgents)`'s outcome; an add error whose text holds `already exists` is not a failure (the re-verify decides).

Every osh call goes through a recording wrapper `struct Recorder<'a> { inner: &'a dyn Shell, ran: RefCell<Vec<Ran>> }` (implements `Shell`): `cmd` is `osh <args joined>`; `note` is the first non-empty stdout line (cut to 80 chars) only when the args are `mcp status` or `doctor`; otherwise empty on exit 0 and `exit <c>` on another code; a spawn error notes `could not run`.

- [ ] **Step 1: Write the failing tests** (`FakeShell`, `FakeOptions`, `FakeProbe`, and small fakes of the three traits that record calls):

```rust
#[tokio::test] async fn missing_osh_needs_install()                 // cfg.osh.program = tmp/"nope" -> NeedsYou(InstallOsh), no shell call
#[tokio::test] async fn doctor_missing_asks_for_osh_setup()         // doctor exit 1 "MISSING  openshell ..." -> RunOshSetup{missing:"MISSING  openshell  (osh setup installs it)"}
#[tokio::test] async fn osh_mcp_act_starts_and_saves_the_token()    // status off, then on; token "s3cr3t" -> Passed; osh-token holds it, mode 0600
#[tokio::test] async fn osh_mcp_still_off_fails_with_todays_text() {
    // status off twice -> Failed("osh's MCP server is still off after `osh mcp start`")
    // ran == [("osh mcp status","MCP server: off"), ("osh mcp start --yes",""), ("osh mcp status","MCP server: off")]
}
#[tokio::test] async fn ran_keeps_output_only_of_status_and_doctor() // act(OshMcp) with token "s3cr3t-osh": no Ran.note contains it; ("osh mcp token","") present
#[tokio::test] async fn verify_changes_nothing()                    // verify of every step: no call with "start", "set", "stop"; no file written in home
#[tokio::test] async fn claude_agents_without_the_provider_wants_the_token()
#[tokio::test] async fn an_unbuilt_image_is_a_note_not_a_failure()  // Passed{note:Some("claude-code:latest not built yet: osh builds it on the first run")}
#[tokio::test] async fn provider_already_there_passes_on_reverify() // add -> Err("... provider claude-code already exists ..."), options then list it -> Passed
#[tokio::test] async fn server_step_starts_then_passes()            // FakeServer running false, start Ok -> Passed
#[tokio::test] async fn connect_claude_reports_not_registered()
#[test] fn provider_add_sends_the_token_on_stdin_only() {
    // fake osh script: echo "$@" > argv; cat > stdin
    // OshProviderAdd.add("claude-code", "sk-ant-oat01-test") -> Ok; argv == "mcp provider add claude-code"; stdin == "sk-ant-oat01-test"
}
#[test] fn provider_add_error_is_redacted()        // script echoes "bad sk-ant-oat01-test" to stderr, exit 1 -> Err text lacks the token
#[test] fn provider_add_has_a_hard_limit()         // script `exec sleep 30`, limit 500 ms -> Err contains "did not finish", elapsed < 5 s
```

- [ ] **Step 2: Run them and see them fail:** `gtimeout -k 5 600 cargo test --lib setup::guided` — FAIL.
- [ ] **Step 3: Implement** the interfaces above. Spike prompt: `ProviderAdd` and `store_claude_token` are not built; `verify(ClaudeAgents)` returns `NeedsYou(ProviderPrompt)` and the pane (Task 7) runs `osh mcp provider add claude-code`.
- [ ] **Step 4: Run them and see them pass:** same command — PASS. Also `gtimeout -k 5 600 cargo test --lib setup::tests` still passes.
- [ ] **Step 5: Commit** `feat(setup): the guided steps, one at a time`.

---

### Task 4: A local pane source in a pseudo-terminal (model: sonnet)

Decision 1: run a program in a pty and feed the same `Pane` (vt100 parser) the session pane uses.

**Files:**
- Create: `src/tui/pane/local.rs` (declared `pub mod local;` in `src/tui/pane.rs`), tests in its `mod tests`

**Interfaces:**
- Consumes: `super::{Frame, PaneEv, clamp_size}`; `portable_pty::{native_pty_system, CommandBuilder, PtySize}` as in `src/terminal.rs::Terminals::spawn`.
- Produces: `pub fn spawn_local(program: &Path, args: &[&str], size: (u16, u16), conn: u64, tx: mpsc::Sender<(u64, PaneEv)>) -> io::Result<mpsc::Sender<Frame>>` — sends `(conn, Connected)` first, then `(conn, Output(bytes))` per read, and `(conn, Exit(code))` when the child ends. `Frame::Bytes` is written to the pty, `Frame::Resize(c, r)` resizes it (clamped), `Frame::Focus` is ignored. Dropping the returned sender kills the child. `TERM=xterm-256color`. Must be called inside a tokio runtime.

- [ ] **Step 1: Write the failing tests** (each wrapped in `tokio::time::timeout(10 s)`):

```rust
#[tokio::test] async fn output_and_exit_code_arrive()         // /bin/sh -c 'printf hi; exit 3' -> Connected, Output containing "hi", Exit(Some(3))
#[tokio::test] async fn typed_bytes_reach_the_child()         // sh -c 'read x; echo got:$x' + Frame::Bytes(b"yo\r") -> output contains "got:yo"
#[tokio::test] async fn resize_reaches_the_child()            // sh -c 'read x; stty size' after Resize(100, 30) -> output contains "30 100"
#[tokio::test] async fn dropping_the_input_kills_the_child()  // sh -c 'sleep 30'; drop sender -> Exit arrives within 5 s
#[test] fn a_missing_program_is_an_error()
```

- [ ] **Step 2: Run them and see them fail:** `gtimeout -k 5 600 cargo test --lib tui::pane::local` — FAIL.
- [ ] **Step 3: Implement `spawn_local`**: a reader thread with `blocking_send`, a waiter thread for the exit code, and a tokio task that owns the writer, the master and the killer and serves the frame channel; when the channel closes it kills the child.
- [ ] **Step 4: Run them and see them pass:** same command — PASS.
- [ ] **Step 5: Commit** `feat(tui): local pane source in a pseudo-terminal`.

---

### Task 5: The guided setup model and its keys (model: sonnet)

**Files:**
- Create: `src/tui/setup/mod.rs` (`pub mod model; pub mod view; pub mod run;`), `src/tui/setup/model.rs`, tests in `src/tui/setup/model/tests.rs`
- Modify: `src/tui/mod.rs` (`pub mod setup;`)

**Interfaces:**
- Consumes: Task 2 `StepId`, `StepResult`, `SetupState`, `Ran`; Task 3 `NeedsYou`, `Outcome`, `Report`, `CLAUDE_TOKEN_PREFIX`; `crate::tui::pane::{Pane, PaneEv, PaneState, keys::{encode_key, encode_paste}}`; `crate::tui::token_box::{Masked, Secret}`; `crate::tui::forms::FormOut`.
- Produces (all `pub` in `model.rs`):
  - `#[derive(Debug, Clone, Copy, PartialEq, Eq)] enum Row { Welcome, Step(StepId), Done }`
  - `#[derive(Debug, Clone, PartialEq)] enum StepView { NotYet, Running, NeedsYou(NeedsYou), Passed { note: Option<String> }, Failed { error: String, at: OffsetDateTime, ran: Vec<Ran>, earlier: bool }, Skipped }` (`earlier`: read from the state file at start, so the screen says "failed last time")
  - `#[derive(Debug, Clone, Copy, PartialEq, Eq)] enum Then { OpenBoard, Continue }` (the done screen's `enter` word: `open the board` / `continue`)
  - `#[derive(Debug, Clone, Copy, PartialEq, Eq)] enum Job { Verify, Act, Store, AfterPane }`
  - `#[derive(Debug)] enum Effect { Run(StepId, Job), StoreToken(Secret), RunPane(StepId), Record(StepId, Option<StepResult>), Finish, Quit }`
  - `struct Guided { pub views: BTreeMap<StepId, StepView>, pub shown: Row, pub current: Row, pub pane: Option<Pane>, pub pane_running: bool, pub in_pane: bool, pub token: Masked, pub token_focus: bool, pub token_warned: bool, pub flash: Option<String>, pub help: bool, pub quit_armed: bool, pub then: Then, pub port: u16, pub tz: UtcOffset, pub tick: usize }`
  - `impl Guided { fn new(state: &SetupState, start: Option<StepId>, then: Then, port: u16) -> (Guided, Vec<Effect>); fn key(&mut self, k: KeyEvent) -> Vec<Effect>; fn paste(&mut self, text: &str) -> Vec<Effect>; fn report(&mut self, step: StepId, job: Job, r: Report, now: OffsetDateTime) -> Vec<Effect>; fn pane_event(&mut self, conn: u64, ev: PaneEv) -> Vec<Effect>; fn required_done(&self) -> usize; fn hint(&self) -> (Vec<String>, Vec<(&'static str, &'static str)>) }` — `hint` gives the bottom line's left words and its key pairs.

Behaviour:
- `new`: a `Passed` entry starts as `Passed` and gets `Run(step, Verify)`; `Failed` starts as `Failed{earlier: true}`; `Skipped` as `Skipped`; others `NotYet`. `current` is `start`, else the first required step not passed, else `connect your Claude` when neither passed nor skipped, else `Done`; with an empty state it is `Welcome`. `shown = current`.
- `report`: `Verify` that is not `Passed` turns the step `NotYet` and gives `Record(step, None)` (an empty-error `Failed` from `verify` means "not yet"; a `NeedsYou` keeps that view); when that step comes before `current`, `current` and `shown` move to it. `Act`/`Store`/`AfterPane` `Passed` give `Record(Passed)` and advance (`current` and `shown` to the next step as in `new`). `NeedsYou(RunOshSetup)` from `Act` gives `RunPane(OshSandboxes)` at once (the user already pressed `enter`); from `AfterPane` it shows the view. `NeedsYou(ClaudeToken)` sets `token_focus`. `Failed(e)` (non-empty) shows `Failed{earlier: false}` and gives `Record(Failed{at: now, error, ran})`.
- `pane_event`: events of another `conn` are ignored; `Exit` sets `pane_running = false`, `in_pane = false` and gives `Run(OshSandboxes, AfterPane)`.
- Keys outside the pane and the token field: `j`/`down` and `k`/`up` move `shown` over the six steps (look only); `enter` on `shown != current` sets `shown = current`; `enter` on `Welcome` sets `current` to the first step; on `NotYet` and on `NeedsYou` other than the two below gives `Run(step, Act)`; on `NeedsYou(RunOshSetup)` gives `RunPane` (or, with `pane_running`, sets `in_pane`); on `NeedsYou(ClaudeToken)` sets `token_focus`; on `Done` gives `Finish`. `r` on `Failed` or `NeedsYou` gives `Run(step, Act)`. `s` on `connect your Claude` (not passed) gives `Record(Skipped)` and moves to `Done`; `s` elsewhere does nothing. `esc` sets `shown = current`. `q`: with `pane_running` and not `quit_armed`, sets `quit_armed` and the flash `osh setup is still running: q again stops it and quits`; otherwise `Quit`. `ctrl-c` is `Quit`. `?` toggles `help`; any key closes it. While the current step is `Running`, `enter`, `r` and `s` do nothing.
- In the pane (`in_pane`): `ctrl-]` (as `src/tui/input.rs::key_action` reads it: `]` or `5` with control, or `\u{1d}`) sets `in_pane = false`; every other key goes through `encode_key(&k, pane.modes())` to `pane.send_typed(bytes, true)`; a paste through `encode_paste`.
- In the token field (`token_focus`): keys go to `Masked::key`. `Submit` with an empty field flashes `paste the token first`; a token not starting with `CLAUDE_TOKEN_PREFIX` the first time flashes `this does not start with sk-ant-oat01-: enter again to store it anyway` and sets `token_warned`; otherwise the view becomes `Running` and `StoreToken(self.token.take())` is given. `Cancel` clears `token_focus`. A paste goes to `Masked::paste`; `take_refused` flashes `that paste is too long for a token`. `q` does nothing here.
- Spike prompt: no token field; `enter` on `NeedsYou(ProviderPrompt)` gives `RunPane(ClaudeAgents)` and its `Exit` gives `Run(ClaudeAgents, AfterPane)`.

- [ ] **Step 1: Write the failing tests:**

```rust
#[test] fn a_fresh_state_starts_on_welcome_and_enter_goes_to_step_one()
#[test] fn passed_steps_are_reverified_on_start()        // state 1,2 passed -> effects [Run(OshSandboxes,Verify), Run(OshMcp,Verify)], current Step(Attachments)
#[test] fn a_step_that_no_longer_holds_goes_back_to_not_yet() // report Verify Failed("") for OshMcp -> NotYet, Record(OshMcp,None), current Step(OshMcp)
#[test] fn a_failure_last_time_starts_there_and_r_tries_again() // Failed{earlier:true}; 'r' -> [Run(OshMcp,Act)]
#[test] fn act_wanting_osh_setup_starts_the_pane()       // report Act NeedsYou(RunOshSetup) -> [RunPane(OshSandboxes)]
#[test] fn pane_exit_rechecks_with_doctor()              // pane_event(conn, Exit(Some(0))) -> [Run(OshSandboxes, AfterPane)]; other conn ignored
#[test] fn ctrl_bracket_leaves_the_pane_and_other_keys_go_in()
#[test] fn q_while_the_pane_runs_asks_again()            // first q: [] + flash; second q: [Quit]
#[test] fn the_token_field_takes_only_a_paste()          // 'a' key -> token.len()==0; paste 24 chars -> 24
#[test] fn an_odd_token_is_warned_once_then_stored()
#[test] fn store_token_effect_debug_shows_no_token()     // format!("{:?}", effects) lacks the pasted text
#[test] fn s_skips_only_the_optional_step()
#[test] fn j_k_only_look_and_enter_returns_to_the_current_step()
#[test] fn hints_follow_the_screen() {
    // welcome: [("j/k","step"),("enter","start"),("q","quit"),("?","keys")]
    // token:   [("enter","store"),("backspace","clear"),("esc","back")]
    // optional:[("enter","connect"),("s","skip, do it later"),("esc","back"),("q","quit")]
    // failed:  [("r","try again"),("j/k","step"),("q","quit"),("?","keys")]
    // pane:    left starts with "keys go to osh setup", keys [("ctrl-]","leave the pane")]
    // done:    [("enter","open the board"),("q","quit")]; Then::Continue -> ("enter","continue")
}
```

- [ ] **Step 2: Run them and see them fail:** `gtimeout -k 5 600 cargo test --lib tui::setup::model` — FAIL.
- [ ] **Step 3: Implement** the model as specified.
- [ ] **Step 4: Run them and see them pass:** same command — PASS.
- [ ] **Step 5: Commit** `feat(tui): guided setup model and keys`.

---

### Task 6: The guided setup screen (model: sonnet)

**Files:**
- Create: `src/tui/setup/view.rs`, tests in `src/tui/setup/view/tests.rs`
- Modify: `src/tui/view/bottom.rs` (make `fit_hint` `pub(crate)`)

**Interfaces:**
- Consumes: Task 5 `Guided`, `Row`, `StepView`, `Then`; `crate::tui::theme`; `tui_term::widget::{PseudoTerminal, Cursor}` as `src/tui/view/live.rs::draw_session` uses them; `crate::computers::THIS_MAC`; `crate::runner::shares_dir` for step 3's copy.
- Produces: `pub fn draw(f: &mut ratatui::Frame, g: &Guided) -> Option<Rect>` — returns the pane's inside rect when a pane is drawn (the run loop resizes the pty to it).

Layout: the bottom row is the hint line (`fit_hint` on the right, the left words with `this Mac` faint). Above it, the `setup` list part, 34 columns wide, and the step part filling the rest; under 70 columns only the step part is drawn; under 40x10 the whole screen is the single faint line `make the window larger (40x10 at least)`. Rounded frames drawn with ratatui `Block` (not `view::frame`, which adds hide keys); the step part's right title is `n of 5`, `optional`, `✕ failed last time` (`FAILED`, when `earlier`), `✕ failed` (this run), `✓ 5 of 5` (`DONE`, done screen). The list: `required`, the five steps, a blank, `optional`, the optional step, each `  <glyph> <name>` (`> ` when shown, `SELECTION` background); at its bottom `required <15 cells> n/5` (3 cells per passed step) and the two faint lines `setup keeps what passed and` / `resumes where it stopped`. The pane box sits inside the step part one column in, titled `osh setup` with `⠹ running` (or `ended`) at the right and `ctrl-] leaves the pane` (or `enter goes back in`) on its bottom border; before spawning, the run loop writes `$ osh setup\r\n` into the parser.

Copy not in the mockup (same style as the mockup's bodies):
- step 1 not yet: the mockup b lines 1-3, then `press enter to run osh setup`; `InstallOsh`: `osh is not installed.` then `INSTALL_OSH` wrapped, then `r check again`; `RunOshSetup` after the pane: `osh setup ended; osh doctor still reports: <missing>` then `press enter to run osh setup again`.
- step 2 not yet: `osh's MCP server is how millhouse asks osh for sandboxes. Setup starts it (osh mcp start),` / `restarts it when it runs an older osh than the one installed, and saves its token in` / `osh-token (mode 600).` then `press enter to start it`.
- step 3 not yet: `Attachments reach a sandbox through a folder osh shares with it. Setup lets osh share` / `<shares dir> (osh config set mcp.allow_share, mcp.share_roots).` then `press enter to allow it`.
- step 4 `OtherProviders`: `osh still needs: <fix>` wrapped, then `do it in another terminal, then r check again`; a passed note: `image    <note>`.
- step 5 not yet: `The board, the terminal app and Claude talk to the millhouse server. Setup starts it in the` / `background on port <port>; it keeps running after setup (millhouse stop stops it).` / blank / `runs  millhouse serve --detach` then `press enter to start it`.
- running: the step's lines, then `<spinner> working…` in `WORKING`.
- a failure this run: as mockup e without the `Welcome back.` line. The `Welcome back.` line ends with `the step before it is kept.` (one passed), `the steps before it are kept.` (more), nothing more (none). The hint under `what setup ran` is mockup e's for step 2 only.
- the help (`?`): a centred rounded box `keys` listing `j/k  look at another step`, `enter  start, continue, store, connect`, `s  skip (optional step)`, `r  try again`, `esc  back`, `q  quit`, `ctrl-]  leave the pane`, `?  close`.
- the done screen adds `image    <note>` under the skipped line when step 4 had a note.

- [ ] **Step 1: Write the failing tests.** A helper reads block `<letter>` of `include_str!("../../../../tests/fixtures/setup-screens.txt")` (34 rows of 120 chars after its `=== ` line) and compares it row by row with a 120x34 `TestBackend` render (`fn row(b, y)` as in `src/tui/view/tests.rs`):

```rust
#[test] fn welcome_matches_the_mockup()               // block a: empty state, Then::OpenBoard, port 7878
#[test] fn osh_setup_pane_matches_the_mockup()        // block b: tick 2, pane fed the mockup's pane text as bytes; every row equal except the cursor cell
#[test] fn claude_token_matches_the_mockup()          // block c: 1-3 passed, token_focus, 24-char paste
#[test] fn connect_your_claude_matches_the_mockup()   // block d: 1-5 passed, NeedsYou(NotConnected{why: None})
#[test] fn failed_on_resume_matches_the_mockup()      // block e: OshMcp Failed{earlier: true, at 2026-12-12T18:04Z, mockup error and ran}, tz UTC
#[test] fn done_matches_the_mockup()                  // block f: 1-5 passed, connect skipped
#[test] fn glyph_and_frame_colours() {
    // ✓ DONE, ◉ NEEDS_YOU, ✕ FAILED, ⠹ WORKING; selected row bg SELECTION; list frame FRAME; step frame FRAME_FOCUS; "claude setup-token" CODE
}
#[test] fn the_token_is_never_drawn()                 // paste "sk-ant-oat01-SECRET": no cell row contains "SECRET"
#[test] fn a_narrow_terminal_hides_the_list()         // 60x34: no "╭ setup" in row 0
#[test] fn a_tiny_terminal_shows_one_line()           // 30x8: renders without panic, row 0 contains "make the window larger"
#[test] fn draw_returns_the_pane_rect()                // block b state at 120x34 -> Some(Rect::new(38, 7, 78, 23)): box at column 36, rows 6 to 30, one column of padding inside it on each side
```

- [ ] **Step 2: Run them and see them fail:** `gtimeout -k 5 600 cargo test --lib tui::setup::view` — FAIL.
- [ ] **Step 3: Implement `draw`.**
- [ ] **Step 4: Run them and see them pass:** same command — PASS. Also `gtimeout -k 5 600 cargo test --lib tui::view` (the `fit_hint` change).
- [ ] **Step 5: Commit** `feat(tui): guided setup screen`.

---

### Task 7: The guided setup run loop (model: sonnet)

**Files:**
- Create: `src/tui/setup/run.rs`, tests in its `mod tests`
- Modify: `src/tui/run.rs` (make `enter` and `signalled` `pub(crate)`)

**Interfaces:**
- Consumes: Tasks 2-6; `crate::tui::run::{enter, signalled}`; `crate::tui::pane::local::spawn_local`; `crate::tui::pane::next_conn`.
- Produces:
  - `#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum GuidedEnd { Done, Quit }`
  - `pub async fn run_guided(home: &Path, tickets_dir: Option<PathBuf>, start: Option<StepId>, then: Then) -> io::Result<GuidedEnd>` — builds `GuidedEnv::real`, enters the terminal with `enter()`, forwards crossterm `EventStream` into a channel, calls `drive`, restores the terminal on every way out (the guard); SIGTERM is `Quit`.
  - `pub(crate) async fn drive<B: Backend, O: OptionsSource + Send + Sync + 'static>(terminal: &mut Terminal<B>, events: mpsc::Receiver<Event>, env: Arc<GuidedEnv<O>>, start: Option<StepId>, then: Then, idle: Option<mpsc::UnboundedSender<Row>>) -> io::Result<GuidedEnd>`

The loop: `tokio::select!` over events (key, paste, resize), worker results, pane events and a 100 ms tick (spinner). Effects: `Run(step, job)` and `StoreToken` go into a FIFO; one job runs at a time on its own `std::thread` with a current-thread tokio runtime (the `mcp_admin::probe_server_within` pattern), calling `verify`/`act`/`store_claude_token` (the `Secret` moves into the thread and is dropped there); `RunPane(OshSandboxes)` resolves `cfg.osh.program` and spawns `spawn_local(program, &["setup"], size, conn, pane_tx)` with the size of the last pane rect (78x23 before the first draw), then `pane.set_input`, `pane.begin(conn)`, `in_pane = true`, `pane_running = true`; after each draw, a changed pane rect calls `pane.resize`. `Record` calls `setup_state::record` (an error flashes `could not save setup's progress: <e>`). `Finish` returns `Done`; `Quit` drops the pane (killing the child) and returns `Quit`. After a report, when no job is queued or running, `idle` gets `g.current`. Spike prompt: `RunPane(ClaudeAgents)` runs `osh mcp provider add claude-code` in the pane, with the step's instructions drawn above it.

- [ ] **Step 1: Write the failing tests** (`TestBackend::new(120, 34)`, fakes from Task 3, temp home, each in `timeout(10 s)`):

```rust
#[tokio::test] async fn drive_walks_a_fresh_mac_to_done() {
    // all fakes healthy, claude not registered then registered after add
    // keys: enter (welcome), enter x5 (await idle after each), paste token + enter, enter (connect), enter (done)
    // -> GuidedEnd::Done; SetupState::load: five required Passed and connect_claude Passed
    // -> setup-state.json does not contain the pasted token
}
#[tokio::test] async fn drive_runs_osh_setup_in_the_pane_then_rechecks() {
    // cfg.osh.program = script `printf 'Install? '; read a; echo ok`; doctor missing, then ok
    // enter, enter -> pane shows "Install? "; send 'y' + enter -> idle Step(OshMcp); doctor called twice
}
#[tokio::test] async fn quit_with_the_pane_running_kills_it()  // script `sleep 30`: q, q -> Quit; the child is gone within 5 s (pid from script via a file)
#[tokio::test] async fn a_failed_step_is_kept_for_next_time()  // status stays off -> state file OshMcp Failed with ran lines
```

- [ ] **Step 2: Run them and see them fail:** `gtimeout -k 5 600 cargo test --lib tui::setup::run` — FAIL.
- [ ] **Step 3: Implement** `run_guided` and `drive`.
- [ ] **Step 4: Run them and see them pass:** same command — PASS.
- [ ] **Step 5: Commit** `feat(tui): guided setup run loop`.

---

### Task 8: The commands: `millhouse`, `setup`, `web` and the quick check (model: opus)

**Files:**
- Modify: `src/main.rs` (`Cli.command` becomes `Option<Command>`; `Web`; `need_of`; `gate`; `setup`; `serve`; tests in its `mod tests`)
- Create: `tests/common/mod.rs` (`mark_setup_done`), `tests/setup_cli.rs`
- Modify: `tests/computers_cli.rs`, `tests/mcp_admin.rs` (call `mark_setup_done` where they run gated commands)

**Interfaces:**
- Consumes: Task 2 `quick_check`, `Need`, `Missing`, `not_finished_text`, `finish_question`, `record`, `record_checks`, `StepId`, `StepResult`; Task 7 `run_guided`, `GuidedEnd`, `Then`; `mcp_admin::{detach, Detached}`; `config::server_running`; `exec::run_limited_stdin`.
- Produces (in `src/main.rs`):
  - `Command::Web { #[arg(long)] print: bool }` — doc: `Open the board in the browser (the link carries the token); --print prints the link instead.`
  - `fn need_of(c: Option<&Command>) -> Option<Need>`: `None` (no subcommand), `Tui`, `Web`, `Answer`, `Move`, `Project`, `Follow`, `Computers`, `Mcp { Add }` -> `All`; `Serve { detached: false, .. }` -> `BeforeServer`; `Serve { detached: true, .. }`, `Setup`, `Stop`, `Reset`, `Playbook`, `Mcp { Status | Remove | Headers }` -> `None`. (`--version`/`--help` never reach it.)
  - `fn interactive() -> bool` (stdin and stdout are terminals)
  - `fn ask_yes(question: &str) -> bool` (`[Y/n]`: empty, `y`, `yes` are yes)
  - `async fn gate(home: &Path, need: Need, then: Then) -> Result<(), ExitCode>` — `quick_check(home, need, PATH)`; nothing missing: `Ok`. Missing and interactive and `ask_yes(finish_question)`: `run_guided(home, None, Some(m.step), then)`; `Done` is `Ok`. Every other case prints `not_finished_text` to stderr and is `Err(ExitCode::FAILURE)`.
  - `fn ensure_server(home: &Path) -> Result<(), String>` — when not `server_running`: `detach(home, None, 10 s)`; `Started { port, .. }` prints `started the millhouse server in the background (port <port>)` to stderr.
  - `fn board_link(port: u16, token: &str) -> String` -> `http://127.0.0.1:<port>/#token=<token>`
  - `fn open_script(link: &str) -> String` -> `open location "<link>"\n`
  - `fn open_in_browser(link: &str) -> Result<(), String>` — macOS: `run_limited_stdin("osascript", ["-"], open_script(link), 10 s)` (the link goes in on stdin, never as an argument); exit 0 is `Ok`. Elsewhere, or when osascript is missing or fails: `Err("could not open a browser without putting the token on a command line; run: millhouse web --print")`.

Behaviour:
- `main` runs `gate` before dispatching any command whose `need_of` is `Some` (`then`: `OpenBoard` for none/`tui`/`web`, `Continue` for the rest); a failed gate is the exit code.
- No subcommand: not interactive -> `quick_check(All)` missing: `not_finished_text`, exit 1; nothing missing: `millhouse tui needs a terminal`, exit 1 (decision 5). Interactive: `gate`, then `ensure_server` (an error is printed and the board still opens; it shows the server off and `S` starts it), then `tui::run::run(None)`.
- `tui`: `gate`, `ensure_server` as above, then today's `run`.
- `web`: `gate`, `ensure_server` (an error exits 1), read the port with `server_port` and the token with `server_token`; the token must pass the character check of `mcp_admin::headers` (else exit 1, naming the token file). `--print`: print `board_link`. Otherwise `open_in_browser`; on `Ok` print `opened the board: http://127.0.0.1:<port>/` (no token); on `Err` print the error, exit 1.
- `setup` without `--yes` and interactive: `run_guided(home, tickets_dir, None, OpenBoard)`; `Done` -> `ensure_server` then `tui::run::run(None)`; `Quit` -> exit 0 when `quick_check(All)` finds nothing, else 1. `setup --yes`, or no terminal: today's plain run, then `record_checks(&home, &checks, now)` (an error is printed, the exit code is today's).
- `serve` (foreground and `--detached`), right after the listener is bound: `record(&home, MillhouseServer, Some(Passed{now}))`; an error is printed as a warning, the server goes on.
- `tests/common/mod.rs`: `pub fn mark_setup_done(home: &Path, bin: &Path)` writes an executable `<bin>/osh` stub (`#!/bin/sh\nexit 0`) when absent, `<home>/osh-token` (0600, `test-osh-token`), and `setup-state.json` with the five required steps passed. Tests that run gated commands call it and keep `bin` on `PATH`.

- [ ] **Step 1: Write the failing tests:**

```rust
// src/main.rs mod tests
#[test] fn the_command_split_is_exact()       // need_of for every Command variant, as listed above
#[test] fn the_board_link_and_script() {
    assert_eq!(board_link(7999, "abc"), "http://127.0.0.1:7999/#token=abc");
    assert_eq!(open_script("http://x/#token=abc"), "open location \"http://x/#token=abc\"\n");
}
// tests/setup_cli.rs (stdin null, MILLHOUSE_HOME temp, PATH = <bin>:/usr/bin:/bin, config with a free port)
#[test] fn plain_millhouse_without_a_terminal_says_what_is_missing() // exit 1; stderr == "setup isn't finished: osh sandboxes (osh is not installed)\nrun: millhouse setup (in a terminal)\n"
#[test] fn plain_millhouse_when_done_says_it_needs_a_terminal()     // mark_setup_done -> exit 1, stderr "millhouse tui needs a terminal"
#[test] fn gated_commands_refuse_without_setup()                    // project list, computers list, mcp add -> exit 1 with the line; never touches a server
#[test] fn exempt_commands_skip_the_check()                         // mcp headers --home <h> (token file present), stop, playbook show --project x: no "setup isn't finished"
#[test] fn serve_needs_only_the_first_four_steps()                  // state 1-4 passed: serve --detach starts (then `millhouse stop` in that home)
#[test] fn serve_records_the_server_step()                          // after the start above, setup-state.json has millhouse_server passed
#[test] fn an_old_home_passes_the_check_after_plain_setup()         // see note
#[test] fn web_print_prints_the_link_with_the_token()               // mark_setup_done, token file "tok", server started by the command: stdout == "http://127.0.0.1:<port>/#token=tok\n"; stop after
```

Note for `an_old_home_passes_the_check_after_plain_setup`: a home with config and a fake `osh` script (answers `doctor` exit 0, `mcp status` on, `mcp token` a token, `mcp secret list` empty, `config get`/`config set` exit 0) and no state file; `[osh] url` points at a closed local port, so the provider check fails. Run `setup --yes`; assert `osh_sandboxes` and `osh_mcp` are `passed`, `claude_agents` is `failed`, `attachments` is absent (today's `run_setup` stops at the failed provider check, before `shares`), `millhouse project list` then says `setup isn't finished: attachments folder (not done yet)`, and `setup-state.json` does not contain the fake osh token.

- [ ] **Step 2: Run them and see them fail:** `gtimeout -k 5 600 cargo test --bin millhouse` and `gtimeout -k 5 600 cargo test --test setup_cli` — FAIL.
- [ ] **Step 3: Implement** the interfaces and behaviour above; add `mark_setup_done` calls to `tests/computers_cli.rs` and `tests/mcp_admin.rs` (in `Rig` setup and before `mcp add` runs).
- [ ] **Step 4: Run them and see them pass:** the two commands above, plus `gtimeout -k 5 600 cargo test --test computers_cli --test mcp_admin --test playbook_show` — PASS. Confirm no `millhouse serve` started by a test is left: `pgrep -fl "millhouse serve"` shows only the owner's server.
- [ ] **Step 5: Commit** `feat: millhouse opens guided setup, web opens the board, commands check setup first`.

---

### Task 9: Docs, formula caveats, install.sh and the justfile (model: haiku)

**Files:**
- Modify: `scripts/render-formula` (caveats), `install.sh` (comments only), `justfile` (`restart-server`), `README.md`

- [ ] **Step 1: Caveats** in `scripts/render-formula` become: `millhouse runs ticket work in oh-my-openshell (osh) sandboxes; Homebrew` / `installed the osh program. Run \`millhouse\`: it walks you through setup` / `(osh setup, osh's MCP server, the Claude token, the server), then opens the board.`
- [ ] **Step 2: install.sh** keeps `exec "$bin_dir/millhouse" setup </dev/tty` (with a terminal this now opens the guided setup; without one, the plain checks). Update the comments at lines 3 and 76 to say so.
- [ ] **Step 3: justfile** `restart-server`: `"$bin" setup` becomes `"$bin" setup --yes` (a recipe never opens the setup screen); its `[doc]` stays.
- [ ] **Step 4: README**: Install section (`millhouse` after install; what the guided setup does; `claude setup-token` in another terminal; resume and `r`); a short "Setup check" paragraph (which commands check, the exempt ones, the interactive question, the non-terminal message, `setup --yes` for scripts, `setup-state.json` holds no secret and `reset` keeps it); `millhouse web [--print]` next to the web board section (the link goes to the browser on stdin via `osascript`; on Linux use `--print`); `just restart-server` now runs `setup --yes`; `millhouse tui` starts the server when it is not running. Add `setup-state.json` to the `Reset` doc's kept list in `src/main.rs` and README's reset bullet.
- [ ] **Step 5: Check** `docs/parity.json` needs nothing (no web change; the setup keys are not board actions) and say so in the ledger. Run `gtimeout -k 5 600 cargo test --lib reset` (the doc change is text only).
- [ ] **Step 6: Commit** `docs: guided setup in the README, caveats and recipes`.

---

### Task 10: Full gate (model: sonnet)

- [ ] **Step 1:** `gtimeout -k 5 1200 just check` — PASS (fmt-check, lint, test, check-go). Fix what fails in the task that owns it, as a new commit.
- [ ] **Step 2:** Manual smoke in a temp home only: `MILLHOUSE_HOME=$(mktemp -d)` with a config whose `port` is free and `[osh] program` a fake script; run `./target/release/millhouse setup` in a terminal and look at the welcome screen, then `q`. Never run it without `MILLHOUSE_HOME`.
- [ ] **Step 3:** List and stop leftovers: `ps -axo pid,etime,command | grep -E 'sleep|until |while |tail -f|watch |millhouse serve' | grep -v grep` and `jobs`; kill only what this work started; note it in the ledger.
- [ ] **Step 4: Commit** the ledger: `docs: guided setup ledger, final check`.
