//! The last MCP tool calls, in memory only: when, which tool, which ticket (when the
//! call names one) and whether it worked. Never the arguments or any body.

use serde::Serialize;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

/// How many calls are kept; the oldest is dropped first.
pub const CAPACITY: usize = 50;
/// Longest error text kept, in characters.
const ERROR_CHARS: usize = 200;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Call {
    /// RFC 3339 time of the call.
    pub at: String,
    pub tool: String,
    pub ticket: Option<String>,
    pub ok: bool,
    pub error: Option<String>,
}

#[derive(Clone, Default)]
pub struct McpCalls(Arc<Mutex<VecDeque<Call>>>);

impl McpCalls {
    pub fn record(&self, tool: &'static str, ticket: Option<String>, outcome: Result<(), String>) {
        let at = OffsetDateTime::now_utc()
            .format(&Rfc3339)
            .unwrap_or_default();
        let (ok, error) = match outcome {
            Ok(()) => (true, None),
            Err(e) => (false, Some(e.chars().take(ERROR_CHARS).collect())),
        };
        let call = Call {
            at,
            tool: tool.to_string(),
            ticket,
            ok,
            error,
        };
        let mut q = self.0.lock().unwrap_or_else(|p| p.into_inner());
        if q.len() >= CAPACITY {
            q.pop_front();
        }
        q.push_back(call);
    }

    /// The kept calls, newest first.
    pub fn recent(&self) -> Vec<Call> {
        let q = self.0.lock().unwrap_or_else(|p| p.into_inner());
        q.iter().rev().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_only_the_newest_fifty() {
        let c = McpCalls::default();
        for i in 0..60 {
            c.record("get_ticket", Some(format!("bob/T-{i:04}")), Ok(()));
        }
        let r = c.recent();
        assert_eq!(r.len(), 50);
        assert_eq!(r[0].ticket.as_deref(), Some("bob/T-0059"));
        assert_eq!(r[49].ticket.as_deref(), Some("bob/T-0010"));
    }

    #[test]
    fn error_text_is_cut_to_200_chars() {
        let c = McpCalls::default();
        c.record("get_ticket", None, Err("é".repeat(500)));
        let r = c.recent();
        assert!(!r[0].ok);
        assert_eq!(r[0].error.as_ref().unwrap().chars().count(), 200);
    }

    #[test]
    fn an_ok_call_has_no_error() {
        let c = McpCalls::default();
        c.record("list_tickets", None, Ok(()));
        let r = c.recent();
        assert!(r[0].ok);
        assert_eq!(r[0].error, None);
        OffsetDateTime::parse(&r[0].at, &Rfc3339).unwrap();
    }
}
