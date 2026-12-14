//! The image a sandbox's image toolchains need: its Dockerfile, built only from the
//! catalog's own lines (never from repository text), and its name, taken from the text.
//!
//! The Dockerfile starts `FROM` the context's image (the base, never a sandbox's current
//! `mh-tc-*` image) and installs the packages of the **sorted full set** of image parts
//! (an image entry, or the image part of a `$HOME` entry: rust's is `c`) in one `apt-get`, so the name does not depend on the order things were added and no
//! image is built on top of an older one.

use super::{CATALOG, Entry, Install};
use sha2::{Digest, Sha256};

/// Every image the image flow builds is named `mh-tc-<8 hex>`.
pub const PREFIX: &str = "mh-tc-";

/// The entries among `ids` that need something in the image ([`Entry::needs_root`]),
/// sorted by id, each once.
pub fn image_set(ids: &[&str]) -> Vec<&'static Entry> {
    let mut set: Vec<&'static Entry> = CATALOG
        .iter()
        .filter(|e| e.needs_root() && ids.contains(&e.id))
        .collect();
    set.sort_by_key(|e| e.id);
    set
}

/// The image entries whose packages `set` puts in the image: an image entry itself, a
/// `$HOME` entry its image part. Sorted by id, each once.
fn parts(set: &[&Entry]) -> Vec<&'static Entry> {
    let mut out: Vec<&'static Entry> = CATALOG
        .iter()
        .filter(|c| {
            c.install == Install::Image
                && set
                    .iter()
                    .any(|e| e.id == c.id || e.image_part == Some(c.id))
        })
        .collect();
    out.sort_by_key(|e| e.id);
    out
}

/// Whether `base` can stand on a `FROM` line: an image reference of the usual characters,
/// with no space or line break that could add a line to the Dockerfile.
pub fn valid_base(base: &str) -> bool {
    (1..=200).contains(&base.len())
        && base
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._/:@-".contains(&b))
}

/// The Dockerfile for `set` (from [`image_set`]) on `base`, or why there is none.
pub fn dockerfile(base: &str, set: &[&Entry]) -> Result<String, String> {
    if !valid_base(base) {
        return Err(format!(
            "the context's image {:?} cannot be a Dockerfile base",
            base.chars().take(60).collect::<String>()
        ));
    }
    let set = parts(set);
    if set.is_empty() {
        return Err("no toolchain needs an image".into());
    }
    let mut pkgs: Vec<&str> = set.iter().flat_map(|e| e.apt.iter().copied()).collect();
    pkgs.sort_unstable();
    pkgs.dedup();
    let ids: Vec<&str> = set.iter().map(|e| e.id).collect();
    Ok(format!(
        "# millhouse: the toolchains {ids}\n\
         FROM {base}\n\
         USER root\n\
         RUN apt-get update \\\n \
         && apt-get install --yes --no-install-recommends {pkgs} \\\n \
         && rm -rf /var/lib/apt/lists/*\n\
         USER node\n",
        ids = ids.join(", "),
        pkgs = pkgs.join(" "),
    ))
}

/// `mh-tc-` and the first 8 hex characters of the SHA-256 of `dockerfile`.
pub fn image_name(dockerfile: &str) -> String {
    let d = Sha256::digest(dockerfile.as_bytes());
    let hex: String = d.iter().take(4).map(|b| format!("{b:02x}")).collect();
    format!("{PREFIX}{hex}")
}

/// The tag osh gives an image of `name` (what a sandbox spec and a project file name).
pub fn tag(name: &str) -> String {
    format!("{name}:latest")
}

/// The commands osh runs in the new image before it keeps it: each image part's `verify`,
/// each once, in id order (a `$HOME` part is installed and checked at the run).
pub fn verify(set: &[&Entry]) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for e in parts(set) {
        for v in e.verify {
            if !out.iter().any(|o| o == v) {
                out.push((*v).to_string());
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(set: &[&Entry]) -> Vec<&'static str> {
        set.iter().map(|e| e.id).collect()
    }

    #[test]
    fn the_set_is_the_image_entries_sorted() {
        assert_eq!(ids(&image_set(&["zig", "rust", "go", "c"])), ["c", "rust"]);
        assert_eq!(ids(&image_set(&["rust", "c", "rust"])), ["c", "rust"]);
        assert!(image_set(&["go", "node"]).is_empty());
    }

    #[test]
    fn rust_adds_only_the_c_part_to_the_image_so_it_is_the_c_image() {
        let r = dockerfile("claude-code:latest", &image_set(&["rust"])).unwrap();
        let c = dockerfile("claude-code:latest", &image_set(&["c"])).unwrap();
        assert_eq!(r, c);
        assert!(r.starts_with("# millhouse: the toolchains c\n"), "{r}");
        assert!(!r.contains("cargo"), "{r}");
        assert_eq!(
            verify(&image_set(&["rust"])),
            ["cc --version", "cmake --version"]
        );
    }

    #[test]
    fn the_dockerfile_installs_the_sorted_packages_once_and_ends_as_node() {
        let d = dockerfile("claude-code:latest", &image_set(&["rust", "c"])).unwrap();
        assert_eq!(
            d,
            "# millhouse: the toolchains c\n\
             FROM claude-code:latest\n\
             USER root\n\
             RUN apt-get update \\\n \
             && apt-get install --yes --no-install-recommends build-essential cmake pkg-config \\\n \
             && rm -rf /var/lib/apt/lists/*\n\
             USER node\n"
        );
        assert_eq!(d.matches("USER root").count(), 1);
        assert!(d.trim_end().ends_with("USER node"));
    }

    #[test]
    fn the_name_does_not_depend_on_the_order() {
        let a = dockerfile("claude-code:latest", &image_set(&["rust", "c"])).unwrap();
        let b = dockerfile("claude-code:latest", &image_set(&["c", "rust"])).unwrap();
        assert_eq!(image_name(&a), image_name(&b));
        let n = image_name(&a);
        assert!(n.starts_with(PREFIX), "{n}");
        assert_eq!(n.len(), PREFIX.len() + 8);
        assert!(n[PREFIX.len()..].bytes().all(|b| b.is_ascii_hexdigit()));
        assert!(
            n.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        );
        // Another base or another set is another image.
        let c = dockerfile("other:1", &image_set(&["rust", "c"])).unwrap();
        assert_ne!(image_name(&a), image_name(&c));
        assert_eq!(tag(&n), format!("{n}:latest"));
    }

    #[test]
    fn a_base_that_could_add_a_line_is_refused() {
        let set = image_set(&["rust"]);
        for bad in ["", "a b", "a\nRUN x", "x;y", &"a".repeat(201)] {
            assert!(dockerfile(bad, &set).is_err(), "{bad:?}");
        }
        assert!(dockerfile("ghcr.io/o/img@sha256:ab12", &set).is_ok());
        assert!(dockerfile("claude-code:latest", &[]).is_err());
    }

    #[test]
    fn verify_lists_each_command_once() {
        assert_eq!(
            verify(&image_set(&["rust", "c"])),
            ["cc --version", "cmake --version"]
        );
    }
}
