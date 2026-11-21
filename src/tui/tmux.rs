//! Live panes and the shell in tmux. Task 8 fills these in; today they only check and refuse.

use crate::ticket::Context;
use std::io;

/// A ticket id as the server writes it: `T-` and 1 to 10 digits.
pub fn ticket_id_ok(id: &str) -> bool {
    id.strip_prefix("T-")
        .is_some_and(|d| (1..=10).contains(&d.len()) && d.bytes().all(|b| b.is_ascii_digit()))
}

fn check(id: &str) -> Result<(), String> {
    if !ticket_id_ok(id) {
        return Err(format!("not a ticket id: {id}"));
    }
    if std::env::var_os("TMUX").is_none_or(|v| v.is_empty()) {
        return Err("needs tmux".into());
    }
    Err("not implemented".into())
}

/// Split the tmux window with `millhouse follow <ticket> [--agent <n>]`.
pub fn split_live(ticket: &str, _agent: Option<usize>, _narrow: bool) -> io::Result<()> {
    check(ticket).map_err(io::Error::other)
}

/// Open a tmux window with a shell in the ticket's sandbox.
pub fn shell(ticket: &str, _context: Context) -> Result<(), String> {
    check(ticket)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_checked() {
        assert!(ticket_id_ok("T-0031"));
        assert!(ticket_id_ok("T-1"));
        assert!(!ticket_id_ok("T-"));
        assert!(!ticket_id_ok("T-12345678901"));
        assert!(!ticket_id_ok("X-1"));
        assert!(!ticket_id_ok("T-1; rm"));
    }

    #[test]
    fn bad_id_is_refused_whatever_the_environment() {
        assert!(
            shell("../x", Context::Work)
                .unwrap_err()
                .starts_with("not a ticket id")
        );
        assert!(split_live("T-1 2", None, false).is_err());
    }
}
