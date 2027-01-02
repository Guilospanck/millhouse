//! Drawing of the guided setup screen: the setup list on the left, the step on show on the
//! right, the hint line at the bottom. Nothing here reads the token: the field is drawn as
//! bullets by its length only.

use super::model::{Guided, PaneJob, Row, StepView, Then, this_computer_label};
use crate::setup::guided::{NeedsYou, TokenSaid};
use crate::setup_state::{Ran, StepId};
use crate::tui::theme::{self, bold, bright, faint, fg, text};
use crate::tui::view::fit_hint;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph};
use time::macros::format_description;

/// The width of the setup list part.
const LIST_W: u16 = 34;
/// Narrower than this, only the step part is drawn.
const WIDE: u16 = 70;
const MIN_W: u16 = 40;
const MIN_H: u16 = 10;
/// Cells of the "required" bar: three for each passed step.
const BAR: usize = 3 * StepId::REQUIRED.len();
/// How many steps are required.
const REQUIRED: usize = StepId::REQUIRED.len();
/// The fewest rows for the whole-width `claude setup-token` screen.
const TOKEN_SCREEN_H: u16 = 18;
/// The longest run of bullets drawn for the token.
const DOTS: usize = 60;

/// Commands drawn in the code colour wherever they appear in the body text.
const CODE_WORDS: &[&str] = &[
    "claude mcp add-json --scope user millhouse",
    "osh mcp provider add claude-code",
    "millhouse serve --detach",
    "millhouse mcp add",
    "claude setup-token",
    "osh mcp status",
    "osh mcp start",
    "osh doctor",
    "osh setup",
];

const KEYS_HELP: &[(&str, &str)] = &[
    ("j/k", "look at another step"),
    ("enter", "start, continue, store, connect"),
    ("y", "install, or run claude setup-token"),
    ("s", "skip (optional step)"),
    ("r", "try again"),
    ("esc", "back"),
    ("q", "quit"),
    ("ctrl-]", "leave the pane"),
    ("?", "close"),
];

/// Draw the screen. When the osh setup pane is drawn, the rect of its terminal (inside the
/// box, one column of padding on each side) is returned so the caller can size the pty to it.
pub fn draw(f: &mut Frame, g: &Guided) -> Option<Rect> {
    let area = f.area();
    if area.width < MIN_W || area.height < MIN_H {
        let msg = format!("make the window larger ({MIN_W}x{MIN_H} at least)");
        f.render_widget(Paragraph::new(Line::styled(msg, faint())), area);
        return None;
    }
    let main = Rect::new(0, 0, area.width, area.height - 1);
    draw_hint(f, g, Rect::new(0, area.height - 1, area.width, 1));
    if token_screen(g) && main.height >= TOKEN_SCREEN_H {
        let pane = draw_token_screen(f, g, main);
        if g.help {
            draw_help(f, area);
        }
        return pane;
    }
    let step_area = if area.width >= WIDE {
        draw_list(f, g, Rect::new(0, 0, LIST_W, main.height));
        Rect::new(LIST_W, 0, area.width - LIST_W, main.height)
    } else {
        main
    };
    let pane = draw_step(f, g, step_area);
    if g.help {
        draw_help(f, area);
    }
    pane
}

fn sp(s: impl Into<String>, st: Style) -> Span<'static> {
    Span::styled(s.into(), st)
}

fn frame(color: u32) -> Block<'static> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(fg(color))
}

fn draw_hint(f: &mut Frame, g: &Guided, area: Rect) {
    let (words, keys) = g.hint();
    let mut left = Vec::new();
    for (i, w) in words.iter().enumerate() {
        if i > 0 {
            left.push(Span::raw("  "));
        }
        let style = match w.as_str() {
            w if w == this_computer_label() => faint(),
            k if k.starts_with("keys go to ") => bright(),
            _ => text(),
        };
        left.push(sp(w.clone(), style));
    }
    if let Some(t) = &g.flash {
        left.push(Span::raw("  "));
        left.push(sp(t.clone(), bright()));
    }
    let left_w: usize = left.iter().map(Span::width).sum();
    let room = (area.width as usize).saturating_sub(left_w + 2);
    f.render_widget(Paragraph::new(Line::from(left)), area);
    let hint = fit_hint(&keys, room);
    if !hint.is_empty() {
        f.render_widget(Paragraph::new(Line::from(hint).right_aligned()), area);
    }
}

// ---- the list ----

fn spinning(g: &Guided, s: StepId) -> bool {
    *g.view(s) == StepView::Running || (g.pane_running && pane_step(g) == Some(s))
}

/// The step the pane belongs to.
fn pane_step(g: &Guided) -> Option<StepId> {
    g.pane.as_ref().map(|_| g.pane_kind().step())
}

fn glyph(g: &Guided, s: StepId) -> Span<'static> {
    if spinning(g, s) {
        return sp(theme::spinner(g.tick).to_string(), fg(theme::WORKING));
    }
    match g.view(s) {
        StepView::NotYet | StepView::Running => sp("·", faint()),
        StepView::NeedsYou(_) => sp("◉", fg(theme::NEEDS_YOU)),
        StepView::Passed { .. } => sp("✓", fg(theme::DONE)),
        StepView::Failed { .. } => sp("✕", fg(theme::FAILED)),
        StepView::Skipped => sp("–", faint()),
    }
}

fn list_row(g: &Guided, s: StepId, selected: bool) -> Line<'static> {
    let mark = if selected {
        sp("> ", bold(theme::BRIGHT))
    } else {
        Span::raw("  ")
    };
    let name = sp(s.name(), if selected { bright() } else { text() });
    let line = Line::from(vec![mark, glyph(g, s), Span::raw(" "), name]);
    if selected {
        line.style(Style::default().bg(theme::paint(theme::SELECTION)))
    } else {
        line
    }
}

fn draw_list(f: &mut Frame, g: &Guided, area: Rect) {
    let block = frame(theme::FRAME).title_top(Line::styled(" setup ", bold(theme::BRIGHT)));
    let inner = block.inner(area);
    f.render_widget(block, area);
    let selected = match g.shown {
        Row::Welcome => StepId::OshSandboxes,
        Row::Done => StepId::Voice,
        Row::Step(s) => s,
    };
    let mut lines = vec![Line::styled("required", faint())];
    lines.extend(
        StepId::REQUIRED
            .iter()
            .map(|s| list_row(g, *s, *s == selected)),
    );
    lines.push(Line::raw(""));
    lines.push(Line::styled("optional", faint()));
    lines.extend(
        StepId::OPTIONAL
            .iter()
            .map(|s| list_row(g, *s, *s == selected)),
    );
    f.render_widget(Paragraph::new(lines), inner);
    if inner.height >= 14 {
        let done = g.required_done();
        let filled = (done * 3).min(BAR);
        let bar = Line::from(vec![
            sp("required ", faint()),
            sp("█".repeat(filled), fg(theme::DONE)),
            sp("░".repeat(BAR - filled), faint()),
            sp(format!(" {done}/{REQUIRED}"), faint()),
        ]);
        let foot = vec![
            bar,
            Line::styled("setup keeps what passed and", faint()),
            Line::styled("resumes where it stopped", faint()),
        ];
        let rect = Rect::new(inner.x, inner.bottom() - 3, inner.width, 3);
        f.render_widget(Paragraph::new(foot), rect);
    }
}

// ---- the step part ----

fn titles(g: &Guided) -> (String, Option<Span<'static>>) {
    match g.shown {
        Row::Welcome => ("welcome to millhouse".into(), None),
        Row::Done => (
            "setup is done".into(),
            Some(sp(format!("✓ {REQUIRED} of {REQUIRED}"), fg(theme::DONE))),
        ),
        Row::Step(s) => {
            let right = match g.view(s) {
                StepView::Failed { earlier: true, .. } => {
                    sp("✕ failed last time", fg(theme::FAILED))
                }
                StepView::Failed { .. } => sp("✕ failed", fg(theme::FAILED)),
                _ => match s.number() {
                    Some(n) => sp(format!("{n} of {REQUIRED}"), faint()),
                    None => sp("optional", faint()),
                },
            };
            (s.name().into(), Some(right))
        }
    }
}

/// What the step part says, and whether the osh setup pane goes under it.
struct Body {
    lines: Vec<Line<'static>>,
    pane: bool,
}

fn draw_step(f: &mut Frame, g: &Guided, area: Rect) -> Option<Rect> {
    let (title, right) = titles(g);
    let mut block = frame(theme::FRAME_FOCUS)
        .title_top(Line::styled(format!(" {title} "), bold(theme::BRIGHT)));
    if let Some(r) = right {
        let mut spans = vec![Span::raw(" "), r, Span::raw(" ")];
        spans.retain(|s| !s.content.is_empty());
        block = block.title_top(Line::from(spans).right_aligned());
    }
    let inner = block.inner(area);
    f.render_widget(block, area);
    if inner.width < 8 || inner.height < 3 {
        return None;
    }
    let w = (inner.width as usize).saturating_sub(4).max(1);
    let body = body(g, w);
    let text_rect = Rect::new(inner.x, inner.y + 1, inner.width, inner.height - 1);
    let used = body.lines.len() as u16;
    f.render_widget(Paragraph::new(body.lines), text_rect);
    if !body.pane {
        return None;
    }
    // the box sits one column in, a blank row under the text and one above the bottom
    let top = inner.y + 1 + used + 1;
    let bottom = inner.bottom().saturating_sub(1);
    if bottom < top + 5 || inner.width < 10 {
        return None;
    }
    draw_pane(
        f,
        g,
        Rect::new(inner.x + 1, top, inner.width - 2, bottom - top),
    )
}

fn draw_pane(f: &mut Frame, g: &Guided, area: Rect) -> Option<Rect> {
    let pane = g.pane.as_ref()?;
    let state = if g.pane_running {
        Line::from(vec![
            Span::raw(" "),
            sp(theme::spinner(g.tick).to_string(), fg(theme::WORKING)),
            sp(" running ", fg(theme::WORKING)),
        ])
    } else {
        Line::styled(" ended ", faint())
    };
    let mut block = frame(if g.in_pane {
        theme::FRAME_FOCUS
    } else {
        theme::FRAME
    })
    .title_top(Line::styled(
        format!(" {} ", g.pane_kind().label()),
        bold(theme::BRIGHT),
    ))
    .title_top(state.right_aligned());
    if g.pane_running {
        let help = if g.in_pane {
            " ctrl-] leaves the pane "
        } else {
            " enter goes back in "
        };
        block = block.title_bottom(Line::styled(help, faint()).right_aligned());
    }
    let inside = block.inner(area);
    f.render_widget(block, area);
    // one column of padding on each side
    let term = Rect::new(
        inside.x + 1,
        inside.y,
        inside.width.saturating_sub(2),
        inside.height,
    );
    if term.width == 0 || term.height == 0 {
        return None;
    }
    let cursor = tui_term::widget::Cursor::default().visibility(g.in_pane);
    f.render_widget(
        tui_term::widget::PseudoTerminal::new(pane.parser.screen()).cursor(cursor),
        term,
    );
    Some(term)
}

// ---- lines ----

fn ind(mut spans: Vec<Span<'static>>) -> Line<'static> {
    spans.insert(0, Span::raw("  "));
    Line::from(spans)
}

fn blank() -> Line<'static> {
    Line::raw("")
}

/// `s` with the known commands in the code colour.
fn coded(s: &str, base: Style) -> Vec<Span<'static>> {
    let mut out = Vec::new();
    let mut rest = s;
    while let Some((i, w)) = CODE_WORDS
        .iter()
        .filter_map(|w| rest.find(w).map(|i| (i, *w)))
        .min_by_key(|(i, w)| (*i, std::cmp::Reverse(w.len())))
    {
        if i > 0 {
            out.push(sp(&rest[..i], base));
        }
        out.push(sp(w, fg(theme::CODE)));
        rest = &rest[i + w.len()..];
    }
    if !rest.is_empty() {
        out.push(sp(rest, base));
    }
    out
}

/// A paragraph: wrapped to `w`, indented, commands coloured.
fn para(s: &str, w: usize, out: &mut Vec<Line<'static>>) {
    if s.is_empty() {
        out.push(blank());
        return;
    }
    for l in theme::wrap(s, w) {
        out.push(ind(coded(&l, bright())));
    }
}

/// Paragraphs broken by hand for a wide screen ("" is a blank line): a block of lines with
/// one that does not fit flows as one paragraph instead.
fn paras(ss: &[&str], w: usize, out: &mut Vec<Line<'static>>) {
    let flush = |block: &mut Vec<&str>, out: &mut Vec<Line<'static>>| {
        if block.iter().any(|l| l.chars().count() > w) {
            para(&block.join(" "), w, out);
        } else {
            for l in block.iter() {
                para(l, w, out);
            }
        }
        block.clear();
    };
    let mut block: Vec<&str> = vec![];
    for s in ss {
        if s.is_empty() {
            flush(&mut block, out);
            out.push(blank());
        } else {
            block.push(s);
        }
    }
    flush(&mut block, out);
}

/// `label  text` with the text wrapped under itself.
fn labelled(label: &str, value: &str, st: Style, w: usize, out: &mut Vec<Line<'static>>) {
    let pad = label.chars().count() + 2;
    let mut first = true;
    for l in theme::wrap(value, w.saturating_sub(pad).max(1)) {
        let head = if first {
            sp(format!("{label}  "), faint())
        } else {
            Span::raw(" ".repeat(pad))
        };
        first = false;
        let mut spans = vec![head];
        spans.extend(coded(&l, st));
        out.push(ind(spans));
    }
}

fn press(rest: &str) -> Line<'static> {
    ind(vec![
        sp("press ", faint()),
        sp("enter", bold(theme::BRIGHT)),
        sp(format!(" to {rest}"), faint()),
    ])
}

fn keyed(key: &str, rest: &str) -> Vec<Span<'static>> {
    vec![
        sp(key, bold(theme::BRIGHT)),
        sp(format!(" {rest}"), faint()),
    ]
}

#[cfg(not(test))]
fn shares_label() -> String {
    let dir = crate::config::default_home()
        .map(|h| crate::runner::shares_dir(&h))
        .ok();
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    match (dir, home) {
        (Some(d), Some(h)) => match d.strip_prefix(&h) {
            Ok(rel) => format!("~/{}", rel.display()),
            Err(_) => d.display().to_string(),
        },
        (Some(d), None) => d.display().to_string(),
        _ => "~/.millhouse/shares".into(),
    }
}

/// Tests draw the default place, whatever `$MILLHOUSE_HOME` the machine has.
#[cfg(test)]
fn shares_label() -> String {
    "~/.millhouse/shares".into()
}

/// The steps before `s` that passed.
fn kept_before(g: &Guided, s: StepId) -> usize {
    StepId::ALL
        .iter()
        .take_while(|x| **x != s)
        .filter(|x| matches!(g.view(**x), StepView::Passed { .. }))
        .count()
}

/// The fixed text of a step, as paragraphs ("" is a blank line).
fn intro(g: &Guided, s: StepId) -> Vec<String> {
    let v = |a: &[&str]| a.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    match s {
        StepId::OshSandboxes => v(&[
            "osh setup installs what sandboxes need (OpenShell, a container runtime, ssh) and",
            "asks before each of its own steps. Answer it in the pane below.",
            "when it ends, millhouse runs osh doctor to check",
        ]),
        StepId::ClaudeCode => v(&[
            "The agents' token comes from claude setup-token, which is part of Claude Code.",
            "Setup installs Claude Code when this computer has none.",
        ]),
        // Broken by hand like the mockup's bodies, within the 80 columns the 120-column
        // screen gives, and never inside a command (its colour is per line).
        StepId::OshMcp => v(&[
            "osh's MCP server is how millhouse asks osh for sandboxes. Setup starts it",
            "(osh mcp start), restarts it when it runs an older osh than the one installed,",
            "and saves its token in osh-token (mode 600).",
        ]),
        StepId::Attachments => vec![
            "Attachments reach a sandbox through a folder osh shares with it. Setup lets osh"
                .into(),
            format!(
                "share {} (osh config set mcp.allow_share, mcp.share_roots).",
                shares_label()
            ),
        ],
        StepId::ClaudeAgents => v(&[
            "Agents run Claude Code in the sandboxes. They need a long-lived token from your Claude subscription.",
        ]),
        StepId::MillhouseServer => vec![
            format!(
                "The board, the terminal app and Claude talk to the millhouse server. Setup starts it in the background on port {}; it keeps running after setup (millhouse stop stops it).",
                g.port
            ),
            String::new(),
            "runs  millhouse serve --detach".into(),
        ],
        StepId::ConnectClaude => v(&[
            "Let the Claude Code you use every day make and manage tickets: you ask it \"make",
            "a ticket to fix the login redirect\" and it lands on the board.",
            "",
            "runs  millhouse mcp add",
            "which  claude mcp add-json --scope user millhouse",
            "       Claude gets a helper that reads the token file, never the token itself.",
        ]),
        StepId::Voice => v(&[
            "Talk to the board: \"open ticket one\", \"queue the sound ticket\". The microphone is",
            "on while the board is in front; ctrl-\\ mutes it. Speech becomes text on this",
            "computer; the text and what is on the screen go to Claude, on your Claude plan.",
        ]),
    }
}

fn body(g: &Guided, w: usize) -> Body {
    let mut lines = Vec::new();
    let mut pane = false;
    match g.shown {
        Row::Welcome => welcome(g, w, &mut lines),
        Row::Done => done(g, w, &mut lines),
        Row::Step(s) => pane = step_body(g, s, w, &mut lines),
    }
    Body { lines, pane }
}

fn welcome(g: &Guided, w: usize, out: &mut Vec<Line<'static>>) {
    paras(
        &[
            "millhouse hands each ticket to a Claude agent inside an osh sandbox.",
            "Before the board opens, six things must be ready. Setup does each one in turn",
            "and asks before it changes anything; two more steps are optional.",
            "",
        ],
        w,
        out,
    );
    let desc = |s: StepId| match s {
        StepId::OshSandboxes => "install osh if missing, then osh setup".to_string(),
        StepId::OshMcp => "osh mcp start, then save its token".into(),
        StepId::Attachments => format!("let osh share {}", shares_label()),
        StepId::ClaudeCode => "install it if missing".into(),
        StepId::ClaudeAgents => "run claude setup-token, paste its token".into(),
        StepId::MillhouseServer => format!("millhouse serve --detach (port {})", g.port),
        StepId::ConnectClaude => "optional: millhouse mcp add".into(),
        StepId::Voice => "optional: talk to the board".into(),
    };
    // a description that does not fit in one line is left out (the step's own screen has it)
    let lead = 1 + 2 + 22;
    let fits = StepId::ALL
        .iter()
        .all(|s| desc(*s).chars().count() <= w.saturating_sub(lead));
    let table = |mark: String, s: StepId, out: &mut Vec<Line<'static>>| {
        let mut spans = vec![
            sp(mark, faint()),
            sp(format!("  {:<22}", s.name()), bright()),
        ];
        if fits {
            spans.extend(coded(&desc(s), text()));
        }
        out.push(ind(spans));
    };
    for s in StepId::REQUIRED {
        table(s.number().unwrap_or(0).to_string(), s, out);
    }
    out.push(blank());
    for s in StepId::OPTIONAL {
        table("+".into(), s, out);
    }
    out.push(blank());
    para(
        "No project is made here: you create one on the board when setup is done.",
        w,
        out,
    );
    out.push(blank());
    out.push(press("start with osh sandboxes"));
}

const TALK: &str =
    "just talk while the board is in front: \"open ticket one\" · ctrl-\\ mutes the microphone";

fn done(g: &Guided, w: usize, out: &mut Vec<Line<'static>>) {
    let voice = matches!(g.view(StepId::Voice), StepView::Passed { .. });
    if g.offer {
        para("Voice control is ready.", w, out);
        out.push(blank());
        labelled("voice   ", TALK, bright(), w, out);
        microphone(w, out);
        out.push(blank());
        out.push(press(then_text(g)));
        return;
    }
    para(
        &format!(
            "millhouse is set up. The server runs in the background on port {}.",
            g.port
        ),
        w,
        out,
    );
    out.push(blank());
    para("Next, on the board:", w, out);
    // `  K   what`, the text wrapped under itself
    let next = |k: &str, what: &str, out: &mut Vec<Line<'static>>| {
        for (i, l) in theme::wrap(what, w.saturating_sub(5).max(1))
            .iter()
            .enumerate()
        {
            out.push(ind(if i == 0 {
                vec![
                    sp(format!("  {k}"), bold(theme::BRIGHT)),
                    sp(format!("   {l}"), bright()),
                ]
            } else {
                vec![sp(format!("      {l}"), bright())]
            }));
        }
    };
    next(
        "N",
        "on the projects part: create a project (a new GitHub repo, or one you have)",
        out,
    );
    next("N", "on the board: a ticket for that project", out);
    next("Q", "queue it: an agent picks it up", out);
    let skipped = *g.view(StepId::ConnectClaude) == StepView::Skipped;
    let no_voice = *g.view(StepId::Voice) == StepView::Skipped;
    let note = match g.view(StepId::ClaudeAgents) {
        StepView::Passed { note: Some(n) } => Some(n.clone()),
        _ => None,
    };
    if skipped || no_voice || voice || note.is_some() {
        out.push(blank());
    }
    if skipped {
        out.push(ind(vec![
            sp("skipped  ", faint()),
            sp(
                "connect your Claude · M then r on the board, any time",
                bright(),
            ),
        ]));
    }
    if no_voice {
        out.push(ind(vec![
            sp("skipped  ", faint()),
            sp("voice control · millhouse voice setup, any time", bright()),
        ]));
    }
    if voice {
        labelled("voice   ", TALK, bright(), w, out);
    }
    if let Some(n) = note {
        labelled("image   ", &n, bright(), w, out);
    }
    if voice {
        microphone(w, out);
    }
    out.push(blank());
    out.push(press(then_text(g)));
}

/// What macOS asks at the first use.
fn microphone(w: usize, out: &mut Vec<Line<'static>>) {
    if cfg!(target_os = "macos") {
        out.push(blank());
        para(
            "macOS asks for the microphone the first time: allow it for your terminal.",
            w,
            out,
        );
    }
}

fn then_text(g: &Guided) -> &'static str {
    match g.then {
        Then::OpenBoard => "open the board",
        Then::Continue => "continue",
    }
}

/// The lines of a step; true when the pane goes under them.
fn step_body(g: &Guided, s: StepId, w: usize, out: &mut Vec<Line<'static>>) -> bool {
    let view = g.view(s).clone();
    let here = g.shown == g.current;
    let with_pane = g.pane.is_some()
        && pane_step(g) == Some(s)
        && (g.pane_running || matches!(view, StepView::NeedsYou(_) | StepView::Running));
    if with_pane {
        let job = g.pane_kind();
        match &view {
            _ if g.pane_running => pane_runs(g, job, &view, w, out),
            StepView::NeedsYou(NeedsYou::RunOshSetup { missing }) if job == PaneJob::OshSetup => {
                para(
                    &format!("osh setup ended; osh doctor still reports: {missing}"),
                    w,
                    out,
                );
                out.push(blank());
                out.push(press("run osh setup again"));
            }
            StepView::Running => {
                let what = match job {
                    PaneJob::OshSetup => "osh setup ended; millhouse is checking with osh doctor",
                    PaneJob::InstallOsh => "the install ended; millhouse is looking for osh",
                    PaneJob::UpgradeOsh => "the upgrade ended; millhouse is reading osh's version",
                    PaneJob::InstallClaude => "the install ended; millhouse is looking for claude",
                    PaneJob::SetupToken => "claude setup-token ended",
                    PaneJob::SetUpVoice => "the setup ended; millhouse is checking what is there",
                };
                para(what, w, out);
                out.push(blank());
                out.push(working(g));
            }
            view => not_passed(g, s, view, here, w, out),
        }
        return true;
    }
    match view {
        StepView::Failed {
            error,
            at,
            ran,
            earlier,
        } => failed(g, s, &error, at, &ran, earlier, here, w, out),
        StepView::Passed { note } => {
            out.push(ind(vec![sp("✓ ", fg(theme::DONE)), sp("done", bright())]));
            if let Some(n) = note {
                let label = if s == StepId::OshSandboxes {
                    "osh     "
                } else {
                    "image   "
                };
                labelled(label, &n, bright(), w, out);
            }
        }
        StepView::Skipped if s == StepId::Voice => {
            para("skipped; millhouse voice setup, any time", w, out);
        }
        StepView::Skipped => {
            para("skipped; M then r on the board, any time", w, out);
        }
        view => {
            if g.offer && s == StepId::Voice {
                para(
                    "New in this version, and optional (later: millhouse voice setup).",
                    w,
                    out,
                );
            }
            copy(g, s, w, out);
            let joined = s == StepId::ConnectClaude
                && matches!(
                    view,
                    StepView::NotYet | StepView::NeedsYou(NeedsYou::NotConnected { .. })
                );
            if !joined {
                out.push(blank());
            }
            not_passed(g, s, &view, here, w, out);
        }
    }
    false
}

/// What the step says while its pane runs `job`.
fn pane_runs(g: &Guided, job: PaneJob, view: &StepView, w: usize, out: &mut Vec<Line<'static>>) {
    let with = match view {
        StepView::NeedsYou(
            NeedsYou::InstallOsh { with }
            | NeedsYou::UpgradeOsh { with, .. }
            | NeedsYou::InstallClaude { with }
            | NeedsYou::SetUpVoice { with, .. },
        ) => with.clone(),
        _ => String::new(),
    };
    match job {
        PaneJob::OshSetup => paras(
            &intro(g, StepId::OshSandboxes)
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            w,
            out,
        ),
        PaneJob::InstallOsh => {
            para("Installing osh in the pane below:", w, out);
            runs(&with, out);
            para(
                "Answer it there if it asks (for your password, say). When it ends, millhouse runs osh setup.",
                w,
                out,
            );
        }
        PaneJob::UpgradeOsh => {
            para("Upgrading osh in the pane below:", w, out);
            runs(&with, out);
            para(
                "Answer it there if it asks. When it ends, millhouse reads osh's version again.",
                w,
                out,
            );
        }
        PaneJob::InstallClaude => {
            para("Installing Claude Code in the pane below:", w, out);
            runs(&with, out);
            para("When it ends, millhouse checks for claude.", w, out);
        }
        PaneJob::SetUpVoice => {
            para("Setting voice control up in the pane below:", w, out);
            runs(&with, out);
            para(
                "Answer it there if it asks (for your password, say).",
                w,
                out,
            );
        }
        PaneJob::SetupToken => paras(
            &[
                "claude setup-token runs in the pane below. Sign in in the browser page it opens;",
                "on a computer with no browser it prints a link to open on any device.",
                "When it ends, copy the token it prints (it starts with sk-ant-oat01-): the field",
                "to paste it in opens then.",
            ],
            w,
            out,
        ),
    }
}

/// `runs  <command>`, the command in the code colour.
fn runs(cmd: &str, out: &mut Vec<Line<'static>>) {
    out.push(ind(vec![sp("runs  ", faint()), sp(cmd, fg(theme::CODE))]));
}

fn working(g: &Guided) -> Line<'static> {
    ind(vec![
        sp(theme::spinner(g.tick).to_string(), fg(theme::WORKING)),
        sp(" working…", fg(theme::WORKING)),
    ])
}

/// The step's fixed text: paragraphs wrapped, `runs`/`which` lines coloured. The text is
/// broken by hand for a wide screen; when a line of such a block does not fit, the block
/// flows as one paragraph instead.
fn copy(g: &Guided, s: StepId, w: usize, out: &mut Vec<Line<'static>>) {
    let plain = |p: &str| {
        !p.is_empty()
            && !p.starts_with("runs  ")
            && !p.starts_with("which  ")
            && !p.starts_with("       ")
    };
    let all = intro(g, s);
    let mut i = 0;
    while i < all.len() {
        let p = &all[i];
        if let Some(cmd) = p.strip_prefix("runs  ") {
            out.push(ind(vec![sp("runs  ", faint()), sp(cmd, fg(theme::CODE))]));
        } else if let Some(cmd) = p.strip_prefix("which  ") {
            out.push(ind(vec![sp("which  ", faint()), sp(cmd, fg(theme::CODE))]));
        } else if p.starts_with("       ") {
            // a continuation of the `which` line: wrapped under its text
            for l in theme::wrap(p.trim_start(), w.saturating_sub(7).max(1)) {
                out.push(ind(vec![sp(format!("       {l}"), bright())]));
            }
        } else if plain(p) {
            let end = (i..all.len())
                .find(|&j| !plain(&all[j]))
                .unwrap_or(all.len());
            let block = &all[i..end];
            if block.iter().any(|l| l.chars().count() > w) {
                para(&block.join(" "), w, out);
            } else {
                for l in block {
                    para(l, w, out);
                }
            }
            i = end;
            continue;
        } else {
            para(p, w, out);
        }
        i += 1;
    }
}

/// What follows a step's text when the step has not passed: what to do about it.
fn not_passed(
    g: &Guided,
    s: StepId,
    view: &StepView,
    here: bool,
    w: usize,
    out: &mut Vec<Line<'static>>,
) {
    if *view == StepView::Running {
        out.push(working(g));
        return;
    }
    if !here {
        out.push(ind(vec![sp(
            "this is not the step setup is at: esc goes back to it",
            faint(),
        )]));
        return;
    }
    match view {
        StepView::NeedsYou(NeedsYou::InstallOsh { with }) => {
            install(g, "osh", PaneJob::InstallOsh, with, w, out);
        }
        StepView::NeedsYou(NeedsYou::InstallClaude { with }) => {
            install(g, "Claude Code", PaneJob::InstallClaude, with, w, out);
        }
        StepView::NeedsYou(NeedsYou::SetUpVoice { missing, with }) => {
            voice(g, missing, with, w, out);
        }
        StepView::NeedsYou(NeedsYou::UpgradeOsh {
            found,
            needed,
            path,
            with,
            caveat,
        }) => upgrade(g, found, needed, path, with, caveat.as_deref(), w, out),
        StepView::NeedsYou(NeedsYou::RunOshSetup { missing }) => {
            para(&format!("osh doctor reports: {missing}"), w, out);
            out.push(blank());
            out.push(press("run osh setup"));
        }
        StepView::NeedsYou(NeedsYou::ClaudeToken { said }) => token(g, said.as_ref(), w, out),
        StepView::NeedsYou(NeedsYou::OtherProviders { fix }) => {
            para(&format!("osh still needs: {fix}"), w, out);
            out.push(blank());
            para("do it in another terminal, then r check again", w, out);
        }
        StepView::NeedsYou(NeedsYou::NotConnected { why }) => {
            not_registered(why.as_deref(), w, out);
        }
        StepView::NeedsYou(NeedsYou::OldServer { port, pid }) => match pid {
            Some(pid) => {
                para(
                    &format!(
                        "an older millhouse server (pid {pid}) is still running on port {port}"
                    ),
                    w,
                    out,
                );
                out.push(blank());
                let mut keys = keyed("y", "stop it and start the new one");
                keys.push(Span::raw("   "));
                keys.extend(keyed("r", "check again"));
                out.push(ind(keys));
            }
            None => {
                para(
                    &format!(
                        "an older millhouse server is still running on port {port}, but its pid could not be found: stop it yourself (millhouse stop, or kill its process), then r check again"
                    ),
                    w,
                    out,
                );
            }
        },
        StepView::NeedsYou(NeedsYou::PortTaken { text }) => {
            para(text, w, out);
            out.push(blank());
            para("then r check again", w, out);
        }
        _ => match s {
            StepId::OshSandboxes => out.push(press("run osh setup")),
            StepId::OshMcp | StepId::MillhouseServer => out.push(press("start it")),
            StepId::Attachments => out.push(press("allow it")),
            StepId::ClaudeCode => out.push(press("check for it")),
            StepId::ClaudeAgents => out.push(press("begin")),
            StepId::ConnectClaude => not_registered(None, w, out),
            StepId::Voice => out.push(press("check what it needs")),
        },
    }
}

/// What voice control lacks, how the last try ended, and the keys.
fn voice(g: &Guided, missing: &[String], with: &str, w: usize, out: &mut Vec<Line<'static>>) {
    if g.ssh {
        para(
            "You are here over ssh: it would use this computer's microphone, not yours. Better skip it.",
            w,
            out,
        );
        out.push(blank());
    }
    para("Setup gets what is missing:", w, out);
    for m in missing {
        labelled("  -", m, bright(), w, out);
    }
    if !g.offer {
        runs(with, out);
    }
    let again = match g.last_exit {
        Some((PaneJob::SetUpVoice, code)) => {
            let how = match code {
                Some(0) => "the setup ended, but something is still missing".to_string(),
                Some(n) => format!("the setup exited with {n}"),
                None => "the setup was stopped".into(),
            };
            out.push(blank());
            out.push(ind(vec![sp(how, fg(theme::FAILED))]));
            true
        }
        _ => false,
    };
    out.push(blank());
    let mut keys = keyed("y", if again { "try again" } else { "set it up" });
    keys.push(Span::raw("   "));
    if g.offer {
        keys.extend(keyed("s", "not now"));
        out.push(ind(keys));
    } else {
        keys.extend(keyed("s", "skip, do it later"));
        out.push(ind(keys));
    }
}

/// The osh in use is too old: its version and path, what setup runs to upgrade it, how the
/// last upgrade ended, a caveat when the upgrade will not replace the osh in use, and the keys.
#[allow(clippy::too_many_arguments)]
fn upgrade(
    g: &Guided,
    found: &str,
    needed: &str,
    path: &str,
    with: &str,
    caveat: Option<&str>,
    w: usize,
    out: &mut Vec<Line<'static>>,
) {
    para(
        &format!(
            "osh {found} is older than millhouse needs ({needed}). Setup can upgrade it here:"
        ),
        w,
        out,
    );
    runs(with, out);
    labelled("osh path", path, bright(), w, out);
    if let Some(c) = caveat {
        out.push(blank());
        para(c, w, out);
    }
    if let Some((PaneJob::UpgradeOsh, code)) = g.last_exit {
        let how = match code {
            Some(0) => "the upgrade ended, but osh is still older than millhouse needs".to_string(),
            Some(n) => format!("the upgrade exited with {n}"),
            None => "the upgrade ended without an exit code".into(),
        };
        out.push(blank());
        out.push(ind(vec![sp(how, fg(theme::FAILED))]));
    }
    out.push(blank());
    let again = matches!(g.last_exit, Some((PaneJob::UpgradeOsh, _)));
    let mut keys = keyed("y", if again { "try again" } else { "upgrade it" });
    keys.push(Span::raw("   "));
    keys.extend(keyed("r", "check again"));
    out.push(ind(keys));
}

/// A program is missing: what setup runs to install it, how the last install ended, and
/// the keys.
fn install(
    g: &Guided,
    name: &str,
    job: PaneJob,
    with: &str,
    w: usize,
    out: &mut Vec<Line<'static>>,
) {
    para(
        &format!("{name} is not installed. Setup can install it here:"),
        w,
        out,
    );
    runs(with, out);
    if let Some((j, code)) = g.last_exit
        && j == job
    {
        let how = match code {
            Some(0) => format!("the install ended, but millhouse cannot find {name}"),
            Some(n) => format!("the install exited with {n}"),
            None => "the install ended without an exit code".into(),
        };
        out.push(blank());
        out.push(ind(vec![sp(how, fg(theme::FAILED))]));
    }
    out.push(blank());
    let again = g.last_exit.is_some_and(|(j, _)| j == job);
    let mut keys = keyed("y", if again { "try again" } else { "install it" });
    keys.push(Span::raw("   "));
    keys.extend(keyed("r", "check again"));
    out.push(ind(keys));
}

/// The connect-your-Claude step not done: its state (with why, when known) and its keys.
fn not_registered(why: Option<&str>, w: usize, out: &mut Vec<Line<'static>>) {
    let note = why.map(|y| format!(" ({y})")).unwrap_or_default();
    out.push(ind(vec![
        sp("claude ", faint()),
        sp("●", fg(theme::NEEDS_YOU)),
        sp(format!(" not registered{note}"), bright()),
    ]));
    out.push(blank());
    let mut keys = keyed("enter", "connect now");
    keys.push(Span::raw("   "));
    keys.extend(keyed("s", "skip, do it later"));
    out.push(ind(keys));
    out.push(blank());
    para(
        "Later: M opens the MCP panel on the board, where r registers; or run millhouse mcp add in a terminal.",
        w,
        out,
    );
}

/// The token step: numbered steps and the masked field. The field is drawn by its length
/// only.
fn token(g: &Guided, said: Option<&TokenSaid>, w: usize, out: &mut Vec<Line<'static>>) {
    // What the pre-check of the last pasted token found (nothing was stored).
    if let Some(s) = said {
        let text = match s {
            TokenSaid::Refused(t) => format!("{t} · nothing stored; paste another token"),
            TokenSaid::Unchecked(t) if g.pending.is_some() => {
                format!("{t} · nothing stored; y stores it anyway")
            }
            TokenSaid::Unchecked(t) => format!("{t} · nothing stored"),
        };
        for l in theme::wrap(&text, w) {
            out.push(ind(vec![sp(l, fg(theme::FAILED))]));
        }
        out.push(blank());
    }
    // each step wraps under its own text
    for (n, rest) in [
        ("1", "press y: claude setup-token runs in a pane here"),
        (
            "2",
            "sign in in the browser page it opens (no browser: it prints a link)",
        ),
        (
            "3",
            "copy the token it prints (it starts with sk-ant-oat01-)",
        ),
        ("4", "paste it below"),
    ] {
        labelled(n, rest, bright(), w, out);
    }
    out.push(blank());
    token_field(g, w, out);
}

/// How the last `claude setup-token` ended when it failed, the field (or its keys), and
/// where the token goes.
fn token_field(g: &Guided, w: usize, out: &mut Vec<Line<'static>>) {
    if let Some((PaneJob::SetupToken, code)) = g.last_exit
        && code != Some(0)
    {
        let how = match code {
            Some(n) => format!("claude setup-token exited with {n}; y runs it again"),
            None => "claude setup-token ended without an exit code; y runs it again".into(),
        };
        out.push(ind(vec![sp(how, fg(theme::FAILED))]));
        out.push(blank());
    }
    if g.token_focus {
        out.push(ind(vec![
            sp("token  ", faint()),
            sp(g.token.dots(DOTS), bright()),
            sp("▏", bright()),
        ]));
        let keys = if g.token.is_empty() {
            "paste only (typing is off) · esc back"
        } else {
            "paste only (typing is off) · backspace clears · enter stores · esc back"
        };
        out.push(ind(vec![sp(keys, faint())]));
    } else {
        let anyway = g.pending.is_some()
            && matches!(
                g.view(StepId::ClaudeAgents),
                StepView::NeedsYou(NeedsYou::ClaudeToken {
                    said: Some(TokenSaid::Unchecked(_))
                })
            );
        let mut keys = if anyway {
            keyed("y", "store it anyway")
        } else {
            keyed("y", "run claude setup-token")
        };
        keys.push(Span::raw("   "));
        keys.extend(keyed(
            "enter",
            if anyway {
                "paste another token"
            } else {
                "paste a token you have"
            },
        ));
        out.push(ind(keys));
    }
    out.push(blank());
    para(
        "millhouse first checks the token with claude -p on this computer (handed over on a pipe, never in its arguments or environment, with a private empty home), then gives it to osh (osh mcp provider add claude-code). A refused token is never stored. millhouse never reads it from the pane, never writes it to its files, never shows it, and forgets it once osh has it.",
        w,
        out,
    );
}

/// The `claude setup-token` pane is on show for the token step: it gets the whole width
/// of the window, with no frame, so the token it prints fits on one line and a drag over
/// it copies the token alone.
fn token_screen(g: &Guided) -> bool {
    g.pane.is_some()
        && g.pane_kind() == PaneJob::SetupToken
        && g.shown == Row::Step(StepId::ClaudeAgents)
        && matches!(
            g.view(StepId::ClaudeAgents),
            StepView::NeedsYou(NeedsYou::ClaudeToken { .. })
        )
}

/// [`token_screen`]: the pane above, the step's box under it. Gives the pane's rect.
fn draw_token_screen(f: &mut Frame, g: &Guided, area: Rect) -> Option<Rect> {
    let w = (area.width as usize).saturating_sub(4).max(1);
    let mut lines = Vec::new();
    if g.pane_running {
        para(
            "claude setup-token runs above, across the whole window so its token fits on one line. Sign in in the browser page it opens; with no browser here it prints a link to open on any device.",
            w,
            &mut lines,
        );
        lines.push(blank());
        let keys = if g.in_pane {
            keyed("ctrl-]", "leaves it (keys go to it now)")
        } else {
            keyed("enter", "goes back to it")
        };
        lines.push(ind(keys));
    } else {
        para(
            "Select the token above with the mouse (drag over it; it starts with sk-ant-oat01-), copy it, and paste it here.",
            w,
            &mut lines,
        );
        lines.push(blank());
        token_field(g, w, &mut lines);
    }
    let panel_h = (lines.len() as u16 + 3).min(area.height.saturating_sub(5));
    let panel = Rect::new(area.x, area.bottom() - panel_h, area.width, panel_h);
    let state = if g.pane_running {
        Line::from(vec![
            Span::raw(" "),
            sp(theme::spinner(g.tick).to_string(), fg(theme::WORKING)),
            sp(" claude setup-token runs ", fg(theme::WORKING)),
        ])
    } else {
        Line::styled(" claude setup-token ended ", faint())
    };
    let block = frame(theme::FRAME_FOCUS)
        .title_top(Line::styled(
            format!(" {} ", StepId::ClaudeAgents.name()),
            bold(theme::BRIGHT),
        ))
        .title_top(state.right_aligned());
    let inner = block.inner(panel);
    f.render_widget(block, panel);
    let text = Rect::new(
        inner.x,
        inner.y + 1,
        inner.width,
        inner.height.saturating_sub(1),
    );
    f.render_widget(Paragraph::new(lines), text);
    let term = Rect::new(area.x, area.y, area.width, area.height - panel_h);
    let pane = g.pane.as_ref()?;
    let cursor = tui_term::widget::Cursor::default().visibility(g.in_pane);
    f.render_widget(
        tui_term::widget::PseudoTerminal::new(pane.parser.screen()).cursor(cursor),
        term,
    );
    Some(term)
}

#[allow(clippy::too_many_arguments)]
fn failed(
    g: &Guided,
    s: StepId,
    error: &str,
    at: time::OffsetDateTime,
    ran: &[Ran],
    earlier: bool,
    here: bool,
    w: usize,
    out: &mut Vec<Line<'static>>,
) {
    if earlier {
        let tail = match kept_before(g, s) {
            0 => ".",
            1 => "; the step before it is kept.",
            _ => "; the steps before it are kept.",
        };
        para(
            &format!("Welcome back. Setup stopped here last time{tail}"),
            w,
            out,
        );
        out.push(blank());
    }
    let fmt = format_description!("[day padding:none] [month repr:short] [hour]:[minute]");
    let when = at.to_offset(g.tz).format(&fmt).unwrap_or_default();
    out.push(ind(vec![sp("last run  ", faint()), sp(when, bright())]));
    labelled("error   ", error, fg(theme::FAILED), w, out);
    if !ran.is_empty() {
        out.push(blank());
        out.push(ind(vec![sp("what setup ran", faint())]));
        let col = ran
            .iter()
            .filter(|r| !r.note.is_empty())
            .map(|r| r.cmd.chars().count())
            .max()
            .unwrap_or(0)
            + 4;
        for r in ran {
            let mut spans = vec![sp("  ", faint()), sp(r.cmd.clone(), fg(theme::CODE))];
            if !r.note.is_empty() {
                let pad = col - r.cmd.chars().count();
                spans.push(sp(format!("{}{}", " ".repeat(pad), r.note), faint()));
            }
            out.push(ind(spans));
        }
    }
    if s == StepId::OshMcp {
        out.push(blank());
        paras(
            &[
                "Often the container runtime is not up yet, or another osh MCP server holds port 17800. You can check with osh mcp status in another terminal.",
            ],
            w,
            out,
        );
    }
    if here {
        out.push(blank());
        out.push(ind(keyed("r", "try again")));
    }
}

fn draw_help(f: &mut Frame, area: Rect) {
    let kw = KEYS_HELP
        .iter()
        .map(|(k, _)| k.chars().count())
        .max()
        .unwrap_or(0);
    let lines: Vec<Line<'static>> = KEYS_HELP
        .iter()
        .map(|(k, d)| {
            Line::from(vec![
                sp(format!(" {k:<kw$}  "), bold(theme::BRIGHT)),
                sp(format!("{d} "), faint()),
            ])
        })
        .collect();
    let w = lines.iter().map(Line::width).max().unwrap_or(0) as u16 + 2;
    let h = lines.len() as u16 + 2;
    let w = w.min(area.width);
    let h = h.min(area.height);
    let rect = Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 2,
        w,
        h,
    );
    let block = frame(theme::FRAME_FOCUS).title_top(Line::styled(" keys ", bold(theme::BRIGHT)));
    f.render_widget(Clear, rect);
    let inner = block.inner(rect);
    f.render_widget(block, rect);
    f.render_widget(Paragraph::new(lines), inner);
}

#[cfg(test)]
mod tests;
