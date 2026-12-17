use super::*;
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
        token_blocked: false,
        token_project: false,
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
        ('N', NewTicket),
        ('H', MoveCard(Left)),
        ('L', MoveCard(Right)),
        ('e', Edit),
        ('o', OpenPr),
        ('u', Unqueue),
        ('[', Hide(Part::Left)),
        ('-', Hide(Part::Board)),
        (']', Hide(Part::Details)),
        ('z', Zoom),
        ('t', Shell),
        ('/', Search),
        ('?', Keys),
        ('q', Quit),
    ];
    for (c, a) in cases {
        assert_eq!(act(c), Some(a), "key {c}");
    }
    assert_eq!(
        key_action(key(KeyCode::Tab, KeyModifiers::NONE), ctx(Part::Live)),
        Some(Action::NextTab)
    );
    assert_eq!(
        key_action(key(KeyCode::Enter, KeyModifiers::NONE), ctx(Part::Board)),
        Some(Action::Open)
    );
    // the agents view's own keys
    for (c, a) in [
        ('j', Action::Move(Dir::Down)),
        ('k', Action::Move(Dir::Up)),
        ('i', Action::EnterSession),
        ('t', Action::Shell),
        ('z', Action::Zoom),
        ('p', Action::HandBack),
        ('a', Action::ToggleAskBefore),
    ] {
        assert_eq!(key_action(k(c), ctx(Part::Live)), Some(a), "key {c}");
    }
    assert_eq!(act('v'), None);
    assert_eq!(act('i'), None);
    assert_eq!(act('G'), None);
    assert_eq!(act('{'), None);
    assert_eq!(act('x'), None);
}

#[test]
fn the_readme_keys_line_names_the_agents_view_keys() {
    let readme = include_str!("../../../README.md");
    let keys = readme
        .lines()
        .find(|l| l.starts_with("- Keys: "))
        .expect("a Keys line");
    for k in [
        "`j/k` choose an agent",
        "`tab` the next agent",
        "`enter` or `i` goes into",
        "`ctrl-]` leaves",
        "`t` opens a shell",
        "`p` hands",
        "`a` switches",
        "`z` zoom",
    ] {
        assert!(keys.contains(k), "{k} missing from: {keys}");
    }
    for gone in ["`v` switches", "`{`/`}`", "`G` follows", "message box"] {
        assert!(!keys.contains(gone), "{gone} still in: {keys}");
    }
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
fn keys_follow_the_new_map() {
    let enter = key(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(
        key_action(enter, ctx(Part::Live)),
        Some(Action::EnterSession)
    );
    assert_eq!(
        key_action(k('i'), ctx(Part::Live)),
        Some(Action::EnterSession)
    );
    // zoomed, the agents view still goes in; elsewhere enter opens and `i` is unbound
    let zoomed = KeyCtx {
        zoomed: true,
        ..ctx(Part::Live)
    };
    assert_eq!(key_action(enter, zoomed), Some(Action::EnterSession));
    assert_eq!(key_action(enter, ctx(Part::Board)), Some(Action::Open));
    assert_eq!(key_action(k('i'), ctx(Part::Board)), None);
    // no tabs, no transcript, no message box, no lanes in the agents view
    for c in ['v', 'G', '{', '}', 'h', 'l', 'H', 'L'] {
        assert_eq!(key_action(k(c), ctx(Part::Live)), None, "key {c}");
    }
    // `ctrl-]` leaves the session
    assert_eq!(
        key_action(key(KeyCode::Char(']'), KeyModifiers::CONTROL), in_session()),
        Some(Action::LeaveSession)
    );
    let all: Vec<&str> = KEYS.iter().map(|(k, _)| *k).collect();
    assert!(all.contains(&"ctrl-]") && !all.contains(&"v") && !all.contains(&"i"));
    assert!(KEYS.contains(&(
        "enter/i",
        "agents view: go into the selected agent's session (ctrl-] leaves)"
    )));
    assert!(
        !KEYS
            .iter()
            .any(|(_, d)| d.contains("transcript") || d.contains("message box"))
    );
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
        "j", "k", "h", "l", "J", "K", "tab", "ctrl-h", "n", "enter", "N", "o", "H", "e", "q", "u",
        "[", "-", "]", "z", "esc", "L", "t", "/", "?", ":", "Q", "R",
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
fn l_and_h_do_not_move_cards_from_the_live_part() {
    let c = ctx(Part::Live);
    assert_eq!(key_action(k('L'), c), None);
    assert_eq!(key_action(k('H'), c), None);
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

#[test]
fn tab_is_the_next_agent_only_in_the_agents_view() {
    let tab = key(KeyCode::Tab, KeyModifiers::NONE);
    assert_eq!(key_action(tab, ctx(Part::Live)), Some(Action::NextTab));
    for p in [Part::Board, Part::Left, Part::Details] {
        assert_eq!(key_action(tab, ctx(p)), None, "{p:?}");
    }
}

#[test]
fn equals_hides_the_agents_part_and_z_zooms() {
    assert_eq!(
        key_action(k('='), ctx(Part::Board)),
        Some(Action::Hide(Part::Live))
    );
    assert_eq!(key_action(k('z'), ctx(Part::Live)), Some(Action::Zoom));
}

#[test]
fn n_is_new_for_the_focused_part_and_c_is_unbound() {
    assert_eq!(
        key_action(k('N'), ctx(Part::Board)),
        Some(Action::NewTicket)
    );
    assert_eq!(
        key_action(k('N'), ctx(Part::Left)),
        Some(Action::NewProject)
    );
    for p in [Part::Live, Part::Details] {
        assert_eq!(key_action(k('N'), ctx(p)), None, "{p:?}");
    }
    for p in [Part::Board, Part::Left, Part::Live, Part::Details] {
        assert_eq!(key_action(k('c'), ctx(p)), None, "{p:?}");
    }
}

fn edge_hits(start: u16, len: u16) -> HitMap {
    let mut h = HitMap::default();
    h.push(
        Rect::new(29, 1, 2, 20),
        Hit::Edge {
            edge: Edge::Left,
            start,
            len,
            at: 29,
        },
    );
    h
}

#[test]
fn drag_on_an_edge_resizes() {
    let (mut m, h, t0) = (Mouse::default(), edge_hits(0, 100), Instant::now());
    assert_eq!(m.event(ev(left(MouseEventKind::Down), 29, 5), &h, t0), None);
    assert_eq!(
        m.event(ev(left(MouseEventKind::Drag), 40, 5), &h, t0),
        Some(Action::Resize(Edge::Left, 410))
    );
    assert_eq!(
        m.event(ev(left(MouseEventKind::Up), 40, 5), &h, t0),
        Some(Action::ResizeEnd)
    );
    assert_eq!(m.event(ev(left(MouseEventKind::Drag), 50, 5), &h, t0), None);
}

#[test]
fn drag_past_the_screen_is_clamped() {
    let (mut m, h, t0) = (Mouse::default(), edge_hits(0, 100), Instant::now());
    m.event(ev(left(MouseEventKind::Down), 29, 5), &h, t0);
    assert_eq!(
        m.event(ev(left(MouseEventKind::Drag), 250, 5), &h, t0),
        Some(Action::Resize(Edge::Left, 1000))
    );
    let (mut m, h) = (Mouse::default(), edge_hits(10, 100));
    m.event(ev(left(MouseEventKind::Down), 29, 5), &h, t0);
    assert_eq!(
        m.event(ev(left(MouseEventKind::Drag), 3, 5), &h, t0),
        Some(Action::Resize(Edge::Left, 0))
    );
}

#[test]
fn details_edge_measures_from_the_right() {
    let mut h = HitMap::default();
    let edge = Hit::Edge {
        edge: Edge::Details,
        start: 0,
        len: 100,
        at: 70,
    };
    h.push(Rect::new(70, 1, 2, 20), edge);
    let (mut m, t0) = (Mouse::default(), Instant::now());
    m.event(ev(left(MouseEventKind::Down), 70, 5), &h, t0);
    assert_eq!(
        m.event(ev(left(MouseEventKind::Drag), 80, 5), &h, t0),
        Some(Action::Resize(Edge::Details, 200))
    );
}

#[test]
fn drag_without_edge_press_does_nothing() {
    let (mut m, h, t0) = (Mouse::default(), hits(), Instant::now());
    assert_eq!(m.event(ev(left(MouseEventKind::Drag), 40, 5), &h, t0), None);
}

#[test]
fn arrows_act_like_j_k_h_l_in_every_part() {
    for part in [Part::Left, Part::Board, Part::Details, Part::Live] {
        for (arrow, letter) in [
            (KeyCode::Down, 'j'),
            (KeyCode::Up, 'k'),
            (KeyCode::Left, 'h'),
            (KeyCode::Right, 'l'),
        ] {
            assert_eq!(
                key_action(key(arrow, KeyModifiers::NONE), ctx(part)),
                key_action(k(letter), ctx(part)),
                "{arrow:?} in {part:?}"
            );
        }
    }
    assert_eq!(
        key_action(key(KeyCode::Down, KeyModifiers::NONE), ctx(Part::Board)),
        Some(Action::Move(Dir::Down))
    );
}

#[test]
fn arrows_with_ctrl_or_shift_are_not_moves() {
    for arrow in [KeyCode::Down, KeyCode::Up, KeyCode::Left, KeyCode::Right] {
        for m in [KeyModifiers::CONTROL, KeyModifiers::SHIFT] {
            assert_eq!(
                key_action(key(arrow, m), ctx(Part::Board)),
                None,
                "{arrow:?} {m:?}"
            );
        }
    }
}

#[test]
fn dragging_a_card_tracks_pointer_and_lane() {
    let (mut m, h, t0) = (Mouse::default(), hits(), Instant::now());
    m.event(ev(left(MouseEventKind::Down), 3, 3), &h, t0);
    assert_eq!(m.card_drag(), None);
    assert_eq!(m.event(ev(left(MouseEventKind::Drag), 25, 5), &h, t0), None);
    let d = m.card_drag().unwrap();
    assert_eq!(
        (d.id.as_str(), d.from, d.x, d.y, d.grab, d.over),
        ("T-1", Some(2), 25, 5, (3, 1), Some(4))
    );
    assert_eq!(
        m.event(ev(left(MouseEventKind::Up), 25, 5), &h, t0),
        Some(Action::Drag("T-1".into(), 4))
    );
    assert_eq!(m.card_drag(), None);
}

#[test]
fn click_on_a_card_is_not_a_drag() {
    let (mut m, h, t0) = (Mouse::default(), hits(), Instant::now());
    m.event(ev(left(MouseEventKind::Down), 3, 3), &h, t0);
    m.event(ev(left(MouseEventKind::Drag), 3, 3), &h, t0);
    assert_eq!(m.card_drag(), None);
}

#[test]
fn cancelled_drag_moves_nothing() {
    let (mut m, h, t0) = (Mouse::default(), hits(), Instant::now());
    m.event(ev(left(MouseEventKind::Down), 3, 3), &h, t0);
    m.event(ev(left(MouseEventKind::Drag), 25, 5), &h, t0);
    m.cancel_drag();
    assert_eq!(m.card_drag(), None);
    assert_eq!(m.event(ev(left(MouseEventKind::Up), 25, 5), &h, t0), None);
}

/// A motion with no button down means the button went up where the app did not see it
/// (outside the window): the drag is over and the press is gone.
#[test]
fn motion_without_a_button_ends_a_card_drag() {
    let (mut m, h, t0) = (Mouse::default(), hits(), Instant::now());
    m.event(ev(left(MouseEventKind::Down), 3, 3), &h, t0);
    m.event(ev(left(MouseEventKind::Drag), 25, 5), &h, t0);
    assert_eq!(m.event(ev(MouseEventKind::Moved, 26, 5), &h, t0), None);
    assert_eq!(m.card_drag(), None);
    assert_eq!(m.event(ev(left(MouseEventKind::Up), 25, 5), &h, t0), None);
}

/// A one-cell wobble during a click is not a drag: the copy would flash for a frame.
#[test]
fn a_one_cell_wobble_is_not_a_drag() {
    let (mut m, h, t0) = (Mouse::default(), hits(), Instant::now());
    m.event(ev(left(MouseEventKind::Down), 3, 3), &h, t0);
    for (x, y) in [(4, 3), (3, 4), (4, 4), (2, 2)] {
        m.event(ev(left(MouseEventKind::Drag), x, y), &h, t0);
        assert_eq!(m.card_drag(), None, "{x},{y}");
    }
    m.event(ev(left(MouseEventKind::Drag), 5, 3), &h, t0);
    assert!(m.card_drag().is_some());
}

#[test]
fn capital_d_removes_on_the_projects_part_only() {
    assert_eq!(
        key_action(k('D'), ctx(Part::Left)),
        Some(Action::RemoveProject)
    );
    assert_eq!(key_action(k('D'), ctx(Part::Board)), None);
    assert!(KEYS.iter().any(|(key, _)| *key == "D"));
}

#[test]
fn capital_c_adds_a_computer_on_the_projects_part_only() {
    assert_eq!(
        key_action(k('C'), ctx(Part::Left)),
        Some(Action::AddComputer)
    );
    for p in [Part::Board, Part::Details, Part::Live] {
        assert_eq!(key_action(k('C'), ctx(p)), None, "{p:?}");
    }
    assert!(KEYS.iter().any(|(key, _)| *key == "C"));
}

#[test]
fn capital_t_opens_the_toolchains_box_on_the_projects_part_only() {
    assert_eq!(
        key_action(k('T'), ctx(Part::Left)),
        Some(Action::Toolchains)
    );
    for p in [Part::Board, Part::Details, Part::Live] {
        assert_eq!(key_action(k('T'), ctx(p)), None, "{p:?}");
    }
    assert!(KEYS.iter().any(|(key, _)| *key == "T"));
}

/// `docs/parity.json` names every `Action` variant once, with its web side.
#[test]
fn parity_list_names_every_action() {
    let src = include_str!("../input.rs");
    let start = src.find("pub enum Action {").expect("Action enum");
    let body: Vec<&str> = src[start..]
        .lines()
        .skip(1)
        .take_while(|l| *l != "}")
        .collect();
    let variants: Vec<String> = body
        .iter()
        .filter_map(|l| l.strip_prefix("    "))
        .filter(|l| l.starts_with(|c: char| c.is_ascii_uppercase()))
        .map(|l| l.chars().take_while(|c| c.is_alphanumeric()).collect())
        .collect();
    assert!(!variants.is_empty());

    let list: serde_json::Value =
        serde_json::from_str(include_str!("../../../docs/parity.json")).unwrap();
    let entries = list["actions"].as_array().expect("actions array");
    let mut named: Vec<&str> = Vec::new();
    for e in entries {
        let name = e["action"].as_str().expect("action name");
        assert!(
            variants.iter().any(|v| v == name),
            "{name} is not an Action"
        );
        assert!(!named.contains(&name), "{name} appears twice");
        named.push(name);
        let text = |f: &str| e[f].as_str().is_some_and(|s| !s.is_empty());
        let needs: &[&str] = match e["web"].as_str() {
            Some("key") => {
                let keys = e["keys"].as_array();
                assert!(
                    keys.is_some_and(|k| !k.is_empty()),
                    "{name}: key needs keys"
                );
                &["where"]
            }
            Some("other") => &["how", "where"],
            Some("n/a") | Some("later") => &["why"],
            other => panic!("{name}: bad web {other:?}"),
        };
        for f in needs {
            assert!(text(f), "{name}: missing {f}");
        }
    }
    let missing: Vec<&String> = variants
        .iter()
        .filter(|v| !named.contains(&v.as_str()))
        .collect();
    assert!(missing.is_empty(), "not in docs/parity.json: {missing:?}");

    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    for r in list["rules"].as_array().expect("rules array") {
        for f in ["rust", "web"] {
            let p = r[f].as_str().expect("rule path");
            // a rule only the terminal app has says why the web has none
            if f == "web" && p == "n/a" {
                let why = r["why"].as_str().unwrap_or("");
                assert!(!why.is_empty(), "{}: web n/a needs a why", r["rule"]);
                continue;
            }
            assert!(root.join(p).exists(), "{p} does not exist");
        }
    }
    for e in entries {
        if let Some(p) = e["where"].as_str() {
            assert!(root.join(p).exists(), "{p} does not exist");
        }
    }
}
