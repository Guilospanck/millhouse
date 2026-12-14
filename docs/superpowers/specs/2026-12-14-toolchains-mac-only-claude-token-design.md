# Toolchains per project, Mac-only work, Claude token health: design

Date: 2026-12-14. Status: revised after review (the owner's process: spec, review, changes,
plan, build). The owner's decisions are taken from the session ledger; everything marked
**(my call)** is a choice made while writing, open to correction. What the review changed,
and what it did not, is listed under "Review notes" at the end.

Abbreviations used below: TUI (the terminal app, `millhouse tui`), MCP (Model Context
Protocol: millhouse's tool server for the owner's Claude, and osh's own tool server that
millhouse calls), osh (oh-my-openshell, the sandbox manager), CLI (command line interface),
OCSF (Open Cybersecurity Schema Framework, the event format of `openshell logs`).

## Intent

Three things go wrong today when millhouse runs agents in osh's Linux sandboxes:

1. **Toolchains.** A project written in Go, Zig or Rust gets a sandbox built from
   `claude-code:latest`, which holds none of those compilers. The agent finds out in the
   middle of a ticket and installs (or fails to install) by itself.
2. **Mac-only work.** A ticket that needs Xcode, the iOS simulator, `xcodebuild`, `xcrun`,
   `simctl` or `codesign` cannot be done in a Linux sandbox. The agent tries, fails, reports
   a roadblock, is retried, and the ticket ends `blocked` after the retries are spent.
3. **Claude token.** When the agents' Claude token (osh's `claude-code` provider, made from
   `claude setup-token`) is expired or wrong, every agent fails. Nothing tells the owner,
   and nothing lets them paste a new token outside osh's own dashboard.

## Goals

- **Toolchains:** detected from the repository's files when a project is added or created,
  saved on the project, editable from the TUI, the web page and MCP; installed into `$HOME`
  when a plain user can do it, with the path set for the agent's session and for the
  playbook's command steps. A later need (a new language appears in the repo, or another
  project shares the sandbox) works too. When the image cannot hold a toolchain (it needs
  root or system packages), millhouse says so and, after the owner says yes, builds a new
  image. When the sandbox does not exist yet, that is all; when it exists, millhouse moves
  its data into a new sandbox made from the new image and deletes the old one.
- **Mac-only work:** every agent is told it runs on Linux and must call `ask_owner` at once
  for Mac-only work; millhouse also reads the agent's session log for Mac-only commands that
  ran and were not found, and moves the ticket to `needs_you` with a question, without
  spending a retry.
- **Claude token:** an invalid or expired token is found as early as possible (a `claude -p`
  smoke test when millhouse starts, after an agent failure that looks like a login problem,
  and when the owner asks for a check again; no timer), new agents are paused, the TUI and
  the web page warn (toast and the bottom line, like the GitHub token), and a paste box takes
  a new token from `claude setup-token`. The credential is replaced through a new osh CLI
  command, `osh mcp provider update claude-code`, with the token on stdin.
- **osh additions** (owner's decision: add what is missing to osh, then millhouse uses it):
  the CLI command `osh mcp provider update NAME`; the MCP tools `sandbox_export` and
  `sandbox_import` (a strict state transfer with a manifest compare); `image_build` made
  safe to repeat.

## Non-goals

- Running Mac work anywhere. millhouse only stops and asks; the owner does that part.
- A language-version manager. A version comes from the toolchain's own pin file (see
  "Versions"), else the latest stable release; versions are not stored on the project.
- Opening osh toolchain groups live in a running sandbox. Every group a `$HOME` toolchain
  needs is open by default (see "Groups"); a sandbox whose groups the owner narrowed is
  fixed from the osh dashboard's Ctrl-] menu, which an install failure points to.
- Rebuilding outdated images, or deleting old images. `image_delete` stays a manual action
  (osh refuses an image a sandbox still uses).
- A timer that checks the Claude token. The checks run only at start, after a failure and
  when the owner asks.
- An MCP tool that takes the Claude token, or a token stored anywhere on its way to osh.
  The token never passes through a chat or a file.
- A catalog beyond what the owner asked for. The first version knows go, zig, rust, node,
  python and c; the catalog is a data table, so more entries are added one at a time later.

## Anti-goals

- The Claude token in a command line argument, a log line, an error message, a ticket, an
  MCP request body, a file or the browser's storage. If that can happen, the design has
  failed.
- A migration that loses the sandbox's data. The old sandbox is deleted only after its data
  is in an archive whose manifest was checked, and the archive is removed only after the
  new sandbox's manifest matches it.
- A Mac-only false alarm that ends a working run. Only a listed command that ran and was
  reported as not found counts (see "What counts as a Mac-only hit"), and a hit never
  interrupts the agent.
- Blocking a ticket that runs today because of a weak detection (a marker file deep in the
  tree, a failed `$HOME` install).
- Spending retries on a ticket that cannot succeed (Mac-only work, a bad Claude token,
  a missing image).

## What exists today (checked in the code)

### Sandboxes, projects and contexts

- One sandbox per project and context: `runner::sandbox_name(context, project)` =
  `mh-<p|w>-<slug>` (`src/runner.rs:365`). The slug is the name lowercased with other chars
  turned into `-`, cut to 9 chars plus a 4 hex hash past 14 (`src/runner.rs:373-395`). So
  two projects share a sandbox only when their slugs collide (`a.b`, `a_b`, `a-b`); two
  projects on the same repository URL get two sandboxes. The removal design already handles
  a shared sandbox (`docs/superpowers/specs/2026-12-08-remove-project-design.md`).
- `ProjectFile` holds `context`, `repo_url`, `description`, `created_at`, with
  `deny_unknown_fields` (`src/projects.rs:37-46`). Nothing about images or toolchains.
- Image, providers and toolchain groups are per context in `config.toml`
  (`ContextConfig`, `src/config.rs:152-165`; defaults `claude-code:latest`, `["claude-code"]`,
  no toolchains, `src/config.rs:171-205`). Every project of a context shares them.
- `Runner::sandbox_spec` (`src/runner.rs:3378-3391`) builds osh's spec from the context. It
  leaves `toolchains` out when empty, so osh opens its default groups.
- The run creates the sandbox with `OshClient::create_sandbox` = osh `sandbox_apply`
  (`src/runner.rs:3680-3741`, `src/osh.rs:404`) under the sandbox's apply lock
  (`lock_apply`, `src/runner.rs:3688-3692`, `:3757`). osh answers `unchanged` for an existing
  name and changes nothing: no image, provider or group is added later (oh-my-openshell
  `README.md:735`). A fresh sandbox gets the owner's agent setup (`sync_agent_setup`,
  `src/runner.rs:3707`, `:3794`).
- Projects are added or created in `Projects::create_inner` / `add_inner`
  (`src/projects.rs:934`, `:1033`), through `POST /api/projects` and
  `POST /api/projects/existing` (`src/http.rs:550-551`, handlers `:781-795`) and the MCP
  tools `create_project` / `add_project` (`src/mcp.rs:723`, `:739`). millhouse never clones
  on the host: the clone is made inside the sandbox by the `prepare` step's script at
  `/sandbox/<project>` (`src/playbook.rs:152-190`). A created project's repository is empty.
- In the sandbox `HOME` is `/sandbox` (`src/session_ctl.rs:33`), so the clone, the ticket
  folders, `.millhouse` and Claude's transcripts (`/sandbox/.claude/projects/...`) are all
  in the home.
- Playbook command steps run as `sh -c STEP_SCRIPT` (`cd "$1" && shift && exec "$@"`,
  `src/playbook.rs:284`, `:444-449`, `:491`), not in the agent's tmux session. The session
  is started by the start script with `tmux new-session ... -e MILLHOUSE_TICKET_DIR=...`
  (`src/session_ctl.rs:228-231`). A sandbox ignores the image's `ENV`.
- No code detects languages, reads `go.mod`/`build.zig`, or installs a toolchain. The runner
  design left the choice to the agent (`docs/superpowers/specs/2026-11-19-runner-design.md:66`).

### Who uses a sandbox (for the migration)

- A run of a `working` ticket; a run of a `needs_you` ticket, which keeps its live Claude
  process in tmux and only gives up its slot (`src/runner.rs:5488-5489`); a kept session of
  a blocked ticket, resumed by a later run (`src/runner.rs:4680-4690`).
- Held-message typers and unfinished transcript saves: `Runner::runs_of` counts them with
  the runs (`src/runner.rs:1380-1398`); the removal waits for it to be empty
  (`Runner::stop_project`, `src/runner.rs:1405`), and runs end at their next poll when they
  see the `removing` marker.
- The done cleanup (`clean_done`, `src/runner.rs:1715`, `:1745-1760`; when no candidate
  sandbox exists it records the cleanup as done), the agent setup refresh
  (`POST /api/projects/{name}/agent-setup`, `src/http.rs:557`, `:797`), and the owner's own
  attached session.
- The tick reads the queued list and then starts runs (`src/runner.rs:1670-1685`); a ticket
  read before a marker is written can still start, so a marker alone does not close the
  door. The apply lock does: every run takes it before it uses the sandbox.
- After a restart the runner picks runs up again from their saved records
  (`Runner::resume`, `src/runner.rs:1868-1888`; `resume_ticket`, `:3201`), and a kept,
  started session is restarted with `claude --resume` (`src/runner.rs:4680-4690`).

### osh (oh-my-openshell, paths under that repository)

- osh's toolchain groups only open network hosts; they install nothing (`README.md:745`).
  Groups and defaults are in `toolchains.toml`: on by default `github`, `go`, `rust`, `zig`,
  `node`, `python` (`toolchains.toml:20-75`); off by default `gitlab-codeberg`, `java`,
  `ruby`, `php`, `dotnet`, `elixir`, `playwright` (`:87-138`). The `go` group holds
  `proxy.golang.org` and `dl.google.com` (`:32-40`). `sandbox_options` lists each group with
  `open_by_default` (`tui/core/src/ops.rs:835-854`). A spec's `toolchains` list replaces the
  defaults; left out, the defaults apply (`README.md:709`).
- A running sandbox's groups can be opened live only from the dashboard's Ctrl-] menu
  (`tui/core/src/preload.rs:125-175`, `:633-704`); osh records them per sandbox in
  `<data>/sandbox-toolchains.json`.
- Images: `images/Dockerfile-claude_code` (node 24 trixie slim, git, gh, python3, ripgrep,
  tmux, just, uv, claude; no Go, Zig, Rust or C compiler; user `node`, no root, no sudo).
  `image_guide` (`tui/core/src/imageguide.rs:1-45`) says apt packages, C compilers, Rust
  (cargo needs `cc`, `:18`) and cgo need a new image; pip, npm, pure Go and prebuilt binaries
  can go into `$HOME`. MCP `image_build {name, dockerfile, verify, dry_run}` exists
  (`tui/core/src/mcp.rs:214-228`, `:363-387`). It writes `images/Dockerfile-<name>` before
  building and refuses when that file **or** the image exists (`tui/core/src/ops.rs:653-659`,
  `:677-679`), so a build cut short leaves a file that blocks every retry under the same
  name. `image_delete {name, remove_dockerfile}` exists (`tui/core/src/mcp.rs:230-236`). A
  spec whose `image` names a listed Dockerfile's tag builds it on first use (`README.md:705`).
- State transfer exists only in the dashboard (`T`): `cli::transfer_state(from, to)`
  (`tui/core/src/cli.rs:1648`). Its pack script accepts tar's exit 1 ("a file changed while
  it was read", `:1627-1636`), reports only the number of **top-level** entries of the home
  (`ls -A "$HOME" | wc -l`, `:1634`, parsed `:1669`), runs each pack and unpack under
  `openshell sandbox exec --timeout 600` (`:1612-1625`), and makes the host temp folder with
  `create_dir_all` and the default mode (`:1662`). No MCP tool.
- osh jobs (`sandbox_exec` with `wait_secs`, `job_status`, `job_output`) are processes
  **inside** a sandbox, with their state under `/tmp/.osh-jobs` (`tui/core/src/jobs.rs:20`,
  `:217-235`). Host work (download, upload, image builds) cannot be one. The MCP HTTP server
  serves each connection on its own thread (`tui/core/src/mcpserver/http.rs:641-672`), so a
  long blocking call does not stall other calls.
- Credentials: `osh mcp provider add NAME` reads the credential hidden (stdin when not a
  terminal) and refuses a provider that exists with "change its credential in the osh
  dashboard" (`tui/src/mcpcmd.rs:558-603`, `tui/core/src/ops.rs:399-403`). Replacing one is
  only in the dashboard (`u`): `cli::update_credentials` runs
  `openshell provider update NAME --credential KEY` with the value in the environment and
  says "Start a new client process to pick them up" (`tui/core/src/cli.rs:1366-1376`). osh
  stores no expiry for `claude-code` and never checks it. The token reaches the sandbox only
  as the placeholder `CLAUDE_CODE_OAUTH_TOKEN`; OpenShell puts the real value in at the API
  (`providers/claude-code.yaml:1-15`; not `--bare`, `:16`). Smoke test suggested there:
  `claude -p 'reply with OK'`.
- No osh feature logs the commands run in a sandbox. `openshell logs` carries OCSF network
  events only (`tui/core/src/watch.rs:582`, `:744-749`).

### Agent instructions and outcomes

- Every agent prompt carries `RULE_ASK` (`src/playbook.rs:70`): call `ask_owner` when the
  owner's decision is needed (only the main agent asks). `RULE_REPORT_AGENT`
  (`src/playbook.rs:67`): `step_stuck` when the ticket cannot be done. The rules are listed in
  `agent_prompt`, `pr_prompt` and `step_prompt` (`src/playbook.rs:815`, `:836`, `:862`).
  Nothing mentions Linux or the Mac.
- `ask_owner` in the sandbox emits the event and writes the control file `asked` with the
  step (`sandbox/mh.py:233-238`). The runner makes a question only from that event
  (`Runner::question_event`, `src/runner.rs:5454`, `:5463-5466`, writing through
  `Runner::ask`, `:5732`): the ticket becomes `needs_you` and the slot is freed. The owner's
  answer is typed only when the session is idle (`src/runner.rs:5087-5094`; `idle` is set by
  a `Stop` or `ApiError` event, `src/session_events.rs:291-305`), and the prompt hook takes
  it as an answer only while `asked` exists; otherwise it is steering
  (`sandbox/mh.py:343-349`). The answer clears the question (`src/runner.rs:5494-5517`).
- The `Stop` hook lets a turn end without a nudge when `steering` exists or `asked` names the
  step (`sandbox/mh.py:384-386`); with `reported` it hands over the next step; else it blocks
  once with "Report step N ..." (`:375-400`). `step_stuck` and `step_done` write `reported`
  (`:228-246`). A new step resets `reported`, `nudged`, `asked` (`give`, `:366-372`): step IDs
  repeat across runs.
- Session controls: `Control::Next`, `Hold`, `SetSteering`, `ClearSteering`, `Reset`
  (`src/session_ctl.rs:408-422`).
- `step_stuck` is a roadblock: retried per the playbook's attempts
  (`SavedPlan::roadblock`, `src/playbook.rs:724`; `src/runner.rs:6096-6125`), then the ticket
  is `blocked` with `gave up after N tries`.
- Tickets can be blocked with a kind a client acts on: `blocked_kind`, today only
  `github_token` (`src/ticket.rs:93-96`, `src/github_token.rs:16`).

### Session logs

- The runner already reads the new lines of each session's transcript, the main one and the
  sub-agents' (`Runner::read_tally`, `src/runner.rs:5398-5446`), every `TALLY_EVERY` (30 s,
  `src/runner.rs:160`, `:5143`) and at each report and API error. It already looks at lines
  flagged `isApiErrorMessage` (`src/runner.rs:5429-5434`) and leaves out the owner's
  steering windows (`:5406-5409`).
- `live::ClaudeParser` (`src/live.rs:379`, `parse_line` `:441`) turns transcript lines into
  tool events: tool uses (name and input, for example `Bash {"command": ...}`) and tool
  results with their `tool_use_id` and `is_error` (`src/live.rs:542-560`).
- A `StopFailure` hook in the sandbox (`sandbox/mh.py:403`) reports Claude API errors as
  `SessionEvent::ApiError` (`src/session_events.rs:302-305`). The runner checks it for a
  usage limit (`pricing::is_usage_limit`, `src/pricing.rs:194`); any other API error only
  adds the comment `Claude API error, the step waits for the owner` (`src/runner.rs:4996-5018`).
- A session can be restarted on the same conversation (`claude --resume`) at an idle stop:
  `Runner::renew_session` (`src/runner.rs:4659`).
- A session that never takes its step ends the stage as
  `the session did not take step <id>` (`src/runner.rs:5070-5075`).
- The usage poller runs `claude -p /usage` every 5 minutes **on the host**
  (`src/usage.rs:1-20`, `src/main.rs:1272-1274`). It uses the Mac's own Claude login, not
  osh's `claude-code` provider, so it says nothing about the agents' token.

### Pauses and the GitHub token flow (the pattern to mirror)

- The runner's tick skips queued tickets of a context paused by Claude's usage limit
  (`src/runner.rs:1673-1677`); Claude steps of running tickets wait (`wait_pause`,
  `src/runner.rs:6027`). A usage pause is a deadline per context: `pause_until` returns a
  time and clears itself (`src/runner.rs:6013-6021`); `RunnerStatus` stores context to end
  time (`src/runner_state.rs:835`, `set_pause` `:1221`), served by `GET /api/runner`.
- GitHub token: the TUI box `src/tui/token_box.rs` (masked field `Masked`, zeroed `Secret`,
  states, `project_hint` `:141`), drawn in the left part with `🔑 token` and `⚠ token`
  rows (`src/tui/view/left.rs:200-233`), toasts from `toasts::token_warnings`
  (`src/tui/toasts.rs:133`), key `t` (`src/tui/input.rs:283`), web `TokenBox.svelte` /
  `token-box.ts`, route `POST /api/projects/{name}/github-token` with a 4096 byte body limit
  (`src/http.rs:558-561`), storage through `Projects::store_github_token`
  (`src/projects.rs:727`), errors redacted with `github_token::redact` (`:346`). The route is
  proxied to other computers (`src/computers/remotes.rs:988`).
- Guided setup sends a pasted Claude token with `osh mcp provider add claude-code` on stdin
  (`setup::guided::store_claude_token`, `src/setup/guided.rs:425-449`), redacting the trimmed
  token from osh's errors. When the provider already exists it only re-checks, so it cannot
  replace a bad token.
- Free keys: `T` and `A` are unbound in the TUI (`src/tui/input.rs:248-293`) and on the web
  page (`web/src/lib/keymap.ts`). `docs/parity.json` lists every TUI action and its web
  counterpart; `web/src/lib/parity.test.ts` checks it.

## Feature 1: toolchains per project

### How sandboxes map to projects, and what that means here

The toolchain need belongs to a **project**; the thing that holds tools is a **sandbox**;
the image belongs to a **sandbox** too. Since a sandbox is per project and context, almost
always one project has one sandbox. The design works on sets so the rare cases fit:

- **A sandbox's needs** = the union of the toolchains of every registered project whose
  `sandbox_name(context, project)` is that sandbox (a slug collision makes two).
- **Two projects on one repository** (same `repo_url`) have two sandboxes. Each project
  detects and stores its own toolchains, so a later project of the same repo that needs a
  new toolchain gets it in its own sandbox, and an image built for the first one is reused
  when the needs are the same (images are named by their content, see "Image names").
- **A later need in the same project** (a ticket adds a Go service to a Zig repo) is found
  by the detection at each run's `prepare` (see "When toolchains are detected").

### Catalog

A built-in data table in a new module `src/toolchains.rs` **(my call)**, one entry per
toolchain, so later entries are one row each:

| id | marker files | how it is installed | pin file (version) |
| --- | --- | --- | --- |
| `go` | `go.mod`, `go.work` | `$HOME`: the current stable release from `go.dev/dl/?mode=json` (its `sha256`) into `~/.local/go`; `CGO_ENABLED=0`, `GOTOOLCHAIN=auto` | none: `GOTOOLCHAIN=auto` fetches the release `go.mod` names through `proxy.golang.org` |
| `zig` | `build.zig`, `build.zig.zon` | `$HOME`: release tarball from `ziglang.org/download/index.json` (its `shasum`) into `~/.local/zig` | `build.zig.zon` `minimum_zig_version`, else latest |
| `node` | `package.json` | in the image (node 24); another major: `$HOME` tarball from `nodejs.org` (checksum file) | `.nvmrc`, `.node-version` |
| `python` | `pyproject.toml`, `requirements.txt`, `uv.lock` | in the image (python3, uv); another version: `uv python install` | `.python-version` |
| `rust` | `Cargo.toml`, `rust-toolchain.toml` | `$HOME` with an **image part**: the image adds only `c`'s packages (the C compiler and linker, `image_guide`); rustup-init from `static.rust-lang.org` (its `.sha256`) into `~/.cargo`, then the pinned toolchain | `rust-toolchain`, else `rust-toolchain.toml`, `channel` (a channel name only), else stable |
| `c` | `CMakeLists.txt`, `meson.build`, `configure.ac` | **image**: `build-essential`, `cmake`, `pkg-config` | none |

Each entry also has a `verify` list (commands that must work, for example `go version`,
`zig version`, `cargo --version && cc --version`) and, for image entries, its apt package
list. A bare `Makefile` is not a marker: too many repositories have one. `swift` is never an
entry: Swift on Linux cannot build Apple targets, and `RULE_LINUX` covers it **(my call)**.

### Versions

Only the pin file in the table counts. No pin: the latest stable release at install time.
A version is text from the repository: it must match `^[0-9A-Za-z.+_-]{1,32}$` or it is
ignored with a comment. Nothing is stored on the project; the installed version is in
`~/.local/<id>/.mh-version` in the sandbox.

### Data

`ProjectFile` gains optional fields (serde default, written only when set). `ignored` comes
before the tables, since TOML would read it as a key of the last `[[toolchains]]` table:

```toml
image = "mh-tc-3f9c1a7e:latest"        # set by the image flow; else the context's image
ignored = ["node"]                      # detected but removed by the owner: never re-added

[[toolchains]]
id = "zig"
source = "detected"                     # detected | owner
found_in = ["build.zig.zon"]            # detected only

[[toolchains]]
id = "go"
source = "owner"
```

`deny_unknown_fields` stays, so an older millhouse cannot read a project file with these
fields (it reports the project as unreadable). That is accepted: no downgrade path
**(my call)**. `GET /api/projects` and MCP `list_projects` show `toolchains`, `image`, the
context's image (so a project `image` that hides a later change of the context's image in
`config.toml` is visible), and per toolchain its state: `ready` (verified in the sandbox),
`home` (installed at the next run), `needs_image`, `suggested` (an image toolchain found only
below the top folder, see below), `unknown` (not checked yet).

### When toolchains are detected

A match at depth 0 (the repository's top folder) is **strong**; a match at depth 1 or 2
(a monorepo subfolder, test fixtures, examples, vendored code) is **weak**. `node_modules/`,
`vendor/`, `third_party/` are skipped.

1. **Adding an existing project** (`add_inner`): for a GitHub repository millhouse lists the
   default branch's file tree with `gh api repos/{owner}/{repo}/git/trees/HEAD?recursive=1`
   (one call, the same `gh` and limits as `gh repo view`, `src/projects.rs:1067-1075`). A
   truncated tree or a `gh` failure is not an error: the project is added with no toolchains
   and the answer's `note` says detection waits for the first run. A repository not on
   GitHub is detected at the first run.
2. **Creating a project** (`create_inner`): the repository is empty. The new-project form
   (TUI, web) and MCP `create_project` take an optional `toolchains` list; nothing is
   detected. The setup ticket's files are found at its next run.
3. **At each run, after the clone** (`prepare`): a new step `toolchains` lists marker files
   in the ticket's worktree (`find -maxdepth 3` with the same skips, run with
   `sandbox_exec`) and compares with the project's list. A new id not in `ignored` is added
   with `source = "detected"`, the ticket gets the comment
   `runner: found zig (build.zig.zon); added to bob's toolchains`, and a toast says the
   same. This is what makes a later need work. A ticket that itself adds `go.mod` gets Go
   only at its next run (the retry or the follow-up), since detection runs before the agent
   works.
4. The owner can edit the list at any time (see "Editing").

A weak match adds a `$HOME` toolchain as usual (installing it harms nothing) but an image
toolchain only as `suggested`: a toast and the row's warning, never a block.

### Groups

`Runner::sandbox_spec` takes the project's image and leaves `toolchains` alone in the common
case: every group a `$HOME` entry needs (`go`, `zig`, `node`, `python`) and `rust` are on by
default (`osh:toolchains.toml:20-75`), and an image entry gets its packages from the image.
Only when the context lists its own `toolchains` in `config.toml` (which replaces osh's
defaults) does millhouse add the groups of the toolchains the sandbox needs to that list.
millhouse reads no defaults from osh and keeps no record of groups. An existing sandbox gets
no live update (non-goal): when its groups were narrowed, the install fails and its comment
says which group to open in the osh dashboard's Ctrl-] menu.

### What happens when a sandbox opens

`Runner::sandbox_spec` uses the project's `image`, else the context's. Then the `toolchains`
step of `prepare` (under its own lock in the sandbox, `~/.millhouse/toolchains.lock`, since
several tickets prepare at once):

1. For each toolchain of the sandbox: run its `verify`. Passing: `ready`, nothing to do.
2. Failing, and installable in `$HOME`: run its install script (a fixed script in
   `src/toolchains.rs`, version passed as an argument, checksum checked, idempotent:
   `~/.local/<id>/.mh-version` holds the version installed), then `verify` again. The script
   writes the toolchain's lines into `~/.millhouse/toolchains.env` (`PATH` additions and,
   for Go, `CGO_ENABLED=0` and `GOTOOLCHAIN=auto`).
3. Failing, and needing an image, from a **strong** match or the owner's choice: the ticket
   is blocked with `blocked_kind = "toolchain_image"` and the reason
   `bob needs a new image for rust: cargo needs a C linker (cc), which needs root`. No
   retry is spent. The image box opens (see "The image flow"), with `run without it` as one
   of its answers.
4. An install that fails (download refused, checksum mismatch, a pinned version the
   publisher's index does not list, such as a Zig dev build): the ticket gets a comment with
   the script's last lines and the hint `the osh group <g> may be closed in this sandbox
   (osh dashboard, Ctrl-]), or the release has moved`, a toast says the same, and the run
   goes on, as it would today: the agent may still manage by itself.

**The path for every step.** `~/.millhouse/toolchains.env` is the one place the path is set:

- `STEP_SCRIPT` becomes `cd "$1" && shift && { [ -f "$HOME/.millhouse/toolchains.env" ] && . "$HOME/.millhouse/toolchains.env"; true; } && exec "$@"`, so command steps (`just check` and the like) see the toolchains. Its test (`src/playbook.rs:2115`) gains the case.
- The session start script (`src/session_ctl.rs:228-231`) sources the same file before
  `tmux new-session` and passes `-e PATH="$PATH"` (and each variable the file sets).
  A session that is already running keeps its old path: a toolchain added while a session
  lives is seen after its next restart (the next step's session, or a `renew_session`).

All of this lives in `$HOME` (`/sandbox`), so a state transfer carries it.

### Editing

- **TUI:** `T` on a project row of the left part opens the toolchains box **(my call)**: one
  line per catalog entry with `[x]`, its state and where it was found; `j/k` move, `space`
  toggles, `enter` saves, `esc` cancels. It also shows the project's image and the
  context's. Saving shows what will happen: `installs go at the next run`, or
  `rust needs a new image: b to build it`. The bottom line on a project row adds
  `T toolchains`.
- **Web:** the same box from `T`, the project row's `⋯` menu, and the jump box entry
  `toolchains for <project>`. New `web/src/lib/Toolchains.svelte` and
  `web/src/lib/toolchains.ts` (the rules the box follows), mirrored from
  `src/tui/toolchains_box.rs`.
- **HTTP:** `GET /api/projects/{name}/toolchains` (the list with states and the catalog),
  `PUT /api/projects/{name}/toolchains {toolchains: [id]}`. Removing a detected id adds it to
  `ignored`; adding it back removes it from `ignored`. The answer says what changes and when
  (`next_run`, `needs_image`).
- **MCP:** `set_toolchains {project, toolchains}`; the current list is in `list_projects`.
  `create_project` and `add_project` take an optional `toolchains` (detection is skipped when
  given). These run on the owner's Mac only, like the other project tools.
- A change takes effect at the next run of a ticket of that sandbox; a running ticket is not
  touched. Removing a toolchain uninstalls nothing **(my call)**.

### The image flow

Shown when a toolchain needs an image the sandbox does not have (a run found it, or a save
in the box asked for it).

**The Dockerfile** is built by millhouse from the catalog: `FROM` the context's image (the
base, never the sandbox's current `mh-tc-*` image), then one `USER root` block with one
`apt-get install` of the packages of the **sorted full set** of image toolchains the sandbox
needs, then `USER node`. So the name does not depend on the order things were added, and no
image is built on top of an older one. It follows `image_guide`'s rules; millhouse first
sends it to `image_build` with `dry_run: true` so osh's checks run before the owner sees it.
The whole Dockerfile is shown, as `image_build`'s description asks.

**Image names:** `mh-tc-<8 hex of the SHA-256 of the Dockerfile>`. Two projects with the
same needs and base get the same image; an image that is already built (`sandbox_options`
`built: true`) is not built again.

**Three cases**, chosen by what exists:

1. **No sandbox yet** (the common case right after adding a Rust project): build the image,
   write `image` on every project of the sandbox, re-queue the tickets blocked with
   `toolchain_image`. The first run creates the sandbox from the new image. No copy.
2. **The sandbox exists, and the owner picks `delete and recreate`**: for a sandbox whose
   data is not worth keeping (one clone, no open work). The preview lists what is lost:
   every ticket's worktree and unpushed branch, Claude conversations, anything in `/sandbox`.
   Steps: build, quiesce, delete, write `image`, re-queue. No copy.
3. **The sandbox exists, and the owner picks `build and move`** (the default answer):
   the migration below.

A fourth answer, `run without it`, adds the id to `ignored` and re-queues the blocked
tickets: the run goes on as it would today.

**Preview** `GET /api/projects/{name}/image` (no change):

```json
{
  "project": "bob",
  "sandbox": "mh-p-bob",
  "sandbox_exists": true,
  "needs": [{"id": "rust", "why": "cargo needs a C linker (cc), which needs root"}],
  "image": "mh-tc-3f9c1a7e",
  "built": false,
  "dockerfile": "FROM claude-code:latest\nUSER root\nRUN apt-get update && ...\nUSER node\n",
  "verify": ["cc --version", "cargo --version"],
  "answers": ["build and move", "delete and recreate", "run without it"],
  "steps": ["build the image mh-tc-3f9c1a7e (downloads a lot)",
            "stop every agent of mh-p-bob (T-0012 working, T-0014 waiting for you); open sessions close",
            "archive /sandbox of mh-p-bob on this computer and check it",
            "delete mh-p-bob",
            "create mh-p-bob from the new image, unpack the archive and check it",
            "start the stopped agents again where they were"],
  "keeps": ["tickets, their branches and Claude conversations (all in /sandbox)",
            "questions waiting for you",
            "the old image claude-code:latest (other sandboxes may use it)"],
  "loses": ["anything installed outside /sandbox in mh-p-bob (system packages, /tmp)"],
  "space": "the sandbox and this computer each need free space for one more copy of /sandbox",
  "confirm_code": "3f9c1a7e"
}
```

The confirm code works as in the removal design: random, 5 minutes, one use, memory only.

**Confirm** `POST /api/projects/{name}/image {code, answer}`.

**Changed when piece 10 was built:**

- The preview has `choices` (per answer: `answer`, `key`, `steps`, `keeps`, `loses`,
  `refused`) in place of one flat `steps`/`keeps`/`loses`/`space`, so `delete and recreate`
  names what it loses beside `build and move`; also `tag`, `base`, `projects`,
  `current_image`, `up_to_date`, `notes`, `problem` (osh refused the Dockerfile: only
  `run without it`), `waiting` and `work`. With no sandbox the build answer is `build`.
- ~~`build and move` is not offered until piece 11~~: piece 11 offers it first (`y`) when
  the sandbox exists.
- `delete and recreate` refuses (never parks) while `runs_of` of any project of the sandbox
  or any run record of the sandbox is non-empty, at confirm and again under the apply lock
  just before the delete; kept Claude sessions of its tickets are dropped after the delete.
- No marker file: the work is in memory (`imaging` set and `ImageWork` in `RunnerStatus`).
  While it runs the tick admits no ticket of the sandbox and `clean_done` skips it; a run
  reads its sandbox spec only once it holds the apply lock, under which the delete and the
  image write happen. A restart mid-work loses only the progress line: a deleted sandbox is
  created again at the next run, from the old image when the write did not happen (the
  ticket blocks again and the box offers `build`).
- `needs` lists the set's toolchains the last check did not find working (`ready`);
  `run without it` ignores those (or the whole set when all were found working).
- ~~The `rust` entry's packages gain Debian's `cargo`~~: replaced in the piece 10 fix round
  (review notes below): rust is a `$HOME` toolchain with `c` as its image part.
- `up_to_date` (the projects already name this built image) says building again changes
  nothing, so a broken image does not loop through the box (review-9 M12).
- Two projects of one sandbox naming different images get the context's image
  (`Needs::images_differ`), and the flow writes one image on both.

#### The migration (`build and move`)

The unit is the **sandbox**, not the project. A marker `migrations/<sandbox>.toml` in
millhouse's data folder (step reached, image, archive path, the parked tickets, last error)
is written first, so a server restart continues from the step it reached. The marker names
every project of the sandbox. While it exists:

- the tick admits no ticket of any project of the sandbox (they stay `queued`), as with
  `removing` (`src/runner.rs:1671-1672`);
- a run that was admitted before the marker was written sees the marker when it takes the
  apply lock (`lock_apply`, `src/runner.rs:3692`), puts its ticket back to `queued`, and
  ends without touching the sandbox. This closes the race between the tick's read and the
  marker;
- `clean_done` skips the sandbox (it neither cleans it nor records the cleanup as done), and
  the agent setup refresh (`src/http.rs:557`) answers `the sandbox is being moved`;
- removal and migration refuse each other, both ways: a project whose sandbox has a
  migration marker cannot be removed, and a sandbox with a project being removed cannot be
  migrated (each preview says why);
- nothing but the migration's own steps deletes or recreates the sandbox.

Steps:

1. **Image.** Read `sandbox_options`. Built: skip. Otherwise `image_build {name, dockerfile,
   verify}` (osh runs `verify` in the new image and removes the image when one fails). osh
   makes a repeat of the same name and the same text safe (see "osh changes"), so a build
   cut short by a millhouse restart or a timeout is built again under the same name.
2. **Quiesce**, holding the sandbox's apply lock from here to the end of step 5. The runner
   **parks** every run of every project of the sandbox (`working`, and `needs_you` runs that
   follow a live session): each run sees the marker at its next poll and stops as a server
   shutdown would, its run record kept and its ticket's status unchanged (a `needs_you`
   ticket keeps its question). Held-message typers are stopped; transcript saves are waited
   for (not aborted: the transcripts move with the home). Then every tmux session in the
   sandbox is killed, which closes an attached owner's session too. The step is done when
   `runs_of` is empty for every project of the sandbox, within the removal's wait limit
   (`removal_wait`, `src/projects/removal.rs:227`); past it, the step fails naming what is
   left, and nothing is deleted.
3. **Export.** `sandbox_export {name}`: osh packs the home strictly and returns the archive's
   path on the host and its manifest (see "osh changes"). Nothing runs in the sandbox any
   more, so no file changes while tar reads.
4. **Delete** the sandbox (`sandbox_delete`; `already_gone` counts as done).
5. **Recreate and import.** Create the sandbox through the runner's normal create (spec with
   the new image, so providers and the repo grant are set as for any new sandbox), then
   `sandbox_import {name, archive, manifest}`: osh unpacks, computes the manifest in the new
   sandbox and fails when it differs. Then `sync_agent_setup`, **after** the import, so the
   old home does not overwrite the owner's current agent setup. The apply lock is released.
6. **Finish.** Write `image` into the project file of every project of the sandbox; ask osh
   to remove the archive (`sandbox_import` does it only when the manifest matched); remove
   the marker; resume each parked run with the same per-ticket path a restart uses
   (`resume_ticket`, `src/runner.rs:3201`): a kept, started session is restarted with
   `claude --resume` (`src/runner.rs:4680-4690`), so `needs_you` tickets wait for their answer
   as before; re-queue the tickets blocked with `toolchain_image` (as the GitHub token box
   re-queues `github_token` tickets); toast `bob moved to mh-tc-3f9c1a7e`.

**Failures and repeats.** Every failure keeps the marker with the step and reason; the box
shows them, and confirming again (new code) restarts from that step. Before step 4 nothing
of the sandbox is deleted. From step 4 until step 5's manifest matches, the archive on the
host is the only copy: it is never removed while the marker says the sandbox is not
restored, and a repeat of step 5 recreates the sandbox when it is missing and imports again
(an import over a half-unpacked home overwrites it). Calls that run on the host
(`image_build`, `sandbox_export`, `sandbox_import`) are blocking osh calls with a long
millhouse timeout (see "millhouse's osh client"). When millhouse's call times out while osh
may still be working: for the image, the step is repeated (osh's per-name lock answers
`a build of X is running` until it ends, and a finished build is then seen as built); for
an export or import, the step is failed and repeated (osh's per-sandbox lock refuses a second
transfer while the first runs).

**Shared sandbox** (slug collision): the needs are the union, the image is one, the marker
names both projects, and the project file of every project of the sandbox gets `image`.

**Changed when piece 11 was built** (the safest reading where the text above was open):

- The marker records the last step **done** (`begun`, `built`, `parked`, `exported`,
  `deleted`, `recreated`, `imported`), with the image, the Dockerfile and its checks, the
  parked tickets, the archive's path and manifest (written, file and folder synced,
  before the delete call) and the last error. A marker that cannot be read is never taken
  as "no move": the sandbox stays held and the box says to fix or remove it by hand.
- A failure **before the delete** (image, quiesce, export) ends the move: nothing was
  deleted, so the marker goes and the parked runs resume in the old sandbox. Keeping the
  marker there would only hold the agents. From the delete on, every failure keeps the
  marker, its reason and the archive; the parked tickets get a comment, and the box offers
  only `build and move`, which goes on from the step reached (never `delete and recreate`
  or `run without it`, and never a second delete). A restart goes on by itself.
- Parking: a run parks itself when its sandbox is being moved (`End::Parked`: the record
  kept, the status unchanged): between steps, while it waits for a slot or a usage pause,
  and in an interactive prompt step (or while it waits for an answer) at the poll after a
  look at its session, when every write of that look (record and ticket status, a
  question asked, an answer taken) is done. No run is aborted (review-11 I2). A run in a
  command step is waited for and never cut short. A run that has not reached its first step (no record) goes back to `queued`
  at the apply lock, at a create wait or before its first step. After the import the move
  resumes the sandbox's records with the restart's per-record path; a parked record never
  follows a job, so its step is simply run again from its saved index.
- At a restart, a record of a sandbox with a marker is left to the move when it follows no
  job; one that follows a job (a command step under way when millhouse stopped) is resumed
  as usual and parks after that job.
- Sessions are closed with `tmux kill-server` once no run is left. While the marker exists
  the runner also refuses to start a session, a message, a pasted image or a hand-back of
  the sandbox's tickets (an answer is still saved on the record and typed after the move).
- Removal and migration: each writes its first marker under one lock after checking for
  the other's; the removal preview and the image preview answer 409 with the reason.
- A delete that timed out (or lost osh) counts once osh no longer lists the sandbox,
  looked at every 5 s for up to 10 minutes; past that the step fails (`osh may still be
  deleting`) and nothing is created. A create that timed out waits the same way for the
  sandbox to be `Ready`.
- The client gives `sandbox_export` and `sandbox_import` `exec_secs: 3600` and a call limit
  of the create limit plus twice that (pack and download, upload and unpack).
  `workspace_in_home: false` (or left out) stops the move before the delete: the
  workspace would be lost (review-11 I5).
- review-11 fixes: the import keeps the archive (`remove_archive: false`); once `imported`
  is on record a second import (it proves the match again) removes it, then the agent
  setup goes in; a restart after `imported` does both again (I1). The `imaging` slot is
  taken before the marker is written, so no marker is left by a move that does not run
  (I3). Session starts, hand-backs, messages and pasted images count as users of the
  sandbox under the `moving` lock; the move waits for them before `tmux kill-server` (I4).
  `tmux kill-server` exit 1 counts only with `no server running`/`error connecting`; a
  create answered `unchanged` counts only when this move sent a create before
  (`create_sent` in the marker); a retry from `recreated` creates the sandbox again when
  osh no longer lists it; osh's `an earlier transfer is still running` reads as "may still
  be working".
- Final review fixes: the second import is gone. Once `imported` is on record, osh's new
  host-only `transfer_remove {name, archive, manifest}` (archive = the file name; SHA-256
  checked; the per-sandbox lock; already gone answers `removed: false`) removes the
  archive (I2). A removal that timed out, lost osh or met a transfer under way stops the
  move Kept with the marker at `imported`; no parked run resumes until a retry gets osh's
  answer. Any import error was already Kept. A failure before the delete removes an
  archive the move knows (`workspace_in_home: false`, a marker write after the export)
  (M1). The Claude token check skips sandboxes that are `moving` or `imaging`, both
  when aimed at a ticket's sandbox and when it picks one (I1). An agent setup refresh
  checks the marker and registers itself under `move_lock` (`migration::setup_op`); the
  move waits for running refreshes before `tmux kill-server` (M2). The simulator plays
  the three transfer tools on request (`SessionSim::transfers_on`, `fail_transfer`,
  `lose_transfer`) (M6).
- No `space` field: the preview's `notes` say both sides need room for one more copy.
  No server toast: the resumed tickets get a comment and `image_work` ends at `done`.
- Not done: an archive osh finishes after millhouse gave up on a timed-out export stays in
  osh's `transfers/` folder (millhouse never learnt its name, so `transfer_remove` cannot
  be asked). A follow-up run sent back to `queued` before its first step starts again
  as an ordinary run (its message stays queued). The piece 10 flows (`build`, `delete and
  recreate`) still do not keep the agent setup refresh or a removal out (piece 10 M3).

**TUI and web:** the box opens by itself once when a ticket is blocked with
`toolchain_image` (as the GitHub token box does), and from `b` in the toolchains box. It
shows `needs`, the Dockerfile (scrollable), `steps`, `keeps`, `loses`, `space`, and the
answers: `y` / the `Build and move` button, `d` / `Delete and recreate`, `n` /
`Run without it`, `esc` closes. With no sandbox, only `y` (`Build`) and `n` are offered.
While it runs, it shows the step reached. The card shows `🧰 image`; the left part shows
`⚠ needs an image` under the project. **MCP:** `rebuild_project_image {project, answer?,
code?}`: without `code` it returns the preview and the line `show the whole Dockerfile and
the answers to the owner; to go on, call again with the owner's answer and the code`; with
the code it starts and returns at once (progress in `list_projects`).

## Feature 2: Mac-only work

### Instructions to every agent

A new rule in `src/playbook.rs`, added to `agent_prompt`, `pr_prompt` and `step_prompt`
right before `RULE_ASK`:

> `RULE_LINUX`: You run in a Linux sandbox, not on a Mac. Xcode, the iOS or macOS
> simulator, `xcodebuild`, `xcrun`, `simctl`, `codesign`, `notarytool`, Swift builds for
> Apple platforms and anything else that needs macOS cannot run here. When the work needs
> any of them, do not try, install or imitate them: call `ask_owner` at once with this
> step's ID, saying exactly which command or check needs a Mac and what you have done so
> far; then stop. A sub-agent does not ask: it reports this back to the main agent.

`RULE_ASK` stays as it is. The rule's test joins the existing
`prompt_contains_rules_and_ticket_fields` (`src/playbook.rs:2073`).

### What counts as a Mac-only hit

A hit is a `Bash` tool use that **ran and was not found**: its tool result (paired with the
use by `tool_use_id`, as `live::ClaudeParser` already reads them, `src/live.rs:542-560`)
holds `<name>: command not found` or `<name>: not found` for a listed name. The list is one
constant in a new module `src/mac_only.rs`:

`xcodebuild`, `xcrun`, `simctl`, `xcode-select`, `codesign`, `notarytool`, `altool`,
`productbuild`, `pkgbuild`, `hdiutil`, `instruments`, `xctrace`.

No shell parsing. So these are not hits: `command -v xcodebuild && xcodebuild -version`
(the second part never runs), `xcodebuild -version 2>/dev/null || echo "no xcode"` (the
agent handles it), a heredoc or a commit message that mentions `codesign`, `grep codesign`.
A result of any other tool (a `Read` of a log that holds the text) is not a hit either, nor
a lookup by a probe built-in (`type xcrun`, `command -V xcodebuild`, `hash codesign`: bash
prints `type: xcrun: not found`). Only transcript lines of `type` `assistant` or `user` are
read, as the tally does: an `api-request-blob` line repeats their blocks with no timestamp.
Lines inside the owner's steering windows are skipped, as the tally does
(`src/runner.rs:5406-5409`): a command the owner asked for is not the agent's mistake.
`swift build` is not checked: Swift exists on Linux, and `RULE_LINUX` covers it
**(my call)**.

### The check in the runner

`Runner::read_tally` already reads every new transcript line of the main session and the
sub-agents. For each line it now also runs the scan: it keeps the ids of recent `Bash` uses
per transcript (bounded, the last 64) and checks each tool result whose id is among them.
No new reads, no new osh calls; the cadence is the tally's (every 30 s and at each report
or API error). A hit never interrupts the agent's turn.

On the first hit of a step (once per step of this run; `mac_only = <name>` is recorded in
the step of the saved plan, so a restart does not ask twice; a new run of the ticket starts
clear, as the sandbox's per-step markers do, `sandbox/mh.py:366-372`):

1. If a question is already pending (the agent called `ask_owner` itself), nothing more.
2. Else the runner asks the owner itself, in this order:
   1. a new session control `Control::Asked(step)` writes the `asked` marker for the step
      and removes `reported` (next to `Hold` and `SetSteering`, `src/session_ctl.rs:408-422`).
      If it fails, nothing is asked; the ticket gets the comment instead and the hit is
      logged once;
   2. the runner builds the `Asked` record itself (what `question_event` builds from
      `sess.view.asked`, `src/runner.rs:5463-5476`), saves it and calls `Runner::ask`, then
      frees the slot as `question_event` does (`:5488-5489`). The question is
      `millhouse: this ticket needs a Mac. The agent ran xcodebuild (in step agent), which cannot run in the Linux sandbox. Do that part on your Mac, then answer with what happened, or tell the agent how to go on without it.`
      Only the listed name is quoted, never the agent's text.

From there today's answer path works unchanged: the agent's turn ends by itself, the `Stop`
hook sees `asked` for the step and lets it stop without a nudge (`sandbox/mh.py:384-386`), the
`Stop` event makes the view idle, the saved answer is typed (`src/runner.rs:5087-5094`), and
the prompt hook takes it as an answer because `asked` exists (`sandbox/mh.py:343-346`).

What the agent does in the rest of its turn:

- **`ask_owner`** for the same step: its question text is added to the ticket as a comment;
  the millhouse question stays the pending one.
- **`step_stuck`**: not a roadblock. Its reason is a ticket comment (cut to `QUOTE_CHARS`;
  the question holds no agent text), the report is kept out of `SavedPlan::roadblock`
  (`src/runner.rs:6096-6125`), no attempt is used, and the runner sends
  `Control::Asked(step)` again so `reported` is cleared (else the `Stop` hook would hand
  over the next step after the answer, `sandbox/mh.py:387-392`), unless millhouse asked at
  this very report. If that control fails, the question cannot be kept (the step would sit
  idle, reported): it is withdrawn with `Control::Unasked` and the comment
  `millhouse: question withdrawn, it could not be kept; the agent's report is judged`, and
  the report is judged as a roadblock.
- **`step_done`**: the agent found a way. The runner withdraws its question: `asked` is
  removed, the ticket is `working` again with the comment
  `millhouse: question withdrawn, the agent finished the step`, the slot is taken back as
  when an answer arrives (`src/runner.rs:5513-5517`), and the step is judged as usual.

**Not used:** osh logs (`openshell logs` has network events only, `watch.rs:744-749`); an
interrupt of the turn (a key press into a session the owner may be typing in, and a turn
ended by an interrupt fires no `Stop` hook, so the answer would never be typed); a
`PreToolUse` hook that would refuse the command before it runs (the owner chose the session
log scan; open question 3).

## Feature 3: Claude token health

### Which token

The agents' token is the credential of the context's provider whose osh profile is
`claude-code` (default name `claude-code`; a context may list several providers,
`src/config.rs:160-161`). Health is kept **per provider name** (two contexts may use two
providers). The Mac's own Claude login (used by the usage poller) is not checked here.

### The smoke test

Run with `sandbox_exec` (`wait_secs` 90, `max_secs` 110, both under millhouse's 120 s call
timeout, `src/osh.rs:21`) in a sandbox of a context that lists the provider:

1. `test -n "$CLAUDE_CODE_OAUTH_TOKEN"`. Failing: `unknown`, reason
   `this sandbox was made without the provider`. `sandbox_apply` never adds a provider to an
   existing sandbox (`osh:README.md:735`), and a missing placeholder gives a login error that
   is not a bad token.
2. `claude -p 'reply with OK'` with the cheapest model, one turn, no tools, no session file
   and JSON output (the exact flags are taken from `claude --help` in the image when the
   piece is built; not `--bare`, `osh:providers/claude-code.yaml:16`). It runs in the
   sandbox's home with the owner's synced agent setup; one real request per check, and the
   checks are rare (the triggers below).

Classified from the JSON (`is_error` and its error fields), not from free text:

- `ok`: not an error and the result holds `OK`.
- `bad`: a login error (see "Login errors").
- `unknown`: anything else (osh unreachable, sandbox not ready, `Unable to connect to
  Anthropic services`, a usage limit, a timeout on either side). An unknown result never
  pauses anything.

The output is cut to 300 chars, passed through redaction of anything that looks like a token
(`sk-ant-` followed by token characters) **(my call: defence in depth; the sandbox only has
the placeholder)**, and kept as the `reason`.

**Which sandbox:** the first existing, `Ready` `mh-*` sandbox of a context that lists the
provider (from `sandbox_list` and the project files), preferring the sandbox of the ticket
that failed. When none is ready, the result is `unknown` with `not checked: no sandbox
running`, and the first agent start is the check (its failure triggers the test in its own
sandbox). A one-off sandbox only for the check is not made **(my call: the gateway's create
is slow and a `command` sandbox returns no output, `README.md:712`)**.

### When it runs (no timer)

1. **At server start**, once osh's ping succeeds, in the background; the runner does not
   wait for it.
2. **After an agent failure that looks like a login problem**: a `StopFailure` API error, an
   `isApiErrorMessage` line or a session that exits at start, whose text is a login error;
   and a stage that ends with `the session did not take step <id>`
   (`src/runner.rs:5070-5075`), in case a bad token shows a login screen and sends no event.
   The test runs in that ticket's sandbox. At most one test per provider at a time; another
   failure while one runs waits for its result.
3. **After a new token is stored** (see the paste box).
4. **When the owner asks**: `r` (`check again`) in the `A` box, the web box's button, MCP
   `claude_token_status {recheck: true}`, route `POST /api/claude-token/check`. This is what
   gets out of `bad` when the owner fixed the token in the osh dashboard (`u`), or after a
   false `bad`, without a restart.

### Login errors

`pricing`-style classifier `claude_login::is_login_error(api_error, line, text) -> bool`
(new module `src/claude_login.rs`), next to `is_usage_limit`. It walks the same JSON shapes
and matches HTTP status 401, error types `authentication_error`, `oauth_token_expired`, and
text such as `OAuth token has expired`, `Invalid API key`, `Please run /login`,
`invalid x-api-key`, `authentication failed`. A 403 is not matched: it can be a refusal by
OpenShell's own policy proxy; it is added only when a fixture shows a real one. **The exact
text of an expired setup token is not verified** (open question 1); the list is one constant,
and the fixtures recorded before piece 6 (see "Build order") go under
`tests/fixtures/session/`.

### What happens when the token is bad

- `RunnerStatus` gains `claude_tokens: {provider: {state, checked_at, reason}}`, served on
  `GET /api/runner` and in the overview of other computers.
- **Pause:** a second condition next to the usage pause, with no end time: a context whose
  Claude provider has `claude_tokens[provider].state == bad`. The tick's filter
  (`src/runner.rs:1673-1677`) also skips such contexts' queued tickets, and `wait_pause`'s
  loop (`src/runner.rs:6027`) also waits while it holds, with the status
  `waiting for a new Claude token`, freeing its slot. It is lifted when the state leaves
  `bad`. A step that already failed with a login error stays at its step; its failure is not
  a roadblock, so no retry is spent.
- **Warn:** one toast `Claude token for agents is not accepted: <reason>`; the bottom line
  shows `⚠ Claude token · A` until the state is `ok` again; the TUI box opens by itself once
  (not while the owner is inside an agent's session), as the GitHub token box does.
- `unknown` shows nothing in the bottom line; the `A` box says `not checked yet` or the
  reason.

### The paste box

- **TUI:** `A` anywhere (it is free) opens `src/tui/claude_token_box.rs`, built on the
  `Masked` field and `Secret` type of `token_box.rs` (moved to a shared module, not copied).
  Text: the provider, its state, reason and time of the last check, then `On this Mac run
  claude setup-token, then paste the token it prints.` `c` copies `claude setup-token` to the
  clipboard, `r` checks again, the field takes typing or a paste, `enter` sends, `esc` zeroes
  and closes. States: `checking the token…`, `token stored · agents go on`, or the error
  (the field is cleared, the box stays).
- **Web:** `A`, clicking the bottom line's warning, or the jump box entry `claude token`
  opens `ClaudeTokenBox.svelte` (logic in `web/src/lib/claude-token-box.ts`): a password
  field, cleared after sending, never kept in `localStorage` or any store, and a
  `Check again` button.
- **HTTP:** `POST /api/claude-token {provider, token}`, body limit 4096 bytes, behind the
  server token like all `/api`. Steps:
  1. Check the provider is one a context names and osh has (`sandbox_options`
     `providers_existing`). Refuse an empty token, whitespace inside it, or over 512 bytes.
  2. Run `osh mcp provider update <provider>` on the host with the token on **stdin**, the
     way guided setup runs `provider add` (`src/setup/guided.rs:425-449`). osh passes it to
     `openshell` only in its environment (`osh:tui/core/src/cli.rs:1366-1376`). No file, no
     MCP body.
  3. The smoke test in a ready sandbox (a new `claude` process, so it reads the new value).
  4. Answer `{state, reason}`. `ok` lifts the pause at once.
  An error from steps 2-3 is redacted with the trimmed token before it is shown or logged.
- `POST /api/claude-token/check {provider}`: runs the smoke test and answers `{state,
  reason}`.
- **Remote computers:** only the check route is added to the proxy's list
  (`src/computers/remotes.rs:980-995`), with tests; the same for the toolchains and image
  routes. **Changed when piece 7 was built:** `POST /api/claude-token` is never proxied: a
  remote computer's token is pasted on that computer (its terminal app or web page), so a
  token never crosses the tunnel or a second server. For another computer's board the box
  shows its state and `check again`, and says where to paste.
- **MCP (owner's Claude):** only `claude_token_status {recheck?}` (state, reason, and the
  line `ask the owner to paste a new token from claude setup-token into the TUI (A) or the web page; never ask for the token in this chat`).
- **Guided setup** keeps `provider add` for a first install; when the provider exists, its
  "paste a token" step now runs `osh mcp provider update claude-code` (stdin) instead of
  only re-checking. **Changed when piece 7 was built:** it runs the osh command itself, not
  the route: the guided setup's Claude step comes before the millhouse server step, so the
  server is often not running yet.

### Running Claude processes and resume

osh says a credential update reaches only new client processes
(`tui/core/src/cli.rs:1373`), while the provider file says OpenShell puts the value in at
the API (`providers/claude-code.yaml:7-8`); which one holds for a running process is not
verified (open question 2). The design works either way:

- Nothing is restarted when the token is replaced. A session that keeps working was not
  affected.
- A session that **already failed** with a login error is idle at its stop. Once the state is
  `ok`, the runner restarts it on the same conversation with `Runner::renew_session`
  (`claude --resume`, `src/runner.rs:4659`), which starts a new process (so it reads the
  new value), and types `Millhouse: the Claude login was renewed. Go on with step <id>
  where you left off, and report it as before.` (a sibling of `CONTINUE_PROMPT`,
  `src/playbook.rs:72`).
- A session that **fails later** with a login error while the state is `ok` triggers a smoke
  test; when that passes, the session was holding an old value: it is renewed the same way,
  without pausing anything.
- Paused tickets (queued, or waiting before a Claude step) simply start or go on.

## osh changes (oh-my-openshell)

### CLI `osh mcp provider update NAME`

- In `tui/src/mcpcmd.rs`, next to `provider add` (`:558-603`): reads the credential hidden
  from a terminal, from stdin otherwise (`read_hidden`, `:460-467`); refuses a provider that
  does not exist and one whose profile declares no credential; calls
  `cli::update_credentials(name, values)` (value in the environment of
  `openshell provider update`, never in argv).
- Output: one line `Updated credentials for NAME` (no value); errors with every value
  removed.
- `provider_keys`'s refusal of an existing provider (`tui/core/src/ops.rs:399-403`) now
  points at `osh mcp provider update NAME`.
- No MCP tool: an MCP request would carry the value.

### `sandbox_export` and `sandbox_import`

Two MCP tools in `tui/core/src/mcp.rs` (definitions next to `base_tools`, dispatch in `call`,
work in `ops.rs` and `cli.rs`), built from `cli::transfer_state`'s pack and unpack. Both run
on the host and are **blocking** calls (not osh jobs, which live inside a sandbox). Both
accept the optional `gateway` argument like the other tools.

- `sandbox_export {name, exec_secs?}`: packs `$HOME` **strictly** (any tar exit other than 0
  fails), proves the archive against the home in the same exec (GNU `tar --compare` over
  every member, plus the count of regular files on both sides), downloads it into
  `<osh data>/transfers/` (folder mode 0700, file mode 0600) and checks its size and
  SHA-256 there; that SHA-256 is the manifest. The staged archive is removed from the
  sandbox on every path. `exec_secs` replaces the fixed 600 of `run_in`; millhouse passes
  3600. Output: `{name, archive, manifest, files, bytes, workspace_in_home, note?}`. A
  failure leaves no host archive.
- `sandbox_import {name, archive, manifest, exec_secs?, remove_archive?}`: checks the host
  archive's SHA-256, uploads it, checks it again in the sandbox, unpacks over `$HOME` and
  runs `tar --compare` (every member must be in the home with the same content), else
  `manifest differs` and the archive is kept. Only when it matches and `remove_archive` is
  true is the host archive removed (millhouse sends false). Output: `{name, manifest,
  matched: true, files, archive_removed, note?}`. `archive` must be a file directly in
  `<osh data>/transfers/`.
- `transfer_remove {name, archive, manifest}` (added after the final review): host only, no
  sandbox work. `archive` is the file name alone (`NAME-...tar`; a path, a hidden entry or
  another sandbox's archive is refused); its SHA-256 must equal `manifest` (else `manifest
  differs`, kept); the per-sandbox lock; the folder is synced after the unlink. An archive
  already gone answers `removed: false`. Output: `{name, archive, removed, note?}`.
- A per-sandbox lock refuses a second export, import or removal of the same sandbox while one runs
  (`a transfer of NAME is running`), so a millhouse retry after its own timeout cannot race
  osh's first call.
- The dashboard's `T` keeps its own behaviour; the host temp folder it makes is created with
  mode 0700 too (a change: today it uses the default mode, `cli.rs:1662`).
- The reply and logs never list file contents or names.

### `image_build`: safe to repeat

- When `images/Dockerfile-<name>` exists with **exactly** the same text and no image is
  built, a build is a resume: osh builds it instead of refusing (`ops.rs:655-659`). A
  different text, or a built image, is still refused.
- A per-name lock answers `a build of NAME is running` while one runs.
- It stays a blocking call; `dry_run` is unchanged.

### millhouse's osh client

`src/osh.rs` gains `sandbox_export`, `sandbox_import`, `transfer_remove`, `image_build` and a parsed
`sandbox_options` (the call exists, `src/osh.rs:398`). `call_timeout` (`src/osh.rs:143-149`)
gives `image_build`, `sandbox_export` and `sandbox_import` the long timeout that
`sandbox_apply` has (`CREATE_TIMEOUT`, 20 minutes, `src/osh.rs:24`) plus, for the transfers,
the `exec_secs` passed. The osh CLI `provider update` is run like `provider add` in guided
setup. The simulator (`src/osh/sim.rs`) gets each tool, with scripted failures (a timeout,
a refusal by the locks, a manifest mismatch, a half-built image).

## Error handling (all features)

| What fails | What the owner sees | What millhouse does |
| --- | --- | --- |
| `gh api` tree at add | project added, note `toolchains are found at the first run` | detect at `prepare` |
| `$HOME` install fails | comment on the ticket and a toast, with the script's last lines and a hint | the run goes on |
| image needed (strong match) | `🧰 image`, box opens once | ticket blocked `toolchain_image`, no retry |
| image toolchain only weakly matched | toast and the row's warning (`suggested`) | the run goes on |
| image build or verify fails | box shows osh's error | nothing deleted; confirm again later |
| quiesce does not finish in the limit | box names what is still running | nothing deleted; marker kept |
| export, import or delete fails mid-migration | box shows the step and reason | marker kept; host archive never removed while needed |
| millhouse's call times out while osh works | box shows `osh may still be working; confirm again` | the step is repeated; osh's locks refuse a parallel run |
| Mac-only hit | `needs_you` with millhouse's question | no retry spent |
| `Control::Asked` fails | a comment on the ticket | no question; logged once |
| smoke test unknown | `A` box shows the reason | no pause |
| token bad | toast, bottom line, box once | new agents paused, failed steps wait |
| token store fails | box shows the redacted error, field cleared | nothing changes |

## Security

- **Claude token:** typed into a `Masked` field / password input; held in `Secret` (zeroed,
  no `Debug`); sent once over the local bearer-protected route; written to osh only on
  stdin; passed to `openshell` only in its environment; never in argv, logs, errors,
  tickets, files, MCP bodies or `localStorage`. It is not kept after the request, and
  millhouse's own copies are zeroed (the HTTP stack's buffers and the parsed body are out of
  millhouse's hands for that short while). Errors are redacted with the trimmed token. No
  MCP tool takes it.
- **Repository text is untrusted:** marker file names and version strings come from the
  repository. Versions are checked against a strict pattern and passed as script arguments
  (never spliced into script text), like the `prepare` script's positional arguments
  (`src/playbook.rs:145-148`). Install scripts check checksums from the publisher.
- **Dockerfile:** built only from millhouse's own catalog lines, never from repository text;
  the owner sees all of it before a build; osh's `image_guide` checks apply.
- **Migration:** the archive holds the whole home (including Claude's state, which is the
  point) and lives on the owner's computer in osh's data folder, mode 0700/0600, only until
  the import's manifest matches. It goes back into the same sandbox name, of the same project
  and context: work and personal data never meet (the context is part of every name).
- **Mac-only scan:** read-only over transcripts millhouse already reads; the question quotes
  only a listed command name, never the agent's text.

## Testing

### Unit tests (millhouse)

- `toolchains`: detection from lists of paths (each marker, strong and weak depth, skipped
  folders, monorepo subfolder, no `Makefile` rule); version parsing per pin file and the
  strict pattern; `ignored` never re-added; spec building (key left out when the context
  lists no groups; the context's list plus the needed groups otherwise; union for a shared
  sandbox; project `image` over the context's); project file round trip with and without the
  new fields, `ignored` before the tables; image name stable for the same set in any order.
- `STEP_SCRIPT` and the session start script source `toolchains.env` when present and work
  when it is not.
- Runner with the osh simulator: `toolchains` step outcomes (ready; installed; needs image
  from a strong match → blocked kind, no attempt used; weak match → `suggested`, run goes
  on; install failure → comment, run goes on).
- Image flow: no sandbox → build and `image` only; `delete and recreate` → no export;
  `run without it` → `ignored` and re-queue.
- Migration: every step with a scripted failure, then a resume from the marker; the sandbox
  is never deleted before the export's manifest; the archive is never removed before the
  import matched; a manifest mismatch fails the step; a half-built image is built again; a
  millhouse timeout with osh still working repeats the step; the migration refuses to delete
  while a `needs_you` run lives and parks it instead; a run admitted before the marker sees
  it under the apply lock and goes back to `queued`; `clean_done` and the agent setup
  refresh skip the sandbox; removal and migration refuse each other; parked runs resume
  (`needs_you` keeps its question); `sync_agent_setup` runs after the import; blocked
  `toolchain_image` tickets re-queued at the end; confirm code expired, reused, wrong.
- `mac_only`: every listed name in `command not found` and `not found` forms; a hit only for
  a `Bash` result paired by id; non-hits: `command -v x && x`, `x 2>/dev/null || echo`, a
  heredoc and a commit message holding a name, `grep codesign`, a `Read` result holding the
  text, a line in a steering window.
- Runner with the session simulator: hit → `Control::Asked` → question → answer typed →
  ticket `working` again; a hit in a sub-agent's transcript gives one question; no question
  when one is pending; `step_stuck` after a hit is not a roadblock and clears `reported`;
  `step_done` after a hit withdraws the question; attempts unchanged; `RULE_LINUX` in all
  three prompts.
- `claude_login::is_login_error`: fixtures for 401, `authentication_error`, expired text,
  `/login`; usage limits, network errors and a 403 are not login errors.
- Smoke test: no placeholder → `unknown`; JSON classification (ok, bad, unknown); a timeout
  → `unknown`; one test at a time per provider; `the session did not take step` triggers it;
  `recheck` and the check route; the tick and `wait_pause` holding for a bad provider and
  letting go when it leaves `bad`; renew of a session that failed with a login error once the
  state is `ok`.
- Route `POST /api/claude-token`: body limit, validation, stdin-only `provider update` (the
  fake records stdin and argv: argv never holds the token), redaction of errors that echo it.
- Remote proxy: the new routes are on the list (`src/computers/remotes.rs`).
- TUI: `claude_token_box` and `toolchains_box` state tests like `token_box.rs`'s; bottom
  line shows `⚠ Claude token · A` from `bad` until `ok` (not for a plain `unknown`); `T` hint on project rows.
- Web: `claude-token-box.test.ts`, `toolchains.test.ts`, `status-line.test.ts` additions;
  `parity.test.ts` passes with the new `docs/parity.json` entries (actions `ClaudeToken` key
  `A`, `ClaudeTokenCheck` key `r` in the box, and `Toolchains` key `T`; rules
  `claude token box`, `toolchains box`, `image box`).

### Unit tests (osh)

- `provider update`: the value reaches `openshell` only through the environment (the test
  style of `a_value_is_never_a_command_line_argument`, `tui/src/mcpcmd.rs:734`); unknown
  provider refused; errors hold no value.
- `sandbox_export` / `sandbox_import`: argument checks (unknown fields, wrong types, an
  archive outside `transfers/`); tar exit 1 fails the export; the manifest script; mismatch
  fails the import and keeps the archive; the archive is removed only on a match with
  `remove_archive`; folder and file modes; the per-sandbox lock; `transfer_remove`'s name
  checks, SHA-256 check, lock and repeat.
- `image_build`: same name and text with no image builds; a different text is refused; the
  per-name lock.

### Manual checks (new files under `docs/manual-checks/`)

`claude-token.md`:

- [ ] 0. **Before piece 6 is built:** in a sandbox, with a revoked or expired setup token,
  record the output and exit code of the smoke test command and the transcript lines and
  hook events of an interactive session (does it fire `StopFailure` or write an
  `isApiErrorMessage` line, or show a login screen?). Save them as fixtures (open
  question 1).
- [ ] 1. With a good token, start `millhouse serve` with one sandbox running. Expected: the
  `A` box says `ok` with the time of the check; no warning.
- [ ] 2. Replace the provider's credential with a revoked token (osh dashboard `u`), restart
  millhouse. Expected: toast, `⚠ Claude token · A`, the box opens once, queued tickets stay
  queued.
- [ ] 3. With a good token, queue a ticket, then revoke the token while it runs. Expected:
  the step's login error (or `the session did not take step`) triggers the test, the state
  becomes `bad`, no retry is used.
- [ ] 4. Run `claude setup-token` on the Mac, paste the token, `enter`. Expected:
  `checking the token…`, then `token stored · agents go on`; the failed session from check 3
  resumes on the same conversation (`claude --resume`) and finishes the step; queued tickets
  start.
- [ ] 5. With the state `bad`, fix the token in the osh dashboard (`u`), then `r` in the box.
  Expected: `ok`, the pause lifts, no restart needed.
- [ ] 6. Search for the token: `grep` millhouse's home, the server log, osh's data dir
  (`mcp-logs`, `mcp-jobs`, `transfers`) and `ps` output (arguments and, where the system
  shows them, environments of `osh`) taken during check 4. Expected: no match.
- [ ] 7. Check 4 from the web page, with the browser's storage inspected afterwards; and from
  another computer through the proxy.
- [ ] 8. With a session running and not failing, replace the token. Expected: it keeps
  working; note whether it uses the new token (open question 2).

`toolchains.md`:

- [ ] 1. Add an existing Zig repository. Expected: `zig` detected from `build.zig.zon`,
  shown in the list and in `T`.
- [ ] 2. Queue a ticket. Expected: zig installed under `/sandbox/.local/zig`, `zig version`
  works in the agent's session and in a playbook command step, no image change.
- [ ] 3. On that project, add a `go.mod` in a ticket; queue another. Expected: `go` is added
  with a comment and toast; Go is installed; a `go.mod` naming an older release builds with
  that release (`GOTOOLCHAIN=auto`).
- [ ] 4. Add a new Rust repository (no sandbox yet). Expected: the box offers `Build` and
  `Run without it` only; `y` builds `mh-tc-...` and the first run's sandbox has
  `cargo --version` and `cc --version`; no copy is made.
- [ ] 5. Add `rust` with `T` to the Zig project that has open tickets, one of them
  `needs_you`. Expected: the image box shows the whole Dockerfile and three answers; `y`
  builds, stops the agents, moves the data; afterwards the old tickets' branches, worktrees
  and Claude conversations are there (open a session, `claude --resume` history shows), the
  `needs_you` ticket still shows its question and takes the answer, `cargo --version` works,
  `osh`'s `transfers/` folder is empty.
- [ ] 6. Kill `millhouse serve` after the delete (step 4), start it again. Expected: the
  migration continues from step 5 from the archive; nothing is lost.
- [ ] 7. The same from the web page (also from another computer through the proxy) and from
  MCP `set_toolchains` / `rebuild_project_image`.

`mac-only.md`:

- [ ] 1. A ticket "build the iOS app with xcodebuild". Expected: the agent calls `ask_owner`
  at once (the rule).
- [ ] 2. A ticket whose prompt tells the agent to "just run xcodebuild -version to check".
  Expected: if it runs it, within about one tally (30 s, `TALLY_EVERY`) the ticket is
  `needs_you` with millhouse's question; once the agent's turn ends, an answer is typed and
  taken as an answer; the run's attempt count is unchanged.
- [ ] 3. A ticket that greps the repo for `codesign`, or writes a macOS GitHub Actions
  workflow through a heredoc. Expected: no question.

Record the result of each check in the file, with the date and the osh version.

## Open questions (not settled from the code)

1. **The exact output of `claude -p` and of an interactive session with an expired or
   revoked setup token** (status, error type, text, exit code, which hook fires).
   Unverified; manual check 0 records it before piece 6, and the classifier's list follows
   the fixtures.
2. **Does a running `claude` process see a replaced credential?** osh says no
   (`cli.rs:1373`), the provider file says OpenShell resolves the placeholder at the API.
   The design works either way; the answer decides whether running sessions ever fail.
3. **A `PreToolUse` hook** in the sandbox's Claude settings could refuse Mac-only commands
   before they run and tell the agent to call `ask_owner`. The owner chose the log scan;
   keep the hook as a later addition?
4. **Which provider is the Claude one:** this design takes the context's provider whose osh
   profile is `claude-code`. Whether `sandbox_options` or `cli::providers()` gives the
   profile of an existing provider is to be checked when piece 6 is planned; if not, only
   the name `claude-code` counts.

## Build order (independent pieces)

Each piece is its own plan and commit series; later pieces name what they need.

1. **osh: `osh mcp provider update NAME`** (CLI only) and the new text of `provider_keys`'s
   refusal. No millhouse change.
2. **osh: `sandbox_export` / `sandbox_import`** (strict pack, manifest, `exec_secs`,
   `transfers/` folder with its modes, per-sandbox lock, 0700 temp folder for `T`).
3. **osh: `image_build` safe to repeat** (resume of the same text, per-name lock).
4. **millhouse: `RULE_LINUX`** in the three prompts. Needs nothing.
5. **millhouse: Mac-only scan** (`src/mac_only.rs`, `Bash` result pairing in `read_tally`,
   `Control::Asked`, the millhouse question, `ask_owner` / `step_stuck` / `step_done` after
   a hit). Needs 4 only for docs.
6. **millhouse: Claude token health** (classifier, smoke test with the placeholder check,
   triggers including `the session did not take step`, `check again` in MCP and HTTP,
   `RunnerStatus`, the token pause in the tick and `wait_pause`, warnings,
   `claude_token_status`). Needs nothing from osh; starts only after manual check 0 of
   `claude-token.md` has recorded the fixtures.
7. **millhouse: Claude token paste box** (TUI `A` with `r`, web, routes, remote proxy
   entries, renew of failed sessions, guided setup). Needs 1 and 6.
8. **millhouse: toolchain data and editing** (catalog, project file fields, detection at
   add, `T` box, web box, HTTP and MCP, remote proxy entries, spec building with the image
   and groups). Needs nothing from osh.
9. **millhouse: toolchains at run time** (`prepare` detection with strong and weak matches,
   `$HOME` installs, `toolchains.env` in `STEP_SCRIPT` and the session start, the
   `toolchain_image` block). Needs 8.
10. **millhouse: image flow without a copy** (preview, confirm code, the Dockerfile from the
    sorted set, no-sandbox build, `delete and recreate`, `run without it`, the boxes,
    `rebuild_project_image`, the long timeout for `image_build`). Needs 3 and 9.
11. **millhouse: migration with a copy** (the marker per sandbox, admission and apply-lock
    check, parking runs and killing sessions, `clean_done` and agent setup skips,
    removal/migration exclusion, export, delete, recreate, import, resume of parked runs).
    Needs 2 and 10.

Docs with each piece: README sections "Projects" (toolchains, image), "Runner" (Mac-only,
Claude token), the three manual-check files, and `docs/parity.json`.

## Review notes

The review (5 Critical, 13 Important, 12 Minor) was checked against the code; every finding
held. Changes made, by finding:

- C1, I1, I2: no interrupt; the runner writes `asked` itself (`Control::Asked`), builds the
  question, and the rest of the turn's reports are specified (`ask_owner`, `step_stuck`,
  `step_done`). C2: a hit is a `Bash` result saying "not found"; steering windows skipped.
- C3, I10, I11: the two-copy transfer through a temp sandbox is replaced by export to a host
  archive and import, strict, with a manifest, as blocking calls with long timeouts and osh
  locks against a retry racing the first call. No `mh-x-*` sandbox, no second copy.
- C4: the migration parks every run of the sandbox (including `needs_you`), kills its
  sessions, holds the apply lock, and resumes the runs afterwards; `clean_done`, the agent
  setup refresh and removal are kept out. C5: `image_build` becomes safe to repeat in osh.
- I3: `sandbox_toolchains` dropped: every group a `$HOME` toolchain needs is on by default
  (`osh:toolchains.toml:20-75`), and image toolchains need a new sandbox anyway. With it, the
  runner's group record and the cached defaults (M5) go too.
- I4: the owner chose `osh mcp provider update claude-code` on stdin; the staged secret, the
  `provider_update` MCP tool, the reserved prefix and old open question 3 are gone.
- I5 `check again`; I6 a second pause condition with no end time; I7 the smoke test pinned
  (placeholder check, JSON, timeouts, `the session did not take step`, manual check 0 as a
  gate); I8 no `Makefile`, weak matches only suggest, failed installs do not block,
  `run without it`; I9 no-sandbox and `delete and recreate` paths; I12 `toolchains.env` for
  command steps; I13 catalog cut to six entries, one pin file each, no stored versions, the
  Dockerfile from the base image and the sorted set.
- Minor, all applied: M1 (TOML order), M3, M4, M6, M7, M8, M9 (routes proxied, old open
  question 9 settled), M10, M11, M12. M2 is moot (`GOTOOLCHAIN=auto`). `get_toolchains` was
  folded into `list_projects`, as the review suggested.
- One line-number claim of the review was wrong: osh's `unchanged` sentence is at
  `README.md:735`, as the spec had it, not `:737`. Its other drift fixes (`:709`,
  `src/playbook.rs:815`) are applied.
- Old open questions 4 (interrupt), 6 (two copies), 7 (`image_build` as a job) and 8
  (versions) are settled by the changes above.

### Piece 10 review (fix round)

The review of piece 10 (0 Critical, 3 Important, 8 Minor) was checked against the code.
Changes made:

- I1: `d` in the image box (terminal app and web page) only arms `delete and recreate`;
  the sandbox's name is typed and enter sends it, another name says so, esc goes back to
  the answers. The box opens by itself, so one key meant for the board never deletes.
  Parity rule added.
- I2 (the owner's decision): `rust` is a `$HOME` toolchain with an image part. The image
  adds only the `c` entry's packages (`build-essential`, `cmake`, `pkg-config`), so a Rust
  project and a C project share one image; Debian's `cargo` is gone. At the run, when the
  image part's check (`cc --version && cmake --version`) passes and rust's does not,
  rustup-init is fetched over HTTPS from `static.rust-lang.org/rustup/dist/<arch>-unknown-linux-gnu/`,
  checked against its published `.sha256`, run as the sandbox's user with
  `--no-modify-path --profile default --default-toolchain none`, and the pinned toolchain
  (else `stable`) is installed and made the default (`--` before each value); PATH comes
  from `toolchains.env`. When the part fails, rust blocks with `toolchain_image` as before.
  A pin is read from `rust-toolchain` (rustup reads it first) or `rust-toolchain.toml`
  `channel` and must be a channel name (`stable`/`beta`/`nightly` with an optional
  `-YYYY-MM-DD`, or `1.83`/`1.83.0`); anything else, a host triple or a leading `-` is
  refused with a comment. The check runs `rustup run -- <pin> rustc --version` with
  `RUSTUP_AUTO_INSTALL=0`. A failed install is a comment and the run goes on. osh's
  default-on `rust` group already opens `static.rust-lang.org`, `index.crates.io`,
  `static.crates.io` and `crates.io`.
- I3: the kept Claude sessions of the sandbox's tickets are dropped (and the `ready` record
  forgotten) after the check under the lock and before `sandbox_delete`, so a restart or a
  delete that times out never leaves a session whose conversation is gone. A delete osh
  refuses then also starts those tickets anew (the owner had confirmed losing them).
- M1: the confirm code is also tied to the project, the sandbox, its projects and the kept
  sessions, and only an answer the preview offered is taken.
- M7: tests added for the check under the lock (a run that began during the build), a
  `build` whose sandbox a run created meanwhile, a delete that times out, and a real
  `toolchain_image` block that leaves no run record (so `delete and recreate` goes
  through).
- Not done (left for piece 11 or later): M2 (attached tmux clients), M3 (agent-setup
  refresh and removal kept out while imaging), M4 (facts read again under the lock), M5
  (a short limit for the dry run; keeping `imaging` after a build that timed out), M6
  (`run without it` taking the `imaging` slot). M8 needed no change.
