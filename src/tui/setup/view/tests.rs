use super::*;
use crate::setup::guided::NeedsYou;
use crate::setup_state::{Ran, SetupState, StepId, StepResult};
use crate::tui::pane::Pane;
use crate::tui::setup::model::{PaneJob, Row, StepView, Then, this_computer_label};
use crate::tui::theme::{self, paint};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use time::OffsetDateTime;
use time::UtcOffset;
use time::format_description::well_known::Rfc3339;

const SCREENS: &str = include_str!("../../../../tests/fixtures/setup-screens.txt");

/// The 34 rows of block `letter` of the mockup file.
fn block(letter: char) -> Vec<String> {
    let mark = format!("=== {letter} ");
    let mut lines = SCREENS.lines();
    lines.find(|l| l.starts_with(&mark)).expect("block");
    lines.take(34).map(str::to_string).collect()
}

fn render(g: &Guided, w: u16, h: u16) -> (Buffer, Option<Rect>) {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    let mut rect = None;
    term.draw(|f| rect = draw(f, g)).unwrap();
    (term.backend().buffer().clone(), rect)
}

fn row(b: &Buffer, y: u16) -> String {
    (0..b.area.width)
        .map(|x| b[(x, y)].symbol().to_string())
        .collect()
}

fn same_as(letter: char, b: &Buffer, skip: &[(u16, u16)]) {
    for (y, want) in block(letter).iter().enumerate() {
        let got = row(b, y as u16);
        // The mockups were drawn with "this Mac"; the bottom line names `this - user/os`, which
        // takes the gap after it.
        let pad = " ".repeat(
            this_computer_label()
                .chars()
                .count()
                .saturating_sub("this Mac".len()),
        );
        let want = &want.replacen(&format!("this Mac{pad}"), this_computer_label(), 1);
        let mut want: Vec<char> = want.chars().collect();
        let mut got: Vec<char> = got.chars().collect();
        for (sx, sy) in skip {
            if *sy as usize == y {
                want[*sx as usize] = '?';
                got[*sx as usize] = '?';
            }
        }
        let (want, got): (String, String) = (want.into_iter().collect(), got.into_iter().collect());
        assert_eq!(got, want, "block {letter}, row {y}");
    }
}

fn at() -> OffsetDateTime {
    OffsetDateTime::parse("2026-12-12T18:04:00Z", &Rfc3339).unwrap()
}

fn state(passed: &[StepId]) -> SetupState {
    let mut s = SetupState::default();
    for id in passed {
        s.steps.insert(*id, StepResult::Passed { at: at() });
    }
    s
}

fn guided(passed: &[StepId]) -> Guided {
    let (mut g, _) = Guided::new(&state(passed), None, Then::OpenBoard, 7878);
    g.tz = UtcOffset::UTC;
    g
}

fn first(n: usize) -> Vec<StepId> {
    StepId::REQUIRED[..n].to_vec()
}

fn pane_state() -> Guided {
    let mut g = guided(&[]);
    g.current = Row::Step(StepId::OshSandboxes);
    g.shown = g.current;
    g.views.insert(
        StepId::OshSandboxes,
        StepView::NeedsYou(NeedsYou::RunOshSetup {
            missing: "openshell".into(),
        }),
    );
    let mut p = Pane::new((78, 23));
    let text = [
        "$ osh setup",
        "MISSING  openshell  (osh setup installs it)",
        "MISSING  container runtime",
        "ok       ssh",
        "ok       tmux",
        "",
        "Install OpenShell now? [y/N] y",
        "==> Installing openshell",
        "==> Pouring openshell bottle",
        "ok       openshell",
        "Install the container runtime now? [y/N] ",
    ]
    .join("\r\n");
    p.parser.process(text.as_bytes());
    g.pane = Some(p);
    g.pane_running = true;
    g.in_pane = true;
    g.tick = 2;
    g
}

#[test]
fn welcome_matches_the_mockup() {
    let g = guided(&[]);
    let (b, rect) = render(&g, 120, 34);
    same_as('a', &b, &[]);
    assert_eq!(rect, None);
}

#[test]
fn osh_setup_pane_matches_the_mockup() {
    let g = pane_state();
    let (b, _) = render(&g, 120, 34);
    // the cursor cell: after "[y/N] " on pane row 10
    same_as('b', &b, &[(38 + 41, 17)]);
}

#[test]
fn claude_token_matches_the_mockup() {
    let mut g = guided(&first(4));
    g.views.insert(
        StepId::ClaudeAgents,
        StepView::NeedsYou(NeedsYou::ClaudeToken { said: None }),
    );
    g.token_focus = true;
    g.token.paste(&"x".repeat(24));
    let (b, _) = render(&g, 120, 34);
    same_as('c', &b, &[]);
}

#[test]
fn connect_your_claude_matches_the_mockup() {
    let mut g = guided(&first(6));
    g.views.insert(
        StepId::ConnectClaude,
        StepView::NeedsYou(NeedsYou::NotConnected { why: None }),
    );
    let (b, _) = render(&g, 120, 34);
    same_as('d', &b, &[]);
}

#[test]
fn failed_on_resume_matches_the_mockup() {
    let mut s = state(&[StepId::OshSandboxes]);
    s.steps.insert(
        StepId::OshMcp,
        StepResult::Failed {
            at: at(),
            error: "osh's MCP server is still off after `osh mcp start`".into(),
            ran: vec![
                Ran {
                    cmd: "osh mcp status".into(),
                    note: "MCP server: off".into(),
                },
                Ran {
                    cmd: "osh mcp start --yes".into(),
                    note: String::new(),
                },
                Ran {
                    cmd: "osh mcp status".into(),
                    note: "MCP server: off".into(),
                },
            ],
        },
    );
    let (mut g, _) = Guided::new(&s, None, Then::OpenBoard, 7878);
    g.tz = UtcOffset::UTC;
    let (b, _) = render(&g, 120, 34);
    same_as('e', &b, &[]);
}

#[test]
fn done_matches_the_mockup() {
    let mut s = state(&StepId::REQUIRED);
    s.steps
        .insert(StepId::ConnectClaude, StepResult::Skipped { at: at() });
    s.steps
        .insert(StepId::Voice, StepResult::Skipped { at: at() });
    let (mut g, _) = Guided::new(&s, None, Then::OpenBoard, 7878);
    g.tz = UtcOffset::UTC;
    assert_eq!(g.shown, Row::Done);
    let (b, _) = render(&g, 120, 34);
    same_as('f', &b, &[]);
}

fn screen(g: &Guided, w: u16, h: u16) -> String {
    let (b, _) = render(g, w, h);
    (0..h).map(|y| row(&b, y)).collect::<Vec<_>>().join("\n")
}

/// Everything it needs to say is on the smallest usual window too.
#[test]
fn voice_control_says_what_it_gets_and_what_it_does() {
    let st = state(&StepId::REQUIRED);
    let (mut g, _) = Guided::new(&st, Some(StepId::Voice), Then::OpenBoard, 7878);
    g.views.insert(
        StepId::Voice,
        StepView::NeedsYou(NeedsYou::SetUpVoice {
            missing: vec![
                "a recording program and the library libgomp (sudo apt-get install -y pulseaudio-utils libgomp1)".into(),
                "whisper.cpp, which turns speech into text (from github.com)".into(),
                "a speech model (190 MB, from huggingface.co)".into(),
            ],
            with: "millhouse voice setup".into(),
        }),
    );
    for (w, h) in [(120, 34), (80, 24)] {
        let t = screen(&g, w, h);
        for want in [
            "ctrl-\\ mutes",
            "on your Claude",
            "190 MB",
            "y set it up",
            "s not now",
            "millhouse voice setup",
        ] {
            assert!(t.contains(want), "{want}\n{t}");
        }
    }
    g.ssh = true;
    let t = screen(&g, 120, 34);
    assert!(t.contains("over ssh"), "{t}");
    g.views
        .insert(StepId::Voice, StepView::Passed { note: None });
    g.current = Row::Done;
    g.shown = Row::Done;
    let t = screen(&g, 80, 24);
    assert!(
        t.contains("Voice control is ready.") && t.contains("just talk"),
        "{t}"
    );
}

fn find(b: &Buffer, needle: &str) -> (u16, u16) {
    for y in 0..b.area.height {
        let r: Vec<String> = (0..b.area.width)
            .map(|x| b[(x, y)].symbol().to_string())
            .collect();
        let line = r.concat();
        if let Some(i) = line.find(needle) {
            let x = line[..i].chars().count() as u16;
            return (x, y);
        }
    }
    panic!("{needle:?} not on screen");
}

#[test]
fn glyph_and_frame_colours() {
    let mut g = guided(&first(1));
    g.views.insert(
        StepId::OshMcp,
        StepView::NeedsYou(NeedsYou::ClaudeToken { said: None }),
    );
    g.views.insert(
        StepId::Attachments,
        StepView::Failed {
            error: "no".into(),
            at: at(),
            ran: vec![],
            earlier: false,
        },
    );
    g.views.insert(StepId::MillhouseServer, StepView::Running);
    g.current = Row::Step(StepId::OshMcp);
    g.shown = g.current;
    let (b, _) = render(&g, 120, 34);
    let fg = |x: u16, y: u16| b[(x, y)].fg;
    assert_eq!(fg(3, 2), paint(theme::DONE), "done glyph");
    assert_eq!(fg(3, 3), paint(theme::NEEDS_YOU), "needs you glyph");
    assert_eq!(fg(3, 4), paint(theme::FAILED), "failed glyph");
    assert_eq!(fg(3, 7), paint(theme::WORKING), "working glyph");
    // the selected row's background
    assert_eq!(b[(10, 3)].bg, paint(theme::SELECTION));
    assert_ne!(b[(10, 2)].bg, paint(theme::SELECTION));
    // frames
    assert_eq!(fg(0, 0), paint(theme::FRAME));
    assert_eq!(fg(34, 0), paint(theme::FRAME_FOCUS));
    // commands in the body
    g.views.insert(
        StepId::ClaudeAgents,
        StepView::NeedsYou(NeedsYou::ClaudeToken { said: None }),
    );
    g.views
        .insert(StepId::OshMcp, StepView::Passed { note: None });
    g.views
        .insert(StepId::Attachments, StepView::Passed { note: None });
    g.current = Row::Step(StepId::ClaudeAgents);
    g.shown = g.current;
    g.token_focus = true;
    let (b, _) = render(&g, 120, 34);
    let (x, y) = find(&b, "claude setup-token");
    assert_eq!(b[(x, y)].fg, paint(theme::CODE));
}

#[test]
fn the_token_is_never_drawn() {
    let mut g = guided(&first(4));
    g.views.insert(
        StepId::ClaudeAgents,
        StepView::NeedsYou(NeedsYou::ClaudeToken { said: None }),
    );
    g.token_focus = true;
    g.token.paste("sk-ant-oat01-SECRET");
    let (b, _) = render(&g, 120, 34);
    for y in 0..34 {
        assert!(!row(&b, y).contains("SECRET"), "row {y}");
        assert!(!row(&b, y).contains("sk-ant-oat01-S"), "row {y}");
    }
    assert!(row(&b, 10).contains(&"•".repeat(19)));
}

#[test]
fn a_narrow_terminal_hides_the_list() {
    let g = guided(&[]);
    let (b, _) = render(&g, 60, 34);
    assert!(!row(&b, 0).contains("╭ setup"));
    assert!(row(&b, 0).contains("welcome to millhouse"));
}

#[test]
fn a_tiny_terminal_shows_one_line() {
    let g = guided(&[]);
    let (b, rect) = render(&g, 30, 8);
    assert!(row(&b, 0).contains("make the window larger"));
    assert_eq!(rect, None);
}

#[test]
fn draw_returns_the_pane_rect() {
    let g = pane_state();
    let (_, rect) = render(&g, 120, 34);
    assert_eq!(rect, Some(Rect::new(38, 7, 78, 23)));
}

#[test]
fn the_help_box_lists_the_keys() {
    let mut g = guided(&[]);
    g.help = true;
    let (b, _) = render(&g, 120, 34);
    let (_, y) = find(&b, "look at another step");
    assert!(row(&b, y).contains("j/k"));
    find(&b, "leave the pane");
}

#[test]
fn install_osh_offers_y_and_draws_its_command_in_the_code_colour() {
    let mut g = guided(&[]);
    g.current = Row::Step(StepId::OshSandboxes);
    g.shown = g.current;
    g.views.insert(
        StepId::OshSandboxes,
        StepView::NeedsYou(NeedsYou::InstallOsh {
            with: "brew install Guilospanck/tap/oh-my-openshell".into(),
        }),
    );
    let (b, _) = render(&g, 120, 34);
    find(&b, "osh is not installed. Setup can install it here:");
    let (x, y) = find(&b, "brew install Guilospanck/tap/oh-my-openshell");
    assert_eq!(b[(x, y)].fg, paint(theme::CODE));
    let (_, y) = find(&b, "install it   r check again");
    assert!(row(&b, y).contains("y install it"), "{}", row(&b, y));
    // the bottom line has the same keys
    let (_, y) = find(&b, "y install it r check again");
    assert_eq!(y, 33);
}

#[test]
fn a_failed_install_says_its_exit_code_and_offers_y_again() {
    let mut g = guided(&[]);
    g.current = Row::Step(StepId::ClaudeCode);
    g.shown = g.current;
    g.views.insert(
        StepId::ClaudeCode,
        StepView::NeedsYou(NeedsYou::InstallClaude {
            with: "curl -fsSL https://claude.ai/install.sh | bash".into(),
        }),
    );
    g.last_exit = Some((PaneJob::InstallClaude, Some(7)));
    let (b, _) = render(&g, 120, 34);
    find(&b, "Claude Code is not installed");
    let (x, y) = find(&b, "the install exited with 7");
    assert_eq!(b[(x, y)].fg, paint(theme::FAILED));
    find(&b, "y try again   r check again");
}

#[test]
fn steps_two_and_three_break_like_the_mockup_bodies() {
    let mut g = guided(&first(1));
    g.current = Row::Step(StepId::OshMcp);
    g.shown = g.current;
    let (b, _) = render(&g, 120, 34);
    let (x, y) = find(&b, "osh's MCP server is how");
    assert!(row(&b, y).contains("Setup starts it  "));
    assert_eq!(find(&b, "(osh mcp start), restarts it"), (x, y + 1));
    assert_eq!(b[(x + 1, y + 1)].fg, paint(theme::CODE), "osh mcp start");
    assert_eq!(find(&b, "and saves its token"), (x, y + 2));
    g.views
        .insert(StepId::OshMcp, StepView::Passed { note: None });
    g.current = Row::Step(StepId::Attachments);
    g.shown = g.current;
    let (b, _) = render(&g, 120, 34);
    let (x, y) = find(&b, "Attachments reach a sandbox");
    assert!(row(&b, y).contains("Setup lets osh  "));
    assert_eq!(
        find(&b, "share ~/.millhouse/shares (osh config"),
        (x, y + 1)
    );
}

#[test]
fn a_step_missing_from_the_views_draws_without_panicking() {
    let mut g = guided(&[]);
    g.current = Row::Step(StepId::OshMcp);
    g.shown = g.current;
    g.views.clear();
    let (b, _) = render(&g, 120, 34);
    find(&b, "osh's MCP server is how");
}

fn token_pane(exit: Option<i32>) -> Guided {
    let mut g = guided(&first(4));
    g.views.insert(
        StepId::ClaudeAgents,
        StepView::NeedsYou(NeedsYou::ClaudeToken { said: None }),
    );
    let mut p = Pane::new((120, 20));
    p.parser
        .process(format!("Your token:\r\nsk-ant-oat01-{}", "A".repeat(95)).as_bytes());
    g.pane = Some(p);
    g.pane_job = Some(PaneJob::SetupToken);
    g.last_exit = Some((PaneJob::SetupToken, exit));
    g.token_focus = exit == Some(0);
    g
}

#[test]
fn the_ended_setup_token_pane_takes_the_whole_width_above_the_field() {
    let g = token_pane(Some(0));
    let (b, rect) = render(&g, 120, 34);
    let rect = rect.expect("no pane");
    assert_eq!((rect.x, rect.y, rect.width), (0, 0, 120));
    // the long token is alone on its row: a drag over it copies only the token
    let (x, y) = find(&b, "sk-ant-oat01-AAAA");
    assert_eq!(x, 0);
    assert_eq!(
        row(&b, y).trim_end(),
        format!("sk-ant-oat01-{}", "A".repeat(95))
    );
    find(&b, " Claude for agents ");
    find(&b, "claude setup-token ended");
    find(&b, "Select the token above with the mouse");
    find(&b, "paste only (typing is off)");
    assert!(!row(&b, 33).contains("exited"));
}

#[test]
fn a_failed_setup_token_says_its_exit_code() {
    let g = token_pane(Some(1));
    let (b, _) = render(&g, 120, 34);
    let (x, y) = find(&b, "claude setup-token exited with 1; y runs it again");
    assert_eq!(b[(x, y)].fg, paint(theme::FAILED));
    find(&b, "y run claude setup-token");
}

#[test]
fn the_bottom_line_names_this_computer() {
    let (b, _) = render(&guided(&[]), 120, 34);
    assert!(row(&b, 33).contains(this_computer_label()));
}

#[test]
fn while_an_install_runs_the_step_says_what_it_runs() {
    let mut g = guided(&first(3));
    g.views.insert(
        StepId::ClaudeCode,
        StepView::NeedsYou(NeedsYou::InstallClaude {
            with: "curl -fsSL https://claude.ai/install.sh | bash".into(),
        }),
    );
    g.pane = Some(Pane::new((78, 10)));
    g.pane_job = Some(PaneJob::InstallClaude);
    g.pane_running = true;
    g.in_pane = true;
    let (b, rect) = render(&g, 120, 34);
    assert!(rect.is_some());
    find(&b, "Installing Claude Code in the pane below:");
    let (x, y) = find(&b, "curl -fsSL https://claude.ai/install.sh | bash");
    assert_eq!(b[(x, y)].fg, paint(theme::CODE));
    find(&b, "╭ Claude Code install ");
    find(&b, "keys go to Claude Code install");
}

#[test]
fn an_old_osh_says_its_version_the_command_the_path_and_the_caveat() {
    let mut g = guided(&[]);
    g.current = Row::Step(StepId::OshSandboxes);
    g.shown = g.current;
    g.views.insert(
        StepId::OshSandboxes,
        StepView::NeedsYou(NeedsYou::UpgradeOsh {
            found: "0.6.0".into(),
            needed: "0.9.0".into(),
            path: "/home/a/.cargo/bin/osh".into(),
            with: "curl -fsSL https://example.test/install.sh | sh".into(),
            caveat: Some("the install script writes /home/a/.local/bin/osh".into()),
        }),
    );
    let (b, _) = render(&g, 120, 34);
    find(&b, "osh 0.6.0 is older than millhouse needs (0.9.0)");
    let (x, y) = find(&b, "curl -fsSL https://example.test/install.sh | sh");
    assert_eq!(b[(x, y)].fg, paint(theme::CODE));
    find(&b, "/home/a/.cargo/bin/osh");
    find(&b, "the install script writes /home/a/.local/bin/osh");
    let (_, y) = find(&b, "upgrade it   r check again");
    assert!(row(&b, y).contains("y upgrade it"), "{}", row(&b, y));
}

#[test]
fn an_older_server_and_another_program_on_the_port_are_said_with_their_keys() {
    let mut g = guided(&[]);
    g.current = Row::Step(StepId::MillhouseServer);
    g.shown = g.current;
    g.views.insert(
        StepId::MillhouseServer,
        StepView::NeedsYou(NeedsYou::OldServer {
            port: 7878,
            pid: Some(4242),
        }),
    );
    let (b, _) = render(&g, 120, 34);
    find(
        &b,
        "an older millhouse server (pid 4242) is still running on port 7878",
    );
    find(&b, "y stop it and start the new one");
    g.views.insert(
        StepId::MillhouseServer,
        StepView::NeedsYou(NeedsYou::PortTaken {
            text: "port 7878 is held by nginx (pid 900), not by millhouse".into(),
        }),
    );
    let (b, _) = render(&g, 120, 34);
    find(&b, "port 7878 is held by nginx (pid 900), not by millhouse");
    find(&b, "then r check again");
}

#[test]
fn the_token_hint_offers_enter_only_once_a_token_is_pasted() {
    let mut g = guided(&first(4));
    g.views.insert(
        StepId::ClaudeAgents,
        StepView::NeedsYou(NeedsYou::ClaudeToken { said: None }),
    );
    g.token_focus = true;
    let all = |b: &Buffer| (0..b.area.height).map(|y| row(b, y)).collect::<String>();
    let (b, _) = render(&g, 120, 34);
    assert!(!all(&b).contains("enter stores"));
    assert!(!g.hint().1.iter().any(|(k, _)| *k == "enter"));
    g.token.paste("sk-ant-oat01-abc");
    let (b, _) = render(&g, 120, 34);
    assert!(all(&b).contains("enter stores"));
    assert!(g.hint().1.iter().any(|(k, _)| *k == "enter"));
}

#[test]
fn the_token_steps_wrap_instead_of_being_cut() {
    let mut g = guided(&first(4));
    g.views.insert(
        StepId::ClaudeAgents,
        StepView::NeedsYou(NeedsYou::ClaudeToken { said: None }),
    );
    for w in [60u16, 80] {
        let (b, _) = render(&g, w, 30);
        let all: String = (0..30).map(|y| row(&b, y)).collect::<Vec<_>>().join("\n");
        for last in ["prints a link)", "sk-ant-oat01-)"] {
            assert!(all.contains(last), "{w}: {last}\n{all}");
        }
    }
}

#[test]
fn hand_broken_step_text_flows_when_the_screen_is_narrow() {
    let mut g = guided(&first(1));
    g.current = Row::Step(StepId::OshMcp);
    g.shown = g.current;
    let (b, _) = render(&g, 60, 22);
    let t: String = (0..22).map(|y| row(&b, y)).collect::<Vec<_>>().join("\n");
    // no line is left short before the next begins
    assert!(!t.contains("Setup starts it  "), "{t}");
    assert!(t.contains("osh-token (mode 600)."), "{t}");
}

#[test]
fn the_which_line_continuation_wraps_at_60_columns() {
    let mut g = guided(&first(1));
    g.current = Row::Step(StepId::ConnectClaude);
    g.shown = g.current;
    g.views.insert(
        StepId::ConnectClaude,
        StepView::NeedsYou(NeedsYou::NotConnected { why: None }),
    );
    let (b, _) = render(&g, 60, 24);
    let t: String = (0..24).map(|y| row(&b, y)).collect::<Vec<_>>().join("\n");
    assert!(t.contains("never the token itself."), "{t}");
}

#[test]
fn welcome_and_done_keep_their_last_line_and_words_at_60_columns() {
    let mut w = guided(&first(2));
    w.shown = Row::Welcome;
    let (b, _) = render(&w, 60, 24);
    let t: String = (0..24).map(|y| row(&b, y)).collect::<Vec<_>>().join("\n");
    assert!(t.contains("press enter to start"), "{t}");
    let mut d = guided(&StepId::REQUIRED);
    d.shown = Row::Done;
    d.current = Row::Done;
    let (b, _) = render(&d, 60, 24);
    let t: String = (0..24).map(|y| row(&b, y)).collect::<Vec<_>>().join("\n");
    assert!(t.contains("or one you have)"), "{t}");
    assert!(t.contains("press enter to open the board"), "{t}");
}

#[test]
fn the_token_step_says_what_the_pre_check_found() {
    use crate::setup::guided::TokenSaid;
    let mut g = guided(&first(4));
    g.views.insert(
        StepId::ClaudeAgents,
        StepView::NeedsYou(NeedsYou::ClaudeToken {
            said: Some(TokenSaid::Refused(
                "this token was refused by Claude: 401".into(),
            )),
        }),
    );
    let (b, _) = render(&g, 120, 34);
    let t: String = (0..34).map(|y| row(&b, y)).collect::<Vec<_>>().join("\n");
    assert!(
        t.contains("this token was refused by Claude: 401 · nothing stored"),
        "{t}"
    );
    assert!(t.contains("run claude setup-token"), "{t}");
    g.views.insert(
        StepId::ClaudeAgents,
        StepView::NeedsYou(NeedsYou::ClaudeToken {
            said: Some(TokenSaid::Unchecked(
                "could not check the token: offline".into(),
            )),
        }),
    );
    g.pending = Some({
        let mut m = crate::tui::token_box::Masked::default();
        m.paste("sk-ant-oat01-abc");
        m.take()
    });
    let (b, _) = render(&g, 120, 34);
    let t: String = (0..34).map(|y| row(&b, y)).collect::<Vec<_>>().join("\n");
    assert!(t.contains("y stores it anyway"), "{t}");
    assert!(t.contains("store it anyway"), "{t}");
    assert!(!t.contains("sk-ant-oat01-abc"), "the token is on screen");
}
