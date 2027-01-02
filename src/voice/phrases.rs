//! The few phrases matched in the program, on the whole utterance: they do not wait for
//! Claude, and a yes can only come from here (or from the keyboard).

use super::steps::{Direction, Step};

/// What kind of yes an utterance is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reply {
    Yes,
    /// A yes that also says what: "yes, remove it".
    YesRemove,
    YesReplace,
    No,
    Stop,
    /// Close the microphone.
    Mute,
}

/// Lower case words without punctuation.
pub fn words(s: &str) -> Vec<String> {
    s.to_lowercase()
        .replace(['\'', '’'], "")
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(String::from)
        .collect()
}

/// "Okay" is no yes: Whisper writes it for noise.
pub fn reply(s: &str) -> Option<Reply> {
    let w = words(s);
    match w.join(" ").as_str() {
        "yes" | "yeah" | "yep" | "yes please" | "yes do it" | "do it" | "confirm"
        | "yes confirm" | "send it" | "yes send it" | "yes send" | "yes save it" | "yes yes" => {
            return Some(Reply::Yes);
        }
        "no" | "nope" | "no thanks" | "no thank you" | "no dont" | "dont" | "no cancel"
        | "cancel" | "no no" | "never mind" | "nevermind" => return Some(Reply::No),
        "stop" | "stop it" | "stop stop" => return Some(Reply::Stop),
        "stop listening"
        | "mute"
        | "mute the microphone"
        | "mute the mic"
        | "turn off the microphone"
        | "turn the microphone off" => return Some(Reply::Mute),
        _ => {}
    }
    // "yes, remove it", "yes, delete the project": short, and nothing that turns it around
    let first = w.first().map(String::as_str);
    if matches!(first, Some("yes" | "yeah")) && w.len() <= 4 {
        let fine = |x: &String| {
            [
                "it", "the", "that", "please", "project", "computer", "context", "token",
            ]
            .contains(&x.as_str())
        };
        if matches!(w[1].as_str(), "remove" | "delete") && w[2..].iter().all(fine) {
            return Some(Reply::YesRemove);
        }
        if w[1] == "replace" && w[2..].iter().all(fine) {
            return Some(Reply::YesReplace);
        }
    }
    None
}

/// A step that needs no Claude.
pub fn step(s: &str) -> Option<Step> {
    let go = |direction| {
        Some(Step::Select {
            direction,
            count: 1,
        })
    };
    match words(s).join(" ").as_str() {
        "down" | "next" => go(Direction::Down),
        "up" | "previous" => go(Direction::Up),
        "left" => go(Direction::Left),
        "right" => go(Direction::Right),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_whole_yes_is_a_yes() {
        for s in ["Yes.", "yes, please", "Yeah!", "Send it."] {
            assert_eq!(reply(s), Some(Reply::Yes), "{s}");
        }
        for s in [
            "Okay.",
            "OK",
            "Thank you.",
            "yes but not now",
            "yes, go to the board",
            "yes remove it from the list of things I like",
            "yes, do not remove it",
            "",
        ] {
            assert_eq!(reply(s), None, "{s}");
        }
        assert_eq!(reply("Yes, remove it."), Some(Reply::YesRemove));
        assert_eq!(reply("Yes, delete the project."), Some(Reply::YesRemove));
        assert_eq!(reply("yes replace the token"), Some(Reply::YesReplace));
        assert_eq!(reply("No, don't!"), Some(Reply::No));
        assert_eq!(reply("Stop."), Some(Reply::Stop));
        assert_eq!(reply("Stop listening."), Some(Reply::Mute));
    }

    #[test]
    fn short_moves_do_not_wait_for_claude() {
        assert!(matches!(
            step("Down."),
            Some(Step::Select {
                direction: Direction::Down,
                count: 1
            })
        ));
        assert_eq!(step("down to the queue"), None);
    }
}
