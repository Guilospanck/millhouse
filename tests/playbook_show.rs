use std::process::{Command, Output};
use tempfile::TempDir;

fn show(home: &TempDir, id: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_millhouse"))
        .args(["playbook", "show", id])
        .env("MILLHOUSE_HOME", home.path())
        .output()
        .unwrap()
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
    std::fs::write(
        tickets.join("T-0001.md"),
        "+++\ntitle = \"t\"\nproject = \"millhouse\"\ncontext = \"personal\"\n+++\nbody\n",
    )
    .unwrap();
    home
}

#[test]
fn shows_fitting_file_and_steps() {
    let home = home_with_ticket();
    let pb = home.path().join("playbooks");
    std::fs::create_dir(&pb).unwrap();
    std::fs::write(
        pb.join("m.toml"),
        "match = { project = \"millhouse\" }\n[[after]]\nrun = \"cargo test\"\n",
    )
    .unwrap();
    let out = show(&home, "T-0001");
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("files: m.toml"), "{text}");
    assert!(text.contains("after  cargo test  (run)"), "{text}");
    // The pull request is opened last, after every check.
    assert!(text.contains("5. last  pull request  (built-in)"), "{text}");
    assert!(text.contains("retries: 2"), "{text}");
}

#[test]
fn built_in_steps_end_with_the_pull_request() {
    let home = home_with_ticket();
    let out = show(&home, "T-0001");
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
    let out = show(&home, "T-0001");
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("no playbook files fit"), "{text}");
    assert!(text.contains("retries: 0"), "{text}");
    assert!(!home.path().join("playbooks").exists());
}

#[test]
fn broken_file_and_unknown_ticket_exit_1() {
    let home = home_with_ticket();
    let pb = home.path().join("playbooks");
    std::fs::create_dir(&pb).unwrap();
    std::fs::write(pb.join("bad.toml"), "atfer = 1\n").unwrap();
    let out = show(&home, "T-0001");
    assert_eq!(out.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("playbook bad.toml:"),
        "{out:?}"
    );
    let out = show(&home, "T-0099");
    assert_eq!(out.status.code(), Some(1));
}

#[test]
fn match_context_is_the_project_context() {
    // The ticket file's stray `context = "personal"` is ignored: its project is `work`.
    let home = home_with_ticket();
    let projects = home.path().join("projects");
    std::fs::create_dir(&projects).unwrap();
    std::fs::write(
        projects.join("millhouse.toml"),
        "context = \"work\"\ncreated_at = \"2026-11-21T10:00:00Z\"\n",
    )
    .unwrap();
    let pb = home.path().join("playbooks");
    std::fs::create_dir(&pb).unwrap();
    std::fs::write(
        pb.join("w.toml"),
        "match = { context = \"work\" }\n[[after]]\nrun = \"cargo test\"\n",
    )
    .unwrap();
    std::fs::write(
        pb.join("p.toml"),
        "match = { context = \"personal\" }\n[[after]]\nrun = \"make\"\n",
    )
    .unwrap();
    let out = show(&home, "T-0001");
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("files: w.toml"), "{text}");
    assert!(!text.contains("p.toml"), "{text}");
}
