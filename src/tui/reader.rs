//! The transcript reader: a full-screen overlay with one step's transcript. A saved step is
//! paged from the server as the reader nears the end of what is loaded; a running shell step
//! shows its live output from `app.agents` and follows new lines. Plain shell output is one
//! line per output event; a Claude step goes through the feed renderer.

use super::agents::{AgentKey, Agents};
use super::layout::Part;
use super::state::App;
use super::steps::{RunRef, StepRow, run_time};
use super::theme;
use super::view::{FeedView, feed_lines};
use crate::live::Event;
use crate::transcripts::FORMAT_SHELL;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::text::Line;
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::time::Instant;

/// Events fetched per page of a saved step.
pub const PAGE: usize = 200;
/// The next page is wanted once the screen is this many lines from the end of what is loaded.
const AHEAD: usize = 40;
/// Lines the wheel moves.
const WHEEL: usize = 3;

/// Where the transcript comes from.
#[derive(Debug, Clone, PartialEq)]
pub enum Source {
    /// A saved step: its run's start stamp and file; `shell` is plain output.
    Saved {
        started: String,
        file: String,
        shell: bool,
    },
    /// A shell step that is running: `app.agents[ticket]`.
    Live,
    /// A step with nothing saved.
    Nothing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Nav {
    First,
    Next,
    Prev,
}

/// What a key did to the reader.
#[derive(Debug, PartialEq, Eq)]
pub enum Out {
    Stay,
    Close,
}

type Rendered = (usize, usize, Vec<Line<'static>>);

pub struct Reader {
    pub ticket: String,
    pub title: String,
    pub source: Source,
    /// The part that had the focus when the reader opened; `esc` gives it back.
    pub focus: Part,
    /// A saved step's events as fetched so far.
    pub events: Vec<Event>,
    /// The `after` of the next page; None when everything is loaded (or a page failed).
    pub next: Option<u64>,
    pub loading: bool,
    pub error: Option<String>,
    /// First line shown. Set by the drawing, which clamps it to the text.
    pub scroll: Cell<usize>,
    /// Kept at the last line, as new text comes.
    pub pin_end: Cell<bool>,
    /// Set by the drawing: the screen is near the end of what is loaded.
    pub near_end: Cell<bool>,
    /// Rows of text on screen (set by the drawing).
    pub height: Cell<usize>,
    /// The search being typed.
    pub typing: Option<String>,
    pub query: String,
    nav: Cell<Option<Nav>>,
    /// The line of the current match and how many lines match (set by the drawing).
    pub current: Cell<Option<usize>>,
    pub found: Cell<usize>,
    /// The current match's number among the matches, from 1.
    pub rank: Cell<Option<usize>>,
    /// Lines for (width, events), kept while neither changes.
    cache: RefCell<Option<Rendered>>,
}

/// Events of the shell step running now: those after the step's own marker.
fn live_events<'a>(app: &'a App, ticket: &str) -> Vec<&'a Event> {
    let Some(a) = app.agents.get(ticket) else {
        return vec![];
    };
    let events: Vec<&Event> = a.events_for(&AgentKey::Main).collect();
    let from = events
        .iter()
        .rposition(|e| matches!(e, Event::Step { .. }))
        .map_or(0, |i| i + 1);
    events[from..].to_vec()
}

/// An output line cut into rows of at most `w` characters.
fn rows_of(text: &str, w: usize, style: ratatui::style::Style) -> Vec<Line<'static>> {
    let clean: String = text.chars().filter(|c| !c.is_control()).collect();
    if clean.is_empty() {
        return vec![Line::raw("")];
    }
    let chars: Vec<char> = clean.chars().collect();
    chars
        .chunks(w.max(1))
        .map(|c| Line::styled(c.iter().collect::<String>(), style))
        .collect()
}

fn plain_lines(events: &[&Event], w: usize) -> Vec<Line<'static>> {
    let mut out = vec![];
    for e in events {
        match e {
            Event::Output { text, stream, .. } => {
                let style = if stream == "stderr" {
                    theme::fg(theme::FAILED)
                } else {
                    theme::text()
                };
                for l in text.split('\n') {
                    out.extend(rows_of(l, w, style));
                }
            }
            Event::Note { text, .. } => out.extend(rows_of(text, w, theme::faint())),
            _ => {}
        }
    }
    out
}

fn session_lines(events: &[Event], w: usize) -> Vec<Line<'static>> {
    let mut agents = Agents::untimed();
    for e in events {
        agents.apply(e);
    }
    // Everything opened: a reader shows a tool's whole output.
    let open: BTreeSet<u64> = events.iter().filter_map(crate::follow::seq_of).collect();
    let view = FeedView {
        width: w,
        open: &open,
        cursor: None,
        now: Instant::now(),
        queued: &[],
        notice: None,
        offset_secs: None,
    };
    feed_lines(&agents, &AgentKey::Main, &view)
}

fn text_of(l: &Line) -> String {
    l.spans.iter().map(|s| s.content.as_ref()).collect()
}

impl Reader {
    /// Open the reader on a step row (what the steps summary's `enter` asked for).
    pub fn open(app: &App, ticket: &str, row: &StepRow, focus: Part) -> Reader {
        let started = match (&row.saved, &row.run) {
            (Some((s, _)), _) | (None, RunRef::Earlier(s)) => Some(s.clone()),
            _ => super::steps::run_start(app, ticket).map(String::from),
        };
        let when = started.as_deref().map_or("now".into(), run_time);
        let title = format!("{ticket} · {} · try {} · {when}", row.name, row.attempt);
        let source = match &row.saved {
            Some((started, file)) => {
                let shell = app
                    .runs
                    .get(ticket)
                    .and_then(|r| r.iter().find(|r| &r.started == started))
                    .and_then(|r| r.steps.iter().find(|s| &s.file == file))
                    .is_some_and(|s| s.format == FORMAT_SHELL);
                Source::Saved {
                    started: started.clone(),
                    file: file.clone(),
                    shell,
                }
            }
            None if row.state == super::steps::StepState::Running && !row.claude => Source::Live,
            None => Source::Nothing,
        };
        let live = source == Source::Live;
        Reader {
            ticket: ticket.to_string(),
            title,
            next: matches!(source, Source::Saved { .. }).then_some(0),
            source,
            focus,
            events: vec![],
            loading: false,
            error: None,
            scroll: Cell::new(0),
            pin_end: Cell::new(live),
            near_end: Cell::new(false),
            height: Cell::new(20),
            typing: None,
            query: String::new(),
            nav: Cell::new(None),
            current: Cell::new(None),
            found: Cell::new(0),
            rank: Cell::new(None),
            cache: RefCell::new(None),
        }
    }

    // ---- paging

    /// The next page to fetch: (ticket, run started, file, after). Wanted for a step with
    /// nothing loaded yet, and again whenever the screen nears the end of what is loaded.
    pub fn wanted(&self) -> Option<(String, String, String, u64)> {
        let Source::Saved { started, file, .. } = &self.source else {
            return None;
        };
        let after = self.next?;
        (!self.loading && (self.events.is_empty() || self.near_end.get()))
            .then(|| (self.ticket.clone(), started.clone(), file.clone(), after))
    }

    /// The fetch of that page has started.
    pub fn started(&mut self) {
        self.near_end.set(false);
        self.loading = true;
    }

    /// A page came back. One for another step, or for an `after` that is not the next, is
    /// dropped.
    pub fn apply_page(
        &mut self,
        ticket: &str,
        started: &str,
        file: &str,
        after: u64,
        result: Result<(Vec<Event>, Option<u64>), String>,
    ) {
        let me = match &self.source {
            Source::Saved {
                started: s,
                file: f,
                ..
            } => (s == started && f == file).then_some(()),
            _ => None,
        };
        if me.is_none() || self.ticket != ticket || self.next != Some(after) {
            return;
        }
        self.loading = false;
        match result {
            Ok((events, next)) => {
                self.events.extend(events);
                self.next = next;
            }
            Err(m) => {
                self.error = Some(m);
                self.next = None;
            }
        }
    }

    // ---- text

    /// The transcript as lines `w` wide (kept while the width and the events do not change).
    pub fn lines(&self, app: &App, w: usize) -> Vec<Line<'static>> {
        let live = match &self.source {
            Source::Nothing => {
                return vec![Line::styled(
                    "no transcript was saved for this step",
                    theme::faint(),
                )];
            }
            Source::Live => live_events(app, &self.ticket),
            Source::Saved { .. } => vec![],
        };
        let count = match &self.source {
            Source::Live => live.len(),
            _ => self.events.len(),
        };
        if let Some((cw, cn, l)) = &*self.cache.borrow()
            && (*cw, *cn) == (w, count)
        {
            return l.clone();
        }
        let mut out = match &self.source {
            Source::Live => plain_lines(&live, w),
            Source::Saved { shell: true, .. } => {
                plain_lines(&self.events.iter().collect::<Vec<_>>(), w)
            }
            _ => session_lines(&self.events, w),
        };
        *self.cache.borrow_mut() = Some((w, count, out.clone()));
        if matches!(self.source, Source::Live) && out.is_empty() {
            out.push(Line::styled("no output yet", theme::faint()));
        }
        out
    }

    /// The line under the text: what is still to come, or what went wrong.
    pub fn footer(&self, lines_empty: bool) -> Option<Line<'static>> {
        if let Some(m) = &self.error {
            return Some(Line::styled(m.clone(), theme::fg(theme::FAILED)));
        }
        let saved = matches!(self.source, Source::Saved { .. });
        if saved && (self.loading || self.events.is_empty() && self.next.is_some()) {
            return Some(Line::styled("loading...", theme::faint()));
        }
        if saved && self.next.is_some() {
            return Some(Line::styled("scroll for more", theme::faint()));
        }
        (saved && lines_empty).then(|| Line::styled("no events", theme::faint()))
    }

    // ---- keys

    pub fn move_by(&self, delta: isize) {
        if delta < 0 {
            self.pin_end.set(false);
        }
        let at = self.scroll.get();
        self.scroll.set(at.saturating_add_signed(delta));
    }

    /// A key press.
    pub fn key(&mut self, k: KeyEvent) -> Out {
        if let Some(t) = self.typing.as_mut() {
            match k.code {
                KeyCode::Esc => self.typing = None,
                KeyCode::Enter => {
                    self.query = self.typing.take().unwrap_or_default();
                    self.nav.set(Some(Nav::First));
                }
                KeyCode::Backspace => {
                    t.pop();
                }
                KeyCode::Char(c)
                    if !k.modifiers.contains(KeyModifiers::CONTROL) && !c.is_control() =>
                {
                    t.push(c);
                }
                _ => {}
            }
            return Out::Stay;
        }
        let page = self.height.get().max(1) as isize;
        match k.code {
            KeyCode::Esc | KeyCode::Char('q') => return Out::Close,
            KeyCode::Char('j') | KeyCode::Down => self.move_by(1),
            KeyCode::Char('k') | KeyCode::Up => self.move_by(-1),
            KeyCode::PageDown => self.move_by(page),
            KeyCode::PageUp => self.move_by(-page),
            KeyCode::Char('g') | KeyCode::Home => {
                self.pin_end.set(false);
                self.scroll.set(0);
            }
            KeyCode::Char('G') | KeyCode::End => self.pin_end.set(true),
            KeyCode::Char('/') => self.typing = Some(String::new()),
            KeyCode::Char('n') => self.nav.set(Some(Nav::Next)),
            KeyCode::Char('N') => self.nav.set(Some(Nav::Prev)),
            _ => {}
        }
        Out::Stay
    }

    /// The mouse wheel.
    pub fn wheel(&self, down: bool) {
        self.move_by(if down {
            WHEEL as isize
        } else {
            -(WHEEL as isize)
        });
    }

    // ---- drawing support

    /// Place the window over `lines`, `h` rows high: follow the end, search, clamp. Returns the
    /// first line to show.
    pub fn place(&self, lines: &[Line<'static>], h: usize) -> usize {
        self.height.set(h);
        let total = lines.len();
        let max = total.saturating_sub(h);
        let q = self.query.to_lowercase();
        let hits: Vec<usize> = if q.is_empty() {
            vec![]
        } else {
            (0..total)
                .filter(|i| text_of(&lines[*i]).to_lowercase().contains(&q))
                .collect()
        };
        self.found.set(hits.len());
        let top = self.scroll.get().min(max);
        if let Some(nav) = self.nav.take() {
            let cur = self.current.get();
            let pick = match nav {
                Nav::First => hits.iter().find(|i| **i >= top).or(hits.first()),
                Nav::Next => {
                    let from = cur.map_or(top, |c| c + 1);
                    hits.iter().find(|i| **i >= from).or(hits.first())
                }
                Nav::Prev => {
                    let from = cur.unwrap_or(top);
                    hits.iter().rev().find(|i| **i < from).or(hits.last())
                }
            };
            self.current.set(pick.copied());
            if let Some(i) = pick {
                self.pin_end.set(false);
                self.scroll.set(i.saturating_sub(2).min(max));
            }
        }
        self.rank.set(
            self.current
                .get()
                .and_then(|c| hits.iter().position(|h| *h == c))
                .map(|p| p + 1),
        );
        let live = matches!(self.source, Source::Live);
        let scroll = if self.pin_end.get() {
            max
        } else {
            self.scroll.get().min(max)
        };
        self.scroll.set(scroll);
        if live {
            // reaching the end follows it again
            self.pin_end.set(scroll >= max);
        }
        self.near_end.set(scroll + h + AHEAD >= total);
        scroll
    }

    /// Whether line `i` holds the search text, and whether it is the current match.
    pub fn matched(&self, line: &Line) -> bool {
        !self.query.is_empty()
            && text_of(line)
                .to_lowercase()
                .contains(&self.query.to_lowercase())
    }
}

#[cfg(test)]
mod tests;
