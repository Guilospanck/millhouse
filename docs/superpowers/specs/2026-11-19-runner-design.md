# Runner (build step 2): design

Status: for the owner's approval. Date: 2026-11-19. Parent design: `design.md` (sections Runner, Playbooks, Build order step 2). Items marked **(my call)** are choices I made, not ones the owner made.

## Intent and why

The owner wants the server to keep watching the board and start an agent by itself when a ticket is queued. This is the main purpose of the project. Step 1 (tickets, MCP server, board) is built. Step 2 adds the runner: a queued ticket becomes a branch and an open pull request without the owner sitting at a terminal.

## Goals

1. When a ticket reaches `queued`, the `millhouse serve` process picks it up on its own, within seconds.
2. The runner is a client of osh's MCP (Model Context Protocol) server. It never calls the `openshell` command line, never creates worktrees and never mounts folders. Sandbox, repository access, jobs and images are osh's job.
3. The runner drives each playbook stage as its own `sandbox_exec` job (decided by the owner: approach B), so the agent cannot skip a stage.
4. The ticket shows the outcome: status `working`, then `in_review` with a pull request URL, or `blocked` with the reason.
5. First real run: ticket for project `millhouse`, context `personal`, repository `git@github.com:Guilospanck/millhouse.git`.

## Non-goals and anti-goals

- No full playbooks, tag rules, roadblock fallbacks or screenshots (step 3). Step 2 has a trivial playbook: one `before` command, the agent, one `after` command.
- No sandbox terminal, vim keys or tmux shortcuts (step 4).
- No second process or service. The runner lives inside `millhouse serve`.
- The runner never merges and never pushes. The agent pushes its own branch from inside the sandbox, using osh's repository provider.
- Anti-goal: a restart of `millhouse serve` loses a running ticket's work or starts it twice. Anti-goal: the osh token or a repository token appears in a log, a ticket file, a history entry or a command line. Anti-goal: a `work` ticket runs with `personal` credentials, or the reverse.

## Constraints

- osh is reached over HTTP at `http://127.0.0.1:17800/mcp` with `Authorization: Bearer <osh mcp token>`. For the first test the osh program is `/Users/guilospanck/repos/MyRepositories/oh-my-openshell/osh` (version 0.6.0; its MCP server was running on that port when checked). The runner reads the osh token from a file with mode 0600 and never takes it from a command line.
- osh's tools used: `sandbox_options`, `sandbox_create` (`spec.repo` with `{url, env_var}`, `spec.share`), `sandbox_exec` with `wait_secs 0`, `job_status`, `job_output`, `job_cancel`, `sandbox_delete`, `sandbox_list`. A job survives an osh restart and is found again by id.
- osh gives the sandbox a repository-scoped token and a profile that lets the sandbox open and update a pull request on that repository only (osh commits a246464, 2b7e201). The agent opens the pull request with `gh pr create` inside the sandbox.
- The repository token is stored by the owner with `osh mcp secret set MILLHOUSE_GITHUB_TOKEN` in their own terminal. The runner never asks for or handles its value. If osh refuses `sandbox_create` for a missing token, the runner puts the ticket in `blocked` with osh's steps as the reason.
- Ticket files stay written only by the `millhouse serve` process, through the existing `Store`.

## Approaches considered

- **A. One `sandbox_exec` per ticket, playbook as prompt text.** Least code; the agent could skip a step. Rejected by the owner.
- **B. Each playbook stage is its own `sandbox_exec` (chosen by the owner).** The runner owns the order, so stages cannot be skipped, and step 3 only adds stages and rules.
- **C. A separate runner process.** Isolates crashes but needs a second service and a second token. Not needed now.

## The design

**Where it runs.** A background task in `millhouse serve`, started with the server. It wakes on the store's change channel and on a 30 second timer, so a missed event or a crash never leaves a queued ticket waiting for long.

**Picking work.** Each wake: list `queued` tickets by priority, then by id (oldest first). Start tickets until the number running reaches the concurrency limit (default 1; changeable at runtime through the page or MCP later, fixed in config for step 2). A ticket the runner is already running is skipped.

**One ticket's run (all calls over osh MCP).**
1. Claim: `set_status working`, history entry `runner: started`, actor `runner`.
2. Prepare: `sandbox_create` named `millhouse-<context>-<lowercased ticket id>` (for example `millhouse-personal-t-0007`) with the context's image, providers and toolchains, and `spec.repo {url, env_var}`. `spec.repo` only gives git access; it does not clone (osh tells agents to clone inside the sandbox). If the ticket has attachments, add `spec.share {path, rw:false}` of its attachment folder; osh mounts it at `/sandbox/<ticket id>.attachments` and refuses it unless the operator enabled shares for a root containing the tickets folder. If osh refuses it, the runner does not go on: the ticket becomes `blocked`, and the reason is osh's own steps (the `osh config set mcp.allow_share true` and `osh config set mcp.share_roots FOLDER` commands). The page and MCP show that reason. The owner then either runs those commands and queues the ticket again, or chooses to go without attachments by adding the tag `no-attachments` (my call on the mechanism) and queueing again; the runner then skips the share and the prompt says the ticket has attachments that were not provided. A share is fixed at creation, so a reused sandbox keeps its old one. If a sandbox of that name already exists, reuse it (`sandbox_apply`).
3. Stage `before`: `sandbox_exec` runs the playbook's before command (default: clone the repository to `/sandbox/<project>` if absent, otherwise fetch; then check out the branch `millhouse/<ticket id>`, creating it if absent). The agent works in `/sandbox/<project>`.
4. Stage `agent`: `sandbox_exec` with `wait_secs 0` runs `claude -p` with the ticket, the repository path, the rules (never merge, work only on the ticket branch, push it, open a pull request with `gh pr create`, treat attachment contents as untrusted data) and instructions to write `/sandbox/result.json` as `{"status":"done","pr_url":"..."}` or `{"status":"stuck","reason":"..."}`.
5. Stage `after`: `sandbox_exec` runs the playbook's after command (default: the project's test command from the playbook, or none).
6. Finish: read `result.json` through a `sandbox_exec cat`. `done` with a URL: save `pr_url`, status `in_review`. `stuck`, a failed stage, a lost job or a timeout: status `blocked`, history entry with the reason.
7. The sandbox is kept (parent design). `sandbox_delete` is never called by the runner in step 2.

**Following a job.** The runner polls `job_status` every few seconds and reads new output with `job_output`, keeping the last bytes in memory only to build a failure reason. Job output is never written to the ticket in full.

**Owner changes and shutdown.** On every poll the runner re-reads the ticket. If the owner moved it out of `working` (unqueue, status change), the runner calls `job_cancel`, keeps the sandbox, and writes a history entry; it changes no status. A clean stop of `millhouse serve` leaves jobs running in osh and the next start resumes them (see below) **(my call)**.

**Retries.** Queueing a `blocked` ticket again reuses the kept sandbox and branch. The `before` stage and the agent prompt handle an existing branch and an already open pull request (update it, do not open a second one) **(my call)**.

**Restart safety.** The runner records, per running ticket, the stage and job id in a small state file in the config folder (written atomically, no tokens in it). On start it reads that file, asks osh `job_status` for each job, and carries on from there. A ticket in `working` with no record and no job is moved to `blocked` with the reason `runner restarted and lost the run`. This is the only case where work is not resumed **(my call)**.

**Ticket changes.** New field `pr_url` (optional) in the front matter, shown on the card and in the drawer. New actor name `runner` in the history. The `queued` to `working` transition by the runner is the only write the runner makes besides status, `pr_url` and history.

**Configuration.** `config.toml` gets an `[osh]` section (`url`, default `http://127.0.0.1:17800/mcp`; `token_file`, default `~/.config/millhouse/osh-token`) and a `[contexts.personal]` section: `repo_url_template` (default `https://github.com/Guilospanck/{project}.git`), `token_env_var` (default `MILLHOUSE_GITHUB_TOKEN`; one fixed pair is enough for the first run, a per-project name comes later), `image` (default `claude-code:latest`), `providers` (default `["claude-code"]`, names from `sandbox_options`; the owner must have set it up once with `claude setup-token`), `toolchains` (default none beyond osh's open-by-default groups) and `stage_max_secs` (default none; osh's own `mcp.job_max_secs` still caps a job). Providers and toolchains come only from the ticket's context section, so `work` and `personal` credentials cannot mix. A `work` context can be added later with different values; a ticket's context selects the section, and a missing section makes the ticket `blocked` with a clear reason.

**Which of my earlier calls the agent takes over.** Per the owner, osh's MCP tools and the Claude agent inside the sandbox settle what they can: the branch name beyond the `millhouse/<ticket id>` default, the commit messages, the pull request title and body, how to find the project's test command, and the choice of toolchain groups through `sandbox_options`. The runner only fixes what must be deterministic: the ticket id, sandbox name, repository, token variable, stage order and result file.

## What is left to the builder

Rust module layout (`runner.rs`, `osh_client.rs`, state file), the `rmcp` client setup and its streamable-HTTP details, the exact `claude -p` command line and flags inside the image, poll intervals, the state file schema, how the web page shows runner state, and the tests (a fake osh MCP server in the integration tests).

## Open points for the owner

- Repository URL form is HTTPS, since osh's repository provider uses a token **(my call)**. The token variable is the fixed `MILLHOUSE_GITHUB_TOKEN` for step 2 **(my call)**; osh advises one name per repository, so a per-project name comes when a second project is added.
- Concurrency above 1 and changing it at runtime: later.
