//! Which moves of a card are offered. The server decides in the end; these are the ones worth asking.

use crate::ticket::Status;
use crate::tui::input::Dir;

/// The lane of the board a status is drawn in (0 needs you and blocked, 1 working, 2 queued,
/// 3 in review, 4 backlog, 5 done).
pub fn lane_of(s: Status) -> usize {
    match s {
        Status::NeedsYou | Status::Blocked => 0,
        Status::Working => 1,
        Status::Queued => 2,
        Status::InReview => 3,
        Status::Backlog => 4,
        Status::Done => 5,
    }
}

/// The status a card dropped on a lane takes; None for the lanes nothing is dropped on.
pub fn status_of_lane(lane: usize) -> Option<Status> {
    match lane {
        2 => Some(Status::Queued),
        3 => Some(Status::InReview),
        4 => Some(Status::Backlog),
        5 => Some(Status::Done),
        _ => None,
    }
}

/// Why a card cannot be moved by hand at all.
pub fn fixed_reason(s: Status) -> Option<&'static str> {
    match s {
        Status::Working => Some("working belongs to the runner; it cannot be moved"),
        Status::NeedsYou => {
            Some("answer the question first; a ticket that needs you cannot be moved")
        }
        _ => None,
    }
}

/// The statuses a card may be moved to. A backlog or done ticket that has a PR may go back to
/// in review (it was moved out of review by hand); without a PR there is nothing to review.
pub fn targets(from: Status, has_pr: bool) -> Vec<Status> {
    let mut v = match from {
        Status::Working | Status::NeedsYou => vec![],
        Status::Blocked => vec![Status::Backlog, Status::Queued],
        Status::InReview => vec![Status::Done, Status::Backlog],
        Status::Backlog => vec![Status::Queued, Status::Done],
        Status::Queued => vec![Status::Backlog, Status::Done],
        Status::Done => vec![Status::Backlog, Status::Queued],
    };
    if has_pr && matches!(from, Status::Backlog | Status::Done) {
        v.push(Status::InReview);
    }
    v
}

/// `H/L`: the nearest offered lane on that side, or why there is none.
pub fn step_target(from: Status, dir: Dir, has_pr: bool) -> Result<Status, String> {
    if let Some(r) = fixed_reason(from) {
        return Err(r.to_string());
    }
    let here = lane_of(from);
    let mut c = targets(from, has_pr);
    c.sort_by_key(|s| lane_of(*s));
    let found = match dir {
        Dir::Left => c.into_iter().rev().find(|s| lane_of(*s) < here),
        _ => c.into_iter().find(|s| lane_of(*s) > here),
    };
    found.ok_or_else(|| "nowhere to move it that way".to_string())
}

/// A drop on `lane`: the status to take, or None when nothing should happen.
pub fn drop_target(from: Status, lane: usize, has_pr: bool) -> Option<Status> {
    status_of_lane(lane).filter(|s| targets(from, has_pr).contains(s))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table() {
        assert_eq!(
            step_target(Status::Blocked, Dir::Right, false),
            Ok(Status::Queued)
        );
        assert!(step_target(Status::Blocked, Dir::Left, false).is_err());
        assert_eq!(
            step_target(Status::InReview, Dir::Right, false),
            Ok(Status::Backlog)
        );
        assert_eq!(
            step_target(Status::Backlog, Dir::Left, false),
            Ok(Status::Queued)
        );
        assert_eq!(
            step_target(Status::Done, Dir::Left, false),
            Ok(Status::Backlog)
        );
        assert_eq!(
            step_target(Status::Queued, Dir::Right, false),
            Ok(Status::Backlog)
        );
        assert!(
            step_target(Status::Working, Dir::Right, false)
                .unwrap_err()
                .contains("runner")
        );
        assert_eq!(
            drop_target(Status::Blocked, 4, false),
            Some(Status::Backlog)
        );
        assert_eq!(drop_target(Status::Blocked, 5, false), None);
        assert_eq!(drop_target(Status::Working, 5, false), None);
        assert_eq!(drop_target(Status::Done, 3, false), None);
    }

    #[test]
    fn a_ticket_with_a_pr_goes_back_to_review() {
        // in review -> L -> backlog -> H must land on in review again, not skip to queued
        assert_eq!(
            step_target(Status::Backlog, Dir::Left, true),
            Ok(Status::InReview)
        );
        assert_eq!(drop_target(Status::Done, 3, true), Some(Status::InReview));
        assert_eq!(
            drop_target(Status::Backlog, 3, true),
            Some(Status::InReview)
        );
        // without a PR there is nothing to review
        assert_eq!(
            step_target(Status::Backlog, Dir::Left, false),
            Ok(Status::Queued)
        );
        assert_eq!(drop_target(Status::Backlog, 3, false), None);
    }
}
