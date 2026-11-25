# millhouse: task runner.
#   just              list recipes
#   just go           open the terminal menu (tools/go)
#   just serve        build the board if needed and run the server
#   just build        web client + release binary
#   just check        fmt-check + lint + tests: the pre-merge gate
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
    "$bin" setup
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

[doc("Print the playbook files that fit a ticket and the steps the runner would run, e.g. just playbook-show T-0007")]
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
# Clean
# ---------------------------------------------------------------------------

[doc("Remove build output (target/, web/dist, tools/go/target). Keeps the tickets folder and the config home")]
clean:
    cargo clean
    rm -rf web/dist tools/go/target
