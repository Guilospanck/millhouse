//! The web page of a repository, from its clone URL, whatever git provider it is on.

/// `url` (https, ssh or `git@host:path`) as the address of the repository's page; none when
/// it names no host and path. What a browser must not get, such as a login in the URL, is
/// left out.
pub fn repo_page(url: &str) -> Option<String> {
    let url = url.trim();
    let (scheme, rest, ssh) = if let Some(r) = url.strip_prefix("https://") {
        ("https", r, false)
    } else if let Some(r) = url.strip_prefix("http://") {
        ("http", r, false)
    } else if let Some(r) = url.strip_prefix("ssh://") {
        ("https", r, true)
    } else if url.contains("://") {
        return None;
    } else {
        // git@host:path
        let (host, path) = url.split_once(':')?;
        if host.contains('/') {
            return None;
        }
        return page("https", host, path, true);
    };
    let (host, path) = rest.split_once('/')?;
    page(scheme, host, path, ssh)
}

fn page(scheme: &str, host: &str, path: &str, ssh: bool) -> Option<String> {
    let host = host.rsplit_once('@').map_or(host, |(_, h)| h);
    let host = if ssh {
        web_host(host.split(':').next()?)
    } else {
        host.to_string()
    };
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let named = |s: &str, more: &[u8]| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || more.contains(&b))
    };
    if host.starts_with('-')
        || !named(&host, b".-:")
        || !named(path, b"._-/~%+")
        || path.split('/').any(|p| p == "..")
    {
        return None;
    }
    // Azure's ssh path is not its page's
    if ssh && host == "dev.azure.com" {
        let p: Vec<&str> = path.split('/').collect();
        return match p[..] {
            ["v3", org, project, repo] => {
                Some(format!("https://{host}/{org}/{project}/_git/{repo}"))
            }
            _ => None,
        };
    }
    Some(format!("{scheme}://{host}/{path}"))
}

/// The web host of an ssh host: the providers' own ssh names, and `github.com-work`, the
/// usual way to name a second key in `~/.ssh/config`.
fn web_host(host: &str) -> String {
    let host = match host {
        "ssh.github.com" => "github.com",
        "altssh.gitlab.com" => "gitlab.com",
        "altssh.bitbucket.org" => "bitbucket.org",
        "ssh.dev.azure.com" => "dev.azure.com",
        h => h,
    };
    match host.rsplit_once('.') {
        // no top-level domain has a `-` but the `xn--` ones
        Some((name, end)) if !end.starts_with("xn--") => {
            format!("{name}.{}", end.split('-').next().unwrap_or(end))
        }
        _ => host.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_provider_has_a_page() {
        for (url, want) in [
            ("https://github.com/a/app.git", "https://github.com/a/app"),
            ("git@github.com:a/app.git", "https://github.com/a/app"),
            ("git@github.com-work:a/app.git", "https://github.com/a/app"),
            (
                "ssh://git@ssh.github.com:443/a/app",
                "https://github.com/a/app",
            ),
            (
                "git@gitlab.com:group/sub/app.git",
                "https://gitlab.com/group/sub/app",
            ),
            (
                "ssh://git@git.acme.io:2222/team/app.git",
                "https://git.acme.io/team/app",
            ),
            (
                "http://localhost:3000/me/app.git/",
                "http://localhost:3000/me/app",
            ),
            ("git@bitbucket.org:t/app.git", "https://bitbucket.org/t/app"),
            (
                "git@ssh.dev.azure.com:v3/org/proj/app",
                "https://dev.azure.com/org/proj/_git/app",
            ),
            ("git@codeberg.org:me/app.git", "https://codeberg.org/me/app"),
        ] {
            assert_eq!(repo_page(url).as_deref(), Some(want), "{url}");
        }
        // a login in the URL does not reach the browser
        let url = format!("https://me:{}@gitlab.com/a/app.git", "secret");
        assert_eq!(repo_page(&url).as_deref(), Some("https://gitlab.com/a/app"));
    }

    #[test]
    fn what_is_no_repository_has_none() {
        for url in [
            "",
            "app",
            "/home/me/app.git",
            "file:///home/me/app",
            "https://github.com",
            "https://github.com/",
            "https://github.com/a/../b",
            "https://github.com/a/app?x=1",
            "https://github.com/a/app\" --x",
            "--new:window",
            "javascript:alert(1)",
        ] {
            assert_eq!(repo_page(url), None, "{url}");
        }
    }
}
