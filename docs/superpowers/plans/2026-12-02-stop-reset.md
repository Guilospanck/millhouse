# `stop`, `reset` and a dead-code sweep — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `millhouse stop` stops the server cleanly; `millhouse reset` stops it, wipes millhouse's data (keeping config) and starts it again; dead code and stale copy go.

**Architecture:** An authenticated `POST /api/shutdown` triggers axum's graceful shutdown; `serve` records its pid in `serve.lock` as a fallback for a hung server. `reset` reuses `stop`, deletes a fixed list of paths and calls the existing `serve --detach`.

**Tech Stack:** Rust (clap, axum 0.8.9, tokio, libc).

**Spec:** `docs/superpowers/specs/2026-12-02-stop-reset-design.md` (approved 2026-12-02).

## Global Constraints

- The osh note, exact: `agents running in osh keep running (their sandboxes and tmux sessions were not stopped)`. Printed by `stop` and `reset` (and in their `--help`).
- Reset deletes only: ticket files and the store's own folders in `tickets_dir`; `<home>/projects/`, `runs/`, `runner-state.json`, `usage.json`, `tui.toml`, `github-tokens.toml`, `serve.log`. It keeps everything else.
- Stop waits 10 s after the shutdown request, then SIGTERM, then 5 s, then SIGKILL.
- Reset asks `type reset to continue:`; `--yes` skips; no terminal and no `--yes` → refuse (exit 2).
- Tests never touch the owner's real home, server or tmux (temp homes, test servers on free ports).
- Owner's rule: targeted tests per task; `just check` once at the end (Task 4).

## Review Focus

1. `stop` when no server runs: `not running`, exit 0, nothing else happens. Task 1.
2. `stop` against a server that ignores the request (hung): it is killed within ~15 s and the lock is free. Task 1.
3. `reset` with a `tickets_dir` holding a non-ticket file (e.g. `notes.txt`): that file survives. Task 2.
4. `reset` when the server cannot be stopped: nothing is deleted. Task 2.
5. `reset` while a ticket is working: the sandbox and its tmux session are untouched; the osh note is printed. Task 2.

---

### Task 1: `millhouse stop`

**Files:** `src/main.rs` (subcommand), `src/http.rs` (route, shutdown handle in state), `src/config.rs` (`lock_serve` writes the pid; `fn serve_pid(home) -> Option<i32>`; `fn server_running(home) -> bool` via a try-lock), new `src/stop.rs` (`pub fn stop(home: &Path, wait: Duration, kill_after: Duration) -> io::Result<Stopped>`; `pub enum Stopped { NotRunning, Stopped, Forced }`), tests.

- [ ] Tests: `shutdown_route_needs_the_token_and_stops_the_server` (tests/api.rs or a real-port test like tests/tui_client.rs), `stop_when_nothing_runs_says_not_running`, `stop_kills_a_server_that_ignores_the_request` (a child process holding the lock and ignoring SIGTERM... use a helper binary or `sh -c` that holds an flock and traps TERM; assert Forced), `serve_lock_holds_the_pid`.
- [ ] Run: `timeout -k 5 180 cargo test --lib -- stop config::` and the http test file you used.
- [ ] Commit: `feat: millhouse stop`

### Task 2: `millhouse reset`

**Files:** `src/main.rs`, new `src/reset.rs` (`pub fn plan(home: &Path, tickets_dir: &Path) -> ResetPlan { delete: Vec<PathBuf>, keep: Vec<PathBuf>, tmp_warning: bool }`, `pub fn run(plan, ...)`), README, tests.

- [ ] Tests: `plan_lists_only_existing_paths_and_keeps_config`, `tickets_dir_keeps_unknown_files` (Review Focus 3), `refuses_root_home_and_non_dirs`, `nothing_is_deleted_when_stop_fails` (Review Focus 4), `no_terminal_and_no_yes_refuses`, `tmp_tickets_dir_warns`, `the_osh_note_is_printed`.
- [ ] Run: `timeout -k 5 180 cargo test --lib -- reset`
- [ ] Commit: `feat: millhouse reset`

### Task 3: Dead code and copy sweep

**Files:** whatever the sweep finds (CLI help in src/main.rs — `follow` still says "what `L` opens in tmux"; README; src/tui and web copy; API routes and client functions with no callers; unused helpers and dependencies).

- [ ] Find candidates with `cargo clippy`, `grep` for removed features (`L` split, `F` feed split, `claude | steps`, `message box`, `transcript` in the live part, `MAX_PANES`, `MAX_STREAMS`, `MAX_TERMINALS`, `token_env_var`, `inbox`, `stream-json`, `--max-turns`, `result.json`), routes nothing calls (check the TUI client, the web `api.ts`, MCP tools and tests), and `cargo machete`-style unused dependencies (by reading Cargo.toml and grepping uses).
- [ ] Remove each confirmed dead item; list every removal with its proof (no callers / feature removed in commit X) in the report. Do not remove anything that still works for the owner.
- [ ] Run: `timeout -k 5 300 cargo test --lib`, `pnpm --dir web check`, clippy (the controller allows the full lib run here because removals cross modules).
- [ ] Commit: `chore: remove dead code and stale copy`

### Task 4: Full check (controller)

- [ ] `timeout -k 5 900 just check` — Expected: PASS.
