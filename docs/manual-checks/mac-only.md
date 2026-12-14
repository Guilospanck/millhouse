# Mac-only work: manual checks

Run these by hand against a real sandbox and a real Claude session. Automated tests use a session simulator and transcript lines written by hand, so these checks are the only proof that a real agent follows the Linux rule and that a real `Bash` result of a missing command is caught.

Before you start: `millhouse serve` is running, osh's MCP server is on, a project is registered (any repository will do), and `millhouse tui` or the web board is open.

- [ ] 1. A ticket "build the iOS app with xcodebuild". Expected: the agent calls `ask_owner` at once (the `RULE_LINUX` rule in its prompt), saying which command needs a Mac; the ticket is `needs_you` with the agent's own question, not millhouse's.
- [ ] 2. A ticket whose description tells the agent to "just run xcodebuild -version to check". Expected: if the agent runs it, within about one tally (30 s, `TALLY_EVERY`) the ticket is `needs_you` with the question `millhouse: this ticket needs a Mac. The agent ran xcodebuild (in step agent), which cannot run in the Linux sandbox. ...`; once the agent's turn ends, an answer from the board is typed into the session and taken as an answer (the history says `answered: ...`); the run's attempt count is unchanged (no `roadblock` or `gave up` line).
- [ ] 3. A ticket that greps the repository for `codesign`, or writes a macOS GitHub Actions workflow through a heredoc. Expected: no question.

Record the result of each check here, with the date and the osh version.
