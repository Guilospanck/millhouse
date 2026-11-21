//! The usage block at the bottom of the left part: Claude's windows per context and
//! today's cost.

use super::super::state::App;
use super::super::theme::{self, age, meter_cells, meter_color, usd};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use serde_json::Value;
use std::collections::BTreeSet;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

/// Rows the block needs.
pub fn height(app: &App, width: u16) -> u16 {
    lines(app, width, OffsetDateTime::now_utc().unix_timestamp()).len() as u16
}

pub fn draw(f: &mut Frame, app: &App, area: Rect) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let now = OffsetDateTime::now_utc().unix_timestamp();
    f.render_widget(Paragraph::new(lines(app, area.width, now)), area);
}

fn window_label(key: &str) -> String {
    match key {
        "five_hour" => "5h".into(),
        "seven_day" => "week".into(),
        other => other.replace('_', " "),
    }
}

/// Contexts to show: the ones with a reading and the ones projects use.
fn contexts(app: &App) -> Vec<String> {
    let mut set = BTreeSet::new();
    if let Some(Value::Object(o)) = &app.usage {
        set.extend(o.keys().cloned());
    }
    for p in &app.projects {
        if let Some(c) = p.get("context").and_then(Value::as_str) {
            set.insert(c.to_string());
        }
    }
    set.into_iter().collect()
}

pub(super) fn lines(app: &App, width: u16, now: i64) -> Vec<Line<'static>> {
    let w = width as usize;
    let mut out = vec![Line::styled("claude usage", theme::faint())];
    for ctx in contexts(app) {
        let reading = app.usage.as_ref().and_then(|u| u.get(&ctx));
        let windows = reading
            .and_then(|r| r.get("windows"))
            .and_then(Value::as_object)
            .filter(|w| !w.is_empty());
        let Some(windows) = windows else {
            out.push(Line::from(vec![
                Span::styled(format!("{ctx} "), theme::text()),
                Span::styled("no reading yet", theme::faint()),
            ]));
            continue;
        };
        let read_age = reading
            .and_then(|r| r.get("read_at"))
            .and_then(Value::as_str)
            .and_then(|s| OffsetDateTime::parse(s, &Rfc3339).ok())
            .map(|t| age(now - t.unix_timestamp()));
        for (name, win) in windows {
            let used = win
                .get("utilization")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let resets = win.get("resets_at").and_then(Value::as_i64).unwrap_or(0);
            let expired = now > resets;
            let label = format!("{ctx} {}", window_label(name));
            let value = if expired {
                "–".to_string()
            } else {
                format!("{}%", (used * 100.0).round())
            };
            let fixed = label.chars().count() + 2 + value.chars().count();
            let (age_text, meter_w) = match &read_age {
                Some(a) if w >= fixed + 3 + 1 + a.chars().count() => {
                    (Some(a.clone()), w - fixed - 1 - a.chars().count())
                }
                _ => (None, w.saturating_sub(fixed)),
            };
            let mut spans = vec![Span::styled(format!("{label} "), theme::text())];
            if meter_w >= 3 {
                let (filled, empty) = if expired {
                    (0, meter_w)
                } else {
                    meter_cells(used, meter_w)
                };
                spans.push(Span::styled(
                    "▰".repeat(filled),
                    theme::fg(meter_color(used)),
                ));
                spans.push(Span::styled("▱".repeat(empty), theme::faint()));
                spans.push(Span::raw(" "));
            }
            spans.push(Span::styled(value, theme::bright()));
            if let Some(a) = age_text {
                spans.push(Span::styled(format!(" {a}"), theme::faint()));
            }
            out.push(Line::from(spans));
        }
    }
    out.push(today(app, w));
    out
}

fn today(app: &App, w: usize) -> Line<'static> {
    let Some(c) = &app.cost else {
        return Line::from(vec![
            Span::styled("today ", theme::text()),
            Span::styled("–", theme::faint()),
        ]);
    };
    let total = c.get("total_usd").and_then(Value::as_f64).unwrap_or(0.0);
    let hours: Vec<f64> = c
        .get("hours")
        .and_then(Value::as_array)
        .map(|a| a.iter().map(|v| v.as_f64().unwrap_or(0.0)).collect())
        .unwrap_or_default();
    let head = format!("today {} ", usd(total));
    let room = w.saturating_sub(head.chars().count()).min(24);
    // the most recent hours when the line is too narrow for all 24
    let skip = hours.len().saturating_sub(room);
    let shown = &hours[skip.min(hours.len())..];
    let max = shown.iter().cloned().fold(0.0_f64, f64::max);
    let spark: String = shown
        .iter()
        .map(|h| {
            if max <= 0.0 || *h <= 0.0 {
                theme::SPARK[0]
            } else {
                theme::SPARK[(((h / max) * 7.0).round() as usize).min(7)]
            }
        })
        .collect();
    Line::from(vec![
        Span::styled("today ", theme::text()),
        Span::styled(format!("{} ", usd(total)), theme::bright()),
        Span::styled(spark, theme::fg(theme::WORKING)),
    ])
}
