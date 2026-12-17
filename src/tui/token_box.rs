//! The GitHub token dialog: its state. No drawing, no I/O.
//!
//! The token is pasted into a [`Masked`] field (`secret_field`, shared with the Claude
//! token box) that never shows it, and it is zeroed when the box is cancelled, sent or
//! dropped.

pub use super::secret_field::{MAX_TOKEN, Masked, Secret};
use super::state::App;
use crate::github_token::GITHUB_TOKEN_KIND;
use crate::ticket::{Status, Ticket};
use serde_json::Value;

/// The hint of a project row whose `t` opens the token box, if it does.
pub fn project_hint(app: &App, project: &str) -> Option<&'static str> {
    Some(match TokenBox::for_project(app, project)?.why {
        TokenWhy::Missing => "t: set the GitHub token",
        TokenWhy::Fine { .. } => return None,
        _ => "t: renew the GitHub token",
    })
}

/// Why the dialog is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenWhy {
    /// GitHub turned the stored token down.
    Refused,
    /// No token is stored for the repo.
    Missing,
    /// The stored token expires in this many days (or has).
    Expiring(i64),
    /// The stored token is fine: it expires in this many days (more than 7).
    Fine { days_left: i64 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenState {
    Idle,
    /// The server is checking and storing the token.
    Checking,
    Failed(String),
}

pub struct TokenBox {
    pub project: String,
    pub owner_repo: String,
    /// GitHub's pre-filled token page.
    pub link: String,
    pub why: TokenWhy,
    pub field: Masked,
    pub state: TokenState,
}

impl TokenBox {
    /// The box for a ticket blocked on the token, from the project's `github_token` entry.
    /// `None` when the ticket is not blocked on it or the project has no GitHub repo.
    pub fn for_ticket(app: &App, t: &Ticket) -> Option<TokenBox> {
        if t.status != Status::Blocked || t.blocked_kind.as_deref() != Some(GITHUB_TOKEN_KIND) {
            return None;
        }
        let project = t.project.clone()?;
        let entry = app
            .projects
            .iter()
            .find(|p| p.get("name").and_then(Value::as_str) == Some(project.as_str()))?;
        let (owner, repo) = crate::gh::github_slug(entry.get("repo_url")?.as_str()?)?;
        let info = entry.get("github_token")?;
        let link = info.get("link")?.as_str()?.to_string();
        let days = info.get("days_left").and_then(Value::as_i64);
        let missing = super::view::blocked_text(t).starts_with("no GitHub token");
        let why = match days {
            _ if missing => TokenWhy::Missing,
            Some(d) if d <= 7 => TokenWhy::Expiring(d),
            _ => TokenWhy::Refused,
        };
        Some(TokenBox {
            project,
            owner_repo: format!("{owner}/{repo}"),
            link,
            why,
            field: Masked::default(),
            state: TokenState::Idle,
        })
    }

    /// The box for a project row, whatever the token's age. `None` for a project that is
    /// not on GitHub or has no `github_token` entry.
    pub fn for_project(app: &App, project: &str) -> Option<TokenBox> {
        let entry = app
            .projects
            .iter()
            .find(|p| p.get("name").and_then(Value::as_str) == Some(project))?;
        let (owner, repo) = crate::gh::github_slug(entry.get("repo_url")?.as_str()?)?;
        let info = entry.get("github_token")?;
        let link = info.get("link")?.as_str()?.to_string();
        let why = match info.get("days_left").and_then(Value::as_i64) {
            None => TokenWhy::Missing,
            Some(d) if d <= 7 => TokenWhy::Expiring(d),
            Some(d) => TokenWhy::Fine { days_left: d },
        };
        Some(TokenBox {
            project: project.to_string(),
            owner_repo: format!("{owner}/{repo}"),
            link,
            why,
            field: Masked::default(),
            state: TokenState::Idle,
        })
    }

    /// The key line: `enter stores` and `backspace clears` show once a token is pasted.
    pub fn hint(&self) -> String {
        self.hint_for(crate::tui::copy::ssh_host())
    }

    /// [`hint`](Self::hint) for an ssh session on `ssh_host` (`None`: not over ssh).
    pub fn hint_for(&self, ssh_host: Option<&str>) -> String {
        let mut h = match ssh_host {
            Some(host) => {
                format!("c copies the link · o opens it on {host} · paste only (typing is off)")
            }
            None => {
                String::from("c copies the link · o opens the page · paste only (typing is off)")
            }
        };
        if !self.field.is_empty() {
            h.push_str(" · backspace clears · enter stores");
        }
        h.push_str(" · esc cancels");
        h
    }

    pub fn title(&self) -> String {
        format!("GitHub token for {}", self.owner_repo)
    }

    pub fn why_line(&self) -> String {
        match self.why {
            TokenWhy::Refused => "GitHub refused the stored token".into(),
            TokenWhy::Missing => "no token is stored for this repo yet".into(),
            TokenWhy::Expiring(d) if d <= 0 => "the stored token has expired".into(),
            TokenWhy::Expiring(d) => format!("the stored token expires in {d} days"),
            TokenWhy::Fine { days_left } => format!(
                "token stored {} days ago, expires in {days_left} days",
                30 - days_left
            ),
        }
    }

    /// The steps, as the owner reads them (exact copy).
    pub fn steps(&self) -> [String; 4] {
        self.steps_for(crate::tui::copy::ssh_host())
    }

    /// [`steps`](Self::steps) for an ssh session on `ssh_host` (`None`: not over ssh).
    pub fn steps_for(&self, ssh_host: Option<&str>) -> [String; 4] {
        let first = match ssh_host {
            Some(host) => format!(
                "1. c copies GitHub's page link, o opens it on {host} (filled in: 30 days, Contents, Pull requests and Workflows read and write)"
            ),
            None => "1. o opens GitHub's page, c copies its link (filled in: 30 days, Contents, Pull requests and Workflows read and write)".into(),
        };
        [
            first,
            format!(
                "2. under Repository access pick Only select repositories and choose {}",
                self.owner_repo
            ),
            "3. create it and copy it".into(),
            "4. paste it here and press enter".into(),
        ]
    }
}

impl TokenBox {
    /// A paste fills the field (not while a check runs): spaces, line breaks and a frame's
    /// bars from a copy off a wrapped screen are left out. True when it was too long.
    pub fn paste(&mut self, text: &str) -> bool {
        if self.state == TokenState::Checking {
            return false;
        }
        self.field.paste_copied(text);
        self.state = TokenState::Idle;
        self.field.take_refused()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app_with(entry: Value) -> App {
        let mut a = App::new();
        a.set_projects(vec![entry]);
        a
    }

    fn gh(token: Value) -> Value {
        serde_json::json!({"name": "p", "repo_url": "https://github.com/acme/widgets.git",
            "github_token": token})
    }

    #[test]
    fn a_project_box_opens_for_any_token_age() {
        let a = app_with(gh(serde_json::json!({"link": "l", "days_left": 18})));
        let b = TokenBox::for_project(&a, "p").unwrap();
        assert_eq!(b.why, TokenWhy::Fine { days_left: 18 });
        assert_eq!(b.why_line(), "token stored 12 days ago, expires in 18 days");
        let a = app_with(gh(serde_json::json!({"link": "l", "days_left": 5})));
        assert_eq!(
            TokenBox::for_project(&a, "p").unwrap().why,
            TokenWhy::Expiring(5)
        );
        let a = app_with(gh(serde_json::json!({"link": "l", "days_left": null})));
        assert_eq!(
            TokenBox::for_project(&a, "p").unwrap().why,
            TokenWhy::Missing
        );
        let a = app_with(
            serde_json::json!({"name": "p", "repo_url": "git@gitlab.com:a/b.git",
            "github_token": {"link": "l", "days_left": 18}}),
        );
        assert!(TokenBox::for_project(&a, "p").is_none());
    }

    #[test]
    fn a_copy_off_a_wrapped_screen_pastes_as_one_token() {
        let a = app_with(gh(serde_json::json!({"link": "l", "days_left": 18})));
        for text in ["pot\nat\no", "pot at o"] {
            let mut b = TokenBox::for_project(&a, "p").unwrap();
            assert!(!b.paste(text));
            assert_eq!(b.field.take().expose(), "potato");
        }
    }

    #[test]
    fn the_keys_and_step_one_name_c_and_o_and_the_far_computer_over_ssh() {
        let a = app_with(gh(serde_json::json!({"link": "l", "days_left": 18})));
        let b = TokenBox::for_project(&a, "p").unwrap();
        assert!(
            b.hint_for(None)
                .starts_with("c copies the link · o opens the page")
        );
        assert_eq!(
            b.hint_for(Some("devbox")),
            "c copies the link · o opens it on devbox · paste only (typing is off) · esc cancels"
        );
        assert!(b.steps_for(None)[0].starts_with("1. o opens GitHub's page, c copies its link ("));
        assert!(
            b.steps_for(Some("devbox"))[0]
                .starts_with("1. c copies GitHub's page link, o opens it on devbox (")
        );
    }

    #[test]
    fn enter_stores_is_hinted_only_once_a_token_is_pasted() {
        let a = app_with(gh(serde_json::json!({"link": "l", "days_left": 18})));
        let mut b = TokenBox::for_project(&a, "p").unwrap();
        assert!(!b.hint().contains("enter stores"), "{}", b.hint());
        b.field.paste("ghp_abc");
        assert!(b.hint().contains("enter stores"), "{}", b.hint());
    }
}
