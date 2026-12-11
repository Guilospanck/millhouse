# millhouse

An agent-first ticketing system: you talk to your own Claude, which manages tickets through an MCP (Model Context Protocol) server, and a local board page shows the same data live. A runner hands queued tickets to a sandboxed agent (see "Runner" below).

## Install

With Homebrew (macOS or Linux):

```sh
brew install Guilospanck/tap/millhouse   # taps Guilospanck/homebrew-tap on first use; installs osh too
millhouse setup                          # runs `osh setup` first when osh is not set up yet
```

Or from a release, without Homebrew (macOS or Linux, aarch64 or x86_64; Linux needs glibc 2.36 or newer):

```sh
curl -fsSL https://raw.githubusercontent.com/Guilospanck/millhouse/main/install.sh | sh
```

`install.sh` downloads the archive for this machine from the latest GitHub release, checks its SHA-256 checksum, puts `millhouse` in `~/.local/bin`, installs oh-my-openshell (`osh`, which millhouse runs its sandboxes with) with osh's own installer when `osh` is not found (that installer runs `osh setup`), then runs `millhouse setup` (which asks before each change). osh's Linux release needs glibc 2.39 or newer (Ubuntu 24.04, Debian 13). Environment: `MILLHOUSE_VERSION` (a release tag, default the latest), `MILLHOUSE_BIN_DIR` (default `~/.local/bin`), `MILLHOUSE_RELEASE_BASE` (a folder or URL holding the archives, e.g. `file:///tmp/dist`; needs `MILLHOUSE_VERSION`), `MILLHOUSE_NO_OSH=1` (do not install osh), `MILLHOUSE_NO_SETUP=1` (install the binary only: no osh, no setup). Without osh, `millhouse setup` says `osh is not installed` and prints both ways to install it. Upgrade with `brew upgrade millhouse`, or by running `install.sh` again.

An upgrade keeps Claude's connection: `millhouse mcp add` saves the path you run millhouse by (the first `millhouse` on `PATH` that is this program, e.g. `/opt/homebrew/bin/millhouse`), not Homebrew's folder for one version (`.../Cellar/millhouse/<version>/bin/millhouse`), which `brew upgrade` deletes. A registration made otherwise (for example by a millhouse that was not on `PATH`) can point at a deleted file; `millhouse mcp status` then says `registered, headers helper is gone`, and running `millhouse mcp add` again fixes it.

The release binary carries the board page, so it runs from any folder. When `web_dir` is the default (`web/dist`) and the current folder has no `web/dist/index.html`, `serve` uses that built-in copy; a checkout with a built `web/dist` serves the files on disk, as before.

## Build and run

```sh
pnpm --dir web install && pnpm --dir web build
cargo run -- serve
```

Open the printed `board:` URL (it carries the access token in the `#token=` fragment). Tickets are kept in `~/.config/millhouse/tickets` unless the first run is given another folder with `--tickets-dir <folder>`; the folder is saved to the config after the first run. Config lives in `~/.config/millhouse` (override with `MILLHOUSE_HOME`).

## Token and Claude

The access token is in `~/.config/millhouse/token`. Register the MCP server with Claude, for every project (user scope):

```sh
just mcp-add
```

It runs `millhouse mcp add`, which calls `claude mcp add-json --scope user millhouse` with the server URL and a `headersHelper` of `<absolute path of the millhouse binary> mcp headers --home <home>`. Claude runs that helper on each connection and it prints the `Authorization: Bearer` header from the token file, so the token is never in a command line or in Claude's config (`~/.claude.json`). `just mcp-add` runs `cargo run --release`, so the helper points into this checkout's `target/release`; `millhouse mcp add` from an installed binary needs no checkout, only the binary. Registrations made earlier with `scripts/mcp-headers.sh` keep working. Run `just mcp-add` again after moving the binary or changing `MILLHOUSE_HOME` or the port. Without `just`, run `millhouse mcp add`, or register by hand with a static header (`claude mcp add --scope user --transport http millhouse http://127.0.0.1:7878/mcp --header "Authorization: Bearer <token>"`), which puts the token in the command line and in `~/.claude.json`.

- `millhouse mcp status [--json]` tells the state of the server, of the Claude registration (`claude.registered`, `scope`, `points_here`, `helper_ok`, and `claude.error` when Claude's answer could not be read) and of osh's MCP server. `--json` is the only format a program should read.
- `millhouse mcp remove` removes the user-scope registration.
- `millhouse mcp headers [--home <path>]` prints the header JSON; it is what Claude runs, not something to paste anywhere.
- `--claude <program>` and `--osh <program>` (before or after the subcommand) pick other `claude` and `osh` programs.
- `millhouse serve --detach` starts the server in the background and prints JSON (`started`, with its pid, or `already running`). Its log is `<home>/serve.log`; the token is not written to it.
- `just restart-server` (from a checkout) builds, runs `millhouse setup`, stops the server listening on the configured port (SIGTERM, then SIGKILL after 10 s; only a `millhouse serve` process), and starts the new build with `serve --detach`. Runs in progress resume when it starts.

The server listens on 127.0.0.1 only.

The MCP tool `add_attachment` takes the file either as `content_base64`, which works for any file and is the general route, or as `path`: an absolute path the server reads itself. `path` mode only reads regular files inside one of the `attachment_roots` folders; it refuses symlinks, any path with a hidden (dot) component, and anything inside the tickets folder or the config folder.

## Stop and reset

- `millhouse stop` asks the server to shut down (`POST /api/shutdown`), waits up to 10 s, then sends SIGTERM and, 5 s later, SIGKILL. It prints `not running` when no server holds the lock, else `stopped` (or `stopped (forced)`). Exit 0 when the server is gone, 1 otherwise.
- `millhouse reset [--yes]` stops the server, deletes millhouse's data and starts the server again (`serve --detach`), leaving an empty board. It lists what it will delete and keep, then asks `type reset to continue:` (anything else aborts, exit 1). Without a terminal it refuses (exit 2) unless `--yes` is given. If the server cannot be stopped, nothing is deleted.
  - Deleted: in `tickets_dir`, the per-project ticket folders (`<project>/T-<n>.md`, `<project>/T-<n>.attachments/`, leftover temp files) and any old flat `T-<n>.md` files; in the config folder, `projects/`, `runs/`, `runner-state.json`, `usage.json`, `tui.toml`, `github-tokens.toml` and `serve.log`.
  - Kept: `config.toml`, `token`, `playbooks/`, `osh-token`, `osh-sync-cwd/`, `shares/`, the ticket number counters (`ticket-numbers.toml` in the config folder, so a number is never reused in a project) and every other file in `tickets_dir`. Not touched: sandboxes and their tmux sessions, osh secrets, the Claude MCP registration, anything on GitHub.
  - It refuses a `tickets_dir` that is `/`, your home folder or not a folder. When `tickets_dir` is under `/tmp` it warns that macOS empties that folder and suggests a persistent one (it does not change the config).
- Both print the note: agents running in osh keep running (their sandboxes and tmux sessions were not stopped).

## Config keys

`~/.config/millhouse/config.toml` (written on the first run):

- `tickets_dir`: the ticket folder, default `<home>/tickets` (`~/.config/millhouse/tickets`).
- `port`: default `7878`.
- `max_attachment_mb`: largest attachment, default `25`.
- `web_dir`: the built board, default `web/dist`.
- `attachment_roots`: folders `add_attachment` may read a `path` from; default `~/Downloads`, `~/Desktop`, `~/Documents` and the system temp folder. A leading `~/` means your home folder. An empty list (`attachment_roots = []`) turns `path` mode off.

## Ticket files

Tickets are numbered per project. The full name of a ticket is `<project>/T-<n>`, for example `bob/T-0007`; the number has at least 4 digits and only that spelling is a name (`T-7` and `T-00007` are not). Every client, API route, MCP tool and log uses the full name. One file per ticket, `tickets_dir/<project>/T-<n>.md`: TOML front matter between `+++` lines (title, tags, priority, status, history, attachment list), then the description as the Markdown body. The folder is the project, so the file has no `project` key; a hand-written `project = "..."` key is kept and flagged with the problem `project comes from the folder; move the ticket instead`. A hand-made file whose name is not the canonical `T-<n>.md` (for example `T-7.md`) is not a ticket. Attachments are stored in a `T-<n>.attachments/` folder next to it. The next number of each project is kept in `ticket-numbers.toml` in the config folder, so a number is never reused in a project, also after `millhouse reset`. Files in the old flat layout (`tickets_dir/T-<n>.md`) are not read; `millhouse serve` prints one warning naming them. Where one path part, shell word or tmux name is needed (the sandbox folder `/sandbox/tickets/<flat>`, share folders, the tmux session), the flat form `<project>-T-<n>` is used: in the project part `_` becomes `__` and `.` becomes `_d`. The git branch is `millhouse/<project>/T-<n>`. A ticket's project must be a registered one (see "Projects"), and the ticket runs in that project's context (`personal` or `work`): its sandbox, repository template, Claude login and usage-limit pause, playbook, attachments share and GitHub token all follow the project. Creating or editing a ticket (API, MCP, terminal app, web page) refuses another name with `no project named "<x>"; add it first`; names are compared without regard to case, and the ticket keeps the project's spelling. You can edit the files by hand: the change is picked up within a second and logged in the history as `edited by hand`. A file missing `title` is shown flagged "needs fields", and one in a folder that is not a registered project is flagged "needs a project"; neither can be queued. A project folder spelled in another case than the registered project (a hand-made `Bob/` for the project `bob`) is flagged `the folder of project bob is spelled in another case; rename it` and cannot be queued. A `context` key in a ticket file is ignored and dropped on the next write.

### Moving a ticket

A ticket can move to another registered project only while its status is `backlog`; any other status (`queued` too) is refused with `only a ticket in backlog can move to another project`. Move it from the terminal app's edit dialog, with the MCP tool `update_ticket` (set `project`), with `PATCH /api/tickets/{project}/{number}` or with `millhouse move <project>/T-<n> <new project>`. While the runner is still stopping a run of the ticket (you just moved it out of `working`), the move is refused with `the runner is still stopping this ticket; try again in a moment`. The ticket stays in `backlog` and gets the next number of the new project, so its name changes. Its file, attachments, saved runs and runner state move with it, and its history gets the line `moved from <old full name>`. The old name answers nowhere afterwards; there is no redirect. The server sends a `changed` event whose data is `{"from":"<old full name>","to":"<new full name>"}`, so a client can keep the same ticket selected. The copies of its attachments in sandbox shares are removed. A sandbox branch, worktree or ticket folder left by an earlier run keeps its old name.

MCP tools take full names. A bare id such as `T-0001` is refused with `give the project too: <project>/T-0001`.

## Runner

The runner takes `queued` tickets, all at once by default (see `max_concurrent`), and works on each inside an [osh](https://github.com/Guilospanck/oh-my-openshell) (OpenShell) sandbox. There is one sandbox per project, named `mh-<p|w>-<project>` after the project's context (`p` is personal, `w` is work). Inside it, each ticket gets its own git worktree on the branch `millhouse/<project>/T-<n>`, so tickets of one project can run side by side without touching each other's files. A ticket ends as `in_review` with a `pr_url`, or as `blocked` with the reason in its history. The runner reads the project file again when it claims a ticket; a ticket whose project file is gone is blocked with `needs a project: no project named "<x>"`. The runner needs the osh service; it never sees your tokens, only osh does.

Ticket statuses: `backlog`, `queued`, `working`, `needs_you` (the agent asked a question and waits for you, see Questions), `in_review`, `blocked`, `done`.

Run `millhouse setup` first, then `serve`:

```sh
cargo run -- setup --yes
cargo run -- serve
```

`setup` always allows osh to share the shares folder with sandboxes (that is how attachments reach them). It is `<home>/shares`, except when osh would refuse a folder there: osh never shares from under `~/.config`, `~/.ssh`, `~/.local`, `~/Library` and similar, so with the default home (`~/.config/millhouse`) the shares folder is `~/.millhouse/shares`. If you installed millhouse before project sandboxes, run `millhouse setup` once after upgrading. `setup` checks the prerequisites and fixes what it can. First it runs `osh doctor`; when osh itself is not set up (no OpenShell, container runtime or ssh), it offers to run `osh setup`, which asks before each of its own steps, and without a terminal it says `run: osh setup` and stops there (`--yes` skips only millhouse's question, never osh's). Then it starts osh's MCP server, writes the osh token file (`osh-token` in the config folder, mode 600), restarts osh's MCP server (`osh mcp stop`, `osh mcp start`) when it started before the installed `osh` binary was last changed, so a `brew upgrade` of osh takes effect (nothing is said when the age cannot be told), saves osh settings, checks that each context's image is one osh has (an image not built yet is built by osh on the first run, which then takes several minutes), and prints what remains. Without `--yes` it asks before each change. What stays with you:

1. Paste a GitHub fine-grained token for each project's secret (`MILLHOUSE_GITHUB_TOKEN` for `millhouse`) at osh's hidden `secret set` prompt (setup prints the command; see "GitHub tokens").
2. Run `claude setup-token`, then `osh mcp provider add claude-code`.

If the runner cannot start (no osh, missing token file), `serve` prints `runner off: <reason>`, the board shows the same reason, and the board and MCP keep working. The runner state is kept in `runner-state.json` in the config folder.

Config sections in `config.toml`:

- `[osh]`: `url` (default `http://127.0.0.1:17800/mcp`), `token_file` (default `osh-token` in the config folder), `program` (default `osh`, looked up on `PATH`).
- `[gh]`: `program` (default `gh`, looked up on `PATH`; see "Projects").
- `[runner]`: `max_concurrent` (the most tickets that run at once; default `0`, no limit), `poll_secs` (default `30`; the runner also wakes at once on every ticket change).
- `[contexts.personal]` (and `[contexts.work]`): `repo_url_template` (default `https://github.com/Guilospanck/{project}.git`), `image` (`claude-code:latest`), `providers` (`["claude-code"]`), `toolchains` (none), `stage_max_secs` (unset: no limit). A ticket whose project's context has no section is blocked with that reason. Each project's sandbox uses its own osh secret, named after its GitHub repo (see "GitHub tokens"); a repo URL outside github.com keeps `MILLHOUSE_GITHUB_TOKEN`. A leftover `token_env_var` key is ignored with a warning at load.

Each run goes in this order: prepare (clone the repository into `/sandbox/<project>` if it is not there, otherwise fetch, then add the ticket's worktree at `/sandbox/tickets/<flat>/repo` on the branch `millhouse/<project>/T-<n>`), before (your playbooks' steps), agent (Claude Code works in that worktree, commits and pushes, opens no pull request, and reports `pass` with the `step_done` tool), check-result (the agent's report must be a pass), after (the steps your playbooks add once the agent is done), and pull request (the same Claude session opens the pull request for `millhouse/<project>/T-<n>` with `gh pr create`, or updates the one already open, and reports it with `step_done`, giving the `pr_url`). So a pull request is opened only for work that passed every check, and the ticket moves to `in_review` only once that last step passed. The pull request step is a Claude step like any other: the agent's budget, `max_secs`, steering, "ask before each step" and usage-limit pauses apply; without a `pr_url` it is a roadblock, retried like any other. The clone in `/sandbox/<project>` stays on the default branch and nobody works there. Each ticket's own files (the event file `events.jsonl`, the session's control files, screenshots) live in `/sandbox/tickets/<flat>/`. Every Claude step is a prompt to one interactive `claude` per ticket (a tmux session named after the ticket, inside the project's sandbox); `prepare`, `run` steps and cleanup stay plain shell jobs. A session alive across a millhouse upgrade still runs the reporter tools it started with; before it gets its next step, the runner resumes it with the new ones (`claude --resume`, the same conversation), at an idle stop where nothing of yours is under way, and the history says so.

Sandboxes are kept, so you can inspect them; the runner never deletes one. The worktree is kept while the ticket is open, so retries and `t` find it. When a ticket moves to `done`, the runner removes its worktree, its `/sandbox/tickets/<flat>/` folder, its local branch and the ticket's attachments copy on the host. It never deletes the branch `millhouse/<project>/T-<n>` on GitHub: you delete it, or GitHub does when the pull request is merged. A failed cleanup is a line in the history; it does not block the ticket.

Attachments: the runner keeps one folder per sandbox, `<shares folder>/<sandbox>/attachments`, copies a ticket's files into it before the run, and osh shares it read-only into the sandbox. The files appear at `/sandbox/attachments/<flat>/`. Only tickets of that project land there, so work files never reach a personal sandbox; a ticket moved to a project of another context leaves no copy in the old share. If osh refuses the share, run `millhouse setup` (it allows the shares folder) and queue the ticket again.

A `blocked` ticket is retried by queueing it again (`queue` in the board or MCP). Moving a ticket out of `working` by hand cancels its run and keeps your change. Stopping `serve` leaves running jobs alone; on the next start they are picked up again.

`scripts/real-run.sh` is an end-to-end check against a running `serve`: it creates a ticket for project `millhouse` (which must be registered; a one-line README change), prints its id, queues it and polls every 10 seconds for up to 30 minutes. `scripts/real-run.sh bob/T-0007` follows an existing ticket instead (it creates nothing, and queues the ticket only if it is in `backlog`). Each API call is tried 3 times, 2 seconds apart. It exits 0 and prints the pull request URL on `in_review`, 1 with the last history entry on `blocked`, 2 on a timeout or API error. It needs `curl`, `jq` and `timeout` (or `gtimeout`), reads the token from `${MILLHOUSE_HOME:-~/.config/millhouse}/token`, and starts and stops nothing.

## GitHub tokens

Each project has its own osh secret, named after its GitHub repo with osh's rule: the repo name upper-cased, non-alphanumerics as `_`, a leading digit prefixed with `R_`, then `_GITHUB_TOKEN` (`millhouse` uses `MILLHOUSE_GITHUB_TOKEN`, `my-app.v2` uses `MY_APP_V2_GITHUB_TOKEN`). A repo URL outside github.com still uses `MILLHOUSE_GITHUB_TOKEN`, because osh needs an env var name there. osh holds the token; millhouse passes it to osh once and keeps no copy.

- A ticket is blocked with kind `github_token` when GitHub refuses the token (a shell step's output, or a stuck or failed agent's report, shows git's authentication failure for a github.com URL; such a ticket is not retried) or when osh refuses the sandbox because the token is missing. The reason reads `GitHub refused the token for <owner>/<repo>` or `no GitHub token for <owner>/<repo>`. The board marks it `🔑 token`, and `show_blocked` names the kind.
- Terminal app: the token dialog opens by itself once per ticket, never while you are in the agent's session. `t` on a token-blocked ticket opens it, and so does `t` on a project row in the left part whose repo is on GitHub, at any time (the box says `token stored N days ago, expires in M days` when the token is fine, and the bottom bar shows `t github token`); the jump box's `github token for <project>` opens the same box. In the dialog, `o` opens GitHub's pre-filled page (macOS `open`; only github.com links are opened). Under Repository access, pick only that repository, create the token, copy it, and paste it into the masked field (at most 512 bytes). The field takes pastes only, never typing, so no stray key ends up in the token; a new paste replaces the old one and `backspace` clears it. `enter` saves; `esc` cancels and clears the field.
- Web: the ticket drawer shows the same dialog for a token-blocked ticket: a button to the page, a password field and Save.
- Saving (either client) sends the token to `POST /api/projects/{name}/github-token` (bearer, body `{"token": "<value>"}`, at most 4 KiB). The server trims the value, refuses whitespace or control characters inside it, and checks it with `GET https://api.github.com/repos/<owner>/<repo>`: 401 means wrong or expired, 404 means the token cannot see that repository. It stores the token with `osh mcp secret set <NAME>` (the token on stdin), records `stored_at` in `<home>/github-tokens.toml` (mode 0600, no value), gives a running sandbox the new token with `sandbox_repo_grant` (45 second limit, so the agent is not restarted), for the sandbox of the project's context, and queues again the project's token-blocked tickets. The reply is `{"queued": [...], "not_queued": [{"id", "error"}]}`.
- Expiry reminder: millhouse assumes a token expires 30 days after it was stored (osh's pre-filled link asks for 30 days). From 7 days before, the project row shows `⚠ token expires in N days`, and `GET /api/projects` items carry `github_token {link, days_left}`. This is only a reminder and never blocks; a real refusal still blocks. If you picked another date on GitHub, the reminder is early or late.
- `millhouse setup` checks each project's secret the same way and prints the command for any that is missing.

## Questions

An agent can stop and ask you a question instead of guessing. Any Claude step can do it: the agent (and its retries), an `instruction` step and a `skill` step.

- How an agent asks: it calls the reporter tool `ask_owner(step, question)` and stops. A `Stop` hook reminds it once to report (`step_done`, `ask_owner` or `step_stuck`), so it cannot loop.
- The ticket moves to `needs_you` and the board shows the question on its card, in the `Needs you` column. The run gives up its run slot, so other tickets can run meanwhile.
- No time limit and no limit on the number of questions: the ticket waits until you answer, and an agent can ask again after an answer.
- Three ways to answer, with a text of 1 to 4000 characters:
  - On the board: press a choice button, or type in the text box and press Send.
  - MCP (Model Context Protocol): the tool `answer_ticket(id, text)`.
  - Command line: `millhouse answer bob/T-0007 "text"`. It talks to the running `millhouse serve` and gives up after 30 seconds.
- An answer sets the ticket back to `working`. The same Claude session continues at the same step, in the same sandbox and worktree; steps that already passed are not run again.
- Moving the ticket out of `needs_you` by hand cancels the run and keeps your change. Moving it to `working` by hand is the exception: the run does not end, it asks the same question again.

### Type to the agent

You can message a ticket's agent at any time before the ticket is `done`. In the TUI (terminal user interface) type to the agent in its session (`enter` or `i` in the agents view); MCP and the web page send messages too (its text box, or the session terminal in the agents part, see "Web board" below). A message has 1 to 4000 characters, and may carry images (see Images below).

What a message does, by the state of the ticket:

| Ticket | A message |
|---|---|
| `working` or `queued` | is typed into the ticket's session while it is idle (the session counts as steered: millhouse gives it no new step meanwhile); while the agent works it is held, and the held ones are typed together, joined by a blank line, at the next idle stop (answer `held`) |
| `needs_you` | is refused; use the answer box (see Questions) |
| `in_review`, `blocked` or `backlog`, with a saved agent session | starts a follow-up run (the default) or is only typed into the session (mode `quick`, no run) |
| No agent has worked on it yet | is refused: `no agent has worked on this ticket yet; queue it` |
| `done` | is refused: `the ticket is done; its worktree is gone` |

- A message held during the pull request step is not typed at its idle stop: work asked for then has passed no check. It waits for the run's end and starts a follow-up run (or goes to the retry's agent step if the pull request step hits a roadblock). A message you type straight into the session still goes in at once.
- A message sent while a follow-up run is pending is queued. While messages are queued, a new one joins the queue, so the order holds.
- Messages keep their order. Queued messages are kept per ticket in the runner's state file, so a restart keeps them. A run that blocks keeps its queue: the messages wait, shown as queued, until you queue the ticket again or send a follow-up.
- Follow-up run: the ticket goes to `queued` and gets a run slot like any run. The agent's session is resumed (`claude --resume`, the agent step's or a later follow-up's; never an `instruction` or `skill` step's) and given a prompt that starts `The owner sent you a message after your work ended: <text>`. It is also given the rule on reporting. The `before` steps are left out; the `prepare` steps, then the Claude step, `check-result`, the playbook's `after` steps and the pull request step run, so the same branch is checked and pushed, and the last step updates the ticket's pull request (its URL is in that step's prompt) rather than opening another. The history says `runner: follow-up run for the owner's message`.
- Typed into the session (mode `quick`): the message goes into the ticket's session as if you had typed it, and nothing else happens: the status stays, nothing is pushed and no run starts. If the session is gone it is resumed first. A message held for a session no run follows is typed by a small watcher at the session's next idle stop.
- A message is never lost without a word: claude reads it, it stays queued where you can see it, you are refused with a reason, or it is kept on the ticket as an owner comment (for example when the step ended before the agent read it).
- Sub-agents: a message cannot be addressed to a sub-agent (the API answers 400); the main agent's session is the one you talk to, and you can tell it what to relay. Sub-agents the session ran are listed in the web page's live view, from the saved session files.
- API: `POST /api/tickets/{project}/{number}/pane-image` with `{"image":{"data":"<base64>"}}` (the same image checks as a message) keeps an image pasted into the session under the ticket's attachments share and answers 200 `{"path":"/sandbox/attachments/<flat>/pane/<file>"}`; 400 for an image that cannot be sent, 404 for an unknown ticket, 409 for a done ticket, one tagged `no-attachments` or a stopped runner, 413 for a body over the message limit.
- API: `POST /api/tickets/{project}/{number}/message` with `{"text":"...", "mode":"follow_up"|"quick", "agent":"<refused>", "images":[{"name":"shot.png", "media_type":"image/png", "data":"<base64>"}]}`. `mode`, `agent` (always refused: sub-agents are reached through the session) and `images` are optional; `mode` matters only when no Claude step runs. Answers: 202 `{"status":"sent"|"queued"|"started"|"held"}`, 409 `{"error":"<reason>"}` when it is refused, 400 for an empty or too long text, a text starting with `<task-notification>`, a message for a sub-agent or an image that cannot be sent (with the reason), 404 for an unknown ticket.
- MCP (Model Context Protocol): the tool `message_agent(id, text, mode?, agent?, images?)`, `images` as in the API.
- Images: a message can carry images, as when you paste one into Claude Code: the agent is told where each one is: the message is typed with one `[image: <path>]` line per image, the path as the sandbox sees it, and Claude Code reads the file. In the TUI, images go through the agent's session (see the session pane). On the web, paste an image (a screenshot from the clipboard), drop image files on the box, or use `Add image`; each shows as a thumbnail with a `×` to remove it. A message may be images only. The transcript shows the message as `> <text>` with a row `[image: <name> 120 KB]` per image; the image data never goes into the live view. Limits: PNG, JPEG, GIF or WebP (told by the file's bytes, not its name), each at most 3840 KB (its base64 is then 5 MB, the Claude API's limit for one image) and 8000 px a side, at most 4 per message. The server decodes each image whole and refuses one that is corrupt or cut short (the API would refuse it, and a kept session that holds it would fail on every later resume). An image with a side over 1568 px is scaled down to that long edge, as Claude Code does, and encoded again in its own format (a GIF keeps its first frame). Images go to the main agent only.
- How images travel: the server keeps each image as a file under `<shares folder>/.message-images/<flat>/` (never shared itself) and copies it into the ticket's attachments share, `/sandbox/attachments/<flat>/messages/` in the sandbox, right before the message is typed, so no image data is ever an argument of an osh call. A queued message keeps its images, and a follow-up run it starts names their paths at the end of its prompt (a retry's prompt names them too). The kept files of messages typed, dropped or kept as comments are removed when the run ends, and at a start for tickets no run follows (a comment about a message names its images); all of them go when the ticket is done. A queued message whose kept image is gone is sent without it, and a runner comment names the image.

## Projects

A project is a file `<config folder>/projects/<name>.toml` (folder mode 0700, file 0600):

```toml
context = "personal"          # personal | work
repo_url = "https://github.com/Guilospanck/foo.git"   # optional; default: the context's template
description = "A CLI that ..."  # optional, at most 4000 characters
created_at = "2026-11-21T10:00:00Z"
```

- Name rules (new projects): 1 to 100 characters of `A-Z a-z 0-9 . _ -`, not starting with `.` or `-`. Names are unique without regard to case; a name that differs only in case from a registered project is refused. A project's context is the context of all its tickets.
- The repository a run clones is the project's `repo_url` when set, else the `repo_url_template` of the project's context.
- The list shows the registered projects, with ticket counts per status; projects with `needs_you`, then `blocked`, come first. A project file that cannot be read is listed with its problem.
- Create: makes the GitHub repository (private unless `--public`, with a README so it has a first commit), registers the project and queues a first ticket `Set up the project` (tag `setup`) with your description. The owner comes from the context's `repo_url_template`; a template of another shape cannot create.
- Add: registers a repository that already exists. For a `github.com` repository it is checked with `gh repo view`; any other URL is registered unchecked, with a note.
- Remove: stops every run of the project's tickets, deletes its osh sandbox (osh's sandbox_delete, which also drops the repo providers osh made for it; the agents' tmux sessions end with it), its tickets and attachments, saved runs, runner state, the sandbox's share folder, message images, its github-tokens.toml entry and osh's copy of its GitHub token. The GitHub repo, its branches and pull requests are kept, and so is the ticket number counter (a project added again under that name continues the numbering). A sandbox or token secret another registered project uses too is kept, and the preview says which project uses it. You see the list first and confirm by typing the name; each removal needs a fresh preview's one-time code (5 minutes). While a removal runs, or after one stopped on an error, the project is marked removing: nothing can be created, queued, answered, messaged or moved into or out of it, and the runner starts none of its tickets. Run the removal again to finish it. Revoke the token itself on GitHub.
- `gh` must be installed and logged in on the Mac that runs `serve`. millhouse runs it as you and never sees, reads or stores its token. The program comes from the `[gh] program` key.
- If the agents' GitHub token is limited to selected repositories, add the new repository to it at https://github.com/settings/personal-access-tokens, then move the blocked `setup` ticket back to `queued`. The ticket's block reason repeats this.

Commands (they ask the running `millhouse serve`; create and add wait up to 90 seconds):

- `millhouse project list`
- `millhouse project new <name> --context <personal|work> --description <text> [--public]`: prints the repository URL, the first ticket id and the clone command.
- `millhouse project add <name> --context <personal|work> [--repo-url <url>] [--description <text>]`
- `millhouse project remove <name> [--yes]`: prints what is deleted and kept, asks you to type the name (exit 1 on anything else); without a terminal it refuses (exit 2) unless `--yes`; exit 0 once the project is gone.

API routes, behind the same token: `GET /api/projects`, `POST /api/projects` (create), `POST /api/projects/existing` (add), `GET /api/projects/{name}/removal` (preview with a one-time `confirm_code`), `DELETE /api/projects/{name}` with `{"confirm": "<name>", "code": "<confirm_code>"}` (remove), `POST /api/projects/{name}/github-token` (store a GitHub token, see "GitHub tokens"). MCP tools: `list_projects`, `create_project`, `add_project`, `remove_project` (call with only `name` for the preview, then with `confirm` and `code`).

## Live view

The ticket drawer on the board has a `session` pane (the `claude` and `steps` tabs), and the terminal app has the agents view. The web page draws the transcript the way Claude Code draws it; the terminal app's agents view shows each agent's own Claude session instead (see Terminal app).

- For a `working` or `needs_you` ticket it follows the current step. It shows the step's prompt folded to one line (`▸ step prompt (N lines)`; open it to read it), your messages, the agent's own text, each tool the agent calls as a box with the first 3 lines of its result ("+N lines" for the rest; press it to see more), an Edit or Write as its diff (the first 20 lines, then "+N more"), a TodoWrite as its list, and the end of the step. A call to a sub-agent folds too. A `run` step (a shell command) shows its output lines. When the ticket waits (for your answer, for the usage limit, for a free run slot) it says so. When a step ends it goes on with the next one.
- Agents are listed on the left: the main agent and each sub-agent, with its state and how long it ran. Choose one to see only its lines. Under 60 columns the list is hidden: on the web a menu picks the agent.
- Text is shown with a small markdown subset: bold, inline code, bullets, numbered lists, headings and fenced code blocks (monospace, no highlighting).
- Agent times are measured by the viewer from the events it receives, so they restart after a reconnect, and a saved transcript shows no durations. Message times are in your local time.
- The input line at the bottom says what a message does (see Type to the agent).
- It reads from the sandbox only while the drawer is open on a running ticket. With nobody watching, millhouse makes no extra calls into the sandbox.
- For any other ticket it lists the saved steps of its runs, newest first. Press one to read it. Long steps load 500 events at a time, with a "Load more" button.
- A stream for a `working` or `needs_you` ticket that the runner has no run for (not queued, not admitted, not running) for 60 seconds says `no run for this ticket` and closes; a ticket only waiting for a slot keeps it open. A Claude step ends when the agent reports it (`step_done`, `ask_owner` or `step_stuck`); shell steps stream their output. To work in the agent's own session, press `enter` or `i` in the agents view of the terminal app (it goes into the ticket's Claude session), `p` hands it back and `a` toggles "ask before each step".
- Web page: the live part has `claude` and `steps` tabs when it follows a ticket whose step is a Claude step or that has an agent chat. The `claude` tab is an xterm.js terminal into the agent's own Claude Code session (the one the terminal app's pane shows): typing, pasting, clicks, drags and the wheel (tmux history) go to Claude, `esc` and `ctrl-c` included. The steering banner, the `Hand back (/next)` button and the "ask before each step" switch stay above the tabs. Closing the page never stops the agent. A lost connection retries, waiting 1 second and doubling the wait up to 10 seconds; a refused token (401) or no session (409) stops with a message. Browser-reserved shortcuts (`ctrl-w`, `ctrl-t`, `ctrl-n`) belong to the browser and cannot reach Claude.
- Questions are answered as described in Questions.
- Saved transcripts: when a Claude step ends, millhouse saves that step's slice of Claude's own session file (from where the step began to where it ended) in `<millhouse home>/runs/<ticket id>/<run start>/<NN>-<step id>.jsonl`, with a `run.json` beside it that lists the steps and marks each file's format as `session`. In `run.json` a step's `index` counts from 1, as in the live view; the `NN` in the file name counts from 0 and is only part of the name. Copies saved by older versions (what a `claude -p` job printed, format `stream`) still open. A saved step shows the step's own cost and its time (`secs`). Folders are private to you (mode 0700) and files too (0600). At most 32 MB is saved per step. The save runs in the background after the step, so the next step does not wait for it; a save cut short by a restart lists no step (the file is written under a temporary name and renamed once whole). Shell steps (`prepare`, `run`, `after`, `on_roadblock`) have no Claude transcript; their output (stdout and stderr, in the order the live view shows them) is saved in the same folder as format `shell`, for the terminal app's reader (files only you can read).
- `[runner] keep_transcripts_days` in `config.toml` sets how long they are kept. The default is `30`; `0` keeps them for ever. Older runs are removed when `millhouse serve` starts and once a day.
- A transcript can hold anything the agent printed, including secrets it read. It never goes into a ticket file, the ticket history, a pull request or a log. Treat the `runs` folder like your other private files.
- The API: `GET /api/tickets/<project>/<number>/live` (server-sent events), `GET /api/tickets/<project>/<number>/runs` and `GET /api/tickets/<project>/<number>/runs/<run start>/<file>` (`?after=<seq>&limit=<n>`). All need the token.
- Session pane websocket, behind the token: `POST /api/tickets/{project}/{number}/terminal` (optional body `{"cols":<n>,"rows":<n>}`) returns `{"path":"/ws/terminal/<nonce>"}`. The nonce is single use and expires after 30 seconds. `GET /ws/terminal/{nonce}` is the websocket (outside the token, since browsers cannot set headers on one, but under the same Host check; a request whose `Origin` is present and is not `http://127.0.0.1:<port>` or `http://localhost:<port>` gets 403): binary frames are the raw bytes both ways, a client frame over 128 KiB (131072 bytes) closes the socket with code 1009; the client sends text `{"type":"resize","cols":<n>,"rows":<n>}` (cols 2 to 500, rows 2 to 200, the same bounds as the `POST` body; others are ignored) and the server sends text `{"type":"size","cols":<n>,"rows":<n>,"owner":<bool>}` (the tmux window's size, which is that of the viewer typed in last, and whether this viewer is that one; sent on connect and on every change, so a viewer that does not own the size can show the window whole: the web page scales its font to it) and text `{"type":"exit","code":...}`, then closes. The client also sends text `{"type":"focus","on":<bool>}`: focus on makes this viewer the owner of the size (the web page sends it while the browser window is in front and the terminal has the keyboard; the terminal app sends it when it types); focus off is ignored by the server, and the size stays with the last viewer that claimed it. There is no limit on how many terminals can be open.
- Read-only, for the terminal app, all behind the token: `GET /api/tickets/<project>/<number>/plan` (the project's playbook file, if any (`files` has 0 or 1 entries), step names and kinds, `run_max_usd`, `attempts`), `GET /api/computers` (this machine, its `max_concurrent` (`0`: no limit) and slots in use), `GET /api/cost/today` (dollars per UTC hour: saved steps by their run's start, plus running steps in the current hour). `GET /api/runner` entries also carry `run_start` and `steps` (`[{index, attempt, started_at, ended_at}]` for the steps of the run), `job` (a shell step's job), `claude` and `waiting`, and `chat[<name>].session_id` is the kept Claude session's id (left out when none is kept); the session itself is reached with `enter` in the terminal app.

## Playbooks

A playbook says which extra steps the runner must follow for the tickets of one project. Each project has at most one file: `<config folder>/playbooks/<project>.toml` (`~/.config/millhouse/playbooks`, or under `MILLHOUSE_HOME`), named after the project exactly. You can write it by hand or edit it from the terminal app (see below). It is read when a ticket is claimed, so an edit applies to the next ticket without a restart; a run already started keeps the steps it began with, also across a restart. A project with no file gets only `prepare`, `agent`, the result check and the pull request step, with no retries.

```toml
# ~/.config/millhouse/playbooks/millhouse.toml
[[before]]
run = "cargo fetch"

[[after]]
run = "cargo test"
max_secs = 1200                            # optional; default is the context's stage_max_secs

[[after]]
instruction = "Check that README.md still describes the change. If not, fix it, commit and push."

[[after]]
skill = "pre-pr"

[[on_roadblock]]
run = "git checkout -- . && git clean -fd"   # put the tree back before a retry

[roadblock]
attempts = 2                               # retries after the first try
```

- One file per project: there is no `match` key. A file that still has one is an error: ``playbooks are per project now: remove `match` and name the file `<project>.toml` ``. `roadblock.attempts` is the number of retries (default 2).
- A broken file (it does not parse) blocks only the tickets of its project, with the reason `playbook <file>: <error>`; the runner never runs a ticket with fewer steps than you wrote. Other projects are not affected.
- Phases: `before` (after the clone, before the agent), `after` (once the agent is done and its result is accepted), `on_roadblock` (before each retry). The built-in `pull request` step always comes after the last `after` step: the pull request is opened only once every check passed.
- Step kinds, exactly one per step, plus optional `name` and `max_secs`: `run` is a shell command in the ticket's worktree (your text, never ticket text); `instruction` is a prompt to the ticket's session with your text; `skill` is a prompt that tells it to run that skill.
- Verdict: an `instruction` or `skill` step ends by calling the reporter tool `step_done` with result `pass` or `fail` (and the reason in its summary). A step that stops without reporting is asked once to report; if it stops again the ticket is `blocked`.
- Roadblocks: a failing `after` step, a failing agent, a `fail` verdict, a timeout (exit 124), an agent that reports `step_stuck`, or a pull request step that reports no `pr_url` (or `fail`, or `step_stuck`) starts a retry: the `on_roadblock` steps, then a retry prompt to the same session, told what failed, then the result check, the `after` steps and the pull request step again. After the last retry the ticket is `blocked` and its history says what each try hit. A failing `before` step blocks at once, without a retry. The board shows the current step on working cards.
- Screenshots: files the agent saves in `/sandbox/tickets/<flat>/screenshots/` (png, jpg, jpeg, webp; at most 20, each within `max_attachment_mb`) are saved as ticket attachments named `screenshot-<run start UTC YYYYMMDDTHHMMSS>-<file name>`. For visual work the sandbox image needs a browser (for example headless Chromium for Playwright); the default image has none, and you build one with osh's image tools.
- `millhouse playbook show bob/T-0007` (or `just playbook-show bob/T-0007`) prints the project's file, the numbered steps the runner would run and the retries, without running or changing anything. `millhouse playbook show --project <name>` does the same for a project, with no ticket. A file in the folder that matches no registered project is never read; the command lists it as `ignored (no such project): <file>`. It exits 1 on a broken file or an unknown ticket. It reads `config.toml` if present; without one it uses `--tickets-dir`, or `~/.config/millhouse/tickets`.

### Editing a playbook from the terminal app

- Focus the projects part: the details part shows that project's playbook (the file name, the steps a run would use, its retries and budget, any error in the file, and a key hint; with no file it says so and shows the built-in steps).
- `e` on a project, or `:` then "edit playbook" in the jump box, opens the playbook in your editor. The editor is `$VISUAL`, else `$EDITOR`, else the first of `nvim`, `vim`, `nano`, `vi` found on `PATH`. A `$VISUAL` or `$EDITOR` that names a program not on `PATH` is skipped, and a flash says so when no editor is found. The terminal app gives the screen to it and takes it back after.
- You edit a private temporary copy, not the file. When you quit the editor, a copy with no change says `playbook unchanged`; a changed one is checked and saved by the server, which replaces the file in one step. An editor that exits with an error saves nothing.
- If the check fails, an overlay shows the reason and keeps your text: `enter` or `r` reopens the editor on it, `d` (or `esc`, then `y`) discards it.
- Over HTTP, behind the token: `GET /api/projects/<name>/playbook` and `PUT /api/projects/<name>/playbook` (body: the file's text). Errors: 400 invalid project name, 404 unknown project, 413 over 64 KiB, 422 the file does not parse (`{"error"}`), 503 when the server has no playbooks folder. A saved file sends a change event, so other views refresh.

### Budgets

A playbook can limit how much Claude one ticket uses, and the history shows what each call used. Put a `[budget]` table in the project's playbook file:

```toml
[budget]
model = "sonnet"       # the session starts with it; a step that differs asks for a sub-agent
effort = "medium"      # low | medium | high | xhigh | max, as `model`
max_turns = 80         # still read, but ignored: a session has no turn limit
max_usd = 3.00         # per Claude step: usage from its prompt to its report (estimate)
run_max_usd = 10.00    # the whole run, all retries together (estimate)

[[after]]
instruction = "Check the README."
max_turns = 20         # a step may override model, effort, max_usd
model = "haiku"
```

- Every key is optional. A step's own value beats the `[budget]` value. `run_max_usd` is only allowed in `[budget]`.
- Limits: `model` uses only `A-Z a-z 0-9 . _ : -`; `effort` is one of the five names; `max_turns` is 1 to 1000; `max_usd` and `run_max_usd` are above 0 and at most 1000. A bad value is a playbook error and blocks the ticket.
- Budget keys apply only to Claude steps: `agent` (and its retries), `instruction` and `skill`. Not to `run` steps.
- Usage is read from Claude's own session file (the main file and its sub-agents' files), priced from a table in millhouse, and recorded even with no budget. History gets one usage line per Claude step: turns and `~$` cost. Working cards on the board show `· ~$X.XX`, the run total so far.
- The dollar figures are an estimate from list prices, not billing, and a step can overshoot its limit. The steering turns you type yourself are not counted.
- A step whose usage reaches `max_usd` blocks the ticket (millhouse gives no more steps and leaves the session alone), the same for `max_secs`: the time passed while you steer or an `ask_owner` is pending does not count. A session that goes away mid-step (a sandbox restart) is resumed (`claude --resume`) and given the step again, at most 3 times per step; after that the ticket blocks ("the agent's session keeps stopping"). A step millhouse hands over by typing `/millhouse:next` that the session does not take is typed once more after a minute, and 4 minutes later the ticket blocks ("the session did not take step N"); this never happens while you steer, while "ask before each step" holds the step, or while a question waits.
- `run_max_usd` is checked only when a retry would start. If the run has spent that much, there is no retry and the ticket is `blocked` with the reason. A step already running is never cut off by it.
- Subscription limit: when Claude says you hit your session or weekly limit, the ticket stays `working` and does not use a retry. It gives up its run slot, so other tickets can run meanwhile. After the pause it runs again the step that hit the limit. Finished steps, spend and retries carry over. The pause is per context (`work` and `personal` may use different logins): no new ticket whose project has that context is claimed and its Claude steps wait; `run` steps go on. It lasts 15 minutes, then doubles on further hits up to 60, and goes back to 15 after a Claude step ends without a hit. The board shows a banner for each paused context. Moving the ticket out of `working` cancels the wait.
- `millhouse playbook show` prints the resolved budget of each Claude step, and `run budget: $X` when set.

## Web board

The board in the browser has the terminal app's layout and keys. The same four parts: projects, the board, the agents part (every agent on the left, the selected agent's session terminal on the right) and the ticket details, which are on screen only while a ticket is open.

- Hide or show a part with `[` (projects), `-` (board), `=` (agents) and `]` (details); the last part on screen cannot be hidden, and hiding the details closes the open ticket (unsaved edits are asked about first). The choice is kept in the browser. Zoom the focused part with `z` (`z` or `esc` goes back); while a part is zoomed, another part's hide key ends the zoom and shows the zoomed part and that one, and an open ticket stays open. Drag the edges between parts to resize them (double click an edge to reset it). The titles of the parts show their keys.
- Under 1200 px the page has fixed parts: hiding, zooming and resizing say they need a wider window, and `=` expands or collapses the agents strip.
- Web keys: `?` lists them. They are the terminal app's: `j/k` move, `h/l` change lane, `J/K` project, `n` next ticket that needs you, `enter` opens, `N`, `e`, `Q`, `u`, `H/L`, `p`, `a`, `o`, `t`, `z`, `R`. The part focus moves with `ctrl-h/j/k/l` on macOS and `alt-h/j/k/l` elsewhere. `:` or `⌘K` (`ctrl-K` off macOS, which takes the browser's search-bar shortcut; `:` does not) opens the jump box, `/` searches the board. In a session every key goes to Claude and `ctrl-]` leaves it. A question's choices are answered with `1` to `9` while the details are on screen. The settings have a switch for the single-letter keys: with it off only the keys with a modifier, `esc` and the clicks work (also the number keys).
- Session terminal: the agents part and the drawer's `claude` tab are xterm.js terminals on the ticket's tmux session. Several viewers can be open (this page, the terminal app, other devices); the tmux window has the size of the viewer that typed in last, and the others show it whole with a scaled font.
- Toasts: a ticket that needs you, is blocked, reaches review or is done raises a toast, as in the terminal app (not for your own changes); click one to select its ticket.

## Terminal app

`millhouse tui` opens a terminal app over the running server (`millhouse serve` must be running, or press `S` to start it, see below). It reads the port from `config.toml` and the token from `<home>/token` itself, like `millhouse answer`; no token is passed on a command line. It needs a terminal; it takes over the screen and puts it back when it quits, also on an error, a crash or SIGTERM.

- Quit: `q`, or type `:` and then `q`, `wq`, `q!`, `qa`, `qa!`, `wqa` or `x` and press Enter (vim style; nothing is saved or discarded, they all just quit).
- Server: if the server of the board's computer is not running, the app says so and `S` starts it (the same as `millhouse serve --detach`). `millhouse tui --computer <name>` shows the board of another computer, see "Other computers" below.
- Parts: the left part (projects, tickets, computers, Claude usage), the board (one project's lanes), the agents view (the bottom part, titled `agents`: every agent on the left, the selected agent's Claude session on the right) and the details (plan, steps, budget). Hide or show the left part, board, agents view or details with `[`, `-`, `=`, `]` (the choice is kept in `<home>/tui.toml`; the last part on screen cannot be hidden, and hiding the agents view leaves its session). With the agents view hidden the board takes the full height. Zoom the focused one with `z`: while a part is zoomed, the hide key of another part (`[`, `-`, `=`, `]`) ends the zoom and shows exactly the zoomed part and that one (tiling; the others stay hidden) and the focus moves to it. Drag the edge between two parts with the mouse to resize them (projects | middle, middle | details, board / agents); sizes are kept in `<home>/tui.toml`, and `reset view to default` in the jump box puts everything back.
- Keys: `?` lists them all. `j/k` or `↑/↓` move, `h/l` or `←/→` change lane, `J/K` change project, `ctrl-h/j/k/l` the focused part, `n` the next ticket that needs you, `enter` opens a ticket or answers its question (a small vim box: `enter` sends), `N` new ticket (on the board) or new project (on the projects part), `e` edit (on a project: its playbook, in your editor), `D` (on the projects part) remove the project (asks first), `o` opens the ticket's pull request in the browser (on the board, details or agents view), `Q` queues the selected ticket (on the board), `u` unqueue, `H/L` move a card (on the board), `z` zoom, `:` a jump box, `M` the MCP panel, `S` start the server, `q` quit. In the agents view (focused or zoomed; the keys are the same either way): `j/k` choose an agent, `tab` the next agent (only in this part), `enter` or `i` goes into the agent's Claude Code session (see the session pane bullet below), `ctrl-]` leaves it, `t` opens a shell (or the token box on a token-blocked ticket), `p` hands the session back to millhouse (`/next`), `a` switches "ask before each step", `z` zoom. Typing to an agent happens in its session; MCP and the web page still send messages. The jump box (`:` or `⌘K`) finds tickets, projects and computers (`computer <name>` switches the board to it), and lists every command that can act now, grouped under View, Ticket, Project, Go to and Millhouse headers; the list scrolls (arrows, `PageUp`/`PageDown`, `Home`/`End`, the wheel) and a section's name also matches, so `view` lists every View command. The sections are: View (hide, show or zoom a part (projects, board, agents, details), unzoom, reset view to default); Ticket `<id>` (open, edit, queue or unqueue, move to the next lane, open its pull request, a shell in its sandbox, its GitHub token box, hand back, ask before each step on or off, go into its session); Project (new ticket, new project, edit its playbook, refresh the Claude setup); Go to (next ticket that needs you, search, computers, projects, and, once something is typed, tickets); Millhouse (start server, mcp, keys and quit). A command shows only when it can act (no `unqueue` on a backlog ticket, no `show` for a part already shown); the bottom status line names the computer whose board is shown.
- Agents view: the bottom part. Every agent is on the left as two rows: ` <mark> <name> <title>` and its step line. Marks: `●` working, `◆` needs you, `◌` preparing, `○` in review or idle. Agents are grouped computer › project; the list scrolls (the wheel scrolls it, a click selects an agent). The selected agent's session is on the right, with the header `<name> · claude · <steering banner>` and `enter: go in`. There are no caps: every agent's session can stay connected (the server has no terminal limit), and every working, needs you or in review ticket is followed live.
- Details: `steps · run N (now)` lists the steps of the run with `✓ ✗ ● · ↻ t<N>` (done, failed, running, waiting, retry attempt N), the time per step, the cost of Claude steps, then `earlier runs`. With the details focused, `j/k` select a step (none is selected at first; `enter` with none selected answers the question or follows live as before). `enter` on a step opens the reader; on an earlier run it expands it; on a running Claude step it points to the agent's session. The zoomed details have no transcript view of their own.
- Reader: opens full screen on a step. `j/k`, the arrows, `PageUp`/`PageDown` and the wheel scroll, `g`/`G` jump to the top or end, `/` searches (`n`/`N` next and previous match), `esc` or `q` closes it and the focus returns to where it was. Finished shell steps (`prepare`, `run`, `after`, `on_roadblock`, cancelled ones too) save their output, in files only you can read, and the reader shows it; a running shell step shows its live output.
- Mouse: click selects and focuses, double click on a card opens it, the wheel scrolls the part under the pointer, dragging a card to another lane moves it. While you drag, a copy of the card follows the pointer, the card itself is dimmed in its lane, and the lane under the pointer gets a green name and outline when a drop there moves the ticket and red ones when it does not (on the `backlog · done` line the name turns green or red, and the copy stays above it); `esc` cancels the drag. Hold your terminal's selection modifier (Ghostty: Shift) to select text.
- Toasts: a small box in the top-right corner (at most 3, newest on top, 6 seconds each, the rest wait) when a ticket needs you, is blocked (with the reason), reaches review or is done, and when a project's GitHub token has 7 days or fewer left (once per project per run). No ticket toast for the first list the app loads (a token expiry toast does show at start), for a ticket your own key just changed (queue, unqueue, move, answer, hand back), or for a removed ticket. Click a toast to select its ticket or project; `esc` with no box open closes all of them (with toasts showing, the first `esc` closes them and only the next leaves a zoom). On macOS, when the terminal window is not in front, each toast is also posted as a notification (needs the terminal's focus events; in tmux set `set -g focus-events on`; until a focus event arrives the window counts as in front).
- Session pane: the agents view shows the selected agent's own Claude Code session inside the terminal app. The pane connects once the selection has rested on the agent for 400 ms (moving the cursor across the board connects nothing). A working agent's session is started, or resumed, if it is gone; an in-review agent's closed session is not: the pane says `session closed · enter to resume`, and `enter` resumes it. `enter` or `i` (agents view focused) goes *into* the session; a reload never takes you out of it. It is the very session the runner gives its steps to (a tmux session named after the ticket, inside the project's sandbox; it is started, or resumed with `claude --resume`, first if it is gone), so there is never a second Claude: what you type is steering, and millhouse gives no new step until you press `p` (or type `/next` in the session). Inside the session every key goes to Claude (`esc`, `ctrl-c` and `tab` included), pastes go to it too, and so does the mouse (clicks, drags and the wheel; tmux `mouse on` is set at each attach, so the wheel scrolls tmux history). `ctrl-v` with an image on the Mac's clipboard (macOS only) uploads it into the ticket's attachments share (`/sandbox/attachments/<flat>/pane/`, kept across runs until the ticket is done) and types its sandbox path into Claude, which attaches it; with text on the clipboard `ctrl-v` reaches Claude as before. `ctrl-]` leaves the session. Closing the terminal app, or losing the connection, never stops the agent: the pane reconnects, waiting 1 second and doubling the wait up to 10 seconds. While the pane is not connected you stay in the session but your keys are paused (the header says `● keys paused · ctrl-] leaves`): keys, pastes and the mouse are dropped, never taken as millhouse keys, until it is back or you press `ctrl-]`; when the session's terminal closed, `enter` reopens it. An agent still preparing says `no session yet`, and a board ticket that is not an agent says `<name> · no agent`; neither opens a pane.
- tmux: `t` opens a tmux window with a shell in the sandbox of the ticket's project (on a token-blocked ticket, or a GitHub project row, `t` opens the GitHub token dialog instead, see "GitHub tokens"), that starts in the ticket's worktree (`/sandbox/tickets/<flat>/repo`) and runs a login shell; when there is no worktree it starts in the ticket's folder and says so in a message. It first checks the sandbox exists, within 10 seconds. It needs tmux 3.0 or newer and the app running inside it, and says "needs tmux" otherwise. The ticket id is checked before it reaches the shell script.
- Usage meters: in the left part, one set of meters (5h, week, and any per-model week) for the account the normal `claude` command is logged into; with no reading yet it says `no reading yet`. While `millhouse serve` runs, it reads them at start and every 5 minutes with `claude -p /usage --output-format json --no-session-persistence --strict-mcp-config` (run in the config folder, limited to 60 seconds). This uses no tokens and costs nothing, and needs no interactive Claude session. The result is kept in `<home>/usage.json` and served through `GET /api/usage` (`{}` when there is none). A failed read is logged once to the server's stderr and leaves the previous reading; an API-key (non-subscription) login has no usage lines, so it shows nothing. A reading older than 30 minutes shows `–`. Steps millhouse runs do not record usage. The `$ today` figure is the cost of saved and running steps from `GET /api/cost/today`. If the server cannot be reached the bottom line says so and the app keeps what it showed.
- MCP panel (`M`): one block per computer (the board's computer first), refreshed every 5 seconds. A block shows the millhouse server (running with its URL, or not running), the Claude registration (registered with its scope, registered but pointing elsewhere or with a helper not found, not registered, or Claude's error text), and osh's MCP server (on with its address and client count, or off). The board's computer also lists the recent calls: time (in your local time), tool, ticket and ok or the error. The calls are the last 50, kept in memory by the server (lost when it restarts) and served at `GET /api/mcp/calls`. Keys: `j/k` choose a block, `r` register (or re-register) with Claude, `x` remove the registration (asks `y`/`n`), `s` start osh's MCP server, `o` stop it (asks), `S` start the millhouse server, `esc` close. On this Mac the app runs the binary that is running now (not a `millhouse` on `PATH`); on another computer, one where the `millhouse` program is not found shows "no millhouse server".

### Other computers

`<home>/computers.toml` lists the computers besides this Mac (read only; the app never writes it):

```toml
[[computers]]
name = "studio"          # shown in the app; "this Mac" is reserved
ssh = "me@studio"        # a host, user@host or ssh Host alias; no spaces, not starting with -
millhouse = "millhouse"  # optional: program names on that computer (default: millhouse, osh, claude)
osh = "osh"
claude = "claude"
```

Program names must be plain words: letters, digits and `_ . / - + @ %`; a `~` path is not accepted (use an absolute path). A bad file is reported with its name and the entry. The app runs the programs over `ssh` and reaches a remote board through a tunnel (`ssh -N -L 127.0.0.1:<local>:127.0.0.1:<remote port> <target>`) with `-o BatchMode=yes -o ExitOnForwardFailure=yes -o ServerAliveInterval=15`; the programs are run as `ssh -o BatchMode=yes -o ConnectTimeout=5 <target> -- <program> ...`, so an unreachable host gives up after 5 seconds. A remote computer must have run `millhouse serve` once (so its token exists) before `--computer` or a switch can work. `BatchMode` means ssh never asks for a password or passphrase, so nothing can hang the app waiting for one: without a usable key the block says `ssh needs a key`. The remote token is read into memory over ssh and is in no argument list, file or log.

## Task runner

[`just`](https://just.systems) wraps the commands above (`brew install just`). Run `just` to list the recipes, or `just go` for a terminal menu over them (macOS and Linux; it is a separate developer tool in `tools/go`, not part of the product).

- Run: `serve` builds the board if needed and starts the server (`just serve --tickets-dir <folder>` on the first run picks another tickets folder than `~/.config/millhouse/tickets`); `url`, `open`, `copy-url` and `token-path` find the board and the token.
- Build: `web-install`, `web-build`, `web-dev`, `build`, `build-rust`.
- Test and lint: `test`, `test-rust`, `test-web`, `lint`, `fmt`, `fmt-check`, and `check` (format, lint and tests: the gate before merging).
- Claude: `mcp-add`, `mcp-remove`, `mcp-status` manage the MCP registration. `mcp-add` registers at `user` scope (every project), replacing an earlier `millhouse` registration at user scope and a `local` one in this repository from an older `mcp-add`; they call `millhouse mcp add` and `millhouse mcp remove`, and Claude reads the token through `millhouse mcp headers` (see "Token and Claude"), so it never appears in a process list. `mcp-remove` removes the user-scope registration; `mcp-status` runs `claude mcp get millhouse`. `millhouse mcp status` says more.
- Secrets: `hooks-install` (once per clone; needs `brew install gitleaks`) makes git scan each commit's staged changes with gitleaks and refuse the commit on a finding. `secrets-scan` scans the whole history and the working tree. Remove a flagged secret (and rotate it if real); a false positive goes in `.gitleaksignore` with the reason.
- Release: `release-setup` (one-time, read-only) checks what a release needs. `just release vX.Y.Z [--notes TEXT] [--no-linux]` runs `scripts/publish`: `release-setup` first (anything it reports MISSING stops the release; with `--no-linux` it does not ask for Colima or Docker), then `just check`, bumps the version in `Cargo.toml`, builds the board and four archives into `dist/` (both macOS CPUs on this Mac; Linux arm64 and amd64 in Debian 12 containers, on Apple Silicon in a separate Colima instance from `scripts/release-colima`), renders the Homebrew formula (`scripts/render-formula`) and lints it, then commits, tags, pushes, creates the GitHub release and pushes `Formula/millhouse.rb` to `Guilospanck/homebrew-tap`. `release-dry-run` stops before anything is pushed and reverts the bump; `release-build` and `release-formula` run single steps. Pushing a `v*` tag instead runs `.github/workflows/release.yml`, which builds the same archives with the same script; it needs the `HOMEBREW_TAP_DEPLOY_KEY` secret from `release-setup-ci-key`. Use one or the other for a version, not both.
- `check-go` tests the menu itself. `clean` removes the build output only, never the tickets folder or the config.
