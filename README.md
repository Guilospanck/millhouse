# millhouse

An agent-first ticketing system: you talk to your own Claude, which manages tickets through an MCP (Model Context Protocol) server, and a local board page shows the same data live. A background runner for queued tickets is planned (see `design.md`).

## Build and run

```sh
pnpm --dir web install && pnpm --dir web build
cargo run -- serve --tickets-dir <folder>
```

Open the printed `board:` URL (it carries the access token in the `#token=` fragment). The folder is saved to the config after the first run. Config lives in `~/.config/millhouse` (override with `MILLHOUSE_HOME`).

## Token and Claude

The access token is in `~/.config/millhouse/token`. Register the MCP server with Claude:

```sh
claude mcp add --transport http millhouse http://127.0.0.1:7878/mcp --header "Authorization: Bearer <token>"
```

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

## Task runner

[`just`](https://just.systems) wraps the commands above (`brew install just`). Run `just` to list the recipes, or `just go` for a terminal menu over them (macOS and Linux; it is a separate developer tool in `tools/go`, not part of the product).

- Run: `serve` builds the board if needed and starts the server (`just serve --tickets-dir <folder>` on the first run); `url`, `open`, `copy-url` and `token-path` find the board and the token.
- Build: `web-install`, `web-build`, `web-dev`, `build`, `build-rust`.
- Test and lint: `test`, `test-rust`, `test-web`, `lint`, `fmt`, `fmt-check`, and `check` (format, lint and tests: the gate before merging).
- Claude: `mcp-add`, `mcp-remove`, `mcp-status` register the MCP server using the token file. `mcp-add` registers at Claude's default `local` scope (replacing an earlier `millhouse` registration), and the token is briefly visible in the process list while it runs, because it is in `claude`'s arguments.
- `check-go` tests the menu itself. `clean` removes the build output only, never the tickets folder or the config.
