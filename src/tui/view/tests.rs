use super::*;
use crate::live::Event;
use crate::ticket::{HistoryEntry, Priority, Question, Status, Ticket};
use crate::transcripts::{RunInfo, StepMeta};
use crate::tui::actions::Overlay;
use crate::tui::agents::AgentKey;
use crate::tui::theme::{self, paint};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use serde_json::json;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

fn ticket(id: &str, status: Status) -> Ticket {
    let when = OffsetDateTime::from_unix_timestamp(1_700_000_000).unwrap();
    Ticket {
        id: id.into(),
        title: Some(format!("title of {id}")),
        project: Some("proj".into()),
        context: None,
        tags: vec![],
        priority: Priority::default(),
        status,
        created_at: when,
        attachments: vec![],
        history: vec![],
        description: "Fix the thing that is broken in the parser.".into(),
        pr_url: None,
        question: (status == Status::NeedsYou).then(|| Question {
            text: "which branch should I use".into(),
            choices: vec![],
            step: "agent".into(),
            asked_at: when,
        }),
        extra: toml::Table::new(),
    }
}

fn app(tickets: Vec<Ticket>) -> App {
    let mut a = App::new();
    a.set_projects(vec![json!({"name": "proj"})]);
    a.set_computers(json!([{"name": "this Mac", "local": true, "max_concurrent": 2, "in_use": 1}]));
    a.set_tickets(tickets);
    a.loaded();
    a.project = Some("proj".into());
    a
}

fn render(a: &App, l: &Layout, w: u16, h: u16) -> (Buffer, HitMap) {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    let mut hits = HitMap::default();
    term.draw(|f| hits = draw(f, a, l)).unwrap();
    (term.backend().buffer().clone(), hits)
}

fn row(b: &Buffer, y: u16) -> String {
    (0..b.area.width)
        .map(|x| b[(x, y)].symbol().to_string())
        .collect()
}

/// All rows but the bottom line.
fn body(b: &Buffer) -> String {
    (0..b.area.height.saturating_sub(1))
        .map(|y| row(b, y))
        .collect::<Vec<_>>()
        .join("\n")
}

fn all(b: &Buffer) -> String {
    (0..b.area.height)
        .map(|y| row(b, y))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Cells inside `r` whose symbol is `sym`, as their colours.
fn fgs(b: &Buffer, r: Rect, sym: &str) -> Vec<ratatui::style::Color> {
    let mut v = vec![];
    for y in r.y..r.bottom() {
        for x in r.x..r.right() {
            if b[(x, y)].symbol() == sym {
                v.push(b[(x, y)].fg);
            }
        }
    }
    v
}

fn usage_json(util: f64, resets_in: i64, age_min: i64) -> serde_json::Value {
    let now = OffsetDateTime::now_utc();
    json!({"personal": {
        "windows": {"seven_day": {"utilization": util,
            "resets_at": now.unix_timestamp() + resets_in, "status": "allowed"}},
        "read_at": (now - time::Duration::minutes(age_min)).format(&Rfc3339).unwrap()
    }})
}

fn zoom(p: Part) -> Layout {
    let mut l = Layout {
        focus: p,
        ..Layout::default()
    };
    l.zoom_toggle();
    l
}

#[test]
fn default_layout_shows_four_parts() {
    let a = app(vec![]);
    let (b, hits) = render(&a, &Layout::default(), 100, 30);
    let text = body(&b);
    for t in ["projects", "board", "live", "details"] {
        assert!(text.contains(t), "missing {t}\n{text}");
    }
    for p in [Part::Left, Part::Board, Part::Live, Part::Details] {
        assert!(hits.area_of(&Hit::Part(p)).is_some());
    }
    // rounded frames
    assert!(text.contains('╭') && text.contains('╯'));
}

#[test]
fn hidden_left_puts_project_in_board_title() {
    let a = app(vec![]);
    let mut l = Layout::default();
    l.toggle(Part::Left);
    let (b, _) = render(&a, &l, 100, 30);
    let top = row(&b, 0);
    assert!(top.contains("board") && top.contains("proj"), "{top}");
    assert!(!body(&b).contains("projects"));
}

#[test]
fn zoom_live_fills_and_keeps_needs_you_count() {
    let a = app(vec![
        ticket("A-1", Status::NeedsYou),
        ticket("A-2", Status::NeedsYou),
        ticket("A-3", Status::Working),
    ]);
    let (b, hits) = render(&a, &zoom(Part::Live), 100, 30);
    let text = body(&b);
    assert!(text.contains("live"));
    for t in ["board", "projects", "details"] {
        assert!(!text.contains(t), "{t} shown while live is zoomed");
    }
    assert!(row(&b, 29).contains("2 need you"), "{}", row(&b, 29));
    let r = hits.area_of(&Hit::Part(Part::Live)).unwrap();
    assert_eq!((r.x, r.y, r.width, r.height), (0, 0, 100, 29));
}

#[test]
fn card_shows_dot_per_agent_and_count() {
    let mut a = app(vec![ticket("W-1", Status::Working)]);
    for id in ["h1", "h2"] {
        a.apply_live(
            "W-1",
            &Event::Tool {
                seq: 1,
                id: id.into(),
                parent: None,
                tool: "Task".into(),
                summary: "x".into(),
            },
        );
    }
    let (b, hits) = render(&a, &zoom(Part::Board), 180, 30);
    let r = hits.area_of(&Hit::Ticket("W-1".into())).unwrap();
    let dots = fgs(&b, r, "●");
    assert_eq!(dots.len(), 3);
    assert!(dots.iter().all(|c| *c == paint(theme::WORKING)));
    let card: String = (r.y..r.bottom())
        .map(|y| {
            (r.x..r.right())
                .map(|x| b[(x, y)].symbol().to_string())
                .collect::<String>()
        })
        .collect();
    assert!(card.contains("3 agents"), "{card}");
}

#[test]
fn blocked_card_in_needs_you_lane_with_red_x() {
    let a = app(vec![ticket("B-1", Status::Blocked)]);
    let (b, hits) = render(&a, &Layout::default(), 120, 30);
    let lane = hits.area_of(&Hit::Lane(0)).unwrap();
    let card = hits.area_of(&Hit::Ticket("B-1".into())).unwrap();
    assert!(card.x >= lane.x && card.right() <= lane.right() && card.y >= lane.y);
    assert!(fgs(&b, card, "✕").contains(&paint(theme::FAILED)));
}

#[test]
fn needs_you_card_shows_question_start() {
    let a = app(vec![ticket("N-1", Status::NeedsYou)]);
    let (b, _) = render(&a, &Layout::default(), 140, 30);
    assert!(body(&b).contains("which branch"));
}

#[test]
fn helper_tab_done_has_green_check() {
    let mut a = app(vec![ticket("T-1", Status::Working)]);
    a.followed = Some("T-1".into());
    a.apply_live(
        "T-1",
        &Event::Tool {
            seq: 1,
            id: "h1".into(),
            parent: None,
            tool: "Task".into(),
            summary: "review".into(),
        },
    );
    a.apply_live(
        "T-1",
        &Event::ToolResult {
            seq: 2,
            r#for: "h1".into(),
            parent: None,
            ok: true,
            head: "ok".into(),
        },
    );
    let (b, hits) = render(&a, &Layout::default(), 120, 30);
    let tab = hits
        .area_of(&Hit::Tab(AgentKey::Helper("h1".into())))
        .unwrap();
    assert_eq!(fgs(&b, tab, "✓"), vec![paint(theme::DONE)]);
    assert!(hits.area_of(&Hit::Tab(AgentKey::Main)).is_some());
}

#[test]
fn usage_meter_amber_at_80_red_at_95() {
    let mut a = app(vec![]);
    let l = zoom(Part::Left);
    for (util, want) in [
        (0.5, paint(theme::WORKING)),
        (0.8, paint(theme::AMBER)),
        (0.96, paint(theme::FAILED)),
    ] {
        a.set_usage(usage_json(util, 3600, 12));
        let (b, _) = render(&a, &l, 100, 30);
        let y = (0..30)
            .find(|y| row(&b, *y).contains("personal week"))
            .expect("usage row");
        let line = row(&b, y);
        assert!(
            line.contains(&format!("{}%", (util * 100.0_f64).round())),
            "{line}"
        );
        let filled: Vec<_> = (0..100).filter(|x| b[(*x, y)].symbol() == "▰").collect();
        assert!(!filled.is_empty());
        assert!(filled.iter().all(|x| b[(*x, y)].fg == want), "{util}");
        assert!(line.contains("12m ago"), "{line}");
    }
}

#[test]
fn expired_window_shows_dash() {
    let mut a = app(vec![]);
    a.set_usage(usage_json(0.9, -10, 5));
    let (b, _) = render(&a, &zoom(Part::Left), 100, 30);
    let y = (0..30)
        .find(|y| row(&b, *y).contains("personal week"))
        .unwrap();
    let line = row(&b, y);
    assert!(line.contains('–') && !line.contains('%'), "{line}");
}

#[test]
fn context_without_reading_says_so() {
    let mut a = app(vec![]);
    a.set_projects(vec![json!({"name": "proj", "context": "work"})]);
    let (b, _) = render(&a, &zoom(Part::Left), 100, 30);
    assert!(all(&b).contains("no reading yet"));
}

#[test]
fn unreachable_shows_message_not_empty_board() {
    let mut a = app(vec![ticket("A-1", Status::Working)]);
    a.reachable = false;
    let (b, hits) = render(&a, &Layout::default(), 100, 30);
    assert!(body(&b).contains("server not reachable"));
    assert!(hits.area_of(&Hit::Ticket("A-1".into())).is_none());

    let mut fresh = App::new();
    fresh.project = Some("proj".into());
    let (b, _) = render(&fresh, &Layout::default(), 100, 30);
    assert!(body(&b).contains("loading..."));
    assert!(!body(&b).contains("server not reachable"));
}

#[test]
fn server_down_says_not_running_on_the_computer_and_s() {
    let mut a = app(vec![ticket("A-1", Status::Working)]);
    a.reachable = false;
    a.computer = "mini".into();
    let (b, _) = render(&a, &Layout::default(), 100, 30);
    assert!(
        body(&b).contains("server not running on mini  S start it"),
        "{}",
        body(&b)
    );
    assert!(!body(&b).contains("retrying..."));
}

#[test]
fn server_down_name_is_clean_of_control_characters() {
    let mut a = app(vec![]);
    a.reachable = false;
    a.computer = "m\u{1b}i".into();
    let (b, _) = render(&a, &Layout::default(), 100, 30);
    assert!(body(&b).contains("server not running on mi  S start it"));
    assert!(!all(&b).contains('\u{1b}'));
}

#[test]
fn while_starting_it_says_starting_server() {
    let mut a = app(vec![ticket("A-1", Status::Working)]);
    a.reachable = false;
    a.starting = true;
    let (b, _) = render(&a, &Layout::default(), 100, 30);
    assert!(body(&b).contains("starting server..."), "{}", body(&b));
    assert!(!body(&b).contains("S start it"));
}

#[test]
fn renders_at_80x24_without_panic() {
    let mut a = app(vec![
        ticket("A-1", Status::NeedsYou),
        ticket("A-2", Status::Working),
        ticket("A-3", Status::Done),
    ]);
    a.followed = Some("A-2".into());
    a.set_usage(usage_json(0.4, 100, 1));
    let (b, _) = render(&a, &Layout::default(), 80, 24);
    assert!(all(&b).contains("need you"));
    // every size and layout, down to nothing
    let mut hidden = Layout::default();
    hidden.toggle(Part::Left);
    hidden.toggle(Part::Details);
    let layouts = [
        Layout::default(),
        hidden,
        zoom(Part::Left),
        zoom(Part::Board),
        zoom(Part::Live),
        zoom(Part::Details),
    ];
    for l in &layouts {
        for w in [0u16, 1, 2, 3, 5, 10, 17, 30, 45, 80, 200] {
            for h in [0u16, 1, 2, 3, 4, 7, 12, 24, 60] {
                render(&a, l, w, h);
                render(&App::new(), l, w, h);
            }
        }
    }
    render(&a, &Layout::default(), 10, 3);
    render(&a, &Layout::default(), 0, 0);
}

#[test]
fn hitmap_has_cards_tabs_and_hide_keys() {
    let mut a = app(vec![
        ticket("W-1", Status::Working),
        ticket("N-1", Status::NeedsYou),
    ]);
    a.followed = Some("W-1".into());
    a.ticket = Some("W-1".into());
    let (_, hits) = render(&a, &Layout::default(), 120, 30);
    for h in [
        Hit::Ticket("W-1".into()),
        Hit::Ticket("N-1".into()),
        Hit::Tab(AgentKey::Main),
        Hit::HideKey(Part::Left),
        Hit::HideKey(Part::Board),
        Hit::HideKey(Part::Details),
        Hit::HideKey(Part::Live),
        Hit::PartTitle(Part::Left),
        Hit::PartTitle(Part::Board),
        Hit::PartTitle(Part::Live),
        Hit::PartTitle(Part::Details),
        Hit::Project("proj".into()),
        Hit::Agent("W-1".into(), AgentKey::Main),
        Hit::Lane(0),
        Hit::Lane(1),
    ] {
        assert!(hits.area_of(&h).is_some(), "no hit for {h:?}");
    }
    let c = hits.area_of(&Hit::Ticket("W-1".into())).unwrap();
    assert_eq!(hits.at(c.x + 1, c.y + 1), Some(&Hit::Ticket("W-1".into())));
}

fn plan(budget: serde_json::Value) -> serde_json::Value {
    json!({"files": ["default"], "attempts": 3, "run_max_usd": budget,
        "steps": [{"name": "prepare"}, {"name": "agent"}, {"name": "check-result"}]})
}

#[test]
fn details_budget_bar_absent_without_budget() {
    let mut a = app(vec![ticket("W-1", Status::Working)]);
    a.ticket = Some("W-1".into());
    a.runner = Some(json!({"tickets": [
        {"id": "W-1", "step": "agent", "index": 2, "total": 3, "attempt": 1, "spent_usd": 1.31}
    ]}));
    a.set_plan("W-1", plan(json!(null)));
    let (b, _) = render(&a, &zoom(Part::Details), 100, 30);
    let t = all(&b);
    assert!(!t.contains('▰') && !t.contains("$1.31 /"), "{t}");
    for want in [
        "proj",
        "this Mac",
        "millhouse/W-1",
        "1 of 3",
        "prepare",
        "agent",
        "check-result",
    ] {
        assert!(t.contains(want), "missing {want}\n{t}");
    }
    a.set_plan("W-1", plan(json!(5)));
    let (b, _) = render(&a, &zoom(Part::Details), 100, 30);
    assert!(all(&b).contains("$1.31 / $5") && all(&b).contains('▰'));
}

#[test]
fn details_shows_pr_number() {
    let mut t = ticket("R-1", Status::InReview);
    t.pr_url = Some("https://github.com/o/r/pull/42".into());
    let mut a = app(vec![t]);
    a.ticket = Some("R-1".into());
    let (b, _) = render(&a, &zoom(Part::Details), 100, 30);
    assert!(all(&b).contains("#42"));
}

#[test]
fn details_zoom_lists_runs_and_history() {
    let mut t = ticket("W-1", Status::Working);
    t.history = vec![HistoryEntry {
        at: OffsetDateTime::from_unix_timestamp(1_700_000_000).unwrap(),
        actor: "owner".into(),
        text: "queued it".into(),
    }];
    let mut a = app(vec![t]);
    a.ticket = Some("W-1".into());
    a.set_runs(
        "W-1",
        vec![RunInfo {
            started: "20261121T101010".into(),
            steps: vec![StepMeta {
                index: 1,
                name: "prepare".into(),
                attempt: 1,
                job: "j".into(),
                file: "0-prepare.jsonl".into(),
                bytes: 10,
                turns: None,
                cost_usd: Some(0.5),
                outcome: Some("ok".into()),
                marks: vec![],
            }],
        }],
    );
    let (b, hits) = render(&a, &zoom(Part::Details), 100, 40);
    let t = all(&b);
    assert!(
        t.contains("runs") && t.contains("20261121T101010") && t.contains("history"),
        "{t}"
    );
    assert!(t.contains("queued it") && t.contains("owner"));
    assert!(hits.area_of(&Hit::RunStep("W-1".into(), 0, 0)).is_some());
    // unzoomed details do not list them
    let (b, _) = render(&a, &Layout::default(), 140, 40);
    assert!(!all(&b).contains("20261121T101010"));
}

#[test]
fn bottom_line_counts_and_hints() {
    let mut a = app(vec![
        ticket("A", Status::NeedsYou),
        ticket("B", Status::Working),
    ]);
    a.set_cost(json!({"total_usd": 1.94, "hours": vec![0.0; 24]}));
    let (b, _) = render(&a, &Layout::default(), 140, 30);
    let last = row(&b, 29);
    for w in [
        "1 need you",
        "1 working",
        "$1.94 today",
        "⌘K jump",
        "? keys",
        "z zoom",
    ] {
        assert!(last.contains(w), "{w} not in {last}");
    }
}

// ---- final review fixes

#[test]
fn a_failed_first_load_says_not_reachable_instead_of_loading() {
    let mut fresh = App::new();
    fresh.project = Some("proj".into());
    fresh.reachable = false;
    assert!(!fresh.loaded_once);
    let (b, _) = render(&fresh, &Layout::default(), 100, 30);
    assert!(body(&b).contains("server not reachable"));
    assert!(!body(&b).contains("loading..."));
}

#[test]
fn the_keys_hint_stays_at_80_columns_and_drops_pairs_from_the_front() {
    let mut a = app(vec![ticket("A", Status::NeedsYou)]);
    let (b, _) = render(&a, &Layout::default(), 80, 24);
    let last = row(&b, 23);
    assert!(last.contains("? keys"), "{last}");
    assert!(!last.contains("[ projects"), "{last}");
    // with a flash on the left it still keeps `? keys`
    a.set_flash("opening shell...", std::time::Instant::now());
    let (b, _) = render(&a, &Layout::default(), 80, 24);
    let last = row(&b, 23);
    assert!(
        last.contains("opening shell...") && last.contains("? keys"),
        "{last}"
    );
    // wide enough for everything: nothing is dropped
    let (b, _) = render(&a, &Layout::default(), 140, 24);
    assert!(row(&b, 23).contains("[ projects"));
}

fn draw_overlay(a: &App, o: &Overlay, w: u16, h: u16) -> Buffer {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| overlay::draw(f, a, o)).unwrap();
    term.backend().buffer().clone()
}

#[test]
fn the_answer_box_wraps_a_long_multiline_question_and_its_choices() {
    let a = app(vec![]);
    let o = Overlay::Answer(crate::tui::actions::AnswerBox {
        ticket: "T-1".into(),
        question: "Which of the two long branches should the agent rebase onto before it starts the work\nsecond paragraph with the words zulu yankee".into(),
        choices: vec!["use the release branch that was cut last week for the audit".into()],
        editor: crate::tui::editor::Editor::new(),
        error: None,
    });
    let b = draw_overlay(&a, &o, 80, 30);
    let t = all(&b);
    // every word survives: nothing is cut at the right edge
    for w in [
        "rebase", "onto", "starts", "zulu", "yankee", "audit", "release",
    ] {
        assert!(t.contains(w), "{w} missing in\n{t}");
    }
    assert!(t.contains("1 use the release"));
    // a tiny terminal still draws and keeps the box inside it
    let _ = draw_overlay(&a, &o, 30, 8);
}

fn notes(a: &mut App, n: u64) {
    for i in 1..=n {
        a.apply_live(
            "T-1",
            &Event::Note {
                seq: i,
                text: format!("line {i:02}"),
            },
        );
    }
}

#[test]
fn the_live_feed_honours_the_search_and_the_scroll() {
    let mut a = app(vec![ticket("T-1", Status::Working)]);
    a.followed = Some("T-1".into());
    notes(&mut a, 40);
    let (b, _) = render(&a, &Layout::default(), 120, 30);
    assert!(all(&b).contains("line 40") && !all(&b).contains("line 01"));
    // scrolled up: the end is out of sight, and the title says so
    a.live_scroll = 30;
    let (b, _) = render(&a, &Layout::default(), 120, 30);
    assert!(!all(&b).contains("line 40") && all(&b).contains("line 10"));
    assert!(all(&b).contains("scrolled"));
    // a search shows only the lines that contain it, in any case
    a.live_scroll = 0;
    a.search = Some("LINE 0".into());
    let (b, _) = render(&a, &Layout::default(), 120, 30);
    assert!(all(&b).contains("line 05") && !all(&b).contains("line 15"));
    assert!(row(&b, 29).contains("/ LINE 0"), "the filter is shown");
}

#[test]
fn the_board_cards_follow_the_search() {
    let mut a = app(vec![
        ticket("A-1", Status::Working),
        ticket("B-2", Status::Working),
    ]);
    a.search = Some("b-2".into());
    let (_, hits) = render(&a, &Layout::default(), 120, 30);
    assert!(hits.area_of(&Hit::Ticket("A-1".into())).is_none());
    assert!(hits.area_of(&Hit::Ticket("B-2".into())).is_some());
}

#[test]
fn a_failed_end_event_is_red_and_a_successful_one_green() {
    for (outcome, colour) in [("exit code 2", theme::FAILED), ("success", theme::DONE)] {
        let mut a = app(vec![ticket("T-1", Status::Working)]);
        a.followed = Some("T-1".into());
        a.apply_live(
            "T-1",
            &Event::End {
                seq: 1,
                turns: None,
                cost_usd: None,
                outcome: outcome.into(),
            },
        );
        let (b, _) = render(&a, &Layout::default(), 120, 30);
        let y = (0..30).find(|y| row(&b, *y).contains("end: ")).unwrap();
        let x = row(&b, y).find("end: ").unwrap() as u16;
        let x = row(&b, y)[..x as usize].chars().count() as u16;
        assert_eq!(b[(x, y)].fg, paint(colour), "{outcome}");
    }
}

#[test]
fn the_zoomed_details_show_the_saved_transcript_and_ask_for_more_at_the_end() {
    let mut a = app(vec![ticket("W-1", Status::Working)]);
    a.ticket = Some("W-1".into());
    a.set_runs(
        "W-1",
        vec![RunInfo {
            started: "20261121T101010".into(),
            steps: vec![StepMeta {
                index: 1,
                name: "prepare".into(),
                attempt: 1,
                job: "j".into(),
                file: "0-prepare.jsonl".into(),
                bytes: 10,
                turns: None,
                cost_usd: None,
                outcome: None,
                marks: vec![],
            }],
        }],
    );
    let mut s = crate::tui::state::Saved::new("W-1", 0, 0);
    s.events.push(Event::Note {
        seq: 1,
        text: "saved line one".into(),
    });
    s.next = Some(1);
    a.saved = Some(s);
    let (b, _) = render(&a, &zoom(Part::Details), 100, 60);
    let t = all(&b);
    assert!(
        t.contains("transcript · prepare") && t.contains("saved line one"),
        "{t}"
    );
    assert!(
        a.saved_at_end.get(),
        "everything fits: the end is on screen"
    );
    assert!(t.contains("scroll for more"));
    // scrolled past nothing yet on a short terminal: the end is not shown
    a.saved_at_end.set(false);
    let _ = render(&a, &zoom(Part::Details), 100, 12);
    assert!(!a.saved_at_end.get());
}

#[test]
fn bottom_line_hint_has_colon_q_quit() {
    let a = app(vec![ticket("A", Status::NeedsYou)]);
    let (b, _) = render(&a, &Layout::default(), 120, 30);
    assert!(row(&b, 29).contains(":q quit"), "{}", row(&b, 29));
}

#[test]
fn jump_box_shows_a_quit_row_for_q() {
    let a = app(vec![]);
    let j = crate::tui::forms::JumpBox {
        query: "q".into(),
        ..Default::default()
    };
    let b = draw_overlay(&a, &Overlay::Jump(j), 80, 24);
    assert!(all(&b).contains("quit"));
}
