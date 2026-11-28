#!/usr/bin/env bash
# Graphs that travel, v0: `sophia graph export` and `sophia graph import` on
# the engine's own routes, between two separate homes (two engines, own
# ports). Prints what each step did and what the trip keeps or loses, by
# trying it.
#
#   SOPHIA_TEST_GARDEND=/path/to/gardend [SOPHIA_TEST_ARCHIVE=/path/to/graph.tar.gz] \
#     scripts/sophia-travel-session.sh
#
# SOPHIA_TEST_ARCHIVE (optional): a "mnemosyne-graph-export" .tar.gz (the
# format the engine's /graphs/import reads, e.g. its onboarding archive) to
# show the archive import path too.
#
# Needs: cargo, jq, python3, sha256sum. Stops both engines at the end.
set -euo pipefail

: "${SOPHIA_TEST_GARDEND:?set SOPHIA_TEST_GARDEND to a gardend binary with the serve verb}"
repo="$(cd "$(dirname "$0")/.." && pwd)"
cargo build --quiet --manifest-path "$repo/Cargo.toml" --bins
target="$(cargo metadata --format-version 1 --no-deps --manifest-path "$repo/Cargo.toml" | jq -r .target_directory)"
sophia="$target/debug/sophia"

work="$(mktemp -d "${TMPDIR:-/tmp}/sophia-travel.XXXXXX")"
freeport() { python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])'; }
for v in SOPHIA_HOME SOPHIA_DOOR SOPHIA_TOKEN SOPHIA_MCP_PROFILE_DIR SOPHIA_MCP_BACKEND \
  SOPHIA_MCP_TOKEN GARDEN_PROFILE_DIR GARDEN_LOOPBACK_TOKEN XDG_DATA_HOME XDG_CONFIG_HOME; do unset "$v"; done
export SOPHIA_MCP_NO_UPDATE_CHECK=1 NO_COLOR=1 SOPHIA_MCP_GARDEN_BIN="$SOPHIA_TEST_GARDEND"
mkdir -p "$work/A" "$work/B"
pa="$(freeport)"; pb="$(freeport)"
A() { HOME="$work/A" SOPHIA_MCP_LOCAL_PORT="$pa" "$sophia" "$@"; }
B() { HOME="$work/B" SOPHIA_MCP_LOCAL_PORT="$pb" "$sophia" "$@"; }
cleanup() { A down >/dev/null 2>&1 || true; B down >/dev/null 2>&1 || true; rm -rf "$work"; }
trap cleanup EXIT
step() { printf '\n$ %s\n' "$*"; }
check() { if ! jq -e "$1" <<<"$2" >/dev/null; then echo "CHECK FAILED: $1" >&2; echo "$2" >&2; exit 1; fi; }
try() { set +e; out="$("$@")"; code=$?; set -e; }
count='SELECT (COUNT(*) AS ?n) WHERE { GRAPH ?g { ?s <http://example.org/knows> ?o } }'

step "A: sophia up; graph new trip; two documents; three triples"
A up --json | jq -c '{started, port: .engine.port}'
A graph new trip --title Trip --json | jq -c '{created, via}'
A call write_document --graph trip '{"document_id":"d1","title":"One","content":"First document ALPHA-1.","format":"markdown"}' --json | jq -c '.structuredContent.success'
A call write_document --graph trip '{"document_id":"d2","title":"Two","content":"Second document BETA-2.","format":"markdown"}' --json | jq -c '.structuredContent.success'
A call rdf_load --graph trip '{"format":"turtle","data":"@prefix ex: <http://example.org/> . ex:a ex:knows ex:b . ex:b ex:knows ex:c . ex:c ex:knows ex:a ."}' --json | jq -c '.structuredContent'
out="$(A call sparql_query --graph trip "$(jq -nc --arg q "$count" '{query:$q}')" --json)"
echo "A count: $(jq -r '.structuredContent.rows[0].n' <<<"$out")"

step "A: sophia graph export trip --out trip.trig --json"
out="$(A graph export trip --out "$work/trip.trig" --json)"; echo "$out" | jq -c 'del(.path)'
check '.format == "TriG" and .bytes > 0' "$out"
printed="$(jq -r .sha256 <<<"$out")"
actual="$(sha256sum "$work/trip.trig" | cut -d' ' -f1)"
echo "printed sha256: $printed"
echo "sha256sum:      $actual"
[ "$printed" = "$actual" ] || { echo "CHECK FAILED: sha256" >&2; exit 1; }
echo "named graphs in the export:"; grep -oE '^<urn:mnemosyne:local:graph:[^>]+>' "$work/trip.trig" | sed 's/^/  /'
echo "document text in it: $(grep -c 'ALPHA-1\|BETA-2' "$work/trip.trig") lines; machine paths of home A in it: $(grep -c "$work/A" "$work/trip.trig") lines"

step "B (a second, separate home): sophia up; sophia graph import trip.trig --json"
B up --json | jq -c '{started, port: .engine.port}'
try B graph import "$work/trip.trig" --json; echo "$out"; echo "exit $code"
import_ok=$code
if [ "$import_ok" = 0 ]; then
  out="$(B call read_document --graph trip '{"document_id":"d1","format":"markdown"}' --json)"; echo "d1: $(jq -c .structuredContent.content <<<"$out")"
  out="$(B call read_document --graph trip '{"document_id":"d2","format":"markdown"}' --json)"; echo "d2: $(jq -c .structuredContent.content <<<"$out")"
  out="$(B call sparql_query --graph trip "$(jq -nc --arg q "$count" '{query:$q}')" --json)"; echo "B count: $(jq -r '.structuredContent.rows[0].n' <<<"$out")"
  step "B: import again (refused)"
  try B graph import "$work/trip.trig" --json; echo "$out"; echo "exit $code"
  [ "$code" = 1 ] || { echo "CHECK FAILED: a second import must be refused" >&2; exit 1; }
else
  echo "(the engine does not import its own export; B has no graph trip:)"
  B graph ls --json | jq -c '[.graphs[].graphId]'
fi

if [ -n "${SOPHIA_TEST_ARCHIVE:-}" ]; then
  cp "$SOPHIA_TEST_ARCHIVE" "$work/archive.tar.gz"
  step "B: sophia graph import <archive.tar.gz> --as carried --json   (the engine's archive format)"
  try B graph import "$work/archive.tar.gz" --as carried --json; echo "$out"; echo "exit $code"
  B graph ls --json | jq -c '[.graphs[].graphId]'
  docs="$(B call list_documents --graph carried '{}' --json 2>/dev/null || true)"
  ids="$(jq -r '[.. | objects | (.document_id? // .documentId?) | strings] | unique | join(" ")' <<<"$docs" 2>/dev/null || true)"
  first="faqs"; case " $ids " in *" faqs "*) ;; *) first="${ids%% *}" ;; esac
  echo "documents listed: $(wc -w <<<"$ids"); reading: ${first:-none}"
  if [ -n "$first" ]; then
    out="$(B call read_document --graph carried "$(jq -nc --arg d "$first" '{document_id:$d, format:"markdown"}')" --json)"
    echo "read back: $(jq -c '.structuredContent.content[0:60]' <<<"$out")"
  fi
  out="$(B call sparql_query --graph carried '{"query":"SELECT (COUNT(*) AS ?n) WHERE { GRAPH ?g { ?s ?p ?o } }"}' --json)"
  echo "quads in carried: $(jq -r '.structuredContent.rows[0].n' <<<"$out")"
  step "B: the same archive again, --as carried (refused: the graph exists)"
  try B graph import "$work/archive.tar.gz" --as carried --json; echo "$out"; echo "exit $code"
  [ "$code" = 1 ] || { echo "CHECK FAILED: a second import must be refused" >&2; exit 1; }
fi

step "down"
A down --json | jq -c '{stopped}'
B down --json | jq -c '{stopped}'
echo
echo "TRAVEL SESSION DONE (export->import of the engine's own export: $([ "$import_ok" = 0 ] && echo works || echo refused by the engine))"
