# Projects: a list, new projects, existing projects (cockpit item 3): design

Status: approved by the owner on 2026-11-21. Parents: the cockpit direction agreed on 2026-11-20, `2026-11-19-runner-design.md` and `2026-11-19-playbooks-design.md` (both built). Items marked **(my call)** are choices I made, not ones the owner made.

## Intent and why

The owner wants to "easily start projects and tickets" from MCP, the command line, the terminal app or the web, and to see work per project. Today a project is only a free-text `project` name on a ticket. The repository is found by the context's `repo_url_template` (`https://github.com/Guilospanck/{project}.git`). There is no list of projects, no way to start one, and no project that is not under the template's owner. This step makes projects first-class in the engine and its front doors. The proper views come with the terminal app (item 4) and the redone web page (item 5).

## Decided by the owner

- Both "create a new repository" and "point at an existing one" (2026-11-20).
- A new project is an empty private repository plus a first ticket "Set up the project" written from the owner's description; an agent does the scaffolding through the normal playbook (option A, 2026-11-21).
- The repository is created with the owner's own `gh` on the Mac, not with the agents' token (option 1, 2026-11-21).
- One `gh` login for both contexts: work repositories are created with the owner's login under the owner the work template names (2026-11-21).
- The design below as played back on 2026-11-21 ("go").

## Facts this rests on (read in the code on 2026-11-21)

- `Ticket.project: Option<String>`, `Ticket.context: Option<Context>` with `Context` = `personal | work` (`src/ticket.rs`). `NewTicket { title, project, context, tags, description, priority }` (`src/store.rs`).
- `ContextConfig { repo_url_template, token_env_var, image, providers, toolchains, stage_max_secs }` and `ContextConfig::repo_url(project)` (`src/config.rs`). The runner clones `repo_url(project)` in the sandbox.
- Playbooks live as one TOML file each in `<home>/playbooks/` and can match on `project` (`src/playbooks.rs`, `load_dir`).
- Millhouse never holds a GitHub token: the agents' fine-grained token is an osh secret given to sandboxes (README "Token and Claude", "Runner").
- GitHub has no API to add a repository to a fine-grained token's selected repositories.

## Goals

1. List projects with their context, repository URL, description and ticket counts per status.
2. Create a project: a private GitHub repository, the project registered, and a first queued ticket, in one action.
3. Add an existing project: register a name with its repository, checked to exist.
4. All of this from MCP, the command line, the API and today's board.
5. A project may have its own repository URL, which overrides the context's template.

## Non-goals and anti-goals

- No new cockpit screens beyond a small "New project" form and a project list on today's board **(my call: items 4 and 5 do the real views)**.
- No starter templates, no local clone on the Mac, no deleting or renaming projects, no deleting GitHub repositories **(my call)**.
- Anti-goal: millhouse reads, stores or prints a GitHub token. `gh` keeps its own login.
- Anti-goal: a project half made: registered but with no repository, or two projects with one name.
- Anti-goal: a project name or description from a request reaches a shell as text. `gh` gets argv entries only.
- Anti-goal: an old ticket's project vanishes from view because it was never registered.

## Approaches considered

- **Project files in the home (chosen).** One TOML file per project in `<home>/projects/`, like playbooks.
- **Projects in `config.toml`.** Rejected: the board and MCP would rewrite the owner's config and lose its comments.
- **Projects only from tickets.** Rejected: a project must exist before its first ticket, and an empty project needs a home.

## The design

### A project

`<home>/projects/<name>.toml` **(my call)**:

```toml
context = "personal"          # personal | work
repo_url = "https://github.com/Guilospanck/foo.git"   # optional; default: the context's template
description = "A CLI that ..."  # optional, at most 4000 characters
created_at = 2026-11-21T10:00:00Z
```

- Names match exactly everywhere (tickets, playbooks, board filter), as today. The rules below apply only to new projects; old ticket names are listed as they are, even if they break them, and two unregistered names that differ only in case are two entries **(my call)**. Creating or adding a name that differs only in case from an existing project or ticket project is refused, with the existing spelling in the error **(my call)**.
- The name is the file name: 1 to 100 characters of `A-Z a-z 0-9 . _ -`, not starting with `.` or `-` (GitHub's repository-name rules, kept stricter) **(my call)**. Names are unique without regard to case.
- Folder 0700, files 0600, written to a temporary file and renamed. One writer at a time.
- The repository URL a ticket's run clones is the project's `repo_url` when set, else the context's template, as today. A ticket whose project file names another context than the ticket keeps the ticket's context (the ticket wins) **(my call)**.

### The list

`list_projects` returns registered projects, plus every `project` name used by a ticket but not registered, marked `registered: false` with its context taken from its newest ticket **(my call)**. Each has counts of its tickets per status. Sorted: projects with `needs_you`, then `blocked`, then the rest by name.

### Creating a project

Input: name, context, description (1 to 4000 characters), and an optional visibility **(my call: private by default; `public` allowed)**. In order:

1. Check the name and that no project or ticket project has it (any case). Refuse otherwise.
2. The owner: parsed from the context's `repo_url_template` (`https://github.com/<owner>/{project}.git` or `git@github.com:<owner>/{project}.git`). A template of another shape cannot create; the error says to add an existing project instead.
3. Run `gh repo create <owner>/<name> --private --add-readme --description <summary>` (argv, no shell), with a 60-second limit. `--add-readme` gives the repository a first commit on its default branch, so the first ticket's branch and pull request have a base **(my call: an empty repository has no branch to open a pull request against)**. The summary is the description's first non-empty line, cut to 350 characters; none gives no `--description` **(my call)**. `serve` runs on the owner's Mac as the owner, so `gh` uses the owner's login **(my call)**. `gh` not installed, not logged in, or any failure: refuse with `gh`'s last line of stderr (control characters removed, at most 500 characters). Nothing is registered.
4. Write the project file.
5. Create the first ticket: title `Set up the project`, the project, the context, tag `setup`, the owner's description as the description, and queue it. The runner then works on it as on any ticket.
6. Return the project, the repository URL, the ticket id and the command `gh repo clone <owner>/<name>`.

`visibility = public` gives `--public` in place of `--private`; the command line has `--public` and the board form a checkbox **(my call)**.

If step 4 or 5 fails after the repository exists, the reply says so and names what exists; adding the project as existing then finishes it **(my call)**.

**The agents' token.** If the token is limited to selected repositories, the first ticket's run fails to clone. The runner's existing "blocked" path gives the ticket the reason; a clone failure cannot be told apart from other prepare failures (auth, network and "not found" look alike for a private repository), so every prepare failure of a ticket tagged `setup` gets the reason followed by the hint `if the agent token is limited to selected repositories, add <owner>/<name> at https://github.com/settings/personal-access-tokens` **(my call)**. The owner adds it and moves the ticket back to `queued`.

### Adding an existing project

Input: name, context, optional `repo_url`, optional description. Checks the name as above, then runs `gh repo view <owner>/<name>` (or the URL's `owner/name` for a `github.com` URL) with a 30-second limit; a failure refuses with `gh`'s message. A `repo_url` that is not on `github.com` is registered without the check, with a note in the reply **(my call)**. Registering a name that tickets already use is allowed: it turns the unregistered entry into a registered one.

### Front doors

- MCP: `list_projects`, `create_project`, `add_project`.
- Command line: `millhouse project list`, `millhouse project new <name> --context <c> --description <text>`, `millhouse project add <name> --context <c> [--repo-url <url>]`. They call the running server's API, as `millhouse answer` does.
- API: `GET /api/projects`, `POST /api/projects` (create), `POST /api/projects/existing` (add). Behind the same token.
- Board: a project list above the columns (name, counts) that filters the board to one project, and a "New project" form with both choices. Plain, like today's "New ticket".
- The board's "New ticket" form suggests registered project names.

## What is left to the builder

How the `gh` call is made testable (a trait or a program path setting, with a fake `gh` script in tests), the exact error texts, where the project store lives in the code, how the runner reads a project's `repo_url` (it reads the file when it starts a run), the board layout, and tests: a name collision in any case, `gh` missing, `gh` failing, a failure after the repository exists, an unregistered project in the list, a project `repo_url` used by a run, and the `setup` clone-failure reason.

## Open points for the owner

- Private by default, `public` on request.
- The first ticket is queued at once (not left in the backlog).
