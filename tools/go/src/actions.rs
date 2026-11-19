//! The catalogue of menu entries. Every finite entry maps to a `just` recipe; the
//! menu never repeats a recipe's logic.

#[cfg(test)]
use std::collections::BTreeSet;

/// Recipes the start actions call before running a child (also used by the app).
pub const WEB_BUILD: &str = "web-build";
pub const BUILD_RUST: &str = "build-rust";
pub const WEB_INSTALL: &str = "web-install";

/// The two long-running children the menu manages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Which {
    Server,
    Web,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Do {
    /// A finite `just <recipe>`.
    Run(&'static str),
    StartServer,
    StopServer,
    StartWeb,
    StopWeb,
}

impl Do {
    /// Finite actions run on the worker thread, one at a time. Stops are instant.
    pub fn is_finite(self) -> bool {
        matches!(self, Do::Run(_) | Do::StartServer | Do::StartWeb)
    }

    /// Every `just` recipe this action calls (the guard test checks they exist).
    #[cfg(test)]
    pub fn recipes(self) -> Vec<&'static str> {
        match self {
            Do::Run(r) => vec![r],
            Do::StartServer => vec![BUILD_RUST, WEB_BUILD],
            Do::StartWeb => vec![WEB_INSTALL],
            Do::StopServer | Do::StopWeb => vec![],
        }
    }
}

pub struct Action {
    pub group: &'static str,
    pub label: &'static str,
    pub desc: &'static str,
    pub what: Do,
    /// Asked (y/n) before running.
    pub confirm: Option<&'static str>,
}

const fn a(group: &'static str, label: &'static str, what: Do, desc: &'static str) -> Action {
    Action {
        group,
        label,
        desc,
        what,
        confirm: None,
    }
}

pub fn catalogue() -> Vec<Action> {
    vec![
        a(
            "Server",
            "Start server",
            Do::StartServer,
            "Build what is missing (just build-rust, just web-build), then run target/release/millhouse serve as a child of this menu. Asks for the tickets folder on the first run.",
        ),
        a(
            "Server",
            "Stop server",
            Do::StopServer,
            "Stop the server this menu started (SIGTERM to its process group, SIGKILL after 3 s).",
        ),
        a(
            "Server",
            "Open board",
            Do::Run("open"),
            "just open: open the board in the browser (the URL carries the token).",
        ),
        a(
            "Server",
            "Copy board URL",
            Do::Run("copy-url"),
            "just copy-url: put the board URL on the clipboard. It contains the token and is never shown here.",
        ),
        a(
            "Web",
            "Start web dev server",
            Do::StartWeb,
            "Run pnpm --dir web dev (Vite) as a child of this menu; installs dependencies first when web/node_modules is missing.",
        ),
        a(
            "Web",
            "Stop web dev server",
            Do::StopWeb,
            "Stop the Vite dev server this menu started.",
        ),
        a(
            "Web",
            "Build web",
            Do::Run("web-build"),
            "just web-build: build the board into web/dist.",
        ),
        a(
            "Build and test",
            "Build",
            Do::Run("build"),
            "just build: the web client, then the release binary.",
        ),
        a(
            "Build and test",
            "Test everything",
            Do::Run("test"),
            "just test: cargo test and the web tests.",
        ),
        a(
            "Build and test",
            "Lint",
            Do::Run("lint"),
            "just lint: clippy (warnings are errors) and svelte-check.",
        ),
        a(
            "Build and test",
            "Full check",
            Do::Run("check"),
            "just check: fmt-check, lint and tests; the pre-merge gate.",
        ),
        a(
            "Claude",
            "Register MCP with Claude",
            Do::Run("mcp-add"),
            "just mcp-add: claude mcp add-json millhouse at user scope; Claude reads the token through scripts/mcp-headers.sh.",
        ),
        a(
            "Claude",
            "Unregister",
            Do::Run("mcp-remove"),
            "just mcp-remove: claude mcp remove --scope user millhouse.",
        ),
        a(
            "Claude",
            "MCP status",
            Do::Run("mcp-status"),
            "just mcp-status: claude mcp get millhouse.",
        ),
        Action {
            confirm: Some("Remove build output? y/n"),
            ..a(
                "Misc",
                "Clean",
                Do::Run("clean"),
                "just clean: cargo clean and rm -rf web/dist. Leaves the tickets folder and the config home alone.",
            )
        },
    ]
}

/// Every recipe name the catalogue calls.
#[cfg(test)]
pub fn referenced_recipes(actions: &[Action]) -> BTreeSet<&'static str> {
    actions.iter().flat_map(|x| x.what.recipes()).collect()
}

/// Referenced recipes that `just --summary` (space-separated names) does not list.
#[cfg(test)]
pub fn missing_recipes(summary: &str, actions: &[Action]) -> Vec<&'static str> {
    let have: BTreeSet<&str> = summary.split_whitespace().collect();
    referenced_recipes(actions)
        .into_iter()
        .filter(|r| !have.contains(r))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn missing_recipes_are_found() {
        let acts = vec![
            a("g", "L", Do::Run("nope"), "d"),
            a("g", "M", Do::Run("build"), "d"),
        ];
        assert_eq!(missing_recipes("build test", &acts), vec!["nope"]);
        assert!(missing_recipes("build nope", &acts).is_empty());
    }

    #[test]
    fn labels_are_unique_and_clean_asks_first() {
        let acts = catalogue();
        let labels: BTreeSet<_> = acts.iter().map(|x| x.label).collect();
        assert_eq!(labels.len(), acts.len());
        assert!(
            acts.iter()
                .find(|x| x.label == "Clean")
                .unwrap()
                .confirm
                .is_some()
        );
    }

    /// Guard: every recipe the menu calls exists in the justfile.
    #[test]
    fn every_referenced_recipe_exists() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let out = match Command::new("just")
            .arg("--summary")
            .current_dir(&root)
            .output()
        {
            Ok(o) => o,
            Err(e) => {
                eprintln!("SKIPPED: `just` is not installed ({e}); recipe guard not checked");
                return;
            }
        };
        assert!(
            out.status.success(),
            "just --summary failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let summary = String::from_utf8_lossy(&out.stdout);
        let missing = missing_recipes(&summary, &catalogue());
        assert!(
            missing.is_empty(),
            "recipes not in the justfile: {missing:?}"
        );
    }
}
