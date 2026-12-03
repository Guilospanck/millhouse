# Project Playbooks Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** One playbook file per project (`playbooks/<project>.toml`), shown in the TUI's details part for the selected project and created/edited in the owner's `$VISUAL`/`$EDITOR` through new server routes that validate before saving.

**Architecture:** `src/playbooks.rs` drops `match`/merging and loads one project's file; the runner, `GET /api/tickets/{id}/plan` and the CLI use that. New `GET`/`PUT /api/projects/{name}/playbook` routes read, validate and atomically write the file. The TUI fetches a project's playbook for the details part and, on `e`, suspends its screen, runs the editor on a private temp copy, and `PUT`s the result.

**Tech Stack:** Rust, axum, tokio, ratatui/crossterm, toml, tempfile (moved from dev-dependencies to dependencies).

**Spec:** `docs/superpowers/specs/2026-12-03-project-playbooks-design.md`

## Global Constraints

- File: `<millhouse home>/playbooks/<project>.toml`, the project's registered name used exactly (no case folding); the name must pass `projects::valid_name` and be a registered project before any path is built.
- A `match` table in any playbook is a parse error with exactly: ``playbooks are per project now: remove `match` and name the file `<project>.toml` `` (where `<project>` is literal text, not substituted).
- No file (or a ticket without a project): built-in steps, default `Budget`, 0 retries. A file without `[roadblock]`: `DEFAULT_ATTEMPTS` (2) retries, as today.
- A broken file blocks only its own project's tickets (reason `playbook <file>: <error>`, as today).
- A run already started keeps its saved plan. Budget is still read live (unchanged).
- PUT body: `{ "text": string }`; text over 64 KiB (65536 bytes) → 413-style refusal, nothing written. Parse failure → 422 `{ "error": "<parse error>" }`, nothing written. Unknown/invalid project → 404 / 400. Success writes atomically (temp file in the same folder + rename) and sends a `changes` event.
- Editor: `$VISUAL`, else `$EDITOR` (split into words like a POSIX shell, no shell run), else the first of `nvim`, `vim`, `nano`, `vi` on `PATH`; a variable naming a program not on `PATH` is skipped. Temp dir mode 0700, file `<project>.toml` mode 0600, removed in every case.
- Starter template: every section and key, all commented, each with a one-line explanation (spec "Goals", step 1).
- Tests never touch `~/.config/millhouse`, real tickets, tmux, sandboxes, port 7878, and never launch a real editor (editor runner is injected).
- Work on `main`, commit per task; targeted tests per task, `just check` once at the end. Never push.

## Review Focus

1. A project name with `..`, `/`, or a leading `.` reaching the playbook routes → 400, no file touched (Task 3 test `playbook_route_rejects_bad_names`).
2. A ticket of project B while project A's file is broken → B's ticket runs normally (Task 2 test `a_broken_playbook_blocks_only_its_project`).
3. Editor exits non-zero, or text unchanged → nothing saved, flash says so (Task 5 test `edit_outcome_unchanged_or_failed_saves_nothing`).
4. A save that fails the check keeps the edited text for a reopen, never the server's old text (Task 5 test `failed_save_reopens_with_the_edited_text`).
5. The template drifts from the parser (a key added to `RawStep`/`RawBudget` but not to the template) → a test fails (Task 1 test `template_shows_every_key_the_parser_accepts`).

---

### Task 1: Per-project playbook model and the starter template

**Files:**
- Modify: `src/playbooks.rs` (remove `Match`, `RawMatch`, `PlaybookFile.matcher`, `select`, `load_dir`, `Budget::or` stays — steps still override `[budget]`)
- Test: `src/playbooks.rs` `mod tests`

**Interfaces:**
- Produces:
  - `pub const MATCH_GONE: &str` = the Global Constraints message.
  - `pub const TEMPLATE: &str` — the starter template.
  - `pub fn file_name(project: &str) -> String` → `"<project>.toml"`.
  - `pub fn load_project(dir: &Path, project: &str) -> Result<Option<PlaybookFile>, String>` — `Ok(None)` when the file (or dir) is missing; follows symlinks; error `playbook <file>: <error>` on read/parse failure.
  - `pub fn selection(file: Option<&PlaybookFile>) -> Selection` — `None` → `Selection::default()` with `attempts = 0`; `Some(f)` → `files = [f.file]`, its phases, `attempts = f.attempts.unwrap_or(DEFAULT_ATTEMPTS)`, `budget = f.budget`, `run_max_usd`.
  - `describe(&Selection)` unchanged in shape; the no-file line becomes `no playbook for this project; the runner uses its built-in steps`; `files: …` becomes `file: <name>`.

- [ ] **Step 1: Write failing tests** (replace the `match`/`select`/`load_dir` tests; keep step/budget/limits tests):
  - `match_table_is_an_error`: `parse("a.toml", "[match]\nproject = \"a\"\n")` → `Err(e)` with `e == MATCH_GONE`.
  - `load_project_missing_is_none`: empty tempdir → `Ok(None)`; missing dir → `Ok(None)`.
  - `load_project_reads_only_its_file`: dir with `a.toml` valid and `b.toml` = `"nonsense ="`; `load_project(dir,"a")` is `Ok(Some(_))`, `load_project(dir,"b")` is `Err(e)` with `e.starts_with("playbook b.toml: ")`.
  - `selection_defaults`: `selection(None).attempts == 0 && files.is_empty()`; a parsed file without `[roadblock]` → `attempts == DEFAULT_ATTEMPTS`, `files == ["a.toml"]`.
  - `template_parses_to_an_empty_playbook`: `parse("p.toml", TEMPLATE)` → `Ok(f)` with all phases empty, `attempts None`, `budget == Budget::default()`.
  - `template_uncommented_parses`: uncomment every line of `TEMPLATE` that starts with `# ` followed by `[`, `[[`, or `<key> =` (the key lines; prose comment lines start with `## `), then `parse` → `Ok(f)` with `before`, `after`, `on_roadblock` non-empty, `attempts.is_some()`, `run_max_usd.is_some()`.
  - `template_shows_every_key_the_parser_accepts`: for each key in `["name","run","instruction","skill","max_secs","model","effort","max_turns","max_usd","attempts","run_max_usd"]` and each section in `["[[before]]","[[after]]","[[on_roadblock]]","[roadblock]","[budget]"]`, `TEMPLATE` contains `# <key> =` / `# <section>`. Also `parse` of a step with an unknown key (e.g. `colour = 1`) fails — so a new parser key must be added to both lists.

- [ ] **Step 2: Run** `cargo test --lib playbooks::` → the new tests fail to compile/fail.

- [ ] **Step 3: Implement.** `RawFile.matcher` becomes `#[serde(rename = "match")] matcher: Option<toml::Value>`; `Some` → `Err(MATCH_GONE.into())`. Write `TEMPLATE` with this layout (exact wording is the builder's; the comment conventions are fixed: prose lines start `## `, key/section lines start `# ` so the uncomment test works):
  - header (`## `): what the file is, that it applies to project `<name>`'s tickets by its file name, the run order `prepare → before → agent → check-result → after → pull request`, that prepare/agent/check-result/pull request are built in, and that an edit applies to the next run.
  - `# [[before]]` with `# run = "…"` + `# name`, `# max_secs`; `# [[after]]` three times showing `run`, `instruction` (with `# model`, `# effort`, `# max_turns`, `# max_usd`), `skill`; `# [[on_roadblock]]` with a `run`; `# [roadblock]` `# attempts = 2` (0–10, default 2); `# [budget]` with `model`, `effort` (low|medium|high|xhigh|max), `max_turns` (1–1000, ignored by sessions), `max_usd`, `run_max_usd` (> 0, ≤ 1000). Each key line is preceded by a `## ` line saying what it does.
  Update `describe` text as in Interfaces.

- [ ] **Step 4: Run** `cargo test --lib playbooks::` → PASS. (Other modules will not compile yet; Task 2 fixes them. Run only this module by temporarily keeping the old call sites compiling is NOT required — do Task 1 and Task 2 in one commit if the crate does not build in between.)

- [ ] **Step 5: Commit** `feat(playbooks): one file per project, a commented starter template` (or together with Task 2, see Step 4).

### Task 2: Runner, plan route and CLI read the project's file

**Files:**
- Modify: `src/runner.rs` (`load_playbooks` at ~2608, claim ~2529, budget reads ~1826 and ~2164, `select` use ~3121), `src/http.rs` `ticket_plan` (~1311), `src/main.rs` (`PlaybookCmd::Show`, `playbook_show` ~216)
- Test: `src/runner.rs` tests, `src/http.rs` tests, `tests/` CLI test if one exists for `playbook show` (grep `playbook show`)

**Interfaces:**
- Consumes: Task 1 `load_project`, `selection`.
- Produces: `Runner::load_playbook(&self, project: &str) -> Result<Option<PlaybookFile>, String>` (replaces `load_playbooks`); CLI `millhouse playbook show [<ticket-id>] [--project <name>]` (exactly one of them; clap `ArgGroup` required).

- [ ] **Step 1: Failing tests:**
  - runner `a_broken_playbook_blocks_only_its_project`: playbooks dir with `a.toml` broken; a queued ticket of project `b` is claimed and not blocked; a queued ticket of project `a` is blocked with a reason starting `playbook a.toml: `. (Follow the existing runner claim tests' fake setup.)
  - runner: an existing claim test using a `match = { project = … }` file is rewritten to a `<project>.toml` without `match`.
  - http `ticket_plan_uses_the_project_file`: `x.toml` with one `[[after]] run = "true"`; plan of a ticket in project `x` lists it, a ticket in project `y` does not.
  - CLI: `playbook show --project x` prints `file: x.toml` and the steps; `playbook show --project nope` exits 1 with `no project named "nope"`; when a `*.toml` in the folder names no registered project, `show` prints `ignored (no such project): <file>` lines after the steps.
- [ ] **Step 2: Run** the named tests → FAIL.
- [ ] **Step 3: Implement** with `load_project(dir, project)` everywhere; ticket without a project → `selection(None)`. Keep `ticket_plan`'s JSON shape (its `files` array now has 0 or 1 entries).
- [ ] **Step 4: Run** `cargo test --lib runner:: http:: playbooks::` and the CLI test → PASS; `cargo clippy --all-targets` clean.
- [ ] **Step 5: Commit** `feat(runner): a ticket's steps come from its project's playbook only`.

### Task 3: `GET`/`PUT /api/projects/{name}/playbook`

**Files:**
- Modify: `src/playbooks.rs` (save), `src/http.rs` (routes, handlers), `Cargo.toml` (move `tempfile` to `[dependencies]`, used by Task 5; harmless here)
- Test: `src/http.rs` tests (follow the existing route tests with a temp home)

**Interfaces:**
- Produces:
  - `pub fn save_project(dir: &Path, project: &str, text: &str) -> Result<PlaybookFile, String>` in `playbooks.rs`: parse first (error = the parser's message, no `playbook <file>:` prefix), create `dir` if missing, write `<file>.tmp-<random>` then rename.
  - `pub const MAX_PLAYBOOK_BYTES: usize = 65536;`
  - JSON `PlaybookView { exists: bool, text: String, steps: Option<String>, error: Option<String> }` (serde, in `playbooks.rs` so the TUI client can reuse it): `text` = file or `TEMPLATE`; `steps` = `describe(&selection(file))` when it parses (also when missing: built-in steps), else `None`; `error` = load error.
- [ ] **Step 1: Failing tests:**
  - `get_playbook_of_a_project_without_one`: 200, `exists false`, `text == TEMPLATE`, `steps` contains `pull request`, `error null`.
  - `put_playbook_saves_and_get_reads_it`: PUT `{"text":"[[after]]\nrun = \"true\"\n"}` → 200, `exists true`, `steps` contains `true`; file on disk equals the text; a subscriber on `changes` received one event.
  - `put_broken_playbook_is_422_and_writes_nothing`: PUT `{"text":"[match]\nproject=\"x\"\n"}` → 422, `error == MATCH_GONE`; no file exists.
  - `put_too_large_playbook_is_refused`: 65537 bytes of `#` → 413, no file.
  - `playbook_route_rejects_bad_names`: `..`, `.x`, `a%2Fb` → 400 (or 404 from routing), nothing created outside the playbooks dir; registered-name check: `nope` → 404 `no project named "nope"`.
  - `get_broken_playbook_shows_its_error`: file `x.toml` = `"nonsense ="` → 200, `exists true`, `text` = file text, `steps null`, `error` starts `playbook x.toml: `.
- [ ] **Step 2: Run** → FAIL.
- [ ] **Step 3: Implement** handlers (blocking file work via the existing `blocking` helper), route `.route("/projects/{name}/playbook", get(..).put(..).layer(DefaultBodyLimit::max(MAX_PLAYBOOK_BYTES + 4096)))` and an explicit `text.len() > MAX_PLAYBOOK_BYTES` → 413. Registered check: `projects::valid_name(name)` (400) then the project file exists in the store's projects dir (404, message `no project named "<name>"`). On success `let _ = s.changes.send(());`.
- [ ] **Step 4: Run** `cargo test --lib http::` → PASS.
- [ ] **Step 5: Commit** `feat(api): read and save a project's playbook`.

### Task 4: TUI shows the selected project's playbook

**Files:**
- Modify: `src/tui/client.rs` (two calls), `src/tui/state.rs` (cache + which thing the details show), `src/tui/run.rs` (`fetch_missing`, reload clears the cache), `src/tui/view/details.rs` (project rows), `src/tui/view/bottom.rs` (LEFT hint), `src/tui/input.rs` (KEYS text)
- Test: `src/tui/view/tests.rs`, `src/tui/actions/tests.rs` or state tests, `src/tui/run.rs` tests

**Interfaces:**
- Consumes: Task 3 `PlaybookView`, routes.
- Produces:
  - `Api::playbook(&self, project: &str) -> Result<PlaybookView, ApiErr>`; `Api::save_playbook(&self, project: &str, text: &str) -> Result<PlaybookView, ApiErr>` (422's `error` text is the `ApiErr` message).
  - `App.playbooks: BTreeMap<String, PlaybookView>`; `App.details_project: bool` — set `true` when focus moves to `Part::Left`, `false` when it moves to `Part::Board` or `Part::Live`, unchanged when it moves to `Part::Details` (set wherever focus changes: `FocusPart`, clicks, `Hide`; one helper `App::focus_changed(&mut self, to: Part)`).
- [ ] **Step 1: Failing tests:**
  - view `details_show_the_project_playbook`: `details_project = true`, `project = Some("x")`, `playbooks["x"]` with `exists true`, `steps "1. prepare …\n2. after  t  (run)"` → details contain `playbook: x.toml`, `1. prepare`, and `e edit playbook`.
  - view `details_show_no_playbook`: `exists false` → `no playbook: built-in steps only`, `e create one`, and the steps text.
  - view `details_show_a_broken_playbook`: `error Some("playbook x.toml: …")` → the error line in the blocked color.
  - view: playbook not fetched yet → `loading playbook…`.
  - state `details_follow_the_last_list_part`: focus Left → `details_project`; Details → unchanged; Board → false.
  - run `reload_drops_cached_playbooks` and `fetch_missing` asks `playbook x` once when `details_project` and not cached (use the existing fake `Api` pattern in `run.rs` tests, or the `tried` list).
  - bottom: LEFT hint contains `e playbook`.
- [ ] **Step 2: Run** → FAIL.
- [ ] **Step 3: Implement.** Details rows for a project: title line `project <name>`, `playbook: <file> (in the server's playbooks folder)` or the "no playbook" line, the `steps` text line by line, `error` if any, then the key line. Drawn when `app.details_project && app.project.is_some()`.
- [ ] **Step 4: Run** `cargo test --lib tui::` → PASS.
- [ ] **Step 5: Commit** `feat(tui): the details part shows the selected project's playbook`.

### Task 5: Edit a playbook in the owner's editor

**Files:**
- Create: `src/tui/exted.rs` (editor choice, word split, temp copy, run)
- Modify: `src/tui/mod.rs`, `src/tui/input.rs` (`'e' if ctx.focus == Part::Left => EditPlaybook`; KEYS row `("e", "edit the ticket; on a project, its playbook in your editor")`), `src/tui/actions.rs` (`Action::EditPlaybook`, `Job::EditPlaybook`, `Overlay::PlaybookError`), `src/tui/actions/overlays.rs` (its keys), `src/tui/forms.rs` (`JumpAct::EditPlaybook` "edit playbook", available when a project is selected), `src/tui/run.rs` (suspend/resume around the editor), `src/tui/view/overlay.rs` (draw the error box)
- Test: `src/tui/exted.rs` tests, `src/tui/actions/tests.rs`, `src/tui/forms/tests.rs`, `src/tui/view/overlay` tests

**Interfaces:**
- Consumes: Task 4 `Api::playbook`, `Api::save_playbook`.
- Produces:
  - `pub fn split_words(s: &str) -> Option<Vec<String>>` (POSIX-like: whitespace, `'…'`, `"…"` with `\"`/`\\`, backslash escapes; `None` on an unclosed quote).
  - `pub fn editor_argv(var: impl Fn(&str) -> Option<String>, on_path: impl Fn(&str) -> bool) -> Option<Vec<String>>`.
  - `pub enum EditOutcome { Unchanged, Failed(String), Changed(String) }`.
  - `pub fn edit_copy(project: &str, text: &str, run: impl FnOnce(&Path) -> std::io::Result<std::process::ExitStatus>) -> std::io::Result<EditOutcome>` — makes the 0700 dir / 0600 file with `tempfile`, calls `run(path)`, reads back, removes the dir in every case.
  - `Job::EditPlaybook { project: String, text: Option<String> }` (`None` = fetch the current text first).
  - `Overlay::PlaybookError { project: String, text: String, error: String, confirm_discard: bool }`.
- [ ] **Step 1: Failing tests:**
  - `split_words`: `code --wait` → `["code","--wait"]`; `"my editor" -f` → `["my editor","-f"]`; `a\ b` → `["a b"]`; `'x` → `None`.
  - `editor_argv`: VISUAL=`code --wait` on path → that; VISUAL=`nothere` not on path, EDITOR=`vim` → `["vim"]`; neither set, only `nano` on path → `["nano"]`; nothing → `None`.
  - `edit_copy`: the runner sees a file named `x.toml` whose mode is 0600 in a dir of mode 0700 containing `text`; `edit_outcome_unchanged_or_failed_saves_nothing` — runner that writes nothing → `Unchanged`; runner returning a non-zero status → `Failed(_)`; runner that appends `#x` → `Changed(text + "#x")`; the dir no longer exists afterwards in all three (capture the path in the closure).
  - actions: `e` with focus Left and project `x` → `ui.jobs == [Job::EditPlaybook { project: "x", text: None }]`; with no project → flash `no project selected`; `e` on the board still opens the ticket form.
  - jump box: "edit playbook" listed only with a project selected, and runs `EditPlaybook`.
  - `failed_save_reopens_with_the_edited_text`: overlay `PlaybookError{text:"T2",..}`, key `enter` (and `r`) → job `EditPlaybook{project, text: Some("T2")}`, overlay closed; `d` → overlay closed, no job; `esc` → `confirm_discard = true`, then `n` → back to false, `esc` then `y` → closed, no job.
  - overlay view: shows `playbook not saved`, the error's first line, `enter/r reopen the editor  d discard`.
- [ ] **Step 2: Run** → FAIL.
- [ ] **Step 3: Implement** the run-loop handling in `src/tui/run.rs`, a function `async fn run_edit_playbook(api, project, text, app, ui, terminal) ` called inline from the jobs loop (not spawned — it owns the terminal):
  1. `text` is `None` → `api.playbook(&project)`; error → flash, stop.
  2. `editor_argv(env, on_path)`; `None` → flash `no editor found: set $EDITOR`, stop.
  3. Drop the `EventStream` (`keys`), call `restore()`, run `edit_copy` with a runner that spawns the argv + path with inherited stdio and waits (inside `tokio::task::spawn_blocking`), then `enter()` again, recreate `keys = EventStream::new()`, `terminal.clear()`. The terminal mode restore and re-enter must happen even if the editor fails to start (flash `editor <name> did not start: <err>`).
  4. `Unchanged` → flash `playbook unchanged`; `Failed(e)` → flash `editor exited with an error; nothing saved`; `Changed(t)` → `api.save_playbook`; Ok → flash `playbook saved`, update `app.playbooks[project]`; HTTP 422 → `Overlay::PlaybookError { project, text: t, error, confirm_discard: false }`; other error → flash it and the same overlay (so the text is not lost).
  The suspend/resume itself has no unit test (needs a terminal); keep it in this one function and keep every decision before/after it in the tested pieces above.
- [ ] **Step 4: Run** `cargo test --lib tui::` → PASS; clippy clean.
- [ ] **Step 5: Commit** `feat(tui): e on a project edits its playbook in your editor`.

### Task 6: README, final check

**Files:**
- Modify: `README.md` (Playbooks section; keys line; `GET /api/tickets/<id>/plan` note; line 56 "playbook `match.context`" → remove; the `reset` line keeps `playbooks/`), `docs/` nothing else.

- [ ] **Step 1:** Rewrite the Playbooks section: one file per project `playbooks/<project>.toml`, no `match` (and the exact migration error), what a project without a file gets, broken file blocks only its project, the TUI view (projects part focused → details) and `e` / jump box "edit playbook", the editor order and temp-copy/check/reopen/discard flow, the new routes, `playbook show --project`. Replace the example with one without `match`. Budgets subsection: drop "most specific file wins" merging text.
- [ ] **Step 2:** `gtimeout -k 5 900 just check` → all green (cargo tests, clippy, fmt, web).
- [ ] **Step 3: Commit** `docs: per-project playbooks and editing them from the TUI`.
- [ ] **Step 4:** Tell the owner their `~/.config/millhouse/playbooks/millhouse.toml` still has `match = { project = "millhouse" }` and must lose that line once the new build runs; offer to do it (do not edit it without a yes).
