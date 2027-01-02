# millhouse: task runner.
#   just              list recipes
#   just go           open the terminal menu (tools/go)
#   just serve        build the board if needed and run the server
#   just build        web client + release binary
#   just check        fmt-check + lint + tests + check-go: the pre-merge gate
#   just voice-check  voice control against the real Claude and whisper (not in the gate)
#   just url          print the board URL (contains the token)
#   just mcp-add      register the MCP server with Claude (millhouse mcp add)
#   just hooks-install  scan every commit for secrets (gitleaks)
#
# Install just:  brew install just    (https://just.systems)

set shell := ["bash", "-uc"]
# Recipe arguments reach shebang recipes as "$@", so paths with spaces stay whole.
set positional-arguments

# Config home: the same rule as src/config.rs (MILLHOUSE_HOME, else ~/.config/millhouse).
home := if env("MILLHOUSE_HOME", "") == "" { env("HOME") + "/.config/millhouse" } else { env("MILLHOUSE_HOME") }
me := just_executable() + " --justfile " + quote(justfile())

# List available recipes.
default:
    @just --list

# Open the terminal menu (tools/go, a separate developer tool).
[doc("Open the terminal menu: start/stop the server, build, test, register with Claude")]
[no-exit-message]
go:
    cargo run --release --quiet --manifest-path tools/go/Cargo.toml

# ---------------------------------------------------------------------------
# Web client (web/)
# ---------------------------------------------------------------------------

[doc("Install the web client's dependencies (pnpm)")]
web-install:
    pnpm --dir web install

[doc("Build the web client into web/dist")]
web-build: _web-deps
    pnpm --dir web build

# Dependencies of the web client: installed when web/node_modules is missing.
[private]
_web-deps:
    @[ -d web/node_modules ] || {{ me }} web-install

[doc("Run the Vite dev server (proxies /api to the Rust server)")]
web-dev: _web-deps
    pnpm --dir web dev

# ---------------------------------------------------------------------------
# Build and run
# ---------------------------------------------------------------------------

[doc("Build the web client, then the release binary")]
build: web-build build-rust

[doc("From a fresh clone: build, then run millhouse, whose guided setup installs what is missing and opens the board")]
[no-exit-message]
setup: build
    ./target/release/millhouse

[doc("Build the release binary only")]
build-rust:
    cargo build --release

[doc("Run the server (builds the web client first if web/dist is missing). Extra args go to `millhouse serve`, e.g. --tickets-dir PATH")]
serve *ARGS:
    #!/usr/bin/env bash
    set -euo pipefail
    [ -f web/dist/index.html ] || {{ me }} web-build
    cargo run --release -- serve "$@"

[doc("Build, run setup, stop the running server and start the new one in the background")]
[no-exit-message]
restart-server: build
    #!/usr/bin/env bash
    set -euo pipefail
    home={{ quote(home) }}
    bin=./target/release/millhouse
    # Fixes without asking; stdin from /dev/null, so nothing (not even osh setup) waits.
    "$bin" setup --yes </dev/null
    # The port the server listens on: config.toml's, else the default 7878.
    port=
    if [ -r "$home/config.toml" ]; then
        port=$(sed -n 's/^port[[:space:]]*=[[:space:]]*\([0-9][0-9]*\).*/\1/p' "$home/config.toml" | head -n1)
    fi
    port=${port:-7878}
    # Stop only a millhouse server: the process listening on that port must be one.
    for pid in $(lsof -nP -t -iTCP:"$port" -sTCP:LISTEN 2>/dev/null || true); do
        cmd=$(ps -o command= -p "$pid" || true)
        case "$cmd" in
            *millhouse*serve*) ;;
            *) echo "port $port is held by another program (pid $pid: $cmd); not stopping it" >&2; exit 1 ;;
        esac
        echo "stopping the server (pid $pid)"
        kill -TERM "$pid" 2>/dev/null || true
        # Up to 10 s to exit, then SIGKILL. Runs in progress resume when the server starts.
        for _ in $(seq 1 100); do kill -0 "$pid" 2>/dev/null || break; sleep 0.1; done
        if kill -0 "$pid" 2>/dev/null; then
            echo "pid $pid did not exit in 10 s; killing it"
            kill -KILL "$pid" 2>/dev/null || true
        fi
    done
    "$bin" serve --detach

[doc("Print the playbook file of a ticket's project and the steps the runner would run, e.g. just playbook-show bob/T-0007")]
playbook-show ID:
    cargo run --release --quiet -- playbook show "$1"

# ---------------------------------------------------------------------------
# Test, lint, format
# ---------------------------------------------------------------------------

[doc("Run the Rust and web tests")]
test: test-rust test-web

[doc("Run the Rust tests")]
test-rust:
    cargo test

[doc("Run the web tests (Vitest)")]
test-web:
    pnpm --dir web test

[doc("Clippy (warnings are errors) and svelte-check")]
lint:
    cargo clippy --all-targets -- -D warnings
    pnpm --dir web check

[doc("Format the Rust code")]
fmt:
    cargo fmt

[doc("Fail if the Rust code is not formatted")]
fmt-check:
    cargo fmt --check

[doc("Format, clippy and tests of the terminal menu (tools/go)")]
check-go:
    cargo fmt --manifest-path tools/go/Cargo.toml --check
    cargo clippy --manifest-path tools/go/Cargo.toml --all-targets -- -D warnings
    cargo test --manifest-path tools/go/Cargo.toml

[doc("The full pre-merge gate: fmt-check, lint, test, check-go")]
check: fmt-check lint test check-go

[doc("Voice control against the real Claude and whisper, on a made-up board (needs millhouse voice setup)")]
voice-check:
    #!/usr/bin/env bash
    set -euo pipefail
    dir=$(mktemp -d)
    trap 'rm -rf "$dir"' EXIT
    say -o "$dir/a.wav" --data-format=LEI16@16000 "Zoom the board, then open the list of keys."
    cargo run --quiet -- voice try --file "$dir/a.wav"
    cargo test --lib live_claude_understands -- --ignored --nocapture

# ---------------------------------------------------------------------------
# Board URL and token (the token is read from <home>/token, never stored here)
# ---------------------------------------------------------------------------

# The board URL with the token. Private: other recipes pipe it, none echo it.
[no-exit-message]
[private]
_url:
    #!/usr/bin/env bash
    set -euo pipefail
    home={{ quote(home) }}
    [ -f "$home/token" ] || { echo "no token at $home/token: run \`just serve\` once to create it" >&2; exit 1; }
    # No config.toml means the server's defaults, so port 7878.
    port=
    if [ -e "$home/config.toml" ]; then
        [ -r "$home/config.toml" ] || { echo "cannot read $home/config.toml" >&2; exit 1; }
        port=$(sed -n 's/^port[[:space:]]*=[[:space:]]*\([0-9][0-9]*\).*/\1/p' "$home/config.toml" | head -n1)
    fi
    printf 'http://127.0.0.1:%s/#token=%s\n' "${port:-7878}" "$(tr -d '\n\r' < "$home/token")"

[doc("Print the board URL (contains the token)")]
[no-exit-message]
url:
    @{{ me }} _url

[doc("Print where the token file lives")]
token-path:
    @echo {{ quote(home) }}/token

[doc("Open the board in the browser")]
open:
    #!/usr/bin/env bash
    set -euo pipefail
    # Not `command -v open`: on Debian and Ubuntu that is openvt.
    if [ "$(uname)" = Darwin ]; then opener=open; else opener=xdg-open; fi
    command -v "$opener" >/dev/null || { echo "$opener not found" >&2; exit 1; }
    url=$({{ me }} _url)
    "$opener" "$url" >/dev/null 2>&1

[doc("Copy the board URL (with the token) to the clipboard; prints nothing")]
copy-url:
    #!/usr/bin/env bash
    set -euo pipefail
    if command -v pbcopy >/dev/null; then clip=(pbcopy)
    elif command -v wl-copy >/dev/null; then clip=(wl-copy)
    elif command -v xclip >/dev/null; then clip=(xclip -selection clipboard)
    else echo "no clipboard tool found (pbcopy, wl-copy, xclip)" >&2; exit 1; fi
    url=$({{ me }} _url)
    printf '%s' "$url" | "${clip[@]}" >/dev/null 2>&1
    echo "board URL copied to the clipboard"

# ---------------------------------------------------------------------------
# Claude (MCP registration)
# ---------------------------------------------------------------------------

[doc("Register the MCP server with Claude at user scope (every project); Claude reads the token through `millhouse mcp headers`, no checkout needed")]
[no-exit-message]
mcp-add:
    cargo run --release --quiet -- mcp add

[doc("Remove the MCP registration (user scope) from Claude")]
[no-exit-message]
mcp-remove:
    cargo run --release --quiet -- mcp remove

[doc("Show Claude's MCP registration for millhouse")]
mcp-status:
    claude mcp get millhouse

# ---------------------------------------------------------------------------
# Secrets (gitleaks)
# ---------------------------------------------------------------------------

[doc("One-time: point git at .githooks, so every commit's staged changes are scanned for secrets with gitleaks")]
hooks-install:
    #!/usr/bin/env bash
    set -euo pipefail
    command -v gitleaks >/dev/null || { echo "hooks-install: gitleaks is not installed (brew install gitleaks)" >&2; exit 1; }
    root="$(git rev-parse --show-toplevel)"
    chmod +x "$root/.githooks/pre-commit"
    git config core.hooksPath "$root/.githooks"
    echo ">> git runs $root/.githooks/pre-commit before every commit (gitleaks, staged changes)"

[doc("Scan the whole git history and the working tree for secrets (read-only)")]
secrets-scan:
    gitleaks git --redact --no-banner .
    gitleaks dir --redact --no-banner .

# ---------------------------------------------------------------------------
# Release (GitHub release archives + Homebrew formula in Guilospanck/homebrew-tap)
# ---------------------------------------------------------------------------

[doc("One-time and read-only: checks gh login, the repo is public, push access to the tap, Colima or Docker, brew, pnpm, the other Mac's Rust target")]
release-setup:
    #!/usr/bin/env bash
    set -u
    bad=0
    ok() { echo "ok       $1"; }
    no() { echo "MISSING  $1  ($2)"; bad=1; }
    command -v gh >/dev/null 2>&1 && ok gh || no gh "brew install gh"
    if gh auth status >/dev/null 2>&1; then
        ok "gh logged in"
        perm="$(gh repo view Guilospanck/homebrew-tap --json viewerPermission --jq .viewerPermission 2>/dev/null)"
        [[ "$perm" =~ ^(ADMIN|MAINTAIN|WRITE)$ ]] && ok "push access to Guilospanck/homebrew-tap ($perm)" || no "push access to Guilospanck/homebrew-tap (got '${perm:-none}')" "gh auth refresh -s repo; or log in as the owner"
        [[ "$(gh repo view Guilospanck/millhouse --json visibility --jq .visibility 2>/dev/null)" == PUBLIC ]] && ok "Guilospanck/millhouse is public" || no "Guilospanck/millhouse is public" "Homebrew and install.sh cannot download a private repo's releases"
    else
        no "gh login" "run: gh auth login (HTTPS or SSH, scope repo)"
    fi
    git ls-remote git@github.com:Guilospanck/homebrew-tap.git HEAD >/dev/null 2>&1 && ok "git over SSH to the tap (the script clones and pushes it)" || no "git over SSH to github.com" "add an SSH key to GitHub: ssh -T git@github.com"
    command -v brew >/dev/null 2>&1 && ok brew || no brew "https://brew.sh (formula lint)"
    command -v pnpm >/dev/null 2>&1 && ok pnpm || no pnpm "brew install pnpm (builds the board)"
    if [[ "$(uname)" == Darwin ]]; then
        other="$( [[ "$(uname -m)" == arm64 ]] && echo x86_64 || echo aarch64 )-apple-darwin"
        rustup target list --installed 2>/dev/null | grep -qx "$other" && ok "rust target $other (the other macOS archive)" || no "rust target $other" "rustup target add $other"
    fi
    if [[ "${MILLHOUSE_RELEASE_NO_LINUX:-}" == 1 ]]; then
        ok "no Linux archives this run (--no-linux), so no container runtime needed"
    elif [[ "$(uname)" == Darwin && "$(uname -m)" == arm64 ]]; then
        # The Linux archives build in their own Colima instance (scripts/release-colima)
        command -v colima >/dev/null 2>&1 && command -v limactl >/dev/null 2>&1 && ok "colima, limactl" || no "colima and limactl" "brew install colima lima docker"
    elif docker info >/dev/null 2>&1 || podman info >/dev/null 2>&1; then ok "container runtime running (Linux archives)"; else no "running Docker or Podman" "start it; or release with --no-linux"; fi
    exit $bad

[doc("For the release workflow, safe to rerun: a new write deploy key on the tap replaces the earlier one; its private half becomes this repo's HOMEBREW_TAP_DEPLOY_KEY secret")]
release-setup-ci-key:
    #!/usr/bin/env bash
    set -euo pipefail
    command -v gh >/dev/null || { echo "install gh first: brew install gh" >&2; exit 1; }
    title="millhouse release CI"
    tap=Guilospanck/homebrew-tap
    # Rerunnable: the new key replaces any earlier one with this title, and the old one goes only after the new one works.
    old_ids="$(gh repo deploy-key list -R "$tap" --json id,title --jq ".[] | select(.title == \"$title\") | .id")"
    umask 077
    tmp="$(mktemp -d)"
    trap 'rm -rf -- "$tmp"' EXIT
    ssh-keygen -t ed25519 -N "" -C "$title" -f "$tmp/key" >/dev/null
    gh repo deploy-key add "$tmp/key.pub" -R "$tap" --title "$title" --allow-write
    public_key="$(awk '{print $1 " " $2}' "$tmp/key.pub")"
    if ! gh secret set HOMEBREW_TAP_DEPLOY_KEY -R Guilospanck/millhouse < "$tmp/key"; then
        echo "failed to store the private key; removing the new deploy key (the old one stays)" >&2
        key_id="$(gh repo deploy-key list -R "$tap" --json id,key --jq ".[] | select(.key == \"$public_key\") | .id" || true)"
        [[ -n "$key_id" ]] && gh repo deploy-key delete "$key_id" -R "$tap" || echo "remove the new deploy key from homebrew-tap by hand" >&2
        exit 1
    fi
    for id in $old_ids; do gh repo deploy-key delete "$id" -R "$tap" && echo "removed the earlier deploy key $id"; done
    echo "deploy key added to homebrew-tap (write) and stored as HOMEBREW_TAP_DEPLOY_KEY"

[doc("Build the release archives into dist/ (this machine, Linux arm64 and amd64 in containers, both macOS CPUs on a Mac); uploads nothing. Usage: just release-build v0.2.0")]
release-build version:
    scripts/release {{ version }} --linux arm64 amd64 {{ if os() == "macos" { "--macos arm64 amd64" } else { "" } }}

[doc("Print the Homebrew formula for the archives already in dist/. Usage: just release-formula v0.2.0")]
release-formula version:
    scripts/render-formula {{ version }} dist

[doc("Everything except pushing: check, version bump, archives, formula lint; then reverts the bump. Needs a clean main level with origin")]
release-dry-run version *args:
    scripts/publish {{ version }} --dry-run "${@:2}"

[doc("Full release: check, bump the version (commit), archives, formula lint, tag, push, GitHub release, formula to Guilospanck/homebrew-tap. Usage: just release v0.2.0 [--notes TEXT] [--linux amd64 arm64 | --no-linux]")]
release version *args:
    scripts/publish {{ version }} "${@:2}"

# ---------------------------------------------------------------------------
# Clean
# ---------------------------------------------------------------------------

[doc("Remove build output (target/, web/dist, tools/go/target). Keeps the tickets folder and the config home")]
clean:
    cargo clean
    rm -rf web/dist tools/go/target

[doc("Redraw the icon and the GitHub social preview from assets/icon.svg: assets/icon.png, assets/social.png, web/public/favicon.svg (macOS, needs swift)")]
brand:
    swift scripts/make-icon.swift assets/icon.svg assets/icon.png
    swift scripts/make-social.swift assets/icon.png assets/social.png
    cp assets/icon.svg web/public/favicon.svg

[doc("Remove millhouse from this machine: server, Homebrew/install.sh/cargo copies, Claude's MCP registration, its osh sandboxes, secrets and share roots, the config home and tickets. Asks first; --dry-run only lists, --yes does not ask")]
[no-exit-message]
purge *ARGS:
    @scripts/purge "$@"
