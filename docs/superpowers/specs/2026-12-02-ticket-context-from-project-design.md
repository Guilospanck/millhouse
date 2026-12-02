# A ticket's context comes from its project

Approved by the owner on 2026-12-02 ("drop it and then do a full sweep of the codebase").

## Why

A ticket carries `context` (`personal` | `work`) only because tickets existed before project
files. Every project file now has its own `context`, so the ticket's copy is redundant: the
forms ask for it by hand, a ticket can disagree with its project (and run in another sandbox),
and code paths exist only for that disagreement.

## Goals

- A ticket has no `context` field anywhere: not in the ticket file, the store, the API
  (create, update, responses), MCP tools, the TUI forms or the web forms.
- Wherever a ticket's context is needed (sandbox name `mh-<p|w>-<project>`, repo URL
  template, Claude login and usage-limit pause, playbook `match.context`, attachments
  folder, GitHub token grant, agent setup sync, tmux/session naming), it is the context of
  the ticket's registered project, read from the project file.
- A ticket's `project` must name a registered project:
  - API / MCP / TUI / web create and update refuse an unknown project with a clear error
    (`no project named "<x>"; add it first`) — compare names the way projects already do
    (unique without regard to case).
  - A ticket file edited by hand to name an unknown project is flagged and cannot be queued;
    the flag reason says `needs a project` (the old "needs fields" covers a missing title or
    project; context is no longer a field).
  - The runner re-reads the project when it claims a ticket; if the project file is gone,
    the ticket is blocked with that reason.
- The project list no longer invents entries for "project names only tickets use" (those
  existed to show a context taken from tickets). Only registered projects are listed.
- Dead code sweep: after the change, remove everything only the ticket context needed
  (helpers, tests, copy, docs, the `?context=` ticket filter if nothing else uses it, the
  "context of each token-blocked ticket" grant loop, the "a project that names another
  context keeps the ticket's context" rule) and then sweep the whole codebase (Rust, web,
  tools/go, scripts, docs) once more for any other dead code, copy or functionality, with
  proof that each removed thing had no user.

## Non-goals

- No migration or compatibility for old ticket files: there are none. A stray `context`
  key in a ticket file is simply ignored by the parser (no error, not written back).
- No change to project files, the `[contexts.*]` config sections, or the usage meters
  (they stay per context).

## Constraints

- Keep `just check` green (fmt, clippy -D warnings, cargo test, web check/test, tools/go).
- Tests never touch `~/.config/millhouse`, real tickets, tmux sessions, sandboxes, or the
  owner's server on port 7878.
- README and docs describe the new rule; remove sentences about the ticket context.

## Left to the builder

- Whether the runner caches the project context per claim or reads it at each use — reading
  once at claim time and carrying it through the run is the expected shape.
- The exact error type/variant names.
