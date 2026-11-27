# Session pane: manual checks

Run these by hand against a real sandbox, with your own tmux and terminal app. Automated tests use fakes and never touch a real sandbox, so these checks are the only proof that the pane works with Claude Code itself.

Before you start: `millhouse serve` is running, the ticket has an agent session (it has been worked on), and `millhouse tui` runs inside tmux.

- [ ] 1. `ctrl-]` is not bound by Claude Code 2.1.332: start a bare `claude` in a terminal and press `ctrl-]`. Nothing should happen. If Claude Code takes the key, the pane cannot leave with `ctrl-]`; stop and report it.
- [ ] 2. `esc` interrupts Claude from inside the pane: open the ticket's session with `enter` on the `claude` tab, give Claude a long task, press `esc`. Claude stops the current step, and the pane still shows the session.
- [ ] 3. `/clear` and `@file` completion work inside the pane: type `/clear` and check the conversation resets; type `@` and a file name and check the completion list appears. An image paste (`ctrl-v` in the session) is expected to fail: Claude runs in the sandbox and reads the sandbox's clipboard, not the Mac's. Images go through the message box (`i` on the `steps` tab, paste or drag the image file's path); check that one arrives that way.
- [ ] 4. The terminal app's pane and the web page attached to the same ticket keep both alive: open the session in the terminal app and the same ticket on the web page; work in both for a few minutes; neither drops, and the agent keeps working.
- [ ] 5. Sleep the laptop for 2 minutes, then wake it: the agent kept working while the laptop slept, and the pane reconnects on its own (within about 10 seconds of waking).
- [ ] 6. A remote computer over the ssh tunnel shows the pane: with a ticket on a computer listed in `computers.toml`, switch the board to it (`:` then `computer <name>`), open the session with `enter` on the `claude` tab, and check the pane shows that computer's session.
- [ ] 7. The web terminal and the terminal app attached to the same ticket both stay alive, and the most recent one sets the size: open the session in both, resize one, then the other, and check neither drops and the size follows the one you touched last.
- [ ] 8. Switching tickets does not leak connections: note the server's attach clients with `pgrep -f 'openshell sandbox exec' | wc -l` with one terminal view open, switch tickets in the drawer five times, then count again. Expected: the same count before and after (one attach per open terminal view). Do not count `lsof` on the server port: it counts the browser's end of each connection too.
- [ ] 9. `esc` and `ctrl-c` in the browser terminal reach Claude: open the session on the web page, give Claude a long task, press `esc` and check Claude stops the step; give it another long task, press `ctrl-c` and check it reacts the same way. Note which shortcuts the browser keeps (such as `ctrl-w`), since they cannot reach Claude.
- [ ] 10. The wheel scrolls tmux history and a click lands where it points, in both the browser and the terminal app: scroll up in the session and check older output appears; click a line of output or a prompt and check the cursor or selection lands there.
- [ ] 11. `shift-enter` adds a line inside tmux: with `extended-keys on` and `extended-keys-format csi-u`, open the message box (`i` on the `steps` tab), type a word, press `shift-enter` and check a new line starts (the hint says `shift-enter`); `enter` sends. Also check `ctrl-]`, `ctrl-h/j/k/l`, `shift-tab` and `alt-enter` still work, and that after quitting the app your shell's keys behave normally.

Record the result of each check here, with the date and the Claude Code and tmux versions.
