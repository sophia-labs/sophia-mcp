#!/usr/bin/env bash
# Recovering notes the 0.1.4 engine wiped, scripted, in a throwaway HOME on a
# free port. Three notes are wiped with the 0.1.4 engine (as
# scripts/make-wiped-note.mjs does it); the third is then opened by the newer
# engine and its stuck create re-sent, so an engine that adopts identities
# repairs it (the text stays lost). Part 1 recovers the first with the 0.1.4
# engine itself as the door (a new `sophia` against an old engine), and shows
# why that does not last: one source_pull there wipes it again. Part 2
# recovers all three with the newer engine, through a named door, and checks
# a source_pull keeps them. For each:
#
#   doctor --wiped lists it -> doc history marks the wipe -> doc read --at
#   prints the lost text -> doc restore without --yes exits 2 -> with --yes
#   restores -> doc read shows it -> doctor --wiped is clean.
#
#   SOPHIA_TEST_OLD_GARDEND=<0.1.4 gardend> SOPHIA_TEST_GARDEND=<newer gardend> \
#     scripts/sophia-recovery-session.sh
#
# Needs: cargo, jq, node, python3. Stops every engine it starts.
set -euo pipefail

: "${SOPHIA_TEST_OLD_GARDEND:?set SOPHIA_TEST_OLD_GARDEND to the 0.1.4 gardend (the one that wipes)}"
: "${SOPHIA_TEST_GARDEND:?set SOPHIA_TEST_GARDEND to a newer gardend}"
repo="$(cd "$(dirname "$0")/.." && pwd)"
cargo build --quiet --manifest-path "$repo/Cargo.toml" --bins
target="$(cargo metadata --format-version 1 --no-deps --manifest-path "$repo/Cargo.toml" | jq -r .target_directory)"
sophia="$target/debug/sophia"

work="$(mktemp -d "${TMPDIR:-/tmp}/sophia-recovery-session.XXXXXX")"
port="$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')"
for v in SOPHIA_HOME SOPHIA_DOOR SOPHIA_TOKEN SOPHIA_GRAPH SOPHIA_MCP_PROFILE_DIR SOPHIA_MCP_BACKEND \
  SOPHIA_MCP_TOKEN GARDEN_PROFILE_DIR GARDEN_LOOPBACK_TOKEN XDG_DATA_HOME XDG_CONFIG_HOME; do unset "$v"; done
export HOME="$work/user" SOPHIA_MCP_NO_UPDATE_CHECK=1 NO_COLOR=1 SOPHIA_MCP_LOCAL_PORT="$port"
mkdir -p "$HOME"
cleanup() { "$sophia" down >/dev/null 2>&1 || true; rm -rf "$work"; }
trap cleanup EXIT

step() { printf '\n$ %s\n' "$*"; }
check() { if ! jq -e "$1" <<<"$2" >/dev/null; then echo "CHECK FAILED: $1" >&2; echo "$2" >&2; exit 1; fi; }
try() { set +e; out="$("$@")"; code=$?; set -e; }
expect() { if [ "$code" != "$1" ]; then echo "CHECK FAILED: exit $code, expected $1" >&2; echo "$out" >&2; exit 1; fi; }

lost1="Remember the milk and the eggs."
lost2="The plan: ask Ana about the boat on Friday."
lost3="Adopted, but the words were gone."
step "node scripts/make-wiped-note.mjs <0.1.4 gardend> ~/sophia --text ...   (twice, then once with --then <newer>)"
w1="$(node "$repo/scripts/make-wiped-note.mjs" "$SOPHIA_TEST_OLD_GARDEND" "$HOME/sophia" --text "$lost1")"; echo "$w1"
w2="$(node "$repo/scripts/make-wiped-note.mjs" "$SOPHIA_TEST_OLD_GARDEND" "$HOME/sophia" --text "$lost2")"; echo "$w2"
w3="$(node "$repo/scripts/make-wiped-note.mjs" "$SOPHIA_TEST_OLD_GARDEND" "$HOME/sophia" --text "$lost3" --then "$SOPHIA_TEST_GARDEND")"; echo "$w3"
for w in "$w1" "$w2" "$w3"; do check '.before != "" and .after == ""' "$w"; done
d1="$(jq -r .documentId <<<"$w1")"; d2="$(jq -r .documentId <<<"$w2")"; d3="$(jq -r .documentId <<<"$w3")"
if jq -e '.resent.adoptedIdentity.replaced' <<<"$w3" >/dev/null; then
  echo "(the newer engine repaired $d3's create by adopting the client's identity; content: $(jq -c .afterResend <<<"$w3"))"
else
  echo "(the newer engine did not adopt an identity for $d3: $(jq -c .resent <<<"$w3"))"
fi

wiped_ids() { local o; o="$("$sophia" doctor --wiped --graph garden "$@" --json)" || true; jq -c '[.wiped[].documentId] | sort' <<<"$o"; }
sorted() { printf '%s\n' "$@" | jq -R . | jq -sc 'sort'; }

recover() { # <doc> <lost text> [door args...]
  local doc="$1" lost="$2"; shift 2
  step sophia doctor --wiped --graph garden "$@"
  try "$sophia" doctor --wiped --graph garden "$@"; echo "$out"; expect 1
  [ -n "$out" ] || { echo "CHECK FAILED: doctor --wiped printed nothing on stdout" >&2; exit 1; }
  try "$sophia" doctor --wiped --graph garden "$@" --json
  check "any(.wiped[]; .documentId == \"$doc\")" "$out"
  snap="$(jq -r ".wiped[] | select(.documentId == \"$doc\") | .restoreFrom.snapshotId" <<<"$out")"

  step sophia doc history "$doc" --graph garden "$@"
  "$sophia" doc history "$doc" --graph garden "$@"
  out="$("$sophia" doc history "$doc" --graph garden "$@" --json)"
  check 'any(.snapshots[]; .wipe == true)' "$out"

  step sophia doc read "$doc" --at "$snap" --graph garden "$@"
  out="$("$sophia" doc read "$doc" --at "$snap" --graph garden "$@")"; echo "$out"
  [ "$out" = "$lost" ] || { echo "CHECK FAILED: the snapshot reads $out" >&2; exit 1; }

  step sophia doc restore "$doc" --at "$snap" --graph garden "$@"
  try "$sophia" doc restore "$doc" --at "$snap" --graph garden "$@"; echo "$out"; expect 2
  [ -n "$out" ] || { echo "CHECK FAILED: the preview is not on stdout" >&2; exit 1; }
  [ -z "$("$sophia" doc read "$doc" --graph garden "$@")" ] || { echo "CHECK FAILED: restore without --yes wrote" >&2; exit 1; }

  step sophia doc restore "$doc" --at "$snap" --graph garden "$@" --yes --json
  out="$("$sophia" doc restore "$doc" --at "$snap" --graph garden "$@" --yes --json)"; echo "$out"
  check '.applied == true and .replaces.chars == 0' "$out"

  step sophia doc read "$doc" --graph garden "$@"
  out="$("$sophia" doc read "$doc" --graph garden "$@")"; echo "$out"
  [ "$out" = "$lost" ] || { echo "CHECK FAILED: the restored document reads $out" >&2; exit 1; }
}

echo; echo "== 1. the 0.1.4 engine itself as the door (local)"
export SOPHIA_MCP_GARDEN_BIN="$SOPHIA_TEST_OLD_GARDEND"
"$sophia" up --json | jq -c '{started, engineVersion: .engine.engineVersion}'
step "sophia doctor --wiped --graph garden --json | jq '[.wiped[].documentId]'"
got="$(wiped_ids)"; echo "$got"
[ "$got" = "$(sorted "$d1" "$d2" "$d3")" ] || { echo "CHECK FAILED: expected all three" >&2; exit 1; }
recover "$d1" "$lost1"
step "sophia call source_pull '{\"graphId\":\"garden\"}' on 0.1.4, then sophia doc read $d1"
"$sophia" call source_pull '{"graphId":"garden"}' --json >/dev/null
out="$("$sophia" doc read "$d1" --graph garden)"; echo "[$out]"
# On a profile only 0.1.4 has opened, this pull wipes the note again (seen
# every time); here the newer engine opened the profile for the third note
# and repaired the stuck creates' state, and 0.1.4 has kept it each run.
if [ -z "$out" ]; then echo "(0.1.4 wiped it again on a pull: upgrade the engine first, then restore)"; else echo "(kept: the newer engine has already opened this profile)"; fi
"$sophia" down --json | jq -c '{stopped}'

echo; echo "== 2. the newer engine, through a door with an owner token"
export SOPHIA_MCP_GARDEN_BIN="$SOPHIA_TEST_GARDEND"
"$sophia" up --json | jq -c '{started, engineCommit: .engine.engineCommit}'
"$sophia" door add here "http://127.0.0.1:$port" --json | jq -c '{door}'
SOPHIA_TOKEN="$("$sophia" token new --label recovery --role owner --json | jq -r .token)"
export SOPHIA_TOKEN
step "sophia doctor --wiped --graph garden --door here --ledger --json | jq '.wiped[] | {documentId, signal}'"
try "$sophia" doctor --wiped --graph garden --door here --ledger --json; jq -c '.wiped[] | {documentId, signal}' <<<"$out"
if [ -z "$("$sophia" doc read "$d1" --graph garden --door here)" ]; then recover "$d1" "$lost1" --door here; fi
recover "$d2" "$lost2" --door here
recover "$d3" "$lost3" --door here

step "sophia call source_pull on the newer engine, then read all three"
"$sophia" call source_pull '{"graphId":"garden"}' --graph garden --door here --json >/dev/null
for pair in "$d1|$lost1" "$d2|$lost2" "$d3|$lost3"; do
  out="$("$sophia" doc read "${pair%%|*}" --graph garden --door here)"
  [ "$out" = "${pair#*|}" ] || { echo "CHECK FAILED: ${pair%%|*} reads [$out] after a pull" >&2; exit 1; }
  echo "${pair%%|*}: $out"
done

step sophia doctor --wiped --all-graphs --door here --ledger
try "$sophia" doctor --wiped --all-graphs --door here --ledger; echo "$out"; expect 0

step "a note emptied on purpose is not flagged"
printf 'Shopping: bread\n' | "$sophia" doc write on-purpose --graph garden --door here --json | jq -c '{result}'
sleep 2
printf '' | "$sophia" doc write on-purpose --graph garden --door here --json | jq -c '{result}'
try "$sophia" doctor --wiped --graph garden --door here --ledger --json; expect 0
check '(.wiped | length) == 0 and any(.emptiedNotFlagged[]; .documentId == "on-purpose")' "$out"
jq -r '.emptiedNotFlagged[0].signal' <<<"$out"

"$sophia" down --json | jq -c '{stopped}'
echo; echo "recovery session: every check passed"
