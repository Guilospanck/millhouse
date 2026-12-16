use super::*;
use std::path::PathBuf;
use std::sync::Mutex;

/// A port and its holder, all said by the test.
#[derive(Default)]
struct Fake {
    free: Mutex<bool>,
    millhouse_answers: bool,
    lock_pid: Option<u32>,
    listener: Option<Listener>,
    commands: Vec<(u32, String)>,
    /// Frees the port when SIGTERM arrives.
    dies_on_term: bool,
    signals: Mutex<Vec<(u32, bool)>>,
    dead: Mutex<bool>,
}

impl PortOps for Fake {
    fn free(&self, _: u16) -> bool {
        *self.free.lock().unwrap()
    }
    fn answers_as_millhouse(&self, _: u16) -> bool {
        self.millhouse_answers
    }
    fn lock_pid(&self) -> Option<u32> {
        self.lock_pid
    }
    fn listener(&self, _: u16) -> Option<Listener> {
        self.listener.clone()
    }
    fn command_of(&self, pid: u32) -> Option<String> {
        self.commands
            .iter()
            .find(|(p, _)| *p == pid)
            .map(|(_, c)| c.clone())
    }
    fn signal(&self, pid: u32, kill: bool) {
        self.signals.lock().unwrap().push((pid, kill));
        if self.dies_on_term || kill {
            *self.dead.lock().unwrap() = true;
            *self.free.lock().unwrap() = true;
        }
    }
    fn alive(&self, _: u32) -> bool {
        !*self.dead.lock().unwrap()
    }
}

fn listener(pid: u32, name: &str) -> Option<Listener> {
    Some(Listener {
        pid,
        name: name.into(),
    })
}

fn millhouse_holder() -> Fake {
    Fake {
        millhouse_answers: true,
        listener: listener(4242, "millhouse"),
        commands: vec![(4242, "/usr/local/bin/millhouse serve --detached".into())],
        ..Fake::default()
    }
}

const CONFIG: &str = "/home/a/.config/millhouse/config.toml";

#[test]
fn a_free_port_is_free() {
    let f = Fake {
        free: Mutex::new(true),
        ..Fake::default()
    };
    assert_eq!(inspect(&f, 7878), Held::Free);
    assert_eq!(describe(&Held::Free, 7878, Path::new(CONFIG)), None);
}

#[test]
fn a_millhouse_server_is_found_by_its_listener_and_named_with_its_pid() {
    let f = millhouse_holder();
    let held = inspect(&f, 7878);
    assert_eq!(held, Held::Millhouse { pid: Some(4242) });
    assert_eq!(
        describe(&held, 7878, Path::new(CONFIG)).unwrap(),
        "an older millhouse server (pid 4242) is still running on port 7878"
    );
}

#[test]
fn the_lock_file_pid_comes_first_when_its_command_is_millhouse() {
    let mut f = millhouse_holder();
    f.lock_pid = Some(77);
    f.commands
        .push((77, "target/release/millhouse serve".into()));
    assert_eq!(inspect(&f, 7878), Held::Millhouse { pid: Some(77) });
    // a lock pid that is not a server is not used
    f.commands[1].1 = "vim notes.md".into();
    assert_eq!(inspect(&f, 7878), Held::Millhouse { pid: Some(4242) });
}

#[test]
fn a_millhouse_that_answers_but_has_no_findable_pid_is_named_without_one() {
    let f = Fake {
        millhouse_answers: true,
        ..Fake::default()
    };
    let held = inspect(&f, 7878);
    assert_eq!(held, Held::Millhouse { pid: None });
    let text = describe(&held, 7878, Path::new(CONFIG)).unwrap();
    assert!(text.contains("older millhouse server"), "{text}");
    assert!(text.contains("pid could not be found"), "{text}");
}

#[test]
fn another_program_is_named_and_the_port_setting_is_said() {
    let f = Fake {
        listener: listener(900, "nginx"),
        commands: vec![(900, "nginx: master process".into())],
        ..Fake::default()
    };
    let held = inspect(&f, 7878);
    assert_eq!(
        held,
        Held::Other {
            program: Some("nginx".into()),
            pid: Some(900)
        }
    );
    let text = describe(&held, 7878, Path::new(CONFIG)).unwrap();
    assert!(
        text.contains("held by nginx (pid 900), not by millhouse"),
        "{text}"
    );
    assert!(text.contains("`port = <number>`"), "{text}");
    assert!(text.contains(CONFIG), "{text}");
    // nothing known at all
    let held = inspect(&Fake::default(), 7878);
    assert!(
        describe(&held, 7878, Path::new(CONFIG))
            .unwrap()
            .contains("held by another program,")
    );
}

#[test]
fn a_program_called_millhouse_that_is_not_a_server_is_not_one() {
    assert!(is_millhouse_server("/x/millhouse serve --detached"));
    assert!(is_millhouse_server("millhouse serve"));
    assert!(!is_millhouse_server("/x/millhouse tui"));
    assert!(!is_millhouse_server("vim millhouse serve"));
    assert!(!is_millhouse_server("/x/not-millhouse serve"));
    let f = Fake {
        listener: listener(5, "millhouse"),
        commands: vec![(5, "/x/millhouse tui".into())],
        ..Fake::default()
    };
    assert!(matches!(inspect(&f, 7878), Held::Other { .. }));
}

#[test]
fn stopping_signals_only_the_verified_millhouse_pid() {
    let mut f = millhouse_holder();
    f.dies_on_term = true;
    let said = stop_old(
        &f,
        7878,
        Duration::from_secs(5),
        Duration::from_secs(5),
        Duration::ZERO,
    )
    .unwrap();
    assert_eq!(said, "stopped the older millhouse server (pid 4242)");
    assert_eq!(*f.signals.lock().unwrap(), [(4242, false)]);
}

#[test]
fn a_server_that_ignores_sigterm_is_killed_after_the_grace() {
    let f = millhouse_holder();
    let said = stop_old(
        &f,
        7878,
        Duration::ZERO,
        Duration::from_secs(5),
        Duration::ZERO,
    )
    .unwrap();
    assert!(said.ends_with("with SIGKILL"), "{said}");
    assert_eq!(*f.signals.lock().unwrap(), [(4242, false), (4242, true)]);
}

#[test]
fn a_server_that_will_not_die_is_an_error_after_the_wait() {
    struct Stubborn(Fake);
    impl PortOps for Stubborn {
        fn free(&self, p: u16) -> bool {
            self.0.free(p)
        }
        fn answers_as_millhouse(&self, p: u16) -> bool {
            self.0.answers_as_millhouse(p)
        }
        fn lock_pid(&self) -> Option<u32> {
            None
        }
        fn listener(&self, p: u16) -> Option<Listener> {
            self.0.listener(p)
        }
        fn command_of(&self, p: u32) -> Option<String> {
            self.0.command_of(p)
        }
        fn signal(&self, pid: u32, kill: bool) {
            self.0.signals.lock().unwrap().push((pid, kill));
        }
        fn alive(&self, _: u32) -> bool {
            true
        }
    }
    let s = Stubborn(millhouse_holder());
    let e = stop_old(&s, 7878, Duration::ZERO, Duration::ZERO, Duration::ZERO).unwrap_err();
    assert!(e.contains("still holds port 7878"), "{e}");
}

#[test]
fn a_pid_lookup_that_misses_once_is_tried_again() {
    // `lsof` or `ps` can miss its time limit on a busy machine: the next look finds it
    struct Slow(Fake, Mutex<u32>);
    impl PortOps for Slow {
        fn free(&self, p: u16) -> bool {
            self.0.free(p)
        }
        fn answers_as_millhouse(&self, p: u16) -> bool {
            self.0.answers_as_millhouse(p)
        }
        fn lock_pid(&self) -> Option<u32> {
            None
        }
        fn listener(&self, p: u16) -> Option<Listener> {
            let mut n = self.1.lock().unwrap();
            *n += 1;
            (*n > 2).then(|| self.0.listener(p)).flatten()
        }
        fn command_of(&self, p: u32) -> Option<String> {
            self.0.command_of(p)
        }
        fn signal(&self, pid: u32, kill: bool) {
            self.0.signal(pid, kill)
        }
        fn alive(&self, p: u32) -> bool {
            self.0.alive(p)
        }
    }
    let mut f = millhouse_holder();
    f.dies_on_term = true;
    let s = Slow(f, Mutex::new(0));
    let said = stop_old(
        &s,
        7878,
        Duration::ZERO,
        Duration::from_secs(5),
        Duration::ZERO,
    )
    .unwrap();
    assert_eq!(said, "stopped the older millhouse server (pid 4242)");
    assert_eq!(*s.0.signals.lock().unwrap(), [(4242, false)]);
}

#[test]
fn another_program_is_never_signalled() {
    let f = Fake {
        listener: listener(900, "nginx"),
        commands: vec![(900, "nginx: master process".into())],
        ..Fake::default()
    };
    let e = stop_old(&f, 7878, Duration::ZERO, Duration::ZERO, Duration::ZERO).unwrap_err();
    assert!(e.contains("nginx"), "{e}");
    assert!(f.signals.lock().unwrap().is_empty());
    // a millhouse without a verified pid is not signalled either
    let f = Fake {
        millhouse_answers: true,
        listener: listener(901, "python"),
        commands: vec![(901, "python -m http.server".into())],
        ..Fake::default()
    };
    assert!(stop_old(&f, 7878, Duration::ZERO, Duration::ZERO, Duration::ZERO).is_err());
    assert!(f.signals.lock().unwrap().is_empty());
}

#[test]
fn our_own_pid_is_never_the_one_to_stop() {
    let me = std::process::id();
    let f = Fake {
        millhouse_answers: true,
        listener: listener(me, "millhouse"),
        commands: vec![(me, "millhouse serve".into())],
        ..Fake::default()
    };
    assert_eq!(inspect(&f, 7878), Held::Millhouse { pid: None });
}

#[test]
fn lsof_and_ss_output_is_read() {
    assert_eq!(
        parse_lsof("p1234\ncmillhouse\nf9\n"),
        Some(Listener {
            pid: 1234,
            name: "millhouse".into()
        })
    );
    assert_eq!(parse_lsof(""), None);
    assert_eq!(
        parse_ss("LISTEN 0 4096 127.0.0.1:7878 0.0.0.0:* users:((\"millhouse\",pid=987,fd=9))\n"),
        Some(Listener {
            pid: 987,
            name: "millhouse".into()
        })
    );
    // not allowed to see the process: no users column
    assert_eq!(parse_ss("LISTEN 0 4096 127.0.0.1:7878 0.0.0.0:*\n"), None);
}

#[test]
fn a_failed_start_is_explained_only_when_the_address_was_taken() {
    let f = millhouse_holder();
    let home = PathBuf::from("/h");
    let t = explain_failure(
        &f,
        &home,
        7878,
        "Error: Address already in use (os error 98)",
    );
    assert!(
        t.starts_with(
            "Error: Address already in use (os error 98): an older millhouse server (pid 4242)"
        ),
        "{t}"
    );
    assert!(t.contains("serve --detach --replace"), "{t}");
    assert_eq!(explain_failure(&f, &home, 7878, "disk full"), "disk full");
    // the port is free again by now: the reason stands alone
    let free = Fake {
        free: Mutex::new(true),
        ..Fake::default()
    };
    assert_eq!(
        explain_failure(&free, &home, 7878, "Address already in use"),
        "Address already in use"
    );
}

#[test]
fn the_real_lookup_sees_a_bound_port_as_held_and_a_closed_one_as_free() {
    let d = tempfile::tempdir().unwrap();
    let ports = RealPorts::new(d.path());
    // a test running beside this one can bind the port the moment it is closed: a few tries
    let freed = (0..5).any(|_| {
        let l = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = l.local_addr().unwrap().port();
        assert!(!ports.free(port));
        drop(l);
        ports.free(port)
    });
    assert!(freed);
}

/// A one-answer HTTP server on a free port: reads the request, writes `reply`.
fn answering(reply: &'static str) -> u16 {
    use std::io::{Read, Write};
    let l = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        // the probe asks twice at most
        for _ in 0..2 {
            let Ok((mut s, _)) = l.accept() else { return };
            let mut buf = [0u8; 1024];
            let _ = s.read(&mut buf);
            let _ = s.write_all(reply.as_bytes());
        }
    });
    port
}

#[test]
fn the_probe_knows_a_millhouse_server_without_its_token() {
    let d = tempfile::tempdir().unwrap();
    let ports = RealPorts::new(d.path());
    let api = answering(
        "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{\"error\":\"missing or wrong bearer token\"}",
    );
    assert!(ports.answers_as_millhouse(api));
    let page = answering("HTTP/1.1 404 Not Found\r\nConnection: close\r\n\r\n");
    assert!(!ports.answers_as_millhouse(page));
    let other = answering(
        "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n<html><title>my site</title></html>",
    );
    assert!(!ports.answers_as_millhouse(other));
}
