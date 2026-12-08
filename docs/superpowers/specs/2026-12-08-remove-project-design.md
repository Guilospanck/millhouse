# Removing a project: design

## Intent

The owner wants to remove a project from millhouse completely: stop everything that runs
for it, delete its tickets (the board), and delete its osh sandbox. Today there is no way
to do this; projects can only be listed, created (`new`) and added. The owner must see,
before anything happens, exactly what will be deleted and what is kept.

## Goals

- Remove a project from three places: the terminal app (a confirmation popup), the
  command line (`millhouse project remove <name>`), and an MCP tool (`remove_project`).
- One server operation does the work; every client only asks for a preview and then
  confirms.
- Removing stops every run of the project's tickets first, so no agent keeps working.
- The project's osh sandbox, `runner::sandbox_name(context, name)` (for example
  `mh-p-bob`), is deleted through osh's `sandbox_delete` tool, which also drops the repo
  providers osh made for it. The agents' tmux sessions live inside that sandbox and end
  with it. A sandbox shared with another registered project is kept (see "Shared
  sandbox").
- All millhouse data of the project goes: the project file, the tickets folder (tickets
  and attachments), saved runs and transcripts, runner state entries, the sandbox's share
  folder, message images, and the project's entry in `github-tokens.toml`.
- The project's GitHub token is removed from osh's secret store (owner's decision, see
  "GitHub token").

## Non-goals

- The GitHub repository is never deleted. Every preview says
  `the GitHub repo <url> is kept` (the project's `repo_url`, or the URL the context's
  template gives it). Branches on GitHub and open pull requests are kept too.
- No archive or undo. Removal is final.
- No bulk removal of several projects at once.

## Anti-goals

- A half-removed project that nothing can repair. A failure must leave the project in a
  state where the owner can see what happened and run the removal again.
- An agent in a sandbox, or a Claude acting on a guess, removing a project in one call.
  Every removal needs a fresh preview's one-time code (owner's decision, see "Preview").
- A run of the project restarting (from the queue, a retry, a follow-up, a usage-limit
  wait, or a server restart) while or after the project is removed.

## Constraints (from the project as it is)

- One sandbox per project, named by `runner::sandbox_name(context, project)`:
  `mh-<p|w>-<slug>`, where the slug is the name lowercased with every char outside
  `a-z0-9-` turned into `-`, and a name over 14 chars is cut to 9 plus `-` and 4 hex chars
  of a hash. So `a.b`, `a_b` and `a-b` share `mh-p-a-b`. Each ticket's Claude session is a
  tmux session inside the sandbox.
- A project's GitHub token lives in osh's secret store as `gh::url_secret(repo_url)`
  (`<REPO>_GITHUB_TOKEN`, from the repo name only, so two projects can share one).
  millhouse writes it with `osh mcp secret set <NAME>` (`src/github_token.rs`);
  `github-tokens.toml` only records when it was stored.
- osh's MCP server has `sandbox_delete {name}` (oh-my-openshell `tui/core/src/mcp.rs`). A
  sandbox that is already gone answers `already_gone: true`, which counts as success.
  millhouse's osh client (`src/osh.rs`) has no wrapper for it yet.
- The runner already cancels a run when its ticket leaves `working` (`left_working`,
  `cancel`) and refuses a ticket move while it is still stopping a run
  (`the runner is still stopping this ticket; try again in a moment`).
- `millhouse reset` keeps the ticket number counters (`ticket-numbers.toml`) so a number
  is never reused in a project. Removal keeps the project's counter for the same reason:
  re-adding a project with that name continues at the next number.
- Sandboxed agents reach only their own reporter MCP server
  (`/sandbox/.millhouse/mh.py mcp`), not millhouse's MCP tools; only the owner's own
  Claude on the Mac uses those.
- All API routes are behind the server token.

## Approaches considered

- **A. The server does the whole removal (chosen by the owner).** One server operation,
  used by the popup, the command and the MCP tool. It is the only option where a failure
  leaves the project in a clear state, and all clients share one code path.
- **B. The terminal app removes things piece by piece** through several routes. Rejected:
  if the app quits halfway the project is half removed, and the command line would need a
  copy of the same logic.
- **C. Archive instead of delete** (hide, keep files, purge later). Rejected: the owner
  wants the tickets gone.

## Design

### Preview

`GET /api/projects/{name}/removal` returns what a removal would do, without changing
anything:

```json
{
  "project": "bob",
  "context": "personal",
  "tickets": 12,
  "running": 2,
  "sandbox": "mh-p-bob",
  "confirm_code": "3f9c1a7e",
  "repo_url": "https://github.com/Guilospanck/bob.git",
  "deletes": ["12 tickets and their attachments", "2 running agents are stopped",
              "the sandbox mh-p-bob and everything in it", "saved runs and transcripts",
              "osh's copy of the GitHub token BOB_GITHUB_TOKEN"],
  "keeps": ["the GitHub repo https://github.com/Guilospanck/bob.git",
            "the GitHub token itself: revoke it at https://github.com/settings/personal-access-tokens",
            "the ticket number counter (a new bob project continues at T-0013)"]
}
```

`deletes` and `keeps` are the lines every client shows, so the popup, the command and the
MCP tool say the same thing. Lines for things that do not exist (no token stored, no
running agents) are left out. 404 for an unregistered project.

`confirm_code` is a one-time code, random, valid for 5 minutes, kept in server memory
only, and tied to this project. Each preview makes a new one and the older one of that
project stops working. A server restart forgets them all (a new preview is needed).

### Shared sandbox

When another registered project has the same `sandbox_name`, the sandbox and its share
folder are kept. Removal then ends this project's ticket sessions one by one (their tmux
sessions) and deletes this project's ticket folders inside the sandbox
(`/sandbox/tickets/<flat>/`) and its clone (`/sandbox/<project>`), as the runner's
`done` cleanup does. The preview says `the sandbox mh-p-a-b is kept: project a_b uses it
too` instead of the sandbox `deletes` line.

### GitHub token

Removal runs `osh mcp secret remove <url_secret(repo_url)>`, the same way millhouse runs
`secret set`. When another registered project has the same secret name, the secret is
kept and the preview says `osh's copy of the GitHub token BOB_GITHUB_TOKEN is kept:
project x uses it too`. osh answering that the secret does not exist counts as done.
Either way the preview's `keeps` tells the owner to revoke the token on GitHub.

### Removal

`DELETE /api/projects/{name}` with body `{"confirm": "<name>", "code": "<confirm_code>"}`.
The server refuses (400) when `confirm` is not exactly the registered name, or when
`code` is not the project's current, unexpired preview code (`preview again: the confirm
code is missing, wrong or expired`). A used code is spent, whatever the outcome. Steps,
in order:

1. **Mark the project as being removed.** Write a marker (`projects/<name>.removing`)
   before anything else, so a server restart keeps the mark. While marked: creating a
   ticket in it, moving a ticket into or out of it, queueing, answering, follow-up messages and the
   runner admitting any of its tickets are refused with
   `project <name> is being removed`. The project list shows it as `removing`.
2. **Stop every run** of its tickets: cancel running jobs, end usage-limit and slot waits,
   and wait until the runner reports none left for the project (bounded wait; see
   failures).
3. **Delete the sandbox** with osh `sandbox_delete {name: sandbox_name(context, name)}`.
   `deleted: true` or `already_gone: true` both count as done. A shared sandbox is kept
   and cleaned instead (see "Shared sandbox").
3b. **Remove the token secret** from osh (see "GitHub token").
4. **Delete millhouse's data** of the project: the tickets folder, saved runs, runner
   state entries, the sandbox's share folder (`<shares>/<sandbox>/`), message images of
   its tickets, its entry in `github-tokens.toml`, and finally `projects/<name>.toml` and
   the marker. The ticket number counter stays.
5. Answer 200 with what was done; send the usual change events so boards drop the
   project and its tickets.

### Failures

- If runs do not stop in time, osh cannot delete (or clean) the sandbox, or the secret
  cannot be removed (osh down, refused), the removal stops **before step 4**: no files are deleted, the project stays marked as
  `removing` (so nothing restarts), and the answer says which step failed and why. Running
  the removal again continues from the start; every step is safe to repeat.
- A failure inside step 4 is reported with the paths that could not be deleted; running
  the removal again deletes what is left.
- A project marked `removing` can be removed again from any client. The preview of such
  a project says `a removal was started and did not finish: <reason>`.

### Terminal app

- On a project row in the left part, a key (builder picks one free key and lists it in
  `?`) opens the popup. It shows the preview's `deletes` and `keeps` lines, then
  `type bob to remove it:` with a small input. `enter` with the exact name confirms; `esc`
  cancels. Anything else keeps the popup open with the input marked wrong.
- While the removal runs the popup shows its progress (stopping agents, deleting the
  sandbox, deleting files), then closes with a toast `removed bob`, or stays open on the
  error with the failed step.
- Removing the project currently shown on the board moves the board to another project
  (or the empty state).

### Command line

`millhouse project remove <name> [--yes]`, like `millhouse reset`: prints the preview's
lines, asks `type <name> to continue:` and aborts (exit 1) on anything else. Without a
terminal it refuses (exit 2) unless `--yes` is given. Exit 0 when the project is gone.

### MCP tool

`remove_project {name, confirm?, code?}`:

- Without `confirm` and `code`: deletes nothing and returns the preview (with its
  `confirm_code`), plus the line `show this to the owner; to remove it, call
  remove_project again with confirm set to "<name>" and code set to "<confirm_code>"`.
- With both, matching: runs the removal and returns its result.
- Anything else: refused, nothing deleted.

### Docs

README "Projects": a "Remove" bullet, the command, the routes and the MCP tool; "Stop and
reset" stays as it is.

## Calls made by Claude (owner may correct)

- Typing the project name confirms in the popup and the command, like `millhouse reset`.
- The `removing` marker survives restarts; while set, nothing starts, queues or moves
  into or out of the project.
- The ticket number counter is kept.
- A shared sandbox or shared token secret is kept, with a line saying which project uses it.
- The confirm code lasts 5 minutes and is spent on use.

## Left to the builder

- Exactly how the runner learns a project is being removed and how "all runs stopped" is
  awaited (reusing the `left_working` cancel path is expected), and the bound on that wait.
- The popup's key, layout and progress display, following the app's existing overlays
  (`src/tui/view/overlay.rs`, `src/tui/actions/overlays.rs`).
- How the MCP layer and command reuse the server operation (`src/mcp_admin.rs`, `src/main.rs`).
- Tests: the osh simulator (`src/osh/sim.rs`) for `sandbox_delete`, including
  `already_gone` and a failure that must leave files in place; a shared sandbox; a shared
  secret; an expired, reused and wrong confirm code.
