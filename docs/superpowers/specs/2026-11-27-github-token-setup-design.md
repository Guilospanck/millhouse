# GitHub token setup that just works — design

Date: 2026-11-27. Status: approved by the owner 2026-11-27.

## Intent

A ticket's `prepare` step failed with `remote: Invalid username or token … Authentication failed
for 'https://github.com/<owner>/<repo>.git'`. The cause was right (the owner had deleted the
project's sandbox and provider, and the osh secret still held an expired token), but millhouse
only showed git's raw text and "fix the cause, then q to queue it again". The owner had to know
about osh secrets, providers and the token page.

The owner wants millhouse to **just work**: notice that GitHub refused the token, explain it,
open the page that creates a new token, take the token in a hidden field, store it, and carry on
with the ticket, without the owner typing any command.

## Goals

- Detect a refused or missing GitHub token, both when a step fails on it and before a run starts.
- One dialog, in the terminal app and on the web page, that explains, opens the pre-filled token
  page and takes the token hidden.
- Store the token in osh and give a running sandbox access at once, then queue the ticket again.
- One token per repo (owner's decision): the narrowest access, named for the repo.
- Warn before a token expires, with the same dialog.

## Non-goals

- millhouse reading, holding or logging a token beyond passing it to osh once.
- Other forges (GitLab, Bitbucket, Forgejo). GitHub on `github.com` only, as today.
- Tokens for the agent's own `git push` failures inside the Claude session (the agent reports
  them with `step_stuck`); only millhouse's own shell steps (`prepare`, `run`, `after`) are
  classified. My call; the session can use the same dialog later.

## Anti-goals

- A token on a command line, in a log, in a ticket comment, in the event file, in the clipboard
  (millhouse never puts it there), or in any HTTP response.
- A dialog that pops over the owner's typing in the agent's session.
- Recreating a running sandbox (and so killing a live agent) to change its token.

## Approaches considered

- **A. The server runs the flow (chosen).** The runner classifies the failure and checks before
  runs; the terminal app and the web show one dialog; the token goes to a server route that pipes
  it into `osh mcp secret set` and calls osh's `sandbox_repo_grant`; the ticket is queued again.
  Works for remote computers (the server runs next to osh) and in the web page.
- B. The terminal app suspends itself and runs osh's own hidden prompt, as `millhouse setup`
  does. Less code, but no web, no remote computers, and a separate step to re-attach a surviving
  sandbox.
- C. Show the osh command and link only. Not "just works".

## Design

### 1. Token per repo

- Secret name per project: osh's rule `suggested_var` (oh-my-openshell
  `tui/core/src/ghrepo.rs:493`): the repo name upper-cased, non-alphanumerics as `_`, a leading
  digit prefixed with `R_`, then `_GITHUB_TOKEN` (`millhouse` → `MILLHOUSE_GITHUB_TOKEN`,
  `my-app.v2` → `MY_APP_V2_GITHUB_TOKEN`). Millhouse ports the rule with its test cases.
- `Runner::sandbox_spec` sends `repo.env_var = <project's secret name>` instead of the context's
  `token_env_var`.
- No fallback (owner's decision 2026-11-27): the context's `token_env_var` is removed from the
  config (an old config file that still sets it is accepted and the key ignored, with one warning
  at load), and `millhouse setup` checks the per-repo secrets instead of the context one. A
  project with no stored token gets the dialog on its first run.

### 2. Detecting a token problem

- **After a step fails:** a new pure fn `github_auth_failed(tail: &str) -> bool` over the failed
  shell step's output tail matches git's messages: `Authentication failed for 'https://github.com/`,
  `remote: Invalid username or token`, `Password authentication is not supported for Git operations`,
  `could not read Username for 'https://github.com'`, and a `The requested URL returned error: 403`
  on a github.com URL. A match blocks the ticket with the reason kind `github_token` (below).
- **Before a run:** when `sandbox_apply` is refused because the repo token is missing (osh's
  refusal names the env var), the ticket blocks with `github_token` before cloning (see §6 for
  why millhouse does not pre-check `secret list`).
- **Expiry:** when millhouse stores a token it records `{project, secret, stored_at}` in its home
  (`<home>/github-tokens.toml`, no value). 30 days after `stored_at` is the assumed expiry (osh's
  link pre-fills 30 days; the owner may pick another date on GitHub, so this is a reminder, not a
  block). From 7 days before, the board shows `⚠ token expires in N days` on the project, and the
  `t`-for-token key (below) opens the dialog. Never blocks on its own; a real refusal still does.
- **Kind on the ticket:** a blocked ticket gains `blocked_kind: Option<String>` (stored with the
  reason; old tickets read `None`), set to `"github_token"` here, so the clients do not match
  reason text. The reason text stays readable: `GitHub refused the token for <owner>/<repo>`
  (or `no GitHub token for <owner>/<repo>`), followed by the git line.

### 3. The dialog

- **Terminal app:** an overlay `TokenBox` for one project:
  - Title `GitHub token for <owner>/<repo>`; one line why (refused / missing / expires in N days).
  - Steps, short: 1. press `o` to open GitHub's page (pre-filled: name `millhouse <repo>`,
    30 days, Contents, Pull requests and Workflows read and write); 2. under Repository access
    pick **Only select repositories** and choose `<owner>/<repo>`; 3. create it and copy it;
    4. paste it here and press enter.
  - A masked field: shows `•` per character, never the text; paste (bracketed) fills it; `esc`
    cancels and clears it from memory; enter submits.
  - `o` opens the link with macOS `open` (the only platform millhouse runs the terminal app on
    today; elsewhere it flashes the link and copies nothing).
  - Opens by itself, once, when the followed or selected ticket becomes blocked with
    `github_token` and the owner is not in the agent's session (anti-goal); otherwise the ticket's
    blocked box says `t: set the GitHub token` and `t` on that ticket opens it (on a blocked
    `github_token` ticket `t` means token, not shell — my call; elsewhere `t` stays shell).
  - After submit: `checking the token…`, then on success `token stored · ticket queued`, on
    failure the reason in the box (the field is cleared, the box stays open).
- **Web page:** the ticket drawer shows the same box for a `github_token` ticket: the steps, a
  link button to the page (`target=_blank`, `rel=noopener`), a `type=password` field with
  `autocomplete=off`, and Save. Same results.

### 4. Storing the token

- Route `POST /api/projects/{name}/github-token` (bearer), body `{"token": "<value>"}`, limit
  4 KiB. The value is never logged; the request body is not kept.
- Steps on the server:
  1. Check the token with a read-only GitHub call `GET https://api.github.com/repos/<owner>/<repo>`
     with `Authorization: Bearer` (reqwest, 10 s): 200 → go on; 401 → "GitHub says the token is
     wrong or expired"; 404 → "the token cannot see <owner>/<repo>: pick it under Repository
     access"; other → the status text. This mirrors osh's own check.
  2. Store: spawn `osh mcp secret set <secret>` with the token written to its stdin (never argv,
     never env), 10 s limit, then confirm with `osh mcp secret list`.
  3. Record `stored_at` in `<home>/github-tokens.toml`.
  4. If the project's sandbox exists, call osh's MCP `sandbox_repo_grant {name: <sandbox>,
     repo: {url, env_var: <secret>}}` so it takes the new token now (no recreation). If it does
     not exist, the next run's `sandbox_apply` uses the secret.
  5. Queue again every ticket of the project blocked with `github_token`.
- Reply 200 `{"queued": ["T-0009", …]}`; errors 400/409/502 with `{"error": …}` naming the step
  that failed (check, store, grant), never the token.
- The terminal app and the web page send the token only to this route. In the terminal app the
  field's `String` is overwritten with zeros and dropped after sending (best effort).

### 5. Where else it shows

- The board card of a `github_token` ticket shows `🔑 token` in place of the plain blocked mark;
  the left list's project row shows the expiry warning.
- MCP `show_blocked` names the kind so an agent can tell the owner "set the GitHub token in
  millhouse (t on the ticket)"; no MCP tool takes a token (anti-goal).
- `millhouse setup` gains the per-repo secret check for each project with the same steps, using
  osh's hidden prompt as today (it runs in the owner's terminal).

### 6. Answers to the builder check (my calls unless noted)

- **One grant call, no revoke.** osh names the repo provider after the sandbox and the repo
  (`github-<sandbox>-<repo>`), not after the secret, so `sandbox_repo_grant` with the new secret
  renews that provider's token in place (checked in osh). A sandbox created earlier with the old
  context secret therefore keeps one provider after the switch to the per-repo secret.
- **Same osh as the sandboxes.** The server runs `osh mcp secret set/list` on its own host, the
  host whose osh MCP server it already talks to; a remote computer's server does it on that
  computer. No gateway argument is involved.
- **No separate "missing secret" pre-check.** A secret can also come from the osh server's
  environment or `mcp.repo_vars`, which `secret list` does not show, so millhouse does not block on
  the list. Instead: when `sandbox_apply` is refused because the token is missing (osh's refusal
  names the env var and the steps), the runner classifies that refusal as `github_token`. The
  expiry warning (§2) stays.
- **The link** is built by millhouse with osh's format (oh-my-openshell `ghrepo.rs:459`):
  `https://github.com/settings/personal-access-tokens/new?name=<…>&description=<…>&target_name=<owner>&expires_in=30&contents=write&pull_requests=write&workflows=write`,
  URL-encoded, with name ≤ 40 characters.
- **Which steps:** any shell step millhouse runs (`prepare`, `run`, `after`, `on_roadblock`) that
  fails with a matching tail blocks with `github_token`. Queueing again starts the run from
  `prepare`, like `q` today. A github.com `403` from git is treated as a token problem (a missing
  repository permission is fixed by the same dialog); API rate limits do not come through git
  with that message.
- **Several tickets:** one dialog per project. Storing the token queues every `github_token`
  ticket of that project. If a second project's ticket blocks while a dialog is open, its dialog
  opens after the first one closes. The secret-list cache (if the builder keeps one) is cleared on
  every store.
- **Remote computers:** `o` opens the page in the browser of the machine running the terminal
  app, where the owner is; only the token travels to the server. `github-tokens.toml` lives in
  each server's home, so expiry warnings are per server.
- **Schema:** `blocked_kind` is part of the ticket JSON (HTTP, MCP, SSE) and absent/`null` for old
  tickets.

## Left to the builder

- How `secret list` is cached and invalidated after a store.
- Exact board/list glyphs and colours, within the theme.
- How the runner learns a project's owner/repo (from its repo URL via `github_slug`).
- Whether the grant step needs the sandbox's state from `sandbox_list` or just tries and treats
  "no such sandbox" as fine.
