# millhouse: agent-first tickets, a runner and a live view

Status: approved by the owner on 2026-11-13. Date: 2026-11-11. Marked **(my call)** = a choice I made, not one you made.

## Why

forge (a previous project) spent two months rebuilding sandboxing, credential handling and verification that OpenShell and `osh` (oh-my-openshell) already provide, and never gave a visible, usable workflow. This project keeps the useful idea (a production line that takes tickets to pull requests without constant attention) and drops the rest. The owner talks to their own Claude, which manages tickets; a background runner does the work in OpenShell sandboxes; a local page shows what is happening.

## Goals

1. **Tickets.** A small, good-looking ticketing system with only what is needed.
2. **Agent-first.** Everything about tickets can be done by talking to an agent through an MCP (Model Context Protocol) server. The page is a second window onto the same data.
3. **Runner.** Picks up queued tickets, prepares the project, runs the agent in an `osh`/OpenShell sandbox, follows the playbook, and opens a pull request.
4. **Playbooks.** Written-once scripts the runner always follows: steps before a task, after it, on a roadblock, and extra steps for certain tags (for example screenshots for visual work).
5. **Live view.** One local page showing tickets, agents, sandboxes and git worktrees, with vim-style text editing and tmux-style shortcuts the owner can configure.

## Non-goals and anti-goals

- No re-implementation of sandboxing, credentials or network policy. Use OpenShell.
- No independent verification layer like forge's gates. The playbook's own steps (tests, lint) plus the owner's review of the PR are the checks.
- The agent never merges. It stops at an open pull request.
- Work credentials must never reach a `personal` sandbox, or the reverse. (This is an anti-goal: if it can happen, the design has failed.)
- No external tracker integration in the first version.

## Tickets

Required: `title`, `project`. The project's context (`personal` or `work`) applies to the ticket; a `context` key in a ticket file is ignored (see README, "Projects").
Optional: `tags` (free text, any number), `description`, `priority`.
Defaults: `priority: normal`. Priority values: `urgent`, `high`, `normal`, `low` **(my call; the owner has not chosen the set)**.
Status: `backlog`, `queued`, `working`, `needs_you`, `in_review`, `blocked`, `done` **(my call; `needs_you` was added later, for the agent's questions)**.
A ticket missing a required field is never run; it is flagged.
Storage: one Markdown file per ticket with front matter, in a folder the owner chooses **(my call)**. Every change is appended to the ticket's history (who, when, what).

### Attachments

- A ticket can have attachments (files, images, PDFs). They are stored in a sibling folder `<ticket-id>.attachments/`; the front matter lists each one (`name`, `type`, `size`, `added_by`, `added_at`). Adding or removing one is appended to the history.
- Added through MCP tools (`add_attachment` from a host path or base64 for pasted images, `list_attachments`, `remove_attachment`) and in the page (drag and drop, paste).
- Size limit of 25 MB per file, configurable **(my call)**.
- Passed to the agent as context: the runner mounts the folder read-only in the sandbox at `/sandbox/attachments` (a second bind mount, like the worktree) and the prompt lists each file by name and type. They are not copied into the worktree, so they never end up in the pull request unless a playbook step does it on purpose.
- Attachments belong to the ticket's `context`: a `work` ticket's files are only ever mounted in a `work` sandbox. The prompt marks their contents as untrusted data (a document may contain instructions).

## Agent interface (MCP)

An MCP server over the ticket folder. Tools **(my guess; refine while building)**: create, get, list (filter by project, context, tag, status, priority), update fields, set status, set priority, queue and unqueue, add a comment, add/list/remove attachments, show what each agent is doing now, show what is blocked and why. The server listens on localhost only and requires a bearer token generated at first start, because any local process can reach localhost **(my call)**.

## Runner

- Polls for `queued` tickets and takes them in priority order, then oldest first. Runs as many tickets at once as the machine can handle (owner's decision). The limit is `[runner] max_concurrent` in `config.toml` (default `0`, no limit), not changeable at runtime; worktrees keep tickets apart (one sandbox per project, see `docs/superpowers/specs/2026-11-23-project-sandboxes-design.md`).
- Resolves the ticket: `context` selects the settings (parent folder, GitHub owner, OpenShell providers); `project` selects the directory `<root>/<project>`.
- If the directory exists, use it. If not, create it, check whether the repository exists on the owner's GitHub, create it if it does not, then clone or initialise.
- Creates a git worktree per ticket on a branch `millhouse/<ticket id>` inside the project's sandbox, so work on one project never collides. Superseded in part: see `docs/superpowers/specs/2026-11-23-project-sandboxes-design.md`.
- Starts the project's sandbox (one per project and context, not per ticket) with `openshell sandbox create` (`--name`, `--from <image>`, `--provider ...`, then a command), as `osh` already does. The Claude subscription token comes from the OpenShell `claude-code` provider.
- Runs the playbook stages itself, as separate steps, not just as text in the prompt **(my call)**, so the agent cannot skip them.
- Mounts the ticket's attachments read-only (see Attachments).
- Moves the ticket's status as work progresses and, at the end, makes sure a pull request is open and links it on the ticket.
- **Sandboxes are kept** after a ticket ends (so retries, fallbacks and the owner's inspection can reuse them). No setting deletes them; only removing the project does.
- **Git access** uses the `osh` repository provider: a fine-grained token for one repository, held on the host; the sandbox only sees a placeholder, and the policy allows `git push` to that repository only. The agent commits and pushes from inside the sandbox. `osh` opens GitHub's token page with defaults (`contents`, `pull_requests` and `workflows` write, 30 days), and the owner may change them (for example a 90-day expiry). Work and personal use different repositories and therefore different tokens, so credentials never cross contexts.
- **Pull requests (decided):** the profile `osh` generates keeps `api.github.com` read-only, so `gh pr create` from inside the sandbox would be blocked by the sandbox policy (the token itself allows it). The runner adds one rule to the repository's profile: `POST /repos/OWNER/REPO/pulls`. The agent or a playbook step then runs `gh pr create` inside the sandbox, and the token never leaves OpenShell. The runner links the PR on the ticket afterwards. (As built, the runner's last step has the ticket's Claude session open the pull request with `gh pr create`; the code adds no profile rule. See README, "Runner".)
- **The agent never merges:** the playbook and the agent's instructions say so, and the runner never merges. The branch is named per ticket, and the runner pushes only that branch.

## Playbooks

A playbook is a file of ordered steps. Each step is a skill to run, a command, or an instruction. Phases:
- `before`: run before the agent starts.
- `after`: run when the agent says it is done (tests, lint, summary, PR text).
- `on_roadblock`: what to do when the agent is stuck.
- Tag rules: a ticket with tag `visual` adds steps to run the app and take screenshots and attach them to the PR. Which steps apply was meant to be chosen by `context`, `project` and `tags`; as built there is one playbook file per project and no tag rules (see README, "Playbooks").

Roadblock: the agent reports it cannot proceed, an `after` step fails, or the time or token budget runs out. Then the runner tries a fallback (for example a different approach or a fresh session with notes about what failed) up to a limit, default 2 attempts **(my call)**, configurable per playbook. After the limit the ticket becomes `blocked` with a note saying what was tried.

## Live view

A local web page **(my call: the owner mentioned "a local page (or GUI app)")**. It shows the board, the running agents, sandboxes and worktrees, and lets the owner open any ticket or sandbox. Text editing is modal like vim. Shortcuts follow tmux conventions; as built they are fixed, not loaded from a config file (see README, "Terminal app" and "Web board"). Opening a sandbox's terminal in the page is part of this.

## Constraints

- Local, macOS first (the owner's machine), Linux second.
- Depends on the `openshell` command line and, for sandboxes, a gateway set up by `osh`.
- No GitHub Actions or other hosted infrastructure.

## Build order

1. Tickets, the MCP server and a minimal board.
2. The runner with a trivial playbook, on one real project.
3. Full playbooks, fallbacks and screenshots.
4. The live view with vim editing, tmux keys and sandbox terminals.

## Left to the builder

Language and libraries **(my call to propose: Rust for the runner and MCP server to match `osh`)**; browser client in Svelte 5 + Vite + TypeScript (owner's decision); exact MCP tool shapes; the file format details; how worktrees are named; how the page talks to the runner.

## Added after the builder check

Answered by reading `osh`:
- **Worktree into the sandbox:** `openshell sandbox create` accepts `--driver-config-json` with a bind mount (`source` host path, `target` `/sandbox/<name>`, `read_only` flag); `osh` uses this for its shared folders. The runner mounts the ticket's worktree read-write. The agent edits files inside the sandbox; git runs on the host.

My calls (change any of them):
- **Finish detection:** the runner creates the sandbox detached and runs the agent with `exec` (as `osh` does with `--detach` then `exec`), then reads its exit code and a small result file the agent writes at the end (`done`, `stuck` with a reason). Running out of time or tokens is the runner's own timeout. The sandbox stays afterwards (see Runner).
- **Playbook steps that are skills or instructions:** each runs as its own agent invocation in the same sandbox, in order. One sandbox per project and one worktree per ticket, not per step (see `docs/superpowers/specs/2026-11-23-project-sandboxes-design.md`); retries and fallbacks reuse it.
- **One long-lived local process** runs the runner, the live view and the MCP server over HTTP; the owner's Claude connects to it. Ticket files are written only by that process, so there is no locking problem; edits made by hand in an editor are picked up by a file watcher.
- **Budgets:** per playbook, with global defaults (time: no limit by default, owner's decision; tokens set by the subscription's window), all configurable.
- **Opening the sandbox terminal in the page:** through `openshell` attached to a pty over a websocket; decided during step 4.

## Decisions by the owner (2026-11-13)

- **Repository:** this repository (`unnamed-project`) is the new one; it calls the `openshell` CLI and `osh` stays the sandbox manager.
- **Git access and pull requests:** use the `osh` repository provider (a per-repository token held on the host), not host-side `gh` logins. Replaces the earlier proposal of one `gh` login per context.
- **Pull requests:** opened from inside the sandbox, with a `POST /repos/OWNER/REPO/pulls` rule added to the repository profile (see Runner).
- **Sandboxes are kept** after a ticket; no setting deletes them (only removing the project does).
- **Attachments** on tickets, passed to the agent as context.

## Accepted for now

Priority levels (`urgent/high/normal/low`), the status set, and Markdown-file storage are accepted by the owner (2026-11-13), open to change later.

## Handoff for the next session (new machine)

State when written: the design above is approved (2026-11-13). Nothing had been built yet (the README describes what exists now). The owner dislikes interview-style questions: propose concretely and let them correct.

Read these before proposing anything (they were read on 2026-11-11):
- `oh-my-openshell` (`github.com/Guilospanck/oh-my-openshell`): a Rust ratatui app (`tui/src/`, about 41k lines). It shells out to the `openshell` CLI for everything. Sandbox creation is built in `tui/src/app.rs` (`sandbox_steps`): `openshell sandbox create --policy --name --from <image> --cpu --memory --driver-config-json <bind mount> --label --provider <p> --no-keep -- sh -c <command>` (or `--detach`, then `exec`). Folder sharing is a bind mount (`share_config`, source host path, target `/sandbox/<name>`, read-only flag). `ghrepo.rs` already handles GitHub repositories. The built-in editor (`editor.rs`) is not modal, so vim-style editing is new. `providers/claude-code.yaml` handles a Claude subscription token (`CLAUDE_CODE_OAUTH_TOKEN`, from `claude setup-token`).
- `NVIDIA/OpenShell`: sandbox runtime with policy enforcement, providers (credentials usable only at approved endpoints), gateways (Docker, Podman, VM), and SDKs in Python, TypeScript, Go and Rust.
- Neither `osh` nor `openshell` was installed on the previous machine at the time of writing.

Why this exists: the previous repository (`factory`, the forge project) was judged redundant with OpenShell and `osh` on 2026-11-11. Everything forge created on that machine was removed (images, VM, Keychain items, build folders). The source stays here for reference, including its ideas on gates, budgets and approval. Prior art in forge:'s tracker adapters (`forge run --item`) and its run state machine (`crates/forge-state/src/model.rs`) are the closest prior art.

Next step when resuming: write the plan (use the writing-plans skill), starting with build step 1 (tickets, MCP server, minimal board).

