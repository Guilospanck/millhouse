# Ticket numbers per project

Owner's direction, 2026-12-03: numbering per project, option B (a ticket is named by its
project plus its number), and moving a ticket to another project is allowed and renumbers it
(option 2). The owner has reset millhouse: no tickets or projects exist, so no migration.
Owner's answers after the builder check: only tickets in backlog or not started move; the
web page is in scope. Design doc awaiting approval.

## Why

Today ticket ids are global: `T-<n>` from one `.next-id` counter. With projects Alice (3
tickets) and Bob (none), Bob's first ticket is `T-0004`. The owner wants each project to count
its own tickets: Bob's first ticket is `T-0001`.

## Goals

- **Numbers per project.** Each project has its own counter starting at 1. A ticket's number
  is `T-<n>` shown with 4 digits (`T-0001`), as today.
- **A ticket's full name is `<project>/T-<n>`**, for example `bob/T-0001`. That is the id in
  the API, MCP tools, CLI, events, history and logs. The TUI board, which already groups or
  shows the project, may show just `T-0001` where the project is already on screen; anywhere
  the project is not visible it shows the full name.
- **Storage:** `tickets_dir/<project>/T-<n>.md` and `tickets_dir/<project>/T-<n>.attachments/`,
  The folder decides the project: the ticket file has no `project` line any more (a
  hand-written one is ignored and noted as a problem, see below).
- **Counters live in the millhouse home, not the tickets folder** (owner, 2026-12-03): one
  file `<home>/ticket-numbers.toml` with the next number per project, written atomically.
  So a lost or cleared tickets folder cannot make a name come back. A number is never reused
  inside a project, also after `millhouse reset`, which keeps this file (as it keeps
  `.next-id` today). The old `tickets_dir/.next-id` is no longer used.
- **Everything keyed by a ticket id uses the full name:** saved runs, runner state, the
  host share folders, images, MCP call records, the git branch, the folder in the sandbox,
  tmux session names, the TUI's selection memory. Where a name must be one path part or one
  shell/tmux word, a flat form is used (see "Flat form").
- **Moving a ticket to another project** (TUI edit, `update_ticket` MCP tool, API PATCH, CLI)
  gives it the next number of the new project. Its file and attachments move to the new
  folder, its history keeps a line `moved from alice/T-0003`, and the old name answers
  nowhere afterwards (no redirect). Every client that showed the old name reloads via the
  `changed` event; the event carries both names so a TUI keeps the same ticket selected.
- **Moving is allowed only for tickets in backlog or not started** (owner, 2026-12-03): status
  `backlog`, or `queued` and not yet admitted by the runner. Any other status is refused with
  "only a ticket in backlog or not started can move to another project". The rule is the
  status only, so a ticket that ran before and was put back to backlog or queued can move.
- **A moved ticket lands in `backlog`** in the new project (my call): a queued ticket is
  unqueued by the move, and the owner queues it again. The move goes through the runner (or
  holds the same lock the runner uses to admit tickets), so a ticket cannot be admitted while
  it is being moved.
- **What moves with it** (my call): the ticket file, attachments, saved runs and runner state,
  renamed to the new name. Leftovers in the old project's sandbox (branch, worktree, share
  folder) of a ticket that ran before are left as they are; an open pull request keeps its old
  branch name.

## Flat form

One reversible, safe spelling of the full name for single path parts, shell words, git refs
and tmux names, such as `<project>-T-<n>`. The project name allows `[A-Za-z0-9._-]` and can
contain `-`, so the split is taken from the right: the last `-T-<digits>` is the number, the
rest the project. tmux turns `.` and `:` in session names into `_`, so tmux names (and anything else
that refuses `.`) must use a spelling without `.`; the builder picks the exact encoding and
proves it reversible with a test over every allowed project-name character. The git branch is
`millhouse/<project>/T-<n>` (git allows `/` and `.` there). The sandbox folder stays
`/sandbox/tickets/<flat>`; the shell checks in `playbook.rs` and `session_ctl.rs` that accept
`[A-Za-z0-9_-]` are widened only as far as the flat form needs, never to `/` or `..`.

## API

- Routes that take `{id}` take the two-part id: `/api/tickets/{project}/{number}/...`
  (for example `/api/tickets/bob/T-0001/queue`). The project part is checked against
  `projects::valid_name` and the registered projects before any path is built.
- `POST /api/tickets` (create) still requires a project; the reply carries the full id.
- PATCH with a new `project` performs the move above; the reply carries the new full id.
- MCP tools take `id` as the full name `bob/T-0001`. A bare `T-0001` is refused with
  "give the project too: <project>/T-0001" (no guessing, even when only one project has it).

## Web page

In scope (owner, 2026-12-03). The Svelte app in `web/` builds ticket URLs from the id
(`web/src/lib/api.ts`) and reads ids from events (`web/src/lib/live.ts`); both move to the
two-part id and follow a move's old/new names, with their own tests.

## Hand edits

- A file put by hand into `tickets_dir/<project>/` as `T-<n>.md` is picked up as today; the
  counter moves past it so the number is not handed out again.
- A file whose folder is not a registered project gets the existing "needs a project"
  problem.
- Files in the old flat layout (`tickets_dir/T-<n>.md`) are not read; the server logs one
  warning naming them. `millhouse reset` deletes them as before.
- A `project = "..."` line in a ticket file is ignored; the ticket shows a problem
  "project comes from the folder; move the ticket instead" until the line is removed.

## Non-goals

- No global ticket number, no redirect from an old name after a move.
- No moving a ticket whose status is not backlog or not started (see above).
- No migration of existing data (owner reset; none exists).
- Project rename and removal stay unsupported, as today.

## Constraints

- Tests never touch `~/.config/millhouse`, real tickets, real tmux, sandboxes or the owner's
  server on port 7878.
- Keep `just check` green. Work on `main`; ask before pushing.
- Nothing that becomes a path, shell word, git ref or tmux name may contain `/` (except the
  branch), `..`, a leading `-` or `.`, or a character outside the checked set.

## Approaches considered

1. **Project-prefixed id like `ALICE-1`:** one flat string, cheapest. Not chosen: the owner
   wants `T-0001` inside each project.
2. **Hidden global id, per-project number only for show:** no renames anywhere, but two names
   for one ticket and a moved ticket's visible number still changes. Not chosen.
3. **Full name `<project>/T-<n>` everywhere (chosen, owner's "B").** One name per ticket,
   numbers per project; costs a change in every place that keys by id.

## Left to the builder

- Exact flat encoding (with the reversibility test); type names (e.g. a `TicketId { project,
  number }` with `Display` and `FromStr`); how the TUI board shows the short vs full name; how
  the store's file watcher handles a move (it must not log a delete plus a hand-made create).
