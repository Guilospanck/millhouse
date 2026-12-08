//! What removing a project would do (the preview) and the one-time code that confirms it.

use super::{
    ProjectError, Projects, blocking, context_key, project_names, read_project, read_removing,
};
use crate::gh::github_slug;
use crate::store::{Filter, TicketEntry};
use crate::ticket::Context;
use serde::Serialize;
use std::collections::HashMap;
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;

/// How long a confirm code is valid after its preview.
pub const CODE_LIFE: Duration = Duration::from_secs(5 * 60);
/// The refusal of a removal whose confirm code is missing, wrong, spent or expired.
pub const CODE_REFUSED: &str = "preview again: the confirm code is missing, wrong or expired";
/// The `keeps` line shown whenever osh holds a token for the project.
pub const REVOKE_LINE: &str =
    "the GitHub token itself: revoke it at https://github.com/settings/personal-access-tokens";

/// The confirm codes of the latest previews, one per project, in memory only.
#[derive(Default)]
pub struct ConfirmCodes {
    codes: HashMap<String, (String, Instant)>,
}

impl ConfirmCodes {
    /// A new random code for `project` (8 lowercase hex characters); the project's older
    /// code stops working.
    pub fn issue(&mut self, project: &str, now: Instant) -> Result<String, String> {
        let mut b = [0u8; 4];
        getrandom::fill(&mut b).map_err(|e| format!("random: {e}"))?;
        let code: String = b.iter().map(|x| format!("{x:02x}")).collect();
        self.codes.insert(project.to_string(), (code.clone(), now));
        Ok(code)
    }

    /// Spends `project`'s code, right or wrong: `true` only when `code` is that code and
    /// it was issued less than [`CODE_LIFE`] before `now`.
    pub fn take(&mut self, project: &str, code: &str, now: Instant) -> bool {
        let Some((want, issued)) = self.codes.remove(project) else {
            return false;
        };
        let same = bool::from(want.as_bytes().ct_eq(code.as_bytes()));
        same && now.saturating_duration_since(issued) < CODE_LIFE
    }
}

/// What a removal of `project` would do, without changing anything.
#[derive(Debug, Clone, Serialize)]
pub struct RemovalPreview {
    pub project: String,
    pub context: Context,
    pub tickets: usize,
    pub running: usize,
    pub sandbox: String,
    pub confirm_code: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repo_url: Option<String>,
    /// The lines every client shows: what goes.
    pub deletes: Vec<String>,
    /// The lines every client shows: what stays.
    pub keeps: Vec<String>,
    /// Set when a removal of the project is running now or did not finish.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unfinished: Option<String>,
}

/// What a removal of a project would find: the preview's facts and the removal's input.
pub(crate) struct Facts {
    pub project: String,
    pub context: Context,
    pub tickets: usize,
    pub ticket_ids: Vec<String>,
    pub running: usize,
    pub sandbox: String,
    /// The first other registered project (by name) with the same sandbox.
    pub sandbox_shared_with: Option<String>,
    pub repo_url: Option<String>,
    /// The osh secret of `repo_url`, for a github.com repo only.
    pub secret: Option<String>,
    /// osh lists `secret` (or could not say).
    pub secret_stored: bool,
    /// The first other registered project (by name) whose repo has the same secret.
    pub secret_shared_with: Option<String>,
    pub has_runs: bool,
    pub next_number: u64,
    pub unfinished: Option<String>,
}

fn plural(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        one.to_string()
    } else {
        format!("{n} {many}")
    }
}

/// The preview's `(deletes, keeps)` lines; things that do not exist get no line.
pub(crate) fn lines(f: &Facts) -> (Vec<String>, Vec<String>) {
    let mut deletes = vec![];
    if f.tickets > 0 {
        deletes.push(plural(
            f.tickets,
            "1 ticket and its attachments",
            "tickets and their attachments",
        ));
    }
    if f.running > 0 {
        deletes.push(plural(
            f.running,
            "1 running agent is stopped",
            "running agents are stopped",
        ));
    }
    if f.sandbox_shared_with.is_none() {
        deletes.push(format!("the sandbox {} and everything in it", f.sandbox));
    }
    if f.has_runs {
        deletes.push("saved runs and transcripts".into());
    }
    let stored = f.secret.as_deref().filter(|_| f.secret_stored);
    if let (Some(s), None) = (stored, &f.secret_shared_with) {
        deletes.push(format!("osh's copy of the GitHub token {s}"));
    }

    let mut keeps = vec![];
    if let Some(url) = &f.repo_url {
        keeps.push(if github_slug(url).is_some() {
            format!("the GitHub repo {url}")
        } else {
            format!("the repo {url}")
        });
    }
    if let Some(other) = &f.sandbox_shared_with {
        keeps.push(format!(
            "the sandbox {} is kept: project {other} uses it too",
            f.sandbox
        ));
    }
    if let Some(s) = stored {
        if let Some(other) = &f.secret_shared_with {
            keeps.push(format!(
                "osh's copy of the GitHub token {s} is kept: project {other} uses it too"
            ));
        }
        keeps.push(REVOKE_LINE.into());
    }
    keeps.push(format!(
        "the ticket number counter (a new {} project continues at T-{:04})",
        f.project, f.next_number
    ));
    (deletes, keeps)
}

/// The osh secret of a github.com repo; other repos have none of their own (their
/// `url_secret` is the shared fallback, which a removal never touches).
fn github_secret(url: &str) -> Option<String> {
    github_slug(url).map(|_| crate::gh::url_secret(url))
}

/// The project a ticket id (`<project>/T-<n>`) belongs to.
fn id_project(id: &str) -> Option<&str> {
    id.split_once('/').map(|(p, _)| p)
}

impl Projects {
    /// What removing `name` would do, with a new confirm code for it (the project's older
    /// code stops working). Changes nothing else.
    pub async fn removal_preview(&self, name: &str) -> Result<RemovalPreview, ProjectError> {
        let f = self.facts(name).await?;
        let code = self
            .inner
            .codes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .issue(name, Instant::now())
            .map_err(ProjectError::Io)?;
        let (deletes, keeps) = lines(&f);
        Ok(RemovalPreview {
            project: f.project,
            context: f.context,
            tickets: f.tickets,
            running: f.running,
            sandbox: f.sandbox,
            confirm_code: code,
            repo_url: f.repo_url,
            deletes,
            keeps,
            unfinished: f.unfinished,
        })
    }

    /// What a removal of `name` would find now. `NotFound` for an unregistered name.
    pub(crate) async fn facts(&self, name: &str) -> Result<Facts, ProjectError> {
        let i = self.inner.clone();
        let project = name.to_string();
        let mut f = blocking(move || -> Result<Facts, ProjectError> {
            let name = project.as_str();
            let file = read_project(&i.dir, name)
                .map_err(ProjectError::Io)?
                .ok_or_else(|| ProjectError::NotFound(format!("no project {name}")))?;
            let ticket_ids: Vec<String> = i
                .store
                .list(&Filter::default())
                .into_iter()
                .map(|e| match e {
                    TicketEntry::Ok { ticket, .. } => ticket.id,
                    TicketEntry::Broken { id, .. } => id,
                })
                .filter(|id| id_project(id) == Some(name))
                .collect();
            let sandbox = crate::runner::sandbox_name(file.context, name);
            let url_of = |context: Context, file_url: Option<String>, project: &str| {
                i.contexts
                    .get(context_key(context))
                    .map(|cfg| cfg.repo_url_or(file_url, project))
            };
            let repo_url = url_of(file.context, file.repo_url, name);
            let secret = repo_url.as_deref().and_then(github_secret);
            let mut others = project_names(&i.dir)
                .map_err(|e| ProjectError::Io(format!("projects directory: {}", e.kind())))?;
            others.retain(|o| o != name);
            others.sort();
            let (mut sandbox_shared_with, mut secret_shared_with) = (None, None);
            for other in others {
                let Ok(Some(o)) = read_project(&i.dir, &other) else {
                    continue;
                };
                if sandbox_shared_with.is_none()
                    && crate::runner::sandbox_name(o.context, &other) == sandbox
                {
                    sandbox_shared_with = Some(other.clone());
                }
                if secret_shared_with.is_none()
                    && let Some(s) = &secret
                    && url_of(o.context, o.repo_url, &other)
                        .and_then(|u| github_secret(&u))
                        .is_some_and(|o| &o == s)
                {
                    secret_shared_with = Some(other.clone());
                }
            }
            let secret_stored = match (&secret, &i.github) {
                (Some(s), Some(hooks)) => hooks.store.names().map_or(true, |n| n.contains(s)),
                _ => false,
            };
            let has_runs = crate::transcripts::Transcripts::new(&i.home).has_project(name);
            let next_number = i
                .store
                .next_number(name)
                .map_err(|e| ProjectError::Io(format!("ticket number counter: {e}")))?;
            let unfinished = read_removing(&i.dir, name).map(|m| {
                let why = m
                    .error
                    .unwrap_or_else(|| format!("it stopped while {}", m.step.label()));
                format!("a removal was started and did not finish: {why}")
            });
            Ok(Facts {
                project: name.to_string(),
                context: file.context,
                tickets: ticket_ids.len(),
                running: 0,
                ticket_ids,
                sandbox,
                sandbox_shared_with,
                repo_url,
                secret,
                secret_stored,
                secret_shared_with,
                has_runs,
                next_number,
                unfinished,
            })
        })
        .await??;
        if let Some(r) = &self.inner.runner {
            f.running = f.ticket_ids.iter().filter(|id| r.is_active(id)).count();
        }
        let now = self
            .inner
            .removals
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(name)
            .copied();
        if let Some(step) = now {
            f.unfinished = Some(format!(
                "a removal of {name} is running now: {}",
                step.label()
            ));
        }
        Ok(f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ticket::Context;
    use std::time::{Duration, Instant};

    fn bob() -> Facts {
        Facts {
            project: "bob".into(),
            context: Context::Personal,
            tickets: 12,
            ticket_ids: vec![],
            running: 2,
            sandbox: "mh-p-bob".into(),
            sandbox_shared_with: None,
            repo_url: Some("https://github.com/Guilospanck/bob.git".into()),
            secret: Some("BOB_GITHUB_TOKEN".into()),
            secret_stored: true,
            secret_shared_with: None,
            has_runs: true,
            next_number: 13,
            unfinished: None,
        }
    }

    #[test]
    fn lines_match_the_spec_example() {
        let (deletes, keeps) = lines(&bob());
        assert_eq!(
            deletes,
            [
                "12 tickets and their attachments",
                "2 running agents are stopped",
                "the sandbox mh-p-bob and everything in it",
                "saved runs and transcripts",
                "osh's copy of the GitHub token BOB_GITHUB_TOKEN",
            ]
        );
        assert_eq!(
            keeps,
            [
                "the GitHub repo https://github.com/Guilospanck/bob.git",
                REVOKE_LINE,
                "the ticket number counter (a new bob project continues at T-0013)",
            ]
        );
    }

    #[test]
    fn lines_leave_out_what_does_not_exist() {
        let f = Facts {
            tickets: 0,
            running: 0,
            has_runs: false,
            secret_stored: false,
            ..bob()
        };
        let (deletes, keeps) = lines(&f);
        assert_eq!(deletes, ["the sandbox mh-p-bob and everything in it"]);
        assert_eq!(
            keeps,
            [
                "the GitHub repo https://github.com/Guilospanck/bob.git",
                "the ticket number counter (a new bob project continues at T-0013)",
            ]
        );
        let f = Facts {
            tickets: 1,
            running: 1,
            ..bob()
        };
        let (deletes, _) = lines(&f);
        assert_eq!(deletes[0], "1 ticket and its attachments");
        assert_eq!(deletes[1], "1 running agent is stopped");
        let f = Facts {
            repo_url: Some("https://git.example.com/bob.git".into()),
            ..bob()
        };
        assert_eq!(lines(&f).1[0], "the repo https://git.example.com/bob.git");
        let f = Facts {
            repo_url: None,
            secret: None,
            secret_stored: false,
            ..bob()
        };
        assert_eq!(
            lines(&f).1,
            ["the ticket number counter (a new bob project continues at T-0013)"]
        );
    }

    #[test]
    fn shared_sandbox_and_secret_are_kept_with_who_uses_them() {
        let f = Facts {
            project: "a.b".into(),
            sandbox: "mh-p-a-b".into(),
            sandbox_shared_with: Some("a_b".into()),
            repo_url: Some("https://github.com/acme/x.git".into()),
            secret: Some("X_GITHUB_TOKEN".into()),
            secret_stored: true,
            secret_shared_with: Some("x2".into()),
            ..bob()
        };
        let (deletes, keeps) = lines(&f);
        assert!(
            !deletes
                .iter()
                .any(|l| l.contains("sandbox") || l.contains("GitHub token")),
            "{deletes:?}"
        );
        assert_eq!(
            keeps,
            [
                "the GitHub repo https://github.com/acme/x.git",
                "the sandbox mh-p-a-b is kept: project a_b uses it too",
                "osh's copy of the GitHub token X_GITHUB_TOKEN is kept: project x2 uses it too",
                REVOKE_LINE,
                "the ticket number counter (a new a.b project continues at T-0013)",
            ]
        );
    }

    #[test]
    fn codes_are_one_time_and_expire() {
        let t0 = Instant::now();
        let mut c = ConfirmCodes::default();

        let code = c.issue("bob", t0).unwrap();
        assert_eq!(code.len(), 8);
        assert!(
            code.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
            "{code}"
        );
        assert!(c.take("bob", &code, t0));
        assert!(!c.take("bob", &code, t0));

        let code = c.issue("bob", t0).unwrap();
        assert!(!c.take("bob", "wrong", t0));
        assert!(!c.take("bob", &code, t0), "the wrong try spent it");

        let c1 = c.issue("bob", t0).unwrap();
        let _c2 = c.issue("bob", t0).unwrap();
        assert!(!c.take("bob", &c1, t0), "a newer preview replaced it");
        let c2 = c.issue("bob", t0).unwrap();
        assert!(c.take("bob", &c2, t0));

        let code = c.issue("bob", t0).unwrap();
        assert!(!c.take("ann", &code, t0), "tied to its project");
        assert!(!c.take("bob", &code, t0 + CODE_LIFE), "expired");

        let code = c.issue("bob", t0).unwrap();
        assert!(c.take("bob", &code, t0 + CODE_LIFE - Duration::from_secs(1)));
    }
}
