# millhouse

An agent-first ticketing system: you talk to your own Claude, which manages tickets through an MCP (Model Context Protocol) server, and a local board page shows the same data live. A runner hands queued tickets to a sandboxed agent (see "Runner" below).

## Build and run

```sh
pnpm --dir web install && pnpm --dir web build
cargo run -- serve --tickets-dir <folder>
```

Open the printed `board:` URL (it carries the access token in the `#token=` fragment). The folder is saved to the config after the first run. Config lives in `~/.config/millhouse` (override with `MILLHOUSE_HOME`).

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

## Config keys

`~/.config/millhouse/config.toml` (written on the first run):

- `tickets_dir`: the ticket folder.
- `port`: default `7878`.
- `max_attachment_mb`: largest attachment, default `25`.
- `web_dir`: the built board, default `web/dist`.
- `attachment_roots`: folders `add_attachment` may read a `path` from; default `~/Downloads`, `~/Desktop`, `~/Documents` and the system temp folder. A leading `~/` means your home folder. An empty list (`attachment_roots = []`) turns `path` mode off.

## Ticket files

One file per ticket, `<id>.md`: TOML front matter between `+++` lines (title, project, context `personal` or `work`, tags, priority, status, history, attachment list), then the description as the Markdown body. Attachments are stored in a `<id>.attachments/` folder next to it. You can edit the files by hand: the change is picked up within a second and logged in the history as `edited by hand`. A file missing `title`, `project` or `context` is shown flagged "needs fields" and cannot be queued.

## Runner

The runner takes `queued` tickets, one at a time by default, and works on each inside an [osh](https://github.com/Guilospanck/oh-my-openshell) (OpenShell) sandbox. There is one sandbox per project and context, named `mh-<p|w>-<project>` (`p` is personal, `w` is work). Inside it, each ticket gets its own git worktree on the branch `millhouse/<id>`, so tickets of one project can run side by side without touching each other's files. A ticket ends as `in_review` with a `pr_url`, or as `blocked` with the reason in its history. The runner needs the osh service; it never sees your tokens, only osh does.

Ticket statuses: `backlog`, `queued`, `working`, `needs_you` (the agent asked a question and waits for you, see Questions), `in_review`, `blocked`, `done`.

Run `millhouse setup` first, then `serve`:

```sh
cargo run -- setup --yes --tickets-dir <folder>
cargo run -- serve
```

`setup` always allows osh to share the shares folder with sandboxes (that is how attachments reach them). It is `<home>/shares`, except when osh would refuse a folder there: osh never shares from under `~/.config`, `~/.ssh`, `~/.local`, `~/Library` and similar, so with the default home (`~/.config/millhouse`) the shares folder is `~/.millhouse/shares`. If you installed millhouse before project sandboxes, run `millhouse setup` once after upgrading. `setup` checks the prerequisites and fixes what it can: it starts osh's MCP server, writes the osh token file (`osh-token` in the config folder, mode 600), restarts osh's MCP server (`osh mcp stop`, `osh mcp start`) when it started before the installed `osh` binary was last changed, so a `brew upgrade` of osh takes effect (nothing is said when the age cannot be told), saves osh settings, checks that each context's image is one osh has (an image not built yet is built by osh on the first run, which then takes several minutes), and prints what remains. Without `--yes` it asks before each change. What stays with you:

1. Paste the GitHub fine-grained token for `MILLHOUSE_GITHUB_TOKEN` at osh's hidden `secret set` prompt (setup prints the command).
2. Run `claude setup-token`, then `osh mcp provider add claude-code`.

If the runner cannot start (no osh, missing token file), `serve` prints `runner off: <reason>`, the board shows the same reason, and the board and MCP keep working. The runner state is kept in `runner-state.json` in the config folder.

Config sections in `config.toml`:

- `[osh]`: `url` (default `http://127.0.0.1:17800/mcp`), `token_file` (default `osh-token` in the config folder), `program` (default `osh`, looked up on `PATH`).
- `[gh]`: `program` (default `gh`, looked up on `PATH`; see "Projects").
- `[runner]`: `max_concurrent` (default `1`), `poll_secs` (default `30`; the runner also wakes at once on every ticket change).
- `[contexts.personal]` (and `[contexts.work]`): `repo_url_template` (default `https://github.com/Guilospanck/{project}.git`), `token_env_var` (`MILLHOUSE_GITHUB_TOKEN`), `image` (`claude-code:latest`), `providers` (`["claude-code"]`), `toolchains` (none), `stage_max_secs` (unset: no limit). A ticket whose context has no section is blocked with that reason.

Each run goes through three stages: prepare (clone the repository into `/sandbox/<project>` if it is not there, otherwise fetch, then add the ticket's worktree at `/sandbox/tickets/<id>/repo` on the branch `millhouse/<id>`), agent (Claude Code works in that worktree, commits, pushes, opens the pull request with `gh` and writes `/sandbox/tickets/<id>/result.json` with the `pr_url`), and after (the steps your playbooks add once the agent is done). The clone in `/sandbox/<project>` stays on the default branch and nobody works there. Each ticket's own files (result, question, step result, screenshots) live in `/sandbox/tickets/<id>/`.

Sandboxes are kept, so you can inspect them; the runner never deletes one. The worktree is kept while the ticket is open, so retries and `t` find it. When a ticket moves to `done`, the runner removes its worktree, its `/sandbox/tickets/<id>/` folder, its local branch and the ticket's attachments copy on the host. It never deletes the branch `millhouse/<id>` on GitHub: you delete it, or GitHub does when the pull request is merged. A failed cleanup is a line in the history; it does not block the ticket.

Attachments: the runner keeps one folder per sandbox, `<shares folder>/<sandbox>/attachments`, copies a ticket's files into it before the run, and osh shares it read-only into the sandbox. The files appear at `/sandbox/attachments/<id>/`. Only tickets of that project and context land there, so work files never reach a personal sandbox. If osh refuses the share, run `millhouse setup` (it allows the shares folder) and queue the ticket again.

A `blocked` ticket is retried by queueing it again (`queue` in the board or MCP). Moving a ticket out of `working` by hand cancels its run and keeps your change. Stopping `serve` leaves running jobs alone; on the next start they are picked up again.

`scripts/real-run.sh` is an end-to-end check against a running `serve`: it creates a ticket for project `millhouse` (context `personal`, a one-line README change), prints its id, queues it and polls every 10 seconds for up to 30 minutes. `scripts/real-run.sh T-0007` follows an existing ticket instead (it creates nothing, and queues the ticket only if it is in `backlog`). Each API call is tried 3 times, 2 seconds apart. It exits 0 and prints the pull request URL on `in_review`, 1 with the last history entry on `blocked`, 2 on a timeout or API error. It needs `curl`, `jq` and `timeout` (or `gtimeout`), reads the token from `${MILLHOUSE_HOME:-~/.config/millhouse}/token`, and starts and stops nothing.

## Questions

An agent can stop and ask you a question instead of guessing. Any Claude step can do it: the agent (and its retries), an `instruction` step and a `skill` step.

- How an agent asks: it writes `/sandbox/tickets/<id>/question.json` as `{"question":"...","choices":["..."]}` (`choices` is optional) and stops. A `Stop` hook reminds it once to write the result file or `question.json`, so it cannot loop.
- The ticket moves to `needs_you` and the board shows the question on its card, in the `Needs you` column. The run gives up its run slot, so other tickets can run meanwhile.
- No time limit and no limit on the number of questions: the ticket waits until you answer, and an agent can ask again after an answer.
- Three ways to answer, with a text of 1 to 4000 characters:
  - On the board: press a choice button, or type in the text box and press Send.
  - MCP (Model Context Protocol): the tool `answer_ticket(id, text)`.
  - Command line: `millhouse answer T-0007 "text"`. It talks to the running `millhouse serve` and gives up after 30 seconds.
- An answer sets the ticket back to `working`. The same Claude session continues at the same step, in the same sandbox and worktree; steps that already passed are not run again.
- Moving the ticket out of `needs_you` by hand cancels the run and keeps your change. Moving it to `working` by hand is the exception: the run does not end, it asks the same question again.

### Type to the agent

You can message a ticket's agent at any time before the ticket is `done`. On the board press `i` in the TUI (terminal user interface) or use the text box on the web; the line under the live part always says what a message would do now; `i` opens the box to type in (until then `tab` and `enter` keep their other uses). A message has 1 to 4000 characters, and may carry images (see Images below).

What a message does, by the state of the ticket:

| Ticket | A message |
|---|---|
| A Claude step runs | goes into its inbox now; the running session reads it as if you had typed it into Claude Code |
| A step that is not Claude runs (tests, prepare, checks), or a Claude step is starting or has just ended | is queued: it goes in after the prompt of the next Claude step of this run; if the run ends with no Claude step left, it starts a follow-up run |
| `queued` | is queued for the coming run: it goes in after the prompt of its first Claude step |
| `needs_you` | is refused; use the answer box (see Questions) |
| `in_review`, `blocked` or `backlog`, with a saved agent session | starts a follow-up run (the default) or a quick turn |
| No agent has worked on it yet | is refused: `no agent has worked on this ticket yet; queue it` |
| `done` | is refused: `the ticket is done; its worktree is gone` |

- A message sent while a quick turn runs or a follow-up run is pending is queued. While messages are queued, a new one joins the queue, so the order holds.
- Messages keep their order. Queued messages are kept per ticket in the runner's state file, so a restart keeps them. A run that blocks keeps its queue: the messages wait, shown as queued, until you queue the ticket again or send a follow-up.
- Follow-up run: the ticket goes to `queued` and gets a run slot like any run. The agent resumes its last session (the agent step's or a later follow-up's or quick turn's; never an `instruction` or `skill` step's) and its first line is `The owner sent you a message after your work ended: <text>`. It is also given the ticket's pull request URL (when there is one) and the rule on the result file. The `before` steps are left out; the `prepare` steps, then the Claude step, then the playbook's `after` steps run, and `check-result` always comes last, so the same branch and pull request are checked and pushed. The history says `runner: follow-up run for the owner's message`.
- Quick turn: the same resumed session, but nothing else. The status stays as it is, nothing is pushed, and it never runs beside another run of the same ticket. It takes a run slot and waits while the context is paused. If the agent changed files, the live part and a comment say `files changed; a follow-up run would check and push them`. If the agent asks a question, it becomes a comment (the ticket does not go to `needs_you`). Queued leftovers start the next quick turn, but only after a turn that passed. A quick turn cut by a restart (or a crash) ends, and each message it had not read, including those typed into it, becomes a comment. If osh may have started a quick turn without the runner learning its job (osh did not answer, or a restart came while starting it), it is never started again: a runner note says it may be running unwatched in the sandbox, and its message becomes a comment.
- A message is never lost without a word: claude reads it, it stays queued where you can see it, you are refused with a reason, or it is kept on the ticket as an owner comment (for example when the step ended before the agent read it).
- To a sub-agent: choose it in the agents list (`> to <sub-agent> (via main)`). Headless Claude has no direct line to a sub-agent, so millhouse tells the main agent: `The owner says to sub-agent "<name>" (agent id <id>): <text>. Forward it to that sub-agent with SendMessage, unchanged, then continue.` The transcript shows the message with its status: `sent`, `read by main`, `forwarded`. It counts as forwarded only when main sends a message to that sub-agent after reading yours. If the step ends first, the status is `not forwarded` and the message becomes an owner comment. Only sub-agents whose id is known can be chosen. A sub-agent that has finished can be messaged too.
- API: `POST /api/tickets/{id}/message` with `{"text":"...", "mode":"follow_up"|"quick", "agent":"<sub-agent id>", "images":[{"name":"shot.png", "media_type":"image/png", "data":"<base64>"}]}`. `mode`, `agent` and `images` are optional; `mode` matters only when no Claude step runs. Answers: 202 `{"status":"sent"|"queued"|"started"}`, 409 `{"error":"<reason>"}` when it is refused, 400 for an empty or too long text, a bad sub-agent id or an image that cannot be sent (with the reason), 404 for an unknown ticket.
- MCP (Model Context Protocol): the tool `message_agent(id, text, mode?, agent?, images?)`, `images` as in the API.
- Images: a message can carry images, as when you paste one into Claude Code: the agent gets each one as an image in the same message (an image block of its user message), after a line `[image: <name>]` that names it. In the TUI, paste an image file's path into the message box, or drag a file into the terminal (which pastes its path, quoted or with escaped blanks; a `file://` URL works too), or type the path and press `enter` (the first `enter` only adds the image); it becomes a chip `[image: <name>]` above the text, and `backspace` in an empty box removes the last one. On the web, paste an image (a screenshot from the clipboard), drop image files on the box, or use `Add image`; each shows as a thumbnail with a `×` to remove it. A message may be images only. The transcript shows the message as `> <text>` with a row `[image: <name> 120 KB]` per image; the image data never goes into the live view. Limits: PNG, JPEG, GIF or WebP (told by the file's bytes, not its name), each at most 3840 KB (its base64 is then 5 MB, the Claude API's limit for one image) and 8000 px a side, at most 4 per message. The server decodes each image whole and refuses one that is corrupt or cut short (the API would refuse it, and a kept session that holds it would fail on every later resume). An image with a side over 1568 px is scaled down to that long edge, as Claude Code does, and encoded again in its own format (a GIF keeps its first frame). Images go to the main agent only (a message to a sub-agent is relayed as text), and a text that starts with `/` is refused with images too.
- How images travel: the server keeps each image as a file under `<shares folder>/.message-images/<id>/` (never shared itself) and copies it into the ticket's attachments share, `/sandbox/attachments/<id>/messages/` in the sandbox, right before the message line is written. The line is built inside the sandbox from that file (`base64`), so no image data is ever an argument of an osh call. A queued message keeps its images, and a follow-up run or quick turn it starts carries them on its first line (a retry's prompt names their paths). The share copy goes once the line is written. The kept files of messages written, dropped or kept as comments are removed when the run ends, and at a start for tickets no run follows (a comment about a message names its images); all of them go when the ticket is done. A queued message whose kept image is gone is sent without it, and a runner comment names the image.
- Known limit: `millhouse follow` stops at the first end of the step's output, so it does not print the turns that answer a message. The TUI and web live views do.

## Projects

A project is a file `<config folder>/projects/<name>.toml` (folder mode 0700, file 0600):

```toml
context = "personal"          # personal | work
repo_url = "https://github.com/Guilospanck/foo.git"   # optional; default: the context's template
description = "A CLI that ..."  # optional, at most 4000 characters
created_at = "2026-11-21T10:00:00Z"
```

- Name rules (new projects): 1 to 100 characters of `A-Z a-z 0-9 . _ -`, not starting with `.` or `-`. Names are unique without regard to case; a name that differs only in case from a project or a ticket's project is refused. Old ticket project names are listed as they are.
- The repository a run clones is the project's `repo_url` when set, else the context's `repo_url_template`. A project that names another context than the ticket keeps the ticket's context.
- The list shows registered projects plus every project name a ticket uses that is not registered (`[unregistered]`), with ticket counts per status; projects with `needs_you`, then `blocked`, come first.
- Create: makes the GitHub repository (private unless `--public`, with a README so it has a first commit), registers the project and queues a first ticket `Set up the project` (tag `setup`) with your description. The owner comes from the context's `repo_url_template`; a template of another shape cannot create.
- Add: registers a repository that already exists. For a `github.com` repository it is checked with `gh repo view`; any other URL is registered unchecked, with a note.
- `gh` must be installed and logged in on the Mac that runs `serve`. millhouse runs it as you and never sees, reads or stores its token. The program comes from the `[gh] program` key.
- If the agents' GitHub token is limited to selected repositories, add the new repository to it at https://github.com/settings/personal-access-tokens, then move the blocked `setup` ticket back to `queued`. The ticket's block reason repeats this.

Commands (they ask the running `millhouse serve`; create and add wait up to 90 seconds):

- `millhouse project list`
- `millhouse project new <name> --context <personal|work> --description <text> [--public]`: prints the repository URL, the first ticket id and the clone command.
- `millhouse project add <name> --context <personal|work> [--repo-url <url>] [--description <text>]`

API routes, behind the same token: `GET /api/projects`, `POST /api/projects` (create), `POST /api/projects/existing` (add). MCP tools: `list_projects`, `create_project`, `add_project`.

## Live view

The ticket drawer on the board has a "Live" section, and the TUI has a live part. Both draw the same transcript, the way Claude Code draws it.

- For a `working` or `needs_you` ticket it follows the current step. It shows the step's prompt folded to one line (`▸ step prompt (N lines)`; open it to read it), your messages, the agent's own text, each tool the agent calls as a box with the first 3 lines of its result ("+N lines" for the rest; press it to see more), an Edit or Write as its diff (the first 20 lines, then "+N more"), a TodoWrite as its list, and the end of the step. A call to a sub-agent folds too. A `run` step (a shell command) shows its output lines. When the ticket waits (for your answer, for the usage limit, for a free run slot) it says so. When a step ends it goes on with the next one.
- Agents are listed on the left: the main agent and each sub-agent, with its state and how long it ran. Choose one to see only its lines. Under 60 columns the list is hidden: in the terminal app `tab` cycles the agents; on the web a menu picks the agent.
- Text is shown with a small markdown subset: bold, inline code, bullets, numbered lists, headings and fenced code blocks (monospace, no highlighting).
- Agent times are measured by the viewer from the events it receives, so they restart after a reconnect, and a saved transcript shows no durations. Message times are in your local time.
- The input line at the bottom says what a message does (see Type to the agent).
- It reads from the sandbox only while the drawer is open on a running ticket. With nobody watching, millhouse makes no extra calls into the sandbox.
- For any other ticket it lists the saved steps of its runs, newest first. Press one to read it. Long steps load 500 events at a time, with a "Load more" button.
- A step whose Claude job exits with code 0 but printed no `result` line ends with the outcome `no report`, not `success`. A stream for a `working` or `needs_you` ticket that the runner has no run for (not queued, not admitted, not running) for 60 seconds says `no run for this ticket` and closes; a ticket only waiting for a slot keeps it open.
- Questions are answered as described in Questions.
- Saved transcripts: when a Claude step ends, millhouse saves what Claude printed in `<millhouse home>/runs/<ticket id>/<run start>/<NN>-<job id>.jsonl`, with a `run.json` beside it that lists the steps. In `run.json` a step's `index` counts from 1, as in the live view; the `NN` in the file name counts from 0 and is only part of the name. A saved step shows the step's own cost; the live view shows the cost of the whole Claude session, which after an answer includes the turns before it. Folders are private to you (mode 0700) and files too (0600). At most 32 MB is saved per step. The save runs in the background after the step, so the next step does not wait for it (the step's report is read from the end of its output, not the whole of it); a save cut short by a restart lists no step (the file is written under a temporary name and renamed once whole). `run` steps are not saved.
- `[runner] keep_transcripts_days` in `config.toml` sets how long they are kept. The default is `30`; `0` keeps them for ever. Older runs are removed when `millhouse serve` starts and once a day.
- A transcript can hold anything the agent printed, including secrets it read. It never goes into a ticket file, the ticket history, a pull request or a log. Treat the `runs` folder like your other private files.
- The API: `GET /api/tickets/<id>/live` (server-sent events), `GET /api/tickets/<id>/runs` and `GET /api/tickets/<id>/runs/<run start>/<file>` (`?after=<seq>&limit=<n>`). All need the token.
- Read-only, for the terminal app, all behind the token: `GET /api/tickets/<id>/plan` (playbook files, step names and kinds, `run_max_usd`, `attempts`), `GET /api/computers` (this machine, its `max_concurrent` and slots in use), `GET /api/cost/today` (dollars per UTC hour: saved steps by their run's start, plus running steps in the current hour). `GET /api/runner` entries also carry `job`, `claude` and `waiting`, and `chat[<id>].session_id` is the kept Claude session's id (left out when none is kept), which `L` resumes.

## Playbooks

A playbook says which extra steps the runner must follow for a kind of ticket. Playbooks are files you write: `<config folder>/playbooks/*.toml` (`~/.config/millhouse/playbooks`, or under `MILLHOUSE_HOME`). They are read when a ticket is claimed, so an edit applies to the next ticket without a restart; a run already started keeps the steps it began with, also across a restart. No folder or no files means the runner does only `prepare`, `agent` and the result check, with no retries. Other files in the folder are ignored.

```toml
# ~/.config/millhouse/playbooks/millhouse.toml
match = { project = "millhouse" }          # keys: context, project, tag; omitted = every ticket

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

- Match: every key given must fit. `context` is `personal` or `work`, `project` is compared exactly, `tag` fits when the ticket has that tag. Unknown keys are an error.
- Order: all files that fit are joined phase by phase, most general first: fewer match keys first, then `context` before `project` before `tag`, then by file name. `roadblock.attempts` comes from the most specific file that sets it; the default is 2 retries. If no file fits, there are no retries.
- A broken file (it does not parse) blocks every ticket claimed meanwhile, with the reason `playbook <file>: <error>`; the runner never runs a ticket with fewer steps than you wrote.
- Phases: `before` (after the clone, before the agent), `after` (once the agent is done and its result is accepted), `on_roadblock` (before each retry).
- Step kinds, exactly one per step, plus optional `name` and `max_secs`: `run` is a shell command in the ticket's worktree (your text, never ticket text); `instruction` is a separate Claude call given your text; `skill` is a Claude call told to run that skill.
- Verdict file: an `instruction` or `skill` step must write `/sandbox/tickets/<id>/step-result.json` as `{"status":"pass"}` or `{"status":"fail","reason":"..."}`. A missing or invalid file counts as `fail`.
- Roadblocks: a failing `after` step, a failing agent, a `fail` verdict, a timeout (exit 124) or a bad result file starts a retry: the `on_roadblock` steps, then a fresh agent in the same sandbox told what failed, then the result check and the `after` steps again. After the last retry the ticket is `blocked` and its history says what each try hit. A failing `before` step blocks at once, without a retry. The board shows the current step on working cards.
- Screenshots: files the agent saves in `/sandbox/tickets/<id>/screenshots/` (png, jpg, jpeg, webp; at most 20, each within `max_attachment_mb`) are saved as ticket attachments named `screenshot-<run start UTC YYYYMMDDTHHMMSS>-<file name>`. For visual work the sandbox image needs a browser (for example headless Chromium for Playwright); the default image has none, and you build one with osh's image tools.
- `millhouse playbook show T-0007` (or `just playbook-show T-0007`) prints the files that fit that ticket, the numbered steps the runner would run and the retries, without running or changing anything. It exits 1 on a broken file or an unknown ticket. It reads `config.toml` if present; without one it needs `--tickets-dir`.

### Budgets

A playbook can limit how much Claude one ticket uses, and the history shows what each call used. Put a `[budget]` table in any playbook file:

```toml
[budget]
model = "sonnet"       # --model
effort = "medium"      # --effort: low | medium | high | xhigh | max
max_turns = 80         # --max-turns, per Claude call
max_usd = 3.00         # --max-budget-usd, per Claude call (estimate)
run_max_usd = 10.00    # the whole run, all retries together (estimate)

[[after]]
instruction = "Check the README."
max_turns = 20         # a step may override model, effort, max_turns, max_usd
model = "haiku"
```

- Every key is optional. Per key, the most specific file that sets it wins, so `base.toml` can set `run_max_usd` and `work.toml` only `model`. A step's own value beats the `[budget]` value. `run_max_usd` is only allowed in `[budget]`.
- Limits: `model` uses only `A-Z a-z 0-9 . _ : -`; `effort` is one of the five names; `max_turns` is 1 to 1000; `max_usd` and `run_max_usd` are above 0 and at most 1000. A bad value is a playbook error and blocks the ticket.
- Budget keys apply only to Claude steps: `agent` (and its retries), `instruction` and `skill`. Not to `run` steps.
- Every Claude call now runs with `--output-format json`, so usage is recorded even with no budget. History gets one usage line per Claude call: turns and `~$` cost. Working cards on the board show `· ~$X.XX`, the run total so far.
- The dollar figures are Claude Code's own estimate from list prices, not billing, and a call can overshoot its limit. After a restart, a call's usage line may appear twice in history. A call that was in flight is counted once. Only a call that hit the usage limit is read again after the restart, and counted again (its cost is usually close to zero).
- A call that hits `max_turns` or `max_usd` is a roadblock in `agent` and `after` steps (a retry, with the reason in history). In a `before` step it blocks the ticket at once, like any other step failure.
- `run_max_usd` is checked only when a retry would start. If the run has spent that much, there is no retry and the ticket is `blocked` with the reason. A step already running is never cut off by it.
- Subscription limit: when Claude says you hit your session or weekly limit, the ticket stays `working` and does not use a retry. It gives up its run slot, so other tickets can run meanwhile. After the pause it runs again the step that hit the limit. Finished steps, spend and retries carry over. The pause is per context (`work` and `personal` may use different logins): no new ticket of that context is claimed and its Claude steps wait; `run` steps go on. It lasts 15 minutes, then doubles on further hits up to 60, and goes back to 15 after a Claude step ends without a hit. The board shows a banner for each paused context. Moving the ticket out of `working` cancels the wait.
- `millhouse playbook show` prints the resolved budget of each Claude step, and `run budget: $X` when set.

## Terminal app

`millhouse tui` opens a terminal app over the running server (`millhouse serve` must be running, or press `S` to start it, see below). It reads the port from `config.toml` and the token from `<home>/token` itself, like `millhouse answer`; no token is passed on a command line. It needs a terminal; it takes over the screen and puts it back when it quits, also on an error, a crash or SIGTERM.

- Quit: `Q`, or type `:` and then `q`, `wq`, `q!`, `qa`, `qa!`, `wqa` or `x` and press Enter (vim style; nothing is saved or discarded, they all just quit).
- Server: if the server of the board's computer is not running, the app says so and `S` starts it (the same as `millhouse serve --detach`). `millhouse tui --computer <name>` shows the board of another computer, see "Other computers" below.
- Parts: the left part (projects, tickets, computers, Claude usage), the board (one project's lanes), the live transcript of the selected ticket's agents (the agents on its left), and the details (plan, agents, budget). Hide the left part, board or details with `[`, `-`, `]` (the choice is kept in `<home>/tui.toml`), zoom the focused one with `z`.
- Keys: `?` lists them all. `j/k` move, `h/l` change lane, `J/K` change project, `tab` the agent (in the message box: follow-up run or quick turn, shown as `● follow-up run  ○ quick turn`, when no Claude step runs; while one runs the box says the message goes into the running step and there is no choice), `ctrl-h/j/k/l` the focused part, `n` the next ticket that needs you, `enter` opens it or answers its question (a small vim box: `enter` sends), `c` new ticket, `N` new project, `e` edit, `q`/`u` queue/unqueue, `H/L` move a card (on the board), `i` message the agent (live part; `enter` sends, `alt-enter` a new line, or `shift-enter` in a terminal that reports it apart from `enter` (the kitty keyboard protocol); the boxes and `?` name only the one that works, `esc` leaves; paste or drag in an image file's path (or type it and press `enter`) to add the image, `backspace` in an empty box removes it), in the live part (focused or zoomed; its keys are the same either way) `h`/`l` move between the agents list and the transcript (the side that has the keys has its heading in blue, and the bottom line lists its keys), `j/k` scroll (or choose an agent; a scrollbar shows where you are), `{`/`}` pick a block, `enter` expands or collapses it, `G` follows the end, `/` search, `:` a jump box, `M` the MCP panel, `S` start the server, `Q` quit. The jump box (`:`) also takes the words `computer <name>` (switch the board to that computer), `start server` and `mcp`; the bottom status line names the computer whose board is shown.
- Mouse: click selects and focuses, double click on a card opens it, the wheel scrolls the part under the pointer, dragging a card to another lane moves it. Hold your terminal's selection modifier (Ghostty: Shift) to select text.
- tmux: `L` (live part focused) splits the tmux window with the ticket's kept Claude session, resumed as a normal interactive `claude` in the project's sandbox and the ticket's worktree (`openshell sandbox exec --tty --workdir /sandbox/tickets/<id>/repo -- claude --resume <session> --dangerously-skip-permissions`, with settings that skip the dialog asking to accept that mode: the folder, sandbox credentials and permission mode the runner's Claude steps use; it first checks the sandbox exists). You can talk to the agent there while the board goes on; `/exit` closes the pane. A ticket no agent has worked on yet says `no agent session yet`, and a `done` ticket says its worktree is gone; neither opens a pane. `F` splits the tmux window with `millhouse follow <ticket> [--agent <n>] --hold`, a plain command that prints the live feed (colour only on a terminal) and ends when the last step ends or the ticket leaves `working`/`needs_you`, with a line that says why; `--hold` keeps the pane open until you press enter. A ticket with no run (`in_review`, `done`, `backlog`, ...) has nothing to follow: `F` says so and opens no pane. `t` opens a tmux window with a shell in the project's sandbox, in the ticket's worktree (`openshell sandbox exec --tty --workdir /sandbox/tickets/<id>/repo`, running a login shell; it first checks the sandbox exists, within 10 seconds). All three need tmux 3.0 or newer and the app running inside it, and say "needs tmux" otherwise. Commands are run without a shell, from a checked ticket id.
- Usage meters: in the left part, one per context and Claude window (5h, week), from the rate limits Claude reports to a step and millhouse keeps in `<home>/usage.json` (read through `GET /api/usage`); with no reading yet a context says so. The `$ today` figure is the cost of saved and running steps from `GET /api/cost/today`. If the server cannot be reached the bottom line says so and the app keeps what it showed.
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

- Run: `serve` builds the board if needed and starts the server (`just serve --tickets-dir <folder>` on the first run); `url`, `open`, `copy-url` and `token-path` find the board and the token.
- Build: `web-install`, `web-build`, `web-dev`, `build`, `build-rust`.
- Test and lint: `test`, `test-rust`, `test-web`, `lint`, `fmt`, `fmt-check`, and `check` (format, lint and tests: the gate before merging).
- Claude: `mcp-add`, `mcp-remove`, `mcp-status` manage the MCP registration. `mcp-add` registers at `user` scope (every project), replacing an earlier `millhouse` registration at user scope and a `local` one in this repository from an older `mcp-add`; they call `millhouse mcp add` and `millhouse mcp remove`, and Claude reads the token through `millhouse mcp headers` (see "Token and Claude"), so it never appears in a process list. `mcp-remove` removes the user-scope registration; `mcp-status` runs `claude mcp get millhouse`. `millhouse mcp status` says more.
- Secrets: `hooks-install` (once per clone; needs `brew install gitleaks`) makes git scan each commit's staged changes with gitleaks and refuse the commit on a finding. `secrets-scan` scans the whole history and the working tree. Remove a flagged secret (and rotate it if real); a false positive goes in `.gitleaksignore` with the reason.
- `check-go` tests the menu itself. `clean` removes the build output only, never the tickets folder or the config.
