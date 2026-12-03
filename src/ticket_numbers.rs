//! Per-project ticket number counters, kept in `<home>/ticket-numbers.toml` as a TOML
//! table `"<project>" = <next number>`.

use crate::store::write_atomic;
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::Path;

fn file_label(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

/// The counters: project -> next number. A missing file is an empty map; a file that
/// cannot be read or is not a table of non-negative integers is an error (never
/// treated as empty, which would restart numbering).
pub fn read(path: &Path) -> Result<BTreeMap<String, u64>, String> {
    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(e) => return Err(broken(path, &e)),
    };
    toml::from_str(&text).map_err(|e| broken(path, &e))
}

fn broken(path: &Path, e: &dyn std::fmt::Display) -> String {
    format!("{}: {e}; fix or remove the file", file_label(path))
}

/// Hand out the next number of `project`: `max(counter or 1, floor)`, and store the
/// number after it. The caller holds the store lock (one writer per process).
pub fn allocate(path: &Path, project: &str, floor: u64) -> Result<u64, String> {
    let mut map = read(path)?;
    let n = map.get(project).copied().unwrap_or(1).max(floor);
    let next = n.checked_add(1).ok_or_else(|| {
        format!(
            "ticket number counter exhausted for {project}; fix {}",
            file_label(path)
        )
    })?;
    map.insert(project.to_string(), next);
    let text = toml::to_string(&map).map_err(|e| broken(path, &e))?;
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    write_atomic(Path::new(&tmp), path, |f| f.write_all(text.as_bytes()))
        .map_err(|e| format!("{}: {e}", file_label(path)))?;
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(d: &tempfile::TempDir) -> std::path::PathBuf {
        d.path().join("ticket-numbers.toml")
    }

    #[test]
    fn missing_file_starts_at_one() {
        let d = tempfile::tempdir().unwrap();
        let p = file(&d);
        assert_eq!(allocate(&p, "bob", 1), Ok(1));
        assert_eq!(allocate(&p, "bob", 1), Ok(2));
        let m: BTreeMap<String, u64> = toml::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(m, BTreeMap::from([("bob".to_string(), 3)]));
    }

    #[test]
    fn projects_count_separately() {
        let d = tempfile::tempdir().unwrap();
        let p = file(&d);
        for _ in 0..3 {
            allocate(&p, "alice", 1).unwrap();
        }
        assert_eq!(allocate(&p, "bob", 1), Ok(1));
        let m = read(&p).unwrap();
        assert_eq!(m["alice"], 4);
        assert_eq!(m["bob"], 2);
    }

    #[test]
    fn floor_moves_past_files() {
        let d = tempfile::tempdir().unwrap();
        let p = file(&d);
        assert_eq!(allocate(&p, "bob", 9), Ok(9));
        assert_eq!(allocate(&p, "bob", 1), Ok(10));
    }

    #[test]
    fn names_with_dots_round_trip() {
        let d = tempfile::tempdir().unwrap();
        let p = file(&d);
        assert_eq!(allocate(&p, "my.app", 1), Ok(1));
        assert!(fs::read_to_string(&p).unwrap().contains("\"my.app\""));
        assert_eq!(read(&p).unwrap()["my.app"], 2);
        assert_eq!(allocate(&p, "my.app", 1), Ok(2));
    }

    #[test]
    fn broken_counters_file_refuses_and_is_left_alone() {
        for content in ["bob = \"x\"\n", "not toml ="] {
            let d = tempfile::tempdir().unwrap();
            let p = file(&d);
            fs::write(&p, content).unwrap();
            let e = allocate(&p, "bob", 1).unwrap_err();
            assert!(e.starts_with("ticket-numbers.toml: "), "{e}");
            assert!(e.ends_with("; fix or remove the file"), "{e}");
            assert!(!e.contains(d.path().to_str().unwrap()), "{e}");
            assert_eq!(fs::read_to_string(&p).unwrap(), content);
            assert!(read(&p).is_err());
        }
    }

    #[test]
    fn exhausted_counter_is_an_error() {
        let d = tempfile::tempdir().unwrap();
        let p = file(&d);
        fs::write(&p, "bob = 18446744073709551615\n").unwrap();
        let e = allocate(&p, "bob", 1).unwrap_err();
        assert!(e.contains("exhausted"), "{e}");
    }

    #[test]
    fn no_temp_file_left_after_write() {
        let d = tempfile::tempdir().unwrap();
        let p = file(&d);
        allocate(&p, "bob", 1).unwrap();
        let names: Vec<_> = fs::read_dir(d.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["ticket-numbers.toml".to_string()]);
    }
}
