#!/usr/bin/env bash
# The real engine fetch, end to end, from nothing: a throwaway HOME, a PATH
# with no gardend, the default SOPHIA_ENGINE_URL (the engine repo's GitHub
# releases). `sophia up` downloads the released engine, verifies it against
# SHA256SUMS, installs it under the engines directory, starts it and
# attaches; then a graph is created, `status` read, the UI root fetched, and
# the engine stopped. Prints the wall-clock time from nothing to the first
# graph. Downloads the public release archive once (~60 MB). Not part of
# `cargo test`.
#
#   scripts/real-fetch-check.sh
#
# Needs: cargo, jq, curl, python3 (a free port).
set -euo pipefail

repo="$(cd "$(dirname "$0")/.." && pwd)"
cargo build --quiet --manifest-path "$repo/Cargo.toml" --bins
target="$(cargo metadata --format-version 1 --no-deps --manifest-path "$repo/Cargo.toml" | jq -r .target_directory)"
sophia="$target/debug/sophia"

work="$(mktemp -d "${TMPDIR:-/tmp}/sophia-real-fetch.XXXXXX")"
port="$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')"
for v in SOPHIA_HOME SOPHIA_ENGINE_URL SOPHIA_MCP_GARDEN_BIN SOPHIA_MCP_PROFILE_DIR GARDEN_PROFILE_DIR XDG_DATA_HOME; do
  unset "$v"
done
export HOME="$work/user" SOPHIA_MCP_NO_UPDATE_CHECK=1 NO_COLOR=1 SOPHIA_MCP_LOG=info
mkdir -p "$HOME"
cd "$HOME"
PATH_NO_GARDEND="/usr/bin:/bin"
if PATH="$PATH_NO_GARDEND" command -v gardend >/dev/null; then
  echo "a gardend is on $PATH_NO_GARDEND; this check needs a machine without one" >&2
  exit 1
fi
run() { PATH="$PATH_NO_GARDEND" "$sophia" "$@"; }
cleanup() { run down >/dev/null 2>&1 || true; rm -rf "$work"; }
trap cleanup EXIT
check() { if ! jq -e "$1" <<<"$2" >/dev/null; then echo "CHECK FAILED: $1" >&2; exit 1; fi; }
now() { python3 -c 'import time; print(time.time())'; }

t0="$(now)"
echo "\$ sophia up --json   (no gardend anywhere; default SOPHIA_ENGINE_URL)"
out="$(run up --json --local-port "$port" --local-health-timeout 120 2>"$work/up.stderr")"
t_up="$(now)"
echo "$out"
grep -E "fetching|verified" "$work/up.stderr" | sed 's/\x1b\[[0-9;]*m//g' || true
check '.fetchedEngine.downloaded == true and .started == true and .keyWithheld == true' "$out"
asset="$(jq -r .fetchedEngine.asset <<<"$out")"
version="$(jq -r .fetchedEngine.version <<<"$out")"
installed="$(jq -r .fetchedEngine.path <<<"$out")"
[ "$installed" = "$HOME/.local/share/sophia-cli/engines/$version/gardend" ] || { echo "CHECK FAILED: installed at $installed" >&2; exit 1; }

echo
echo "\$ (independent check: the release's SHA256SUMS line for $asset)"
sums="$(curl -fsSL "https://github.com/sophia-labs/gardend/releases/download/v$version/SHA256SUMS")"
want="$(awk -v f="$asset" '$2 == f {print $1}' <<<"$sums")"
have="$(jq -r .fetchedEngine.sha256 <<<"$out")"
echo "SHA256SUMS: $want"
echo "verified:   $have"
[ -n "$want" ] && [ "$want" = "$have" ] || { echo "CHECK FAILED: checksum" >&2; exit 1; }

echo
echo "\$ sophia call create_graph '{\"graph_id\":\"first\",\"title\":\"First\"}'"
out="$(run call create_graph '{"graph_id":"first","title":"First"}')"
t_graph="$(now)"
echo "$out"
check '.graph_id == "first"' "$out"

echo
echo "\$ sophia status --json"
out="$(run status --json)"; echo "$out"
check ".live == true and .graphs == 1 and .engine.port == $port" "$out"

echo
echo "\$ curl http://127.0.0.1:$port/   (the release archive's ui/)"
code="$(curl -s -o "$work/index.html" -w '%{http_code}' "http://127.0.0.1:$port/")"
echo "HTTP $code, $(wc -c <"$work/index.html") bytes, $(grep -o '<title>[^<]*</title>' "$work/index.html" || echo 'no title')"
[ "$code" = 200 ] || { echo "CHECK FAILED: UI root $code" >&2; exit 1; }
ls "$(dirname "$installed")"

echo
echo "\$ sophia down --json"
out="$(run down --json)"; echo "$out"
check '.stopped == true' "$out"

python3 -c "print(f'\nTIMING: nothing -> engine up {float(\"$t_up\")-float(\"$t0\"):.1f} s; nothing -> first graph {float(\"$t_graph\")-float(\"$t0\"):.1f} s')"
echo "REAL FETCH OK"
