#!/usr/bin/env bash
# `sophia graph backup` while the engine runs, scripted, in a throwaway HOME
# on free ports: a writer keeps writing during the backup; the archive is
# restored into a second home, where every note it holds reads back, the
# restore point is there and a write lands. The archive must name no path
# of the source machine, and the engine's temporary copy must be gone.
#
#   SOPHIA_TEST_GARDEND=<gardend with backup_graph> scripts/sophia-backup-session.sh
#
# Needs: cargo, jq, python3. Stops every engine it starts.
set -euo pipefail

: "${SOPHIA_TEST_GARDEND:?set SOPHIA_TEST_GARDEND to a gardend whose control plane offers backup_graph}"
repo="$(cd "$(dirname "$0")/.." && pwd)"
cargo build --quiet --manifest-path "$repo/Cargo.toml" --bins
target="$(cargo metadata --format-version 1 --no-deps --manifest-path "$repo/Cargo.toml" | jq -r .target_directory)"
sophia="$target/debug/sophia"

work="$(mktemp -d "${TMPDIR:-/tmp}/sophia-backup-session.XXXXXX")"
free() { python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])'; }
for v in SOPHIA_HOME SOPHIA_DOOR SOPHIA_TOKEN SOPHIA_GRAPH SOPHIA_MCP_PROFILE_DIR SOPHIA_MCP_BACKEND \
  SOPHIA_MCP_TOKEN GARDEN_PROFILE_DIR GARDEN_LOOPBACK_TOKEN XDG_DATA_HOME XDG_CONFIG_HOME; do unset "$v"; done
export SOPHIA_MCP_NO_UPDATE_CHECK=1 NO_COLOR=1 SOPHIA_MCP_GARDEN_BIN="$SOPHIA_TEST_GARDEND"
a="$work/a"; b="$work/b"; out="$work/out"; mkdir -p "$a" "$b" "$out"
pa="$(free)"; pb="$(free)"
A() { HOME="$a" SOPHIA_MCP_LOCAL_PORT="$pa" "$sophia" "$@"; }
B() { HOME="$b" SOPHIA_MCP_LOCAL_PORT="$pb" "$sophia" "$@"; }
cleanup() { A down >/dev/null 2>&1 || true; B down >/dev/null 2>&1 || true; rm -rf "$work"; }
trap cleanup EXIT
step() { printf '\n$ %s\n' "$*"; }
fail() { echo "CHECK FAILED: $*" >&2; exit 1; }

step "sophia up; graph new trip; 20 notes; a restore point"
A up --json | jq -c '{started}'
A graph new trip --json | jq -c '{created}'
for i in $(seq -w 0 19); do echo "Note $i." | A doc write "n0$i" --graph trip >/dev/null; done
A call create_restore_point '{"graphId":"trip","label":"before"}' --json | jq -c '.structuredContent | {label}'

step "a writer writes n020..n059 while: sophia graph backup trip --out out/trip.tar.gz --json"
( for i in $(seq 20 59); do echo "Note $i." | A doc write "n0$i" --graph trip >/dev/null; done ) &
writer=$!
sleep 0.3
res="$(A graph backup trip --out "$out/trip.tar.gz" --json)"; echo "$res" | jq -c '{files, bytes, sha256, via}'
wait "$writer"
jq -e '.via.copy | contains("backup_graph")' <<<"$res" >/dev/null || fail "the backup did not come from the running engine"
[ "$(jq -r .sha256 <<<"$res")" = "$(sha256sum "$out/trip.tar.gz" | cut -d' ' -f1)" ] || fail "sha256 differs"
[ "$(ls -A "$out")" = "trip.tar.gz" ] || fail "something besides the archive was left: $(ls -A "$out")"
if tar xzOf "$out/trip.tar.gz" | grep -a -q -e "$a" -e "$work"; then fail "the archive names the source home"; fi
docs="$(tar tzf "$out/trip.tar.gz" | sed -n 's#^trip/documents/\([^/]*\)/document.json$#\1#p' | sort)"
n="$(wc -l <<<"$docs")"; echo "the archive holds $n notes, the writer had written 20 + some of 40"
[ "$docs" = "$(for i in $(seq 0 $((n - 1))); do printf 'n%03d\n' "$i"; done)" ] || fail "not one point in time: $docs"
A down --json | jq -c '{stopped}'

step "a second home: sophia graph restore out/trip.tar.gz; up; every note, the restore point, a write"
B up --json >/dev/null; B down --json >/dev/null
B graph restore "$out/trip.tar.gz" --json | jq -c '{graph, files}'
B up --json | jq -c '{started}'
for d in $docs; do
  got="$(B doc read "$d" --graph trip)"; [ "$got" = "Note ${d#n0}." ] || fail "$d reads [$got]"
done
echo "all $n notes read back"
B call list_restore_points '{"graphId":"trip"}' --json | jq -e '[.structuredContent.restorePoints[].label] | index("before")' >/dev/null || fail "no restore point"
echo "restore point: before"
echo "Written in the second home." | B doc write fresh --graph trip --json | jq -c '{result}'
[ "$(B doc read fresh --graph trip)" = "Written in the second home." ] || fail "the write did not land"
B down --json | jq -c '{stopped}'
echo; echo "backup session: every check passed"
