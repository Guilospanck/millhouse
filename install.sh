#!/bin/sh
# Installs the millhouse binary, installs oh-my-openshell (osh) when it is missing (millhouse runs
# ticket work in osh sandboxes), then runs `millhouse setup` to check and fix the rest: in a terminal
# that opens the guided setup; without one it runs the plain checks.
#
#   curl -fsSL https://raw.githubusercontent.com/Guilospanck/millhouse/main/install.sh | sh
#
# Environment:
#   MILLHOUSE_VERSION       release tag to install (default: the latest release)
#   MILLHOUSE_BIN_DIR       where to put millhouse (default: ~/.local/bin)
#   MILLHOUSE_RELEASE_BASE  directory or URL holding the archives, e.g. file:///tmp/dist (default: GitHub)
#   MILLHOUSE_NO_OSH=1      do not install osh when it is missing
#   MILLHOUSE_NO_SETUP=1    install the binary only (no osh, no setup)
set -eu

repo="Guilospanck/millhouse"
bin_dir="${MILLHOUSE_BIN_DIR:-$HOME/.local/bin}"

fail() { echo "install.sh: $*" >&2; exit 1; }
command -v curl >/dev/null 2>&1 || fail "curl is required"

case "$(uname -s)" in Darwin) os=darwin ;; Linux) os=linux ;; *) fail "unsupported OS $(uname -s)" ;; esac
case "$(uname -m)" in arm64|aarch64) arch=aarch64 ;; x86_64|amd64) arch=x86_64 ;; *) fail "unsupported CPU $(uname -m)" ;; esac

version="${MILLHOUSE_VERSION:-}"
if [ -z "$version" ]; then
  [ -z "${MILLHOUSE_RELEASE_BASE:-}" ] || fail "set MILLHOUSE_VERSION when MILLHOUSE_RELEASE_BASE is set"
  version="$(curl -fsSLI -o /dev/null -w '%{url_effective}' "https://github.com/$repo/releases/latest")"
  version="${version##*/}"
  case "$version" in v*) ;; *) fail "cannot find the latest release" ;; esac
fi
base="${MILLHOUSE_RELEASE_BASE:-https://github.com/$repo/releases/download/$version}"
name="millhouse-$version-$os-$arch.tar.gz"

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
echo "Downloading $name"
curl -fsSL "$base/$name" -o "$tmp/$name" || fail "cannot download $base/$name"
curl -fsSL "$base/$name.sha256" -o "$tmp/$name.sha256" || fail "cannot download the checksum"

expected="$(cut -d ' ' -f 1 "$tmp/$name.sha256")"
if command -v sha256sum >/dev/null 2>&1; then actual="$(sha256sum "$tmp/$name" | cut -d ' ' -f 1)"
else actual="$(shasum -a 256 "$tmp/$name" | cut -d ' ' -f 1)"; fi
[ -n "$expected" ] && [ "$expected" = "$actual" ] || fail "checksum mismatch for $name; nothing was installed"

tar -xzf "$tmp/$name" -C "$tmp" millhouse
mkdir -p "$bin_dir"
install -m 755 "$tmp/millhouse" "$bin_dir/millhouse"
echo "Installed $bin_dir/millhouse"
case ":$PATH:" in *":$bin_dir:"*) ;; *) echo "warning: $bin_dir is not on your PATH" >&2 ;; esac

[ "${MILLHOUSE_NO_SETUP:-}" = 1 ] && exit 0

# osh's installer puts it in ~/.local/bin unless OSH_BIN_DIR says otherwise; setup below must find it.
osh_dir="${OSH_BIN_DIR:-$HOME/.local/bin}"
PATH="$bin_dir:$osh_dir:$PATH"
export PATH
if command -v osh >/dev/null 2>&1; then
  echo "osh is already installed: $(command -v osh)"
elif [ "${MILLHOUSE_NO_OSH:-}" = 1 ]; then
  echo "warning: osh is not installed and MILLHOUSE_NO_OSH=1; millhouse setup will say how to install it" >&2
else
  # osh's own installer: it installs the osh binary, then runs `osh setup`, which asks before each step.
  echo "Installing oh-my-openshell (osh), which millhouse runs its sandboxes with"
  curl -fsSL "https://raw.githubusercontent.com/Guilospanck/oh-my-openshell/main/install.sh" -o "$tmp/install-osh.sh" \
    || fail "cannot download osh's installer; install osh yourself (brew install Guilospanck/tap/oh-my-openshell), then run: millhouse setup"
  # Its stdin must not be this script (curl ... | sh): it would read the rest of it. With a terminal it gets
  # the terminal, so `osh setup` can ask; without one, nothing.
  if (exec </dev/tty) 2>/dev/null; then osh_in=/dev/tty; else osh_in=/dev/null; fi
  sh "$tmp/install-osh.sh" <"$osh_in" || echo "warning: osh's installer or osh setup did not finish; run \`osh setup\` later" >&2
  command -v osh >/dev/null 2>&1 || fail "osh is still not installed; install it (brew install Guilospanck/tap/oh-my-openshell), then run: millhouse setup"
fi

# exec replaces this shell, so the EXIT trap would never clean up.
rm -rf "$tmp"
trap - EXIT
# Piped into sh (curl ... | sh), stdin is the script, not the keyboard: hand setup the terminal. With one,
# setup opens the guided setup, which asks before each change. Without one it does not ask and prints
# what is left to do.
if (exec </dev/tty) 2>/dev/null; then exec "$bin_dir/millhouse" setup </dev/tty; fi
exec "$bin_dir/millhouse" setup
