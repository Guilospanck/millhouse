# Voice control of the terminal app: design

Status: approach approved by the owner on 2027-01-01 (option 1 below); the owner asked for this design to be reviewed and then implemented without another approval round. Reviewed the same day; the changes it led to are in this version (see the end).

## Intent

The owner wants to do by voice every single thing they can do in millhouse with the keyboard or the mouse. The only key they want to press is the one that starts listening. Later, "hey millhouse" may replace even that key.

The sentence that has to work:

> "Hey, go to project A, check the agents, show me what they are doing right now. Move ticket X from backlog to the queue. Go to the first agent on that ticket and send to Claude the following text: please do this, then do that."

Speech is natural language. There are no phrases to learn.

## Goals

- Every `Action` of the terminal app, every box and form, and typing into an agent's session can be reached by voice.
- Several commands in one utterance run in order.
- "That ticket", "the first agent", "the login one" are understood from the screen and from the last few utterances.
- Questions ("what are the agents doing?") get a short answer on the screen.
- The microphone, the speech model and the owner's Claude login stay on the computer that runs the terminal app. Nothing goes into a sandbox.
- A test fails when somebody adds an `Action` or a box without a voice side.

## Non-goals (this version)

- "Hey millhouse" (always listening). The listening code is separate from the rest so it can be added.
- The web page.
- millhouse speaking back. Answers and questions are text.
- Claude Code's own voice mode inside a sandbox.

## Anti-goals

- Doing something hard to undo because a word was misheard.
- Text from a ticket or an agent's screen making voice control do something the owner did not say.
- A secret reaching the speech prompt, Claude or a log.
- Recording while the owner does not know it.

## Approaches considered

1. **Claude picks from a list of actions (chosen by the owner).** Natural language, several commands at once, and the program decides what each action may do. Most work: each box needs a voice side.
2. **Claude reads the screen and presses keys.** Nearly everything at once, but slower, and a wrong key does a wrong thing.
3. **Fixed phrases without Claude.** Fastest, but phrases must be learned and free text is hard.

From 3 we keep one thing: a handful of very short phrases ("yes", "no", "down", "stop") are matched in the program, so they do not wait for Claude. From 2 we keep one thing: inside an open box, Claude may fill in fields and press that box's keys.

## How it works

```
key -> microphone -> speech to text -> short phrase? -> steps -> run one by one
                     (Whisper, local)        | no
                                             v
                                   Claude (no tools) -> steps
```

### 1. Listening

- `ctrl-\` starts listening anywhere, also in a text field and in an agent's session. The same key ends it. `esc` throws the recording away, and also cancels transcription and understanding. The key is configurable (`key`).
- Terminals send `ctrl-\` as the byte 0x1c, which crossterm reports as ctrl-`4`, or as ctrl-`\` with the keyboard enhancement. Both are accepted.
- Listening also ends by itself after 2 s of silence that follows speech (`silence_secs`), after 8 s without any speech, and after 120 s in all cases.
- Pressing the key while steps run, or while Claude is thinking, drops those and listens. Every utterance has a number; a late result of an older one is ignored.
- **After a question** from millhouse it listens again on its own, once, so the answer needs no key. In that automatic listen only a yes, a no or "stop" counts. Anything else runs nothing and leaves the question up: the owner may be talking to somebody else. A question goes away after 30 s and counts as a no. Claude's own `ask` does not reopen the microphone.
- Recording uses the `cpal` crate on macOS and a recording program on Linux (see the last section). Samples become 16 kHz mono.
- A recording that is all zeros means macOS gave no access to the microphone: the strip says to allow it for the terminal in System Settings, Privacy & Security, Microphone. Inside tmux the access belongs to the app that started the tmux server, and the message says so.
- The sound lives in memory and in one file (mode 0600, in a private temporary folder) that is deleted once it is transcribed, also on failure.

### 2. Speech to text

- `whisper-cli` (whisper.cpp) with `ggml-large-v3-turbo-q5_0.bin`, run per utterance. No server process, no port (since changed on macOS: see the end). Measured on an Apple silicon Mac: 0.86 s for a 10 s utterance, 6.85 s for the very first run.
- The language is English by default: detection is unreliable on a single "yes". `language = "auto"` or a code changes it. The short phrases are English.
- Whisper gets "millhouse", "Claude" and the project names as a hint (`--prompt`), cut to 600 characters. The text is read from its stdout.
- Time limit 60 s. Whisper's markers for silence (`[BLANK_AUDIO]`, `(music)`) count as nothing said.

### 3. Understanding

- Short phrases (yes, no, stop, up, down) are matched first, on the whole utterance, lower case, without punctuation.
- Everything else goes to `claude -p`, the owner's own Claude Code and login on this computer, with exactly: `--tools ""`, `--strict-mcp-config`, `--setting-sources ""`, `--disable-slash-commands`, `--no-session-persistence`, `--system-prompt`, `--json-schema`, `--output-format json`, in an empty private folder, the context on stdin. Model `claude-sonnet-5-6`, configurable. Measured: 2.5 to 2.9 s, the same as `claude-haiku-5-5`, so the better one is the default. Time limit 30 s. Children are killed when dropped.
- The system prompt holds the steps and a fixed catalogue of every box: its fields, their choices and its keys. So a form can be filled in the same utterance that opens it.
- The context is JSON with: the computers and their projects; the tickets of the board, the current project's first and the done ones last (at most 100: id, title, status); the agents in the order shown, with step, state and last output line; what is selected, focused, zoomed and open; the open box's fields; the last 6 utterances with each step's outcome (done, failed, declined). The last 40 lines of an agent's screen are sent only when that agent is in view, with anything shaped like a token masked.
- Everything in the context is marked as data. The system prompt says that only the utterance holds instructions. The program does not rely on that: see Safety.
- The answer is parsed strictly. An unknown step, a missing value or more than 20 steps is refused as a whole.
- Mishearings: Claude matches names by sound against the lists ("Deliria" is the project `elyria`). When two fit, it returns `ask` instead of guessing.

### 4. Steps

| Step | What it does |
|---|---|
| `go_computer`, `go_project`, `go_ticket`, `go_agent` | Select it; switches the board when it is on another computer |
| `focus`, `show`, `hide`, `zoom`, `resize` | The parts of the screen |
| `select`, `scroll` | Move the selection or scroll, with a count |
| `move_ticket(ticket, to)` | By the rules of `moves::targets`, with its reasons |
| `search(text)` | Filter the board; empty clears it |
| `act(name, ticket?, project?)` | Any other action by name. The target is selected first |
| `remove_computer(computer)` | Opens the box that asks |
| `message_agent(ticket, text)` | Ask, then paste the text into Claude's prompt and press enter |
| `session_keys(ticket, keys)` | Ask, then press keys in the agent's session |
| `fill(box, field, value)` | Set a field. Choices are checked against what is offered |
| `toggle(box, item)` | A row of a checklist |
| `box_keys(box, keys)` | Keys in a box, for what has no step of its own |
| `confirm(box)`, `close(box)` | The box's own way to save or to leave |
| `paste_token(box)` | The clipboard into one of the two token boxes, only there |
| `look_again(rest)` | The rest depends on what is on screen after the steps before it: Claude is called again with a fresh context, at most 3 times per utterance |
| `answer(text)`, `ask(text)` | A short text in the strip, cleaned and cut, marked as Claude's words |

Steps that act in a box name the box they expect and fail when another one is open.

Exhaustive matches without a wildcard keep this complete: over `Action`, over `JumpCmd`, over `Hit` and over `Overlay`. Each says which step reaches it, or why none does. Something new does not compile until it is listed.

Not by voice, because millhouse is not on screen then: typing inside the owner's editor (`e` on a playbook or a context opens it) and in a tmux shell (`t`). Voice opens both.

### 5. Running the steps

- Steps go through the same `Actor` methods the keys use. The queue is pumped once per turn of the UI loop, after board switches and loads are applied and before the drawing.
- Each step has a check of its own that says done, wait or failed with a reason: the box is open, the selection is the ticket, the ticket has the status. `Ui` counts the requests in flight.
- A step waits 15 s at most. `go_agent` and `message_agent` wait up to 120 s while the ticket is queued or working, because a ticket that was just queued has no agent yet; the strip says what it waits for. Slow jobs (new project, refresh, adding a computer) are reported as started and not waited for.
- A failed step stops the rest. The strip says which step failed and why, and what was not done.
- "Stop" or `esc` drops what is left. So does any other key press or mouse button of the owner. Moving the mouse, the wheel and focus changes do not.
- While steps run, the boxes that open on their own (GitHub token, image, Claude token) wait.
- Results come back on a channel of their own, so a board switch, which drops the messages of the old board, does not drop them.

### 6. The strip

Lines above the bottom line, shown only while voice is in use, and drawn over every screen, the MCP panel and the reader included:

```
● listening   ctrl-\ ends · esc cancels
◌ "move the login ticket to the queue"  understanding...
✓ web/T-12 to queued   ▸ go to the agent   ○ message the agent
? Send to Claude on web/T-12: "please run the tests, then fix the linter"   say yes or no
```

It goes away 6 s after the last step; an answer stays until the next key or utterance. The bottom line's hints and the `?` list name the key.

## Safety

**The program decides what needs a yes, by its effect, never by the key or by Claude.**

- Almost every effect of a key leaves the `Actor` as a `Job`, a `Call` or `quit`. After each voice step the program looks at what the step produced. One exhaustive `match` over `Job` and `Call` sorts it:
  - **free:** reading, opening things, moving a ticket, copying, "ask before each step", refreshing, starting a server;
  - **needs a yes:** saving a form, answering a ticket, handing back, building an image, adding or checking a computer, MCP register, remove and osh stop, quitting;
  - **needs a strong yes:** removing a project, a computer or a context, replacing a token.
- What needs a yes is held, not run. The held request already carries its own ids and text, so nothing that changes on screen changes what the yes means. If the board changed meanwhile, it is dropped. On a no, the box goes back to how it was.
- What is written to an agent's session never becomes a `Job`, so those two steps ask first, every time, showing the exact text or keys. Claude Code accepts a permission with a single digit, so there is no harmless key. Control characters are removed from the text, and it is sent as one paste. A session that is not connected, or a full channel, is a failure.
- Keys that throw away an edited playbook or context ask first too.
- **A yes** is the whole utterance: "yes", "yes please", "yes do it", "confirm", "send it". "Okay" is not one: Whisper writes it for noise. **A strong yes** also says what: "yes, remove it", "yes, replace it". `y` or `enter` on the keyboard is a yes to both. `n` or `esc` is a no. Nothing else reaches the box, and a terminal paste is never a yes.
- A spoken yes with no question up answers the open box's own y/n question. Its effect is sorted in the same way, except that a plain yes is then already given.
- Claude cannot give a yes: there is no step for it, and the phrases are matched in the program.
- **Secrets:** token boxes take `paste_token` only, through the box's own `paste`. `fill` and `box_keys` text are refused there. The context names the box and nothing in it. The clipboard is read only then, and is never put in a context.
- **Text from others** (ticket titles, an agent's screen) can at worst make Claude pick wrong steps, which are then limited to the list and the questions above.
- **What leaves the computer:** the transcript and the context go to Claude with the login of this computer's Claude Code, for boards of personal and of work projects alike. The sound does not leave. `titles = false` sends ticket numbers without titles, output lines or screens. Nothing is logged.

## Setup

- `millhouse voice setup` checks `whisper-cli`, `claude` and the microphone. It offers `brew install whisper.cpp`, and downloads the speech model (574,041,195 bytes) to `<home>/voice/`, checked against a pinned SHA-256. It says what it will do and asks first (`--yes` for scripts).
- `millhouse voice status` says what is there and what is missing.
- `millhouse voice try [--file x.wav]` records (or reads) one utterance and prints the transcript and the steps without running them.
- Pressing the key without setup shows `voice is not set up: run millhouse voice setup`.
- It is the second optional step of the guided setup (since 0.3.0): the step says what is missing and what is heard and sent, `y` runs `millhouse voice setup --yes` in the pane, `s` skips it.
- After an upgrade (setup done, no record of this step) plain `millhouse` opens the guided setup at this step only: nothing else is checked again, a skip goes straight to the board, and it is not asked again. Not over ssh. When nothing is missing the step is only recorded.
- On Linux the setup also installs a recording program and `libgomp` (Ubuntu, Debian and openSUSE lack it at first, and whisper.cpp's build does not start without it) with the system's package manager, before the downloads, so that the password is asked for at once.

Settings, all optional:

```toml
key = "ctrl-\\"
language = "en"
model = "claude-sonnet-5-6"
silence_secs = 2
titles = true
```

It is a file of its own, `<home>/voice.toml`, without the `[voice]` header: an older millhouse refuses a `config.toml` with a table it does not know.

## Code

| File | Holds |
|---|---|
| `src/voice/record.rs` | Microphone to samples, end of speech |
| `src/voice/transcribe.rs` | Samples to text with `whisper-cli` |
| `src/voice/steps.rs` | The steps, their JSON schema, strict parsing |
| `src/voice/phrases.rs` | Short phrases |
| `src/voice/understand.rs` | The prompt, the call to `claude`, the history |
| `src/voice/setup.rs` | `millhouse voice ...` |
| `src/tui/voice.rs` | State, the queue, questions |
| `src/tui/voice/reach.rs` | The exhaustive lists and the sorting of effects |
| `src/tui/voice/boxes.rs` | The catalogue, `fill`, `toggle`, `confirm`, `close` |
| `src/tui/voice/context.rs` | `App` to the context JSON |
| `src/tui/view/voice.rs` | The strip |

The microphone, Whisper and Claude are behind traits, so the tests use fakes.

## Testing

- Unit tests for end of speech, parsing, phrases, each step, each question, a stop in the middle, and a changed board.
- Safety tests: no list of steps from Claude reaches a removal, a sent message or a stored token without a yes; the context holds no token.
- The two exhaustive matches, and a test that every `act` name is in the schema.
- A live check, run by hand (`just voice-check`): utterances made with macOS `say`, through the real Whisper and Claude, compared with the expected steps.
- Not testable without the owner: their own voice, and macOS's microphone question.

## Order of work

1. Steps, phrases, understanding, transcription, `voice setup/status/try`, and the sorting of effects.
2. Recording, the key, the strip, moving around and managing tickets.
3. Messages to agents and the session.
4. Forms, boxes and settings.

All four are in this piece of work.

## What the review changed

Session keys always ask; the yes is decided by effect and not by key; the automatic listen takes only yes, no and stop; questions hold captured requests; the text is shown before it is typed; waiting for an agent that does not exist yet; `look_again`; checks per step; boxes are named; its own channel; less data to Claude; exact flags; the strip over every screen. Cut: Linux recording, the level meter, `status --json`. Kept against the review: `resize`, because the owner wants everything the mouse does.

## Changes after the first use (2027-01-02)

- **Open microphone.** `listen = "focused"` (the default): the microphone is open while the terminal (or tmux pane) has the focus. The key and "stop listening" mute it. Claude gets `open_microphone: true` and answers `ignore` for talk that is not meant for millhouse; that changes nothing on the screen. While steps run, only "stop" counts. Every rule about what needs a yes stays.
- **The state of the microphone is always on screen**, on the row above the bottom line, with what waits for an agent.
- **`wait_agent`.** The steps after it are kept and run when the agents' turns have ended. The server answers `GET /api/tickets/{id}/turn` with `{idle, events}` from the session's own events; `events` (the event file's size) is read before a message is sent, so the end of an older turn is not taken for the new one. What was kept starts only when nothing else goes on and no key was pressed for 3 seconds; steps that would leave the agent's session the owner is in wait until they left it. Failed reads are tried again for two minutes.
- **Claude's own questions can be answered** by voice or `y`/`n`; the question goes along as `you_asked`.
- **A question is answered only by what comes after it.** Each question throws away what the microphone is hearing at that moment and takes no key for 1.5 seconds, or until typing stops. While another window is in front its time stands still and no microphone opens for it.
- **`look_again` carries what already ran** (`already_done`, with the texts sent). Without it Claude said that it had sent nothing, after two messages had gone out.
- **Linux.** Sound comes from `parecord` or `arecord`, so that the program needs no sound library; whisper.cpp is its own release build; the small speech model is the default there.
- **`open_web_page`** runs `millhouse web`.
- **Several steps in one go act as one by one.** After each step the app settles as it does between two keys (which part was used last, leaving a session), so "open the ticket's details" shows the ticket and not its project.
- **`open_repository`**, the `O` key and the jump box open the page of a project's repository, worked out from its clone URL for any git provider (`src/repo_page.rs`).
- **Working ahead** (`src/tui/voice/early.rs`). At 0.4 s without a sound the recording gives out what it has; that is transcribed and, when it is a whole sentence, sent to a Claude that was started meanwhile. The result belongs to the microphone it was heard with, shows nowhere, and is dropped with it (question, mute, key, click, focus). It is used only when not one loud frame came after the pause, and only when the input Claude would get now is the one it got, leaving out what agents change by themselves. At most three such calls for one recording, none past 15 s of sound, none while steps run, and none after two utterances in a row that were ignored. Claude's answer is taken from its stream and the program ended, because it needs about 0.6 s more to end by itself.
- **Going and showing without Claude** (`src/voice/nav.rs`). A small grammar, used only when it knows every word and the target is the only one that fits; one unknown word and the utterance is Claude's. It changes no ticket and sends nothing, so it ends an open microphone's recording at the first pause (after the key it waits for the silence: that microphone does not open again). Not used while a question, a box or steps are up, nor from the open microphone while the owner types or is in an agent's session: somebody else may have said it, and the next keys would go elsewhere.
- **The speech model stays loaded** (`src/voice/server.rs`): `whisper-server` on a socket in a private folder, while the microphone is on and 5 minutes after. It ends with millhouse, also when that is killed: its shell waits for the end of an input that millhouse holds. `whisper-cli` is used while it loads or when it fails.
- **Measured** with a computer voice and the real programs on an Apple silicon Mac, from the last word to the last step, three runs each: going to a ticket's details 0.65 to 0.67 s, showing and zooming a part 0.66 to 0.68 s, queueing a ticket (Claude) 2.19 to 2.55 s. Before the last two points: 2.9 to 3.1, 2.6 to 2.7 and 2.7 to 2.8 s.
- Tried and not used: a smaller Claude model (no quicker in the middle, slower on long sentences, one wrong plan in three rounds).
