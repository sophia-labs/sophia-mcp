#!/usr/bin/env bash
# One scripted `sophia` session through doors, against a real engine, in a
# throwaway HOME on a free port. Works with an engine that speaks the door
# grammar (/me/capabilities, /control/mcp, /o/{owner}/g/{graph}/mcp) and with
# an older one that does not: the script prints which, and checks each path.
#
#   SOPHIA_TEST_GARDEND=/path/to/gardend scripts/sophia-door-session.sh
#
# Needs: cargo, jq, python3 (a free port). Stops the engine at the end.
set -euo pipefail

: "${SOPHIA_TEST_GARDEND:?set SOPHIA_TEST_GARDEND to a gardend binary with the serve verb}"
repo="$(cd "$(dirname "$0")/.." && pwd)"
cargo build --quiet --manifest-path "$repo/Cargo.toml" --bins
target="$(cargo metadata --format-version 1 --no-deps --manifest-path "$repo/Cargo.toml" | jq -r .target_directory)"
sophia="$target/debug/sophia"

work="$(mktemp -d "${TMPDIR:-/tmp}/sophia-door-session.XXXXXX")"
port="$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')"
for v in SOPHIA_HOME SOPHIA_DOOR SOPHIA_TOKEN SOPHIA_MCP_PROFILE_DIR SOPHIA_MCP_BACKEND \
  SOPHIA_MCP_TOKEN GARDEN_PROFILE_DIR GARDEN_LOOPBACK_TOKEN XDG_DATA_HOME XDG_CONFIG_HOME; do unset "$v"; done
export HOME="$work/user" SOPHIA_MCP_NO_UPDATE_CHECK=1 NO_COLOR=1
export SOPHIA_MCP_GARDEN_BIN="$SOPHIA_TEST_GARDEND" SOPHIA_MCP_LOCAL_PORT="$port"
mkdir -p "$HOME"
cleanup() { "$sophia" down >/dev/null 2>&1 || true; rm -rf "$work"; }
trap cleanup EXIT

step() { printf '\n$ %s\n' "$*"; }
check() { if ! jq -e "$1" <<<"$2" >/dev/null; then echo "CHECK FAILED: $1" >&2; echo "$2" >&2; exit 1; fi; }
# Run, capture stdout and the exit code without stopping the script.
try() { set +e; out="$("$@")"; code=$?; set -e; }

step sophia up --json
out="$("$sophia" up --json)"; echo "$out"
check ".started == true and .engine.port == $port" "$out"

step sophia door add here "http://127.0.0.1:$port" --json
out="$("$sophia" door add here "http://127.0.0.1:$port" --json)"; echo "$out"
check '.door == "here"' "$out"

step "sophia token new --label door-bot --role editor --json | sophia login here --json"
tok="$("$sophia" token new --label door-bot --role editor --json | jq -r .token)"
out="$(printf '%s\n' "$tok" | "$sophia" login here --json)"; echo "$out"
check '.door == "here" and (.stored == "file" or .stored == "keychain")' "$out"
if [ "$(jq -r .stored <<<"$out")" = file ]; then
  ls -l "$HOME/.config/sophia/credentials/here.token" | awk '{print $1, $NF}'
fi
if grep -rq "$tok" "$HOME/.config/sophia/doors.toml"; then echo "CHECK FAILED: token in doors.toml" >&2; exit 1; fi

step sophia door ls
"$sophia" door ls

step sophia graph ls --door here --json
out="$("$sophia" graph ls --door here --json)"; echo "$out"
check '.graphs == [] and .door == "here"' "$out"
grammar="$(jq -r .grammar <<<"$out")"
echo "(this engine speaks the door grammar: $grammar)"

step sophia graph new notes --title Notes --json "(default door: local)"
out="$("$sophia" graph new notes --title Notes --json)"; echo "$out"
check '.created == "notes" and .door == "local"' "$out"

step sophia graph new other --door here --json
try "$sophia" graph new other --door here --json; echo "$out"; echo "exit $code"
if [ "$grammar" = true ]; then
  [ "$code" = 3 ] || { echo "CHECK FAILED: expected exit 3 (not offered by this door)" >&2; exit 1; }
  out="$("$sophia" graph new other --json)"; echo "(made through local instead:) $out"
else
  # No grammar: the engine's own create_graph tool at /mcp, which an editor
  # (member) token may not use: refused by its role.
  [ "$code" = 4 ] || { echo "CHECK FAILED: expected exit 4 (member has no graphs.write)" >&2; exit 1; }
  out="$("$sophia" graph new other --json)"; echo "(made through local, with the owner key:) $out"
fi

step sophia graph ls --door here
"$sophia" graph ls --door here

step sophia call write_document --door here --graph notes '{"document_id":"d1",...}' --json
out="$("$sophia" call write_document --door here --graph notes \
  '{"document_id":"d1","title":"Door note","content":"Through the door: PELICAN-77.","format":"markdown"}' --json)"
echo "$out" | jq -c '{success: .structuredContent.success, graph: .structuredContent.graph_id}'
check '.structuredContent.success == true and .structuredContent.graph_id == "notes"' "$out"

step sophia call read_document --door here --graph notes '{"document_id":"d1","format":"markdown"}' --json "(no graph argument)"
out="$("$sophia" call read_document --door here --graph notes '{"document_id":"d1","format":"markdown"}' --json)"
echo "$out" | jq -c '.structuredContent | {graph_id, content}'
check '.structuredContent.content == "Through the door: PELICAN-77."' "$out"

step sophia call read_document --door here --graph notes '{"graph_id":"other","document_id":"d1"}' --json "(names another graph)"
try "$sophia" call read_document --door here --graph notes '{"graph_id":"other","document_id":"d1"}' --json
echo "$out"; echo "exit $code"
if [ "$grammar" = true ]; then
  [ "$code" = 4 ] || { echo "CHECK FAILED: expected exit 4 (refused by the graph binding)" >&2; exit 1; }
else
  [ "$code" != 4 ] || { echo "CHECK FAILED: no binding on this door" >&2; exit 1; }
  echo "(no grammar: the call went to /mcp and named graph \"other\" itself; nothing binds it)"
fi

step "SOPHIA_TOKEN=<viewer token> sophia call read_document --door here --graph notes ... (a viewer reads where the door lets viewers in)"
viewer="$("$sophia" token new --label door-viewer --role viewer --json 2>/dev/null | jq -r .token)"
try env SOPHIA_TOKEN="$viewer" "$sophia" call read_document --door here --graph notes '{"document_id":"d1","format":"markdown"}' --json
echo "$out"; echo "exit $code"
case "$code" in
  0) echo "$out" | grep -q "PELICAN-77" || { echo "CHECK FAILED: the viewer read did not return the note" >&2; exit 1; } ;;
  4) echo "(this engine refuses viewer tokens at the MCP route; newer engines let them read)" ;;
  *) echo "CHECK FAILED: expected exit 0 (read) or 4 (refused by a role), got $code" >&2; exit 1 ;;
esac

step "SOPHIA_TOKEN=<viewer token> sophia call write_document --door here --graph notes ... (role refusal)"
try env SOPHIA_TOKEN="$viewer" "$sophia" call write_document --door here --graph notes '{"document_id":"d1","content":"A viewer must not write this."}' --json
echo "$out"; echo "exit $code"
[ "$code" = 4 ] || { echo "CHECK FAILED: expected exit 4 (refused by a role)" >&2; exit 1; }

step sophia graph ls --json "(the default door)"
out="$("$sophia" graph ls --json)"; echo "$out"
check '.door == "local" and ([.graphs[].graphId] | sort) == ["notes","other"]' "$out"

step "sophia call list_graphs '{}' | true   (the reader is gone before sophia writes)"
set +e
"$sophia" call list_graphs '{}' 2>"$work/pipe.stderr" | true; codes=("${PIPESTATUS[@]}")
set -e
echo "exit ${codes[0]}; stderr: $(cat "$work/pipe.stderr")"
if grep -q panicked "$work/pipe.stderr"; then echo "CHECK FAILED: panicked on a closed pipe" >&2; cat "$work/pipe.stderr" >&2; exit 1; fi

step sophia logout here --json
out="$("$sophia" logout here --json)"; echo "$out"
check '.forgotten == true' "$out"
try "$sophia" graph ls --door here --json; echo "$out"; echo "exit $code"
[ "$code" = 1 ] || { echo "CHECK FAILED: no token after logout" >&2; exit 1; }

step sophia down --json
out="$("$sophia" down --json)"; echo "$out"
check '.stopped == true' "$out"

echo
echo "DOOR SESSION OK (grammar: $grammar)"
