//! Toolchains per project: the catalog, what a project file records, detection from a list
//! of repository paths, and what the owner is told about each toolchain.
//!
//! Repository text is untrusted: marker paths are only compared with the catalog's names and
//! a version is only accepted when it matches [`valid_version`].

use serde::{Deserialize, Serialize};

pub mod image;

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
    /// The image entry a `$HOME` entry needs as well (its packages go in the image): rust
    /// needs `c`'s C compiler and linker.
    pub image_part: Option<&'static str>,
    /// Why an entry needs a new image, for the block's reason.
    pub why: &'static str,
}

impl Entry {
    /// Whether the toolchain needs something only root can install: an image entry, or a
    /// `$HOME` entry with an image part.
    pub fn needs_root(&self) -> bool {
        self.install == Install::Image || self.image_part.is_some()
    }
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
        image_part: None,
        why: "",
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
        image_part: None,
        why: "",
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
        image_part: None,
        why: "",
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
        image_part: None,
        why: "",
    },
    Entry {
        id: "rust",
        label: "Rust",
        markers: &["Cargo.toml", "rust-toolchain.toml"],
        // rustup into `~/.cargo` at the run, so a `rust-toolchain(.toml)` pin is honoured;
        // the image only adds the `c` entry's C compiler and linker.
        install: Install::Home,
        // rustup reads `rust-toolchain` first when both are there.
        pin_file: &["rust-toolchain", "rust-toolchain.toml"],
        group: Some("rust"),
        verify: &["cargo --version && cc --version"],
        apt: &[],
        image_part: Some("c"),
        why: "cargo needs a C linker (cc), which needs root",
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
        image_part: None,
        why: "a C compiler and cmake need root to install",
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

/// Whether a version text from the repository may be used: `^[0-9A-Za-z.+_][0-9A-Za-z.+_-]{0,31}$`
/// (no leading `-`, so it is never read as an option).
pub fn valid_version(v: &str) -> bool {
    (1..=32).contains(&v.len())
        && !v.starts_with('-')
        && v.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'+' | b'_' | b'-'))
}

/// Whether `v` is a rust channel name rustup takes: `stable`, `beta` or `nightly`, each
/// with an optional `-YYYY-MM-DD`, or a release `1.83` / `1.83.0`. Nothing else (no host
/// triple, no custom toolchain name, no leading `-`).
pub fn valid_rust_channel(v: &str) -> bool {
    let digits = |s: &str, n: usize| s.len() == n && s.bytes().all(|b| b.is_ascii_digit());
    let num = |s: &str| (1..=4).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit());
    for ch in ["stable", "beta", "nightly"] {
        if let Some(rest) = v.strip_prefix(ch) {
            if rest.is_empty() {
                return true;
            }
            let Some(date) = rest.strip_prefix('-') else {
                return false;
            };
            let p: Vec<&str> = date.split('-').collect();
            return p.len() == 3 && digits(p[0], 4) && digits(p[1], 2) && digits(p[2], 2);
        }
    }
    let p: Vec<&str> = v.split('.').collect();
    (2..=3).contains(&p.len()) && p.iter().all(|x| num(x))
}

/// Whether a version text may be used for toolchain `id`: rust's [`valid_rust_channel`],
/// every other one's [`valid_version`].
fn pin_ok(id: &str, v: &str) -> bool {
    if id == "rust" {
        valid_rust_channel(v)
    } else {
        valid_version(v)
    }
}

/// The version a pin file names, if it names one that [`pin_ok`] accepts. `None` for
/// "no pin": the latest stable release is installed.
pub fn parse_pin(id: &str, file: &str, text: &str) -> Option<String> {
    raw_pin(id, file, text).filter(|v| pin_ok(id, v))
}

/// Whether a pin file names a version that [`pin_ok`] refuses (it is then ignored, with a
/// comment on the ticket).
pub fn pin_refused(id: &str, file: &str, text: &str) -> bool {
    raw_pin(id, file, text).is_some_and(|v| !pin_ok(id, &v))
}

fn raw_pin(id: &str, file: &str, text: &str) -> Option<String> {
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
        // The older file: the same TOML, or a bare channel on its first line.
        ("rust", "rust-toolchain") => match quoted_after(text, "channel") {
            Some(c) => c,
            None if text.contains('[') || text.contains('=') => return None,
            None => text
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty() && !l.starts_with('#'))?
                .to_string(),
        },
        _ => return None,
    };
    Some(raw)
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
        Install::Home if e.image_part.is_none() || has_image => State::Home,
        Install::Image if has_image => State::Unknown,
        Install::Home | Install::Image => {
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
    views_ready(list, has_image, &Default::default())
}

/// As [`views`], with `ready` the ids a run's check found working in the sandbox
/// (see [`ready`]): those show `ready`.
pub fn views_ready(
    list: &[ProjectToolchain],
    has_image: bool,
    ready: &std::collections::BTreeSet<String>,
) -> Vec<ToolchainView> {
    list.iter()
        .map(|t| ToolchainView {
            id: t.id.clone(),
            source: t.source,
            found_in: t.found_in.clone(),
            state: if ready.contains(&t.id) {
                State::Ready
            } else {
                state_of(t, has_image)
            },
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
/// catalog order, and the image its projects agree on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Needs {
    /// The one image the projects that have one name; `None` (the context's image) when
    /// none has one or when they name different ones (`images_differ`).
    pub image: Option<String>,
    pub ids: Vec<&'static str>,
    /// Two projects of the sandbox (a slug collision) name different images: neither is
    /// taken, the context's image is used, and the image flow says so.
    pub images_differ: bool,
}

/// `files` are the project files of one sandbox, in name order.
pub fn needs<'a>(
    files: impl IntoIterator<Item = (&'a [ProjectToolchain], Option<&'a str>)>,
) -> Needs {
    let mut n = Needs::default();
    let mut ids: Vec<&str> = vec![];
    for (list, image) in files {
        match (&n.image, image) {
            (None, Some(i)) if !n.images_differ => n.image = Some(i.to_string()),
            (Some(have), Some(i)) if have != i => {
                n.image = None;
                n.images_differ = true;
            }
            _ => {}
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
                match entry(id) {
                    Some(e) if e.needs_root() && !has_image => c.needs_image.push((*id).into()),
                    Some(e) if e.install == Install::Home => c.next_run.push((*id).into()),
                    _ => {}
                }
            }
        }
    }
    ignored.sort();
    c
}

// ---- At run time: what `prepare` asks the sandbox ----

/// Where the sandbox keeps the lines every command and session sources.
pub const ENV_FILE: &str = "$HOME/.millhouse/toolchains.env";

/// The `kind` of the ticket block for a toolchain that needs a new image.
pub const IMAGE_KIND: &str = "toolchain_image";

/// Positional arguments: $1 the folder to list, then the file names to look for (from the
/// catalog, never from the repository). Prints each match as a path relative to the
/// folder, up to three levels deep, skipping [`SKIPPED`] folders and `.git`.
pub const LIST_SCRIPT: &str = r#"set -f
cd "$1" || exit 2
shift
args=""
for n in "$@"; do args="$args -o -name $n"; done
find . -maxdepth 3 \( -name node_modules -o -name vendor -o -name third_party -o -name .git \) -prune -o -type f \( -name .mh-none$args \) -print
"#;

/// Positional arguments: $1 the folder, $2 the pin file's name (from the catalog). Prints
/// the file's first 4 KiB.
pub const PIN_SCRIPT: &str = r#"cd "$1" && head -c 4096 -- "$2""#;

/// Positional arguments: $1 the verify command (from the catalog), $2 the pinned version
/// or empty, $3 the toolchain id. Exit 0 when the command works with the toolchains file
/// sourced and, when a version is pinned, the tool is that version.
pub const VERIFY_SCRIPT: &str = r#"{ f="$HOME/.millhouse/toolchains.env"; [ -f "$f" ] && ( . "$f" ) >/dev/null 2>&1 && . "$f"; true; } && sh -c "$1" >/dev/null 2>&1 || exit 1
[ -n "$2" ] || exit 0
case "$3" in
  node) v=$(node --version 2>/dev/null) || exit 1
    case "$v" in "v$2"|"v$2".*) exit 0;; esac; exit 1;;
  zig) v=$(zig version 2>/dev/null) || exit 1
    [ "$v" = "$2" ]; exit $?;;
  python) v=$(python3 --version 2>&1) || exit 1
    case "$v" in "Python $2"|"Python $2".*) exit 0;; esac
    uv python find -- "$2" >/dev/null 2>&1; exit $?;;
  rust) RUSTUP_AUTO_INSTALL=0 rustup run -- "$2" rustc --version >/dev/null 2>&1; exit $?;;
esac
exit 0
"#;

/// What every install script starts with: strict mode, the lock, the architecture names, a
/// temp folder, `fetch` (https only), `envset` (rewrites one toolchain's section of the
/// toolchains file) and `install_dir` (moves a folder to `~/.local/<id>` and records the
/// version in `.mh-version`).
const INSTALL_PRELUDE: &str = r##"set -eu
umask 022
H=${HOME:?}
mkdir -p "$H/.millhouse" "$H/.local"
exec 9>"$H/.millhouse/toolchains.lock"
flock -w 900 9 || { echo "another install holds ~/.millhouse/toolchains.lock" >&2; exit 4; }
case "$(uname -m)" in
  x86_64|amd64) A=amd64; AZ=x86_64; AN=x64;;
  aarch64|arm64) A=arm64; AZ=aarch64; AN=arm64;;
  *) echo "unsupported processor $(uname -m)" >&2; exit 2;;
esac
T=$(mktemp -d "$H/.local/.tc.XXXXXX")
trap 'rm -rf "$T"' EXIT
fetch() { curl -fsSL --proto '=https' --tlsv1.2 --max-time 900 --retry 2 -o "$2" "$1"; }
sumcheck() { echo "$1  $2" | sha256sum -c - >/dev/null || { echo "checksum mismatch for $2" >&2; exit 5; }; }
envset() {
  f="$H/.millhouse/toolchains.env"; touch "$f"
  if ! sh -n "$f" 2>/dev/null; then mv -f "$f" "$f.bad"; : > "$f"; fi
  { sed "/^# mh:$1 begin\$/,/^# mh:$1 end\$/d" "$f"; echo "# mh:$1 begin"; cat; echo "# mh:$1 end"; } > "$f.tmp.$$"
  mv -f "$f.tmp.$$" "$f"
}
install_dir() {
  rm -rf "$H/.local/$1.new" "$H/.local/$1.old"
  mv "$2" "$H/.local/$1.new"
  if [ -e "$H/.local/$1" ]; then mv "$H/.local/$1" "$H/.local/$1.old"; fi
  mv "$H/.local/$1.new" "$H/.local/$1"
  rm -rf "$H/.local/$1.old"
  printf '%s\n' "$3" > "$H/.local/$1/.mh-version"
}
have() { [ "$(cat "$H/.local/$1/.mh-version" 2>/dev/null || true)" = "$2" ]; }
"##;

/// Go: the current stable release from go.dev, its `sha256`, into `~/.local/go`. $1 unused.
const GO_INSTALL: &str = r#"
command -v python3 >/dev/null 2>&1 || { echo "python3 is needed to read the release index (install python3 in the sandbox image)" >&2; exit 3; }
fetch "https://go.dev/dl/?mode=json" "$T/idx.json"
out=$(python3 -I - "$T/idx.json" "$A" <<'PY'
import json, re, sys
for r in json.load(open(sys.argv[1])):
    if not r.get("stable"):
        continue
    for f in r["files"]:
        if f["os"] == "linux" and f["arch"] == sys.argv[2] and f["kind"] == "archive":
            n = f["filename"]
            if (re.fullmatch(r"go[0-9A-Za-z.]+\.linux-(amd64|arm64)\.tar\.gz", n)
                    and re.fullmatch(r"[0-9a-f]{64}", f["sha256"])
                    and re.fullmatch(r"go[0-9A-Za-z.]+", r["version"])):
                print(r["version"], f["sha256"], n)
                sys.exit(0)
sys.exit(1)
PY
) || { echo "go.dev's list has no stable Linux release for this processor" >&2; exit 3; }
set -- $out
if have go "$1"; then echo "go $1 is already installed"; else
  fetch "https://go.dev/dl/$3" "$T/$3"
  sumcheck "$2" "$T/$3"
  mkdir "$T/x"; tar -xzf "$T/$3" -C "$T/x"
  install_dir go "$T/x/go" "$1"
  echo "installed go $1"
fi
envset go <<'E'
case ":$PATH:" in *":$HOME/.local/go/bin:"*) ;; *) PATH="$HOME/.local/go/bin:$PATH";; esac
export PATH
export CGO_ENABLED=0
export GOTOOLCHAIN=auto
E
"#;

/// Zig: $1 the pinned version or empty (the latest release). The index is ziglang.org's;
/// its `shasum` is checked.
const ZIG_INSTALL: &str = r#"
command -v python3 >/dev/null 2>&1 || { echo "python3 is needed to read the release index (install python3 in the sandbox image)" >&2; exit 3; }
fetch "https://ziglang.org/download/index.json" "$T/idx.json"
want=${1-}
out=$(python3 -I - "$T/idx.json" "$AZ" "$want" <<'PY'
import json, re, sys
d = json.load(open(sys.argv[1]))
want = sys.argv[3]
if want:
    key = want
else:
    keys = [k for k in d if re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", k)]
    if not keys:
        sys.exit(1)
    key = max(keys, key=lambda k: tuple(int(x) for x in k.split(".")))
e = d.get(key, {}).get(sys.argv[2] + "-linux")
if not isinstance(e, dict):
    sys.exit(1)
url, sha = e.get("tarball", ""), e.get("shasum", "")
if re.fullmatch(r"https://ziglang\.org/download/[0-9A-Za-z./_+-]+\.tar\.xz", url) and re.fullmatch(r"[0-9a-f]{64}", sha):
    print(key, sha, url)
    sys.exit(0)
sys.exit(1)
PY
) || { echo "zig ${want:-latest} is not in ziglang.org's download index for this processor (a dev build, or the release has moved)" >&2; exit 3; }
set -- $out
if have zig "$1"; then echo "zig $1 is already installed"; else
  fetch "$3" "$T/zig.tar.xz"
  sumcheck "$2" "$T/zig.tar.xz"
  mkdir "$T/x"; tar -xJf "$T/zig.tar.xz" -C "$T/x"
  set -- "$1" "$T"/x/*
  install_dir zig "$2" "$1"
  echo "installed zig $1"
fi
envset zig <<'E'
case ":$PATH:" in *":$HOME/.local/zig:"*) ;; *) PATH="$HOME/.local/zig:$PATH";; esac
export PATH
E
"#;

/// Node: $1 the pinned version (`22` or `22.1.0`) or empty (the latest LTS), from nodejs.org
/// with the release's `SHASUMS256.txt`.
const NODE_INSTALL: &str = r#"
command -v python3 >/dev/null 2>&1 || { echo "python3 is needed to read the release index (install python3 in the sandbox image)" >&2; exit 3; }
fetch "https://nodejs.org/dist/index.json" "$T/idx.json"
want=${1-}
v=$(python3 -I - "$T/idx.json" "$want" <<'PY'
import json, re, sys
want = sys.argv[2]
for r in json.load(open(sys.argv[1])):
    v = r["version"]
    if not re.fullmatch(r"v[0-9]+\.[0-9]+\.[0-9]+", v):
        continue
    if (want and (v == "v" + want or v.startswith("v" + want + "."))) or (not want and r.get("lts")):
        print(v)
        sys.exit(0)
sys.exit(1)
PY
) || { echo "nodejs.org's list has no release ${want:-for the latest LTS}" >&2; exit 3; }
f="node-$v-linux-$AN.tar.xz"
if have node "$v"; then echo "node $v is already installed"; else
  fetch "https://nodejs.org/dist/$v/SHASUMS256.txt" "$T/sums"
  sum=$(grep -F "  $f" "$T/sums" | head -n 1 | cut -d ' ' -f 1)
  case "$sum" in ????????????????????????????????????????????????????????????????) ;; *) echo "no checksum for $f" >&2; exit 3;; esac
  fetch "https://nodejs.org/dist/$v/$f" "$T/$f"
  sumcheck "$sum" "$T/$f"
  mkdir "$T/x"; tar -xJf "$T/$f" -C "$T/x"
  set -- "$T"/x/*
  install_dir node "$1" "$v"
  echo "installed node $v"
fi
envset node <<'E'
case ":$PATH:" in *":$HOME/.local/node/bin:"*) ;; *) PATH="$HOME/.local/node/bin:$PATH";; esac
export PATH
E
"#;

/// Python: `uv python install`, $1 the pinned version or empty (the latest). uv is part of
/// the image.
const PYTHON_INSTALL: &str = r#"
command -v uv >/dev/null 2>&1 || { echo "uv is not installed in this sandbox (it comes with the image)" >&2; exit 3; }
if [ -n "${1-}" ]; then uv python install -- "$1"; else uv python install; fi
"#;

/// Rust: rustup-init from static.rust-lang.org, checked against its published `.sha256`,
/// run as the sandbox's user into `~/.cargo` and `~/.rustup` (`--no-modify-path`: the
/// toolchains file sets PATH), then the toolchain $1 (a channel name, or empty: stable).
/// rustup checks what it downloads itself. The C linker comes from the image (`c`).
const RUST_INSTALL: &str = r#"
command -v cc >/dev/null 2>&1 || { echo "no C linker (cc) in this sandbox: rust needs the image with the c toolchain" >&2; exit 3; }
want=${1:-stable}
export RUSTUP_HOME="$H/.rustup" CARGO_HOME="$H/.cargo"
R="$CARGO_HOME/bin/rustup"
if [ ! -x "$R" ]; then
  u="https://static.rust-lang.org/rustup/dist/$AZ-unknown-linux-gnu"
  fetch "$u/rustup-init" "$T/rustup-init"
  fetch "$u/rustup-init.sha256" "$T/sum"
  sum=$(head -n 1 "$T/sum" | cut -d ' ' -f 1)
  case "$sum" in *[!0-9a-f]*|"") echo "no checksum for rustup-init" >&2; exit 3;; esac
  [ ${#sum} -eq 64 ] || { echo "no checksum for rustup-init" >&2; exit 3; }
  sumcheck "$sum" "$T/rustup-init"
  chmod +x "$T/rustup-init"
  "$T/rustup-init" -y --no-modify-path --profile default --default-toolchain none
fi
"$R" toolchain install --profile default -- "$want"
"$R" default -- "$want"
envset rust <<'E'
case ":$PATH:" in *":$HOME/.cargo/bin:"*) ;; *) PATH="$HOME/.cargo/bin:$PATH";; esac
export PATH
export RUSTUP_HOME="$HOME/.rustup" CARGO_HOME="$HOME/.cargo"
E
echo "installed rust $want"
"#;

/// The argv that lists the marker and pin files of the folder `dir`.
pub fn list_argv(dir: &str) -> Vec<String> {
    let mut names: Vec<&str> = CATALOG
        .iter()
        .flat_map(|e| e.markers.iter().chain(e.pin_file.iter()).copied())
        .collect();
    names.sort_unstable();
    names.dedup();
    ["sh", "-c", LIST_SCRIPT, "sh", dir]
        .iter()
        .map(|s| s.to_string())
        .chain(names.iter().map(|n| n.to_string()))
        .collect()
}

/// The paths a listing printed, relative to the folder, `./` removed. A line that is not a
/// plain path (control characters, too long, `..`) is dropped.
pub fn parse_list(stdout: &str) -> Vec<String> {
    stdout
        .lines()
        .map(|l| l.trim_end_matches('\r'))
        .map(|l| l.strip_prefix("./").unwrap_or(l))
        .filter(|l| {
            !l.is_empty()
                && l.len() <= 200
                && !l.starts_with('/')
                && !l.contains(char::is_control)
                && !l.split('/').any(|p| p == "..")
        })
        .map(str::to_string)
        .collect()
}

/// The argv that reads the pin file `file` (a catalog name) of the folder `dir`.
pub fn pin_argv(dir: &str, file: &str) -> Vec<String> {
    ["sh", "-c", PIN_SCRIPT, "sh", dir, file]
        .iter()
        .map(|s| s.to_string())
        .collect()
}

/// The argv that verifies toolchain `e` in the sandbox. `pin` has passed [`pin_ok`] or is
/// `None`.
pub fn verify_argv(e: &Entry, pin: Option<&str>) -> Vec<String> {
    let pin = pin.filter(|p| pin_ok(e.id, p)).unwrap_or("");
    [
        "sh",
        "-c",
        VERIFY_SCRIPT,
        "sh",
        e.verify.join(" && ").as_str(),
        pin,
        e.id,
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

/// The argv that installs toolchain `id` in `$HOME`; `None` for an unknown id or one that
/// needs an image. `version` is passed as an argument, never as script text; one that
/// fails [`pin_ok`] is left out (the latest release is installed).
pub fn install_argv(id: &str, version: Option<&str>) -> Option<Vec<String>> {
    let body = match (entry(id)?, id) {
        (e, _) if e.install != Install::Home => return None,
        (_, "go") => GO_INSTALL,
        (_, "zig") => ZIG_INSTALL,
        (_, "node") => NODE_INSTALL,
        (_, "python") => PYTHON_INSTALL,
        (_, "rust") => RUST_INSTALL,
        _ => return None,
    };
    let script = format!("{INSTALL_PRELUDE}{body}");
    let version = version.filter(|v| pin_ok(id, v)).unwrap_or("");
    Some(
        ["sh", "-c", script.as_str(), "sh", version]
            .iter()
            .map(|s| s.to_string())
            .collect(),
    )
}

/// What a run's detection added to the project's list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Added {
    pub id: &'static str,
    pub strong: bool,
    pub found_in: Vec<String>,
}

/// Adds the toolchains of `found` that the project does not have yet and the owner has not
/// ignored, as `detected`. Returns what was added.
pub fn merge_detected(
    list: &mut Vec<ProjectToolchain>,
    ignored: &[String],
    found: &[Found],
) -> Vec<Added> {
    let mut added = vec![];
    for f in found {
        if ignored.iter().any(|i| i == f.id) || list.iter().any(|t| t.id == f.id) {
            continue;
        }
        list.push(ProjectToolchain {
            id: f.id.into(),
            source: Source::Detected,
            found_in: f.found_in.clone(),
        });
        added.push(Added {
            id: f.id,
            strong: f.strong,
            found_in: f.found_in.clone(),
        });
    }
    list.sort_by_key(|t| CATALOG.iter().position(|e| e.id == t.id));
    added
}

/// Whether toolchain `t` of a project counts as asked for: the owner chose it, or it was
/// found in the top folder. A detected one found only in subfolders is a weak match.
pub fn is_strong(t: &ProjectToolchain) -> bool {
    t.source == Source::Owner
        || t.found_in.is_empty()
        || t.found_in.iter().any(|p| !p.contains('/'))
}

/// The toolchains a run's check found working in each sandbox (`ready`). Kept in memory:
/// the sandbox is the truth, and the next run checks again.
pub mod ready {
    use std::collections::{BTreeSet, HashMap};
    use std::sync::{Mutex, OnceLock};

    fn map() -> &'static Mutex<HashMap<String, BTreeSet<String>>> {
        static M: OnceLock<Mutex<HashMap<String, BTreeSet<String>>>> = OnceLock::new();
        M.get_or_init(Default::default)
    }

    pub fn set(sandbox: &str, id: &str, ok: bool) {
        let mut m = map().lock().unwrap_or_else(|e| e.into_inner());
        let s = m.entry(sandbox.to_string()).or_default();
        if ok {
            s.insert(id.to_string());
        } else {
            s.remove(id);
        }
    }

    /// Forget what was found in `sandbox` (it was deleted).
    pub fn forget(sandbox: &str) {
        let mut m = map().lock().unwrap_or_else(|e| e.into_inner());
        m.remove(sandbox);
    }

    pub fn of(sandbox: &str) -> BTreeSet<String> {
        let m = map().lock().unwrap_or_else(|e| e.into_inner());
        m.get(sandbox).cloned().unwrap_or_default()
    }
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
        assert_eq!(state_of(&tc("c", Source::Owner, &[]), true), State::Unknown);
        assert_eq!(
            state_of(&tc("nope", Source::Owner, &[]), false),
            State::Unknown
        );
    }

    #[test]
    fn a_toolchain_the_sandbox_verified_shows_ready() {
        let l = [tc("go", Source::Owner, &[]), tc("rust", Source::Owner, &[])];
        ready::set("mh-p-views-test", "go", true);
        let v = views_ready(&l, false, &ready::of("mh-p-views-test"));
        assert_eq!(v[0].state, State::Ready);
        assert_eq!(v[1].state, State::NeedsImage);
        ready::set("mh-p-views-test", "go", false);
        let v = views_ready(&l, false, &ready::of("mh-p-views-test"));
        assert_eq!(v[0].state, State::Home);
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
        assert!(!n.images_differ);
        // Two different images: neither is the sandbox's, so the context's image is used
        // and the clash is told.
        let n = needs([(&a[..], Some("one")), (&b[..], Some("two"))]);
        assert_eq!(n.image, None);
        assert!(n.images_differ);
        let n = needs([(&a[..], Some("one")), (&b[..], Some("one"))]);
        assert_eq!(n.image.as_deref(), Some("one"));
        assert!(!n.images_differ);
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

    // ---- run time ----

    #[test]
    fn the_listing_asks_for_every_marker_and_pin_file_and_nothing_else() {
        let a = list_argv("/sandbox/tickets/t/repo");
        assert_eq!(
            &a[..5],
            ["sh", "-c", LIST_SCRIPT, "sh", "/sandbox/tickets/t/repo"]
        );
        let names = &a[5..];
        for n in [
            "go.mod",
            "build.zig.zon",
            ".nvmrc",
            ".python-version",
            "Cargo.toml",
        ] {
            assert!(names.iter().any(|x| x == n), "{n}");
        }
        assert!(!names.iter().any(|n| n == "Makefile"));
        assert!(!LIST_SCRIPT.contains("Makefile"));
    }

    #[test]
    fn the_listing_script_finds_files_to_three_levels_and_skips_folders() {
        let d = tempfile::tempdir().unwrap();
        let w = |p: &str| {
            let f = d.path().join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, "").unwrap();
        };
        for p in [
            "go.mod",
            ".nvmrc",
            "svc/Cargo.toml",
            "a/b/package.json",
            "a/b/c/go.mod",
            "node_modules/x/package.json",
            "vendor/go.mod",
            "src/main.rs",
            "Makefile",
        ] {
            w(p);
        }
        let out = std::process::Command::new(&list_argv(d.path().to_str().unwrap())[0])
            .args(&list_argv(d.path().to_str().unwrap())[1..])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let mut got = parse_list(&String::from_utf8(out.stdout).unwrap());
        got.sort();
        assert_eq!(
            got,
            [".nvmrc", "a/b/package.json", "go.mod", "svc/Cargo.toml"]
        );
        let f = detect(&got);
        assert_eq!(ids(&f), ["go", "node", "rust"]);
    }

    #[test]
    fn a_listing_with_odd_lines_is_cleaned() {
        let got = parse_list("./go.mod\n\n/etc/passwd\n../x/go.mod\nok/go.mod\n./a\u{7}b\n");
        assert_eq!(got, ["go.mod", "ok/go.mod"]);
    }

    #[test]
    fn a_detected_toolchain_is_added_once_unless_ignored() {
        let mut l = vec![tc("go", Source::Owner, &[])];
        let f = detect(&["go.mod", "build.zig.zon", "svc/Cargo.toml", "package.json"]);
        let added = merge_detected(&mut l, &["node".to_string()], &f);
        assert_eq!(
            added.iter().map(|a| (a.id, a.strong)).collect::<Vec<_>>(),
            [("zig", true), ("rust", false)]
        );
        assert_eq!(added[0].found_in, ["build.zig.zon"]);
        assert_eq!(
            l.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            ["go", "zig", "rust"]
        );
        assert!(merge_detected(&mut l, &["node".to_string()], &f).is_empty());
    }

    #[test]
    fn strong_means_the_owner_chose_it_or_it_is_in_the_top_folder() {
        assert!(is_strong(&tc("rust", Source::Owner, &[])));
        assert!(is_strong(&tc("rust", Source::Detected, &["Cargo.toml"])));
        assert!(is_strong(&tc(
            "rust",
            Source::Detected,
            &["a/Cargo.toml", "Cargo.toml"]
        )));
        assert!(!is_strong(&tc("rust", Source::Detected, &["a/Cargo.toml"])));
    }

    #[test]
    fn a_refused_pin_is_told_apart_from_no_pin() {
        assert!(pin_refused("node", ".nvmrc", "lts/*\n"));
        assert!(pin_refused("python", ".python-version", "3.12; rm\n"));
        assert!(!pin_refused("node", ".nvmrc", "22\n"));
        assert!(!pin_refused("node", ".nvmrc", "\n"));
        assert!(!pin_refused("go", "go.mod", "go 1.22\n"));
    }

    #[test]
    fn install_scripts_are_valid_sh_and_hold_no_version() {
        for id in ["go", "zig", "node", "python", "rust"] {
            let a = install_argv(id, Some("1.2.3")).unwrap();
            assert_eq!(&a[..2], ["sh", "-c"]);
            assert_eq!(a[3], "sh");
            assert_eq!(a[4], "1.2.3");
            assert!(!a[2].contains("1.2.3"), "{id}");
            let out = std::process::Command::new("sh")
                .args(["-n", "-c", &a[2]])
                .output()
                .unwrap();
            assert!(out.status.success(), "{id}: {out:?}");
        }
        for id in ["c", "swift"] {
            assert!(install_argv(id, None).is_none(), "{id}");
        }
    }

    #[test]
    fn a_version_from_the_repository_never_reaches_the_script_unchecked() {
        let a = install_argv("zig", Some("1; touch /tmp/pwned")).unwrap();
        assert_eq!(a[4], "");
        let a = install_argv("node", Some("$(id)")).unwrap();
        assert_eq!(a[4], "");
        let e = entry("node").unwrap();
        assert_eq!(verify_argv(e, Some("`id`"))[5], "");
        assert_eq!(verify_argv(e, Some("22"))[5], "22");
        // rust takes channel names only, never an option.
        for bad in ["-y", "--default-toolchain", "1.83.0; id", "my-toolchain"] {
            assert_eq!(install_argv("rust", Some(bad)).unwrap()[4], "", "{bad}");
            assert_eq!(
                verify_argv(entry("rust").unwrap(), Some(bad))[5],
                "",
                "{bad}"
            );
        }
        assert_eq!(
            install_argv("rust", Some("nightly-2024-01-01")).unwrap()[4],
            "nightly-2024-01-01"
        );
    }

    #[test]
    fn rust_is_a_home_toolchain_whose_linker_comes_from_the_c_image_part() {
        let r = entry("rust").unwrap();
        assert_eq!(r.install, Install::Home);
        assert_eq!(r.image_part, Some("c"));
        assert!(r.apt.is_empty(), "no Debian cargo: rustup installs it");
        assert!(r.needs_root());
        assert!(!entry("go").unwrap().needs_root());
        assert!(entry("c").unwrap().needs_root());
        assert_eq!(r.pin_file, ["rust-toolchain", "rust-toolchain.toml"]);
        // Without an image of its own it needs one; with one it installs at the next run.
        assert_eq!(state_of(&tc("rust", Source::Owner, &[]), true), State::Home);
        let (mut l, mut ig) = (vec![], vec![]);
        assert_eq!(
            apply_ids(&mut l, &mut ig, &["rust"], false).needs_image,
            ["rust"]
        );
        let (mut l, mut ig) = (vec![], vec![]);
        let c = apply_ids(&mut l, &mut ig, &["rust"], true);
        assert_eq!(c.next_run, ["rust"]);
        assert!(c.needs_image.is_empty());
    }

    #[test]
    fn rust_pins_are_channel_names_only() {
        let toml = |c: &str| format!("[toolchain]\nchannel = \"{c}\"\ncomponents = [\"clippy\"]\n");
        for ok in [
            "stable",
            "beta",
            "nightly",
            "1.83.0",
            "1.83",
            "nightly-2024-01-01",
            "beta-2025-12-31",
        ] {
            assert_eq!(
                parse_pin("rust", "rust-toolchain.toml", &toml(ok)).as_deref(),
                Some(ok)
            );
            assert!(
                !pin_refused("rust", "rust-toolchain.toml", &toml(ok)),
                "{ok}"
            );
        }
        for bad in [
            "-y",
            "--help",
            "1.83.0; id",
            "nightly-2024-1-1",
            "stable-x86_64-unknown-linux-gnu",
            "1.83.0.1",
            "my-toolchain",
            "$(id)",
            "1.",
        ] {
            assert_eq!(
                parse_pin("rust", "rust-toolchain.toml", &toml(bad)),
                None,
                "{bad}"
            );
            assert!(
                pin_refused("rust", "rust-toolchain.toml", &toml(bad)),
                "{bad}"
            );
        }
        // The older `rust-toolchain`: a bare channel, or the same TOML.
        assert_eq!(
            parse_pin("rust", "rust-toolchain", "# pinned\n1.80.0\n").as_deref(),
            Some("1.80.0")
        );
        assert_eq!(
            parse_pin("rust", "rust-toolchain", &toml("nightly-2024-01-01")).as_deref(),
            Some("nightly-2024-01-01")
        );
        assert!(pin_refused("rust", "rust-toolchain", "-x\n"));
        assert!(!pin_refused("rust", "rust-toolchain.toml", "[toolchain]\n"));
    }

    #[test]
    fn install_urls_are_fixed_hosts_of_the_catalog() {
        for body in [GO_INSTALL, ZIG_INSTALL, NODE_INSTALL, RUST_INSTALL] {
            for url in body
                .lines()
                .filter(|l| l.contains("fetch "))
                .flat_map(|l| l.split("https://").skip(1))
            {
                let host = url.split(['/', '"']).next().unwrap();
                assert!(
                    [
                        "go.dev",
                        "ziglang.org",
                        "nodejs.org",
                        "static.rust-lang.org"
                    ]
                    .contains(&host),
                    "{host}"
                );
            }
        }
        assert!(INSTALL_PRELUDE.contains("--proto '=https'"));
    }

    /// A temp `$HOME` and a `bin` with stand-ins for what macOS lacks (`flock`,
    /// `sha256sum`) and a `curl` that serves files from `serve/` by URL.
    struct Box {
        dir: tempfile::TempDir,
    }

    impl Box {
        fn new() -> Self {
            use std::os::unix::fs::PermissionsExt;
            let dir = tempfile::tempdir().unwrap();
            for d in ["home", "bin", "serve"] {
                std::fs::create_dir(dir.path().join(d)).unwrap();
            }
            let tool = |name: &str, text: &str| {
                let f = dir.path().join("bin").join(name);
                std::fs::write(&f, text).unwrap();
                std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
            };
            tool("flock", "#!/bin/sh\nexit 0\n");
            tool("sha256sum", "#!/bin/sh\nexec shasum -a 256 \"$@\"\n");
            tool(
                "curl",
                "#!/bin/sh\nwhile [ $# -gt 1 ]; do case \"$1\" in -o) out=$2; shift;; esac; shift; done\nurl=$1\nkey=$(printf '%s' \"$url\" | tr '/:?=' '____')\necho \"$url\" >> \"$SERVE/requests\"\n[ -f \"$SERVE/$key\" ] || exit 22\ncp \"$SERVE/$key\" \"$out\"\n",
            );
            Self { dir }
        }

        fn home(&self) -> std::path::PathBuf {
            self.dir.path().join("home")
        }

        fn serve(&self, url: &str, bytes: &[u8]) {
            let key = url.replace(['/', ':', '?', '='], "_");
            std::fs::write(self.dir.path().join("serve").join(key), bytes).unwrap();
        }

        fn run(&self, argv: &[String]) -> std::process::Output {
            let path = format!(
                "{}:{}",
                self.dir.path().join("bin").display(),
                std::env::var("PATH").unwrap()
            );
            std::process::Command::new(&argv[0])
                .args(&argv[1..])
                .env("HOME", self.home())
                .env("PATH", path)
                .env("SERVE", self.dir.path().join("serve"))
                .output()
                .unwrap()
        }

        fn requests(&self) -> Vec<String> {
            std::fs::read_to_string(self.dir.path().join("serve/requests"))
                .unwrap_or_default()
                .lines()
                .map(str::to_string)
                .collect()
        }
    }

    fn sha(bytes: &[u8]) -> String {
        use std::io::Write;
        let mut c = std::process::Command::new("shasum")
            .args(["-a", "256"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        c.stdin.take().unwrap().write_all(bytes).unwrap();
        let out = c.wait_with_output().unwrap();
        String::from_utf8(out.stdout).unwrap()[..64].to_string()
    }

    /// A `.tar.gz` holding `<top>/bin/<tool>`, a script printing `<tool> <version>`.
    fn archive(top: &str, tool: &str, version: &str, flag: &str) -> Vec<u8> {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let bin = d.path().join(top).join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let f = bin.join(tool);
        std::fs::write(&f, format!("#!/bin/sh\necho {tool} {version}\n")).unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
        let out = d.path().join("a.tar.gz");
        let st = std::process::Command::new("tar")
            .arg(flag)
            .arg(&out)
            .arg("-C")
            .arg(d.path())
            .arg(top)
            .status()
            .unwrap();
        assert!(st.success());
        std::fs::read(out).unwrap()
    }

    fn go_index(file: &str, sum: &str) -> String {
        let arch = if std::env::consts::ARCH == "x86_64" {
            "amd64"
        } else {
            "arm64"
        };
        let file = file.replace("ARCH", arch);
        serde_json::json!([{"version": "go1.99.0", "stable": true, "files": [
            {"filename": file, "os": "linux", "arch": arch, "kind": "archive", "sha256": sum}
        ]}])
        .to_string()
    }

    fn arch_name() -> &'static str {
        if std::env::consts::ARCH == "x86_64" {
            "amd64"
        } else {
            "arm64"
        }
    }

    #[test]
    fn go_installs_with_a_checked_sum_writes_the_env_lines_and_is_idempotent() {
        let b = Box::new();
        let tar = archive("go", "go", "1.99.0", "-czf");
        let file = format!("go1.99.0.linux-{}.tar.gz", arch_name());
        b.serve(
            "https://go.dev/dl/?mode=json",
            go_index(&file, &sha(&tar)).as_bytes(),
        );
        b.serve(&format!("https://go.dev/dl/{file}"), &tar);
        let out = b.run(&install_argv("go", None).unwrap());
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let home = b.home();
        assert_eq!(
            std::fs::read_to_string(home.join(".local/go/.mh-version"))
                .unwrap()
                .trim(),
            "go1.99.0"
        );
        assert!(home.join(".local/go/bin/go").exists());
        let env = std::fs::read_to_string(home.join(".millhouse/toolchains.env")).unwrap();
        assert!(env.contains("export CGO_ENABLED=0") && env.contains("export GOTOOLCHAIN=auto"));
        assert!(env.contains(".local/go/bin"));
        // The verify command works through the file.
        let v = b.run(&verify_argv(entry("go").unwrap(), None));
        assert!(v.status.success(), "{v:?}");
        // A second run downloads no archive and leaves one section.
        let n = b.requests().len();
        let out = b.run(&install_argv("go", None).unwrap());
        assert!(out.status.success());
        assert_eq!(b.requests().len(), n + 1, "only the list is fetched again");
        let env = std::fs::read_to_string(home.join(".millhouse/toolchains.env")).unwrap();
        assert_eq!(env.matches("# mh:go begin").count(), 1);
        // The scratch folder is gone.
        let left: Vec<_> = std::fs::read_dir(home.join(".local"))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(left, ["go"]);
    }

    #[test]
    fn a_checksum_mismatch_installs_nothing() {
        let b = Box::new();
        let tar = archive("go", "go", "1.99.0", "-czf");
        let file = format!("go1.99.0.linux-{}.tar.gz", arch_name());
        b.serve(
            "https://go.dev/dl/?mode=json",
            go_index(&file, &"0".repeat(64)).as_bytes(),
        );
        b.serve(&format!("https://go.dev/dl/{file}"), &tar);
        let out = b.run(&install_argv("go", None).unwrap());
        assert_eq!(out.status.code(), Some(5));
        assert!(String::from_utf8_lossy(&out.stderr).contains("checksum mismatch"));
        assert!(!b.home().join(".local/go").exists());
        assert!(!b.home().join(".millhouse/toolchains.env").exists());
    }

    #[test]
    fn a_filename_from_the_index_that_is_not_a_go_archive_is_refused() {
        let b = Box::new();
        b.serve(
            "https://go.dev/dl/?mode=json",
            go_index("../../evil.tar.gz", &"0".repeat(64)).as_bytes(),
        );
        let out = b.run(&install_argv("go", None).unwrap());
        assert_eq!(out.status.code(), Some(3));
        assert!(b.requests().iter().all(|r| r.contains("mode=json")));
    }

    #[test]
    fn zig_picks_the_latest_release_or_the_pinned_one_and_refuses_one_not_listed() {
        let b = Box::new();
        let arch = if std::env::consts::ARCH == "x86_64" {
            "x86_64"
        } else {
            "aarch64"
        };
        let mk = |ver: &str| {
            let tar = std::process::Command::new("true").output().unwrap();
            drop(tar);
            let dirname = format!("zig-{arch}-linux-{ver}");
            let t = archive(&dirname, "zig", ver, "-cJf");
            let url = format!("https://ziglang.org/download/{ver}/{dirname}.tar.xz");
            b.serve(&url, &t);
            (url, sha(&t))
        };
        let (u1, s1) = mk("0.13.0");
        let (u2, s2) = mk("0.14.1");
        let idx = serde_json::json!({
            "master": {"version": "0.15.0-dev.1"},
            "0.13.0": {format!("{arch}-linux"): {"tarball": u1, "shasum": s1}},
            "0.14.1": {format!("{arch}-linux"): {"tarball": u2, "shasum": s2}},
        });
        b.serve(
            "https://ziglang.org/download/index.json",
            idx.to_string().as_bytes(),
        );
        let out = b.run(&install_argv("zig", Some("0.13.0")).unwrap());
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            std::fs::read_to_string(b.home().join(".local/zig/.mh-version"))
                .unwrap()
                .trim(),
            "0.13.0"
        );
        let out = b.run(&install_argv("zig", None).unwrap());
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            std::fs::read_to_string(b.home().join(".local/zig/.mh-version"))
                .unwrap()
                .trim(),
            "0.14.1"
        );
        assert!(b.home().join(".local/zig/bin/zig").exists());
        let out = b.run(&install_argv("zig", Some("0.15.0-dev.1")).unwrap());
        assert_eq!(out.status.code(), Some(3));
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("not in ziglang.org's download index")
        );
    }

    #[test]
    fn verify_checks_a_pinned_node_version() {
        let b = Box::new();
        let home = b.home();
        std::fs::create_dir_all(home.join(".millhouse")).unwrap();
        std::fs::write(
            home.join(".millhouse/toolchains.env"),
            "PATH=\"$HOME/nbin:$PATH\"\nexport PATH\n",
        )
        .unwrap();
        std::fs::create_dir(home.join("nbin")).unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            let f = home.join("nbin/node");
            std::fs::write(&f, "#!/bin/sh\necho v22.4.1\n").unwrap();
            std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let e = entry("node").unwrap();
        for (pin, ok) in [
            (None, true),
            (Some("22"), true),
            (Some("22.4.1"), true),
            (Some("2"), false),
            (Some("20"), false),
        ] {
            assert_eq!(b.run(&verify_argv(e, pin)).status.success(), ok, "{pin:?}");
        }
    }

    /// Puts an executable `name` printing `text` (a shell body) in `home/<dir>`.
    fn stand_in(home: &std::path::Path, dir: &str, name: &str, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(home.join(dir)).unwrap();
        let f = home.join(dir).join(name);
        std::fs::write(&f, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// `rustup-init` as served: it makes `~/.cargo/bin/rustup`, which records its arguments
    /// and, for `toolchain install -- <x>`, makes the toolchain (a `cargo` that works).
    fn rustup_init() -> Vec<u8> {
        let rustup = r#"#!/bin/sh
echo "$*" >> "$HOME/rustup.log"
case "$1 $2 $3 $4 $5" in
  "toolchain install --profile default --") mkdir -p "$HOME/.rustup/toolchains/$6";;
  "run -- "*) [ -d "$HOME/.rustup/toolchains/$3" ] || exit 1;;
esac
exit 0
"#;
        format!(
            "#!/bin/sh\necho \"init $*\" >> \"$HOME/rustup.log\"\nmkdir -p \"$CARGO_HOME/bin\"\ncat > \"$CARGO_HOME/bin/rustup\" <<'R'\n{rustup}R\nchmod +x \"$CARGO_HOME/bin/rustup\"\nprintf '#!/bin/sh\\necho cargo 1.0\\n' > \"$CARGO_HOME/bin/cargo\"\nchmod +x \"$CARGO_HOME/bin/cargo\"\n"
        )
        .into_bytes()
    }

    fn rust_target() -> &'static str {
        if std::env::consts::ARCH == "x86_64" {
            "x86_64-unknown-linux-gnu"
        } else {
            "aarch64-unknown-linux-gnu"
        }
    }

    #[test]
    fn rust_installs_rustup_with_a_checked_sum_and_the_pinned_toolchain() {
        let b = Box::new();
        let init = rustup_init();
        let base = format!("https://static.rust-lang.org/rustup/dist/{}", rust_target());
        b.serve(&format!("{base}/rustup-init"), &init);
        b.serve(
            &format!("{base}/rustup-init.sha256"),
            format!(
                "{}  target/{}/release/rustup-init\n",
                sha(&init),
                rust_target()
            )
            .as_bytes(),
        );
        let out = b.run(&install_argv("rust", Some("1.83.0")).unwrap());
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let home = b.home();
        let log = std::fs::read_to_string(home.join("rustup.log")).unwrap();
        assert!(
            log.contains("init -y --no-modify-path --profile default --default-toolchain none"),
            "{log}"
        );
        assert!(
            log.contains("toolchain install --profile default -- 1.83.0"),
            "{log}"
        );
        assert!(log.contains("default -- 1.83.0"), "{log}");
        assert!(
            b.requests().iter().all(|r| r.starts_with(&base)),
            "{:?}",
            b.requests()
        );
        let env = std::fs::read_to_string(home.join(".millhouse/toolchains.env")).unwrap();
        assert!(env.contains("$HOME/.cargo/bin"), "{env}");
        // The verify command finds the pinned toolchain through the file, and not another.
        let r = entry("rust").unwrap();
        assert!(b.run(&verify_argv(r, Some("1.83.0"))).status.success());
        assert!(!b.run(&verify_argv(r, Some("1.80.0"))).status.success());
        // A second run downloads nothing: rustup is there.
        let n = b.requests().len();
        let out = b.run(&install_argv("rust", None).unwrap());
        assert!(out.status.success(), "{out:?}");
        assert_eq!(b.requests().len(), n);
        let log = std::fs::read_to_string(home.join("rustup.log")).unwrap();
        assert!(
            log.contains("toolchain install --profile default -- stable"),
            "{log}"
        );
        assert_eq!(log.matches("init ").count(), 1);
        let env = std::fs::read_to_string(home.join(".millhouse/toolchains.env")).unwrap();
        assert_eq!(env.matches("# mh:rust begin").count(), 1);
    }

    #[test]
    fn a_rustup_init_whose_sum_does_not_match_is_not_run() {
        let b = Box::new();
        let base = format!("https://static.rust-lang.org/rustup/dist/{}", rust_target());
        b.serve(&format!("{base}/rustup-init"), &rustup_init());
        b.serve(
            &format!("{base}/rustup-init.sha256"),
            format!("{}  rustup-init\n", "0".repeat(64)).as_bytes(),
        );
        let out = b.run(&install_argv("rust", None).unwrap());
        assert_eq!(out.status.code(), Some(5), "{out:?}");
        assert!(!b.home().join("rustup.log").exists());
        assert!(!b.home().join(".cargo").exists());
        // A checksum file without a sum is refused too.
        b.serve(&format!("{base}/rustup-init.sha256"), b"not found\n");
        let out = b.run(&install_argv("rust", None).unwrap());
        assert_eq!(out.status.code(), Some(3), "{out:?}");
        assert!(!b.home().join("rustup.log").exists());
    }

    #[test]
    fn verify_checks_a_pinned_rust_toolchain() {
        let b = Box::new();
        let home = b.home();
        std::fs::create_dir_all(home.join(".millhouse")).unwrap();
        std::fs::write(
            home.join(".millhouse/toolchains.env"),
            "PATH=\"$HOME/rbin:$PATH\"\nexport PATH\n",
        )
        .unwrap();
        stand_in(&home, "rbin", "cargo", "echo cargo 1.83.0");
        stand_in(
            &home,
            "rbin",
            "rustup",
            "[ \"$RUSTUP_AUTO_INSTALL\" = 0 ] || exit 9\n[ \"$1 $2 $3 $4 $5\" = \"run -- 1.83.0 rustc --version\" ]",
        );
        let e = entry("rust").unwrap();
        for (pin, ok) in [
            (None, true),
            (Some("1.83.0"), true),
            (Some("1.80.0"), false),
        ] {
            assert_eq!(b.run(&verify_argv(e, pin)).status.success(), ok, "{pin:?}");
        }
    }

    #[test]
    fn verify_checks_a_pinned_zig_version() {
        let b = Box::new();
        let home = b.home();
        std::fs::create_dir_all(home.join(".millhouse")).unwrap();
        std::fs::write(
            home.join(".millhouse/toolchains.env"),
            "PATH=\"$HOME/zbin:$PATH\"\nexport PATH\n",
        )
        .unwrap();
        std::fs::create_dir(home.join("zbin")).unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            let f = home.join("zbin/zig");
            std::fs::write(&f, "#!/bin/sh\necho 0.14.0\n").unwrap();
            std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let e = entry("zig").unwrap();
        for (pin, ok) in [
            (None, true),
            (Some("0.14.0"), true),
            (Some("0.13.0"), false),
            (Some("0.14"), false),
        ] {
            assert_eq!(b.run(&verify_argv(e, pin)).status.success(), ok, "{pin:?}");
        }
    }

    #[test]
    fn a_broken_env_file_does_not_stop_verify() {
        let b = Box::new();
        let home = b.home();
        std::fs::create_dir_all(home.join(".millhouse")).unwrap();
        std::fs::write(home.join(".millhouse/toolchains.env"), "if then\n").unwrap();
        let argv: Vec<String> = ["sh", "-c", VERIFY_SCRIPT, "sh", "true", "", "go"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert!(b.run(&argv).status.success());
        if std::path::Path::new("/bin/dash").exists() {
            let mut d = argv.clone();
            d[0] = "/bin/dash".into();
            assert!(b.run(&d).status.success(), "dash");
        }
    }

    #[test]
    fn a_broken_env_file_is_repaired_by_an_install() {
        let b = Box::new();
        let home = b.home();
        std::fs::create_dir_all(home.join(".millhouse")).unwrap();
        std::fs::write(home.join(".millhouse/toolchains.env"), "if then\n").unwrap();
        let script = format!("{INSTALL_PRELUDE}envset t <<'E'\nFOO=1\nE\n");
        let out = b.run(&["sh".into(), "-c".into(), script, "sh".into()]);
        assert!(out.status.success(), "{out:?}");
        let text = std::fs::read_to_string(home.join(".millhouse/toolchains.env")).unwrap();
        assert!(!text.contains("if then"), "{text}");
        assert!(text.contains("# mh:t begin\nFOO=1\n# mh:t end"), "{text}");
        assert!(home.join(".millhouse/toolchains.env.bad").exists());
    }

    #[test]
    fn a_version_starting_with_a_dash_is_refused() {
        assert!(!valid_version("--reinstall"));
        assert!(!valid_version("-1"));
        assert!(valid_version("1.2-rc1"));
        assert!(PYTHON_INSTALL.contains("uv python install -- \"$1\""));
        assert!(VERIFY_SCRIPT.contains("uv python find -- "));
    }

    #[test]
    fn list_script_does_not_expand_globs() {
        assert!(LIST_SCRIPT.contains("set -f"));
        assert!(
            CATALOG
                .iter()
                .flat_map(|e| e.markers.iter().chain(e.pin_file.iter()))
                .all(|n| !n.contains(['*', '?', '[']))
        );
    }

    #[test]
    fn go_zig_and_node_installs_check_for_python3() {
        for id in ["go", "zig", "node"] {
            let argv = install_argv(id, None).unwrap();
            assert!(argv[2].contains("python3 is needed"), "{id}");
        }
        // Without python3 on PATH the install says so (exit 3).
        let b = Box::new();
        let mut argv = install_argv("go", None).unwrap();
        argv[0] = "/bin/sh".into();
        let tools = b.dir.path().join("bare");
        std::fs::create_dir(&tools).unwrap();
        for t in [
            "uname", "mkdir", "mktemp", "rm", "cat", "sed", "touch", "dirname",
        ] {
            let found = ["/bin", "/usr/bin"]
                .iter()
                .map(|d| std::path::Path::new(d).join(t))
                .find(|p| p.exists())
                .unwrap();
            std::os::unix::fs::symlink(found, tools.join(t)).unwrap();
        }
        for t in ["flock", "curl", "sha256sum"] {
            std::os::unix::fs::symlink(b.dir.path().join("bin").join(t), tools.join(t)).unwrap();
        }
        let out = std::process::Command::new(&argv[0])
            .args(&argv[1..])
            .env("HOME", b.home())
            .env("PATH", &tools)
            .env("SERVE", b.dir.path().join("serve"))
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(3), "{out:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("python3 is needed"));
    }

    #[test]
    fn the_start_and_step_scripts_agree_on_the_env_file_name() {
        assert_eq!(ENV_FILE, "$HOME/.millhouse/toolchains.env");
        assert!(crate::playbook::STEP_SCRIPT.contains(ENV_FILE));
        assert!(crate::session_ctl::START_SCRIPT.contains("toolchains.env"));
    }
}
