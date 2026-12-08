//! Error text that may reach a client names no absolute local path.

/// `text` with each `(root, replacement)` of `roots` replaced in order (roots of one
/// character are skipped), then `$HOME` written `~`, then every other absolute path cut
/// to its file name. Paths inside a sandbox (`/sandbox/...`) are not local and stay.
pub(crate) fn scrub_paths(text: &str, roots: &[(String, &str)]) -> String {
    let home = std::env::var_os("HOME").and_then(|h| h.into_string().ok());
    scrub_with_home(text, roots, home.as_deref())
}

fn scrub_with_home(text: &str, roots: &[(String, &str)], home: Option<&str>) -> String {
    let mut out = text.to_string();
    let home = home.map(|h| h.trim_end_matches('/'));
    let all = roots
        .iter()
        .map(|(r, to)| (r.as_str(), *to))
        .chain(home.map(|h| (h, "~")));
    for (root, to) in all.filter(|(r, _)| r.len() > 1) {
        out = out.replace(root, to);
    }
    cut_absolute(&out)
}

/// Characters that may come right before a path.
fn opens(c: char) -> bool {
    c.is_whitespace() || "'\"([<=,".contains(c)
}

/// Characters that end a path.
fn closes(c: char) -> bool {
    c.is_whitespace() || "'\"()[]<>,;".contains(c)
}

/// Every absolute path (a `/` at the start or after [`opens`], with more after it)
/// replaced by its last part, or `<path>` when it has none.
fn cut_absolute(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut prev: Option<char> = None;
    while let Some(c) = rest.chars().next() {
        if c == '/' && prev.is_none_or(opens) {
            let end = rest.find(closes).unwrap_or(rest.len());
            let token = &rest[..end];
            // Trailing `:` or `.` belongs to the sentence ("/a/b: not found").
            let path = token.trim_end_matches([':', '.']);
            let tail = &token[path.len()..];
            if path.len() > 1 && !(path == "/sandbox" || path.starts_with("/sandbox/")) {
                let name = path.rsplit('/').find(|p| !p.is_empty()).unwrap_or("<path>");
                out.push_str(name);
            } else {
                out.push_str(path);
            }
            out.push_str(tail);
            prev = token.chars().last();
            rest = &rest[end..];
            continue;
        }
        out.push(c);
        prev = Some(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrub_names_no_absolute_local_path() {
        let roots = vec![
            ("/u/me/.config/millhouse/".to_string(), ""),
            ("/u/me/.config/millhouse".to_string(), "."),
        ];
        let s = |t: &str| scrub_with_home(t, &roots, Some("/u/me"));
        // Inside the config folder: relative to it.
        assert_eq!(
            s("cannot remove /u/me/.config/millhouse/projects/bob.toml: denied"),
            "cannot remove projects/bob.toml: denied"
        );
        // Inside the home folder: under `~`.
        assert_eq!(
            s("osh: cannot read /u/me/.osh/secrets"),
            "osh: cannot read ~/.osh/secrets"
        );
        // Outside both: its file name only.
        assert_eq!(
            s("open '/opt/osh/state.db': gone. Also /var/tmp/x/."),
            "open 'state.db': gone. Also x."
        );
        assert_eq!(s("path=//"), "path=<path>");
        // Not local paths: kept.
        assert_eq!(
            s("see https://github.com/o/r.git and /sandbox/tickets/bob, 1/2 and/or /"),
            "see https://github.com/o/r.git and /sandbox/tickets/bob, 1/2 and/or /"
        );
    }
}
