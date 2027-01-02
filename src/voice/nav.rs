//! Going somewhere and showing something, understood in the program: it needs no Claude, and
//! is there as soon as the words are. Only when every word of the utterance is known and it
//! can mean one thing; everything else is Claude's. Nothing here changes a ticket.

use super::phrases::words;
use super::steps::{Act, PartName, Step};

/// What there is on the board.
#[derive(Debug, Clone, Default)]
pub struct Places {
    pub projects: Vec<String>,
    /// The chosen project.
    pub project: Option<String>,
    pub tickets: Vec<String>,
    /// Tickets with an agent.
    pub agents: Vec<String>,
}

/// How a wish begins, without changing it.
const BEGIN: [&str; 12] = [
    "hey",
    "hi",
    "ok",
    "okay",
    "millhouse",
    "um",
    "uh",
    "please",
    "now",
    "lets",
    "can you",
    "could you",
];
/// Said anywhere without changing what is meant. Not "a" ("open a pull request" is a wish
/// for a new one) and not "my" (it may be half of a name).
const FILLER: [&str; 8] = ["the", "me", "please", "number", "just", "now", "um", "uh"];
const GO: [&str; 7] = [
    "go to",
    "jump to",
    "switch to",
    "take to",
    "go back to",
    "focus on",
    "focus",
];
const SHOW: [&str; 7] = [
    "open up", "open", "show", "look at", "display", "bring up", "pull up",
];
const NUMBERS: [&str; 20] = [
    "one",
    "two",
    "three",
    "four",
    "five",
    "six",
    "seven",
    "eight",
    "nine",
    "ten",
    "eleven",
    "twelve",
    "thirteen",
    "fourteen",
    "fifteen",
    "sixteen",
    "seventeen",
    "eighteen",
    "nineteen",
    "twenty",
];

/// The steps of `said`, or `None`: ask Claude.
pub fn steps(said: &str, at: &Places) -> Option<Vec<Step>> {
    let all = words(said).join(" ");
    let mut all = all.as_str();
    while let Some(rest) = BEGIN
        .iter()
        .find_map(|b| all.strip_prefix(b)?.strip_prefix(' '))
    {
        all = rest;
    }
    let w: Vec<&str> = all.split(' ').filter(|w| !FILLER.contains(w)).collect();
    let mut at = at.clone();
    let mut out: Vec<Step> = vec![];
    for wish in w.split(|w| *w == "and" || *w == "then") {
        // "and then"
        if wish.is_empty() {
            continue;
        }
        let more = one(&wish.join(" "), &at, out.last())?;
        // what comes after is said about the place gone to
        for s in &more {
            let p = match s {
                Step::GoProject { project, .. } => Some(project.as_str()),
                Step::GoTicket { ticket, .. } | Step::GoAgent { ticket, .. } => {
                    ticket.rsplit_once('/').map(|(p, _)| p)
                }
                _ => None,
            };
            if let Some(p) = p {
                at.tickets
                    .retain(|t| t.rsplit_once('/').is_some_and(|(a, _)| a == p));
                at.project = Some(p.to_string());
            }
        }
        out.extend(more);
    }
    (!out.is_empty()).then_some(out)
}

fn one(s: &str, at: &Places, before: Option<&Step>) -> Option<Vec<Step>> {
    match s {
        "zoom out" | "unzoom" | "leave zoom" | "exit zoom" => {
            return Some(vec![Step::Zoom { part: None }]);
        }
        "zoom it" | "zoom them" | "zoom in on it" | "zoom in on them" => {
            return match before {
                Some(Step::Focus { part }) => Some(vec![Step::Zoom { part: Some(*part) }]),
                _ => None,
            };
        }
        _ => {}
    }
    for z in ["zoom in on ", "zoom into ", "zoom ", "maximize "] {
        if let Some(p) = s.strip_prefix(z) {
            return Some(vec![Step::Zoom {
                part: Some(part(p)?),
            }]);
        }
    }
    for full in [" full screen", " fullscreen"] {
        if let Some(p) = s.strip_suffix(full) {
            let p = p.strip_prefix("make ").unwrap_or(p);
            return Some(vec![Step::Zoom {
                part: Some(part(p)?),
            }]);
        }
    }
    if let Some(p) = s.strip_prefix("hide ") {
        return Some(vec![Step::Hide { part: part(p)? }]);
    }
    let after = |verbs: &[&str]| {
        verbs
            .iter()
            .find_map(|v| s.strip_prefix(v)?.strip_prefix(' '))
    };
    let (what, show) = match (after(&SHOW), after(&GO)) {
        (Some(w), _) => (w, true),
        (_, Some(w)) => (w, false),
        _ => return None,
    };
    let named = project(what, at).is_some();
    if let Some(part) = part(what) {
        // a project of that name: Claude finds out which is meant
        if named {
            return None;
        }
        return Some(vec![Step::Focus { part }]);
    }
    let act = |name, ticket, project| {
        Some(vec![Step::Act {
            name,
            ticket,
            project,
        }])
    };
    match what {
        _ if named => {}
        "web version" | "web page" | "millhouse web version" | "millhouse web page" => {
            return act(Act::OpenWebPage, None, None);
        }
        "keys" | "list of keys" | "key list" | "keyboard shortcuts" | "shortcuts" => {
            return act(Act::KeyList, None, None);
        }
        "next ticket that needs" | "next one that needs" => {
            return act(Act::NextNeedsYou, None, None);
        }
        _ => {}
    }
    let (thing, of) = match what
        .split_once(" of ")
        .or_else(|| what.split_once(" for "))
        .or_else(|| what.split_once(" on "))
    {
        Some((t, o)) => (t, Some(o)),
        None => (what, None),
    };
    match thing {
        _ if named => {}
        "repo" | "repository" | "repo page" | "repository page" | "github" | "github page"
        | "gitlab page" => {
            let project = match of {
                Some(p) => Some(project(p, at)?),
                None => None,
            };
            return act(Act::OpenRepository, None, project);
        }
        "pull request" | "pr" => {
            let ticket = match of {
                Some(t) => Some(ticket(t, at)?),
                None => None,
            };
            return act(Act::OpenPullRequest, ticket, None);
        }
        "agent" => {
            let t = ticket(of?, at)?;
            return at.agents.contains(&t).then(|| {
                vec![Step::GoAgent {
                    ticket: t,
                    computer: None,
                }]
            });
        }
        _ => {}
    }
    let details = match (thing, of) {
        ("details", Some(t)) => Some(t),
        (t, None) => t.strip_suffix(" details"),
        _ => return None,
    };
    let go = |t: &str| {
        ticket(t, at)
            .map(|ticket| Step::GoTicket {
                ticket,
                computer: None,
            })
            .or_else(|| {
                project(t, at).map(|project| Step::GoProject {
                    project,
                    computer: None,
                })
            })
    };
    let to = go(details.unwrap_or(thing))?;
    // "open ticket one" is to read it
    let read = details.is_some() || show && matches!(to, Step::GoTicket { .. });
    let mut v = vec![to];
    if read {
        v.push(Step::Focus {
            part: PartName::Details,
        });
    }
    Some(v)
}

fn part(s: &str) -> Option<PartName> {
    Some(match s {
        "board" => PartName::Board,
        "agents" | "agents view" | "agents part" => PartName::Agents,
        "details" | "details part" => PartName::Details,
        "projects" | "projects part" | "list of projects" | "project list" => PartName::Projects,
        _ => return None,
    })
}

/// The project called `s`, when it is one of the board's.
fn project(s: &str, at: &Places) -> Option<String> {
    let s = s.strip_prefix("project ").unwrap_or(s);
    let s = s.strip_suffix(" project").unwrap_or(s);
    let mut all = at.projects.iter().filter(|p| words(p).join(" ") == s);
    let p = all.next()?;
    all.next().is_none().then(|| p.clone())
}

/// "ticket 3", "ticket three", "t 0003", "t3": of the chosen project, else the only one with
/// that number.
fn ticket(s: &str, at: &Places) -> Option<String> {
    let n = ["ticket ", "t ", "t"]
        .iter()
        .find_map(|p| s.strip_prefix(p))?;
    let number = |n: &str| {
        NUMBERS
            .iter()
            .position(|w| *w == n)
            .map(|i| i as u32 + 1)
            .or_else(|| n.parse::<u32>().ok())
    };
    // "ticket one's details"
    let n = number(n).or_else(|| number(n.strip_suffix('s')?))?;
    let of = |id: &str| -> Option<u32> { id.rsplit_once("T-")?.1.parse().ok() };
    let all: Vec<&String> = at.tickets.iter().filter(|t| of(t) == Some(n)).collect();
    let here = at.project.as_ref().and_then(|p| {
        all.iter()
            .find(|t| t.rsplit_once('/').map(|(a, _)| a) == Some(p.as_str()))
    });
    match (here, &all[..]) {
        (Some(t), _) => Some((*t).clone()),
        (None, [t]) => Some((*t).clone()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn at() -> Places {
        let v = |s: &[&str]| s.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        Places {
            projects: v(&["elyria", "paper-trail"]),
            project: Some("paper-trail".into()),
            tickets: v(&[
                "paper-trail/T-0001",
                "elyria/T-0001",
                "elyria/T-0003",
                "elyria/T-0007",
                "other/T-0007",
            ]),
            agents: v(&["elyria/T-0003"]),
        }
    }

    fn got(said: &str) -> Value {
        json!(steps(said, &at()))
    }

    #[test]
    fn going_and_showing_need_no_claude() {
        let ticket = |t: &str| json!({"do": "go_ticket", "ticket": t, "computer": null});
        let focus = |p: &str| json!({"do": "focus", "part": p});
        let zoom = |p: Value| json!({"do": "zoom", "part": p});
        let act = |n: &str, t: Value, p: Value| json!({"do": "act", "name": n, "ticket": t, "project": p});
        let one = ticket("paper-trail/T-0001");
        for (said, want) in [
            (
                "Open the ticket one details.",
                json!([one, focus("details")]),
            ),
            (
                "Open the details of Ticket 1.",
                json!([one, focus("details")]),
            ),
            (
                "Show me ticket one's details",
                json!([one, focus("details")]),
            ),
            (
                "Could you open T-0001, please?",
                json!([one, focus("details")]),
            ),
            ("Go to ticket three.", json!([ticket("elyria/T-0003")])),
            (
                "Show me the agents, and then zoom them.",
                json!([focus("agents"), zoom(json!("agents"))]),
            ),
            ("Zoom out", json!([zoom(Value::Null)])),
            ("Make the board full screen", json!([zoom(json!("board"))])),
            (
                "Go to the project elyria and show the details",
                json!([{"do": "go_project", "project": "elyria", "computer": null}, focus("details")]),
            ),
            (
                "Hey millhouse, go to elyria and open ticket one",
                json!([
                    {"do": "go_project", "project": "elyria", "computer": null},
                    ticket("elyria/T-0001"),
                    focus("details"),
                ]),
            ),
            (
                "Okay, go to paper trail.",
                json!([{"do": "go_project", "project": "paper-trail", "computer": null}]),
            ),
            (
                "open the agent on ticket three",
                json!([{"do": "go_agent", "ticket": "elyria/T-0003", "computer": null}]),
            ),
            (
                "open the GitHub page of elyria",
                json!([act("open_repository", Value::Null, json!("elyria"))]),
            ),
            (
                "Open the repo.",
                json!([act("open_repository", Value::Null, Value::Null)]),
            ),
            (
                "open the pull request of ticket 3",
                json!([act(
                    "open_pull_request",
                    json!("elyria/T-0003"),
                    Value::Null
                )]),
            ),
            (
                "Open the millhouse web version.",
                json!([act("open_web_page", Value::Null, Value::Null)]),
            ),
        ] {
            assert_eq!(got(said), want, "{said}");
        }
    }

    #[test]
    fn a_project_with_the_name_of_a_part_is_claudes() {
        let mut p = at();
        p.projects = vec!["board".into(), "github".into()];
        for said in ["open the board", "open github page of elyria"] {
            assert_eq!(steps(said, &p), None, "{said}");
        }
    }

    /// One unknown word, or two things it can be, and it is Claude's.
    #[test]
    fn anything_else_is_claudes() {
        for said in [
            "",
            "and",
            "the",
            "Zoom them",
            "Don't open ticket one",
            "Open ticket one and move it to done",
            "Open ticket seven",
            "Open ticket nine",
            "Open the agent on ticket one",
            "Go to Deliria",
            "Open ticket one, no, two",
            "Go to elyria and open ticket nine",
            "Go to paper trail and open ticket three",
            "Can you see the board?",
            "open a pull request",
            "open the millhouse repo",
            "go to my trail",
            "zoom the board, no wait, the details",
            "I will open the board meeting",
            "show the board to Anna",
            "open the details of the contract",
            "close the pull request of ticket 3",
            "remove the project elyria",
            "queue ticket one",
            "what are the agents doing",
            "open the door",
            "tell the agent on ticket three to open the repo",
        ] {
            assert_eq!(got(said), Value::Null, "{said}");
        }
    }
}
