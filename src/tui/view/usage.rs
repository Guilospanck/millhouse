//! The usage block at the bottom of the left part: Claude's windows and today's cost.

use super::super::state::App;
use super::super::theme::{self, age, meter_cells, meter_color, usd};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use serde_json::Value;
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

/// A reading older than this shows `–`.
const STALE_SECS: i64 = 30 * 60;

pub(super) fn lines(app: &App, width: u16, now: i64) -> Vec<Line<'static>> {
    let w = width as usize;
    let title = if app.computer == crate::computers::this_computer() {
        "claude usage".to_string()
    } else {
        format!("claude usage · {}", app.computer)
    };
    let mut out = vec![Line::styled(title, theme::faint())];
    let reading = app.usage.as_ref();
    let windows = reading
        .and_then(|r| r.get("windows"))
        .and_then(Value::as_array)
        .filter(|w| !w.is_empty());
    let Some(windows) = windows else {
        out.push(Line::styled("no reading yet", theme::faint()));
        out.push(today(app, w));
        return out;
    };
    let read_secs = reading
        .and_then(|r| r.get("read_at"))
        .and_then(Value::as_str)
        .and_then(|s| OffsetDateTime::parse(s, &Rfc3339).ok())
        .map(|t| now - t.unix_timestamp());
    let read_age = read_secs.map(age);
    let expired = read_secs.is_none_or(|s| s > STALE_SECS);
    for win in windows {
        let name = win.get("name").and_then(Value::as_str).unwrap_or("?");
        let used = win
            .get("utilization")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let label = name.to_string();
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
                "█".repeat(filled),
                theme::fg(meter_color(used)),
            ));
            spans.push(Span::styled("░".repeat(empty), theme::faint()));
            spans.push(Span::raw(" "));
        }
        spans.push(Span::styled(value, theme::bright()));
        if let Some(a) = age_text {
            spans.push(Span::styled(format!(" {a}"), theme::faint()));
        }
        out.push(Line::from(spans));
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
