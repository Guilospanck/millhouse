//! macOS notifications for toasts, posted while the terminal window is not in front.

use super::toasts::Toast;
use std::process::{Command, Stdio};

pub trait Notifier {
    fn post(&self, title: &str, body: &str);
}

/// Posts through `osascript`; nothing off macOS. Does not wait for it, ignores errors.
#[derive(Clone, Copy)]
pub struct Osascript;

impl Notifier for Osascript {
    fn post(&self, title: &str, body: &str) {
        if !cfg!(target_os = "macos") {
            return;
        }
        let mut cmd = Command::new("osascript");
        cmd.args(osascript_args(title, body));
        spawn_and_reap(cmd);
    }
}

/// Start the command without waiting for it; a detached thread waits for it so it does not
/// stay a zombie. The thread's handle is returned (`None` when the command did not start).
fn spawn_and_reap(mut cmd: Command) -> Option<std::thread::JoinHandle<()>> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    Some(std::thread::spawn(move || {
        let _ = child.wait();
    }))
}

/// The arguments of `osascript`: the script is fixed and the title and body come after it
/// as `argv` items, so no text is ever spliced into the script.
pub fn osascript_args(title: &str, body: &str) -> Vec<String> {
    [
        "-e",
        "on run argv",
        "-e",
        "display notification (item 2 of argv) with title (item 1 of argv)",
        "-e",
        "end run",
        title,
        body,
    ]
    .map(String::from)
    .to_vec()
}

/// Post each new toast when a focus event said the window is not in front. `None` (no
/// focus event yet) counts as in front.
pub fn announce(notifier: &dyn Notifier, focused: Option<bool>, toasts: &[Toast]) {
    if focused != Some(false) {
        return;
    }
    for t in toasts {
        notifier.post("millhouse", &t.text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::toasts::{Kind, Target};
    use std::cell::RefCell;

    #[derive(Default)]
    struct Fake(RefCell<Vec<(String, String)>>);

    impl Notifier for Fake {
        fn post(&self, title: &str, body: &str) {
            self.0.borrow_mut().push((title.into(), body.into()));
        }
    }

    fn toast(text: &str) -> Toast {
        Toast {
            kind: Kind::NeedsYou,
            text: text.into(),
            target: Target::Project("p".into()),
        }
    }

    #[test]
    fn the_text_is_an_argv_item_never_part_of_the_script() {
        let body = "a \"b\" \\ c\nd";
        let want: Vec<String> = [
            "-e",
            "on run argv",
            "-e",
            "display notification (item 2 of argv) with title (item 1 of argv)",
            "-e",
            "end run",
            "millhouse",
            body,
        ]
        .map(String::from)
        .to_vec();
        assert_eq!(osascript_args("millhouse", body), want);
    }

    #[test]
    fn posts_only_when_a_focus_event_said_not_in_front() {
        let ts = [toast("one"), toast("two")];
        for focused in [None, Some(true)] {
            let f = Fake::default();
            announce(&f, focused, &ts);
            assert!(f.0.borrow().is_empty(), "{focused:?}");
        }
        let f = Fake::default();
        announce(&f, Some(false), &ts);
        assert_eq!(
            *f.0.borrow(),
            vec![
                ("millhouse".to_string(), "one".to_string()),
                ("millhouse".to_string(), "two".to_string())
            ]
        );
    }

    #[test]
    fn a_spawned_command_is_reaped_by_its_thread() {
        let t = spawn_and_reap(Command::new("true")).expect("true starts");
        t.join()
            .expect("the reaping thread ends after the child exited");
        assert!(spawn_and_reap(Command::new("/no/such/program")).is_none());
    }

    #[test]
    fn focus_events_set_focused() {
        use crossterm::event::Event;
        let mut app = crate::tui::state::App::new();
        assert_eq!(app.focused, None);
        crate::tui::run::note_focus(&mut app, &Event::FocusLost);
        assert_eq!(app.focused, Some(false));
        crate::tui::run::note_focus(&mut app, &Event::FocusGained);
        assert_eq!(app.focused, Some(true));
    }
}
