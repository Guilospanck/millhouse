# GitHub token setup Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** When GitHub refuses or lacks a project's token, millhouse says so, opens the pre-filled token page, takes the token in a hidden field, stores it in osh, re-grants a running sandbox and queues the tickets again.

**Architecture:** One osh secret per repo (osh's naming). The runner tags a blocked ticket with `blocked_kind = "github_token"` when a shell step's tail or a `sandbox_apply` refusal says the token failed. A new server module checks a pasted token against GitHub, pipes it into `osh mcp secret set`, calls osh's `sandbox_repo_grant` and re-queues. The terminal app and the web drawer show one dialog that posts to that route.

**Tech Stack:** Rust (axum 0.8.9, reqwest 0.13, ratatui 0.30), Svelte 5, osh CLI + MCP.

**Spec:** `docs/superpowers/specs/2026-11-27-github-token-setup-design.md` (approved 2026-11-27).

## Global Constraints

- Secret name per repo, osh's `suggested_var` rule: repo name upper-cased, every non-alphanumeric as `_`, a leading digit prefixed with `R_`, then `_GITHUB_TOKEN` (`millhouse` → `MILLHOUSE_GITHUB_TOKEN`, `my-app.v2` → `MY_APP_V2_GITHUB_TOKEN`, `3d` → `R_3D_GITHUB_TOKEN`). Port osh's own test cases (oh-my-openshell `tui/core/src/ghrepo.rs:1283-1293`).
- No fallback: `ContextConfig.token_env_var` is removed; a config that still sets `token_env_var` loads, the key is ignored, and one warning is printed at load.
- A token is never on a command line, in env, a log, a ticket comment, the event file, the clipboard, or an HTTP response. It reaches osh only through `osh mcp secret set <NAME>`'s stdin.
- Token check: `GET https://api.github.com/repos/<owner>/<repo>` with `Authorization: Bearer <token>`, 10 s; 200 ok; 401 → `GitHub says the token is wrong or expired`; 404 → `the token cannot see <owner>/<repo>: pick it under Repository access`; else the HTTP status text.
- Token link (osh's format, URL-encoded, name ≤ 40 chars): `https://github.com/settings/personal-access-tokens/new?name=<name>&description=<desc>&target_name=<owner>&expires_in=30&contents=write&pull_requests=write&workflows=write`, name `millhouse <repo>` (cut to 40).
- Expiry: assumed 30 days after `stored_at`; warn from 7 days before; never block on it.
- The dialog never opens on its own while the owner is in the agent's session (`App.in_session`).
- Tests between tasks (owner's rule): targeted tests only; `just check` once at the end (Task 6).
- github.com only.

## Review Focus

1. A pasted token with a trailing newline or spaces (copy from a browser) is trimmed before the check and the store. Task 3.
2. A token that cannot see the repo (fine-grained token without the repo selected) gets the 404 message and is not stored. Task 3.
3. Two tickets of one project blocked on the token: one store queues both, and a ticket of another project stays blocked. Task 3.
4. `osh mcp secret set` hangs or fails: the route answers within its limit with the step that failed, and the ticket stays blocked. Task 3.
5. A ticket blocked for another reason whose text happens to contain "token" is not tagged `github_token` (the detector matches git's exact lines only). Task 2.

---

### Task 1: One secret per repo

**Files:** `src/gh.rs` (new `pub fn repo_secret(repo: &str) -> String`), `src/config.rs` (remove `token_env_var`, ignore-with-warning), `src/runner.rs` (`sandbox_spec` ~:2770 uses `repo_secret` of the project's repo), `src/setup.rs` (`check_secrets` ~:533 checks one secret per known project), README, tests in those files.

**Interfaces:** Produces `gh::repo_secret(repo: &str) -> String` (repo = the GitHub repo name from `github_slug`). Consumes `gh::github_slug(url) -> Option<(owner, repo)>`.

- [ ] Tests: `repo_secret_follows_osh` (the three cases above plus osh's), `old_token_env_var_is_ignored_with_a_warning` (config with `token_env_var = "X"` parses; warning text returned/collected), `sandbox_spec_names_the_repo_secret` (`repo.env_var == "MILLHOUSE_GITHUB_TOKEN"` for `https://github.com/Guilospanck/millhouse.git`), `setup_checks_each_projects_secret` (FakeShell: `secret list` lacks one project's name → that name is asked for).
- [ ] Run: `timeout -k 5 180 cargo test --lib -- gh:: config:: setup::` and `timeout -k 5 180 cargo test --test runner sandbox_spec`
- [ ] Commit: `feat: one GitHub token secret per repo`

### Task 2: Tag token failures on the blocked ticket

**Files:** `src/github_token.rs` (new module, detection part), `src/ticket.rs` (`Ticket.blocked_kind: Option<String>`, serde default, skip if none), `src/store.rs` (set it with the blocked status, clear it on any other status), `src/runner.rs` (`End::Blocked` carries an optional kind; `judge_job` ~:5270 and the `sandbox_apply` refusal path ~:3085 tag it), `src/mcp.rs` (`show_blocked` adds `kind` and, for `github_token`, the line `set the GitHub token in millhouse (t on the ticket, or the ticket's page on the web)`), `src/tui/view.rs` (`blocked_hint`: `t: set the GitHub token`), tests.

**Interfaces:**
- Produces `pub const GITHUB_TOKEN_KIND: &str = "github_token";`, `pub fn github_auth_failed(tail: &str) -> bool`, `pub fn token_missing_refusal(msg: &str) -> bool` (osh's refusal that names a missing repo env var — read osh's exact refusal text in oh-my-openshell `tui/core/src/mcp.rs` and match that), `Ticket.blocked_kind`.
- Detector lines (exact substrings): `Authentication failed for 'https://github.com/`, `remote: Invalid username or token`, `Password authentication is not supported for Git operations`, `could not read Username for 'https://github.com'`, and `The requested URL returned error: 403` only when the same tail contains `https://github.com/`.
- Reason text: `GitHub refused the token for <owner>/<repo>` (or `no GitHub token for <owner>/<repo>` for the refusal), a newline, then the matching git line.

- [ ] Tests: `detects_gits_auth_lines` (each line → true), `other_failures_are_not_token_failures` (a reason with "token" in other words, a 500, a network error → false), `refusal_naming_the_env_var_is_a_token_refusal`, `blocked_kind_round_trips_and_clears` (store: block with kind → field set; set to queued → None; an old ticket file without the field loads), `prepare_auth_failure_blocks_with_the_kind` (runner fake osh: prepare tail with the git line → blocked, kind set, reason as above), `show_blocked_names_the_kind`.
- [ ] Run: `timeout -k 5 180 cargo test --lib -- github_token ticket:: store:: mcp:: view::` and `timeout -k 5 180 cargo test --test runner token`
- [ ] Commit: `feat: tag a blocked ticket whose GitHub token failed`

### Task 3: Store a token (server)

**Files:** `src/github_token.rs` (store part), `src/osh.rs` (`OshClient::repo_grant`), `src/http.rs` (route + projects JSON), `src/runner.rs` (re-queue the project's `github_token` tickets), `tests/api.rs`, tests in the module.

**Interfaces:**
- `pub fn token_link(owner: &str, repo: &str) -> String` (the link above).
- `pub trait TokenStore { fn set(&self, name: &str, token: &str) -> Result<(), String>; fn names(&self) -> Result<Vec<String>, String>; }` with `OshSecrets` (spawns `osh mcp secret set <name>`, writes the token to stdin then closes it, 10 s hard limit via the existing `exec` helpers; `names` = `osh mcp secret list`) and a fake.
- `pub trait TokenCheck { async fn check(&self, owner: &str, repo: &str, token: &str) -> Result<(), String>; }` with the reqwest GitHub check above and a fake.
- `OshClient::repo_grant(&self, sandbox: &str, url: &str, env_var: &str) -> Result<(), OshError>` → MCP `sandbox_repo_grant {name, repo: {url, env_var}}`; "no such sandbox" counts as Ok (the next `sandbox_apply` uses the secret).
- `<home>/github-tokens.toml`: `[[token]] project, secret, stored_at` (RFC 3339), written 0600; `pub fn days_left(stored_at, now) -> i64` (30 − days since).
- Route `POST /api/projects/{name}/github-token` (bearer, body limit 4 KiB, `{"token": "…"}`): trim the token; 400 if empty; check → store → confirm via `names()` → record `stored_at` → `repo_grant` on the project's sandbox → re-queue every ticket of that project with `blocked_kind == "github_token"`. Reply 200 `{"queued": [ids]}`; errors `{"error": "<step>: <why>"}` with 400 (bad/empty token, check failed), 404 unknown project, 502 (osh store or grant failed). Never echo the token; do not log the body.
- `GET /api/projects` items gain `github_token: {"link": <token_link>, "days_left": <i64 or null>}` (null when no `stored_at` is recorded).

- [ ] Tests: `token_link_matches_osh_format`, `days_left_counts_down_from_30`, `store_pipes_the_token_on_stdin_not_argv` (OshSecrets against a fake `osh` script on PATH in a temp dir that records argv and stdin: argv has no token, stdin equals the token), and in tests/api.rs: `github_token_route_stores_grants_and_requeues` (fakes; two `github_token` tickets of the project queued, one of another project untouched), `github_token_route_trims_and_rejects_empty`, `github_token_route_404_message_when_the_token_cannot_see_the_repo`, `github_token_route_reports_a_hung_store` (fake store returning the timeout error → 502 with `store:`; ticket still blocked), `projects_list_has_the_token_link_and_days_left`.
- [ ] Run: `timeout -k 5 180 cargo test --lib -- github_token osh::` and `timeout -k 5 180 cargo test --test api github_token projects_list`
- [ ] Commit: `feat: store a GitHub token through the server and re-queue the project`

### Task 4: The dialog in the terminal app

**Files:** `src/tui/token_box.rs` (new: state + masked field), `src/tui/actions.rs` (`Overlay::Token(TokenBox)`, keys, auto-open), `src/tui/view/overlay.rs` (draw), `src/tui/client.rs` (`Api::store_github_token`, projects' `github_token`), `src/tui/input.rs` (`t` on a `github_token` blocked ticket → `Action::TokenDialog`), `src/tui/view/board.rs` / `left.rs` (`🔑 token` mark; `⚠ token expires in N days` when `days_left <= 7`), tests.

**Interfaces:** Consumes the route and `github_token {link, days_left}` from Task 3, `Ticket.blocked_kind` from Task 2.
- `TokenBox { project, owner_repo, why: TokenWhy {Refused, Missing, Expiring(i64)}, field: Masked, state: Idle | Checking | Failed(String) }`; `Masked` stores the text, draws `•` per char, takes typed chars and bracketed paste, `esc` cancels and zeroes it, enter submits.
- Copy (exact): title `GitHub token for <owner>/<repo>`; steps `1. o: open GitHub's page (filled in: 30 days, Contents, Pull requests and Workflows read and write)`, `2. under Repository access pick Only select repositories and choose <owner>/<repo>`, `3. create it and copy it`, `4. paste it here and press enter`; results `checking the token…`, `token stored · ticket queued`.
- `o` runs `open <link>` (macOS) off the UI loop; elsewhere flashes the link.
- Auto-open once per ticket when the followed or selected ticket becomes `github_token` and `!app.in_session`; a second project's box waits until the first closes.

- [ ] Tests: `masked_field_never_draws_the_text` (render: buffer has no token chars, has `•`), `esc_zeroes_and_closes`, `enter_posts_and_shows_success` (fake api), `failure_keeps_the_box_with_the_reason_and_an_empty_field`, `auto_opens_once_and_not_in_session`, `t_opens_the_box_on_a_token_ticket_and_the_shell_elsewhere`, `board_marks_token_tickets_and_expiring_projects`.
- [ ] Run: `timeout -k 5 180 cargo test --lib -- token_box actions:: view:: input::`
- [ ] Commit: `feat: GitHub token dialog in the terminal app`

### Task 5: The dialog on the web page

**Files:** `web/src/lib/api.ts` (`storeGithubToken(project, token)`), `web/src/lib/token-box.ts` + `.test.ts` (pure copy/state helpers), `web/src/lib/TokenBox.svelte`, `web/src/lib/TicketDrawer.svelte` (show it for a `github_token` ticket), `web/src/lib/types.ts` (`blocked_kind?: string | null`, project `github_token`).

- Same steps copy as Task 4; link button `target="_blank" rel="noopener noreferrer"`; `<input type="password" autocomplete="off">`; Save → result lines as Task 4; the field is cleared after any submit.
- [ ] Tests (vitest): `steps copy matches the terminal app`, `storeGithubToken posts the trimmed token with the bearer and returns queued ids`, `error text is shown without the token`.
- [ ] Run: `pnpm --dir web check && pnpm --dir web exec vitest run src/lib/token-box.test.ts && pnpm --dir web build`
- [ ] Commit: `feat(web): GitHub token dialog on the ticket page`

### Task 6: Docs and full check

- [ ] README: per-repo tokens (secret naming), the dialog in both clients, the route, expiry reminder; remove `token_env_var` from the config docs. `docs/manual-checks/github-token.md`: (1) delete the sandbox and secret, run a ticket → dialog opens; (2) `o` opens the pre-filled page; (3) a token without the repo selected → the 404 message; (4) a good token → ticket queued and clones; (5) a running sandbox gets a new token without restarting the agent; (6) the web drawer does the same.
- [ ] Run (controller): `timeout -k 5 900 just check` — Expected: PASS.
- [ ] Commit: `docs: GitHub token setup`
