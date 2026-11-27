use super::*;
use crate::tui::state::LiveTab;
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyEventState, MouseButton, MouseEvent};
use ratatui::layout::Rect;

fn k(c: char) -> KeyEvent {
    key(KeyCode::Char(c), KeyModifiers::NONE)
}
fn key(code: KeyCode, m: KeyModifiers) -> KeyEvent {
    KeyEvent {
        code,
        modifiers: m,
        kind: KeyEventKind::Press,
        state: KeyEventState::NONE,
    }
}
fn ctx(focus: Part) -> KeyCtx {
    KeyCtx {
        focus,
        zoomed: false,
        in_session: false,
        live_tab: LiveTab::Claude,
        token_blocked: false,
        token_project: false,
    }
}
fn steps(focus: Part) -> KeyCtx {
    KeyCtx {
        live_tab: LiveTab::Steps,
        ..ctx(focus)
    }
}
fn in_session() -> KeyCtx {
    KeyCtx {
        in_session: true,
        ..ctx(Part::Live)
    }
}
fn act(c: char) -> Option<Action> {
    key_action(k(c), ctx(Part::Board))
}

#[test]
fn alt_keys_are_not_bound() {
    for c in ['h', 'j', 'k', 'l', 'f'] {
        assert_eq!(
            key_action(key(KeyCode::Char(c), KeyModifiers::ALT), ctx(Part::Board)),
            None
        );
    }
    for code in [KeyCode::Left, KeyCode::Right, KeyCode::Up, KeyCode::Down] {
        assert_eq!(
            key_action(key(code, KeyModifiers::ALT), ctx(Part::Board)),
            None
        );
    }
    assert_eq!(
        key_action(
            key(KeyCode::Char('a'), KeyModifiers::CONTROL),
            ctx(Part::Board)
        ),
        None
    );
}

#[test]
fn e135_opens_jump_box() {
    assert_eq!(act('\u{e135}'), Some(Action::Jump));
    assert_eq!(act(':'), Some(Action::Jump));
}

#[test]
fn every_key_of_the_map() {
    use Action::*;
    use Dir::*;
    let cases: Vec<(char, Action)> = vec![
        ('j', Move(Down)),
        ('k', Move(Up)),
        ('h', Lane(Left)),
        ('l', Lane(Right)),
        ('J', Project(Down)),
        ('K', Project(Up)),
        ('n', NextNeedsYou),
        ('c', NewTicket),
        ('N', NewProject),
        ('H', MoveCard(Left)),
        ('L', MoveCard(Right)),
        ('e', Edit),
        ('q', Queue),
        ('u', Unqueue),
        ('[', Hide(Part::Left)),
        ('-', Hide(Part::Board)),
        (']', Hide(Part::Details)),
        ('z', Zoom),
        ('t', Shell),
        ('/', Search),
        ('?', Keys),
        ('Q', Quit),
        ('G', FollowEnd),
    ];
    for (c, a) in cases {
        assert_eq!(act(c), Some(a), "key {c}");
    }
    assert_eq!(
        key_action(key(KeyCode::Tab, KeyModifiers::NONE), ctx(Part::Board)),
        Some(Action::NextTab)
    );
    assert_eq!(
        key_action(key(KeyCode::Enter, KeyModifiers::NONE), ctx(Part::Board)),
        Some(Action::Open)
    );
    // the live part's own keys
    for (c, a) in [
        ('v', Action::ToggleLiveTab),
        ('i', Action::EnterSession),
        ('p', Action::HandBack),
        ('a', Action::ToggleAskBefore),
    ] {
        assert_eq!(key_action(k(c), ctx(Part::Live)), Some(a), "key {c}");
    }
    assert_eq!(act('v'), None);
    assert_eq!(act('x'), None);
}

#[test]
fn shifted_letters_arrive_with_shift() {
    let e = key(KeyCode::Char('J'), KeyModifiers::SHIFT);
    assert_eq!(
        key_action(e, ctx(Part::Board)),
        Some(Action::Project(Dir::Down))
    );
}

#[test]
fn ctrl_hjkl_focus_parts() {
    for (c, d) in [
        ('h', Dir::Left),
        ('j', Dir::Down),
        ('k', Dir::Up),
        ('l', Dir::Right),
    ] {
        assert_eq!(
            key_action(
                key(KeyCode::Char(c), KeyModifiers::CONTROL),
                ctx(Part::Board)
            ),
            Some(Action::FocusPart(d))
        );
    }
}

#[test]
fn enter_and_i_go_in_on_the_claude_tab() {
    let enter = key(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(
        key_action(enter, ctx(Part::Live)),
        Some(Action::EnterSession)
    );
    assert_eq!(
        key_action(k('i'), ctx(Part::Live)),
        Some(Action::EnterSession)
    );
    // zoomed, the live part still goes in; elsewhere enter opens and `i` messages
    let zoomed = KeyCtx {
        zoomed: true,
        ..ctx(Part::Live)
    };
    assert_eq!(key_action(enter, zoomed), Some(Action::EnterSession));
    assert_eq!(key_action(enter, ctx(Part::Board)), Some(Action::Open));
    assert_eq!(key_action(k('i'), ctx(Part::Board)), Some(Action::Message));
}

#[test]
fn steps_tab_keeps_open_and_message() {
    let enter = key(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(key_action(enter, steps(Part::Live)), Some(Action::Open));
    assert_eq!(key_action(k('i'), steps(Part::Live)), Some(Action::Message));
}

#[test]
fn v_toggles_the_live_tab() {
    assert_eq!(
        key_action(k('v'), ctx(Part::Live)),
        Some(Action::ToggleLiveTab)
    );
    assert_eq!(
        key_action(k('v'), steps(Part::Live)),
        Some(Action::ToggleLiveTab)
    );
    assert_eq!(key_action(k('v'), ctx(Part::Board)), None);
    let all: Vec<&str> = KEYS.iter().map(|(k, _)| *k).collect();
    assert!(all.contains(&"v") && all.contains(&"ctrl-]"));
    assert!(KEYS.contains(&(
        "v",
        "switch the live part between the agent's session and step output"
    )));
    assert!(KEYS.contains(&("enter/i", "go into the agent's session (ctrl-] leaves)")));
}

#[test]
fn in_session_forwards_everything_but_ctrl_close_bracket() {
    let cases = [
        key(KeyCode::Esc, KeyModifiers::NONE),
        key(KeyCode::Char('c'), KeyModifiers::CONTROL),
        key(KeyCode::Char('d'), KeyModifiers::CONTROL),
        key(KeyCode::Char('h'), KeyModifiers::CONTROL),
        key(KeyCode::Tab, KeyModifiers::NONE),
        k('q'),
        k('?'),
        key(KeyCode::Char('x'), KeyModifiers::ALT),
        key(KeyCode::Enter, KeyModifiers::NONE),
    ];
    for e in cases {
        assert_eq!(
            key_action(e, in_session()),
            Some(Action::SessionKey(e)),
            "{e:?}"
        );
    }
    for e in [
        key(KeyCode::Char(']'), KeyModifiers::CONTROL),
        key(KeyCode::Char('5'), KeyModifiers::CONTROL),
        key(KeyCode::Char('\u{1d}'), KeyModifiers::NONE),
    ] {
        assert_eq!(
            key_action(e, in_session()),
            Some(Action::LeaveSession),
            "{e:?}"
        );
    }
    // a repeat is forwarded, a release is not
    let mut e = k('a');
    e.kind = KeyEventKind::Repeat;
    assert_eq!(key_action(e, in_session()), Some(Action::SessionKey(e)));
    e.kind = KeyEventKind::Release;
    assert_eq!(key_action(e, in_session()), None);
}

#[test]
fn f_p_and_a_keep_their_meaning_in_the_live_part() {
    // `F` is unbound, `p` and `a` hand back and ask
    for p in [Part::Live, Part::Board] {
        assert_eq!(key_action(k('F'), ctx(p)), None);
        assert_eq!(key_action(k('p'), ctx(p)), Some(Action::HandBack));
        assert_eq!(key_action(k('a'), ctx(p)), Some(Action::ToggleAskBefore));
    }
    let help: Vec<&str> = KEYS.iter().map(|(k, _)| *k).collect();
    assert!(!help.contains(&"F") && !help.contains(&"L"), "{help:?}");
    let text = KEYS.iter().map(|(_, d)| *d).collect::<String>();
    assert!(
        text.contains("back to the pipeline") && text.contains("ask before"),
        "{text}"
    );
}

#[test]
fn releases_are_ignored() {
    let mut e = k('j');
    e.kind = KeyEventKind::Release;
    assert_eq!(key_action(e, ctx(Part::Board)), None);
}

#[test]
fn r_capital_is_refresh_agents() {
    assert_eq!(
        key_action(k('R'), ctx(Part::Board)),
        Some(Action::RefreshAgents)
    );
    assert_eq!(key_action(k('r'), ctx(Part::Board)), None);
}

#[test]
fn help_table_lists_every_bound_key() {
    let all: String = KEYS.iter().map(|(k, _)| *k).collect::<Vec<_>>().join(" ");
    for needle in [
        "j", "k", "h", "l", "J", "K", "tab", "ctrl-h", "n", "enter", "c", "N", "H", "e", "q", "u",
        "[", "-", "]", "z", "esc", "L", "t", "/", "?", ":", "Q", "G", "R",
    ] {
        assert!(all.contains(needle), "help lacks {needle}");
    }
}

// ---- mouse

fn hits() -> HitMap {
    let mut h = HitMap::default();
    h.push(Rect::new(0, 0, 40, 20), Hit::Part(Part::Board));
    h.push(Rect::new(1, 0, 8, 1), Hit::PartTitle(Part::Board));
    h.push(Rect::new(36, 0, 3, 1), Hit::HideKey(Part::Board));
    h.push(Rect::new(0, 1, 20, 15), Hit::Lane(2));
    h.push(Rect::new(20, 1, 20, 15), Hit::Lane(4));
    h.push(Rect::new(0, 2, 19, 4), Hit::Ticket("T-1".into()));
    h
}
fn ev(kind: MouseEventKind, x: u16, y: u16) -> MouseEvent {
    MouseEvent {
        kind,
        column: x,
        row: y,
        modifiers: KeyModifiers::NONE,
    }
}
fn left(kind: fn(MouseButton) -> MouseEventKind) -> MouseEventKind {
    kind(MouseButton::Left)
}

#[test]
fn click_selects_then_double_click_opens_card() {
    let (mut m, h, t0) = (Mouse::default(), hits(), Instant::now());
    let down = left(MouseEventKind::Down);
    assert_eq!(
        m.event(ev(down, 3, 3), &h, t0),
        Some(Action::Click(Hit::Ticket("T-1".into())))
    );
    let up = left(MouseEventKind::Up);
    assert_eq!(m.event(ev(up, 3, 3), &h, t0), None);
    assert_eq!(
        m.event(ev(down, 3, 3), &h, t0 + Duration::from_millis(200)),
        Some(Action::DoubleClick(Hit::Ticket("T-1".into())))
    );
    // a third click right after starts over
    assert_eq!(
        m.event(ev(down, 3, 3), &h, t0 + Duration::from_millis(300)),
        Some(Action::Click(Hit::Ticket("T-1".into())))
    );
}

#[test]
fn slow_second_click_is_a_click() {
    let (mut m, h, t0) = (Mouse::default(), hits(), Instant::now());
    let down = left(MouseEventKind::Down);
    m.event(ev(down, 3, 3), &h, t0);
    assert_eq!(
        m.event(ev(down, 3, 3), &h, t0 + Duration::from_secs(2)),
        Some(Action::Click(Hit::Ticket("T-1".into())))
    );
}

#[test]
fn double_click_title_zooms() {
    let (mut m, h, t0) = (Mouse::default(), hits(), Instant::now());
    let down = left(MouseEventKind::Down);
    m.event(ev(down, 2, 0), &h, t0);
    assert_eq!(
        m.event(ev(down, 2, 0), &h, t0 + Duration::from_millis(100)),
        Some(Action::DoubleClick(Hit::PartTitle(Part::Board)))
    );
}

#[test]
fn click_on_hide_key_hides_part() {
    let (mut m, h) = (Mouse::default(), hits());
    assert_eq!(
        m.event(ev(left(MouseEventKind::Down), 37, 0), &h, Instant::now()),
        Some(Action::Hide(Part::Board))
    );
}

#[test]
fn drag_card_to_lane_moves() {
    let (mut m, h, t0) = (Mouse::default(), hits(), Instant::now());
    m.event(ev(left(MouseEventKind::Down), 3, 3), &h, t0);
    assert_eq!(m.event(ev(left(MouseEventKind::Drag), 25, 5), &h, t0), None);
    assert_eq!(
        m.event(ev(left(MouseEventKind::Up), 25, 5), &h, t0),
        Some(Action::Drag("T-1".into(), 4))
    );
}

#[test]
fn drag_inside_the_same_lane_is_not_a_move() {
    let (mut m, h, t0) = (Mouse::default(), hits(), Instant::now());
    m.event(ev(left(MouseEventKind::Down), 3, 3), &h, t0);
    assert_eq!(m.event(ev(left(MouseEventKind::Up), 3, 12), &h, t0), None);
}

#[test]
fn wheel_scrolls_the_part_under_the_pointer() {
    let (mut m, h, t0) = (Mouse::default(), hits(), Instant::now());
    assert_eq!(
        m.event(ev(MouseEventKind::ScrollDown, 3, 3), &h, t0),
        Some(Action::Scroll(Part::Board, 1))
    );
    assert_eq!(
        m.event(ev(MouseEventKind::ScrollUp, 30, 9), &h, t0),
        Some(Action::Scroll(Part::Board, -1))
    );
    assert_eq!(
        m.event(ev(MouseEventKind::ScrollDown, 90, 90), &h, t0),
        None
    );
}

#[test]
fn click_on_nothing_and_other_buttons_do_nothing() {
    let (mut m, h, t0) = (Mouse::default(), hits(), Instant::now());
    assert_eq!(
        m.event(ev(left(MouseEventKind::Down), 90, 90), &h, t0),
        None
    );
    assert_eq!(
        m.event(ev(MouseEventKind::Down(MouseButton::Right), 3, 3), &h, t0),
        None
    );
    assert_eq!(m.event(ev(MouseEventKind::Moved, 3, 3), &h, t0), None);
}

#[test]
fn i_is_message() {
    assert_eq!(act('i'), Some(Action::Message));
    assert!(KEYS.contains(&(
        "i",
        "type to the agent (live part); no step running: tab follow-up / quick"
    )));
    assert!(KEYS.contains(&("h / l", "in the live part: agents list / transcript")));
    assert!(!KEYS.iter().any(|(_, d)| d.contains("while it runs")));
}

#[test]
fn the_readme_keys_line_names_the_message_and_box_keys() {
    let readme = include_str!("../../../README.md");
    let keys = readme
        .lines()
        .find(|l| l.starts_with("- Keys: "))
        .expect("a Keys line");
    for k in ["`i`", "`{`/`}`", "`enter` expands"] {
        assert!(keys.contains(k), "{k} missing from: {keys}");
    }
    assert!(!readme.contains("You cannot type to the agent"));
}

#[test]
fn l_and_h_do_not_move_cards_from_the_live_part() {
    for c in [ctx(Part::Live), steps(Part::Live)] {
        assert_eq!(key_action(k('L'), c), None);
        assert_eq!(key_action(k('H'), c), None);
    }
    for p in [Part::Board, Part::Left, Part::Details] {
        assert_eq!(
            key_action(k('L'), ctx(p)),
            Some(Action::MoveCard(Dir::Right))
        );
        assert_eq!(
            key_action(k('H'), ctx(p)),
            Some(Action::MoveCard(Dir::Left))
        );
    }
}

#[test]
fn t_is_the_token_dialog_on_a_token_ticket_and_the_shell_elsewhere() {
    let token = KeyCtx {
        token_blocked: true,
        ..ctx(Part::Board)
    };
    assert_eq!(key_action(k('t'), token), Some(Action::TokenDialog));
    assert_eq!(act('t'), Some(Action::Shell));
}
