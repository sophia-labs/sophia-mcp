#!/usr/bin/env bash
# The everyday verbs (graph use, doc ls/read/write/append/rm, find, query),
# locally and through a door with an editor token and a viewer token, in a
# throwaway HOME on a free port. Each step is checked; the first failed check
# stops the script (exit 1).
#
#   SOPHIA_TEST_GARDEND=/path/to/gardend scripts/sophia-daily-session.sh
#
# Needs: cargo, jq, python3 (a free port). Stops the engine at the end.
set -euo pipefail

: "${SOPHIA_TEST_GARDEND:?set SOPHIA_TEST_GARDEND to a gardend binary with the serve verb}"
repo="$(cd "$(dirname "$0")/.." && pwd)"
cargo build --quiet --manifest-path "$repo/Cargo.toml" --bins
target="$(cargo metadata --format-version 1 --no-deps --manifest-path "$repo/Cargo.toml" | jq -r .target_directory)"
sophia="$target/debug/sophia"

work="$(mktemp -d "${TMPDIR:-/tmp}/sophia-daily.XXXXXX")"
port="$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')"
for v in SOPHIA_HOME SOPHIA_DOOR SOPHIA_TOKEN SOPHIA_GRAPH SOPHIA_MCP_PROFILE_DIR SOPHIA_MCP_BACKEND \
  SOPHIA_MCP_TOKEN GARDEN_PROFILE_DIR GARDEN_LOOPBACK_TOKEN XDG_DATA_HOME XDG_CONFIG_HOME; do unset "$v"; done
export HOME="$work/user" SOPHIA_MCP_NO_UPDATE_CHECK=1 NO_COLOR=1
export SOPHIA_MCP_GARDEN_BIN="$SOPHIA_TEST_GARDEND" SOPHIA_MCP_LOCAL_PORT="$port"
mkdir -p "$HOME"
cleanup() { "$sophia" down >/dev/null 2>&1 || true; rm -rf "$work"; }
trap cleanup EXIT
step() { printf '\n$ %s\n' "$*"; }
fail() { echo "CHECK FAILED: $*" >&2; exit 1; }
check() { jq -e "$1" <<<"$2" >/dev/null || { echo "$2" >&2; fail "$1"; }; }
try() { set +e; out="$("$@" 2>"$work/err")"; code=$?; err="$(cat "$work/err")"; set -e; }

step "sophia up; sophia graph new notes"
"$sophia" up --json | jq -c '{started, port: .engine.port}'
"$sophia" graph new notes --title Notes --json | jq -c '{created}'

step "sophia doc ls   (no graph chosen yet)"
try "$sophia" doc ls; echo "$err"; echo "exit $code"
[ "$code" = 2 ] || fail "expected exit 2 with no graph chosen"
grep -q "notes" <<<"$err" || fail "the message should list the graphs"

step "sophia graph use notes"
"$sophia" graph use notes

step "printf '# Heron\\n\\nHerons fish at dawn.\\n' | sophia doc write d1 --title Heron"
out="$(printf '# Heron\n\nHerons fish at dawn.\n' | "$sophia" doc write d1 --title Heron --json)"; echo "$out"
check '.result == "created" and .graph == "notes"' "$out"
step "printf 'Herons fish at dusk.\\n' | sophia doc write d1   (again)"
out="$(printf '# Heron\n\nHerons fish at dusk.\n' | "$sophia" doc write d1 --json)"; echo "$out"
check '.result == "replaced"' "$out"

step "echo 'Later: an OSPREY overhead.' | sophia doc append d1"
echo 'Later: an OSPREY overhead.' | "$sophia" doc append d1

step "sophia doc read d1   (markdown on stdout, nothing else)"
"$sophia" doc read d1 | tee "$work/d1.md"
[ "$(head -1 "$work/d1.md")" = "# Heron" ] || fail "doc read stdout starts with something else"
grep -q "OSPREY" "$work/d1.md" || fail "the appended line is missing"

step "sophia doc read d1 | sophia doc write d2; diff <(doc read d1) <(doc read d2)"
"$sophia" doc read d1 | "$sophia" doc write d2 --title Copy
diff <("$sophia" doc read d1) <("$sophia" doc read d2) && echo "identical"

step "sophia doc ls"
"$sophia" doc ls

step "sophia find osprey; sophia find osprey --semantic --json"
"$sophia" find osprey
out="$("$sophia" find osprey --semantic --json 2>/dev/null)"; echo "$out" | jq -c '{semantic, hits: [.hits[].documentId]}'
check '(.hits | length) >= 2' "$out"

step "sophia query 'SELECT ?d ?t WHERE { GRAPH ?g { ?d dc:title ?t } }'"
"$sophia" query 'SELECT ?d ?t WHERE { GRAPH ?g { ?d <http://purl.org/dc/terms/title> ?t } } ORDER BY ?t'
out="$("$sophia" query 'SELECT ?d ?t WHERE { GRAPH ?g { ?d <http://purl.org/dc/terms/title> ?t } }' --json)"
check '.resultType == "solutions" and (.rows | length) >= 2' "$out"
step "sophia query 'SELECT ?s WHERE { ?s ?p ?o } LIMIT 3'   (no GRAPH clause)"
try "$sophia" query 'SELECT ?s WHERE { ?s ?p ?o } LIMIT 3'; echo "$out"; echo "stderr: $err"
grep -q "GRAPH ?g" <<<"$err" || fail "no hint on stderr"

step "binary and oversized input are refused"
try sh -c "printf 'a\\0b' | '$sophia' doc write bin"; echo "$err"; [ "$code" = 1 ] || fail "binary accepted"
try sh -c "head -c 9000000 /dev/zero | tr '\\0' a | '$sophia' doc write big"; echo "$err"; [ "$code" = 1 ] || fail "oversized accepted"

step "sophia doc read d1 | true   (a closed pipe)"
set +e; "$sophia" doc read d1 2>"$work/pipe" | true; c=${PIPESTATUS[0]}; set -e
echo "exit $c; stderr: $(cat "$work/pipe")"; [ "$c" = 0 ] || fail "closed pipe"

step "sophia doc rm d2 (no --yes), then --yes"
try "$sophia" doc rm d2; echo "$err"; [ "$code" = 2 ] || fail "rm without --yes"
"$sophia" doc rm d2 --yes

# ---- through a door -------------------------------------------------------
step "sophia door add here http://127.0.0.1:$port; editor token -> sophia login here; graph use notes --door here"
"$sophia" door add here "http://127.0.0.1:$port" >/dev/null
"$sophia" token new --label daily-editor --role editor --json | jq -r .token | "$sophia" login here
viewer="$("$sophia" token new --label daily-viewer --role viewer --json 2>/dev/null | jq -r .token)"
"$sophia" graph use notes --door here
"$sophia" door ls

step "editor through the door: doc write, append, read, find, query"
echo "A KINGFISHER at the weir." | "$sophia" doc write d3 --door here --title Kingfisher
echo "It dived twice." | "$sophia" doc append d3 --door here
"$sophia" doc read d3 --door here
"$sophia" find kingfisher --door here
out="$("$sophia" query 'SELECT (COUNT(DISTINCT ?d) AS ?n) WHERE { GRAPH ?g { ?d a <http://mnemosyne.dev/doc#TipTapDocument> } }' --door here --json)"
echo "documents by SPARQL: $(jq -r '.rows[0].n' <<<"$out")"

step "viewer through the door: reads (exit 0 where the engine lets viewers into MCP; exit 4 on an engine that does not)"
viewer_reads() { [ "$code" = 0 ] || { [ "$code" = 4 ] && grep -q "mcp.tools.call" <<<"$err"; } || fail "viewer read: exit $code: $err"; }
for v in "doc ls" "doc read d3" "find kingfisher" ; do
  try env SOPHIA_TOKEN="$viewer" "$sophia" $v --door here; echo "[$v] exit $code${err:+: $err}"; viewer_reads
done
try env SOPHIA_TOKEN="$viewer" "$sophia" query 'SELECT (COUNT(*) AS ?n) WHERE { GRAPH ?g { ?s ?p ?o } }' --door here
echo "[query] exit $code${err:+: $err}"; viewer_reads

step "viewer through the door: writes exit 4"
try sh -c "echo no | SOPHIA_TOKEN='$viewer' '$sophia' doc write d4 --door here"; echo "[doc write] exit $code: $err"; [ "$code" = 4 ] || fail "viewer write"
try sh -c "echo no | SOPHIA_TOKEN='$viewer' '$sophia' doc append d3 --door here"; echo "[doc append] exit $code: $err"; [ "$code" = 4 ] || fail "viewer append"
try env SOPHIA_TOKEN="$viewer" "$sophia" doc rm d3 --yes --door here; echo "[doc rm] exit $code: $err"; [ "$code" = 4 ] || fail "viewer rm"

step "sophia status; sophia down"
"$sophia" status | grep -E "^graph|^engine"
"$sophia" down >/dev/null && echo stopped

echo
echo "DAILY SESSION OK"
