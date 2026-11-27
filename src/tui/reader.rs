//! The transcript reader: a full-screen overlay with one step's transcript. A saved step is
//! paged from the server as the reader nears the end of what is loaded; a running shell step
//! shows its live output from `app.agents` and follows new lines. Plain shell output is one
//! line per output event; a Claude step goes through the feed renderer.

use super::agents::{AgentKey, Agents};
use super::layout::Part;
use super::state::App;
use super::steps::{RunRef, StepRow, StepState, run_time};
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

/// What the reader has drawn so far: rendered lines (built once per page or width change),
/// their lowercase copy for the search, and the search's matches.
#[derive(Default)]
struct Store {
    width: usize,
    /// How many events (saved: of `Reader::events`; live: of the slice) are in `lines`.
    done: usize,
    /// The last event seq of a live slice that is in `lines`.
    last: Option<u64>,
    lines: Vec<Line<'static>>,
    lower: Vec<String>,
    /// Events rendered since the reader opened (what a frame must not grow).
    renders: usize,
    /// (query, lines it ran over, matching line numbers).
    hits: Option<(String, usize, Vec<usize>)>,
}

impl Store {
    fn reset(&mut self, width: usize) {
        self.width = width;
        self.done = 0;
        self.last = None;
        self.lines.clear();
        self.lower.clear();
        self.hits = None;
    }

    fn push(&mut self, lines: Vec<Line<'static>>) {
        self.lower
            .extend(lines.iter().map(|l| text_of(l).to_lowercase()));
        self.lines.extend(lines);
    }
}

/// One drawn frame: the visible lines (the search matches marked) and where they start.
pub struct Frame {
    pub rows: Vec<Line<'static>>,
}

pub struct Reader {
    pub ticket: String,
    pub title: String,
    /// The step row it was opened on.
    pub row: StepRow,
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
    store: RefCell<Store>,
    /// The model was told to wait for this step's save (`App::expect_save`).
    asked: bool,
}

/// The output events of step `row`, from its `Step` event to the next other step's.
fn live_events<'a>(app: &'a App, ticket: &str, row: &StepRow) -> Vec<&'a Event> {
    let Some(a) = app.agents.get(ticket) else {
        return vec![];
    };
    let events: Vec<&Event> = a.events_for(&AgentKey::Main).collect();
    let is_step = |e: &Event| {
        matches!(e, Event::Step { index, attempt, .. }
        if *index as usize == row.index && *attempt == row.attempt)
    };
    let Some(from) = events.iter().position(|e| is_step(e)) else {
        return vec![];
    };
    events[from + 1..]
        .iter()
        .take_while(|e| !matches!(e, Event::Step { .. }) || is_step(e))
        .copied()
        .collect()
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

fn plain_lines<'a>(events: impl Iterator<Item = &'a Event>, w: usize) -> Vec<Line<'static>> {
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

/// The lines of one page of a Claude transcript (a tool and its result on different pages
/// are shown apart).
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

/// Where the transcript of `row` is now: its saved file (named by the row, or found in the
/// runs by its step and try), else the live stream for a shell step, else nothing.
fn resolve(app: &App, ticket: &str, row: &StepRow) -> Source {
    let saved = row.saved.clone().or_else(|| {
        if row.run != RunRef::Current {
            return None;
        }
        let started = super::steps::run_start(app, ticket)?;
        let r = app
            .runs
            .get(ticket)?
            .iter()
            .find(|r| r.started == started)?;
        let s = r
            .steps
            .iter()
            .find(|s| s.index == row.index && s.attempt == row.attempt)?;
        Some((r.started.clone(), s.file.clone()))
    });
    if let Some((started, file)) = saved {
        let shell = app
            .runs
            .get(ticket)
            .and_then(|r| r.iter().find(|r| r.started == started))
            .and_then(|r| r.steps.iter().find(|s| s.file == file))
            .is_some_and(|s| s.format == FORMAT_SHELL);
        return Source::Saved {
            started,
            file,
            shell,
        };
    }
    if row.run == RunRef::Current && !row.claude && row.state != StepState::NotStarted {
        Source::Live
    } else {
        Source::Nothing
    }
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
        let source = resolve(app, ticket, row);
        let live = source == Source::Live;
        Reader {
            ticket: ticket.to_string(),
            title,
            row: row.clone(),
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
            store: RefCell::default(),
            asked: false,
        }
    }

    /// Re-resolve the source after the runs changed: a step shown from the live stream
    /// switches to its saved file once that is listed. Until then, for a step that has
    /// ended, the model is told to wait for its save (`App::expect_save`), which asks for
    /// the runs again every 2 seconds, a few times: the save runs on its own after it.
    pub fn refresh(&mut self, app: &mut App) {
        let new = resolve(app, &self.ticket, &self.row);
        if new != self.source {
            let live = new == Source::Live;
            self.next = matches!(new, Source::Saved { .. }).then_some(0);
            self.source = new;
            self.events.clear();
            self.loading = false;
            self.error = None;
            self.store.borrow_mut().reset(0);
            self.pin_end.set(live);
            self.scroll.set(0);
            self.near_end.set(false);
        }
        if self.source == Source::Live && !self.asked && !self.still_running(app) {
            self.asked = true;
            let run = match &self.row.run {
                RunRef::Earlier(s) => Some(s.clone()),
                _ => super::steps::run_start(app, &self.ticket).map(String::from),
            };
            let (index, attempt) = (self.row.index as u64, u64::from(self.row.attempt));
            app.expect_save(&self.ticket, run, index, attempt);
        }
    }

    fn still_running(&self, app: &App) -> bool {
        super::steps::step_rows(app, &self.ticket).iter().any(|r| {
            r.run == RunRef::Current
                && r.index == self.row.index
                && r.attempt == self.row.attempt
                && r.state == StepState::Running
        })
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
            } => s == started && f == file,
            _ => false,
        };
        if !me || self.ticket != ticket || self.next != Some(after) {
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

    /// Bring the rendered lines up to date: only what is new since the last frame is
    /// rendered (all of it when the width changed, or for a live slice that changed).
    fn sync(&self, app: &App, w: usize) {
        let mut st = self.store.borrow_mut();
        if st.width != w {
            st.reset(w);
        }
        match &self.source {
            Source::Nothing => {
                if st.lines.is_empty() {
                    st.push(vec![Line::styled(
                        "no transcript was saved for this step",
                        theme::faint(),
                    )]);
                }
            }
            Source::Live => {
                let ev = live_events(app, &self.ticket, &self.row);
                let last = ev.last().and_then(|e| crate::follow::seq_of(e));
                if (st.done, st.last) != (ev.len(), last) {
                    st.reset(w);
                    st.renders += ev.len();
                    let lines = plain_lines(ev.iter().copied(), w);
                    st.push(lines);
                    st.done = ev.len();
                    st.last = last;
                }
            }
            Source::Saved { shell, .. } => {
                let from = st.done;
                if from < self.events.len() {
                    let new = &self.events[from..];
                    st.renders += new.len();
                    let lines = if *shell {
                        plain_lines(new.iter(), w)
                    } else {
                        session_lines(new, w)
                    };
                    st.push(lines);
                    st.done = self.events.len();
                }
            }
        }
    }

    /// The line under the text: what is still to come, or what went wrong.
    fn footer(&self, lines_empty: bool) -> Option<Line<'static>> {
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
        if matches!(self.source, Source::Live) && lines_empty {
            return Some(Line::styled("no output yet", theme::faint()));
        }
        (saved && lines_empty).then(|| Line::styled("no events", theme::faint()))
    }

    /// How many events were rendered since the reader opened.
    pub fn renders(&self) -> usize {
        self.store.borrow().renders
    }

    /// Lines of the transcript rendered now (without the footer).
    pub fn line_count(&self) -> usize {
        self.store.borrow().lines.len()
    }

    /// The frame `h` rows high at width `w`: brings the text up to date, follows the end,
    /// runs a pending search, clamps the scroll, and copies only the visible lines.
    pub fn frame(&self, app: &App, w: usize, h: usize) -> Frame {
        self.sync(app, w);
        let mut st = self.store.borrow_mut();
        let footer = self.footer(st.lines.is_empty());
        let total = st.lines.len() + usize::from(footer.is_some());
        self.height.set(h);
        let max = total.saturating_sub(h);
        let q = self.query.to_lowercase();
        let n = st.lines.len();
        if !q.is_empty()
            && st
                .hits
                .as_ref()
                .is_none_or(|(k, len, _)| *k != q || *len != n)
        {
            let hits = (0..n).filter(|i| st.lower[*i].contains(&q)).collect();
            st.hits = Some((q.clone(), n, hits));
        }
        let hits: &[usize] = match (&st.hits, q.is_empty()) {
            (Some((_, _, v)), false) => v,
            _ => &[],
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
        let scroll = if self.pin_end.get() {
            max
        } else {
            self.scroll.get().min(max)
        };
        self.scroll.set(scroll);
        if matches!(self.source, Source::Live) {
            // reaching the end follows it again
            self.pin_end.set(scroll >= max);
        }
        self.near_end.set(scroll + h + AHEAD >= total);
        let current = self.current.get();
        let rows = (scroll..(scroll + h).min(total))
            .map(|i| match st.lines.get(i) {
                Some(l) if current == Some(i) => {
                    l.clone().patch_style(theme::selected(theme::BRIGHT))
                }
                Some(l) if hits.binary_search(&i).is_ok() => {
                    l.clone().patch_style(theme::fg(theme::AMBER))
                }
                Some(l) => l.clone(),
                None => footer.clone().unwrap_or_default(),
            })
            .collect();
        Frame { rows }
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
}

#[cfg(test)]
mod tests;
