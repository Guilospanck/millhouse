# Tickets, MCP Server and Board (build step 1) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** One local process that stores tickets as Markdown files, exposes them to an agent over MCP (Model Context Protocol) on HTTP, and serves a minimal Svelte board of the same data.

**Architecture:** A Rust crate `millhouse` (the owner's choice) with a library (`ticket`, `store`, `config`, `http`, `mcp`, `watch`) and a binary `millhouse serve`. `store` is the only writer of ticket files. `http` (axum) mounts the REST API for the page, the MCP service and the built web client; a file watcher first asks the store to log any outside change, then feeds a server-sent-events stream so the page refreshes after any change. `store` also notices files changed outside the app and logs them. The page lives in `web/` (Svelte 5 + Vite + TypeScript).

**Tech Stack:** Rust (edition 2021), tokio, axum, `rmcp` with `transport-streamable-http-server`, `toml`, `serde`, `time`, `notify`, `base64`, `mime_guess`, `tempfile` and `tower` (dev); Svelte 5, Vite, TypeScript, Vitest. Add every crate with `cargo add` (latest) so versions are not guessed; rmcp's API changed in 3.x, so follow its docs for the installed version.

**Spec:** `design.md` (sections Tickets, Attachments, Agent interface, Live view as far as the board goes, Build order step 1).

## Global Constraints

- Required ticket fields: `title`, `project`, `context` (`personal` or `work`). A ticket missing one is never queued and is flagged.
- Optional: `tags` (free text, any number), `description`, `priority`. Priority values `urgent`, `high`, `normal`, `low`; default `normal`.
- Status values `backlog`, `queued`, `working`, `in_review`, `blocked`, `done`.
- One Markdown file per ticket with front matter, in a folder the owner chooses. Every change, including a hand edit in an editor, is appended to the ticket's history (who, when, what; a hand edit's actor is `hand edit`).
- Attachments live in `<ticket-id>.attachments/` beside the ticket file; maximum 25 MB per file, configurable.
- MCP and the page share one HTTP server on localhost only; every `/api` and `/mcp` request needs a bearer token generated at first start.
- Only the `millhouse` process writes ticket files through the app; hand edits are picked up by the file watcher and logged to the history.
- Local, macOS first, Linux second. No GitHub or hosted infrastructure.
- Commit messages end with the line `Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>`. Never skip hooks.
- Ids are `T-0001`, `T-0002`, ... (max existing + 1); actor names are `owner` (page) and `agent` (MCP). Both are my calls.

## Review Focus

- A hand-edited file missing a required field: listed with its problems, `queue` refused (Task 1, Task 2).
- A file with unparseable front matter: listed as broken, does not break the listing (Task 2).
- Attachment names such as `../x`, `a/b`, `.hidden` or an empty name: rejected on upload, download and delete (Task 3).
- An upload over the limit: rejected, no partial file left, and axum's default 2 MB body limit raised on the upload route only (Task 3, Task 4).
- Two creates at the same moment: distinct ids (Task 2).

## File Structure

- `Cargo.toml`, `.gitignore`, `src/main.rs` (CLI `serve`), `src/lib.rs` (module list)
- `src/ticket.rs`: types, front-matter parse and render, `problems()`
- `src/store.rs`: folder-backed operations, history, attachments, write lock
- `src/config.rs`: config file, token file
- `src/http.rs`: router, bearer middleware, REST handlers, SSE, static files
- `src/watch.rs`: folder watcher to a `tokio::sync::broadcast` channel
- `src/mcp.rs`: MCP tool handler over `Store`
- `tests/`: `api.rs`, `mcp.rs` (integration)
- `web/`: `src/lib/{api,events,board,token}.ts`, `src/lib/{Board,Card,TicketDrawer,NewTicket}.svelte`, `src/App.svelte`

---

### Task 1: Ticket model and front matter

**Files:**
- Create: `Cargo.toml`, `.gitignore` (`target/`, `node_modules/`, `web/dist/`), `src/lib.rs`, `src/main.rs` (empty `fn main`), `src/ticket.rs`
- Test: unit tests in `src/ticket.rs`

**Interfaces:**
- Produces, in `ticket.rs` (all `Serialize + Deserialize + Clone + Debug + PartialEq`; enums use lowercase / snake_case names exactly as in Global Constraints):
  - `enum Context { Personal, Work }`, `enum Priority { Urgent, High, Normal, Low }` (`Default` = Normal), `enum Status { Backlog, Queued, Working, InReview, Blocked, Done }`
  - `struct Attachment { name: String, media_type: String, size: u64, added_by: String, added_at: OffsetDateTime }`
  - `struct HistoryEntry { at: OffsetDateTime, actor: String, text: String }`
  - `struct Ticket { id: String, title: Option<String>, project: Option<String>, context: Option<Context>, tags: Vec<String>, priority: Priority, status: Status, created_at: OffsetDateTime, attachments: Vec<Attachment>, history: Vec<HistoryEntry>, description: String }`
  - `Ticket::parse(id: &str, text: &str) -> Result<Ticket, String>`; `Ticket::render(&self) -> String`; `Ticket::problems(&self) -> Vec<String>` (one entry per missing or empty required field, e.g. `"missing title"`).
- File format: TOML front matter between `+++` lines (all fields except `id` and `description`, history and attachments as `[[history]]` and `[[attachments]]` tables), then the description as the Markdown body. The id comes from the file name, never from the file content.

- [ ] **Step 1: Scaffold.** `cargo init --lib --name millhouse`, add `src/main.rs`, `.gitignore`, `cargo add serde --features derive`, `cargo add toml`, then `cargo add time --features serde,formatting,parsing`.
- [ ] **Step 2: Write failing tests** `render_then_parse_round_trips` (a ticket with tags, one history entry, one attachment and a multi-line description survives), `parse_defaults_priority_normal_and_status_backlog`, `missing_required_fields_are_reported` (`problems()` of a file with only `title` lists project and context), `empty_title_counts_as_missing`, `broken_front_matter_is_an_error`.
- [ ] **Step 3: Run** `cargo test ticket` — expected: FAIL (items not defined).
- [ ] **Step 4: Implement** the types and the four functions in `src/ticket.rs`. Lenient parse: required fields are `Option`; only syntactically broken TOML is an `Err`.
- [ ] **Step 5: Run** `cargo test ticket` — expected: PASS.
- [ ] **Step 6: Commit** the scaffold (`design.md` and this plan are already committed): `git add -A && git commit -m "feat: ticket model with front matter"`.

### Task 2: Store (create, list, update, status, queue, comment, history)

**Files:**
- Create: `src/store.rs`; Modify: `src/lib.rs`
- Test: unit tests in `src/store.rs` using `tempfile::tempdir()`

**Interfaces:**
- Consumes: Task 1 types.
- Produces, in `store.rs`:
  - `struct Store` (`Store::open(dir: PathBuf, max_attachment_bytes: u64) -> io::Result<Store>`; creates the folder; `Clone` via an inner `Arc` holding a `Mutex<()>` write lock)
  - `struct NewTicket { title: String, project: String, context: Context, tags: Vec<String>, description: String, priority: Option<Priority> }`
  - `struct TicketPatch { title: Option<String>, project: Option<String>, context: Option<Context>, tags: Option<Vec<String>>, description: Option<String>, priority: Option<Priority> }`
  - `struct Filter { project: Option<String>, context: Option<Context>, tag: Option<String>, status: Option<Status>, priority: Option<Priority> }` (`Default`)
  - `enum TicketEntry { Ok { ticket: Ticket, problems: Vec<String> }, Broken { id: String, error: String } }` (serializable, tagged by `kind`)
  - `enum StoreError { NotFound(String), Invalid(String), TooLarge, Io(String) }` (`Display`)
  - Methods, all taking `actor: &str` last when they write: `create(NewTicket, actor) -> Result<Ticket>`, `get(id) -> Result<Ticket>`, `list(&Filter) -> Vec<TicketEntry>` (sorted by id; `Broken` entries match no filter field except an empty filter), `update(id, TicketPatch, actor)`, `set_status(id, Status, note: Option<&str>, actor)`, `queue(id, actor)`, `unqueue(id, actor)`, `comment(id, text, actor)`; each returns the updated `Ticket`. Also `dir(&self) -> &Path` and `max_attachment_bytes(&self) -> u64` (used by Tasks 4 and 6).
- Rules: `create` rejects empty title/project with `Invalid`; tags are trimmed, empty ones dropped, duplicates removed (order kept); writes go to a temp file then `rename`; every write appends a `HistoryEntry` describing the change (`"created"`, `"set status backlog → queued"` plus note, `"updated title, tags"`, comments as `"comment: <text>"`); setting status `Queued` (including via `queue`) fails with `Invalid` if `problems()` is non-empty; `unqueue` only works from `Queued` and sets `Backlog`.

- [ ] **Step 1: Write failing tests:** `create_assigns_sequential_ids_and_writes_file`, `create_rejects_empty_title`, `concurrent_creates_get_distinct_ids` (8 threads, all ids unique), `update_changes_only_given_fields_and_logs_history`, `tags_are_trimmed_and_deduplicated`, `queue_refused_when_required_field_missing` (write a file with no `project` by hand; assert `Invalid` and that status is unchanged), `unqueue_returns_to_backlog`, `set_status_blocked_records_note`, `list_filters_by_each_field`, `list_reports_broken_file_without_failing` (file with `+++` garbage), `hand_edited_file_with_problems_is_listed_with_them`.
- [ ] **Step 2: Run** `cargo test store` — expected: FAIL.
- [ ] **Step 3: Implement** `Store`. Id = `T-` plus the highest existing number + 1, zero-padded to 4, computed under the write lock; file name `<id>.md`.
- [ ] **Step 4: Run** `cargo test store` — expected: PASS.
- [ ] **Step 5: Commit** `feat: folder-backed ticket store`.

### Task 3: Attachments in the store

**Files:** Modify: `src/store.rs`; add `cargo add mime_guess`.

**Interfaces:**
- Consumes: Task 2 `Store`.
- Produces: `pub fn valid_attachment_name(name: &str) -> bool` (Task 5 reuses it), `add_attachment(&self, id: &str, name: &str, bytes: &[u8], actor: &str) -> Result<Attachment, StoreError>`, `attachment_path(&self, id: &str, name: &str) -> Result<PathBuf, StoreError>`, `remove_attachment(&self, id: &str, name: &str, actor: &str) -> Result<(), StoreError>`.
- Rules: a valid name is non-empty, has no `/`, `\`, NUL or `..`, does not start with `.`, is at most 255 bytes; an existing name is `Invalid` (no silent overwrite); more than `max_attachment_bytes` is `TooLarge` and nothing is written; `media_type` from `mime_guess` (fallback `application/octet-stream`); add and remove append history; the front matter list stays in sync with the folder; removing the last file leaves the folder in place.

- [ ] **Step 1: Write failing tests:** `add_then_read_back_bytes`, `add_records_metadata_and_history`, `rejects_traversal_and_bad_names` (cases `../x`, `a/b`, `.hidden`, ``, `a\b`) for add, path and remove, `duplicate_name_rejected`, `oversize_rejected_and_leaves_no_file` (limit 10 bytes, 11 sent; folder has no entries), `remove_deletes_file_and_entry`, `unknown_ticket_is_not_found`.
- [ ] **Step 2: Run** `cargo test attachment` — expected: FAIL.
- [ ] **Step 3: Implement** the three methods; write the file through a temp name then `rename`, after the size and name checks.
- [ ] **Step 4: Run** `cargo test attachment` — expected: PASS.
- [ ] **Step 5: Commit** `feat: ticket attachments`.

### Task 4: Config, token and HTTP API

**Files:**
- Create: `src/config.rs`, `src/http.rs`, `tests/api.rs`; Modify: `src/lib.rs`, `src/main.rs`
- `cargo add axum tokio --features tokio/full`, `cargo add tower-http --features fs,cors`, `cargo add serde_json clap --features clap/derive`, `cargo add --dev tower http-body-util`

**Interfaces:**
- Consumes: Store API from Tasks 2–3.
- Produces:
  - `config.rs`: `struct Config { tickets_dir: PathBuf, port: u16 (default 7878), max_attachment_mb: u64 (default 25), web_dir: PathBuf (default "web/dist") }`; `Config::load_or_init(home: &Path, tickets_dir_arg: Option<PathBuf>) -> Result<Config>` (home is `$MILLHOUSE_HOME` or `~/.config/millhouse`; reads `config.toml`; if missing, requires the argument and writes the file); `load_or_create_token(home: &Path) -> io::Result<String>` (32 random bytes hex in `<home>/token`, mode 0600, reused afterwards).
  - `http.rs`: `pub fn router(store: Store, token: String, web_dir: PathBuf, changes: broadcast::Sender<()>) -> Router`.
  - Routes (JSON; errors as `{"error": "..."}` with 404 `NotFound`, 400 `Invalid`, 413 `TooLarge`, 500 `Io`): `GET /api/tickets` (query: project, context, tag, status, priority) → `[TicketEntry]`; `POST /api/tickets` (body `NewTicket`) → 201 ticket; `GET /api/tickets/{id}`; `PATCH /api/tickets/{id}` (`TicketPatch`); `POST /api/tickets/{id}/status` (`{status, note?}`); `POST /api/tickets/{id}/queue`; `POST /api/tickets/{id}/unqueue`; `POST /api/tickets/{id}/comments` (`{text}`); `POST /api/tickets/{id}/attachments?name=` (raw body, `DefaultBodyLimit` set to the configured maximum plus 1 on this route only); `GET` and `DELETE /api/tickets/{id}/attachments/{name}`; `GET /api/events` (SSE; one `changed` event per message on `changes`); everything else served from `web_dir` with `index.html` fallback. Actor is `owner`.
  - Auth: middleware on `/api/**` requires `Authorization: Bearer <token>` (401 otherwise); static files need no token. The server binds `127.0.0.1` only.

- [ ] **Step 1: Write failing tests** in `tests/api.rs` driving `router` with `tower::ServiceExt::oneshot`: `api_requires_bearer_token` (none, wrong, right), `create_get_list_round_trip`, `invalid_create_is_400`, `unknown_ticket_is_404`, `queue_of_flagged_ticket_is_400`, `status_and_comment_endpoints_update_history`, `upload_download_delete_attachment`, `upload_over_limit_is_413_and_not_stored` (limit 1 MB configured via `Store::open`), `upload_larger_than_2mb_works_when_limit_allows` (3 MB with limit 25), `traversal_name_is_400_on_all_attachment_routes`, `static_index_served_without_token`. Unit tests in `config.rs`: `token_is_stable_across_calls_and_0600`, `first_run_without_tickets_dir_errors`, `config_round_trips`.
- [ ] **Step 2: Run** `cargo test --test api` and `cargo test config` — expected: FAIL.
- [ ] **Step 3: Implement** `config.rs` and `http.rs`; in `main.rs` a clap command `millhouse serve [--tickets-dir PATH]` that loads config and token, builds the store, creates the broadcast channel, binds `127.0.0.1:<port>`, and prints `http://127.0.0.1:<port>/#token=<token>` and the MCP URL `http://127.0.0.1:<port>/mcp`.
- [ ] **Step 4: Run** `cargo test` — expected: PASS.
- [ ] **Step 5: Commit** `feat: config, token and REST API`.

### Task 5: Hand edits are logged

**Files:** Modify: `src/store.rs`; tests in `src/store.rs`.

**Interfaces:**
- Consumes: Tasks 1–3 `Store`.
- Produces: `Store::sync_external(&self) -> Vec<String>` (ids whose history it appended to). `Store` keeps, behind the write lock, a map id → text of the file as the store last wrote or saw it. `open` fills the map without logging. Every store write updates the map entry. `sync_external` scans the folder under the write lock and, for each ticket file:
  - not in the map: logs `"created by hand"`, actor `hand edit`;
  - text differs from the map and the file parses: logs `"edited by hand: <comma-separated changed fields>"` (fields compared: title, project, context, tags, priority, status, description, attachment names; history and `created_at` are ignored), rewrites the file with the new entry and updates the map;
  - text differs but the file does not parse: leaves it and the map entry alone (it is logged once it parses again);
  - map entry whose file is gone: removed from the map.
  - attachments: for each ticket, compare the front matter's attachment list with the files in `<id>.attachments/` (names failing Task 3's name rules, such as dotfiles, are ignored): a file not listed is added to the list (size, `mime_guess` type, `added_by` `hand edit`, `added_at` now) and logged `"attachment added by hand: <name>"`; a listed file that is gone is dropped from the list and logged `"attachment removed by hand: <name>"`; a size change is logged `"attachment changed by hand: <name>"` and updates `size`.
  Running it twice in a row logs once.

- [ ] **Step 1: Write failing tests:** `hand_edit_appends_entry_naming_changed_fields` (change tags and priority; entry text names `tags, priority`, actor `hand edit`), `own_writes_are_not_logged_as_hand_edits` (create, update, comment, `sync_external()` returns empty and history length is unchanged), `sync_is_idempotent`, `hand_created_file_logged_as_created_by_hand`, `preexisting_files_not_logged_at_open`, `broken_edit_logged_after_it_parses_again`, `editing_only_the_history_section_is_not_logged`, `file_dropped_into_attachments_folder_is_listed_and_logged`, `file_deleted_from_attachments_folder_is_unlisted_and_logged`, `dotfile_in_attachments_folder_is_ignored`, `own_attachment_writes_are_not_logged_as_hand_edits`, `deleted_file_is_forgotten_then_recreated_by_hand_is_logged`.
- [ ] **Step 2: Run** `cargo test sync` — expected: FAIL.
- [ ] **Step 3: Implement** the map and `sync_external`.
- [ ] **Step 4: Run** `cargo test store` — expected: PASS.
- [ ] **Step 5: Commit** `feat: log hand edits to ticket history`.

### Task 6: Folder watcher and live events

**Files:** Create: `src/watch.rs`; Modify: `src/main.rs`, `src/lib.rs`; `cargo add notify`; test in `src/watch.rs`.

**Interfaces:**
- Consumes: `Store::sync_external` (Task 5).
- Produces: `pub fn watch(store: Store, tx: broadcast::Sender<()>) -> notify::Result<RecommendedWatcher>` (recursive over the store's folder; after a 150 ms quiet period following any create/modify/remove event it calls `store.sync_external()`, then sends `()`; the caller keeps the returned watcher alive).
- Consumes: the `changes` sender from Task 4; `main.rs` calls `watch` with the store and holds the watcher for the process lifetime.

- [ ] **Step 1: Write failing tests:** `store_write_triggers_a_change_event` (create a ticket through `Store`, `tx.subscribe().recv()` within 2 s, and no `edited by hand` entry appears), `hand_edit_triggers_a_change_event_and_a_history_entry` (overwrite the file with `std::fs::write`; after the event the ticket's history has one `edited by hand` entry), `burst_of_writes_collapses_to_few_events` (10 writes, at most 3 events).
- [ ] **Step 2: Run** `cargo test watch` — expected: FAIL.
- [ ] **Step 3: Implement** `watch` with `notify::recommended_watcher` and a debounce task; run `sync_external` on a blocking thread.
- [ ] **Step 4: Run** `cargo test watch` — expected: PASS; also `cargo test` overall.
- [ ] **Step 5: Commit** `feat: watch ticket folder for changes`.

### Task 7: MCP server

**Files:** Create: `src/mcp.rs`, `tests/mcp.rs`; Modify: `src/http.rs` (mount the service at `/mcp` behind the same bearer middleware), `src/lib.rs`; `cargo add rmcp --features server,macros,transport-streamable-http-server` and `cargo add --dev rmcp --features client,transport-streamable-http-client-reqwest`; `cargo add schemars`, `cargo add base64`.

**Interfaces:**
- Consumes: `Store`.
- Produces: `struct TicketTools { store: Store }` (`Clone`) implementing the rmcp server handler with these tools, each taking a params struct deriving `Deserialize + JsonSchema` and returning the ticket(s) as JSON text (errors become MCP tool errors with the `StoreError` message), actor `agent`:
  `create_ticket(title, project, context, tags?, description?, priority?)`, `get_ticket(id)`, `list_tickets(project?, context?, tag?, status?, priority?)`, `update_ticket(id, title?, project?, context?, tags?, description?, priority?)`, `set_status(id, status, note?)`, `set_priority(id, priority)`, `queue_ticket(id)`, `unqueue_ticket(id)`, `add_comment(id, text)`, `add_attachment(id, name, path? | content_base64?)` (exactly one of the two; `path` is read from the host with the size limit applied before reading the whole file), `list_attachments(id)`, `remove_attachment(id, name)`, `show_agents()` (tickets with status `working`; empty until the runner exists), `show_blocked()` (tickets with status `blocked`, each with the text of its latest history entry as `reason`).
- Mounted statelessly (`with_legacy_session_mode(false)`, `with_json_response(true)`), handler built per request from a cloned `Store`.

- [ ] **Step 1: Write failing integration tests** in `tests/mcp.rs` (start `router` on `127.0.0.1:0`, connect an rmcp streamable-HTTP client with the bearer header): `lists_all_tools` (the 14 names above), `create_then_list_filters`, `queue_flagged_ticket_returns_tool_error`, `show_blocked_returns_reason_from_note`, `add_attachment_from_base64_and_from_path`, `add_attachment_with_both_or_neither_source_is_error`, `unauthenticated_connection_is_rejected`.
- [ ] **Step 2: Run** `cargo test --test mcp` — expected: FAIL.
- [ ] **Step 3: Implement** `TicketTools` and mount it; follow the rmcp docs for the installed version for the exact macro and builder names.
- [ ] **Step 4: Run** `cargo test` — expected: PASS.
- [ ] **Step 5: Commit** `feat: MCP server over the ticket store`.

### Task 8: Web client: board

**Files:** Create `web/` with Vite's `svelte-ts` template (`pnpm create vite web --template svelte-ts`), then `src/lib/{api,events,board,token}.ts`, `src/lib/board.test.ts`, `src/lib/{Board,Card}.svelte`; Modify `src/App.svelte`, `vite.config.ts` (dev proxy `/api` → `http://127.0.0.1:7878`); `pnpm add -D vitest`.

**Interfaces:**
- Produces:
  - `token.ts`: `getToken(): string | null` reads `#token=` from `location.hash` once, stores it in `sessionStorage` (wrapped in try/catch), clears the hash.
  - `api.ts`: typed wrappers `listTickets(): Promise<TicketEntry[]>`, `getTicket`, `createTicket`, `patchTicket`, `setStatus`, `queue`, `unqueue`, `addComment`, `uploadAttachment(id, file)`, `deleteAttachment`, `fetchAttachment(id, name): Promise<Blob>`, all sending the bearer header and throwing `Error(message)` from `{"error"}` bodies. Types mirror Task 1–2 JSON.
  - `events.ts`: `subscribe(onChange: () => void): () => void` reads `/api/events` with `fetch` and a `ReadableStream` reader (EventSource cannot send the header), reconnects after 2 s on failure.
  - `board.ts`: `STATUSES` (the six, in order), `groupByStatus(entries: TicketEntry[]): Record<Status, Ticket[]>` (ordered by priority urgent→low, then id; `Broken` entries go to a separate `broken` list returned by `brokenEntries(entries)`).
  - `Board.svelte`: six columns with counts; a banner listing broken files; `Card.svelte`: title, id, project, context badge, priority marker, tag chips, a "needs fields" flag when `problems` is non-empty. Clicking a card sets `selectedId` (Task 9 uses it).

- [ ] **Step 1: Write failing tests** in `board.test.ts`: `groups_by_status_in_priority_order`, `broken_entries_are_separated`, `ties_break_by_id`.
- [ ] **Step 2: Run** `pnpm vitest run` in `web/` — expected: FAIL.
- [ ] **Step 3: Implement** `board.ts`, then `token.ts`, `api.ts`, `events.ts`, and the two components; `App.svelte` loads the list on mount and on every `subscribe` callback. Style it plainly but cleanly: system font, a card per ticket, light and dark via `prefers-color-scheme`.
- [ ] **Step 4: Run** `pnpm vitest run` and `pnpm exec svelte-check` — expected: PASS, no errors.
- [ ] **Step 5: Commit** `feat: web board`.

### Task 9: Web client: ticket drawer, create form, attachments

**Files:** Create `web/src/lib/{TicketDrawer,NewTicket}.svelte`; Modify `web/src/App.svelte`, `Board.svelte`; add `README.md` (how to build, run, connect Claude).

**Interfaces:**
- Consumes: Task 8 `api.ts`, `events.ts`, `selectedId`.
- Produces: `NewTicket.svelte` (title, project, context select, optional tags comma-separated, priority, description; submit disabled until the three required fields are filled); `TicketDrawer.svelte` (edit fields, status select with a note input when choosing `blocked`, queue/unqueue button disabled with the problem text when the ticket is flagged, comment box, history list, attachment list with upload by file picker, drag-and-drop and paste, image attachments previewed through `fetchAttachment` blob URLs, delete button); errors from the API shown inline.
- `README.md` states: `pnpm --dir web build`, `cargo run -- serve --tickets-dir <folder>`, open the printed URL, and register the MCP server with `claude mcp add --transport http millhouse http://127.0.0.1:7878/mcp --header "Authorization: Bearer <token>"` (token from `~/.config/millhouse/token`).

- [ ] **Step 1: Write failing test** in `board.test.ts` for a pure helper `parseTags(input: string): string[]` (trims, drops empties, dedupes) added to `board.ts`.
- [ ] **Step 2: Run** `pnpm vitest run` — expected: FAIL; implement `parseTags`; re-run — PASS.
- [ ] **Step 3: Implement** the two components and wire them into `App.svelte`.
- [ ] **Step 4: Verify end to end.** Run `pnpm --dir web build`, then `timeout -k 5 120 cargo run -- serve --tickets-dir "$(mktemp -d)"` in the background; with the printed token `curl` the REST API to create a ticket, then open the page and confirm: the card appears without reload, the drawer edits and logs history, an image upload previews, a flagged hand-written file shows "needs fields" and refuses queueing, and the MCP client test from Task 7 passes against the same binary. You cannot open a browser: verify the REST, upload and hand-edit parts with `curl`, `pnpm build`, `pnpm vitest run` and `pnpm exec svelte-check`, and list the visual checks (card appears live, image preview, flag display) as "not verified visually" in your report. Stop the server afterwards and list leftover processes.
- [ ] **Step 5: Commit** `feat: ticket drawer, create form and README`.

---

## Self-review notes

- Spec coverage: tickets and flagging (1–2), history (2), attachments incl. size limit and context isolation prerequisites (3; the sandbox mount belongs to the runner, build step 2), MCP tools and token (4, 7), hand-edit pickup and logging (5–6), minimal board (8–9). Not in this plan, by design: runner, playbooks, vim keys, tmux shortcuts, sandbox terminals, `pr_url` on the ticket (step 2).
- Types used across tasks (`Store`, `TicketEntry`, `NewTicket`, `TicketPatch`, `Filter`, `StoreError`) are defined once in Tasks 1–2 and referred to by name afterwards.
