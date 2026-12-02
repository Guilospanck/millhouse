# `millhouse stop` and `millhouse reset` — design

Date: 2026-12-02. Status: approved by the owner 2026-12-02.

## Intent

The owner lost every ticket when macOS emptied `/tmp` (their `tickets_dir`), and found there is
no way to stop the server or start over. They want a `stop` command and a `reset` command that
stops the server, wipes millhouse's data back to an empty board, and starts the server again.
While there, dead code, copy, text and functionality are removed.

## Decisions (owner)

- Reset scope: **millhouse data, keep config**. Deleted: the ticket files in `tickets_dir`, and
  in `<home>`: `projects/`, `runs/`, `runner-state.json`, `usage.json`, `tui.toml`,
  `github-tokens.toml`, `serve.log`. Kept: `config.toml`, the API `token`, `playbooks/`,
  `osh-token`, `osh-sync-cwd/`, `shares/`. Not touched: sandboxes and their tmux sessions, osh
  secrets, the MCP registration in Claude Code, anything on GitHub.
- Reset stops the server first and starts it again at the end (`serve --detach`).
- Both commands tell the owner that agents running in osh keep running (their sandboxes and
  tmux sessions are not stopped).
- Dead code / copy / text / functionality found on the way is removed.

## Design

### `millhouse stop`

1. A new authenticated route `POST /api/shutdown` (bearer token, like the rest of `/api`) answers
   202 and makes the server shut down gracefully (axum graceful shutdown: stop accepting, let
   in-flight requests finish, release `serve.lock`). The runner's background work stops with the
   process; sandboxes and tmux sessions are not touched.
2. `serve` writes its process id into `serve.lock` (the lock file's contents) after taking the lock.
3. `millhouse stop`: if no server holds the lock → prints `not running` (exit 0). Else POST
   `/api/shutdown` with the token from `<home>/token`; wait up to 10 s for the lock to be free.
   Still held → SIGTERM the pid read from `serve.lock`; 5 s more → SIGKILL; then report. Prints
   `stopped` (or `stopped (forced)`), then the note: `agents running in osh keep running (their
   sandboxes and tmux sessions were not stopped)`. Exit 0 when the server is gone, 1 otherwise
   with the reason.

### `millhouse reset`

1. Lists every path it will delete (only those that exist) and the kept ones, plus the osh note,
   then asks `type reset to continue:` (stdin a terminal). `--yes` skips the question; without a
   terminal and without `--yes` it refuses.
2. Runs `stop` (same code). If the server cannot be stopped, it aborts before deleting anything.
3. Deletes the listed paths. In `tickets_dir` it removes only ticket files and millhouse's own
   folders there (whatever the store writes), never the folder itself or unknown files; it
   refuses a `tickets_dir` that is `/`, the home folder or not a directory.
4. Starts the server again (`serve --detach`) and prints its JSON line, then the osh note again.
5. When `tickets_dir` is under `/tmp` or `/private/tmp`, it prints a warning that macOS empties
   that folder and suggests a persistent one (it does not change the config).

### Dead code and copy sweep

A focused pass over the CLI help, README and terminal-app/web copy for things that no longer
exist (e.g. `follow`'s help still says "what `L` opens in tmux"), API routes and client functions
nothing calls, and unused helpers. Each removal is listed in the report with why it is dead.
Nothing user-visible that still works is removed.

## Left to the builder

- How the shutdown signal reaches axum's graceful shutdown (a `tokio::sync::Notify` or watch
  channel in the app state).
- Exact list of ticket-store files and folders inside `tickets_dir`.
