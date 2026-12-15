//! Adding and removing entries of `<home>/computers.toml`.
//!
//! The file is only ever changed as text: a new entry is appended at the end, a removed
//! one is cut out with the comments that sit right on it, and everything else (other
//! entries, comments, blank lines) stays as it was. The result is parsed again before it
//! is written; when it is not exactly the old list plus or minus that one entry, nothing
//! is written and the error says to edit the file by hand. The write goes to a temporary
//! file next to it that is then renamed over it, under a lock, so a reader never sees half
//! a file and two writers never lose each other's change.
//!
//! The path is always `<home>/computers.toml`: nothing a caller passes names a file.

use super::{Computer, parse, program_ok, ssh_target_ok, this_computer};
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// The file's name in the home folder.
pub const FILE: &str = "computers.toml";
/// The lock taken while the file is read and rewritten.
const LOCK: &str = "computers.toml.lock";
/// The longest name a new computer can have.
pub const NAME_MAX: usize = 64;
/// The longest ssh target a new computer can have.
pub const SSH_MAX: usize = 255;
/// The longest program path a new computer can have.
pub const PROGRAM_MAX: usize = 1024;
/// A `computers.toml` bigger than this is not edited.
const FILE_MAX: u64 = 1 << 20;

/// A computer to add, as a form or the command line gives it. Empty program fields mean
/// the default (`millhouse`, `osh`, `claude` found on the remote `PATH`).
#[derive(Debug, Clone, Default, PartialEq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewComputer {
    pub name: String,
    pub ssh: String,
    #[serde(default)]
    pub millhouse: Option<String>,
    #[serde(default)]
    pub osh: Option<String>,
    #[serde(default)]
    pub claude: Option<String>,
}

/// A name a new computer may take: 1 to 64 letters, digits, spaces, `.`, `_` and `-`,
/// starting with a letter or digit and not ending with a space. (`computers.toml` written
/// by hand may hold other names; this is only for new ones.)
pub fn new_name_ok(name: &str) -> bool {
    let n = name.chars().count();
    (1..=NAME_MAX).contains(&n)
        && name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
        && !name.ends_with(' ')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '.' | '_' | '-'))
}

/// An ssh target a new computer may take: `ssh_target_ok`, and only the characters of a
/// host name, a user, an IPv6 address or a `Host` alias: letters, digits and `. _ - @ : %
/// [ ]`. No shell character can then reach a `ProxyCommand` or `Match exec` of the
/// user's ssh config through `%h`. (A hand-written file keeps the looser rule.)
pub fn new_ssh_ok(ssh: &str) -> bool {
    ssh_target_ok(ssh)
        && ssh.len() <= SSH_MAX
        && ssh.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '@' | ':' | '%' | '[' | ']')
        })
}

fn trimmed(s: &Option<String>) -> Option<&str> {
    s.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

impl NewComputer {
    /// The checked entry, or a short text that says what is wrong. `existing` is the list
    /// the file gives now (this Mac first).
    pub fn validate(&self, existing: &[Computer]) -> Result<Computer, String> {
        let name = self.name.trim();
        if name.eq_ignore_ascii_case(this_computer()) {
            return Err(format!(
                "`{}` is the name of this computer",
                this_computer()
            ));
        }
        if !new_name_ok(name) {
            return Err(format!(
                "the name must be 1 to {NAME_MAX} letters, digits, spaces, . _ or -, \
                 starting with a letter or digit"
            ));
        }
        if existing.iter().any(|c| c.name.eq_ignore_ascii_case(name)) {
            return Err(format!("there is already a computer named `{name}`"));
        }
        let ssh = self.ssh.trim();
        if !new_ssh_ok(ssh) {
            return Err(
                "the ssh target must be a host, user@host or a Host from ~/.ssh/config: \
                 letters, digits and . _ - @ : % [ ], not starting with -"
                    .into(),
            );
        }
        let mut c = Computer {
            name: name.to_string(),
            ssh: Some(ssh.to_string()),
            ..Computer::this_mac()
        };
        for (key, given, slot) in [
            ("millhouse", &self.millhouse, &mut c.millhouse),
            ("osh", &self.osh, &mut c.osh),
            ("claude", &self.claude, &mut c.claude),
        ] {
            if let Some(p) = trimmed(given) {
                if !program_ok(p) || p.len() > PROGRAM_MAX {
                    return Err(format!(
                        "`{key}` must be a program name or path: letters, digits and \
                         _ . / - + @ %, not starting with -"
                    ));
                }
                *slot = p.to_string();
            }
        }
        Ok(c)
    }
}

/// The file of `home`.
pub fn path(home: &Path) -> PathBuf {
    home.join(FILE)
}

/// Held while the file is read and rewritten; dropping it unlocks.
struct Lock {
    _file: File,
}

fn lock(home: &Path) -> io::Result<Lock> {
    let f = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(home.join(LOCK))?;
    // SAFETY: flock on a descriptor this function owns.
    if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(Lock { _file: f })
}

/// The file's text, empty when there is none.
fn read(home: &Path) -> Result<String, String> {
    let p = path(home);
    match std::fs::symlink_metadata(&p) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(String::new()),
        Err(e) => return Err(format!("{FILE}: {}", e.kind())),
        Ok(m) if !m.is_file() => return Err(format!("{FILE} is not a plain file")),
        Ok(m) if m.len() > FILE_MAX => return Err(format!("{FILE} is too large")),
        Ok(_) => {}
    }
    std::fs::read_to_string(&p).map_err(|e| format!("{FILE}: {}", e.kind()))
}

/// Write `text` to the file: a temporary file in the same folder, synced, then renamed
/// over the old one. The old file's permission bits stay; a new file is 0600.
fn write(home: &Path, text: &str) -> Result<(), String> {
    let p = path(home);
    let mode = std::fs::metadata(&p)
        .map(|m| m.permissions().mode() & 0o777)
        .unwrap_or(0o600);
    let err = |e: io::Error| format!("could not write {FILE}: {}", e.kind());
    let mut tmp = tempfile::Builder::new()
        .prefix(".computers.toml.")
        .tempfile_in(home)
        .map_err(err)?;
    tmp.write_all(text.as_bytes()).map_err(err)?;
    tmp.as_file()
        .set_permissions(std::fs::Permissions::from_mode(mode))
        .map_err(err)?;
    tmp.as_file().sync_all().map_err(err)?;
    tmp.persist(&p).map_err(|e| err(e.error))?;
    // The rename itself is on disk once the folder is synced.
    if let Ok(d) = File::open(home) {
        let _ = d.sync_all();
    }
    Ok(())
}

/// A TOML string for `s` (quotes and escapes as needed).
fn toml_str(s: &str) -> String {
    toml::Value::String(s.to_string()).to_string()
}

/// The text of one `[[computers]]` entry; the programs only when they are not the
/// default.
fn entry_text(c: &Computer) -> String {
    let mut t = format!(
        "[[computers]]\nname = {}\nssh = {}\n",
        toml_str(&c.name),
        toml_str(c.ssh.as_deref().unwrap_or_default())
    );
    let d = Computer::this_mac();
    for (k, v, default) in [
        ("millhouse", &c.millhouse, &d.millhouse),
        ("osh", &c.osh, &d.osh),
        ("claude", &c.claude, &d.claude),
    ] {
        if v != default {
            t.push_str(&format!("{k} = {}\n", toml_str(v)));
        }
    }
    t
}

const HAND_EDIT: &str = "could not change computers.toml safely; edit it by hand";

/// `text` with `c` appended.
fn with_added(text: &str, c: &Computer) -> Result<String, String> {
    let old = parse(text)?;
    let mut out = text.to_string();
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    // One blank line before the new entry, not more.
    if !out.trim().is_empty() && !out.ends_with("\n\n") {
        out.push('\n');
    }
    out.push_str(&entry_text(c));
    let new = parse(&out).map_err(|_| HAND_EDIT.to_string())?;
    let mut want = old;
    want.push(c.clone());
    if new != want {
        return Err(HAND_EDIT.into());
    }
    Ok(out)
}

/// Whether a line is a table header (`[x]` or `[[x]]`), and whether it is `[[computers]]`.
fn header(line: &str) -> Option<bool> {
    let t = line.trim();
    if !t.starts_with('[') {
        return None;
    }
    let t = t.split('#').next().unwrap_or("").trim();
    let compact: String = t.chars().filter(|c| !c.is_whitespace()).collect();
    Some(compact == "[[computers]]")
}

fn is_comment(line: &str) -> bool {
    line.trim_start().starts_with('#')
}

/// `text` without the entry named `name`.
fn with_removed(text: &str, name: &str) -> Result<String, String> {
    let old = parse(text)?;
    let Some(k) = old.iter().skip(1).position(|c| c.name == name) else {
        return Err(format!("no computer named `{name}`"));
    };
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let heads: Vec<(usize, bool)> = lines
        .iter()
        .enumerate()
        .filter_map(|(i, l)| header(l).map(|c| (i, c)))
        .collect();
    let entries: Vec<usize> = heads.iter().filter(|h| h.1).map(|h| h.0).collect();
    let start = *entries.get(k).ok_or_else(|| HAND_EDIT.to_string())?;
    let next = heads
        .iter()
        .map(|h| h.0)
        .find(|&i| i > start)
        .unwrap_or(lines.len());
    // Comments right above the next header belong to it; those right above this one go.
    let mut end = next;
    if next < lines.len() {
        while end > start + 1 && is_comment(lines[end - 1]) {
            end -= 1;
        }
    }
    let mut begin = start;
    while begin > 0 && is_comment(lines[begin - 1]) {
        begin -= 1;
    }
    let mut out: String = lines[..begin].concat();
    // One blank line between what stays, not two.
    let rest = lines[end..].concat();
    if out.ends_with("\n\n") && rest.starts_with('\n') {
        out.push_str(rest.strip_prefix('\n').unwrap_or(&rest));
    } else {
        out.push_str(&rest);
    }
    // The last entry went: no blank lines left at the end.
    if rest.is_empty() {
        while out.ends_with("\n\n") {
            out.pop();
        }
    }
    let new = parse(&out).map_err(|_| HAND_EDIT.to_string())?;
    let want: Vec<Computer> = old.into_iter().filter(|c| c.name != name).collect();
    if new != want {
        return Err(HAND_EDIT.into());
    }
    Ok(out)
}

/// Add `c` (from [`NewComputer::validate`]) to the file of `home`. A computer of the same
/// name that appeared meanwhile is an error.
pub fn add(home: &Path, n: &NewComputer) -> Result<Computer, String> {
    let _lock = lock(home).map_err(|e| format!("could not lock {FILE}: {}", e.kind()))?;
    let text = read(home)?;
    let c = n.validate(&parse(&text)?)?;
    write(home, &with_added(&text, &c)?)?;
    Ok(c)
}

/// Remove the computer named `name` from the file of `home`.
pub fn remove(home: &Path, name: &str) -> Result<(), String> {
    if name == this_computer() {
        return Err(format!("`{}` cannot be removed", this_computer()));
    }
    let _lock = lock(home).map_err(|e| format!("could not lock {FILE}: {}", e.kind()))?;
    let text = read(home)?;
    write(home, &with_removed(&text, name)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn new(name: &str, ssh: &str) -> NewComputer {
        NewComputer {
            name: name.into(),
            ssh: ssh.into(),
            ..NewComputer::default()
        }
    }

    #[test]
    fn names_for_new_computers() {
        for ok in ["mini", "Office Mac", "box-2", "a.b_c", "x"] {
            assert!(new_name_ok(ok), "{ok}");
        }
        for bad in [
            "",
            " mini",
            "mini ",
            "-x",
            ".x",
            "a/b",
            "a\nb",
            "a\u{7}b",
            "ü",
            "../x",
            &"x".repeat(65),
        ] {
            assert!(!new_name_ok(bad), "{bad:?}");
        }
    }

    #[test]
    fn validate_refuses_odd_fields() {
        let here = [Computer::this_mac()];
        let me = this_computer().to_uppercase();
        let err = new(&me, "h").validate(&here).unwrap_err();
        assert!(err.contains("is the name of this computer"), "{err}");
        assert!(new("m", "-oProxyCommand=x").validate(&here).is_err());
        assert!(new("m", "a b").validate(&here).is_err());
        assert!(new("m", "").validate(&here).is_err());
        assert!(new("m", &"h".repeat(256)).validate(&here).is_err());
        for bad in [
            "$(touch${IFS}/tmp/x)",
            "a;id",
            "a|b",
            "a`b`",
            "a'b",
            "h/x",
            "a&b",
            "a>b",
        ] {
            assert!(new("m", bad).validate(&here).is_err(), "{bad}");
        }
        for ok in [
            "me@mini.local",
            "mini",
            "10.0.0.2",
            "[fe80::1%en0]",
            "me@h_2-x",
        ] {
            assert!(new("m", ok).validate(&here).is_ok(), "{ok}");
        }
        let mut n = new("m", "h");
        n.millhouse = Some("x; rm -rf /".into());
        assert!(n.validate(&here).is_err());
        n.millhouse = Some("-x".into());
        assert!(n.validate(&here).is_err());
        n.millhouse = Some("  /opt/bin/millhouse ".into());
        let c = n.validate(&here).unwrap();
        assert_eq!(c.millhouse, "/opt/bin/millhouse");
        assert_eq!((c.osh.as_str(), c.claude.as_str()), ("osh", "claude"));
        n.osh = Some("".into());
        assert_eq!(n.validate(&here).unwrap().osh, "osh");
        let two = [
            Computer::this_mac(),
            Computer {
                name: "Mini".into(),
                ssh: Some("h".into()),
                ..Computer::this_mac()
            },
        ];
        assert!(
            new("mini", "h2")
                .validate(&two)
                .unwrap_err()
                .contains("already")
        );
    }

    #[test]
    fn add_creates_the_file_then_appends_keeping_comments() {
        let d = tempfile::tempdir().unwrap();
        add(d.path(), &new("mini", "me@mini.local")).unwrap();
        let t = std::fs::read_to_string(path(d.path())).unwrap();
        assert_eq!(
            t,
            "[[computers]]\nname = \"mini\"\nssh = \"me@mini.local\"\n"
        );
        let mode = std::fs::metadata(path(d.path()))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);

        std::fs::write(
            path(d.path()),
            format!("# my computers\n{t}# keep me\nmillhouse = \"/x/millhouse\""),
        )
        .unwrap();
        let mut n = new("box", "box");
        n.claude = Some("/opt/claude".into());
        add(d.path(), &n).unwrap();
        let t = std::fs::read_to_string(path(d.path())).unwrap();
        assert_eq!(
            t,
            "# my computers\n[[computers]]\nname = \"mini\"\nssh = \"me@mini.local\"\n\
             # keep me\nmillhouse = \"/x/millhouse\"\n\n\
             [[computers]]\nname = \"box\"\nssh = \"box\"\nclaude = \"/opt/claude\"\n"
        );
        let v = super::super::load(d.path()).unwrap();
        assert_eq!(v.len(), 3);
        assert_eq!(v[1].millhouse, "/x/millhouse");
        assert_eq!(v[2].claude, "/opt/claude");
        // No temporary file is left behind.
        let names: Vec<String> = std::fs::read_dir(d.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            names.iter().all(|n| !n.starts_with(".computers")),
            "{names:?}"
        );
    }

    #[test]
    fn add_refuses_a_file_it_cannot_extend_and_leaves_it_alone() {
        let d = tempfile::tempdir().unwrap();
        let inline = "computers = [{ name = \"a\", ssh = \"h\" }]\n";
        std::fs::write(path(d.path()), inline).unwrap();
        let e = add(d.path(), &new("b", "h2")).unwrap_err();
        assert!(e.contains("by hand"), "{e}");
        assert_eq!(std::fs::read_to_string(path(d.path())).unwrap(), inline);
        // A broken file is named, not overwritten.
        std::fs::write(path(d.path()), "[[computers\n").unwrap();
        assert!(
            add(d.path(), &new("b", "h2"))
                .unwrap_err()
                .starts_with("computers.toml")
        );
        assert_eq!(
            std::fs::read_to_string(path(d.path())).unwrap(),
            "[[computers\n"
        );
    }

    #[test]
    fn a_symlinked_file_is_not_followed() {
        let d = tempfile::tempdir().unwrap();
        let elsewhere = d.path().join("elsewhere");
        std::fs::write(&elsewhere, "keep").unwrap();
        std::os::unix::fs::symlink(&elsewhere, path(d.path())).unwrap();
        assert!(add(d.path(), &new("b", "h")).is_err());
        assert_eq!(std::fs::read_to_string(&elsewhere).unwrap(), "keep");
    }

    #[test]
    fn remove_cuts_out_one_entry_with_its_own_comments() {
        let d = tempfile::tempdir().unwrap();
        let text = "# top\n\n# the mini\n[[computers]]\nname = \"mini\"\nssh = \"m\" # inline\n\n\
                    # the box in the office\n[[computers]]\nname = \"box\"\nssh = \"b\"\n\n\
                    [[computers]]\nname = \"last\"\nssh = \"l\"\n";
        std::fs::write(path(d.path()), text).unwrap();
        remove(d.path(), "mini").unwrap();
        assert_eq!(
            std::fs::read_to_string(path(d.path())).unwrap(),
            "# top\n\n# the box in the office\n[[computers]]\nname = \"box\"\nssh = \"b\"\n\n\
             [[computers]]\nname = \"last\"\nssh = \"l\"\n"
        );
        remove(d.path(), "last").unwrap();
        assert_eq!(
            std::fs::read_to_string(path(d.path())).unwrap(),
            "# top\n\n# the box in the office\n[[computers]]\nname = \"box\"\nssh = \"b\"\n"
        );
        // added again after that: one blank line between
        add(d.path(), &new("again", "a")).unwrap();
        assert!(
            std::fs::read_to_string(path(d.path()))
                .unwrap()
                .ends_with("ssh = \"b\"\n\n[[computers]]\nname = \"again\"\nssh = \"a\"\n")
        );
        assert!(
            remove(d.path(), "nope")
                .unwrap_err()
                .contains("no computer")
        );
        assert!(remove(d.path(), this_computer()).is_err());
        let v = super::super::load(d.path()).unwrap();
        assert_eq!(
            v.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
            [crate::computers::this_computer(), "box", "again"]
        );
    }

    #[test]
    fn remove_refuses_what_it_cannot_cut_safely() {
        let d = tempfile::tempdir().unwrap();
        let inline = "computers = [{ name = \"a\", ssh = \"h\" }]\n";
        std::fs::write(path(d.path()), inline).unwrap();
        assert!(remove(d.path(), "a").unwrap_err().contains("by hand"));
        assert_eq!(std::fs::read_to_string(path(d.path())).unwrap(), inline);
    }

    #[test]
    fn names_with_quotes_are_written_as_toml_strings() {
        // Only possible for hand-written names; the writer still escapes.
        let c = Computer {
            name: "a\"b".into(),
            ssh: Some("h".into()),
            ..Computer::this_mac()
        };
        let t = with_added("", &c).unwrap();
        assert_eq!(parse(&t).unwrap()[1].name, "a\"b");
    }

    #[test]
    fn parallel_adds_both_land() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path().to_path_buf();
        let hs: Vec<_> = (0..8)
            .map(|i| {
                let home = home.clone();
                std::thread::spawn(move || add(&home, &new(&format!("c{i}"), "h")).unwrap())
            })
            .collect();
        for h in hs {
            h.join().unwrap();
        }
        assert_eq!(super::super::load(&home).unwrap().len(), 9);
    }
}
