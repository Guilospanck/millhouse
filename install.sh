#!/bin/sh
# Installs the millhouse binary, then runs `millhouse setup` to check and fix its prerequisites.
#
#   curl -fsSL https://raw.githubusercontent.com/Guilospanck/millhouse/main/install.sh | sh
#
# Environment:
#   MILLHOUSE_VERSION       release tag to install (default: the latest release)
#   MILLHOUSE_BIN_DIR       where to put millhouse (default: ~/.local/bin)
#   MILLHOUSE_RELEASE_BASE  directory or URL holding the archives, e.g. file:///tmp/dist (default: GitHub)
#   MILLHOUSE_NO_SETUP=1    install the binary only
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
# Piped into sh (curl ... | sh), stdin is the script, not the keyboard: hand setup the terminal so it can
# ask before each change. Without one it does not ask and prints what is left to do.
if (exec </dev/tty) 2>/dev/null; then exec "$bin_dir/millhouse" setup </dev/tty; fi
exec "$bin_dir/millhouse" setup
