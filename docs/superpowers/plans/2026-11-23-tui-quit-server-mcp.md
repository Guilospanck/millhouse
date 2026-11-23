# TUI Vim Quit, Server Start, MCP Panel, Other Computers Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `:q` quits the terminal app, `S` starts a stopped server, `M` opens an MCP (Model Context Protocol) panel that shows and manages millhouse's MCP endpoint, Claude's registration and osh's MCP server per computer, and the board can be pointed at another computer over SSH (Secure Shell).

**Architecture:** Every management step is a `millhouse` subcommand that runs on the computer it manages (`serve --detach`, `mcp status|add|remove|headers`). The app runs those commands locally or through `ssh` (a `Runner`), keeps a tunnel child for a remote board, and reads a remote token into memory through `mcp headers`. The server gains one in-memory recorder of the last 50 MCP calls, served at `GET /api/mcp/calls`.

**Tech Stack:** Rust (tokio, axum, rmcp, clap, serde, toml), ratatui 0.30 + crossterm, reqwest. No new dependencies.

**Spec:** `docs/superpowers/specs/2026-11-23-tui-quit-server-mcp-design.md` (approved by the owner on 2026-11-23, including "Target for item 8" and "Builder-check answers"). Earlier plan for style and context: `docs/superpowers/plans/2026-11-21-terminal-app.md`.

## Global Constraints

Values copied from the spec:

- Quit words in the jump box (text trimmed, exact match): `q`, `wq`, `q!`, `qa`, `qa!`, `wqa`, `x`; Enter quits before any ticket or project match; the results list shows a first row `quit`; `Q` stays; the bottom line gets `:q quit`; in the MCP panel and other overlays `:` is not special and `Esc` closes the overlay.
- Hard time limits in the app: 10 s for `mcp status`, 20 s for start/stop/add/remove (`mcp add`, `mcp remove`, `osh mcp start --yes`, `osh mcp stop --yes`), 15 s for `serve --detach`. `serve --detach` itself waits at most 10 s for the server. `claude mcp get millhouse` has a 10 s limit.
- Recorder: the last 50 MCP tool calls, in memory only (time, tool name, ticket id when the call names one, ok or the error text; never arguments or bodies), `GET /api/mcp/calls` with the bearer token, newest first.
- Panel: status is read when it opens and every 5 s while open, one command at a time per computer; a computer that does not answer shows its error text and blocks no other. Keys: `M` (or "mcp" in the jump box) opens, `Esc` closes, `j`/`k` move between computers, `r` register (`millhouse mcp add`), `x` remove (asks first), `s` `osh mcp start --yes`, `o` `osh mcp stop --yes` (asks first), `S` start that computer's server. Outside the panel `S` (or "start server" in the jump box) acts on the board's computer; inside, on the selected block. The mouse can click a block and its key labels.
- Colours (Look 5): `●` green `#9ece6a` for on / serving / registered, red `#f7768e` for off / not running, amber `#ff9e64` for "registered but points elsewhere" and for errors. The existing theme constants are `theme::DONE`, `theme::FAILED`, `theme::AMBER`.
- SSH command line, exactly: `ssh -o BatchMode=yes -o ConnectTimeout=5 <ssh> -- <program> <args...>`, each argument quoted for the remote shell. Tunnel, exactly: `ssh -N -o ExitOnForwardFailure=yes -o BatchMode=yes -o ServerAliveInterval=15 -L 127.0.0.1:<free local port>:127.0.0.1:<remote port> <ssh>`; killed when the app quits or switches computer; reopened with backoff 1, 2, 4, 8, 10 s (`Backoff::default()`). A computer that needs a password or key shows "ssh needs a key".
- `<home>/computers.toml` (read only by the app, never rewritten): `[[computers]]` with `name`, `ssh`, optional `millhouse`, `osh`, `claude` (program names, default `millhouse`, `osh`, `claude`); "this Mac" is always first and needs no entry. `mcp status` and the others are told the programs with `--claude P --osh P`, defaulting to `PATH`.
- `mcp status --json` shape: `{"server":{"running":bool,"port":P,"url":"http://127.0.0.1:P/mcp"},"claude":{"registered":bool,"scope":"user"|null,"points_here":bool,"helper_ok":bool},"osh":{"on":bool,"listen":"127.0.0.1:17800"|null,"clients":N|null,"error":null|"..."}}`. `server.port` comes from `config.toml` (default 7878) even when the server is down. A missing `claude` or `osh` program is an `error` text, not a failure. `claude` state comes only from `claude mcp get millhouse`: "No MCP server named" means not registered, otherwise the `URL:` line decides `points_here`, any other output is an error text; `~/.claude.json` is never read.
- `mcp add` writes `headersHelper` as the canonicalised absolute `current_exe()` path (quoted) plus `mcp headers --home <home>`; registrations that still use `scripts/mcp-headers.sh` are left alone (keep that script). `mcp headers [--home H]` prints `{"Authorization":"Bearer <token>"}` and nothing else.
- `serve --detach` re-runs `current_exe() serve` with no time limit in a new session, stdin `/dev/null`, stdout and stderr appended to `<home>/serve.log`; tickets folder from the saved config (`--tickets-dir` passed through when given); waits for an authenticated `GET /api/computers` or 10 s; prints `{"started":true,"pid":N,"port":P}` or the reason; when the lock is held it starts nothing and says `already running`. The app never stops a server.
- Board on another computer: `millhouse tui --computer <name>` and "computer <name>" in the jump box (reconnects). The status line names the computer (`this Mac` or the name). Server down: `server not running on <name>  S start it` instead of `retrying...`; `S` shows `starting server...`.
- Item 8 compatibility: nothing may assume every computer runs `millhouse serve`; the panel shows "no millhouse server" (neutral, not an error) for such a computer.

House rules:

- Never put a token in argv, logs, files on this Mac, or on screen. A remote token lives in memory only.
- Tests use a fake `ssh`, `claude` and `osh` on `PATH` and never run real ssh, real claude registration changes or real osh start/stop.
- Every possibly-hanging command in tests or manual checks runs under `timeout -k 5 N` (macOS: `gtimeout -k 5 N` if `timeout` is missing; both exist on this Mac).
- `just check` is the full test gate. Never `--no-verify`. Never leave background shells running.
- Commits end with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.

## Review Focus

Most likely first. Each line has its test in the named task.

- The `ssh` value of a computer begins with `-` or holds whitespace (`-oProxyCommand=...`): refused when `computers.toml` is read, never reaches ssh (Task 6, `ssh_target_starting_with_dash_is_refused`).
- A secret leaks: `serve --detach` writes the token into `serve.log` through `serve`'s `board:` line; a failed `mcp headers` echoes its stdout in an error text (Task 4 `detached_serve_log_has_no_token`, Task 6 `token_fetch_errors_never_include_output`).
- A computer that hangs, refuses the key, or lacks `millhouse` altogether: shown as its own error / "ssh needs a key" / "no millhouse server", the other blocks keep refreshing (Task 8, `a_hung_computer_does_not_block_others`, Task 6 `exit_127_is_no_millhouse_server`).
- Two `serve --detach` at once, or the port taken by another program: exactly one starts, the other says `already running`; a port in use reports the reason from the log, never `started: true` (Task 4).
- `claude` or `osh` missing from `PATH`, or `claude mcp get` printing something new: `mcp status` still exits 0 with an `error` text (Task 2).

---

## Gaps and contradictions found in the spec (decisions taken here)

1. **Host guard through a tunnel.** `guard_host` allows only `Host: 127.0.0.1:<server port>`. A tunnel's local port differs, so requests through it would get 403. Decision: `Api` gets a separate Host port (`Api::with_host_port`), used for the `Host` header only (Task 6). The server is not touched.
2. **Token in `serve.log`.** `serve` prints `board: http://127.0.0.1:P/#token=<token>`; with stdout in `serve.log` that writes the token to a file. Decision: a hidden `serve --detached` flag prints the board URL without `#token=...` (Task 4).
3. **No `/api/health`.** The spec says "`/api/health` (or the existing lightest route)"; Builder-check 6 settles it: authenticated `GET /api/computers`. Used here. The same probe defines `server.running` in `mcp status` (the spec does not say how it is decided).
4. **Status limit vs `claude mcp get` limit.** The app's 10 s status limit is also the limit of the ssh connect plus both probes, while `claude mcp get` alone may take 10 s. Decision: inside `mcp status` the `claude` and `osh` probes run at the same time, each limited to 8 s.
5. **"No millhouse server" marker undefined.** Decision: a computer whose `millhouse` program does not exist (local spawn `NotFound`, or ssh exit 127) shows "no millhouse server". Item 8 may add an explicit field.
6. **Output for "already running"** is not given; decision: `{"started":false,"reason":"already running","port":P}`, exit 0.
7. Recent-call times are shown as UTC `HH:MM:SS` (local time is not reliably available in a multi-threaded process).

## File Structure

- Create `src/mcp_calls.rs`: the recorder (`McpCalls`, `Call`).
- Create `src/exec.rs`: run a program with a hard time limit, capture stdout and a short stderr.
- Create `src/mcp_admin.rs`: `mcp status|add|remove|headers` logic and the `serve --detach` logic (`status`, `add`, `remove`, `headers`, `detach`, `probe_server`).
- Create `src/tui/computers.rs`: `Computer`, `load(home)`, `Runner`, quoting, `Outcome`, `fetch_token`.
- Create `src/tui/tunnel.rs`: the supervised tunnel child.
- Create `src/tui/mcp_panel.rs`: the panel's state and keys. Create `src/tui/view/mcp.rs`: its drawing.
- Modify `src/mcp.rs`, `src/http.rs`, `src/main.rs`, `src/lib.rs`, `justfile`, `README.md`, and in `src/tui/`: `client.rs`, `run.rs`, `state.rs`, `input.rs`, `actions.rs`, `actions/overlays.rs`, `forms.rs`, `view.rs`, `view/board.rs`, `view/bottom.rs`, `view/overlay.rs`, `mod.rs`.
- Tests: unit tests in each new file; integration `tests/mcp_admin.rs` (runs the built binary with `env!("CARGO_BIN_EXE_millhouse")`, fake programs in a temp dir put first on `PATH`), `tests/mcp.rs`, `tests/api.rs`, `tests/tui_client.rs`.

---

### Task 1: Call recorder and `GET /api/mcp/calls`

**Files:**
- Create: `src/mcp_calls.rs`
- Modify: `src/lib.rs`, `src/mcp.rs` (`TicketTools::new`, every tool), `src/http.rs` (`AppState`, new constructor, route), `src/main.rs` (`serve` passes the recorder)
- Test: `src/mcp_calls.rs` unit tests, `tests/mcp.rs`, `tests/api.rs`

**Interfaces:**
- Produces: `mcp_calls::McpCalls` (cloneable `Arc<Mutex<VecDeque<Call>>>`, `Default`, capacity `CAPACITY: usize = 50`); `McpCalls::record(&self, tool: &'static str, ticket: Option<String>, outcome: Result<(), String>)`; `McpCalls::recent(&self) -> Vec<Call>` newest first.
- Produces: `Call { at: String /* rfc3339 */, tool: String, ticket: Option<String>, ok: bool, error: Option<String> }` (`Serialize`, `Clone`, `PartialEq`, `Debug`). Error text is cut to 200 characters.
- Produces: `TicketTools::new(store, host_paths, runner, projects, calls: McpCalls) -> Self` (new last parameter); `http::router_with_calls(<the 11 parameters of router_with_plans>, calls: McpCalls) -> Router`; `router_with_plans` delegates to it with `McpCalls::default()`.
- Produces: `GET /api/mcp/calls` -> `[{"at","tool","ticket","ok","error"}]`, newest first, 401 without the token.

- [ ] **Step 1: Write the failing tests.**
  - unit: `keeps_only_the_newest_fifty` (60 records, `recent().len() == 50`, first is call 59); `error_text_is_cut_to_200_chars`; `an_ok_call_has_no_error`.
  - `tests/mcp.rs`: `calls_are_recorded_for_create_get_and_failure` (via the rmcp client: `create_ticket` records the returned `T-` id; `get_ticket` records the id of the params; `get_ticket` with an unknown id records `ok == false` with the store's message); `recorded_calls_never_hold_arguments` (create a ticket whose description is `SECRETWORD-0451`, the serialised recorder output does not contain it).
  - `tests/api.rs`: `mcp_calls_endpoint_lists_newest_first` and `mcp_calls_endpoint_needs_token`, using `router_with_calls` with a shared `McpCalls` pre-filled by `record`.
- [ ] **Step 2: Run to verify they fail.** `timeout -k 5 600 cargo test --test mcp --test api mcp_calls calls_are_recorded recorded_calls`. Expected: compile errors (`McpCalls` undefined).
- [ ] **Step 3: Implement.** In `src/mcp.rs` add `async fn tracked(&self, tool: &'static str, ticket: Option<String>, fut: impl Future<Output = CallToolResult>) -> CallToolResult` that awaits, records (`is_error` -> `Err(first text block)`), returns the result unchanged; each of the 18 tool bodies is wrapped with it (the ticket id from the params, for `create_ticket` the `id` field parsed from the success text; project and list tools pass `None`). In `src/http.rs` add `mcp_calls: McpCalls` to `AppState`, the `/mcp/calls` route inside the `api` router (same `require_token` layer), and the `mcp_calls` clone passed to `TicketTools::new` in the `/mcp` factory. `serve` builds one `McpCalls` and calls `router_with_calls`.
- [ ] **Step 4: Run to verify they pass.** `timeout -k 5 900 just check`. Expected: all green.
- [ ] **Step 5: Commit.**

```bash
git add src/mcp_calls.rs src/lib.rs src/mcp.rs src/http.rs src/main.rs tests/mcp.rs tests/api.rs
git commit -m "MCP: record the last 50 tool calls, serve /api/mcp/calls"
```

### Task 2: `exec` helper, `mcp headers`, `mcp status --json`

**Files:**
- Create: `src/exec.rs`, `src/mcp_admin.rs`, `tests/mcp_admin.rs`
- Modify: `src/lib.rs`, `src/main.rs` (`Command::Mcp { command: McpCmd }`, global options `--claude P --osh P` on `mcp` subcommands, default `claude` / `osh`)

**Interfaces:**
- Produces: `exec::run_limited(program: &str, args: &[String], limit: Duration) -> io::Result<Captured>`; `Captured { code: Option<i32> /* None: killed by the limit */, stdout: String, stderr: String /* first 400 chars */, timed_out: bool }`. Kills the child (`kill`, then `wait`) at the limit; stdin is `/dev/null`.
- Produces: `mcp_admin::probe_server(home: &Path) -> bool` (authenticated `GET /api/computers` answered 200 within 2 s; false when no token); `mcp_admin::headers(home: &Path) -> io::Result<String>` (the one JSON line); `mcp_admin::status(home: &Path, claude: &str, osh: &str) -> Status` (`serde::Serialize`, exactly the JSON shape in Global Constraints); `mcp_admin::claude_state(output: &Captured, here_url: &str) -> ClaudeState` (pure parser, also reports `helper_ok`); `mcp_admin::osh_state(output: &Captured) -> OshState` (reuse the idea of `setup::mcp_on`, make that function `pub(crate)` and extend it to read `listening on <addr>, <n> clients`).
- Consumes: `client::server_port`, `client::server_token`, `config::default_home`, `Api`-free raw request helper: move `api_request` from `src/main.rs` into `mcp_admin` or `src/exec.rs` as `pub(crate)` and call it from both.

- [ ] **Step 1: Write the failing tests.**
  - `exec`: `run_limited_kills_at_the_limit` (fake `sh -c 'sleep 30'`, limit 300 ms, `timed_out`, returns in under 2 s); `run_limited_captures_stdout_and_exit_code`; `run_limited_missing_program_is_notfound`.
  - `mcp_admin` unit: `claude_state_not_registered` ("No MCP server named millhouse found"); `claude_state_points_here_when_url_matches`; `claude_state_other_url_is_registered_but_not_here`; `claude_state_unknown_output_is_an_error_text`; `claude_helper_ok_false_when_program_is_gone` (the `Headers helper:` line names `/nonexistent/millhouse mcp headers ...`); `claude_helper_ok_true_for_the_script_registration`; `osh_state_on_with_clients` (`MCP server: on, listening on 127.0.0.1:17800, 0 clients` -> on, `127.0.0.1:17800`, 0); `osh_state_off`.
  - `tests/mcp_admin.rs` (binary with `MILLHOUSE_HOME` = temp dir, fake `claude`/`osh` scripts first on `PATH`): `headers_prints_only_the_header_line` (token file with 0600; stdout is exactly `{"Authorization":"Bearer <token>"}\n`, stderr empty); `headers_without_token_fails_and_names_the_file_not_the_token`; `status_json_with_nothing_installed` (no `claude`, no `osh` on `PATH`: exit 0, `claude`/`osh` `error` set, `server.running == false`, `server.port == 7878` without config, `port == 9123` with `port = 9123` in `config.toml`); `status_json_reads_fake_claude_and_osh`; `status_runs_claude_and_osh_at_the_same_time` (both fakes sleep 2 s; total under 3.5 s); `status_never_prints_the_token`.
- [ ] **Step 2: Run to verify they fail.** `timeout -k 5 600 cargo test exec:: mcp_admin:: --test mcp_admin`. Expected: unresolved imports.
- [ ] **Step 3: Implement** the items above. `status` runs the two probes on two threads with an 8 s limit each; `claude` is run as `claude mcp get millhouse`, `osh` as `osh mcp status`; a missing program or non-zero exit that is not "No MCP server named" is the `error` text (short, no stdout echo of unknown output beyond the first line, 200 chars). `headers` reads the token with `server_token` and refuses anything but the characters `mcp-headers.sh` accepts (`[0-9A-Za-z._~+/=-]`). Main: `--json` is the only output mode (the flag is accepted and required-free; plain text prints a short human summary).
- [ ] **Step 4: Run to verify they pass.** `timeout -k 5 900 just check`. Expected: all green.
- [ ] **Step 5: Commit.**

```bash
git add src/exec.rs src/mcp_admin.rs src/lib.rs src/main.rs src/setup.rs tests/mcp_admin.rs
git commit -m "CLI: mcp status --json and mcp headers"
```

### Task 3: `mcp add` and `mcp remove`, `just` recipes use them

**Files:**
- Modify: `src/mcp_admin.rs`, `src/main.rs`, `justfile` (`mcp-add`, `mcp-remove`; `mcp-status` stays `claude mcp get millhouse`), `tests/mcp_admin.rs`
- Keep: `scripts/mcp-headers.sh` (older registrations use it)

**Interfaces:**
- Consumes: `exec::run_limited`, `mcp_admin::headers`.
- Produces: `mcp_admin::add(home: &Path, claude: &str) -> io::Result<String>` (message printed); `mcp_admin::remove(claude: &str) -> io::Result<String>`; `mcp_admin::helper_command(exe: &Path, home: &Path) -> String` (`'<exe>' mcp headers --home '<home>'`, each path single-quoted with `'` escaped as `'\''`).

- [ ] **Step 1: Write the failing tests.**
  - unit: `helper_command_quotes_paths_with_spaces_and_quotes` (`/a b/it's/millhouse` -> `'/a b/it'\''s/millhouse' mcp headers --home '/h'`).
  - `tests/mcp_admin.rs` with a fake `claude` that appends its argv, one line per call, to a log file: `add_removes_old_registrations_then_add_json` (calls in order: `mcp remove --scope user millhouse`, `mcp remove --scope local millhouse`, `mcp add-json --scope user millhouse <json>`; the JSON has `type` `http`, `url` `http://127.0.0.1:<port>/mcp`, `headersHelper` equal to `helper_command(current exe, home)`; the JSON and the whole log do not contain the token); `add_without_token_file_fails_before_calling_claude` (log empty); `add_with_missing_claude_names_it` (exit non-zero, message `cannot run claude: ...`); `remove_runs_user_scope_remove`; `remove_not_found_is_an_error_exit_with_claudes_message`.
- [ ] **Step 2: Run to verify they fail.** `timeout -k 5 600 cargo test --test mcp_admin add_ remove_`. Expected: FAIL (subcommands missing).
- [ ] **Step 3: Implement.** `add` mirrors the `just mcp-add` steps (token must exist, drop `user` then `local` registrations ignoring failure, then `add-json --scope user`), builds the JSON with `serde_json::json!` (no manual escaping), limit 20 s per call. Replace the bodies of the `justfile` recipes `mcp-add` and `mcp-remove` with `cargo run --release --quiet -- mcp add` / `-- mcp remove` and update their `[doc]` text (the helper is `millhouse mcp headers`, no checkout needed on a computer); update the header comment line for `mcp-add`.
- [ ] **Step 4: Run to verify they pass.** `timeout -k 5 600 just --dry-run mcp-add` (recipe parses) then `timeout -k 5 900 just check`. Expected: green.
- [ ] **Step 5: Commit.**

```bash
git add src/mcp_admin.rs src/main.rs justfile tests/mcp_admin.rs
git commit -m "CLI: mcp add and mcp remove; just recipes call them"
```

### Task 4: `serve --detach`

**Files:**
- Modify: `src/mcp_admin.rs` (`detach`), `src/main.rs` (`Serve { tickets_dir, detach: bool, detached: bool /* hidden */ }`; with `detached` the `board:` line has no `#token=`), `tests/mcp_admin.rs`

**Interfaces:**
- Consumes: `mcp_admin::probe_server`, `config::default_home`, `client::server_port`.
- Produces: `mcp_admin::detach(home: &Path, tickets_dir: Option<&Path>, wait: Duration) -> io::Result<Detached>`; `enum Detached { Started { pid: u32, port: u16 }, AlreadyRunning { port: u16 }, Failed(String) }` with `fn to_json(&self) -> serde_json::Value` giving `{"started":true,"pid":N,"port":P}`, `{"started":false,"reason":"already running","port":P}` or `{"started":false,"reason":"<text>"}`. The command exits 0 for the first two, 1 for `Failed`.

- [ ] **Step 1: Write the failing tests** (`tests/mcp_admin.rs`; temp home with `config.toml` holding `tickets_dir`, a free `port`, and `web_dir` of a temp folder with an `index.html`; fake `osh` on `PATH`; a guard that `kill`s the pid it was given when the test ends, also on panic):
  - `detach_starts_a_server_that_answers_and_survives` (prints `started` true with the `pid` and `port`; `GET /api/computers` with the token answers 200; the process is not a child of the test after the command returned: its session id differs from the test's).
  - `detached_serve_log_has_no_token` (`<home>/serve.log` exists, mode 0600, contains `board:` and does not contain the token).
  - `second_detach_says_already_running` (the first still alive: `started` false, reason `already running`, exit 0, no second pid).
  - `two_detaches_at_once_start_exactly_one` (spawn two commands together: one `started` true, one `already running`).
  - `port_in_use_by_another_program_reports_the_log_reason` (a `TcpListener` holds the port: `started` false, reason non-empty and from `serve.log`, exit 1, no process left behind).
  - `detach_without_config_and_without_tickets_dir_fails_with_the_serve_message`.
  - `detach_passes_tickets_dir_through` (first run, `--tickets-dir X`: `config.toml` gets `X`).
- [ ] **Step 2: Run to verify they fail.** `timeout -k 5 300 cargo test --test mcp_admin detach`. Expected: FAIL (flag unknown).
- [ ] **Step 3: Implement `detach`.** If `probe_server` is true return `AlreadyRunning` without spawning. Else spawn `current_exe() serve --detached [--tickets-dir P]` with `pre_exec(libc::setsid)`, stdin null, stdout and stderr appended to `serve.log` (created 0600). Poll every 100 ms until `probe_server` or `wait` (10 s in the command): when the child has exited, read the last non-empty line of `serve.log`; text containing `already serving` is `AlreadyRunning`, anything else `Failed(<that line>)`. On timeout kill the child and report `Failed("the server did not answer in 10 seconds; see <home>/serve.log")`.
- [ ] **Step 4: Run to verify they pass.** `timeout -k 5 900 just check`. Then `ps -axo pid,etime,command | grep 'millhouse serve' | grep -v grep` shows nothing left by the tests.
- [ ] **Step 5: Commit.**

```bash
git add src/mcp_admin.rs src/main.rs tests/mcp_admin.rs
git commit -m "CLI: serve --detach starts the server in the background"
```

### Task 5: Vim quit in the jump box

**Files:**
- Modify: `src/tui/forms.rs` (`JumpItem::Quit`, `quit_word`, `JumpBox::results`, `JumpBox::key`), `src/tui/actions/overlays.rs` (`run_jump` takes `&mut Ui`), `src/tui/view/overlay.rs` (`jump_lines` marks the quit row), `src/tui/view/bottom.rs` (`HINT` gains `(":q", "quit")`), `src/tui/input.rs` (`KEYS` gains `(":q + enter", "quit")`)
- Test: `src/tui/forms.rs` tests (module `tests`), `src/tui/actions/tests.rs`, `src/tui/view/tests.rs`

**Interfaces:**
- Produces: `forms::quit_word(query: &str) -> bool` (trimmed text is exactly one of `q`, `wq`, `q!`, `qa`, `qa!`, `wqa`, `x`); `JumpItem::Quit`; `JumpBox::results` puts `(JumpItem::Quit, "quit")` first when `quit_word`.

- [ ] **Step 1: Write the failing tests.**
  - forms: `quit_word_accepts_the_seven_words_trimmed` (` wq `, `qa!` yes; `Q`, `qq`, `q !`, `quit`, empty no); `quit_row_is_first_for_quit_words`; `enter_on_a_quit_word_quits_even_when_a_ticket_matches` (ticket titled `q` exists, `sel` moved down: still `JumpOut::Run(JumpItem::Quit)`).
  - actions: `colon_q_enter_sets_quit` (keys `:`, `q`, Enter through `Actor::key`: `ui.quit`); `colon_x_enter_quits`; `colon_in_the_search_overlay_is_text` (overlay `Search`: `:` appended, not a jump box); `q_alone_still_queues` (no `:` first: `queue` call on the fake).
  - view: `bottom_line_hint_has_colon_q_quit` (at 120 columns the bottom line contains `:q quit`); `jump_box_shows_a_quit_row_for_q`.
- [ ] **Step 2: Run to verify they fail.** `timeout -k 5 600 cargo test --lib tui::`. Expected: FAIL.
- [ ] **Step 3: Implement** the interfaces; `Enter` in `JumpBox::key` checks `quit_word(&self.query)` before `results()`.
- [ ] **Step 4: Run to verify they pass.** `timeout -k 5 900 just check`. Expected: green.
- [ ] **Step 5: Commit.**

```bash
git add src/tui
git commit -m "TUI: :q, :wq, :q!, :qa, :x quit from the jump box"
```

### Task 6: Computers, `Runner`, tunnel, `--computer`

**Files:**
- Create: `src/tui/computers.rs`, `src/tui/tunnel.rs`
- Modify: `src/tui/mod.rs`, `src/tui/client.rs` (`Api::with_host_port`), `src/tui/run.rs` (connection setup and switching), `src/tui/state.rs` (`computer: String`, `computer_names: Vec<String>`), `src/tui/forms.rs` (`computer <name>` jump commands), `src/tui/view/bottom.rs` (status line names the computer), `src/main.rs` (`Tui { computer: Option<String> }`)
- Test: unit tests in the new files, `tests/tui_client.rs`, `tests/tui_computers.rs`

**Interfaces:**
- Produces: `computers::Computer { name: String, ssh: Option<String> /* None: this Mac */, millhouse: String, osh: String, claude: String }`; `computers::load(home: &Path) -> Result<Vec<Computer>, String>` (this Mac first; missing file = just this Mac; a bad file is an error text shown, never a panic; duplicate or reserved names (`this Mac`), empty names, an `ssh` that starts with `-` or holds whitespace or control characters are refused with the entry's name in the message).
- Produces: `computers::Runner` (`Runner::for_computer(&Computer) -> Runner`); `Runner::argv(&self, program: &str, args: &[&str]) -> Vec<String>` (pure: for this Mac `[program, args...]`; for ssh the exact `ssh -o BatchMode=yes -o ConnectTimeout=5 <ssh> -- <program> <quoted args...>`); `sh_quote(s: &str) -> String`; `async fn Runner::run(&self, program: &str, args: &[&str], limit: Duration) -> Outcome`; `enum Outcome { Ok { stdout: String }, Failed(String), NeedsKey, NoProgram, TimedOut }` (`NeedsKey`: ssh exit 255 with `Permission denied` in stderr; `NoProgram`: local `NotFound` or ssh exit 127; `Failed` holds a short stderr text and never stdout).
- Produces: `computers::fetch_token(r: &Runner, c: &Computer) -> Result<String, String>` (runs `millhouse mcp headers`, parses `{"Authorization":"Bearer X"}` in memory; error texts never contain stdout).
- Produces: `tunnel::Tunnel::open(c: &Computer, remote_port: u16) -> io::Result<Tunnel>`; `Tunnel::local_port(&self) -> u16`; dropping it kills the ssh child (`kill_on_drop`); a supervising task reopens it with `Backoff::default()` delays; `tunnel::free_port() -> io::Result<u16>` (bind port 0, read, close).
- Produces: `Api::with_host_port(self, host_port: u16) -> Api` (the `Host` header names that port; the URL keeps the real one).
- Consumes: `exec`-style limits from Global Constraints, `mcp_admin::Status` (parsed back from the JSON) for `remote_port`.

- [ ] **Step 1: Write the failing tests.**
  - computers unit: `no_file_is_just_this_mac`; `parses_entries_with_defaults` (`millhouse`/`osh`/`claude` default to their own names); `ssh_target_starting_with_dash_is_refused`; `ssh_target_with_space_is_refused`; `duplicate_and_reserved_names_are_refused`; `bad_toml_gives_a_message_naming_the_file`; `argv_for_this_mac_is_the_program_and_args`; `argv_for_ssh_matches_the_spec_exactly` (assert the whole vector for `me@mini.local`, `millhouse`, `["mcp","status","--json"]`); `sh_quote_survives_spaces_quotes_and_semicolons` (round-trips through `sh -c "printf %s <quoted>"` for `a b`, `it's`, `x; touch /tmp/never`, empty string).
  - tests/tui_computers.rs (fake `ssh` script first on `PATH`: records its argv to a log, skips options up to `--`, then runs `eval "$*"` locally; fake variants exit 255 with `Permission denied (publickey).`, exit 127, sleep forever): `run_through_fake_ssh_reaches_the_program`; `permission_denied_is_needs_key`; `exit_127_is_no_millhouse_server`; `a_hung_ssh_is_killed_at_the_limit` (limit 500 ms, returns `TimedOut` in under 2 s, no `ssh` process left); `fetch_token_reads_the_header_from_the_pipe_and_the_log_has_no_token` (the fake's argv log never holds the token); `token_fetch_errors_never_include_output` (fake prints the token then exits 3: the error string lacks it); `tunnel_argv_matches_the_spec` (the recorded tunnel command line, with its own `-L 127.0.0.1:<port>:127.0.0.1:<remote port>`); `tunnel_is_killed_on_drop`; `tunnel_reopens_after_the_child_dies` (fake ssh exits at once the first time; a second spawn is recorded within the 1 s backoff plus slack).
  - tests/tui_client.rs: `a_forwarded_port_needs_the_host_override` (a TCP forwarder from a random local port to the test server: `Api::new(local, tok)` gets a 403 text, `Api::new(local, tok).with_host_port(server_port)` loads the tickets); `a_new_token_after_401_is_picked_up` (unit of the reconnect function below).
  - run.rs unit: `after_a_401_the_token_is_read_again` for `run::reconnect_after_401(&Connection) -> Connection` (uses an injected token source).
  - jump box: `computer_commands_list_every_configured_name` (`computer mini` appears when `app.computer_names` has `mini`).
- [ ] **Step 2: Run to verify they fail.** `timeout -k 5 600 cargo test --lib tui:: --test tui_computers --test tui_client`. Expected: unresolved imports.
- [ ] **Step 3: Implement.** `Runner::run` uses `tokio::process::Command` with `kill_on_drop(true)`, stdin null, a `tokio::time::timeout` at the limit. `run::run(computer: Option<String>)`: load computers; `this Mac` builds `Api::new(port, token)` as today; another computer runs `mcp status --json --claude P --osh P` (10 s) for the port, `fetch_token` for the token, opens the `Tunnel`, and builds `Api::new(tunnel.local_port(), token).with_host_port(remote_port)`; failures before the first draw print `millhouse tui: <text>` and exit 1 (an unknown name lists the known ones). A `Connection { name, api, tunnel: Option<Tunnel> }` replaces the bare `Api` in `event_loop`; `Ui.switch: Option<String>` (set by the jump command) makes the loop abort the streams, drop the old tunnel, build the new connection and reset the `App` (keep the layout). `App.computer` is the name shown in the bottom line (`this Mac` or `mini`). A 401 on a reload calls the token source again once.
- [ ] **Step 4: Run to verify they pass.** `timeout -k 5 900 just check`. Expected: green; `ps -axo pid,command | grep -E 'ssh|fake' | grep -v grep` shows nothing left.
- [ ] **Step 5: Commit.**

```bash
git add src/tui src/main.rs tests/tui_client.rs tests/tui_computers.rs
git commit -m "TUI: computers.toml, ssh runner, tunnel, millhouse tui --computer"
```

### Task 7: Server down message and `S` starts the server

**Files:**
- Modify: `src/tui/input.rs` (`Action::StartServer`, key `S`, `KEYS` entry), `src/tui/actions.rs` (`Job::StartServer { computer: String }`, `DoneKind::Server`), `src/tui/client.rs` (`DoneKind::Server`), `src/tui/run.rs` (spawns the job through the board computer's `Runner`; reload after it), `src/tui/state.rs` (`starting: bool`), `src/tui/forms.rs` (`JumpCmd::StartServer`, command "start server"), `src/tui/view/board.rs`
- Test: `src/tui/actions/tests.rs`, `src/tui/view/tests.rs`, `src/tui/run.rs` tests

**Interfaces:**
- Consumes: `Runner::run`, `Outcome`, `mcp_admin::Detached` JSON (parsed back from stdout), the 15 s limit.
- Produces: `run::start_server(r: &Runner, c: &Computer) -> Result<String, String>` (runs `<millhouse> serve --detach`, 15 s; `Ok("started")`, `Ok("already running")`, or the reason; `NeedsKey` -> `ssh needs a key`; `NoProgram` -> `no millhouse server`).

- [ ] **Step 1: Write the failing tests.**
  - view: `server_down_says_not_running_on_the_computer_and_s` (`app.reachable = false`, `app.computer = "mini"`: board shows `server not running on mini  S start it` and not `retrying...`); `while_starting_it_says_starting_server`.
  - actions: `capital_s_queues_a_start_server_job_for_the_board_computer` (`ui.jobs == [Job::StartServer { computer: "mini" }]`, flash `starting server...`); `lowercase_s_does_nothing_outside_the_panel`; `start_server_in_the_jump_box_does_the_same`; `done_server_ok_triggers_a_reload_and_clears_starting`; `done_server_err_flashes_the_reason`.
  - run: `start_server_parses_started_already_running_and_failure` with a fake `millhouse` printing each JSON shape; `start_server_on_a_hung_host_gives_up_at_15s_limit` (limit injected as 400 ms in the test).
- [ ] **Step 2: Run to verify they fail.** `timeout -k 5 600 cargo test --lib tui::`. Expected: FAIL.
- [ ] **Step 3: Implement.** The board's reachable-false text is `server not running on <name>  S start it`; `S` does nothing while `starting` is set.
- [ ] **Step 4: Run to verify they pass.** `timeout -k 5 900 just check`. Expected: green.
- [ ] **Step 5: Commit.**

```bash
git add src/tui
git commit -m "TUI: server-down message and S starts the server in the background"
```

### Task 8: The MCP panel

**Files:**
- Create: `src/tui/mcp_panel.rs`, `src/tui/view/mcp.rs`
- Modify: `src/tui/mod.rs`, `src/tui/input.rs` (`Action::Mcp`, key `M`, `KEYS`), `src/tui/actions.rs` (`Overlay::Mcp(McpPanel)`, `Job::Mcp { computer, what }`, `DoneKind::Mcp`; mouse reaches the panel while it is open), `src/tui/actions/overlays.rs`, `src/tui/client.rs` (`Msg::McpStatus`, `Api::mcp_calls`), `src/tui/forms.rs` (`JumpCmd::Mcp`, command "mcp"), `src/tui/view.rs` (`Hit::McpBlock(usize)`, `Hit::McpKey(usize, char)`), `src/tui/view/overlay.rs`, `src/tui/run.rs` (refresh timer)
- Test: unit tests in `mcp_panel.rs`, `src/tui/actions/tests.rs`, `src/tui/view/tests.rs`, `tests/tui_computers.rs`

**Interfaces:**
- Consumes: `Runner`, `Outcome`, `Computer`, `mcp_admin::Status` shape, `Api::mcp_calls() -> Result<Vec<Value>, ApiErr>`, `theme::{DONE, FAILED, AMBER}`.
- Produces: `McpPanel { blocks: Vec<Block>, sel: usize, confirm: Option<Confirm> }`; `Block { name: String, ssh: Option<String>, state: BlockState, busy: bool, calls: Vec<Value> }`; `BlockState { Loading, Status(Value), Error(String), NoServer }`; `Confirm { Remove(usize), OshStop(usize) }`; `McpPanel::new(computers: &[Computer], board: &str) -> McpPanel` (the board's computer first, then the others in file order); `McpPanel::key(&mut self, k: KeyEvent) -> PanelOut` with `PanelOut { None, Close, Run(Job) }`; `McpPanel::click(&mut self, hit: &Hit) -> PanelOut`; `McpPanel::due(&self, now: Instant) -> Vec<usize>` (blocks to refresh: not busy, 5 s since the last read); `Job::Mcp { computer: String, what: McpWhat }`, `McpWhat { Status, Register, Remove, OshStart, OshStop, StartServer }`.

- [ ] **Step 1: Write the failing tests.**
  - panel unit: `board_computer_is_first`; `j_and_k_move_between_blocks_and_stop_at_the_ends`; `r_runs_register_for_the_selected_block`; `x_asks_first_and_y_runs_remove`; `x_then_n_runs_nothing`; `o_asks_first_then_stops_osh`; `s_starts_osh_without_asking`; `capital_s_starts_that_blocks_server`; `colon_is_not_special` (`:` returns `PanelOut::None`, does not open a jump box); `esc_closes`; `esc_while_asking_cancels_only_the_question`; `a_busy_block_ignores_keys_and_is_not_refreshed` (one command at a time per computer); `due_returns_a_block_every_5_seconds_and_not_before` (4.9 s no, 5 s yes); `after_an_action_the_status_is_read_again` (a finished `Register` queues `Status`).
  - view: `panel_shows_the_three_states_with_the_spec_colours` (`●` is `#9ece6a` for serving / registered / on, `#f7768e` for not running / off, `#ff9e64` for registered-but-elsewhere and for an error text; rendered into a buffer and the cell colours checked); `panel_shows_recent_calls_for_the_board_computer_only`; `panel_shows_helper_not_found_with_r_re_register` (`helper_ok == false`: amber, text `r re-register`); `no_millhouse_server_is_neutral_not_red` (`NoServer` uses the faint colour, text `no millhouse server`); `panel_fits_80x24_and_keeps_the_selected_block_visible` with six computers; `panel_hit_map_has_block_and_key_label_hits`.
  - actions: `m_opens_the_panel_and_esc_closes_it`; `mcp_in_the_jump_box_opens_it`; `clicking_a_key_label_runs_that_key` (click on `Hit::McpKey(1, 'r')` runs register for block 1); `clicking_a_block_selects_it`.
  - tests/tui_computers.rs (fake ssh and fake `millhouse`, `claude`, `osh` scripts): `status_for_two_computers_one_hanging_does_not_block_the_other` (limit shortened by injection to 500 ms: the answering block is `Status`, the hung one `Error("did not answer in time")`); `a_computer_needing_a_key_shows_ssh_needs_a_key`; `register_remove_osh_start_and_stop_use_the_right_commands_and_limits` (fake `millhouse` logs argv: `mcp add`, `mcp remove`, and `osh mcp start --yes` / `osh mcp stop --yes` through the right program name from the entry; the 20 s limit constant is passed); `no_token_in_any_recorded_argv`.
- [ ] **Step 2: Run to verify they fail.** `timeout -k 5 600 cargo test --lib tui:: --test tui_computers`. Expected: unresolved imports.
- [ ] **Step 3: Implement.** Every job runs `Runner::run` with the Global Constraints limits; `status` for one block runs `<millhouse> mcp status --json --claude <p> --osh <p>`; after it, for the board's computer only, `Api::mcp_calls()` (through the board's connection). A reply that does not parse is `Error("unexpected answer from mcp status")`. `osh mcp start|stop --yes` are run with the entry's `osh` program directly, not through `millhouse`. The 5 s refresh is driven by the loop's existing tick (`McpPanel::due`). `view/mcp.rs` draws the spec's box (title `mcp`, `esc` at the right of the top border, one block per computer), call times as UTC `HH:MM:SS`; when blocks do not fit, lines scroll so that the selected block is visible. `overlay::draw` returns the panel's `HitMap` for the loop to use as `hits` while it is open.
- [ ] **Step 4: Run to verify they pass.** `timeout -k 5 900 just check`. Expected: green.
- [ ] **Step 5: Commit.**

```bash
git add src/tui tests/tui_computers.rs
git commit -m "TUI: MCP panel with per-computer status, register, osh start and stop"
```

### Task 9: README and manual check on this Mac

**Files:**
- Modify: `README.md` ("Token and Claude", "Terminal app", "Task runner" sections; API list if any), `justfile` header comment if it lists commands
- Test: the manual check below (no source change expected)

**Interfaces:**
- Consumes: everything above.

- [ ] **Step 1: Update `README.md`.** "Token and Claude": `just mcp-add` and `millhouse mcp add` register Claude with `headersHelper` = `millhouse mcp headers --home <home>` (the absolute path of the binary, no checkout needed on a computer); older registrations that use `scripts/mcp-headers.sh` keep working; `millhouse mcp status --json`, `millhouse mcp remove`, `millhouse serve --detach` (log in `<home>/serve.log`, no token in it). "Terminal app": `:q`/`:wq`/`:q!`/`:qa`/`:qa!`/`:wqa`/`:x` + Enter quit (`Q` too); `S` starts the board computer's server; `M` panel keys (`j/k r x s o S esc`) and what each block shows; `computers.toml` format with the three optional program names; `millhouse tui --computer <name>`; recent calls (last 50, in memory, `GET /api/mcp/calls`); "no millhouse server" for a computer without one; the ssh flags and that no password prompt can hang the app (`ssh needs a key`). "Task runner": `mcp-add`/`mcp-remove` now call the binary.
- [ ] **Step 2: Gate.** `timeout -k 5 900 just check`. Expected: green.
- [ ] **Step 3: Manual check, this Mac only, temporary home, fakes for `claude` and `osh`.** The agent runs it; no ssh to any host. In a scratch directory create `home/` (0700), `tickets/`, `web/index.html`, `bin/claude` and `bin/osh` (fake scripts: `claude mcp get millhouse` prints `No MCP server named millhouse found` until `claude mcp add-json` has been called, then prints a `URL:` line for this port; `osh mcp status` prints `MCP server: on, listening on 127.0.0.1:17800, 0 clients`), and a `home/config.toml` with a free port and `web_dir`. Then with `export MILLHOUSE_HOME=<scratch>/home PATH=<scratch>/bin:$PATH`:
  - `timeout -k 5 20 target/release/millhouse mcp status --json` -> `server.running` false, `claude.registered` false.
  - `timeout -k 5 20 target/release/millhouse serve --detach` -> `{"started":true,...}`; repeat -> `already running`; `grep -c "$(cat $MILLHOUSE_HOME/token)" $MILLHOUSE_HOME/serve.log` -> 0.
  - `mcp add`, then `mcp status --json` -> `registered` true, `points_here` true, `helper_ok` true; `mcp headers` prints one `Authorization` line (do not paste it anywhere); `mcp remove`.
  - The app: start a private tmux server (`tmux -L mh-plan-check new-session -d -x 120 -y 40 ...` running `millhouse tui` under `timeout -k 5 120`), look only at its own pane by the pane id it prints, send `M`, capture the pane (`tmux -L mh-plan-check capture-pane -p`) and check `claude not registered`, `r`, capture again for `registered`; `Esc`; `:` `q` Enter and confirm the process ended. Stop the detached server by its pid from the `started` JSON (`kill`, then confirm with `ps`), `tmux -L mh-plan-check kill-server`, and delete the scratch directory.
  - Finish with `ps -axo pid,etime,command | grep -E 'sleep|until |while |tail -f|watch ' | grep -v grep`, `ps -axo pid,command | grep -E 'millhouse|ssh|tmux -L' | grep -v grep` and `jobs`; report what was found and killed.
- [ ] **Step 4: Owner's check (listed, not run by the agent).** With Remote Login on and `ssh localhost` working with a key: add `[[computers]] name = "local-ssh", ssh = "localhost"` to the real `<home>/computers.toml`; `millhouse tui` then `M` shows a second block; `millhouse tui --computer local-ssh` shows the same board through the tunnel; `S` on a stopped server starts it; `:q` quits; `claude mcp get millhouse` agrees with the `M` panel after `r`.
- [ ] **Step 5: Commit.**

```bash
git add README.md justfile
git commit -m "Docs: terminal app quit, server start, MCP panel, computers"
```

---

## Self-review (run 2026-11-23)

1. **Spec coverage.** Vim quit (Task 5); commands `serve --detach`, `mcp status/add/remove/headers` (2, 3, 4); `justfile` calls them (3); computers file and `Runner` (6); board on another computer, tunnel, token in memory (6); server down message and `S` (7); recorder and `/api/mcp/calls` (1); panel, keys, colours, 5 s refresh, mouse (8); item 8 "no millhouse server" (6, 8); Builder-check 1 (port from config even when down, token re-read after 401: 2, 6), 2 (recorder passed into `TicketTools::new`, id from `create_ticket`'s result: 1), 3 (read only: 6), 4 (`current_exe()`, `helper_ok`, old script kept: 2, 3), 5 (`claude mcp get` only: 2), 6 (authenticated `GET /api/computers`: 2, 4), 7 (`--claude`, `--osh`: 2, 8), 8 (`S` outside vs inside the panel: 7, 8). Owner checks: Task 9 step 4. No gap.
2. **Step scan.** Each test step names its tests and the assertions that matter; code steps give signatures and files; no "TBD". Bodies are left to the implementer except the two algorithms the signatures do not fix (`detach` waiting rule, the 401 re-read).
3. **Type consistency.** `Runner`, `Outcome`, `Computer`, `Detached`, `McpCalls`, `Call`, `Status`, `Job::StartServer`, `Job::Mcp`, `DoneKind::Server`/`Mcp`, `Msg::McpStatus` are each defined once (Tasks 1, 2, 4, 6, 7, 8) and used with the same names later. `run_jump` changes to `&mut Ui` in Task 5 and keeps it.
4. **Review Focus.** Five lines, each with its test in the named task.
5. **Proportion.** Spec is about 230 lines; this plan is longer because it adds test names, interfaces and decisions per task, with no function bodies.
