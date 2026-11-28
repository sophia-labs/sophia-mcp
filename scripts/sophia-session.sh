#!/usr/bin/env bash
# One scripted `sophia` session against a real engine, in a throwaway HOME on
# a free port. Each step prints its command and output and is checked; the
# script stops at the first check that fails (exit 1).
#
#   SOPHIA_TEST_GARDEND=/path/to/gardend scripts/sophia-session.sh
#
# Needs: cargo, jq, python3 (for a free port). Builds the binaries first.
# Starts exactly one engine and stops it with `sophia down` at the end (a
# trap also stops it if a step fails).
set -euo pipefail

: "${SOPHIA_TEST_GARDEND:?set SOPHIA_TEST_GARDEND to a gardend binary with the serve verb}"
repo="$(cd "$(dirname "$0")/.." && pwd)"
cargo build --quiet --manifest-path "$repo/Cargo.toml" --bins
target="$(cargo metadata --format-version 1 --no-deps --manifest-path "$repo/Cargo.toml" | jq -r .target_directory)"
sophia="$target/debug/sophia"

work="$(mktemp -d "${TMPDIR:-/tmp}/sophia-session.XXXXXX")"
port="$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')"
[ "$port" != 7674 ] || port="$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')"

# A clean machine: a fresh HOME, no Sophia variables, the engine given by path.
for v in SOPHIA_HOME SOPHIA_DOOR SOPHIA_TOKEN SOPHIA_MCP_PROFILE_DIR SOPHIA_MCP_BACKEND \
  SOPHIA_MCP_TOKEN GARDEN_PROFILE_DIR GARDEN_LOOPBACK_TOKEN XDG_DATA_HOME; do unset "$v"; done
export HOME="$work/user" SOPHIA_MCP_NO_UPDATE_CHECK=1 NO_COLOR=1
export SOPHIA_MCP_GARDEN_BIN="$SOPHIA_TEST_GARDEND" SOPHIA_MCP_LOCAL_PORT="$port"
mkdir -p "$HOME"

cleanup() {
  "$sophia" down >/dev/null 2>&1 || true
  rm -rf "$work"
}
trap cleanup EXIT

step() { printf '\n$ %s\n' "$*"; }
check() { if ! jq -e "$1" <<<"$2" >/dev/null; then echo "CHECK FAILED: $1" >&2; exit 1; fi; }

step sophia doctor --json
out="$("$sophia" doctor --json)"; echo "$out"
check '.findings == [] and .rule == "default:~/sophia"' "$out"

step sophia up --json
out="$("$sophia" up --json)"; echo "$out" | jq -c '.url |= sub("#key=.*"; "#key=<withheld>")'
check ".started == true and .engine.port == $port" "$out"
pid="$(jq -r .engine.pid <<<"$out")"

step sophia status --json
out="$("$sophia" status --json)"; echo "$out"
check ".live == true and .engine.pid == $pid and .graphs == 0" "$out"

step sophia logs -n 3 --json
out="$("$sophia" logs -n 3 --json)"; echo "$out" | jq -c '.lines'
check '(.lines | length) > 0 and (.log | contains("/sophia-cli/logs/"))' "$out"

step sophia open --json "(no display: prints the link, key withheld)"
out="$(env -u DISPLAY -u WAYLAND_DISPLAY "$sophia" open --json)"; echo "$out"
check '.opened == false and .keyWithheld == true and (.url | contains("#key=") | not)' "$out"

step sophia call create_graph '{"graph_id":"session-demo","title":"Session demo"}'
out="$("$sophia" call create_graph '{"graph_id":"session-demo","title":"Session demo"}')"; echo "$out"
check '.graph_id == "session-demo"' "$out"

step sophia call list_graphs '{}'
out="$("$sophia" call list_graphs '{}')"; echo "$out"
check '.count == 1 and .graphs[0].graph_id == "session-demo"' "$out"

step sophia up --json "(again)"
out="$("$sophia" up --json)"; echo "$out" | jq -c '.url |= sub("#key=.*"; "#key=<withheld>")'
check ".started == false and .engine.pid == $pid" "$out"

step sophia mcp "(initialize, then tools/call list_graphs over stdio)"
out="$(printf '%s\n' \
  '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"session","version":"0"}}}' \
  '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"list_graphs","arguments":{}}}' \
  | "$sophia" mcp 2>"$work/mcp.stderr" | jq -c 'select(.id == 2)')"
echo "$out"
check '.result.structuredContent.graphs[0].graph_id == "session-demo"' "$out"
grep -q "attaching to the engine serving this home" "$work/mcp.stderr" \
  || { echo "CHECK FAILED: sophia mcp did not attach" >&2; cat "$work/mcp.stderr" >&2; exit 1; }
echo "(sophia mcp attached to the running engine, pid $pid)"

step sophia token new --label session-bot --role editor --json "(secret masked here)"
out="$("$sophia" token new --label session-bot --role editor --json)"
echo "$out" | jq -c '.token |= (.[0:10] + "…")'
check '.role == "editor" and .grant == "member" and (.token | startswith("sophia-"))' "$out"
bot="$(jq -r .record.tokenId <<<"$out")"

step sophia token ls --json
out="$("$sophia" token ls --json)"; echo "$out" | jq -c '.tokens'
check "[.tokens[] | select(.tokenId == \"$bot\" and .active == true)] | length == 1" "$out"
if grep -q 'sophia-lb-' <<<"$out"; then echo "CHECK FAILED: token ls printed a secret" >&2; exit 1; fi

step sophia token revoke "$bot" --json
out="$("$sophia" token revoke "$bot" --json)"; echo "$out"
check ".revoked == \"$bot\"" "$out"
out="$("$sophia" token ls --json)"
check "[.tokens[] | select(.tokenId == \"$bot\")][0].active == false" "$out"

step "cd <temp project> && sophia connect claude --json"
proj="$work/proj"; mkdir -p "$proj"
echo '{"mcpServers":{"other":{"command":"other-server"}}}' >"$proj/.mcp.json"
out="$(cd "$proj" && "$sophia" connect claude --json)"; echo "$out"
check '.role == "editor" and .grant == "member" and .server == "sophia"' "$out"
if grep -q 'sophia-lb-' <<<"$out"; then echo "CHECK FAILED: connect --json repeated the token" >&2; exit 1; fi
echo "(.mcp.json, token masked:)"
jq -c '.mcpServers.sophia.env.SOPHIA_TOKEN |= (.[0:10] + "…")' "$proj/.mcp.json"
check '.mcpServers.other.command == "other-server" and .mcpServers.sophia.args == ["mcp"]' "$(cat "$proj/.mcp.json")"

step "start the sophia server exactly as .mcp.json says; tools/call list_graphs"
entry="$(jq -c .mcpServers.sophia "$proj/.mcp.json")"
cmd="$(jq -r .command <<<"$entry")"
mapfile -t args < <(jq -r '.args[]' <<<"$entry")
mapfile -t envs < <(jq -r '.env | to_entries[] | "\(.key)=\(.value)"' <<<"$entry")
out="$(printf '%s\n' \
  '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"claude-like","version":"0"}}}' \
  '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"list_graphs","arguments":{}}}' \
  | (cd "$proj" && env -u SOPHIA_MCP_GARDEN_BIN -u SOPHIA_MCP_LOCAL_PORT "${envs[@]}" "$cmd" "${args[@]}" 2>"$work/connect.stderr") \
  | jq -c 'select(.id == 2) | {graphs: [.result.structuredContent.graphs[].graph_id], error}')"
echo "$out"
check '.graphs == ["session-demo"] and .error == null' "$out"

step sophia down --json
out="$("$sophia" down --json)"; echo "$out"
check ".stopped == true and .engine.pid == $pid" "$out"

step sophia status --json
out="$("$sophia" status --json)"; echo "$out"
check '.live == false' "$out"

echo
echo "SESSION OK"
