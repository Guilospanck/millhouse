use super::*;
use crate::setup::guided::{NeedsYou, Outcome, Report};
use crate::setup_state::{Ran, SetupState, StepId, StepResult};
use crate::tui::pane::{Frame, Pane, PaneEv};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use time::OffsetDateTime;

const NOW: OffsetDateTime = OffsetDateTime::UNIX_EPOCH;

fn key(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
}
fn code(c: KeyCode) -> KeyEvent {
    KeyEvent::new(c, KeyModifiers::NONE)
}
fn passed() -> StepResult {
    StepResult::Passed { at: NOW }
}
fn state(steps: &[(StepId, StepResult)]) -> SetupState {
    let mut s = SetupState::default();
    for (id, r) in steps {
        s.steps.insert(*id, r.clone());
    }
    s
}
fn fresh() -> Guided {
    Guided::new(&SetupState::default(), None, Then::OpenBoard, 7878).0
}
fn rep(outcome: Outcome) -> Report {
    Report {
        outcome,
        ran: Vec::new(),
    }
}
fn needs_setup() -> Outcome {
    Outcome::NeedsYou(NeedsYou::RunOshSetup {
        missing: "openshell".into(),
    })
}
fn with_pane(g: &mut Guided, conn: u64) -> tokio::sync::mpsc::Receiver<Frame> {
    let mut p = Pane::new((80, 24));
    let (tx, rx) = tokio::sync::mpsc::channel(16);
    p.set_input(tx);
    p.begin(conn);
    g.pane = Some(p);
    rx
}
fn on_token_step() -> Guided {
    let st = state(&[
        (StepId::OshSandboxes, passed()),
        (StepId::OshMcp, passed()),
        (StepId::Attachments, passed()),
        (StepId::ClaudeCode, passed()),
    ]);
    let mut g = Guided::new(&st, None, Then::OpenBoard, 7878).0;
    g.report(
        StepId::ClaudeAgents,
        Job::Act,
        rep(Outcome::NeedsYou(NeedsYou::ClaudeToken { said: None })),
        NOW,
    );
    // the field waits for `y` (claude setup-token) or `enter` (a token the owner has)
    assert!(!g.token_focus);
    assert!(g.key(code(KeyCode::Enter), NOW).is_empty());
    assert!(g.token_focus);
    g
}

#[test]
fn a_fresh_state_starts_on_welcome_and_enter_goes_to_step_one() {
    let (mut g, fx) = Guided::new(&SetupState::default(), None, Then::OpenBoard, 7878);
    assert!(fx.is_empty());
    assert_eq!(g.current, Row::Welcome);
    assert_eq!(g.shown, Row::Welcome);
    let fx = g.key(code(KeyCode::Enter), NOW);
    assert!(fx.is_empty());
    assert_eq!(g.current, Row::Step(StepId::OshSandboxes));
    assert_eq!(g.shown, Row::Step(StepId::OshSandboxes));
}

#[test]
fn passed_steps_are_reverified_on_start() {
    let st = state(&[(StepId::OshSandboxes, passed()), (StepId::OshMcp, passed())]);
    let (g, fx) = Guided::new(&st, None, Then::OpenBoard, 7878);
    assert!(matches!(
        fx[0],
        Effect::Run(StepId::OshSandboxes, Job::Verify)
    ));
    assert!(matches!(fx[1], Effect::Run(StepId::OshMcp, Job::Verify)));
    assert_eq!(fx.len(), 2);
    assert_eq!(g.current, Row::Step(StepId::Attachments));
}

#[test]
fn a_step_that_no_longer_holds_goes_back_to_not_yet() {
    let st = state(&[(StepId::OshSandboxes, passed()), (StepId::OshMcp, passed())]);
    let mut g = Guided::new(&st, None, Then::OpenBoard, 7878).0;
    let fx = g.report(
        StepId::OshMcp,
        Job::Verify,
        rep(Outcome::Failed(String::new())),
        NOW,
    );
    assert_eq!(g.views[&StepId::OshMcp], StepView::NotYet);
    assert!(matches!(fx[..], [Effect::Record(StepId::OshMcp, None)]));
    assert_eq!(g.current, Row::Step(StepId::OshMcp));
    assert_eq!(g.shown, Row::Step(StepId::OshMcp));
}

#[test]
fn a_step_whose_check_now_fails_shows_failed_and_goes_back() {
    let st = state(&[(StepId::OshSandboxes, passed()), (StepId::OshMcp, passed())]);
    let mut g = Guided::new(&st, None, Then::OpenBoard, 7878).0;
    assert_eq!(g.current, Row::Step(StepId::Attachments));
    let fx = g.report(
        StepId::OshSandboxes,
        Job::Verify,
        rep(Outcome::Failed("osh doctor: exit 3".into())),
        NOW,
    );
    assert!(matches!(
        &g.views[&StepId::OshSandboxes],
        StepView::Failed { error, earlier: false, .. } if error == "osh doctor: exit 3"
    ));
    // The check itself errored: the Passed record stays.
    assert!(
        fx.iter().all(|e| !matches!(e, Effect::Record(..))),
        "{fx:?}"
    );
    assert_eq!(g.current, Row::Step(StepId::OshSandboxes));
    assert_eq!(g.shown, Row::Step(StepId::OshSandboxes));
}

#[test]
fn a_missing_step_reads_as_not_yet() {
    let mut g = fresh();
    g.views.remove(&StepId::OshMcp);
    assert_eq!(*g.view(StepId::OshMcp), StepView::NotYet);
}

#[test]
fn a_failure_last_time_starts_there_and_r_tries_again() {
    let st = state(&[
        (StepId::OshSandboxes, passed()),
        (
            StepId::OshMcp,
            StepResult::Failed {
                at: NOW,
                error: "boom".into(),
                ran: vec![Ran {
                    cmd: "osh mcp start".into(),
                    note: "x".into(),
                }],
            },
        ),
    ]);
    let (mut g, _) = Guided::new(&st, None, Then::OpenBoard, 7878);
    assert!(matches!(
        &g.views[&StepId::OshMcp],
        StepView::Failed { earlier: true, error, .. } if error == "boom"
    ));
    assert_eq!(g.current, Row::Step(StepId::OshMcp));
    let fx = g.key(key('r'), NOW);
    assert!(matches!(fx[..], [Effect::Run(StepId::OshMcp, Job::Act)]));
}

#[test]
fn act_wanting_osh_setup_starts_the_pane() {
    let mut g = fresh();
    g.key(code(KeyCode::Enter), NOW);
    let fx = g.key(code(KeyCode::Enter), NOW);
    assert!(matches!(
        fx[..],
        [Effect::Run(StepId::OshSandboxes, Job::Act)]
    ));
    let fx = g.report(StepId::OshSandboxes, Job::Act, rep(needs_setup()), NOW);
    assert!(matches!(fx[..], [Effect::RunPane(PaneJob::OshSetup)]));
    assert!(g.pane_running);
}

#[test]
fn pane_exit_rechecks_with_doctor() {
    let mut g = fresh();
    with_pane(&mut g, 5);
    g.pane_running = true;
    g.in_pane = true;
    assert!(g.pane_event(9, PaneEv::Exit(Some(0))).is_empty());
    assert!(g.pane_running);
    let fx = g.pane_event(5, PaneEv::Exit(Some(0)));
    assert!(matches!(
        fx[..],
        [Effect::Run(StepId::OshSandboxes, Job::AfterPane)]
    ));
    assert!(!g.pane_running && !g.in_pane);
    // checking: enter does not start a second pane before osh doctor answers
    assert_eq!(g.views[&StepId::OshSandboxes], StepView::Running);
    g.current = Row::Step(StepId::OshSandboxes);
    g.shown = g.current;
    assert!(g.key(code(KeyCode::Enter), NOW).is_empty());
    assert!(!g.pane_running);
}

#[test]
fn ctrl_bracket_leaves_the_pane_and_other_keys_go_in() {
    let mut g = fresh();
    let mut rx = with_pane(&mut g, 1);
    g.pane_running = true;
    g.in_pane = true;
    assert!(g.key(key('q'), NOW).is_empty());
    assert!(g.in_pane);
    let mut got = Vec::new();
    while let Ok(f) = rx.try_recv() {
        got.push(f);
    }
    assert!(got.contains(&Frame::Bytes(b"q".to_vec())));
    g.key(
        KeyEvent::new(KeyCode::Char(']'), KeyModifiers::CONTROL),
        NOW,
    );
    assert!(!g.in_pane);
    g.in_pane = true;
    g.key(key('\u{1d}'), NOW);
    assert!(!g.in_pane);
}

#[test]
fn q_while_the_pane_runs_asks_again() {
    let mut g = fresh();
    g.pane_running = true;
    assert!(g.key(key('q'), NOW).is_empty());
    assert!(g.quit_armed);
    assert!(g.flash.as_deref().unwrap().contains("q again stops it"));
    assert!(matches!(g.key(key('q'), NOW)[..], [Effect::Quit]));
}

#[test]
fn the_token_field_takes_only_a_paste() {
    let mut g = on_token_step();
    g.key(key('a'), NOW);
    assert_eq!(g.token.len(), 0);
    g.paste(&"x".repeat(24));
    assert_eq!(g.token.len(), 24);
    assert!(g.key(key('q'), NOW).is_empty());
}

#[test]
fn a_token_of_the_wrong_shape_is_refused() {
    let mut g = on_token_step();
    let fx = g.key(code(KeyCode::Enter), NOW);
    assert!(fx.is_empty());
    assert_eq!(g.flash.as_deref(), Some("paste the token first"));
    for bad in [
        "not-a-token",
        "sk-ant-oat01-",
        "sk-ant-oat01-abc.def",
        "sk-ant-oat01-abcmillhouse·server",
    ] {
        g.paste(bad);
        assert!(g.key(code(KeyCode::Enter), NOW).is_empty(), "{bad}");
        assert_eq!(g.flash.as_deref(), Some(BAD_TOKEN), "{bad}");
        // the field stays open for a better paste
        assert!(g.token_focus);
    }
    assert_ne!(g.views[&StepId::ClaudeAgents], StepView::Running);
    // a good, padded token is trimmed
    let mut g = on_token_step();
    g.paste("  sk-ant-oat01-abc \n");
    let fx = g.key(code(KeyCode::Enter), NOW);
    match &fx[..] {
        [Effect::StoreToken(s, false)] => assert_eq!(s.expose(), "sk-ant-oat01-abc"),
        other => panic!("{other:?}"),
    }
    // a blank paste counts as empty
    let mut g = on_token_step();
    g.paste("   ");
    assert!(g.key(code(KeyCode::Enter), NOW).is_empty());
    assert_eq!(g.flash.as_deref(), Some("paste the token first"));
}

#[test]
fn a_token_copied_across_two_framed_rows_is_pasted_whole() {
    let mut g = on_token_step();
    // what a drag over a wrapped token in a framed pane copies
    g.paste("sk-ant-oat01-AAAA_bb-12   │ │\n│ │ CCCC-dd_99  ");
    let fx = g.key(code(KeyCode::Enter), NOW);
    match &fx[..] {
        [Effect::StoreToken(s, false)] => {
            assert_eq!(s.expose(), "sk-ant-oat01-AAAA_bb-12CCCC-dd_99")
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_failed_setup_token_run_does_not_open_the_field() {
    let mut g = on_token_step();
    g.key(code(KeyCode::Esc), NOW);
    assert!(!g.token_focus);
    g.key(key('y'), NOW);
    with_pane(&mut g, 8);
    assert!(g.pane_event(8, PaneEv::Exit(Some(1))).is_empty());
    assert!(!g.token_focus);
    assert_eq!(g.last_exit, Some((PaneJob::SetupToken, Some(1))));
    // y runs it again
    assert!(matches!(
        g.key(key('y'), NOW)[..],
        [Effect::RunPane(PaneJob::SetupToken)]
    ));
}

#[test]
fn store_token_effect_debug_shows_no_token() {
    let mut g = on_token_step();
    g.paste("sk-ant-oat01-supersecretvalue");
    let fx = g.key(code(KeyCode::Enter), NOW);
    let shown = format!("{fx:?}");
    assert!(shown.contains("StoreToken"));
    assert!(!shown.contains("supersecret"));
}

#[test]
fn s_skips_only_the_optional_steps() {
    let mut g = fresh();
    g.key(code(KeyCode::Enter), NOW);
    assert!(g.key(key('s'), NOW).is_empty());
    assert_eq!(g.current, Row::Step(StepId::OshSandboxes));
    let st = state(&StepId::REQUIRED.map(|s| (s, passed())));
    let (mut g, _) = Guided::new(&st, None, Then::OpenBoard, 7878);
    assert_eq!(g.current, Row::Step(StepId::ConnectClaude));
    let at = OffsetDateTime::from_unix_timestamp(1_800_000_000).unwrap();
    let fx = g.key(key('s'), at);
    // voice control follows, and is checked by itself
    assert!(matches!(
        fx[..],
        [Effect::Record(
            StepId::ConnectClaude,
            Some(StepResult::Skipped { at: t })
        ), Effect::Run(StepId::Voice, Job::Act)] if t == at
    ));
    assert_eq!(g.current, Row::Step(StepId::Voice));
    g.report(StepId::Voice, Job::Act, rep(lacks_voice()), NOW);
    let fx = g.key(key('s'), at);
    assert!(matches!(
        fx[..],
        [Effect::Record(
            StepId::Voice,
            Some(StepResult::Skipped { .. })
        )]
    ));
    assert_eq!(g.current, Row::Done);
    // the skipped step on show is taken up again with enter
    g.key(key('k'), NOW);
    assert_eq!(g.shown, Row::Step(StepId::Voice));
    assert_eq!(keys(&g)[0], ("enter", "set it up"));
    let fx = g.key(code(KeyCode::Enter), NOW);
    assert!(matches!(fx[..], [Effect::Run(StepId::Voice, Job::Act)]));
    assert_eq!(g.current, Row::Step(StepId::Voice));
}

fn lacks_voice() -> Outcome {
    Outcome::NeedsYou(NeedsYou::SetUpVoice {
        missing: vec!["a speech model".into()],
        with: "millhouse voice setup".into(),
    })
}

/// After an upgrade only voice control is on offer: nothing that works is checked again, and
/// a skip goes straight to the board.
#[test]
fn voice_control_on_offer_leaves_the_rest_alone() {
    let st = state(&StepId::REQUIRED.map(|s| (s, passed())));
    let offer = || {
        let (mut g, fx) = Guided::new(&st, Some(StepId::Voice), Then::OpenBoard, 7878);
        assert!(matches!(fx[..], [Effect::Run(StepId::Voice, Job::Act)]));
        g.report(StepId::Voice, Job::Act, rep(lacks_voice()), NOW);
        g
    };
    for k in [KeyCode::Char('s'), KeyCode::Char('q'), KeyCode::Esc] {
        let mut g = offer();
        assert_eq!(keys(&g)[1], ("s", "not now, open the board"));
        assert!(matches!(
            g.key(code(k), NOW)[..],
            [
                Effect::Record(StepId::Voice, Some(StepResult::Skipped { .. })),
                Effect::Finish
            ]
        ));
    }
    let mut g = offer();
    assert!(matches!(
        g.key(key('y'), NOW)[..],
        [Effect::RunPane(PaneJob::SetUpVoice)]
    ));
    g.pane_running = false;
    g.report(
        StepId::Voice,
        Job::AfterInstall,
        rep(Outcome::Passed { note: None }),
        NOW,
    );
    assert_eq!(g.current, Row::Done);
}

#[test]
fn j_k_only_look_and_enter_returns_to_the_current_step() {
    let mut g = fresh();
    g.key(code(KeyCode::Enter), NOW);
    g.key(key('j'), NOW);
    g.key(code(KeyCode::Down), NOW);
    assert_eq!(g.shown, Row::Step(StepId::Attachments));
    assert_eq!(g.current, Row::Step(StepId::OshSandboxes));
    g.key(key('k'), NOW);
    assert_eq!(g.shown, Row::Step(StepId::OshMcp));
    let fx = g.key(code(KeyCode::Enter), NOW);
    assert!(fx.is_empty());
    assert_eq!(g.shown, g.current);
    g.key(key('j'), NOW);
    g.key(code(KeyCode::Esc), NOW);
    assert_eq!(g.shown, g.current);
}

fn keys(g: &Guided) -> Vec<(&'static str, &'static str)> {
    g.hint().1
}

#[test]
fn hints_follow_the_screen() {
    let g = fresh();
    assert_eq!(
        keys(&g),
        [
            ("j/k", "step"),
            ("enter", "start"),
            ("q", "quit"),
            ("?", "keys")
        ]
    );
    let mut g = on_token_step();
    assert_eq!(keys(&g), [("esc", "back")]);
    g.token.paste("sk-ant-oat01-abc");
    assert_eq!(
        keys(&g),
        [("enter", "store"), ("backspace", "clear"), ("esc", "back")]
    );
    let st = state(&StepId::REQUIRED.map(|s| (s, passed())));
    let mut g = Guided::new(&st, None, Then::OpenBoard, 7878).0;
    assert_eq!(
        keys(&g),
        [
            ("enter", "connect"),
            ("s", "skip, do it later"),
            ("esc", "back"),
            ("q", "quit")
        ]
    );
    g.key(key('s'), NOW);
    let fx = g.report(StepId::Voice, Job::Act, rep(lacks_voice()), NOW);
    assert_eq!(
        keys(&g),
        [
            ("y", "set it up"),
            ("s", "skip, do it later"),
            ("r", "check again"),
            ("q", "quit")
        ],
        "{fx:?}"
    );
    g.key(key('s'), NOW);
    assert_eq!(keys(&g), [("enter", "open the board"), ("q", "quit")]);
    g.then = Then::Continue;
    assert_eq!(keys(&g), [("enter", "continue"), ("q", "quit")]);
    let st = state(&[(
        StepId::OshSandboxes,
        StepResult::Failed {
            at: NOW,
            error: "e".into(),
            ran: vec![],
        },
    )]);
    let g = Guided::new(&st, None, Then::OpenBoard, 7878).0;
    assert_eq!(
        keys(&g),
        [
            ("r", "try again"),
            ("j/k", "step"),
            ("q", "quit"),
            ("?", "keys")
        ]
    );
    let mut g = fresh();
    g.pane_running = true;
    g.in_pane = true;
    let (left, k) = g.hint();
    assert!(left[0].starts_with("keys go to osh setup"));
    assert_eq!(k, [("ctrl-]", "leave the pane")]);
}

#[test]
fn r_and_s_while_osh_setup_runs_start_nothing() {
    let mut g = fresh();
    g.key(code(KeyCode::Enter), NOW);
    g.key(code(KeyCode::Enter), NOW);
    let fx = g.report(StepId::OshSandboxes, Job::Act, rep(needs_setup()), NOW);
    assert!(matches!(fx[..], [Effect::RunPane(PaneJob::OshSetup)]));
    // The owner leaves the pane; osh setup still runs.
    g.key(
        KeyEvent::new(KeyCode::Char(']'), KeyModifiers::CONTROL),
        NOW,
    );
    assert!(!g.in_pane && g.pane_running);
    assert!(g.key(key('r'), NOW).is_empty());
    assert!(g.flash.as_deref().unwrap().contains("still running"));
    assert!(g.key(key('s'), NOW).is_empty());
    assert!(g.pane_running);
    // Enter goes back into the running pane, without a second one.
    assert!(g.key(code(KeyCode::Enter), NOW).is_empty());
    assert!(g.in_pane);
}

#[test]
fn an_act_report_while_the_pane_runs_starts_no_second_pane() {
    let mut g = fresh();
    g.current = Row::Step(StepId::OshSandboxes);
    g.shown = g.current;
    g.pane_running = true;
    let fx = g.report(StepId::OshSandboxes, Job::Act, rep(needs_setup()), NOW);
    assert!(fx.is_empty(), "{fx:?}");
}

#[test]
fn a_server_not_running_now_keeps_its_record() {
    let st = state(&StepId::REQUIRED.map(|s| (s, passed())));
    let mut g = Guided::new(&st, None, Then::OpenBoard, 7878).0;
    let fx = g.report(
        StepId::MillhouseServer,
        Job::Verify,
        rep(Outcome::Failed(String::new())),
        NOW,
    );
    assert!(fx.is_empty(), "{fx:?}");
    // The screen still shows it to do.
    assert_eq!(g.views[&StepId::MillhouseServer], StepView::NotYet);
    assert_eq!(g.current, Row::Step(StepId::MillhouseServer));
}

#[test]
fn the_optional_step_keeps_its_record_when_its_check_failed() {
    let mut steps: Vec<(StepId, StepResult)> =
        StepId::REQUIRED.iter().map(|s| (*s, passed())).collect();
    steps.push((StepId::ConnectClaude, passed()));
    let st = state(&steps);
    let mut g = Guided::new(&st, None, Then::OpenBoard, 7878).0;
    let fx = g.report(
        StepId::ConnectClaude,
        Job::Verify,
        rep(Outcome::NeedsYou(NeedsYou::NotConnected {
            why: Some("claude did not answer in 8 s".into()),
        })),
        NOW,
    );
    assert!(fx.is_empty(), "{fx:?}");
    // Not registered (the check worked) does drop it.
    let fx = g.report(
        StepId::ConnectClaude,
        Job::Verify,
        rep(Outcome::NeedsYou(NeedsYou::NotConnected { why: None })),
        NOW,
    );
    assert!(matches!(
        fx[..],
        [Effect::Record(StepId::ConnectClaude, None)]
    ));
}

#[test]
fn the_offset_read_at_start_wins() {
    let two = UtcOffset::from_hms(2, 0, 0).unwrap();
    let three = UtcOffset::from_hms(3, 0, 0).unwrap();
    assert_eq!(local_offset(Some(two), || Some(three)), two);
    assert_eq!(local_offset(None, || Some(three)), three);
    assert_eq!(local_offset(None, || None), UtcOffset::UTC);
}

fn install_osh() -> Outcome {
    Outcome::NeedsYou(NeedsYou::InstallOsh {
        with: "brew install x".into(),
    })
}

/// Step one, after its check found no osh.
fn on_install_osh() -> Guided {
    let mut g = fresh();
    g.key(code(KeyCode::Enter), NOW);
    g.key(code(KeyCode::Enter), NOW);
    let fx = g.report(StepId::OshSandboxes, Job::Act, rep(install_osh()), NOW);
    // nothing runs before the owner's `y`
    assert!(fx.is_empty());
    assert!(!g.pane_running);
    g
}

#[test]
fn y_installs_osh_in_the_pane_then_osh_setup_follows() {
    let mut g = on_install_osh();
    let (_, keys) = g.hint();
    assert_eq!(keys[..2], [("y", "install it"), ("r", "check again")]);
    let fx = g.key(key('y'), NOW);
    assert!(matches!(fx[..], [Effect::RunPane(PaneJob::InstallOsh)]));
    assert!(g.pane_running && g.in_pane);
    assert_eq!(g.pane_job, Some(PaneJob::InstallOsh));
    assert!(g.hint().0[0].starts_with("keys go to osh install"));
    assert!(g.hint().0.contains(&this_computer_label().to_string()));
    with_pane(&mut g, 9);
    let fx = g.pane_event(9, PaneEv::Exit(Some(0)));
    assert!(matches!(
        fx[..],
        [Effect::Run(StepId::OshSandboxes, Job::AfterInstall)]
    ));
    assert_eq!(g.last_exit, Some((PaneJob::InstallOsh, Some(0))));
    assert_eq!(*g.view(StepId::OshSandboxes), StepView::Running);
    // osh is there now and wants its setup: it starts at once, in the same pane
    let fx = g.report(
        StepId::OshSandboxes,
        Job::AfterInstall,
        rep(needs_setup()),
        NOW,
    );
    assert!(matches!(fx[..], [Effect::RunPane(PaneJob::OshSetup)]));
    assert_eq!(g.pane_job, Some(PaneJob::OshSetup));
    with_pane(&mut g, 10);
    let fx = g.pane_event(10, PaneEv::Exit(Some(0)));
    assert!(matches!(
        fx[..],
        [Effect::Run(StepId::OshSandboxes, Job::AfterPane)]
    ));
}

#[test]
fn a_failed_install_keeps_y_and_r() {
    let mut g = on_install_osh();
    g.key(key('y'), NOW);
    with_pane(&mut g, 4);
    g.pane_event(4, PaneEv::Exit(Some(3)));
    assert_eq!(g.last_exit, Some((PaneJob::InstallOsh, Some(3))));
    let fx = g.report(
        StepId::OshSandboxes,
        Job::AfterInstall,
        rep(install_osh()),
        NOW,
    );
    assert!(fx.is_empty(), "nothing recorded: {fx:?}");
    assert!(matches!(
        g.view(StepId::OshSandboxes),
        StepView::NeedsYou(NeedsYou::InstallOsh { .. })
    ));
    let fx = g.key(key('r'), NOW);
    assert!(matches!(
        fx[..],
        [Effect::Run(StepId::OshSandboxes, Job::Act)]
    ));
    g.report(StepId::OshSandboxes, Job::Act, rep(install_osh()), NOW);
    let fx = g.key(key('y'), NOW);
    assert!(matches!(fx[..], [Effect::RunPane(PaneJob::InstallOsh)]));
    assert_eq!(g.last_exit, None);
}

#[test]
fn y_while_the_pane_runs_starts_nothing() {
    let mut g = on_install_osh();
    g.key(key('y'), NOW);
    g.key(
        KeyEvent::new(KeyCode::Char(']'), KeyModifiers::CONTROL),
        NOW,
    );
    assert!(!g.in_pane && g.pane_running);
    assert!(g.key(key('y'), NOW).is_empty());
    assert_eq!(
        g.flash.as_deref(),
        Some("osh install is still running: enter goes back to it")
    );
    // enter goes back into it
    assert!(g.key(code(KeyCode::Enter), NOW).is_empty());
    assert!(g.in_pane);
}

#[test]
fn y_on_a_step_with_nothing_to_install_does_nothing() {
    let mut g = fresh();
    assert!(g.key(key('y'), NOW).is_empty());
    g.key(code(KeyCode::Enter), NOW);
    assert!(g.key(key('y'), NOW).is_empty());
    assert!(!g.pane_running);
}

#[test]
fn y_installs_claude_code_and_its_check_passes_the_step() {
    let st = state(&[
        (StepId::OshSandboxes, passed()),
        (StepId::OshMcp, passed()),
        (StepId::Attachments, passed()),
    ]);
    let mut g = Guided::new(&st, None, Then::OpenBoard, 7878).0;
    assert_eq!(g.current, Row::Step(StepId::ClaudeCode));
    let fx = g.key(code(KeyCode::Enter), NOW);
    assert!(matches!(
        fx[..],
        [Effect::Run(StepId::ClaudeCode, Job::Act)]
    ));
    g.report(
        StepId::ClaudeCode,
        Job::Act,
        rep(Outcome::NeedsYou(NeedsYou::InstallClaude {
            with: "curl x | bash".into(),
        })),
        NOW,
    );
    let fx = g.key(key('y'), NOW);
    assert!(matches!(fx[..], [Effect::RunPane(PaneJob::InstallClaude)]));
    with_pane(&mut g, 2);
    let fx = g.pane_event(2, PaneEv::Exit(Some(0)));
    assert!(matches!(
        fx[..],
        [Effect::Run(StepId::ClaudeCode, Job::AfterInstall)]
    ));
    let fx = g.report(
        StepId::ClaudeCode,
        Job::AfterInstall,
        rep(Outcome::Passed { note: None }),
        NOW,
    );
    assert!(matches!(
        fx[..],
        [Effect::Record(
            StepId::ClaudeCode,
            Some(StepResult::Passed { .. })
        )]
    ));
    assert_eq!(g.current, Row::Step(StepId::ClaudeAgents));
}

#[test]
fn y_runs_claude_setup_token_and_its_end_opens_the_field() {
    let st = state(&[
        (StepId::OshSandboxes, passed()),
        (StepId::OshMcp, passed()),
        (StepId::Attachments, passed()),
        (StepId::ClaudeCode, passed()),
    ]);
    let mut g = Guided::new(&st, None, Then::OpenBoard, 7878).0;
    g.report(
        StepId::ClaudeAgents,
        Job::Act,
        rep(Outcome::NeedsYou(NeedsYou::ClaudeToken { said: None })),
        NOW,
    );
    let (_, keys) = g.hint();
    assert_eq!(
        keys[..2],
        [
            ("y", "run claude setup-token"),
            ("enter", "paste the token")
        ]
    );
    let fx = g.key(key('y'), NOW);
    assert!(matches!(fx[..], [Effect::RunPane(PaneJob::SetupToken)]));
    assert!(g.in_pane && !g.token_focus);
    with_pane(&mut g, 3);
    // the pane's output is only drawn; its end runs no check, it opens the field
    let fx = g.pane_event(3, PaneEv::Exit(Some(0)));
    assert!(fx.is_empty(), "{fx:?}");
    assert!(g.token_focus && !g.in_pane);
    assert!(
        g.pane.is_some(),
        "the ended pane stays on show to copy from"
    );
    g.paste("sk-ant-oat01-abc");
    let fx = g.key(code(KeyCode::Enter), NOW);
    assert!(matches!(fx[..], [Effect::StoreToken(_, false)]));
    assert!(
        g.pane.is_none(),
        "the pane that showed the token is dropped"
    );
}

fn upgrade_osh_outcome() -> Outcome {
    Outcome::NeedsYou(NeedsYou::UpgradeOsh {
        found: "0.6.0".into(),
        needed: "0.9.0".into(),
        path: "/opt/homebrew/bin/osh".into(),
        with: "brew update && brew upgrade x".into(),
        caveat: None,
    })
}

#[test]
fn y_upgrades_an_old_osh_in_the_pane_then_checks_again() {
    let mut g = fresh();
    g.key(code(KeyCode::Enter), NOW);
    g.key(code(KeyCode::Enter), NOW);
    let fx = g.report(
        StepId::OshSandboxes,
        Job::Act,
        rep(upgrade_osh_outcome()),
        NOW,
    );
    assert!(fx.is_empty());
    assert!(!g.pane_running);
    let (_, keys) = g.hint();
    assert_eq!(keys[..2], [("y", "upgrade it"), ("r", "check again")]);
    let fx = g.key(key('y'), NOW);
    assert!(matches!(fx[..], [Effect::RunPane(PaneJob::UpgradeOsh)]));
    assert_eq!(g.pane_job, Some(PaneJob::UpgradeOsh));
    assert!(g.hint().0[0].starts_with("keys go to osh upgrade"));
    with_pane(&mut g, 9);
    let fx = g.pane_event(9, PaneEv::Exit(Some(0)));
    assert!(matches!(
        fx[..],
        [Effect::Run(StepId::OshSandboxes, Job::AfterInstall)]
    ));
    // the new osh wants its setup: it runs at once, as after an install
    let fx = g.report(
        StepId::OshSandboxes,
        Job::AfterInstall,
        rep(needs_setup()),
        NOW,
    );
    assert!(matches!(fx[..], [Effect::RunPane(PaneJob::OshSetup)]));
}

fn on_server_step(n: NeedsYou) -> Guided {
    let st = state(&[
        (StepId::OshSandboxes, passed()),
        (StepId::OshMcp, passed()),
        (StepId::Attachments, passed()),
        (StepId::ClaudeCode, passed()),
        (StepId::ClaudeAgents, passed()),
    ]);
    let mut g = Guided::new(&st, None, Then::OpenBoard, 7878).0;
    g.report(
        StepId::MillhouseServer,
        Job::Act,
        rep(Outcome::NeedsYou(n)),
        NOW,
    );
    assert_eq!(g.current, Row::Step(StepId::MillhouseServer));
    g
}

#[test]
fn y_stops_an_older_server_and_starts_the_new_one_without_a_pane() {
    let mut g = on_server_step(NeedsYou::OldServer {
        port: 7878,
        pid: Some(4242),
    });
    let (_, keys) = g.hint();
    assert_eq!(keys[0], ("y", "stop it and start the new one"));
    let fx = g.key(key('y'), NOW);
    assert!(matches!(
        fx[..],
        [Effect::Run(StepId::MillhouseServer, Job::Replace)]
    ));
    assert!(!g.pane_running);
    assert_eq!(*g.view(StepId::MillhouseServer), StepView::Running);
}

#[test]
fn an_older_server_without_a_pid_and_another_program_get_no_y() {
    for n in [
        NeedsYou::OldServer {
            port: 7878,
            pid: None,
        },
        NeedsYou::PortTaken {
            text: "port 7878 is held by nginx".into(),
        },
    ] {
        let mut g = on_server_step(n.clone());
        assert!(g.hint().1.iter().all(|(k, _)| *k != "y"), "{n:?}");
        assert!(g.key(key('y'), NOW).is_empty());
        assert_eq!(*g.view(StepId::MillhouseServer), StepView::NeedsYou(n));
    }
}

fn said(s: crate::setup::guided::TokenSaid) -> Outcome {
    Outcome::NeedsYou(NeedsYou::ClaudeToken { said: Some(s) })
}

#[test]
fn a_token_the_check_could_not_tell_is_stored_only_on_y() {
    use crate::setup::guided::TokenSaid;
    let mut g = on_token_step();
    g.paste("sk-ant-oat01-abc");
    let fx = g.key(code(KeyCode::Enter), NOW);
    assert!(matches!(fx[..], [Effect::StoreToken(_, false)]));
    // Refused: nothing kept, `y` runs claude setup-token as before.
    g.report(
        StepId::ClaudeAgents,
        Job::Store,
        rep(said(TokenSaid::Refused(
            "this token was refused by Claude: 401".into(),
        ))),
        NOW,
    );
    assert!(g.pending.is_none());
    let (_, keys) = g.hint();
    assert_eq!(keys[0], ("y", "run claude setup-token"));
    // Could not tell: `y` stores the same token, unchecked.
    assert!(g.key(code(KeyCode::Enter), NOW).is_empty());
    g.paste("sk-ant-oat01-abc");
    g.key(code(KeyCode::Enter), NOW);
    g.report(
        StepId::ClaudeAgents,
        Job::Store,
        rep(said(TokenSaid::Unchecked(
            "could not check the token: offline".into(),
        ))),
        NOW,
    );
    let (_, keys) = g.hint();
    assert_eq!(
        keys,
        [
            ("y", "store it anyway"),
            ("enter", "paste another token"),
            ("j/k", "step"),
            ("q", "quit")
        ]
    );
    let fx = g.key(key('y'), NOW);
    match &fx[..] {
        [Effect::StoreToken(s, true)] => assert_eq!(s.expose(), "sk-ant-oat01-abc"),
        other => panic!("{other:?}"),
    }
    assert_eq!(*g.view(StepId::ClaudeAgents), StepView::Running);
    assert!(g.pending.is_none());
}

#[test]
fn enter_after_a_check_that_could_not_tell_drops_the_offer() {
    use crate::setup::guided::TokenSaid;
    let mut g = on_token_step();
    g.paste("sk-ant-oat01-abc");
    g.key(code(KeyCode::Enter), NOW);
    g.report(
        StepId::ClaudeAgents,
        Job::Store,
        rep(said(TokenSaid::Unchecked(
            "could not check the token: offline".into(),
        ))),
        NOW,
    );
    // `enter` opens the field for another token: `y` no longer stores the old one.
    g.key(code(KeyCode::Enter), NOW);
    g.key(code(KeyCode::Esc), NOW);
    assert!(g.pending.is_none());
    let fx = g.key(key('y'), NOW);
    assert!(
        matches!(fx[..], [Effect::RunPane(PaneJob::SetupToken)]),
        "{fx:?}"
    );
}
