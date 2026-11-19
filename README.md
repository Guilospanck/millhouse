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

It runs `claude mcp add-json --scope user millhouse` with the server URL and a `headersHelper`: Claude runs `scripts/mcp-headers.sh` on each connection, and the script prints the `Authorization: Bearer` header from the token file. So the token is never in a command line or in Claude's config (`~/.claude.json`). The helper is called by its absolute path in this clone: run `just mcp-add` again after moving the clone or changing `MILLHOUSE_HOME` or the port. Without `just`, register it by hand the same way, or with a static header (`claude mcp add --scope user --transport http millhouse http://127.0.0.1:7878/mcp --header "Authorization: Bearer <token>"`), which puts the token in the command line and in `~/.claude.json`.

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

The runner takes `queued` tickets, one at a time by default, and works on each inside an [osh](https://github.com/Guilospanck/oh-my-openshell) (OpenShell) sandbox. A ticket ends as `in_review` with a `pr_url`, or as `blocked` with the reason in its history. The runner needs the osh service; it never sees your tokens, only osh does.

Run `millhouse setup` first, then `serve`:

```sh
cargo run -- setup --yes --tickets-dir <folder>   # add --attachments to share the tickets folder with sandboxes
cargo run -- serve
```

`setup` checks the prerequisites and fixes what it can: it starts osh's MCP server, writes the osh token file (`osh-token` in the config folder, mode 600), saves osh settings, checks that each context's image is one osh has (an image not built yet is built by osh on the first run, which then takes several minutes), and prints what remains. Without `--yes` it asks before each change. What stays with you:

1. Paste the GitHub fine-grained token for `MILLHOUSE_GITHUB_TOKEN` at osh's hidden `secret set` prompt (setup prints the command).
2. Run `claude setup-token`, then `osh mcp provider add claude-code`.

If the runner cannot start (no osh, missing token file), `serve` prints `runner off: <reason>`, the board shows the same reason, and the board and MCP keep working. The runner state is kept in `runner-state.json` in the config folder.

Config sections in `config.toml`:

- `[osh]`: `url` (default `http://127.0.0.1:17800/mcp`), `token_file` (default `osh-token` in the config folder), `program` (default `osh`, looked up on `PATH`).
- `[runner]`: `max_concurrent` (default `1`), `poll_secs` (default `30`; the runner also wakes at once on every ticket change).
- `[contexts.personal]` (and `[contexts.work]`): `repo_url_template` (default `https://github.com/Guilospanck/{project}.git`), `token_env_var` (`MILLHOUSE_GITHUB_TOKEN`), `image` (`claude-code:latest`), `providers` (`["claude-code"]`), `toolchains` (none), `stage_max_secs` (unset: no limit). A ticket whose context has no section is blocked with that reason.

Each run goes through three stages: prepare (clone the repository into `/sandbox/<project>` and check out the branch `millhouse/<id>`), agent (Claude Code works on the ticket, commits, pushes, opens the pull request with `gh` and writes `/sandbox/result.json` with the `pr_url`), and after (extra commands to run once the agent is done; none today). Sandboxes are kept after a run, so you can inspect them; the runner never deletes one.

Attachments: osh must share the tickets folder (`setup --attachments`). If it does not, the ticket is blocked with the exact `osh` commands to run; either run them and queue the ticket again, or add the tag `no-attachments` and queue again to run without the files.

A `blocked` ticket is retried by queueing it again (`queue` in the board or MCP). Moving a ticket out of `working` by hand cancels its run and keeps your change. Stopping `serve` leaves running jobs alone; on the next start they are picked up again.

`scripts/real-run.sh` is an end-to-end check against a running `serve`: it creates a ticket for project `millhouse` (context `personal`, a one-line README change), prints its id, queues it and polls every 10 seconds for up to 30 minutes. `scripts/real-run.sh T-0007` follows an existing ticket instead (it creates nothing, and queues the ticket only if it is in `backlog`). Each API call is tried 3 times, 2 seconds apart. It exits 0 and prints the pull request URL on `in_review`, 1 with the last history entry on `blocked`, 2 on a timeout or API error. It needs `curl`, `jq` and `timeout` (or `gtimeout`), reads the token from `${MILLHOUSE_HOME:-~/.config/millhouse}/token`, and starts and stops nothing.

## Task runner

[`just`](https://just.systems) wraps the commands above (`brew install just`). Run `just` to list the recipes, or `just go` for a terminal menu over them (macOS and Linux; it is a separate developer tool in `tools/go`, not part of the product).

- Run: `serve` builds the board if needed and starts the server (`just serve --tickets-dir <folder>` on the first run); `url`, `open`, `copy-url` and `token-path` find the board and the token.
- Build: `web-install`, `web-build`, `web-dev`, `build`, `build-rust`.
- Test and lint: `test`, `test-rust`, `test-web`, `lint`, `fmt`, `fmt-check`, and `check` (format, lint and tests: the gate before merging).
- Claude: `mcp-add`, `mcp-remove`, `mcp-status` manage the MCP registration. `mcp-add` registers at `user` scope (every project), replacing an earlier `millhouse` registration at user scope and a `local` one in this repository from an older `mcp-add`; Claude reads the token through `scripts/mcp-headers.sh` (see "Token and Claude"), so it never appears in a process list. `mcp-remove` removes the user-scope registration; `mcp-status` runs `claude mcp get millhouse`.
- Secrets: `hooks-install` (once per clone; needs `brew install gitleaks`) makes git scan each commit's staged changes with gitleaks and refuse the commit on a finding. `secrets-scan` scans the whole history and the working tree. Remove a flagged secret (and rotate it if real); a false positive goes in `.gitleaksignore` with the reason.
- `check-go` tests the menu itself. `clean` removes the build output only, never the tickets folder or the config.
