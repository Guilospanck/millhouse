use super::*;
use crate::ticket::{Question, Status};
use time::OffsetDateTime;

fn k(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
}
fn code(c: KeyCode) -> KeyEvent {
    KeyEvent::new(c, KeyModifiers::NONE)
}
fn typ(f: &mut TicketForm, s: &str) {
    for c in s.chars() {
        f.key(k(c));
    }
}

pub fn ticket(id: &str, title: &str, status: Status) -> Ticket {
    Ticket {
        id: id.into(),
        title: Some(title.into()),
        project: Some("proj".into()),
        tags: vec!["a".into(), "b".into()],
        priority: Priority::High,
        status,
        created_at: OffsetDateTime::from_unix_timestamp(1_700_000_000).unwrap(),
        attachments: vec![],
        history: vec![],
        description: "line one\nline two".into(),
        pr_url: None,
        question: (status == Status::NeedsYou).then(|| Question {
            text: "which?".into(),
            choices: vec!["x".into(), "y".into()],
            step: "s".into(),
            asked_at: OffsetDateTime::from_unix_timestamp(1_700_000_000).unwrap(),
        }),
        blocked_kind: None,
        extra: toml::Table::new(),
    }
}

#[test]
fn new_ticket_form_builds_a_new_ticket() {
    let mut f = TicketForm::new_ticket(vec!["proj".into(), "other".into()], Some("proj"));
    typ(&mut f, "Fix it");
    f.key(code(KeyCode::Tab)); // project
    f.key(code(KeyCode::Tab)); // tags
    typ(&mut f, "x, y z");
    f.key(code(KeyCode::Tab)); // description
    typ(&mut f, "why");
    f.key(code(KeyCode::Tab)); // priority
    f.key(code(KeyCode::Right));
    let n = f.to_new().unwrap();
    assert_eq!(n.title, "Fix it");
    assert_eq!(n.project, "proj");
    assert_eq!(n.tags, ["x", "y", "z"]);
    assert_eq!(n.description, "why");
    assert_eq!(n.priority, Some(Priority::Low));
}

#[test]
fn new_ticket_needs_title_and_project() {
    let mut f = TicketForm::new_ticket(vec![], None);
    assert_eq!(f.to_new().unwrap_err(), "the title is empty");
    typ(&mut f, "t");
    assert_eq!(f.to_new().unwrap_err(), "pick a project");
    f.project = "p".into();
    assert_eq!(f.to_new().unwrap().project, "p");
}

#[test]
fn enter_submits_from_a_line_field_and_esc_cancels() {
    let mut f = TicketForm::new_ticket(vec![], None);
    assert_eq!(f.key(code(KeyCode::Enter)), FormOut::Submit);
    assert_eq!(f.key(code(KeyCode::Esc)), FormOut::Cancel);
    f.focus = TicketField::Description;
    // enter on an empty description submits; esc goes to normal mode, a second esc cancels
    assert_eq!(f.key(code(KeyCode::Enter)), FormOut::Submit);
    assert_eq!(f.key(code(KeyCode::Esc)), FormOut::None);
    assert_eq!(f.key(code(KeyCode::Esc)), FormOut::Cancel);
    let mut s = KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL);
    assert_eq!(f.key(s), FormOut::Submit);
    s.kind = KeyEventKind::Release;
    assert_eq!(f.key(s), FormOut::None);
}

#[test]
fn project_field_suggests_and_walks_the_list() {
    let mut f = TicketForm::new_ticket(vec!["alpha".into(), "beta".into()], None);
    f.focus = TicketField::Project;
    f.key(code(KeyCode::Down));
    assert_eq!(f.project, "alpha");
    f.key(code(KeyCode::Down));
    assert_eq!(f.project, "beta");
    f.project = "AL".into();
    assert_eq!(f.suggestions(), ["alpha"]);
}

#[test]
fn edit_form_sends_only_changed_fields() {
    let t = ticket("T-1", "Old", Status::Backlog);
    let mut f = TicketForm::edit(&t, vec!["proj".into()], Some("needs a project".into()));
    assert_eq!(f.top.as_deref(), Some("needs a project"));
    assert_eq!(f.to_patch().unwrap_err(), "nothing changed");
    assert_eq!(f.desc.lines(), ["line one", "line two"]);
    typ(&mut f, "er");
    f.focus = TicketField::Priority;
    f.key(code(KeyCode::Left));
    let p = f.to_patch().unwrap();
    assert_eq!(p.title.as_deref(), Some("Older"));
    assert_eq!(p.priority, Some(Priority::Urgent));
    assert!(p.project.is_none() && p.tags.is_none() && p.description.is_none());
}

#[test]
fn project_form_builds_create_or_add_json() {
    let mut f = ProjectForm::new();
    assert_eq!(f.payload().unwrap_err(), "the name is empty");
    for c in "app".chars() {
        f.key(k(c));
    }
    // the context starts on a real one, so only the description is missing
    assert_eq!(f.context, Context::Personal);
    f.key(code(KeyCode::Tab));
    f.key(code(KeyCode::Tab));
    for c in "does things".chars() {
        f.key(k(c));
    }
    let (existing, v) = f.payload().unwrap();
    assert!(!existing);
    assert_eq!(
        v,
        json!({"name":"app","context":"personal","description":"does things","visibility":"private"})
    );
    f.key(code(KeyCode::Tab));
    for c in "git@x:y/z.git".chars() {
        f.key(k(c));
    }
    let (existing, v) = f.payload().unwrap();
    assert!(existing);
    assert_eq!(v["repo_url"], "git@x:y/z.git");
    assert!(v.get("visibility").is_none());
}

fn app() -> App {
    let mut a = App::new();
    a.set_projects(vec![json!({"name": "proj"}), json!({"name": "other"})]);
    a.set_tickets(vec![
        ticket("T-0031", "Parser bug", Status::Backlog),
        ticket("T-0032", "Add hide details option", Status::Backlog),
    ]);
    a
}

#[test]
fn jump_finds_tickets_projects_and_commands() {
    let a = app();
    let mut j = JumpBox::default();
    for c in "t-0031".chars() {
        j.key(k(c), &a);
    }
    assert_eq!(j.results(&a)[0].1, JumpItem::Ticket("T-0031".into()));
    j.query = "OTH".into();
    assert_eq!(j.results(&a)[0].1, JumpItem::Project("other".into()));
    // only offered when the layout is not the default one
    j.query = "reset view to default".into();
    assert!(j.results(&a).is_empty());
    j.layout.hidden.insert(Part::Details);
    assert_eq!(j.results(&a)[0].1, JumpItem::Command(JumpCmd::LayoutReset));
    j.layout = Layout::default();
    j.layout.sizes.left = Some(300);
    assert_eq!(j.results(&a)[0].1, JumpItem::Command(JumpCmd::LayoutReset));
    j.layout = Layout::default();
    j.query = "zoom agents".into();
    assert_eq!(
        j.results(&a)[0].1,
        JumpItem::Command(JumpCmd::Zoom(Part::Live))
    );
    j.query = "nothing like it".into();
    assert!(j.results(&a).is_empty());
    assert_eq!(j.key(code(KeyCode::Enter), &a), JumpOut::None);
}

#[test]
fn jump_enter_runs_the_selected_result() {
    let a = app();
    let mut j = JumpBox::default();
    for c in "hide det".chars() {
        j.key(k(c), &a);
    }
    // the command comes first, then the ticket whose title says "hide details"
    assert_eq!(j.key(code(KeyCode::Down), &a), JumpOut::None);
    assert_eq!(j.sel, 1);
    j.key(code(KeyCode::Up), &a);
    assert_eq!(
        j.key(code(KeyCode::Enter), &a),
        JumpOut::Run(JumpItem::Command(JumpCmd::Hide(Part::Details)))
    );
    assert_eq!(j.key(code(KeyCode::Esc), &a), JumpOut::Cancel);
}

#[test]
fn private_use_characters_are_not_typed_into_fields() {
    let mut f = TicketForm::new_ticket(vec!["proj".into()], Some("proj"));
    typ(&mut f, "a\u{e135}b\u{f8ff}\u{e000}c");
    f.key(code(KeyCode::Tab));
    f.key(code(KeyCode::Tab));
    typ(&mut f, "t\u{e135}");
    assert_eq!(f.title, "abc");
    assert_eq!(f.tags, "t");
    let mut p = ProjectForm::new();
    p.key(k('\u{e135}'));
    p.key(k('x'));
    assert_eq!(p.name, "x");
    let mut e = crate::tui::editor::Editor::new();
    e.key(k('\u{e135}'));
    e.key(k('y'));
    assert_eq!(e.lines()[0], "y");
}

#[test]
fn quit_word_accepts_the_seven_words_trimmed() {
    for w in ["q", "wq", "q!", "qa", "qa!", "wqa", "x", " wq ", "qa!"] {
        assert!(quit_word(w), "{w}");
    }
    for w in ["Q", "qq", "q !", "quit", ""] {
        assert!(!quit_word(w), "{w}");
    }
}

#[test]
fn quit_row_is_under_millhouse_for_quit_words() {
    let a = app();
    let mut j = JumpBox {
        query: "q".into(),
        ..Default::default()
    };
    assert!(
        j.results(&a)
            .contains(&(Section::Millhouse, JumpItem::Quit, "quit".to_string()))
    );
    j.query = "layout".into();
    assert!(j.results(&a).iter().all(|(_, i, _)| *i != JumpItem::Quit));
}

#[test]
fn enter_on_a_quit_word_quits_even_when_a_ticket_matches() {
    let mut a = app();
    a.set_tickets(vec![ticket("T-0040", "q", Status::Backlog)]);
    let mut j = JumpBox {
        query: "q".into(),
        ..Default::default()
    };
    j.key(code(KeyCode::Down), &a);
    assert_eq!(
        j.key(code(KeyCode::Enter), &a),
        JumpOut::Run(JumpItem::Quit)
    );
}

#[test]
fn computer_commands_list_every_configured_name() {
    let mut a = app();
    a.computer_names = vec![crate::computers::this_computer().into(), "mini".into()];
    let mut j = JumpBox {
        query: "computer mini".into(),
        ..JumpBox::default()
    };
    let r = j.results(&a);
    assert_eq!(
        r[0],
        (
            Section::GoTo,
            JumpItem::Computer("mini".into()),
            "computer mini".into()
        )
    );
    j.query = "computer".into();
    let items: Vec<_> = j.results(&a).into_iter().map(|(_, i, _)| i).collect();
    assert!(items.contains(&JumpItem::Computer(
        crate::computers::this_computer().into()
    )));
    assert!(items.contains(&JumpItem::Computer("mini".into())));
    j.query = "computer mini".into();
    assert_eq!(
        j.key(code(KeyCode::Enter), &a),
        JumpOut::Run(JumpItem::Computer("mini".into()))
    );
}

fn names(a: &App, layout: &Layout) -> Vec<String> {
    commands(a, layout).into_iter().map(|(_, n, _)| n).collect()
}

#[test]
fn jump_lists_what_the_keys_do_only_when_it_can_act() {
    let mut a = app();
    let l = Layout::default();
    let n = names(&a, &l);
    for w in ["new ticket", "new project", "search", "keys", "mcp"] {
        assert!(n.iter().any(|x| x == w), "{w} missing in {n:?}");
    }
    // no ticket selected: no ticket commands
    assert!(
        !n.iter()
            .any(|x| x.starts_with("edit ") || x.starts_with("queue ")),
        "{n:?}"
    );
    // nothing hidden or zoomed: nothing to show, unzoom or reset
    assert!(
        !n.iter()
            .any(|x| x.starts_with("show ") || x == "unzoom" || x == "reset view to default")
    );
    assert!(n.iter().any(|x| x == "hide agents") && n.iter().any(|x| x == "zoom agents"));
    // a backlog ticket selected: open, edit, queue, move; no unqueue, PR or hand back
    a.ticket = Some("T-0031".into());
    let n = names(&a, &l);
    for w in [
        "open T-0031",
        "edit T-0031",
        "queue T-0031",
        "move T-0031 to queued",
    ] {
        assert!(n.iter().any(|x| x == w), "{w} missing in {n:?}");
    }
    assert!(
        !n.iter()
            .any(|x| x.starts_with("unqueue") || x.contains("pull request"))
    );
    assert!(!n.iter().any(|x| x.starts_with("hand ")), "{n:?}");
    // with a pull request: it can be opened
    a.tickets[0].pr_url = Some("https://github.com/acme/app/pull/3".into());
    assert!(
        names(&a, &l)
            .iter()
            .any(|x| x == "open the pull request of T-0031")
    );
    // a queued ticket: unqueue, not queue
    a.tickets[0].status = Status::Queued;
    let n = names(&a, &l);
    assert!(n.iter().any(|x| x == "unqueue T-0031") && !n.iter().any(|x| x == "queue T-0031"));
    // a working ticket: hand back and the ask-before switch
    a.tickets[0].status = Status::Working;
    let n = names(&a, &l);
    assert!(
        n.iter().any(|x| x == "hand T-0031 back to millhouse"),
        "{n:?}"
    );
    assert!(
        n.iter().any(|x| x == "ask before each step on (T-0031)"),
        "{n:?}"
    );
    // a hidden part can be shown; the last visible one cannot be hidden
    let only = Layout {
        hidden: [Part::Left, Part::Live, Part::Details]
            .into_iter()
            .collect(),
        ..Layout::default()
    };
    let n = names(&a, &only);
    assert!(n.iter().any(|x| x == "show agents") && !n.iter().any(|x| x == "hide board"));
    assert!(n.iter().any(|x| x == "reset view to default"));
}

#[test]
fn jump_box_offers_quit_by_its_word() {
    let a = app();
    let j = JumpBox {
        query: "quit".into(),
        ..JumpBox::default()
    };
    assert_eq!(j.results(&a)[0].1, JumpItem::Quit);
}

#[test]
fn edit_playbook_is_listed_only_with_a_project_selected() {
    let mut a = App::new();
    let l = Layout::default();
    let has = |a: &App| {
        commands(a, &l)
            .iter()
            .any(|(_, n, c)| n == "edit playbook" && *c == JumpCmd::Act(JumpAct::EditPlaybook))
    };
    assert!(!has(&a));
    a.project = Some("proj".into());
    assert!(has(&a));
    assert_eq!(
        JumpAct::EditPlaybook.action(),
        crate::tui::input::Action::EditPlaybook
    );
}

#[test]
fn github_token_is_listed_for_a_github_project_only() {
    let mut a = App::new();
    let l = Layout::default();
    let has = |a: &App| {
        commands(a, &l).iter().any(|(s, n, c)| {
            *s == Section::Project
                && n == "github token for proj"
                && *c == JumpCmd::Act(JumpAct::ProjectToken)
        })
    };
    a.project = Some("proj".into());
    a.set_projects(vec![
        json!({"name": "proj", "repo_url": "https://github.com/a/b.git",
        "github_token": {"link": "l", "days_left": 20}}),
    ]);
    assert!(has(&a));
    a.set_projects(vec![
        json!({"name": "proj", "repo_url": "git@gitlab.com:a/b.git",
        "github_token": {"link": "l", "days_left": 20}}),
    ]);
    assert!(!has(&a));
    assert_eq!(
        JumpAct::ProjectToken.action(),
        crate::tui::input::Action::ProjectToken
    );
}

fn working_app() -> App {
    let mut a = app();
    let t = ticket("T-0050", "Busy", Status::Working);
    a.ticket = Some(t.id.clone());
    a.set_tickets(vec![t]);
    a
}

fn row_of(j: &JumpBox, a: &App) -> usize {
    j.rows(a)
        .iter()
        .position(|r| *r == JumpRow::Item(j.sel))
        .unwrap()
}

#[test]
fn every_command_is_reachable_by_scrolling() {
    let a = working_app();
    let mut j = JumpBox::default();
    let r = j.results(&a);
    assert!(r.len() > SHOWN, "{}", r.len());
    for _ in 0..r.len() - 1 {
        j.key(code(KeyCode::Down), &a);
    }
    assert_eq!(j.sel, r.len() - 1);
    assert!(j.top + SHOWN > row_of(&j, &a));
    assert!(j.top <= row_of(&j, &a));
    assert_eq!(
        j.key(code(KeyCode::Enter), &a),
        JumpOut::Run(r.last().unwrap().1.clone())
    );
}

#[test]
fn sections_group_and_order() {
    let a = working_app();
    let j = JumpBox::default();
    let mut secs: Vec<Section> = vec![];
    for (s, _, _) in j.results(&a) {
        if secs.last() != Some(&s) {
            secs.push(s);
        }
    }
    assert_eq!(
        secs,
        [
            Section::View,
            Section::Ticket("T-0050".into()),
            Section::Project,
            Section::GoTo,
            Section::Millhouse
        ]
    );
    assert_eq!(Section::Ticket("T-0050".into()).name(), "Ticket T-0050");
    assert_eq!(Section::GoTo.name(), "Go to");
    assert_eq!(j.rows(&a)[0], JumpRow::Header("View".into()));
}

#[test]
fn section_name_matches() {
    let a = working_app();
    let mut j = JumpBox {
        query: "view".into(),
        ..JumpBox::default()
    };
    let r = j.results(&a);
    assert!(r.iter().all(|(s, _, _)| *s == Section::View));
    assert!(r.iter().any(|(_, _, n)| n == "hide board"));
    j.query = "millhouse".into();
    assert!(j.results(&a).iter().any(|(_, _, n)| n == "keys"));
}

#[test]
fn headers_are_never_selected() {
    let a = working_app();
    let mut j = JumpBox::default();
    for c in [
        KeyCode::End,
        KeyCode::PageUp,
        KeyCode::Home,
        KeyCode::PageDown,
        KeyCode::PageDown,
        KeyCode::PageUp,
        KeyCode::Down,
        KeyCode::Up,
    ] {
        j.key(code(c), &a);
        assert!(matches!(j.rows(&a)[row_of(&j, &a)], JumpRow::Item(_)));
        assert!(row_of(&j, &a) >= j.top && row_of(&j, &a) < j.top + SHOWN);
    }
    j.key(code(KeyCode::Home), &a);
    assert_eq!((j.sel, j.top), (0, 0));
}

#[test]
fn a_window_move_up_shows_the_header_of_the_section() {
    let a = working_app();
    let mut j = JumpBox::default();
    j.key(code(KeyCode::End), &a);
    for _ in 0..j.results(&a).len() {
        j.key(code(KeyCode::Up), &a);
        let r = row_of(&j, &a);
        if r > 0 && matches!(j.rows(&a)[r - 1], JumpRow::Header(_)) {
            assert!(j.top < r, "header of row {r} hidden by top {}", j.top);
        }
    }
}

#[test]
fn sel_clamps_when_query_shrinks() {
    let a = working_app();
    let mut j = JumpBox::default();
    j.key(code(KeyCode::End), &a);
    for c in "zzz".chars() {
        j.key(k(c), &a);
    }
    j.query = "keys".into();
    j.sel = 40;
    assert_eq!(
        j.key(code(KeyCode::Enter), &a),
        JumpOut::Run(JumpItem::Command(JumpCmd::Act(JumpAct::Keys)))
    );
}

#[test]
fn start_server_and_the_board_commands_depend_on_the_board_being_off() {
    use crate::computers::overview::{LinkState, Summary};
    let names = |a: &App| -> Vec<String> {
        commands(a, &Layout::default())
            .into_iter()
            .map(|(_, n, _)| n)
            .collect()
    };
    let mut a = working_app();
    let on = names(&a);
    assert!(!on.contains(&"start server".to_string()), "{on:?}");
    assert!(on.contains(&"new ticket".to_string()), "{on:?}");
    a.computer = "mini".into();
    a.off = true;
    a.overview = vec![Summary {
        state: LinkState::Off,
        ..Summary::idle("mini")
    }];
    let off = names(&a);
    assert!(off.contains(&"start server".to_string()), "{off:?}");
    for gone in ["new ticket", "new project", "search", "claude token"] {
        assert!(!off.contains(&gone.to_string()), "{gone}: {off:?}");
    }
    for kept in ["keys", "add computer", "mcp"] {
        assert!(off.contains(&kept.to_string()), "{kept}: {off:?}");
    }
}

#[test]
fn the_wheel_moves_three() {
    let a = working_app();
    let mut j = JumpBox::default();
    j.wheel(&a, true);
    assert_eq!(j.sel, 3);
    j.wheel(&a, false);
    j.wheel(&a, false);
    assert_eq!(j.sel, 0);
}

#[test]
fn the_claude_token_box_is_in_the_jump_box() {
    let a = app();
    let j = JumpBox {
        query: "claude token".into(),
        ..JumpBox::default()
    };
    assert_eq!(
        j.results(&a)[0],
        (
            Section::Millhouse,
            JumpItem::Command(JumpCmd::Act(JumpAct::ClaudeToken)),
            "claude token".to_string()
        )
    );
    assert_eq!(
        JumpAct::ClaudeToken.action(),
        crate::tui::input::Action::ClaudeToken
    );
}

#[test]
fn add_and_remove_computer_are_in_the_jump_box() {
    let mut a = app();
    a.computer_names = vec![crate::computers::this_computer().into(), "mini".into()];
    let j = JumpBox {
        query: "computer".into(),
        ..JumpBox::default()
    };
    let r: Vec<_> = j
        .results(&a)
        .into_iter()
        .filter(|(s, _, _)| *s == Section::Millhouse)
        .collect();
    assert_eq!(
        r,
        vec![
            (
                Section::Millhouse,
                JumpItem::Command(JumpCmd::Act(JumpAct::AddComputer)),
                "add computer".to_string()
            ),
            (
                Section::Millhouse,
                JumpItem::RemoveComputer("mini".into()),
                "remove computer mini".to_string()
            ),
        ]
    );
    assert_eq!(
        JumpAct::AddComputer.action(),
        crate::tui::input::Action::AddComputer
    );
}

#[test]
fn project_form_sends_the_toolchains_it_was_given() {
    let mut f = ProjectForm::new();
    f.name = "app".into();
    f.context = Context::Personal;
    f.description = "d".into();
    f.toolchains = vec!["go".into(), "zig".into()];
    let (existing, v) = f.payload().unwrap();
    assert!(!existing);
    assert_eq!(v["toolchains"], json!(["go", "zig"]));
    f.repo_url = "git@x:y/z.git".into();
    let (existing, v) = f.payload().unwrap();
    assert!(existing);
    assert_eq!(v["toolchains"], json!(["go", "zig"]));
    // none picked: the key is left out (detected for an existing repository)
    f.toolchains.clear();
    assert!(f.payload().unwrap().1.get("toolchains").is_none());
}

#[test]
fn toolchains_picker_toggles_keeps_on_enter_and_drops_on_esc() {
    let mut f = ProjectForm::new();
    f.focus = ProjectField::Toolchains;
    f.toolchains = vec!["zig".into()];
    // enter opens the picker instead of saving the form
    assert!(matches!(f.key(code(KeyCode::Enter)), FormOut::None));
    let p = f.picker.as_ref().unwrap();
    assert_eq!(p.rows.len(), crate::toolchains::CATALOG.len());
    assert_eq!(p.ids(), ["zig"]);
    f.key(k('j'));
    f.key(code(KeyCode::Down));
    f.key(k('k'));
    f.key(k(' ')); // toggles the second row
    f.key(code(KeyCode::Up));
    f.key(k(' ')); // the first row
    // esc: back, the old pick stays
    f.key(code(KeyCode::Esc));
    assert!(f.picker.is_none());
    assert_eq!(f.toolchains, ["zig"]);
    // space opens it as well; enter keeps the picks, in catalog order
    f.key(k(' '));
    assert!(f.picker.is_some());
    f.key(k(' '));
    f.key(code(KeyCode::Enter));
    assert!(f.picker.is_none());
    let want: Vec<&str> = crate::toolchains::CATALOG
        .iter()
        .map(|e| e.id)
        .filter(|id| *id == "zig" || *id == crate::toolchains::CATALOG[0].id)
        .collect();
    assert_eq!(f.toolchains.len(), 2, "{:?}", f.toolchains);
    assert_eq!(f.toolchains, want);
    // esc on the form itself still cancels
    assert!(matches!(f.key(code(KeyCode::Esc)), FormOut::Cancel));
    // enter on another field still saves
    f.focus = ProjectField::Name;
    assert!(matches!(f.key(code(KeyCode::Enter)), FormOut::Submit));
}

#[test]
fn toolchains_line_says_what_none_means() {
    let mut f = ProjectForm::new();
    assert_eq!(f.toolchains_text(), TOOLCHAINS_NONE_NEW);
    f.repo_url = "git@x:y/z.git".into();
    assert_eq!(f.toolchains_text(), TOOLCHAINS_NONE_EXISTING);
    f.toolchains = vec!["go".into(), "rust".into()];
    assert_eq!(f.toolchains_text(), "go, rust");
}

#[test]
fn jump_offers_the_selected_projects_toolchains() {
    let mut a = app();
    a.project = None;
    let n = names(&a, &Layout::default());
    assert!(!n.iter().any(|x| x.starts_with("toolchains for")), "{n:?}");
    a.project = Some("proj".into());
    let n = names(&a, &Layout::default());
    assert!(n.iter().any(|x| x == "toolchains for proj"), "{n:?}");
}

fn known(have: &[&str]) -> ContextsKnown {
    ContextsKnown {
        contexts: have.iter().map(|s| s.to_string()).collect(),
        config_path: "/h/config.toml".into(),
        default_template: "https://github.com/me/{project}.git".into(),
    }
}

#[test]
fn project_form_asks_for_a_url_only_for_a_context_the_config_lacks() {
    let mut f = ProjectForm::new();
    f.set_known(known(&["personal"]));
    f.focus = ProjectField::Context;
    assert!(!f.needs_template() && f.new_context().is_none());
    f.key(code(KeyCode::Right)); // work
    assert_eq!(f.context, Context::Work);
    assert!(f.needs_template());
    assert_eq!(f.template, "https://github.com/me/{project}.git");
    assert_eq!(
        f.new_context(),
        Some(("work".into(), "https://github.com/me/{project}.git".into()))
    );
    // Tab visits the clone url only now
    f.key(code(KeyCode::Tab));
    assert_eq!(f.focus, ProjectField::Template);
    f.key(code(KeyCode::Right)); // in a text field they move the cursor
    f.key(code(KeyCode::Tab));
    assert_eq!(f.focus, ProjectField::Description);
    f.focus = ProjectField::Context;
    f.key(code(KeyCode::Left)); // back to personal
    f.key(code(KeyCode::Tab));
    assert_eq!(f.focus, ProjectField::Description);
    assert!(template_help("work", "/h/config.toml").contains(
        "work is not in this computer's config: saving adds [contexts.work] to /h/config.toml"
    ));
}

#[test]
fn project_form_refuses_a_bad_url_for_a_new_context() {
    let mut f = ProjectForm::new();
    f.set_known(known(&["personal"]));
    f.name = "app".into();
    f.description = "d".into();
    f.context = Context::Work;
    f.template = "https://github.com/me/repo.git".into();
    assert!(f.payload().unwrap_err().contains("{project}"));
    f.template = "https://github.com/me/{project}.git".into();
    assert!(f.payload().is_ok());
    // nothing known yet: the form asks nothing extra and the server decides
    let mut g = ProjectForm::new();
    g.name = "app".into();
    g.description = "d".into();
    g.context = Context::Work;
    assert!(g.new_context().is_none() && g.payload().is_ok());
}

#[test]
fn project_form_context_only_cycles_real_contexts() {
    let mut f = ProjectForm::new();
    f.focus = ProjectField::Context;
    assert_eq!(f.context, Context::Personal);
    for _ in 0..5 {
        f.key(code(KeyCode::Right));
        assert!(matches!(f.context, Context::Personal | Context::Work));
    }
    f.key(code(KeyCode::Left));
    f.key(code(KeyCode::Left));
    assert_eq!(f.context, Context::Work, "wraps back to a real context");
    assert_eq!(
        ProjectForm::in_context(Some(Context::Work)).context,
        Context::Work
    );
    assert_eq!(ProjectForm::in_context(None).context, Context::Personal);
}

#[test]
fn project_form_skips_visibility_while_a_repository_is_given() {
    let mut f = ProjectForm::new();
    f.focus = ProjectField::RepoUrl;
    f.key(code(KeyCode::Tab));
    assert_eq!(f.focus, ProjectField::Visibility);
    f.repo_url = "git@x:y/z.git".into();
    f.focus = ProjectField::RepoUrl;
    f.key(code(KeyCode::Tab));
    assert_eq!(f.focus, ProjectField::Toolchains);
}

#[test]
fn new_ticket_starts_on_the_shown_or_the_only_project() {
    let f = TicketForm::new_ticket(vec!["a".into()], None);
    assert_eq!(f.project, "a");
    let f = TicketForm::new_ticket(vec!["a".into(), "b".into()], None);
    assert_eq!(f.project, "");
    let f = TicketForm::new_ticket(vec!["a".into(), "b".into()], Some("b"));
    assert_eq!(f.project, "b");
}

fn left(f: &mut TicketForm, n: usize) {
    for _ in 0..n {
        f.key(code(KeyCode::Left));
    }
}

#[test]
fn ticket_form_text_fields_insert_at_the_cursor() {
    let mut f = TicketForm::new_ticket(vec!["alpha".into(), "beta".into()], None);
    typ(&mut f, "Fix tle");
    left(&mut f, 2);
    typ(&mut f, "i");
    assert_eq!(f.title, "Fix tile");
    f.key(code(KeyCode::Home));
    f.key(code(KeyCode::Delete));
    assert_eq!(f.title, "ix tile");
    f.key(code(KeyCode::Tab)); // project
    typ(&mut f, "alha");
    left(&mut f, 2);
    typ(&mut f, "p");
    assert_eq!(f.project, "alpha");
    // up and down still walk the known projects
    f.key(code(KeyCode::Down));
    assert_eq!(f.project, "beta");
    f.key(code(KeyCode::Tab)); // tags
    typ(&mut f, "a,c");
    left(&mut f, 1);
    typ(&mut f, "b");
    assert_eq!(f.tags, "a,bc");
}

#[test]
fn ticket_form_priority_still_switches_with_left_and_right() {
    let mut f = TicketForm::new_ticket(vec![], None);
    f.focus = TicketField::Priority;
    f.key(code(KeyCode::Right));
    assert_eq!(f.priority, Priority::Low);
    f.key(code(KeyCode::Left));
    f.key(code(KeyCode::Left));
    assert_eq!(f.priority, Priority::High);
}

#[test]
fn project_form_text_fields_insert_at_the_cursor_and_choices_still_switch() {
    let mut f = ProjectForm::new();
    let typ = |f: &mut ProjectForm, s: &str| {
        for c in s.chars() {
            f.key(k(c));
        }
    };
    typ(&mut f, "apl");
    f.key(code(KeyCode::Left));
    typ(&mut f, "p");
    assert_eq!(f.name, "appl");
    f.key(code(KeyCode::Tab)); // context
    assert_eq!(f.focus, ProjectField::Context);
    f.key(code(KeyCode::Right));
    assert_eq!(f.context, Context::Work);
    f.key(code(KeyCode::Tab)); // description
    typ(&mut f, "hlo");
    f.key(code(KeyCode::Left));
    f.key(code(KeyCode::Left));
    typ(&mut f, "e");
    f.key(code(KeyCode::Right));
    f.key(code(KeyCode::Right));
    typ(&mut f, "!");
    assert_eq!(f.description, "helo!");
    f.key(code(KeyCode::Tab)); // repository
    assert_eq!(f.focus, ProjectField::RepoUrl);
    typ(&mut f, "u/b");
    f.key(code(KeyCode::Left));
    f.key(code(KeyCode::Left));
    typ(&mut f, "x");
    assert_eq!(f.repo_url, "ux/b");
    f.repo_url.clear();
    f.key(code(KeyCode::Tab)); // visibility
    assert_eq!(f.focus, ProjectField::Visibility);
    f.key(code(KeyCode::Left));
    assert!(f.public);
}

fn ctrl(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
}

#[test]
fn jump_box_inserts_at_the_cursor_and_keeps_home_end_for_the_list() {
    let a = app();
    let mut j = JumpBox::default();
    for c in "t-003".chars() {
        j.key(k(c), &a);
    }
    j.key(code(KeyCode::Left), &a);
    j.key(k('9'), &a);
    assert_eq!(j.query, "t-0093");
    j.key(ctrl('a'), &a);
    j.key(k('x'), &a);
    assert_eq!(j.query, "xt-0093");
    // home and end move the selection, as before
    j.key(code(KeyCode::End), &a);
    j.key(code(KeyCode::Home), &a);
    assert_eq!(j.sel, 0);
    assert_eq!(j.query.cursor(), 1);
}
