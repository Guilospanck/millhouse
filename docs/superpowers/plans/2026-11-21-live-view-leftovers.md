# Live view leftovers Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Fix the items the live-view build left as is: a slow end of every Claude step, read-back pages that parse the whole file, a live stream that never ends, a wrong "success" label, and tests that sleep on the wall clock.

**Architecture:** The runner takes a step's report from the end of its output (one size probe plus a few reads) and saves the transcript afterwards in a background task on the followers' own osh connection, so the run slot is never held for it. Saved steps get page marks in `run.json` so a read-back page seeks instead of parsing from the start.

**Tech Stack:** Rust (tokio, axum), the osh MCP client in `src/osh.rs`, Svelte web (unchanged except labels if needed).

**Spec:** `docs/superpowers/specs/2026-11-20-live-view-design.md` (approved 2026-11-20). The owner asked on 2026-11-21 to "fix the known and left as is if possible". Changes to that spec are listed below as **(my call)**.

## Design changes (my calls)

1. **Report from the tail.** osh's `job_output` answers an offset at or past the end with no text and `stdout_offset` = the stream's size (osh `tui/core/src/jobs.rs` `output`, offsets up to `1 << 62`). The runner probes the size with `stdout_offset = stderr_offset = 1 << 62`, then reads 64 KB chunks backwards from the end until it holds the last complete line that is a `result` object, at most `LINE_MAX_BYTES` (4 MB) back. That is usually 2 calls in place of one call per 64 KB of output.
2. **Transcript saved off the run.** Saving the transcript moves to a background task that reads the whole stdout from offset 0, as today, on the followers' osh client (its own connection), and does not hold the run slot. It stops reading at the save cap (`SAVE_CAP`, 32 MB) and ends the file with the cap note; it no longer reads up to 128 MB. Millhouse never removes sandboxes, so the output is still there; a sandbox the owner removed makes it a `transcript not saved` note as today. The step's meta (turns, cost, outcome) comes from the report the runner already read.
3. **Restart during a save.** A save cut by a restart leaves no listed step (the file is written to a temporary name and renamed when done; `prune` removes leftover temporary files). The transcript of that step is lost. Cost if wrong: one missing saved step after a crash, never a wrong one.
4. **Page marks.** While saving, the saver parses the lines (as `events_of` does) and records every 500th event's `seq` and the byte offset of the line it starts at, in the step's `run.json` entry (`marks`). A read-back page seeks to the last mark at or before `after`, parses from there, and stops once it has `limit` events plus one. Old entries without marks parse from the start but still stop early.
5. **No-report end.** A Claude job that ended with exit code 0 but printed no `result` line gets the synthetic end outcome `no report` (not `success`).
6. **A stream with no run ends.** A live stream whose ticket is `working` but that the runner has neither queued, admitted nor running for 60 seconds sends the note `no run for this ticket` and ends.
7. **Tests without fixed sleeps.** The api tests wait for a condition with a deadline, not for a fixed time.

## Global Constraints

- Nothing from a transcript reaches a ticket file, the history, a pull request or a shell command. History notes name the error kind only.
- Watching or saving never changes a run: any failure in the saver is a history note `runner: <step>: transcript not saved (<kind>)`.
- Budgets, usage-limit pauses, questions, restarts and the report's meaning are unchanged; the runner's run-total cost logic is untouched.
- Folders 0700, files 0600. `run.json` written by temporary file then rename, one writer at a time per run folder.
- Step index counts from 1 in `run.json` and in `step` events.
- `just check` passes. Never `--no-verify`. Commits end with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.
- Wrap any command that may hang with `timeout -k 5 <secs>`.

## Review Focus

- A step whose last line is not the `result` line (stderr noise, a trailing partial line): the runner still finds the last `result` line within 4 MB from the end.
- A `result` line that straddles a 64 KB chunk boundary when reading backwards: found whole.
- Two steps of one run finishing close together: both saves land in `run.json`, neither entry lost.
- An osh that rejects the size probe (older osh): the runner falls back to today's forward read for the report.
- A read-back page with `after` far into a 32 MB file reads from the nearest mark and returns the same events as a full parse.

---

### Task 1: Report from the tail, transcript saved in the background

**Files:**
- Modify: `src/osh.rs` (size probe, backwards read helper; FakeTransport support for offsets past the end)
- Modify: `src/runner.rs` (`read_report` and its callers; pending-save tracking; `wait_idle` also waits for saves)
- Modify: `src/transcripts.rs` (writer to a temporary name, rename on finish; one `run.json` writer per run folder; `prune` removes leftover temporary files)
- Test: `src/osh.rs` tests, `tests/runner.rs`

**Interfaces:**
- Produces: `OshClient::job_stdout_size(job) -> Result<u64, OshError>`; `OshClient::job_last_line_matching(job, size, max_back, pred)` or an equivalent tail scan in `runner.rs` (implementer's choice; one place only).
- Produces: `StepMeta` keeps its fields; Task 2 adds `marks`.
- Consumes: the followers' `OshClient` (from `src/follow.rs` `Followers`) for the saver.

- [ ] **Step 1: Tests first** in `tests/runner.rs` with the fake osh:
  - `report_read_from_the_tail_in_few_calls`: a 3 MB stdout ending in a `result` line; the runner's report is right and the number of `job_output` calls made before the next step starts is at most 4.
  - `result_line_across_a_chunk_boundary_is_found`: the `result` line starts 100 bytes before a 64 KB boundary counted from the end.
  - `trailing_partial_line_after_result_is_ignored`: output ends with `{"type":"result",...}\n{"type":"sys` ; the report is still read.
  - `size_probe_refused_falls_back_to_forward_read`: the fake answers the probe with an error; the report is read as today.
  - `transcript_saved_after_the_step_without_holding_the_slot`: with one slot and two tickets, the second ticket's run starts before the first ticket's transcript save finishes (the fake delays the saver's reads); after `wait_idle`, `run.json` lists the step with turns, cost and outcome from the report.
  - `two_saves_of_one_run_both_listed`: two steps' saves overlap; `run.json` lists both.
  - `saver_stops_at_the_save_cap`: a 40 MB stdout (fake) is read only up to the cap plus one chunk; the file ends with the cap note.
- [ ] **Step 2: Run them, see them fail.** `timeout -k 5 600 cargo test --test runner`
- [ ] **Step 3: Implement.** Remove `read_limit`/`with_read_limit` and the forward read from the report path if nothing else needs them (keep `REPORT_MAX_BYTES` only for the fallback path). The saver task is spawned after the report is read; the run goes on at once.
- [ ] **Step 4: Tests pass.** `timeout -k 5 900 just check`
- [ ] **Step 5: Commit** `Runner: report from the end of the output, transcript saved in the background`.

### Task 2: Page marks for read-back

**Files:**
- Modify: `src/transcripts.rs` (`StepMeta.marks: Vec<Mark { seq: u64, byte: u64 }>`, serde default empty; writing them while saving)
- Modify: `src/live.rs` (a parser start at a given `seq`, if needed)
- Modify: `src/http.rs` `read_saved_step` (seek to mark, parse lazily, stop at `limit + 1`)
- Test: `src/transcripts.rs` tests, `tests/api.rs`

**Interfaces:**
- Consumes: Task 1's saver (it feeds each chunk to the writer; the writer records marks).
- Produces: `Transcripts::read_page(id, started, file, after, limit) -> Option<(Vec<Event>, Option<u64>)>`.

- [ ] **Step 1: Tests first.**
  - `pages_with_marks_equal_a_full_parse`: a saved step of 1600 events; paging through with `limit` 500 and with `limit` 37 gives exactly `events_of(whole file)`.
  - `page_reads_from_the_nearest_mark`: `after = 1200` starts reading at the mark for seq 1000 (assert via a byte count or a seek hook, implementer's choice).
  - `entry_without_marks_still_pages`: an old `run.json` entry with no `marks` field reads correctly.
  - api: `GET .../runs/<started>/<file>?after=500&limit=500` returns events 501..1000 and `next` 1000.
- [ ] **Step 2: Fail.** `timeout -k 5 600 cargo test`
- [ ] **Step 3: Implement.** A mark is only placed at a line start; if the parser carries state between lines that would change events after a mark (check `ClaudeParser`), store what it needs in the mark or place marks only where that state is empty.
- [ ] **Step 4: Pass.** `timeout -k 5 900 just check`
- [ ] **Step 5: Commit** `Transcripts: page marks so a read-back page seeks`.

### Task 3: No-report end, a stream with no run ends, tests without fixed sleeps

**Files:**
- Modify: `src/follow.rs` (`finish`: Claude reader, exit 0, no `result` line gives outcome `no report`)
- Modify: `src/http.rs` `Feed::follow` (the 60-second no-run end), `src/runner_state.rs` if the runner status must expose queued/admitted tickets
- Modify: `tests/api.rs` (replace `tokio::time::sleep(..)` waits with a poll-until helper with a 10-second deadline)
- Modify: `README.md` "Live view" (the new end, the new outcome, the background save)
- Test: `src/follow.rs` tests, `tests/api.rs`

- [ ] **Step 1: Tests first.**
  - follow: `claude_job_exit_0_without_result_ends_no_report`.
  - api: `live_stream_on_working_ticket_with_no_run_ends` (time shortened through a test setter for the 60 s, which stays 60 s in production) gets the note `no run for this ticket`, then the stream closes.
  - api: `live_stream_waiting_for_a_slot_stays_open`: a queued ticket past the shortened limit still gets no end.
- [ ] **Step 2: Fail.** `timeout -k 5 600 cargo test`
- [ ] **Step 3: Implement**, then replace the fixed sleeps in `tests/api.rs`.
- [ ] **Step 4: Pass.** `timeout -k 5 900 just check`
- [ ] **Step 5: Commit** `Live view: end a stream with no run, no-report outcome, tests wait on conditions`.
