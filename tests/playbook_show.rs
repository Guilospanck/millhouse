use std::process::{Command, Output};
use tempfile::TempDir;

fn show(home: &TempDir, id: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_millhouse"))
        .args(["playbook", "show", id])
        .env("MILLHOUSE_HOME", home.path())
        .output()
        .unwrap()
}

fn show_project(home: &TempDir, name: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_millhouse"))
        .args(["playbook", "show", "--project", name])
        .env("MILLHOUSE_HOME", home.path())
        .output()
        .unwrap()
}

fn register(home: &TempDir, name: &str) {
    let projects = home.path().join("projects");
    std::fs::create_dir_all(&projects).unwrap();
    std::fs::write(
        projects.join(format!("{name}.toml")),
        "context = \"personal\"\ncreated_at = \"2026-11-21T10:00:00Z\"\n",
    )
    .unwrap();
}

fn home_with_ticket() -> TempDir {
    let home = TempDir::new().unwrap();
    let tickets = home.path().join("tickets");
    std::fs::create_dir(&tickets).unwrap();
    std::fs::write(
        home.path().join("config.toml"),
        format!("tickets_dir = {:?}\n", tickets.display().to_string()),
    )
    .unwrap();
    write_ticket(&tickets, "millhouse");
    register(&home, "millhouse");
    home
}

/// Ticket 1 of `project`; the folder is its project.
fn write_ticket(tickets: &std::path::Path, project: &str) {
    std::fs::create_dir_all(tickets.join(project)).unwrap();
    std::fs::write(
        tickets.join(project).join("T-0001.md"),
        "+++\ntitle = \"t\"\ncontext = \"personal\"\n+++\nbody\n",
    )
    .unwrap();
}

#[test]
fn shows_fitting_file_and_steps() {
    let home = home_with_ticket();
    let pb = home.path().join("playbooks");
    std::fs::create_dir(&pb).unwrap();
    std::fs::write(
        pb.join("millhouse.toml"),
        "[[after]]\nrun = \"cargo test\"\n",
    )
    .unwrap();
    let out = show(&home, "millhouse/T-0001");
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("file: millhouse.toml"), "{text}");
    assert!(text.contains("after  cargo test  (run)"), "{text}");
    // The pull request is opened last, after every check.
    assert!(text.contains("5. last  pull request  (built-in)"), "{text}");
    assert!(text.contains("retries: 2"), "{text}");
}

#[test]
fn built_in_steps_end_with_the_pull_request() {
    let home = home_with_ticket();
    let out = show(&home, "millhouse/T-0001");
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("3. check  check-result  (built-in)"),
        "{text}"
    );
    assert!(text.contains("4. last  pull request  (built-in)"), "{text}");
}

#[test]
fn no_files_and_no_writes() {
    let home = home_with_ticket();
    let out = show(&home, "millhouse/T-0001");
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("no playbook for this project"), "{text}");
    assert!(text.contains("retries: 0"), "{text}");
    assert!(!home.path().join("playbooks").exists());
}

#[test]
fn broken_file_and_unknown_ticket_exit_1() {
    let home = home_with_ticket();
    let pb = home.path().join("playbooks");
    std::fs::create_dir(&pb).unwrap();
    std::fs::write(pb.join("millhouse.toml"), "atfer = 1\n").unwrap();
    let out = show(&home, "millhouse/T-0001");
    assert_eq!(out.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("playbook millhouse.toml:"),
        "{out:?}"
    );
    let out = show(&home, "millhouse/T-0099");
    assert_eq!(out.status.code(), Some(1));
}

#[test]
fn a_match_table_is_refused() {
    let home = home_with_ticket();
    let pb = home.path().join("playbooks");
    std::fs::create_dir(&pb).unwrap();
    std::fs::write(pb.join("millhouse.toml"), "match = { project = \"a\" }\n").unwrap();
    let out = show(&home, "millhouse/T-0001");
    assert_eq!(out.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("playbooks are per project now"),
        "{out:?}"
    );
}

#[test]
fn show_by_project_prints_the_file_and_the_steps() {
    let home = home_with_ticket();
    register(&home, "x");
    let pb = home.path().join("playbooks");
    std::fs::create_dir(&pb).unwrap();
    std::fs::write(pb.join("x.toml"), "[[after]]\nrun = \"cargo test\"\n").unwrap();
    let out = show_project(&home, "x");
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("file: x.toml"), "{text}");
    assert!(text.contains("after  cargo test  (run)"), "{text}");
}

#[test]
fn show_by_unknown_project_exits_1() {
    let home = home_with_ticket();
    let out = show_project(&home, "nope");
    assert_eq!(out.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("no project named \"nope\""),
        "{out:?}"
    );
}

#[test]
fn show_needs_a_ticket_or_a_project() {
    let home = home_with_ticket();
    let out = Command::new(env!("CARGO_BIN_EXE_millhouse"))
        .args(["playbook", "show"])
        .env("MILLHOUSE_HOME", home.path())
        .output()
        .unwrap();
    assert!(!out.status.success());
}

#[test]
fn files_for_no_project_are_listed_as_ignored() {
    let home = home_with_ticket();
    register(&home, "x");
    let pb = home.path().join("playbooks");
    std::fs::create_dir(&pb).unwrap();
    std::fs::write(pb.join("x.toml"), "").unwrap();
    std::fs::write(pb.join("ghost.toml"), "nonsense =").unwrap();
    std::fs::write(pb.join("notes.md"), "").unwrap();
    let out = show_project(&home, "x");
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.ends_with("ignored (no such project): ghost.toml\n"),
        "{text}"
    );
    assert!(!text.contains("notes.md"), "{text}");
}

#[test]
fn a_ticket_uses_only_its_projects_file() {
    let home = home_with_ticket();
    let pb = home.path().join("playbooks");
    std::fs::create_dir(&pb).unwrap();
    std::fs::write(pb.join("other.toml"), "[[after]]\nrun = \"make\"\n").unwrap();
    let out = show(&home, "millhouse/T-0001");
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("no playbook for this project"), "{text}");
    assert!(!text.contains("make"), "{text}");
}

#[test]
fn ticket_with_an_unregistered_project_exits_1() {
    let home = home_with_ticket();
    std::fs::remove_file(home.path().join("projects/millhouse.toml")).unwrap();
    register(&home, "other");
    let out = show(&home, "millhouse/T-0001");
    assert_eq!(out.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("no project named \"millhouse\""),
        "{out:?}"
    );
}

#[test]
fn a_ticket_project_in_another_case_uses_the_registered_file() {
    let home = home_with_ticket();
    std::fs::remove_file(home.path().join("projects/millhouse.toml")).unwrap();
    register(&home, "MillHouse");
    let pb = home.path().join("playbooks");
    std::fs::create_dir(&pb).unwrap();
    std::fs::write(pb.join("MillHouse.toml"), "").unwrap();
    let out = show(&home, "millhouse/T-0001");
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("file: MillHouse.toml"), "{text}");
}

#[test]
fn a_full_ticket_name_finds_its_project() {
    let home = home_with_ticket();
    write_ticket(&home.path().join("tickets"), "p");
    register(&home, "p");
    let pb = home.path().join("playbooks");
    std::fs::create_dir(&pb).unwrap();
    std::fs::write(pb.join("p.toml"), "[[after]]\nrun = \"make\"\n").unwrap();
    let out = show(&home, "p/T-0001");
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("file: p.toml"), "{text}");
    assert!(text.contains("after  make  (run)"), "{text}");
}

#[test]
fn a_bare_ticket_id_is_refused_with_the_hint() {
    let home = home_with_ticket();
    let out = show(&home, "T-0001");
    assert_eq!(out.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("give the project too: <project>/T-0001"),
        "{out:?}"
    );
}
