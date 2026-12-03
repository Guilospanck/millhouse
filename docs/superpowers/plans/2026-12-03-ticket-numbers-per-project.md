# Ticket Numbers Per Project Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Each project numbers its own tickets (`T-0001` upward); a ticket's full name is `<project>/T-<n>` everywhere, files live at `tickets_dir/<project>/T-<n>.md`, counters live in `<home>/ticket-numbers.toml`, and a backlog ticket can move to another project (renumbered).

**Architecture:** A new `TicketId { project, number }` type (`src/ticket_id.rs`) owns the full name, its short form, its flat form (one safe word for paths, shell, tmux) and its git branch. The store keeps `id: &str` (the full name) in its API, parses it with `TicketId`, lays files out per project folder and allocates numbers from a counters file in the home. Every place that builds a path part, shell word or tmux name from an id switches to `TicketId::flat()`; HTTP routes become `/api/tickets/{project}/{number}/...`. A move is a store operation under the store lock; a move hook renames the runner's state and saved runs, and a `changed` event carrying `{from, to}` lets the TUI and web client follow the ticket.

**Tech Stack:** Rust (axum, tokio, serde, toml, notify, ratatui), Svelte 5 + TypeScript (Vitest).

**Spec:** `docs/superpowers/specs/2026-12-03-ticket-numbers-per-project-design.md`

## Global Constraints

- Full name: `<project>/T-<n>`, number shown with at least 4 digits (`bob/T-0001`). Only the canonical spelling is an id: the digits must equal `format!("{:04}", n)` (so `T-1`, `T-00001` are not ids). Rule (mine): a hand-made `T-7.md` is not a ticket; name it `T-0007.md`.
- Storage: `tickets_dir/<project>/T-<n>.md`, `tickets_dir/<project>/T-<n>.attachments/`, temp `tickets_dir/<project>/.T-<n>.tmp`. The folder is the project; the file has no `project` key.
- A hand-written `project = "..."` in a ticket file is kept as an unknown key and gives the problem exactly: `project comes from the folder; move the ticket instead`.
- Counters: `<home>/ticket-numbers.toml` (`config::TICKET_NUMBERS_FILE`), a TOML table `"<project>" = <next number>`, written atomically (temp file in the same folder + rename). `tickets_dir/.next-id` is not read or written. `millhouse reset` keeps the counters file.
- A number is never reused in a project: next = max(counter, 1 + highest `T-<n>.md` / `T-<n>.attachments` in the project folder).
- Old flat files `tickets_dir/T-<n>.md` are not read; `millhouse serve` prints one warning naming them. `millhouse reset` deletes them as before.
- Move: only status `backlog`; any other status is refused with exactly `only a ticket in backlog can move to another project`. The moved ticket stays `backlog`, gets the new project's next number, its history gets `moved from <old full name>`, the old name answers nowhere.
- A bare id (`T-0001`) given where a full name is needed is refused with exactly `give the project too: <project>/T-0001` (`<project>` literal, `T-0001` replaced by what was given).
- Flat form: `<enc(project)>-T-<n>` where `enc` maps `_` → `__`, `.` → `_d`, other bytes unchanged; result uses only `[A-Za-z0-9_-]`, never starts with `-`. The session shell checks (`[A-Za-z0-9_-]`) stay as they are.
- Git branch: `millhouse/<project>/T-<n>`. Sandbox folder: `/sandbox/tickets/<flat>`. tmux session and window names, host share folders, message image folders and `runs/<...>` folders: `<flat>`.
- Project names (rule, mine, for git refs): `projects::valid_name` also refuses names containing `..`, ending in `.` or ending in `.lock`.
- Tests never touch `~/.config/millhouse`, real tickets, real tmux, sandboxes or port 7878 (temp dirs, fakes, `osh::sim`).
- Work on `main`, no branches or worktrees, one commit per task. Never push. Never bypass git hooks (no `--no-verify`).
- Each task runs only its targeted tests; Task 11 runs `just check` once. Between Task 3 and Task 10 some tests outside the task's targets may fail on id strings; the task that owns that module fixes them, and Task 11 proves all green.

## Review Focus

1. A project name that contains `-T-<digits>`, `_`, `.`, or both `_d` and `.` (e.g. `a_d` vs `a.`) must give distinct flat forms that read back to the same id (Task 1 test `flat_form_round_trips_every_allowed_character`).
2. A garbled `ticket-numbers.toml` (hand edit, half-written by another tool) must refuse new tickets with a message naming the file, never restart numbering at 1 (Task 2 test `broken_counters_file_refuses_and_is_left_alone`).
3. A lost counters file, or a hand-placed `T-0009.md`, must still never hand out a number already on disk (Task 3 test `numbers_go_past_files_on_disk_and_a_lost_counters_file`).
4. Two creates in two projects at once must both keep their counters (no lost update of the shared file) (Task 3 test `concurrent_creates_in_two_projects_keep_both_counters`).
5. A move that fails half-way (target folder cannot be made) must leave the old ticket, its attachments and its name intact (Task 8 test `failed_move_leaves_the_old_ticket_whole`).

---

### Task 1: The `TicketId` type, and project names safe for git refs

**Files:**
- Create: `src/ticket_id.rs`
- Modify: `src/lib.rs` (`pub mod ticket_id;`), `src/projects.rs` (`valid_name`)
- Test: `src/ticket_id.rs` `mod tests`, `src/projects.rs` tests

**Interfaces:**
- Produces (all in `crate::ticket_id`):
  - `#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)] pub struct TicketId { pub project: String, pub number: u64 }`
  - `pub fn new(project: &str, number: u64) -> Result<TicketId, TicketIdError>` (project must pass `projects::valid_name`; number ≥ 1)
  - `impl Display` → `<project>/T-<n:04>`; `impl FromStr<Err = TicketIdError>` (split at the first `/`)
  - `pub fn from_parts(project: &str, short: &str) -> Result<TicketId, TicketIdError>` (HTTP path parts)
  - `pub fn short(&self) -> String` → `T-0001`
  - `pub fn short_number(s: &str) -> Option<u64>` (free fn; canonical `T-<digits>` only)
  - `pub fn flat(&self) -> String`; `pub fn from_flat(s: &str) -> Option<TicketId>` (split at the last `-T-`; must round-trip exactly)
  - `pub fn branch(&self) -> String` → `millhouse/<project>/T-<n:04>`
  - `pub fn api_path(&self) -> String` → `/api/tickets/<project>/T-<n:04>`
  - `pub const FLAT_MAX: usize = 223;` (2 × 100 + 3 + 20)
  - `pub enum TicketIdError { Bare(String), BadProject(String), BadNumber(String) }` with `Display`: `Bare(s)` → `give the project too: <project>/{s}`; `BadProject(p)` → `bad project name: {p:?}`; `BadNumber(s)` → `not a ticket id: {s}`. `Bare` when the input has no `/` and is a canonical short id.

- [ ] **Step 1: Write failing tests**
  - `parses_and_displays`: `"bob/T-0001".parse::<TicketId>()` → `project "bob"`, `number 1`, `to_string() == "bob/T-0001"`; `short() == "T-0001"`; `branch() == "millhouse/bob/T-0001"`; `api_path() == "/api/tickets/bob/T-0001"`; `"bob/T-12345"` → 12345 and displays `bob/T-12345`.
  - `refuses_non_canonical_and_bad_input`: each of `"bob/T-1"`, `"bob/T-00001"`, `"bob/T-"`, `"bob/T-0001x"`, `"bob/x"`, `"/T-0001"`, `"../T-0001"`, `".x/T-0001"`, `"a/b/T-0001"`, `"bob/T-0000"` is `Err`.
  - `bare_id_asks_for_the_project`: `"T-0001".parse::<TicketId>().unwrap_err().to_string() == "give the project too: <project>/T-0001"`.
  - `flat_form_round_trips_every_allowed_character`: for every byte `c` in `[A-Za-z0-9._-]` and projects `format!("a{c}")` (skip those `valid_name` refuses), `format!("a{c}{c}b")`, plus `"a-T-1"`, `"_"`, `"a_d"`, `"a.d"`, `"x__"`, `"a-T-0002-T-3"`, and numbers `1`, `10000`, `u64::MAX`: `from_flat(&id.flat()) == Some(id)`, `flat()` matches only `[A-Za-z0-9_-]`, does not start with `-`, has length ≤ `FLAT_MAX`. Also all flats in the set are distinct (collect into a `HashSet`, same length as the ids). And `from_flat("a-T-1")` is `None` (non-canonical), `from_flat("a_x-T-0001")` is `None` (bad escape), `from_flat("-T-0001")` is `None`.
  - `flat_examples`: `bob/T-0001` → `bob-T-0001`; `my.app/T-0002` → `my_dapp-T-0002`; `a_b/T-0003` → `a__b-T-0003`.
  - projects `valid_name_refuses_git_unsafe_names`: `a..b`, `a.`, `x.lock` are refused; `a.b`, `a-b_c` still accepted.

- [ ] **Step 2: Run** `cargo test --lib ticket_id:: projects::valid_name` → fails to compile / FAIL.

- [ ] **Step 3: Implement** `src/ticket_id.rs` with the Interfaces above (project check reuses `crate::projects::valid_name`); tighten `valid_name` (`!name.contains("..") && !name.ends_with('.') && !name.ends_with(".lock")`).

- [ ] **Step 4: Run** `cargo test --lib ticket_id:: projects::` → PASS; `cargo clippy --all-targets -- -D warnings` clean.

- [ ] **Step 5: Commit** `feat(ticket_id): full ticket names, their flat form and branch`.

### Task 2: The counters file

**Files:**
- Create: `src/ticket_numbers.rs`
- Modify: `src/lib.rs`, `src/config.rs` (`pub const TICKET_NUMBERS_FILE: &str = "ticket-numbers.toml";`)
- Test: `src/ticket_numbers.rs` `mod tests`

**Interfaces:**
- Produces:
  - `pub fn read(path: &Path) -> Result<BTreeMap<String, u64>, String>` — missing file → empty map; unreadable or not a TOML table of non-negative integers → `Err("<file name>: <error>; fix or remove the file")` (file name only, no absolute path: messages reach HTTP clients).
  - `pub fn allocate(path: &Path, project: &str, floor: u64) -> Result<u64, String>` — `n = max(map[project] or 1, floor)`; writes `map[project] = n + 1` atomically (temp `<file>.tmp` + rename, created exclusively like `store::write_atomic`; make `write_atomic` `pub(crate)` and reuse it), returns `n`. Overflow → `Err("ticket number counter exhausted for <project>; fix ticket-numbers.toml")`. The caller holds the store lock (one writer per process).

- [ ] **Step 1: Write failing tests**
  - `missing_file_starts_at_one`: `allocate(p, "bob", 1) == Ok(1)`, then `Ok(2)`; file then parses to `{"bob": 3}`.
  - `projects_count_separately`: `allocate(p,"alice",1)` ×3 then `allocate(p,"bob",1) == Ok(1)`; `read(p)` has `alice = 4`, `bob = 2`.
  - `floor_moves_past_files`: `allocate(p, "bob", 9) == Ok(9)`, next `allocate(p,"bob",1) == Ok(10)`.
  - `names_with_dots_round_trip`: project `my.app` → key quoted, reads back.
  - `broken_counters_file_refuses_and_is_left_alone`: file `"bob = \"x\"\n"` and file `"not toml ="` → `allocate` is `Err(e)` with `e.starts_with("ticket-numbers.toml: ")`; file bytes unchanged.
  - `exhausted_counter_is_an_error`: `bob = 18446744073709551615` → `Err` containing `exhausted`.
  - `no_temp_file_left_after_write`.

- [ ] **Step 2: Run** `cargo test --lib ticket_numbers::` → FAIL.
- [ ] **Step 3: Implement** with `toml::from_str::<BTreeMap<String, u64>>` / `toml::to_string`.
- [ ] **Step 4: Run** `cargo test --lib ticket_numbers::` → PASS.
- [ ] **Step 5: Commit** `feat(store): per-project ticket number counters in the home`.

### Task 3: Store lays tickets out per project

**Files:**
- Modify: `src/store.rs` (everything keyed by id: `valid_id`, `number_with_suffix`, `ticket_number`, `ticket_ids`, `NEXT_ID`, `path`, `attachments_dir`, `check_attachment_args`, `read`, `write`, `create`, `allocate_number`, `list`, `sync_external`, `sync_ticket` (drop the registered-spelling fixup of `t.project`), `sync_attachments`, `problems_with`, `Store::open`), `src/ticket.rs` (`FrontMatter` loses `project`; `parse` leaves `project: None`; `render` never writes it), call sites of `Store::open` (`src/main.rs` ×2, `src/projects.rs` test, `src/watch.rs` test, `src/tui/run.rs` test, tests under `tests/` that open a store)
- Test: `src/store.rs` tests (rewrite every `"T-000n"` / `s.dir().join("T-...")` to the per-project layout), `src/ticket.rs` tests, `src/watch.rs` tests

**Interfaces:**
- Consumes: Task 1 `TicketId`, `short_number`; Task 2 `ticket_numbers::allocate`.
- Produces:
  - `pub fn open(dir: PathBuf, counters: PathBuf, max_attachment_bytes: u64) -> io::Result<Store>` (callers pass `home.join(config::TICKET_NUMBERS_FILE)`; tests a temp path).
  - `pub fn ticket_path(&self, id: &str) -> Result<PathBuf>` (was private `path`) and `pub fn attachments_folder(&self, id: &str) -> Result<PathBuf>` (was `attachments_dir`).
  - `pub fn old_layout_files(&self) -> Vec<String>` — names of `T-<n>.md` directly in `dir`, sorted.
  - `pub const PROJECT_FROM_FOLDER: &str = "project comes from the folder; move the ticket instead";`
  - `fn parse_id(id: &str) -> Result<TicketId>`: `TicketIdError::Bare` → `StoreError::Invalid(<its Display>)`, any other error → `StoreError::NotFound(id)`. Every public method that takes `id` goes through it before any path is built.
  - `Ticket.id` is the full name; `Ticket.project` is `Some(id.project)` set by the store after `Ticket::parse`. `TicketEntry::Broken.id` is the full name. `seen` is keyed by full name.
  - `is_store_entry(name)` keeps its meaning for the old flat names (Task 4 adds the per-project walk).

- [ ] **Step 1: Write failing tests** (add; then port the existing store tests to project `p` folders and full names):
  - `create_numbers_each_project_from_one`: projects `alice`, `bob` (registered via `with_projects_dir`); 3 creates in `alice` → ids `alice/T-0001..3`; first in `bob` → `bob/T-0001`; files `dir/alice/T-0003.md` and `dir/bob/T-0001.md` exist; the bob file has no `project` line; `get("bob/T-0001").project == Some("bob")`.
  - `numbers_go_past_files_on_disk_and_a_lost_counters_file`: write `dir/bob/T-0009.md` by hand (valid ticket text) and make `dir/bob/T-0011.attachments/`; next create in `bob` → `bob/T-0012`; delete the counters file; next create → `bob/T-0013` (the files on disk still set the floor).
  - `concurrent_creates_in_two_projects_keep_both_counters`: 8 threads, alternating `alice`/`bob`, 5 creates each; all 40 ids distinct; each project's numbers are `1..=20`; counters file has `alice = 21`, `bob = 21`.
  - `a_bare_id_is_refused_with_the_hint`: `get("T-0001")` → `Err(StoreError::Invalid(m))` with `m == "give the project too: <project>/T-0001"`.
  - `unknown_ids_are_not_found`: `get("bob/T-0099")`, `get("../T-0001")`, `get("bob/T-1")` → `NotFound`.
  - `list_walks_project_folders_in_order`: tickets in `bob` and `alice` → listed `alice/T-0001, alice/T-0002, bob/T-0001`; a folder `dir/zed/` (not registered) with `T-0001.md` → listed with problem starting `needs a project`; a file `dir/T-0001.md` (old layout) is not listed; a folder named `.x` or `-x` is skipped.
  - `old_flat_files_are_named`: `dir/T-0001.md`, `dir/T-0002.md` → `old_layout_files() == ["T-0001.md","T-0002.md"]`.
  - `a_project_line_is_ignored_and_flagged`: hand-written file `dir/bob/T-0001.md` with `project = "alice"` → `get` gives `project Some("bob")`, `problems(&t)` contains `PROJECT_FROM_FOLDER`; `queue` is refused; after a store write the line is still in the file; after removing the line by hand and `sync_external`, the problem is gone.
  - `hand_created_file_in_a_project_folder_is_logged`: existing test ported to `dir/p/T-0001.md`.
  - `attachments_live_in_the_project_folder`: `add_attachment("p/T-0001","a.txt",..)` writes `dir/p/T-0001.attachments/a.txt`; `attachment_path` returns it.
  - ticket.rs: `render_has_no_project_line`; `parse` of a file with `project = "x"` keeps `"project"` in `extra` and `project == None`.

- [ ] **Step 2: Run** `cargo test --lib store:: ticket::` → FAIL.

- [ ] **Step 3: Implement.** Paths: `dir/<id.project>/<id.short()>.md` etc.; the project folder is made with `create_dir` on first write after `is_real_dir` (a symlinked project folder is refused like a symlinked attachments folder). `allocate_number(&self, project: &str)` scans only `dir/<project>/` for the floor and calls `ticket_numbers::allocate` under the store lock. `create` uses the registered spelling as the folder name. `list`/`sync_external`/`open` walk `dir/*/` whose name passes `projects::valid_name` and is a real dir, then canonical `T-<n>.md` inside; sort by `(project, number)`. `problems_with` adds `PROJECT_FROM_FOLDER` when `t.extra.contains_key("project")`. Remove `NEXT_ID` and its tests.

- [ ] **Step 4: Run** `cargo test --lib store:: ticket:: watch:: projects::` → PASS; `cargo build --all-targets` compiles (other modules' runtime test failures are owned by later tasks).

- [ ] **Step 5: Commit** `feat(store): tickets live in a folder per project, numbered per project`.

### Task 4: Reset and serve know the new layout

**Files:**
- Modify: `src/store.rs` (`is_store_entry`), `src/reset.rs` (`plan`, `run`), `src/main.rs` (serve: print the old-layout warning once after `Store::open`)
- Test: `src/reset.rs` tests

**Interfaces:**
- Consumes: Task 3 `old_layout_files`, layout.
- Produces: `reset::plan` deletes, in `tickets_dir`: old flat store entries (as today) and, inside every real subfolder whose name passes `projects::valid_name`, the store entries there (`T-<n>.md`, `T-<n>.attachments`, `.T-<n>.tmp`); after deleting, a project folder left empty is removed (`fs::remove_dir`, a non-empty one is left). `keep` lists `<home>/ticket-numbers.toml` when it exists and no longer lists `.next-id`.
- Serve warning text (exact): `warning: tickets_dir has ticket files in the old layout, which are not read: <names joined by ", ">; tickets now live in <tickets_dir>/<project>/` (printed with `eprintln!`, only when the list is non-empty).

- [ ] **Step 1: Failing tests** in `reset.rs`:
  - `plan_deletes_tickets_in_project_folders_and_keeps_the_counters`: fixture with `tickets/bob/T-0001.md`, `tickets/bob/T-0001.attachments/a`, `tickets/bob/notes.txt`, `tickets/T-0003.md` (old), `home/ticket-numbers.toml` → `delete` holds the three store entries, `keep` holds `ticket-numbers.toml`; after `run`, `tickets/bob/notes.txt` and `ticket-numbers.toml` remain, `tickets/bob/T-0001.md` is gone.
  - `an_emptied_project_folder_is_removed`: `tickets/alice/T-0001.md` only → after `run`, `tickets/alice` is gone.
  - `symlinked_project_folder_is_not_followed`: `tickets/evil -> <outside dir with T-0001.md>` → nothing outside is deleted.
  - Update `tickets_dir_keeps_unknown_files` (drop `.next-id` from the kept list; it is simply left alone).
- [ ] **Step 2: Run** `cargo test --lib reset::` → FAIL.
- [ ] **Step 3: Implement**; the main.rs warning has no unit test (one `eprintln!` over a tested list).
- [ ] **Step 4: Run** `cargo test --lib reset:: store::` → PASS.
- [ ] **Step 5: Commit** `feat(reset): delete tickets in project folders, keep the number counters`.

### Task 5: Sandbox-side names: folder, branch, tmux

**Files:**
- Modify: `src/playbook.rs` (`TicketFiles::for_ticket`, branch at ~521 and ~730, `PREPARE_SCRIPT`/`CLEANUP_SCRIPT` branch check), `src/session_ctl.rs` (`TICKET_MAX`, public methods that take a ticket), `src/terminal.rs` (`issue`), `src/runner.rs` (every call of `TicketFiles::for_ticket`, `ctl.*` session calls, `cleanup_with`, the tmux session name returned by `ensure_session_with`), `src/osh/sim.rs` if it hard-codes `/sandbox/tickets/T-...`
- Test: `src/playbook.rs`, `src/session_ctl.rs`, `src/terminal.rs`, `src/runner.rs` tests; `tests/runner.rs`, `tests/terminal_ws.rs`, `tests/osh_http.rs`

**Interfaces:**
- Consumes: Task 1 `TicketId::{flat, branch, FLAT_MAX}`.
- Produces:
  - `TicketFiles::for_ticket(id: &TicketId) -> TicketFiles` → `/sandbox/tickets/<flat>`.
  - session_ctl public methods that took `ticket: &str` (`start`, `alive`, `kill`, and the rest that compare `ticket_of(f)`) take `ticket: &TicketId` and use `ticket.flat()` as the tmux session name and folder check; `valid_ticket` stays a `&str` check with `TICKET_MAX = crate::ticket_id::FLAT_MAX`.
  - `Terminals::issue(ticket: &TicketId, ...)`.
  - Runner: one private helper `fn tid(id: &str) -> Result<TicketId, String>` (message from `TicketIdError`), used where a sandbox name is built from an id string. The branch is `t_id.branch()` (same text as `format!("millhouse/{}", t.id)` now that `t.id` is the full name — use `branch()` so the source says what it means).
  - Both shell scripts refuse a branch containing `..` (`case "$3" in ""|-*|*..*)` in prepare, same for `$2` in cleanup), message `bad branch`.

- [ ] **Step 1: Failing tests:**
  - playbook: `ticket_folder_uses_the_flat_name`: `TicketFiles::for_ticket(&"my.app/T-0007".parse()?)` → `dir == "/sandbox/tickets/my_dapp-T-0007"`, `worktree() == ".../repo"`; the saved plan of a ticket `p/T-0007` has `ticket_dir == "/sandbox/tickets/p-T-0007"` and its prepare argv carries branch `millhouse/p/T-0007`; port the `T-0007` / `t-1` assertions.
  - playbook script test: prepare and cleanup with branch `millhouse/a..b/T-1` exit 2 with `bad branch` (follow the existing `cleanup_with` bad-args table at ~1716).
  - session_ctl: `valid_ticket_takes_the_longest_flat_name`: a `TicketId` with a 100-char project of `_` and number `u64::MAX` → `valid_ticket(&id.flat())`; the existing bad-arg table (`"T-7;id"`, `"-T"`, `/sandbox/tickets/../x`) still refuses; argv tests use `p-T-0007`.
  - terminal: `issue` with a `TicketId` works; the bad-name test now feeds a bad sandbox name.
  - runner: an existing session start test asserts the tmux name is `p-T-0001` and the folder `/sandbox/tickets/p-T-0001`.
- [ ] **Step 2: Run** `cargo test --lib playbook:: session_ctl:: terminal::` → FAIL.
- [ ] **Step 3: Implement.** Let the compiler find every call site of the changed signatures.
- [ ] **Step 4: Run** `cargo test --lib playbook:: session_ctl:: terminal:: runner::` and `cargo test --test runner --test terminal_ws --test osh_http` → PASS (runner tests that fail only on host-side folder names belong to Task 6; fix them there if you prefer, but leave none failing on sandbox names).
- [ ] **Step 5: Commit** `feat(runner): sandbox folder, branch and tmux names from the full ticket name`.

### Task 6: Host-side names, and renaming a ticket's runner data

**Files:**
- Modify: `src/transcripts.rs` (`ticket_dir`), `src/runner.rs` (host share folders `share.join(id)` at ~1008, ~1056, ~1373, ~1754/1763, ~2950/2970; `images_dir` ~2893; `stage_attachments` ~3092 must use `store.attachments_folder(&t.id)`), `src/runner_state.rs`
- Test: those modules' tests

**Interfaces:**
- Consumes: Task 1 `flat`; Task 3 `Store::attachments_folder`.
- Produces:
  - `Transcripts` methods keep `ticket: &str` (the full name) and turn it into `runs/<flat>` inside `ticket_dir`; an id that does not parse is the existing "bad ticket id" io error.
  - Host share paths: `<share>/<flat>/...`; the path told to the agent is `/sandbox/attachments/<flat>/{pane,messages}/<file>`. Message images: `<shares>/.message-images/<flat>/`.
  - `pub fn rename_ticket(&self, from: &str, to: &str) -> io::Result<()>` on `Transcripts` (rename `runs/<from flat>` → `runs/<to flat>`; nothing there is fine; target existing → error, nothing moved).
  - `pub fn rename_ticket(&self, from: &str, to: &str) -> io::Result<()>` on `RunnerState`: moves the `runs` record (setting `ticket = to`) and the `TicketState`, persisted once; the moved `TicketState.session` is cleared (rule, mine: the kept Claude session belongs to the old project's sandbox, which is left as it is).
  - `pub fn ticket_moved(&self, from: &str, to: &str)` on `Runner` (sync; called from a blocking context by Task 8's hook): calls both renames and renames the message-images folder; each failure is printed `millhouse: runner: <from> -> <to>: <what>: <error>` and does not stop the others.

- [ ] **Step 1: Failing tests:**
  - transcripts: `runs_live_under_the_flat_name`: a writer for `my.app/T-0001` creates `runs/my_dapp-T-0001/...`; `runs("my.app/T-0001")` lists it; `bad_ticket_run_or_file_names_are_refused` gains `"T-0001"`, `"a/b/T-0001"`.
  - transcripts: `rename_ticket_moves_saved_runs`: runs of `a/T-0003` → after rename, `runs("b/T-0001")` has them, `runs("a/T-0003")` is empty; rename of a ticket with no runs is `Ok`.
  - runner_state: `rename_ticket_moves_record_and_state_and_drops_the_session`: record + state (with session and a queued message) under `a/T-0003` → after rename and reopen: `get("b/T-0001").ticket == "b/T-0001"`, `ticket("b/T-0001").session == None`, its queue kept, nothing left under `a/T-0003`.
  - runner: an existing share/images test asserts paths with `p-T-0001`; `stage_attachments` copies from `tickets/p/T-0001.attachments`.
- [ ] **Step 2: Run** `cargo test --lib transcripts:: runner_state:: runner::` → FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `cargo test --lib transcripts:: runner_state:: runner::` and `cargo test --test runner` → PASS.
- [ ] **Step 5: Commit** `feat(runner): saved runs, shares and images under the flat ticket name`.

### Task 7: HTTP routes, MCP and CLI take the full name

**Files:**
- Modify: `src/http.rs` (all `/tickets/{id}/...` routes at ~446-474 and their handlers' `ApiPath`), `src/mcp.rs` (id parameter descriptions; tests), `src/main.rs` (`answer`: id check and URL; `Follow`; `playbook show <ticket-id>`), `src/mcp_calls.rs` (test ids only)
- Test: `src/http.rs` tests, `src/mcp.rs` tests, `tests/api.rs`, `tests/mcp.rs`, `tests/playbook_show.rs`, `tests/projects.rs`, `tests/shutdown.rs`, `src/main.rs` tests (~762-812)

**Interfaces:**
- Consumes: Task 1 `TicketId::{from_parts, api_path}`; Task 3 store API.
- Produces:
  - Routes `/tickets/{project}/{number}` and `/tickets/{project}/{number}/<rest>` for every former `/tickets/{id}/<rest>`; extra params keep their order (`.../attachments/{name}`, `.../runs/{started}/{file}`).
  - `async fn path_id(s: &AppState, project: &str, number: &str) -> Result<String, ApiError>`: `projects::valid_name(project)` false → 400 `bad project name`; `s.store.registered_name(project)` none → 404 `no project named "<project>"`; `TicketId::from_parts` error → 404; returns the full name (registered spelling). Called first in every ticket handler.
  - MCP: every `id` parameter's schema description is `the ticket's full name, <project>/T-<n>, e.g. bob/T-0001`. The bare-id refusal comes from the store (Task 3).
  - CLI `answer`: `ticket_id.parse::<TicketId>()` (error text printed as is) and URL `format!("{}/answer", id.api_path())`.

- [ ] **Step 1: Failing tests:**
  - http `two_part_routes_reach_the_ticket`: create in `bob` → reply `id == "bob/T-0001"`; `GET /api/tickets/bob/T-0001` 200; `POST /api/tickets/bob/T-0001/queue` works; attachments upload/download/delete and `runs` under the new paths.
  - http `bad_ticket_paths_are_refused_before_any_path_is_built`: `/api/tickets/..%2Fx/T-0001` and `/api/tickets/.x/T-0001` → 400 (or 404 from routing); `/api/tickets/nope/T-0001` → 404 `no project named "nope"`; `/api/tickets/bob/T-1` → 404; `/api/tickets/bob%2FT-0001` → 404; old `/api/tickets/T-0001` → 404.
  - mcp `bare_id_is_refused_with_the_hint`: `get_ticket {"id":"T-0001"}` → error text contains `give the project too: <project>/T-0001`; `{"id":"bob/T-0001"}` works; `mcp_calls` records `bob/T-0001`.
  - main: the `answer` tests post to `/api/tickets/p/T-0001/answer`; `answer("T-0001", ..)` fails with the bare-id message before any request.
  - `tests/playbook_show.rs`: `playbook show p/T-0001` finds project `p`.
- [ ] **Step 2: Run** `cargo test --lib http:: mcp:: mcp_calls::` and `cargo test --bin millhouse` → FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `cargo test --lib http:: mcp:: mcp_calls::`, `cargo test --bin millhouse`, `cargo test --test api --test mcp --test playbook_show --test projects --test shutdown` → PASS.
- [ ] **Step 5: Commit** `feat(api): ticket routes, MCP and CLI take <project>/T-<n>`.

### Task 8: Moving a ticket to another project

**Files:**
- Modify: `src/store.rs` (`update` with a new `project`, `TicketMove`, move hook, moves channel), `src/http.rs` (`events`: a moves stream; `patch_ticket` unchanged in shape), `src/main.rs` (serve: install the hook calling `Runner::ticket_moved`; new `Move` command), `src/mcp.rs` (`update_ticket` description says a new project moves a backlog ticket)
- Test: `src/store.rs` tests, `src/http.rs` tests, `src/watch.rs` tests, `src/main.rs` CLI test

**Interfaces:**
- Consumes: Task 3 store internals; Task 6 `Runner::ticket_moved`.
- Produces:
  - `#[derive(Debug, Clone, PartialEq, Eq, Serialize)] pub struct TicketMove { pub from: String, pub to: String }`
  - `pub const MOVE_ONLY_BACKLOG: &str = "only a ticket in backlog can move to another project";`
  - `Store::update(id, patch, actor)`: a `project` that names (case-insensitively) the ticket's own project changes nothing for that field; another registered project moves the ticket. All in one store lock: `sync_before_write`, read, status ≠ `Backlog` → `Err(StoreError::Invalid(MOVE_ONLY_BACKLOG.into()))` before anything is written (also when other fields are in the patch); allocate the new project's number; make the new project folder; rename `T-a.attachments` (if present) to the new name; apply the other fields; append history `moved from <old full name>` (plus `updated <fields>` when other fields changed); write the new file; remove the old file and its `seen` entry. Any failure after the attachments rename renames them back. Returns the ticket under its new id.
  - `pub fn on_move(&self, f: impl Fn(&TicketMove) + Send + Sync + 'static)` — set once (`OnceLock`), called after the lock is released.
  - `pub fn moves(&self) -> tokio::sync::broadcast::Receiver<TicketMove>` — a channel (capacity 64) created in `open`; each move is sent after the hook ran.
  - SSE: each `TicketMove` becomes `event: changed` with `data: {"from":"<old>","to":"<new>"}`; the other `changed` events keep data `changed`.
  - CLI: `millhouse move <ticket-id> <project>` → `PATCH <api_path>` with `{"project": <project>}`, prints `moved <old> to <new id from the reply>`.

- [ ] **Step 1: Failing tests:**
  - store `move_renumbers_and_takes_the_attachments`: `alice/T-0003` (backlog, with attachment `a.txt`), `bob` has 1 ticket → `update(.., project: "bob")` returns `bob/T-0002`, status backlog; `dir/bob/T-0002.md` and `dir/bob/T-0002.attachments/a.txt` exist; nothing named `T-0003` under `dir/alice/`; last history entries contain `moved from alice/T-0003`; `get("alice/T-0003")` is `NotFound`; the next create in `alice` is `alice/T-0004`.
  - store `only_backlog_moves`: for each status `queued, working, needs_you, in_review, blocked, done` (set via `set_status`/`ask_if` as the existing tests do) → `Err(Invalid(m))`, `m == MOVE_ONLY_BACKLOG`, file unchanged, counters file unchanged; a ticket that went `queued → backlog` moves.
  - store `move_with_other_fields_is_all_or_nothing`: a queued ticket and a patch `{title, project}` → refused, title unchanged.
  - store `same_project_in_another_case_is_not_a_move`: `project: "ALICE"` on `alice/T-0001` → id unchanged, no `moved` history.
  - store `failed_move_leaves_the_old_ticket_whole`: create a regular file at `dir/bob` so the folder cannot be made → `Err`; `alice/T-0003.md` and its attachments are intact and `get` works.
  - store `move_runs_the_hook_and_sends_one_move`: hook records `TicketMove{from:"alice/T-0003",to:"bob/T-0001"}` once; a `moves()` receiver gets the same.
  - store `a_move_is_not_logged_as_a_hand_edit`: after the move, `sync_external()` returns `[]` and the history has no `hand edit` entry.
  - http `events_carry_both_names_on_a_move`: subscribe to `/api/events`, PATCH `/api/tickets/alice/T-0001` with `{"project":"bob"}` → reply `id == "bob/T-0001"`; the stream yields an event `changed` with data `{"from":"alice/T-0001","to":"bob/T-0001"}`.
  - http: PATCH of a queued ticket with a new project → 400 with error containing `MOVE_ONLY_BACKLOG`.
  - main: `move` posts PATCH to `/api/tickets/alice/T-0001` with `{"project":"bob"}` (follow the existing `answer` fake-server tests).
- [ ] **Step 2: Run** `cargo test --lib store:: http:: watch::` and `cargo test --bin millhouse` → FAIL.
- [ ] **Step 3: Implement.** In serve, after the runner exists: `store.on_move(move |m| runner.ticket_moved(&m.from, &m.to))` on a clone of the runner handle (add `Clone` to `Runner` if it lacks it; its state is `Arc`-held).
- [ ] **Step 4: Run** `cargo test --lib store:: http:: watch:: mcp::`, `cargo test --bin millhouse`, `cargo test --test api` → PASS.
- [ ] **Step 5: Commit** `feat(store): move a backlog ticket to another project`.

### Task 9: Terminal app (TUI)

**Files:**
- Modify: `src/tui/client.rs` (`ticket_id_ok`, `check_id` → `TicketId`, every `format!("/api/tickets/{id}...")` → `api_path()`; `spawn_events_with` parses move data; `Msg::Moved`), `src/tui/tmux.rs` (`ticket_id_ok`, `shell_argv` with `&TicketId`: window name and folder from `flat()`), `src/tui/state.rs` (handle `Msg::Moved`), `src/tui/actions/overlays.rs` (~173: after a PATCH whose reply id differs, select the new id), `src/tui/view/details.rs` (~164 branch line uses `TicketId::branch`)
- Test: `src/tui/client.rs` tests, `src/tui/tmux.rs` tests, `src/tui/actions/tests.rs`, `src/tui/view/tests.rs`, `src/tui/run.rs` tests, `tests/tui_client.rs`; port id strings in `src/tui/forms/tests.rs`, `src/tui/input/tests.rs`, `src/tui/steps/tests.rs`, `src/tui/view/overlay.rs`

**Interfaces:**
- Consumes: Task 1; Task 8 SSE data `{"from","to"}`.
- Produces:
  - `Msg::Moved { from: String, to: String }`; the events stream sends `[Msg::Moved{..}, Msg::Changed]` for a `changed` event whose data parses as `TicketMove`, `[Msg::Changed]` otherwise.
  - `App::follow_move(&mut self, from: &str, to: &str)`: `ticket == Some(from)` → `Some(to)`; entries keyed by `from` in the per-ticket caches (`plans`, `agents`, runs, live) are dropped so they are fetched under the new name.
  - Display rule (mine): the TUI shows the full name everywhere (board fallback, details title, agents list, jump box); the spec allows but does not require the short form.

- [ ] **Step 1: Failing tests:**
  - client: `ticket_paths_use_both_parts`: `api.patch("bob/T-0001", ..)` hits `/api/tickets/bob/T-0001` (use the existing fake-server pattern in `tests/tui_client.rs`); `api.patch("T-0001", ..)` is a local error with the bare-id message, no request sent.
  - client: `changed_with_move_data_follows_the_ticket`: feed `event: changed\ndata: {"from":"a/T-0003","to":"b/T-0001"}\n\n` → `[Msg::Moved{from:"a/T-0003",to:"b/T-0001"}, Msg::Changed]`; data `changed` → `[Msg::Changed]`.
  - state: `a_move_keeps_the_same_ticket_selected`: `ticket = Some("a/T-0003")`, `Msg::Moved` → `Some("b/T-0001")`; another selection is untouched.
  - actions: an edit-form save whose reply id is `b/T-0001` (was `a/T-0003`) selects `b/T-0001`; a refused move flashes `only a ticket in backlog can move to another project`.
  - tmux: `shell_argv(&"my.app/T-0002".parse()?, "my.app", ctx)` has window name `my_dapp-T-0002` and folder `/sandbox/tickets/my_dapp-T-0002`; `ticket_id_ok("T-0002") == false`, `ticket_id_ok("p/T-0002") == true`.
  - view: details of `p/T-0001` show `branch  millhouse/p/T-0001`.
- [ ] **Step 2: Run** `cargo test --lib tui::` → FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `cargo test --lib tui::` and `cargo test --test tui_client --test tui_computers` → PASS.
- [ ] **Step 5: Commit** `feat(tui): full ticket names, follow a moved ticket`.

### Task 10: Web client

**Files:**
- Create: `web/src/lib/ids.ts`, `web/src/lib/ids.test.ts`
- Modify: `web/src/lib/api.ts` (`base` → `ticketPath`), `web/src/lib/live.ts` (`followLive` URL ~400), `web/src/lib/events.ts` (`subscribe` passes the move), `web/src/lib/events.test.ts`, `web/src/lib/live.test.ts`, `web/src/App.svelte` (follow a move), `web/src/lib/TicketDrawer.svelte` (after a save whose reply id differs, tell the app: new prop `onmoved(id: string)`)
- Test: `web/src/lib/ids.test.ts`, `events.test.ts`, `live.test.ts`

**Interfaces:**
- Consumes: Task 7 routes; Task 8 SSE data.
- Produces (in `ids.ts`):
  - `export function ticketPath(id: string): string` → `/api/tickets/${encodeURIComponent(project)}/${encodeURIComponent(number)}`, splitting at the first `/`; throws `Error('give the project too: <project>/' + id)` when there is no `/`.
  - `export interface TicketMove { from: string; to: string }`; `export function parseMove(data: string): TicketMove | null` (JSON with string `from` and `to`, else `null`).
  - `export function followMove(selected: string | null, m: TicketMove): string | null` → `m.to` when `selected === m.from`, else `selected`.
  - `subscribe(onChange: (move: TicketMove | null) => void, opts)`: `changed` events call `onChange(parseMove(data))`; the (re)connection call passes `null`.

- [ ] **Step 1: Failing tests:**
  - ids: `ticketPath('bob/T-0001') === '/api/tickets/bob/T-0001'`; `ticketPath('my.app/T-0002') === '/api/tickets/my.app/T-0002'`; `ticketPath('T-0001')` throws with `give the project too`.
  - ids: `parseMove('{"from":"a/T-0003","to":"b/T-0001"}')` → that object; `parseMove('changed')` → `null`; `parseMove('{"from":1}')` → `null`.
  - ids: `followMove('a/T-0003', m) === 'b/T-0001'`; `followMove('c/T-0001', m) === 'c/T-0001'`; `followMove(null, m) === null`.
  - events: a stream with a move `changed` event calls `onChange` with the move; a plain one with `null`.
  - live: `followLive('bob/T-0001', ..)` fetches `/api/tickets/bob/T-0001/live` (update the existing URL assertion).
- [ ] **Step 2: Run** `pnpm --dir web test` → FAIL.
- [ ] **Step 3: Implement.** `App.svelte`: `subscribe((m) => { if (m) selectedId = followMove(selectedId, m); load() }, ...)`; the drawer's `onmoved` sets `selectedId`. Card and drawer show `ticket.id` (the full name) as today.
- [ ] **Step 4: Run** `pnpm --dir web test` and `pnpm --dir web check` → PASS.
- [ ] **Step 5: Commit** `feat(web): two-part ticket urls, follow a moved ticket`.

### Task 11: README and the full check

**Files:**
- Modify: `README.md` (reset lines ~39-40: per-project folders deleted, `ticket-numbers.toml` kept, no `.next-id`; tickets section: `tickets_dir/<project>/T-<n>.md`, numbering per project, full names, flat form for sandbox folder / branch / tmux; every `/api/tickets/{id}` and `<id>` in routes → `/api/tickets/{project}/{number}`; moving a ticket (backlog only, exact refusal, renumbering, `moved from` history, no redirect, `changed` event data `{"from","to"}`); `millhouse move`; MCP ids are full names, bare ids refused)
- [ ] **Step 1:** Update README as listed; `grep -n "T-<n>\|{id}\|<id>\|next-id" README.md` shows no stale form.
- [ ] **Step 2:** `gtimeout -k 5 1200 just check` → fmt, clippy, cargo tests, web tests, svelte-check, go tool all green. Fix any leftover id-string test failures in the module that owns them.
- [ ] **Step 3: Commit** `docs: ticket numbers per project, full names and moving tickets`.
