//! Telling a failed GitHub token from other failures: git's own auth lines in a step's
//! output, and osh's refusal of a repo env var that has no stored token.

/// `Ticket.blocked_kind` of a ticket blocked on the project's GitHub token.
pub const GITHUB_TOKEN_KIND: &str = "github_token";

const GITHUB: &str = "https://github.com/";

/// Git's lines that say GitHub refused the credentials (exact substrings).
const AUTH_LINES: [&str; 4] = [
    "Authentication failed for 'https://github.com/",
    "remote: Invalid username or token",
    "Password authentication is not supported for Git operations",
    "could not read Username for 'https://github.com'",
];

const HTTP_403: &str = "The requested URL returned error: 403";

/// The line of `tail` that says GitHub refused the token, if one does.
pub fn github_auth_line(tail: &str) -> Option<&str> {
    let by_github = tail.contains(GITHUB);
    tail.lines()
        .find(|l| AUTH_LINES.iter().any(|a| l.contains(a)) || (by_github && l.contains(HTTP_403)))
}

/// Whether `tail` (a step's output) says GitHub refused the token.
pub fn github_auth_failed(tail: &str) -> bool {
    github_auth_line(tail).is_some()
}

/// The `owner/repo` of the first `https://github.com/` URL in `text`.
pub fn slug_in(text: &str) -> Option<String> {
    let start = text.find(GITHUB)?;
    let url: String = text[start..]
        .chars()
        .take_while(|c| !c.is_whitespace() && !"'\"<>".contains(*c))
        .collect();
    let url = url.trim_end_matches('/');
    let (o, r) = crate::gh::github_slug(url)?;
    Some(format!("{o}/{r}"))
}

/// The env var named by osh's refusal of a repo whose token is not stored
/// ("... `osh mcp secret set NAME` ...").
fn missing_var(msg: &str) -> Option<&str> {
    let rest = msg.split("osh mcp secret set ").nth(1)?;
    let end = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(rest.len());
    Some(&rest[..end])
}

/// Whether `msg` is osh's refusal for a repo env var that has no stored token: it tells
/// the user to run `osh mcp secret set <REPO>_GITHUB_TOKEN`.
pub fn token_missing_refusal(msg: &str) -> bool {
    missing_var(msg).is_some_and(|v| v.ends_with("_GITHUB_TOKEN"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_gits_auth_lines() {
        for l in [
            "fatal: Authentication failed for 'https://github.com/o/r.git/'",
            "remote: Invalid username or token. Password authentication is not supported",
            "remote: Support for password authentication was removed.\nfatal: Password authentication is not supported for Git operations",
            "fatal: could not read Username for 'https://github.com': No such device",
            "fatal: unable to access 'https://github.com/o/r.git/': The requested URL returned error: 403",
        ] {
            assert!(github_auth_failed(l), "{l}");
        }
        assert_eq!(
            slug_in("x 'https://github.com/o/r.git/'"),
            Some("o/r".into())
        );
    }

    #[test]
    fn other_failures_are_not_token_failures() {
        for l in [
            "error: invalid token in config near line 3",
            "fatal: unable to access 'https://github.com/o/r.git/': The requested URL returned error: 500",
            "fatal: unable to access 'https://example.com/o/r.git/': The requested URL returned error: 403",
            "fatal: unable to access 'https://github.com/o/r.git/': Could not resolve host: github.com",
            "stage prepare failed: the token budget ran out",
        ] {
            assert!(!github_auth_failed(l), "{l}");
        }
    }

    #[test]
    fn refusal_naming_the_env_var_is_a_token_refusal() {
        let m = "repo grants are off: the server operator has not listed any variable in OSH_MCP_REPO_VARS and stored no token; to allow MILLHOUSE_GITHUB_TOKEN, the user runs `osh mcp secret set MILLHOUSE_GITHUB_TOKEN` in a terminal of their own";
        assert!(token_missing_refusal(m));
        assert!(!token_missing_refusal(
            "share.path \"/x\" must be an absolute path"
        ));
        assert!(!token_missing_refusal(
            "to allow FOO, the user runs `osh mcp secret set FOO` in a terminal"
        ));
    }
}
