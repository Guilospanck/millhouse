# Guided setup ledger

- Task 1: DONE. SPIKE=stdin
  - `osh --version` = `osh 0.8.0`; `oh-my-openshell` tag `v0.8.0` (match).
  - `tui/src/mcpcmd.rs:558` `provider_add_cmd` gets keys from `osh_core::ops::provider_keys` (providers/claude-code.yaml: `CLAUDE_CODE_OAUTH_TOKEN`) and calls `read_hidden` per key (line 571 area).
  - `tui/src/mcpcmd.rs:460-467` `read_hidden`: when stdin is not a terminal it does `stdin().read_line` and returns before printing any prompt (the prompt is printed at line 468, terminal only).
  - `tui/src/mcpcmd.rs:575-578`: value trimmed; empty gives `... is empty; nothing was created`, exit 2. A `provider_keys` error (e.g. provider already exists) gives exit 1.
  - Binary strings: "input is hidden" count 2; "(the credential is asked for, never an argument)" present.
  - Result: piped stdin works, one line per key, no prompt printed.
- Task 2: DONE. setup state file and quick check (src/setup_state.rs); `cargo test --lib setup_state` 12 passed, `cargo test --lib setup::tests` 58 passed. Commit: see git log (feat(setup): setup state file and the quick check).
- Task 3: DONE. guided steps (src/setup/guided.rs, tests in src/setup/guided/tests.rs); `cargo test --lib setup::guided` 24 passed, `cargo test --lib setup::tests` 58 passed. Commit: see git log (feat(setup): the guided steps, one at a time).
- Task 4: DONE. local pane source in a pty (src/tui/pane/local.rs); `cargo test --lib tui::pane::local` 6 passed (after fix round 1), `cargo test --lib tui::pane` 21 passed. Commit: see git log (feat(tui): local pane source in a pseudo-terminal).
- Task 5: DONE. guided setup model and keys (src/tui/setup/model.rs, tests in model/tests.rs; view.rs and run.rs are empty stubs for Tasks 6 and 7); `cargo test --lib tui::setup::model` 14 passed. Commit: see git log (feat(tui): guided setup model and keys).
- Task 6: DONE. guided setup screen (src/tui/setup/view.rs, tests in view/tests.rs; fit_hint now pub(crate)); `cargo test --lib tui::setup::view` 12 passed, `cargo test --lib tui::view` 158 passed. Commit: see git log (feat(tui): guided setup screen).
- Task 7: DONE. guided setup run loop (src/tui/setup/run.rs, tests in run/tests.rs; tui/run.rs enter, signalled, TermGuard now pub(crate)); `cargo test --lib tui::setup::run` 4 passed, `cargo test --lib tui::setup` 30 passed. Commit: see git log (feat(tui): guided setup run loop).
- Task 8: DONE. commands: plain `millhouse`, `setup` (guided in a terminal, plain run records checks), `web [--print]`, the quick check before gated commands, `serve` records the server step (src/main.rs; tests/common/mod.rs, tests/setup_cli.rs; computers_cli and mcp_admin call mark_setup_done); `cargo test --bin millhouse` 15 passed, `--test setup_cli` 10 passed, `--test computers_cli --test mcp_admin --test playbook_show` 1+21+14 passed; clippy --all-targets clean. Commit: see git log (feat: millhouse opens guided setup, web opens the board, commands check setup first).
- Task 9: DONE. docs: README (install, setup check, web, reset, restart-server, tui), render-formula caveats, install.sh comments, justfile restart-server `setup --yes`, Reset doc keeps setup-state.json; docs/parity.json needs nothing (no web change; the setup keys are not board actions); `cargo test --lib reset` 26 passed. Commit: see git log (docs: guided setup in the README, caveats and recipes).
