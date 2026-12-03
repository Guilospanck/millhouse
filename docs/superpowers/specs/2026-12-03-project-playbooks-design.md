# Project playbooks: see and edit them from the TUI

Approved direction by the owner on 2026-12-03 ("A", then "1"). Design doc awaiting approval.

## Why

Today a playbook can only be seen with `millhouse playbook show T-x` (needs a ticket id) and
only be made by writing a TOML file by hand in `~/.config/millhouse/playbooks/`, knowing its
format. The owner wants to see a project's playbook and create or edit it from millhouse,
in their own editor, the way osh's TUI edits files. A playbook belongs to a project, not to a
ticket.

## Goals

- **One playbook per project.** The file is `<millhouse home>/playbooks/<project>.toml`. Its
  name decides the project; there is no `match` table any more and no `context`/`tag`
  matching, no merging of several files. A ticket's steps come from its project's file only.
  A project without a file (or a ticket without a project) gets the built-in steps and no
  retries, as today when nothing fits.
- **See it in the TUI.** With the projects part (left) focused on a project, the details part
  shows that project's playbook: the file path, the numbered steps as `playbook show` prints
  them (before, agent, check-result, after, pull request), the retries and the budget. A
  project without a file shows "no playbook: built-in steps only" and the key to create one.
  A broken file shows its error.
- **Create / edit in the owner's editor**, key `e` on a project in the projects part (the
  existing "edit" key; on a ticket it still edits the ticket). Also a jump-box command "edit
  playbook" when a project is selected. Flow, like osh:
  1. The TUI asks the server for the project's playbook text, or gets the starter template
     when none exists. The template (owner, 2026-12-03) contains **every section and every
     key a playbook can have, all commented out**, each with a one-line comment saying what
     it does and its allowed values/default, so a reader learns the whole format from it:
     `[[before]]`, `[[after]]`, `[[on_roadblock]]` with each step kind (`run`, `instruction`,
     `skill`) and each step key (`name`, `max_secs`, `model`, `effort`, `max_turns`,
     `max_usd`); `[roadblock]` `attempts`; `[budget]` `model`, `effort`, `max_turns`,
     `max_usd`, `run_max_usd`. A short header says the run order (prepare → before → agent →
     check-result → after → pull request) and that the pull request step is built in.
     Tests: the template as is parses to an empty playbook, and the template with every
     commented key line uncommented also parses (so it never shows a key the parser refuses),
     and a test fails when the parser accepts a key the template does not show.
  2. It writes the text to a private temporary folder (dir 0700, file 0600, named
     `<project>.toml` so the editor picks TOML syntax).
  3. It suspends its screen (leave the alternate screen and raw mode) and runs the editor:
     `$VISUAL`, else `$EDITOR` (split into words as a shell would, without running a shell, so
     `EDITOR="code --wait"` works), else the first of `nvim`, `vim`, `nano`, `vi` on `PATH`. A
     variable naming a program that is not there is skipped. No editor found: a flash says so,
     nothing changes.
  4. When the editor exits it restores the screen and reads the copy back. Unchanged text, or
     an editor that exited with an error, saves nothing (a flash says "no changes").
  5. Otherwise it sends the text to the server, which checks it (the same parser the runner
     uses) and writes the file only if it passes (atomically: temp file + rename). On a check
     failure a box shows the error; `enter`/`r` reopens the editor on the edited text, `d`/`esc`
     discards it.
  6. The temporary folder is removed in every case.
- **Server API** (behind the existing token auth, like the other `/api` routes):
  - `GET /api/projects/{name}/playbook` → `{ "exists": bool, "text": string, "steps":
    string-or-null, "error": string-or-null }` (`text` is the file, or the starter template
    when it does not exist; `steps` is the `describe` output for this project; `error` when the
    file does not parse).
  - `PUT /api/projects/{name}/playbook` with `{ "text": string }` → 200 with the same body as
    GET after saving, or 422 with `{ "error": "<parse error>" }` and nothing written. Unknown
    project → 404. Body limit: the server's existing limit; a playbook over 64 KiB is refused.
  - A change emits a `changed` event so other TUIs reload the details.
- **CLI**: `millhouse playbook show` takes a project name as well as a ticket id
  (`millhouse playbook show millhouse`); a ticket id shows its project's playbook.
- **Migration:** a file that still has a `match` table is an error naming the file and saying
  "playbooks are per project now: remove `match` and name the file `<project>.toml`"; a ticket
  of that project is blocked with that reason (as any broken playbook today). Files whose name
  is no known project are ignored by the runner; `playbook show` lists them as "no such
  project". The owner's only file, `millhouse.toml`, needs its `match = { project = "millhouse" }`
  line removed (done by hand or with the owner's OK at release; tests never touch it).
- README: Playbooks section rewritten for one file per project, the TUI view and editing,
  and the keys (`e` on a project, `?` list, bottom-bar hint for the projects part).

## Decisions settled after the builder check (builder's calls, marked as such)

- **Loading is per project.** The runner, the API and the CLI read only
  `playbooks/<project>.toml`, never the whole folder. A broken file blocks only that project's
  tickets; another project's broken file does not matter. A `match` table is a parse error
  in any file (the migration message above).
- **File names:** a project name already passes `projects::valid_name` (`[A-Za-z0-9._-]`, 1 to
  100 chars, not starting with `.` or `-`). The API and CLI check the name against that rule
  and against the known projects before building a path; the name is used exactly (no case
  folding). Projects cannot be renamed or removed today, so no file moves.
- **The TUI always goes through the server** (`src/tui/client.rs` over HTTP); there is no
  standalone mode, so no direct-file fallback.
- **CLI:** `millhouse playbook show <ticket-id>` as today, plus `millhouse playbook show
  --project <name>` (no guessing between a ticket id and a project named like `T-1`). It reads
  the file directly, as today, with no server.
- **Without a file**, budget and retries use the built-in defaults: the default `Budget`, and
  no retries (as today when no file fits). `Budget::or` merging and the general-to-specific
  ordering go away.
- **Budget is still read live** (as today: `runner.rs` re-reads it when a Claude session
  starts or gets a prompt), so an edit changes the budget of later Claude steps of a running
  ticket. The steps themselves stay frozen in the saved plan. Unchanged by this work.
- **Failed save box:** `enter`/`r` reopens the editor on the edited text (kept in memory),
  `d` discards it; `esc` is the same as `d`, after a "discard your edits? y/n" confirmation.

## Non-goals

- No shared/global playbook, no tags or context matching (owner chose this: "what you see
  is what runs"). A check wanted everywhere is copied into each project's file.
- No built-in editor in millhouse (the answer box is not reused for this); no editor inside an
  embedded terminal or a tmux window.
- No web page UI for playbooks in this change (the API makes it possible later).
- No delete key (my call): an emptied file is a valid playbook with no steps and no retries;
  removing the file stays a manual `rm`.

## Constraints

- A run already started keeps the steps it began with (saved plan), across edits and restarts.
- Tests never touch `~/.config/millhouse`, real tickets, real tmux, sandboxes or the owner's
  server on port 7878, and never launch a real editor (the editor command is injectable).
- Keep `just check` green. Work on `main`; ask before pushing.

## Approaches considered

1. **Through the server (chosen).** New GET/PUT routes; the TUI runs the editor on a temp copy
   and saves via PUT; the server validates. Works when the TUI shows another computer's board
   and lets the web page reuse it later.
2. TUI edits the file directly: simpler, but only when TUI and server share a machine.
3. Like 1, but the editor runs in a new tmux window: TUI stays visible, but needs tmux and must
   detect the editor closing.

## Left to the builder

- Exact starter template wording; type and function names; how the details part switches
  between ticket and project (e.g. it follows the focused part); how `Selection`/`select`
  simplify now that one file applies; whether the TUI's editor run lives in a new module.
