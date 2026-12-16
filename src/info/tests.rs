use super::*;
use crate::mcp_admin::{ClaudeState, OshState};

const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn facts() -> Facts {
    Facts {
        millhouse: MillhouseFacts {
            version: "0.4.0".into(),
            binary: Some("/opt/homebrew/bin/millhouse".into()),
            home: "/home/a/.config/millhouse".into(),
            tickets_dir: Some("/home/a/tickets".into()),
            tickets_note: None,
        },
        computer: "this - a/Linux".into(),
        server: ServerFacts {
            running: true,
            pid: Some(4242),
            listen: "127.0.0.1:7878".into(),
            url: "http://127.0.0.1:7878/".into(),
            answers: Some(true),
            token_file: "/home/a/.config/millhouse/token".into(),
        },
        osh: OshFacts {
            path: Some("/home/a/.local/bin/osh".into()),
            version: Some("0.9.0".into()),
            needed: "0.9.0".into(),
            older: Some(false),
            doctor_ok: Some(true),
            doctor_note: None,
            container_runtime: "docker, running".into(),
            mcp: Some(OshState {
                on: true,
                listen: Some("127.0.0.1:17800".into()),
                clients: Some(2),
                error: None,
            }),
            token_file: "/home/a/.config/millhouse/osh-token".into(),
        },
        claude: ClaudeFacts {
            path: Some("/home/a/.local/bin/claude".into()),
            version: Some("2.1.0 (Claude Code)".into()),
            registered: Some(ClaudeState {
                registered: true,
                scope: Some("user".into()),
                points_here: true,
                helper_ok: true,
                error: None,
            }),
        },
        other_computers: OtherComputers {
            names: vec!["mini".into(), "studio".into()],
            error: None,
        },
    }
}

#[test]
fn the_text_is_one_aligned_line_per_fact() {
    let text = render(&facts());
    let expected = "\
millhouse          0.4.0  /opt/homebrew/bin/millhouse
config             /home/a/.config/millhouse
tickets            /home/a/tickets
computer           this - a/Linux
server             running (pid 4242), listening on 127.0.0.1:7878, answers
web page           http://127.0.0.1:7878/
token file         /home/a/.config/millhouse/token (the token is not shown)
osh                /home/a/.local/bin/osh, 0.9.0
osh doctor         passes
container runtime  docker, running
osh mcp            on, listening on 127.0.0.1:17800, 2 clients
osh token          /home/a/.config/millhouse/osh-token (the token is not shown)
claude             /home/a/.local/bin/claude, 2.1.0 (Claude Code)
claude mcp         millhouse is registered, pointing at this server
computers          2 other: mini, studio (millhouse computers list; no network calls here, millhouse computers add checks one over ssh)
";
    assert_eq!(text, expected);
    // every value starts in the same column
    for l in text.lines() {
        assert_eq!(l.as_bytes()[18], b' ', "{l}");
        assert_ne!(l.as_bytes()[19], b' ', "{l}");
    }
}

#[test]
fn what_could_not_be_looked_at_is_that_lines_state() {
    let mut f = facts();
    f.millhouse.tickets_dir = None;
    f.millhouse.tickets_note = Some("no config at /h/config.toml".into());
    f.server.running = false;
    f.server.pid = None;
    f.server.answers = None;
    f.osh.version = Some("0.6.0".into());
    f.osh.older = Some(true);
    f.osh.container_runtime =
        crate::runtime_hint::info_line(&crate::runtime_hint::RuntimeState::NotRunning);
    f.osh.doctor_ok = Some(false);
    f.osh.doctor_note = Some("MISSING  openshell".into());
    f.osh.mcp = Some(OshState {
        on: false,
        listen: None,
        clients: None,
        error: Some("no answer in 4 s".into()),
    });
    f.claude.path = None;
    f.other_computers = OtherComputers {
        names: vec![],
        error: Some("computers.toml: bad".into()),
    };
    let t = render(&f);
    assert!(
        t.contains("tickets            unknown (no config at /h/config.toml)"),
        "{t}"
    );
    assert!(
        t.contains("not running (would listen on 127.0.0.1:7878); not asked (no token file)"),
        "{t}"
    );
    assert!(
        t.contains("0.6.0, older than millhouse needs (0.9.0)"),
        "{t}"
    );
    assert!(t.contains("fails: MISSING  openshell"), "{t}");
    assert!(
        t.contains("container runtime  not running (image builds need it; VM sandboxes do not)"),
        "{t}"
    );
    assert!(
        t.contains("osh mcp            unknown (no answer in 4 s)"),
        "{t}"
    );
    assert!(t.contains("claude             not found"), "{t}");
    assert!(!t.contains("claude mcp"), "{t}");
    assert!(t.contains("unreadable (computers.toml: bad)"), "{t}");
}

#[test]
fn an_unregistered_or_misdirected_claude_says_so() {
    let mut f = facts();
    f.claude.registered = Some(ClaudeState {
        registered: false,
        scope: None,
        points_here: false,
        helper_ok: false,
        error: None,
    });
    assert!(render(&f).contains("millhouse is not registered"));
    f.claude.registered = Some(ClaudeState {
        registered: true,
        scope: None,
        points_here: false,
        helper_ok: true,
        error: None,
    });
    assert!(render(&f).contains("points at another server"));
}

#[test]
fn no_token_is_in_the_text_or_the_json() {
    // the facts hold paths only: whatever the token files say never reaches them
    let f = facts();
    let json = serde_json::to_string(&f).unwrap();
    for text in [render(&f), json.clone()] {
        assert!(!text.contains(TOKEN), "{text}");
        assert!(!text.to_lowercase().contains("bearer"), "{text}");
    }
    assert!(json.contains("\"token_file\":\"/home/a/.config/millhouse/token\""));
}

#[test]
fn doctor_says_what_is_wrong() {
    let o = |code: Option<i32>, out: &str| Captured {
        code,
        stdout: out.into(),
        ..Default::default()
    };
    assert_eq!(doctor(&o(Some(0), "ok\n")), (true, None));
    assert_eq!(
        doctor(&o(Some(1), "ok ssh\nMISSING  openshell\nBROKEN  docker\n")),
        (false, Some("MISSING  openshell; BROKEN  docker".into()))
    );
    assert_eq!(
        doctor(&o(Some(3), "")),
        (false, Some("exited with 3".into()))
    );
}
