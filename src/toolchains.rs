//! Toolchains per project: the catalog, what a project file records, detection from a list
//! of repository paths, and what the owner is told about each toolchain.
//!
//! Repository text is untrusted: marker paths are only compared with the catalog's names and
//! a version is only accepted when it matches [`valid_version`].

use serde::{Deserialize, Serialize};

/// Where a toolchain lives once installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Install {
    /// In `$HOME` of the sandbox: installed by millhouse at the next run.
    Home,
    /// In the image: needs root, so a new image.
    Image,
}

/// One row of the catalog.
#[derive(Debug, Clone, Copy)]
pub struct Entry {
    pub id: &'static str,
    pub label: &'static str,
    /// File names (at any depth) that say the repository needs this toolchain.
    pub markers: &'static [&'static str],
    pub install: Install,
    /// The file that pins a version, when there is one.
    pub pin_file: &'static [&'static str],
    /// The osh toolchain group the toolchain needs open, when it has one.
    pub group: Option<&'static str>,
    /// Commands that must work for the toolchain to count as ready.
    pub verify: &'static [&'static str],
    /// The apt packages of an image entry.
    pub apt: &'static [&'static str],
}

/// A bare `Makefile` is not a marker: too many repositories have one. `swift` is never an
/// entry: Swift on Linux cannot build Apple targets.
pub const CATALOG: &[Entry] = &[
    Entry {
        id: "go",
        label: "Go",
        markers: &["go.mod", "go.work"],
        install: Install::Home,
        pin_file: &[],
        group: Some("go"),
        verify: &["go version"],
        apt: &[],
    },
    Entry {
        id: "zig",
        label: "Zig",
        markers: &["build.zig", "build.zig.zon"],
        install: Install::Home,
        pin_file: &["build.zig.zon"],
        group: Some("zig"),
        verify: &["zig version"],
        apt: &[],
    },
    Entry {
        id: "node",
        label: "Node",
        markers: &["package.json"],
        install: Install::Home,
        pin_file: &[".nvmrc", ".node-version"],
        group: Some("node"),
        verify: &["node --version"],
        apt: &[],
    },
    Entry {
        id: "python",
        label: "Python",
        markers: &["pyproject.toml", "requirements.txt", "uv.lock"],
        install: Install::Home,
        pin_file: &[".python-version"],
        group: Some("python"),
        verify: &["python3 --version"],
        apt: &[],
    },
    Entry {
        id: "rust",
        label: "Rust",
        markers: &["Cargo.toml", "rust-toolchain.toml"],
        install: Install::Image,
        pin_file: &["rust-toolchain.toml"],
        group: Some("rust"),
        verify: &["cargo --version && cc --version"],
        apt: &["build-essential", "pkg-config"],
    },
    Entry {
        id: "c",
        label: "C / C++",
        markers: &["CMakeLists.txt", "meson.build", "configure.ac"],
        install: Install::Image,
        pin_file: &[],
        group: None,
        verify: &["cc --version", "cmake --version"],
        apt: &["build-essential", "cmake", "pkg-config"],
    },
];

pub fn entry(id: &str) -> Option<&'static Entry> {
    CATALOG.iter().find(|e| e.id == id)
}

/// Folders whose files are never evidence of what the project needs.
const SKIPPED: &[&str] = &["node_modules", "vendor", "third_party"];

/// A marker at most this deep (0 is the top folder) counts; `find -maxdepth 3` sees the same.
const MAX_DEPTH: usize = 2;

/// How many marker paths one toolchain remembers.
const FOUND_IN_MAX: usize = 3;

/// Who put a toolchain on a project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Detected,
    Owner,
}

/// A toolchain of a project, as the project file holds it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectToolchain {
    pub id: String,
    pub source: Source,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub found_in: Vec<String>,
}

/// What detection found for one toolchain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub id: &'static str,
    /// A marker in the top folder. Else only in a subfolder.
    pub strong: bool,
    pub found_in: Vec<String>,
}

/// The catalog toolchains whose markers are among `paths` (repository-relative, `/`
/// separated), in catalog order.
pub fn detect<S: AsRef<str>>(paths: &[S]) -> Vec<Found> {
    let mut out = vec![];
    for e in CATALOG {
        let (mut strong, mut weak) = (vec![], vec![]);
        for p in paths {
            let p = p.as_ref();
            let parts: Vec<&str> = p.split('/').collect();
            let Some((name, dirs)) = parts.split_last() else {
                continue;
            };
            if dirs.len() > MAX_DEPTH
                || dirs.iter().any(|d| SKIPPED.contains(d))
                || !e.markers.contains(name)
            {
                continue;
            }
            if dirs.is_empty() {
                strong.push(p.to_string());
            } else {
                weak.push(p.to_string());
            }
        }
        let is_strong = !strong.is_empty();
        let mut found_in = if is_strong { strong } else { weak };
        found_in.sort();
        found_in.dedup();
        found_in.truncate(FOUND_IN_MAX);
        if !found_in.is_empty() {
            out.push(Found {
                id: e.id,
                strong: is_strong,
                found_in,
            });
        }
    }
    out
}

/// The project's toolchains from detection: every found id as `detected`, except those the
/// owner removed (`ignored`).
pub fn from_detected(found: &[Found], ignored: &[String]) -> Vec<ProjectToolchain> {
    found
        .iter()
        .filter(|f| !ignored.iter().any(|i| i == f.id))
        .map(|f| ProjectToolchain {
            id: f.id.into(),
            source: Source::Detected,
            found_in: f.found_in.clone(),
        })
        .collect()
}

/// Whether a version text from the repository may be used: `^[0-9A-Za-z.+_-]{1,32}$`.
pub fn valid_version(v: &str) -> bool {
    (1..=32).contains(&v.len())
        && v.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'+' | b'_' | b'-'))
}

/// The version a pin file names, if it names one that [`valid_version`] accepts. `None` for
/// "no pin": the latest stable release is installed.
pub fn parse_pin(id: &str, file: &str, text: &str) -> Option<String> {
    let raw = match (id, file) {
        ("node", _) => text
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty() && !l.starts_with('#'))?
            .trim_start_matches('v')
            .to_string(),
        ("python", _) => text
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty() && !l.starts_with('#'))?
            .to_string(),
        ("zig", "build.zig.zon") => quoted_after(text, ".minimum_zig_version")?,
        ("rust", "rust-toolchain.toml") => quoted_after(text, "channel")?,
        _ => return None,
    };
    valid_version(&raw).then_some(raw)
}

/// The first `"..."` after `key =` or `key  =` on a line of `text`.
fn quoted_after(text: &str, key: &str) -> Option<String> {
    text.lines().find_map(|l| {
        let rest = l.trim().strip_prefix(key)?.trim_start().strip_prefix('=')?;
        let rest = rest.trim_start().strip_prefix('"')?;
        Some(rest[..rest.find('"')?].to_string())
    })
}

/// What the owner is told about a toolchain of a project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Verified in the sandbox (set by the run-time check).
    Ready,
    /// Installed in `$HOME` at the next run.
    Home,
    /// Needs an image the project does not have.
    NeedsImage,
    /// An image toolchain found only below the top folder: a hint, never a block.
    Suggested,
    /// Not checked yet.
    Unknown,
}

/// The state of `t` before any run-time check: `has_image` is whether the project has an
/// image of its own.
pub fn state_of(t: &ProjectToolchain, has_image: bool) -> State {
    let Some(e) = entry(&t.id) else {
        return State::Unknown;
    };
    match e.install {
        Install::Home => State::Home,
        Install::Image if has_image => State::Unknown,
        Install::Image => {
            let weak_only = t.source == Source::Detected
                && !t.found_in.is_empty()
                && t.found_in.iter().all(|p| p.contains('/'));
            if weak_only {
                State::Suggested
            } else {
                State::NeedsImage
            }
        }
    }
}

/// A toolchain of a project with its state, for the API.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ToolchainView {
    pub id: String,
    pub source: Source,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub found_in: Vec<String>,
    pub state: State,
}

pub fn views(list: &[ProjectToolchain], has_image: bool) -> Vec<ToolchainView> {
    list.iter()
        .map(|t| ToolchainView {
            id: t.id.clone(),
            source: t.source,
            found_in: t.found_in.clone(),
            state: state_of(t, has_image),
        })
        .collect()
}

/// A catalog row for the API.
#[derive(Debug, Clone, Serialize)]
pub struct CatalogRow {
    pub id: &'static str,
    pub label: &'static str,
    pub install: Install,
    pub markers: &'static [&'static str],
}

pub fn catalog_rows() -> Vec<CatalogRow> {
    CATALOG
        .iter()
        .map(|e| CatalogRow {
            id: e.id,
            label: e.label,
            install: e.install,
            markers: e.markers,
        })
        .collect()
}

/// What a sandbox needs from its projects' files: the union of their toolchain ids in
/// catalog order, and the image of the first project (by name) that has one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Needs {
    pub image: Option<String>,
    pub ids: Vec<&'static str>,
}

/// `files` are the project files of one sandbox, in name order.
pub fn needs<'a>(
    files: impl IntoIterator<Item = (&'a [ProjectToolchain], Option<&'a str>)>,
) -> Needs {
    let mut n = Needs::default();
    let mut ids: Vec<&str> = vec![];
    for (list, image) in files {
        if n.image.is_none() {
            n.image = image.map(str::to_string);
        }
        ids.extend(list.iter().map(|t| t.id.as_str()));
    }
    n.ids = CATALOG
        .iter()
        .map(|e| e.id)
        .filter(|id| ids.contains(id))
        .collect();
    n
}

/// The osh groups for a sandbox spec: only when the context lists its own `toolchains`
/// (which replaces osh's defaults), that list plus the group of each needed toolchain.
/// `None` leaves the key out so osh opens its default groups.
pub fn spec_groups(context: &[String], needs: &Needs) -> Option<Vec<String>> {
    if context.is_empty() {
        return None;
    }
    let mut out: Vec<String> = context.to_vec();
    for id in &needs.ids {
        if let Some(g) = entry(id).and_then(|e| e.group)
            && !out.iter().any(|o| o == g)
        {
            out.push(g.to_string());
        }
    }
    Some(out)
}

/// Why a list of ids from a request is refused, or the ids sorted in catalog order and
/// without repeats.
pub fn check_ids(ids: &[String]) -> Result<Vec<&'static str>, String> {
    let mut out = vec![];
    for id in ids {
        match entry(id) {
            Some(e) => out.push(e.id),
            None => {
                let known: Vec<&str> = CATALOG.iter().map(|e| e.id).collect();
                return Err(format!(
                    "unknown toolchain \"{}\"; the known ones are {}",
                    id.chars().take(40).collect::<String>(),
                    known.join(", ")
                ));
            }
        }
    }
    Ok(CATALOG
        .iter()
        .map(|e| e.id)
        .filter(|id| out.contains(id))
        .collect())
}

/// What a change of the list does and when.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Change {
    pub added: Vec<String>,
    pub removed: Vec<String>,
    /// Added `$HOME` toolchains: installed at the next run.
    pub next_run: Vec<String>,
    /// Added image toolchains the project's image does not hold.
    pub needs_image: Vec<String>,
}

/// Sets the project's list to `ids` (already checked): a new id is `owner`'s and leaves
/// `ignored`; a removed `detected` id goes to `ignored`; a kept one stays as it is.
pub fn apply_ids(
    list: &mut Vec<ProjectToolchain>,
    ignored: &mut Vec<String>,
    ids: &[&'static str],
    has_image: bool,
) -> Change {
    let mut c = Change::default();
    let old = std::mem::take(list);
    for t in &old {
        if !ids.contains(&t.id.as_str()) {
            c.removed.push(t.id.clone());
            if t.source == Source::Detected && !ignored.contains(&t.id) {
                ignored.push(t.id.clone());
            }
        }
    }
    for id in ids {
        match old.iter().find(|t| t.id == *id) {
            Some(t) => list.push(t.clone()),
            None => {
                ignored.retain(|i| i != id);
                list.push(ProjectToolchain {
                    id: (*id).into(),
                    source: Source::Owner,
                    found_in: vec![],
                });
                c.added.push((*id).into());
                match entry(id).map(|e| e.install) {
                    Some(Install::Home) => c.next_run.push((*id).into()),
                    _ if !has_image => c.needs_image.push((*id).into()),
                    _ => {}
                }
            }
        }
    }
    ignored.sort();
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(f: &[Found]) -> Vec<&str> {
        f.iter().map(|f| f.id).collect()
    }

    #[test]
    fn every_marker_finds_its_toolchain() {
        for e in CATALOG {
            for m in e.markers {
                let f = detect(&[*m]);
                assert_eq!(ids(&f), [e.id], "{m}");
                assert!(f[0].strong, "{m}");
            }
        }
    }

    #[test]
    fn a_subfolder_match_is_weak_and_the_top_folder_wins() {
        let f = detect(&["svc/go.mod", "docs/examples/go.mod"]);
        assert_eq!(ids(&f), ["go"]);
        assert!(!f[0].strong);
        assert_eq!(f[0].found_in, ["docs/examples/go.mod", "svc/go.mod"]);
        let f = detect(&["svc/go.mod", "go.mod"]);
        assert!(f[0].strong);
        assert_eq!(f[0].found_in, ["go.mod"]);
    }

    #[test]
    fn deep_paths_and_skipped_folders_do_not_count() {
        assert!(detect(&["a/b/c/go.mod"]).is_empty());
        assert!(detect(&["node_modules/x/package.json"]).is_empty());
        assert!(detect(&["a/vendor/go.mod", "third_party/Cargo.toml"]).is_empty());
        assert_eq!(ids(&detect(&["a/b/go.mod"])), ["go"]);
    }

    #[test]
    fn a_bare_makefile_is_no_marker() {
        assert!(detect(&["Makefile", "GNUmakefile", "src/main.c"]).is_empty());
    }

    #[test]
    fn found_in_keeps_three_paths() {
        let p: Vec<String> = (0..6).map(|i| format!("s{i}/go.mod")).collect();
        assert_eq!(detect(&p)[0].found_in.len(), 3);
    }

    #[test]
    fn detection_follows_catalog_order() {
        let f = detect(&["package.json", "go.mod", "build.zig"]);
        assert_eq!(ids(&f), ["go", "zig", "node"]);
    }

    #[test]
    fn ignored_ids_are_never_added_back() {
        let f = detect(&["go.mod", "package.json"]);
        let l = from_detected(&f, &["node".to_string()]);
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].id, "go");
        assert_eq!(l[0].source, Source::Detected);
    }

    #[test]
    fn versions_follow_the_strict_pattern() {
        for ok in ["1.22.3", "v1", "0.14.0-dev.1+abc", "3.12", "stable"] {
            assert!(valid_version(ok), "{ok}");
        }
        for bad in ["", "1 2", "1;rm", "$(x)", "a/b", &"1".repeat(33), "é"] {
            assert!(!valid_version(bad), "{bad}");
        }
    }

    #[test]
    fn pins_are_read_per_file() {
        assert_eq!(
            parse_pin("node", ".nvmrc", "v22.1.0\n").as_deref(),
            Some("22.1.0")
        );
        assert_eq!(
            parse_pin("node", ".nvmrc", "# c\n\n20\n").as_deref(),
            Some("20")
        );
        assert_eq!(
            parse_pin("python", ".python-version", "3.12.1\n").as_deref(),
            Some("3.12.1")
        );
        let zon = ".{\n    .name = \"x\",\n    .minimum_zig_version = \"0.14.0\",\n}";
        assert_eq!(
            parse_pin("zig", "build.zig.zon", zon).as_deref(),
            Some("0.14.0")
        );
        assert_eq!(
            parse_pin("zig", "build.zig.zon", ".{ .name = \"x\" }"),
            None
        );
        let rt = "[toolchain]\nchannel = \"1.80.0\"\n";
        assert_eq!(
            parse_pin("rust", "rust-toolchain.toml", rt).as_deref(),
            Some("1.80.0")
        );
        assert_eq!(parse_pin("node", ".nvmrc", "$(evil)"), None);
        assert_eq!(parse_pin("go", "go.mod", "go 1.22"), None);
    }

    fn tc(id: &str, source: Source, found: &[&str]) -> ProjectToolchain {
        ProjectToolchain {
            id: id.into(),
            source,
            found_in: found.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn states_follow_the_install_kind_and_the_depth() {
        assert_eq!(state_of(&tc("go", Source::Owner, &[]), false), State::Home);
        assert_eq!(
            state_of(&tc("rust", Source::Owner, &[]), false),
            State::NeedsImage
        );
        assert_eq!(
            state_of(&tc("rust", Source::Detected, &["Cargo.toml"]), false),
            State::NeedsImage
        );
        assert_eq!(
            state_of(&tc("rust", Source::Detected, &["svc/Cargo.toml"]), false),
            State::Suggested
        );
        assert_eq!(
            state_of(&tc("rust", Source::Owner, &[]), true),
            State::Unknown
        );
        assert_eq!(
            state_of(&tc("nope", Source::Owner, &[]), false),
            State::Unknown
        );
    }

    #[test]
    fn spec_groups_leave_the_key_out_unless_the_context_lists_its_own() {
        let n = needs([(&[tc("zig", Source::Owner, &[])][..], None)]);
        assert_eq!(spec_groups(&[], &n), None);
        assert_eq!(
            spec_groups(&["claude-code".to_string()], &n),
            Some(vec!["claude-code".to_string(), "zig".to_string()])
        );
        let n = needs([(&[tc("zig", Source::Owner, &[])][..], None)]);
        assert_eq!(
            spec_groups(&["zig".to_string()], &n),
            Some(vec!["zig".to_string()])
        );
        // a toolchain with no group adds none
        let n = needs([(&[tc("c", Source::Owner, &[])][..], None)]);
        assert_eq!(
            spec_groups(&["x".to_string()], &n),
            Some(vec!["x".to_string()])
        );
    }

    #[test]
    fn a_shared_sandbox_needs_the_union_and_the_first_image() {
        let a = [tc("node", Source::Owner, &[]), tc("go", Source::Owner, &[])];
        let b = [tc("go", Source::Owner, &[]), tc("zig", Source::Owner, &[])];
        let n = needs([(&a[..], None), (&b[..], Some("mh-tc-1:latest"))]);
        assert_eq!(n.ids, ["go", "zig", "node"]);
        assert_eq!(n.image.as_deref(), Some("mh-tc-1:latest"));
        let n = needs([(&a[..], Some("one")), (&b[..], Some("two"))]);
        assert_eq!(n.image.as_deref(), Some("one"));
    }

    #[test]
    fn ids_are_checked_and_ordered() {
        assert_eq!(
            check_ids(&["zig".into(), "go".into(), "zig".into()]).unwrap(),
            ["go", "zig"]
        );
        assert!(check_ids(&["swift".into()]).unwrap_err().contains("swift"));
        assert!(check_ids(&[]).unwrap().is_empty());
    }

    #[test]
    fn removing_a_detected_id_ignores_it_and_adding_it_back_lets_it_go() {
        let mut l = vec![
            tc("node", Source::Detected, &["package.json"]),
            tc("go", Source::Owner, &[]),
        ];
        let mut ig = vec![];
        let c = apply_ids(&mut l, &mut ig, &["go", "rust"], false);
        assert_eq!(c.removed, ["node"]);
        assert_eq!(c.added, ["rust"]);
        assert_eq!(c.needs_image, ["rust"]);
        assert!(c.next_run.is_empty());
        assert_eq!(ig, ["node"]);
        assert_eq!(
            l.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            ["go", "rust"]
        );
        let c = apply_ids(&mut l, &mut ig, &["go", "node", "rust"], false);
        assert_eq!(c.added, ["node"]);
        assert_eq!(c.next_run, ["node"]);
        assert!(ig.is_empty());
        // an owner-added one that is removed is not ignored
        let c = apply_ids(&mut l, &mut ig, &["node", "rust"], false);
        assert_eq!(c.removed, ["go"]);
        assert!(ig.is_empty());
    }

    #[test]
    fn an_added_image_toolchain_with_an_image_needs_none() {
        let mut l = vec![];
        let mut ig = vec![];
        let c = apply_ids(&mut l, &mut ig, &["c"], true);
        assert!(c.needs_image.is_empty());
    }
}
