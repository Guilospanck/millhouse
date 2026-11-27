use super::*;
use crate::tui::steps::StepState;
use crate::tui::view::overlay::draw_reader;
use crossterm::event::KeyCode;
use ratatui::Terminal;
use ratatui::backend::TestBackend;

fn row(state: StepState, saved: bool, claude: bool) -> StepRow {
    StepRow {
        run: RunRef::Current,
        index: 2,
        name: "prepare".into(),
        attempt: 1,
        state,
        secs: None,
        cost_usd: None,
        saved: saved.then(|| ("20261121T101010".to_string(), "01-j.jsonl".to_string())),
        claude,
    }
}

fn output(seq: u64, text: &str) -> Event {
    Event::Output {
        seq,
        stream: "stdout".into(),
        text: text.into(),
    }
}

fn app() -> App {
    let mut a = App::new();
    a.runs.insert(
        "W-1".into(),
        vec![crate::transcripts::RunInfo {
            started: "20261121T101010".into(),
            steps: vec![crate::transcripts::StepMeta {
                index: 2,
                name: "prepare".into(),
                attempt: 1,
                job: "j".into(),
                file: "01-j.jsonl".into(),
                bytes: 10,
                turns: None,
                cost_usd: None,
                outcome: Some("success".into()),
                marks: vec![],
                format: "shell".into(),
                secs: Some(3),
            }],
        }],
    );
    a
}

fn saved(a: &App) -> Reader {
    Reader::open(a, "W-1", &row(StepState::Done, true, false), Part::Details)
}

/// The screen the reader draws, one string per row.
fn draw(a: &App, r: &Reader, w: u16, h: u16) -> Vec<String> {
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    t.draw(|f| draw_reader(f, a, r)).unwrap();
    let b = t.backend().buffer().clone();
    (0..h)
        .map(|y| (0..w).map(|x| b[(x, y)].symbol().to_string()).collect())
        .collect()
}

fn press(r: &mut Reader, c: KeyCode) -> Out {
    r.key(KeyEvent::new(c, KeyModifiers::NONE))
}

/// A fake server of `pages` pages of `PAGE` lines; answers the reader's request.
struct Server {
    pages: u64,
    asked: Vec<u64>,
}

impl Server {
    fn serve(&mut self, a: &App, r: &mut Reader) -> bool {
        let Some((ticket, started, file, after)) = r.wanted() else {
            return false;
        };
        r.started();
        self.asked.push(after);
        let page = after / PAGE as u64;
        let events = (1..=PAGE as u64)
            .map(|i| output(after + i, &format!("line {}", after + i)))
            .collect();
        let next = (page + 1 < self.pages).then_some(after + PAGE as u64);
        r.apply_page(&ticket, &started, &file, after, Ok((events, next)));
        let _ = a;
        true
    }
}

#[test]
fn reader_pages_a_large_saved_step() {
    let a = app();
    let mut r = saved(&a);
    let mut s = Server {
        pages: 5,
        asked: vec![],
    };
    // nothing loaded yet: the first page is wanted at once
    let _ = draw(&a, &r, 80, 22);
    assert!(s.serve(&a, &mut r));
    let _ = draw(&a, &r, 80, 22);
    assert!(
        !s.serve(&a, &mut r),
        "the first page fills far more than a screen"
    );
    assert_eq!(s.asked, [0]);
    // scrolling within what is loaded asks for nothing
    for _ in 0..50 {
        press(&mut r, KeyCode::Char('j'));
    }
    let _ = draw(&a, &r, 80, 22);
    assert!(!s.serve(&a, &mut r));
    // nearing the end of the 200 loaded lines asks for the next page, and only that
    for _ in 0..110 {
        press(&mut r, KeyCode::Char('j'));
    }
    let _ = draw(&a, &r, 80, 22);
    assert!(s.serve(&a, &mut r));
    let _ = draw(&a, &r, 80, 22);
    assert!(!s.serve(&a, &mut r));
    assert_eq!(s.asked, [0, 200]);
    assert_eq!(r.events.len(), 400);
    // `G` goes on to the end, page after page, and stops there
    press(&mut r, KeyCode::Char('G'));
    for _ in 0..20 {
        let _ = draw(&a, &r, 80, 22);
        s.serve(&a, &mut r);
    }
    assert_eq!(s.asked, [0, 200, 400, 600, 800]);
    assert_eq!(r.events.len(), 1000);
    assert_eq!(r.next, None);
    let screen = draw(&a, &r, 80, 22).join("\n");
    assert!(screen.contains("line 1000"), "{screen}");
    assert!(
        screen.contains("W-1 · prepare · try 1 · 2026-11-21 10:10"),
        "{screen}"
    );
    assert!(screen.contains("j/k scroll · g/G top/end · / search · n/N next/prev · esc close"));
    // a page for another step is dropped
    r.apply_page(
        "W-1",
        "20261121T101010",
        "other.jsonl",
        0,
        Ok((vec![], None)),
    );
    assert_eq!(r.events.len(), 1000);
}

#[test]
fn search_finds_and_n_moves_between_matches() {
    let a = app();
    let mut r = saved(&a);
    r.events = (1..=100)
        .map(|i| {
            let text = if i % 25 == 0 {
                format!("needle {i}")
            } else {
                format!("hay {i}")
            };
            output(i, &text)
        })
        .collect();
    r.next = None;
    let _ = draw(&a, &r, 80, 12);
    press(&mut r, KeyCode::Char('/'));
    for c in "NEEDLE".chars() {
        press(&mut r, KeyCode::Char(c));
    }
    assert_eq!(press(&mut r, KeyCode::Enter), Out::Stay);
    let screen = draw(&a, &r, 80, 12).join("\n");
    // case-insensitive; the first match at or after the top; four lines match
    assert_eq!(r.found.get(), 4);
    assert_eq!(r.current.get(), Some(24));
    assert!(screen.contains("needle 25"), "{screen}");
    assert!(screen.contains("/NEEDLE · 1/4"), "{screen}");
    for want in [49, 74, 99, 24] {
        press(&mut r, KeyCode::Char('n'));
        let screen = draw(&a, &r, 80, 12).join("\n");
        assert_eq!(r.current.get(), Some(want));
        assert!(screen.contains(&format!("needle {}", want + 1)), "{screen}");
    }
    // `N` goes back, wrapping at the top
    press(&mut r, KeyCode::Char('N'));
    let _ = draw(&a, &r, 80, 12);
    assert_eq!(r.current.get(), Some(99));
    press(&mut r, KeyCode::Char('N'));
    let _ = draw(&a, &r, 80, 12);
    assert_eq!(r.current.get(), Some(74));
    // esc while typing only stops the typing
    press(&mut r, KeyCode::Char('/'));
    assert_eq!(press(&mut r, KeyCode::Esc), Out::Stay);
    assert_eq!(press(&mut r, KeyCode::Esc), Out::Close);
}

#[test]
fn running_shell_step_shows_live_output() {
    let mut a = App::new();
    let mut ag = Agents::new();
    ag.apply(&Event::Step {
        index: 1,
        total: 3,
        name: "prepare".into(),
        attempt: 1,
        job: None,
        claude: false,
        first_line: Default::default(),
        steering: false,
        held: false,
        ready: None,
    });
    ag.apply(&output(1, "cloning repo"));
    a.agents.insert("W-1".into(), ag);
    let mut run = row(StepState::Running, false, false);
    run.saved = None;
    let r = Reader::open(&a, "W-1", &run, Part::Details);
    assert_eq!(r.source, Source::Live);
    assert_eq!(r.wanted(), None, "a live step is not paged");
    let screen = draw(&a, &r, 60, 8).join("\n");
    assert!(screen.contains("cloning repo"), "{screen}");
    // more output while it is open: the reader follows the end
    for i in 2..=30 {
        a.agents
            .get_mut("W-1")
            .unwrap()
            .apply(&output(i, &format!("fetching {i}")));
    }
    let screen = draw(&a, &r, 60, 8).join("\n");
    assert!(screen.contains("fetching 30"), "{screen}");
    assert!(!screen.contains("cloning repo"), "{screen}");
    // scrolling up stops the following; `G` follows again
    press_ref(&r, 'k');
    let _ = draw(&a, &r, 60, 8);
    a.agents
        .get_mut("W-1")
        .unwrap()
        .apply(&output(31, "fetching 31"));
    let screen = draw(&a, &r, 60, 8).join("\n");
    assert!(!screen.contains("fetching 31"), "{screen}");
    assert!(screen.contains("fetching 29"), "{screen}");
}

fn press_ref(r: &Reader, c: char) {
    // `key` needs `&mut`; the keys that only move the scroll work through the cells
    assert_eq!(c, 'k');
    r.move_by(-1);
}

#[test]
fn a_session_step_goes_through_the_feed_renderer() {
    let mut a = app();
    a.runs.get_mut("W-1").unwrap()[0].steps[0].format = "session".into();
    let mut r = saved(&a);
    assert!(matches!(r.source, Source::Saved { shell: false, .. }));
    r.events = vec![Event::Text {
        seq: 1,
        parent: None,
        text: "agent says hello".into(),
    }];
    r.next = None;
    let screen = draw(&a, &r, 60, 8).join("\n");
    assert!(screen.contains("agent says hello"), "{screen}");
}

#[test]
fn a_step_with_nothing_saved_says_so() {
    let a = App::new();
    let r = Reader::open(&a, "W-1", &row(StepState::Done, false, false), Part::Board);
    assert_eq!(r.source, Source::Nothing);
    let screen = draw(&a, &r, 60, 8).join("\n");
    assert!(
        screen.contains("no transcript was saved for this step"),
        "{screen}"
    );
}
