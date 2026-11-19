#!/usr/bin/env bash
# Claude Code's headersHelper for the millhouse MCP server (`just mcp-add` sets
# it up). Claude runs it on each connection; it prints
#   {"Authorization":"Bearer <token>"}
# with the token read from <millhouse home>/token. The token only goes to
# stdout: never into an argument list or into Claude's config file. Shell
# builtins only (read, printf), so no child process gets it either.
#
# Usage: mcp-headers.sh <millhouse home>
set -euo pipefail

home=${1:?usage: mcp-headers.sh <millhouse home>}
file="$home/token"
[ -r "$file" ] || {
    echo "mcp-headers: no token at $file: run \`just serve\` once to create it" >&2
    exit 1
}
token=
IFS= read -r token <"$file" || true
token=${token%$'\r'}
# The server writes hex; anything else would need JSON escaping, so refuse it.
[[ $token =~ ^[0-9A-Za-z._~+/=-]+$ ]] || {
    echo "mcp-headers: $file does not hold a token" >&2
    exit 1
}
printf '{"Authorization":"Bearer %s"}\n' "$token"
