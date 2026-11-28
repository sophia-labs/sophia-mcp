#!/usr/bin/env bash
# Local chat, end to end with the real pieces, in a throwaway HOME whose
# profile path is well over 100 bytes, on free ports:
#
#   sophia grapevine setup (no consent: exit 2, nothing changed)
#   sophia grapevine setup --allow-grapevine --client-port <free>
#   a message mentioning the Agent, answered in its thread
#   sophia grapevine status; sophia grapevine off; nothing left running
#
#   SOPHIA_TEST_GARDEND=<gardend copy> SOPHIA_TEST_TUWUNEL=<tuwunel> \
#   SOPHIA_TEST_GRAPEVINE=<grapevine checkout, with its uv .venv> \
#   [SOPHIA_TEST_COMPUTE=<a release's services/choreograph>] scripts/sophia-grapevine-session.sh
#
# The services are laid out as Grapevine's scripts/local_chat_run.py does
# (no release carries them yet). Needs: cargo, jq, python3. Stops everything.
set -euo pipefail

: "${SOPHIA_TEST_GARDEND:?set SOPHIA_TEST_GARDEND to a gardend (a copy)}"
: "${SOPHIA_TEST_TUWUNEL:?set SOPHIA_TEST_TUWUNEL to the tuwunel binary}"
: "${SOPHIA_TEST_GRAPEVINE:?set SOPHIA_TEST_GRAPEVINE to a grapevine checkout}"
repo="$(cd "$(dirname "$0")/.." && pwd)"
cargo build --quiet --manifest-path "$repo/Cargo.toml" --bins
target="$(cargo metadata --format-version 1 --no-deps --manifest-path "$repo/Cargo.toml" | jq -r .target_directory)"
sophia="$target/debug/sophia"
py="$SOPHIA_TEST_GRAPEVINE/.venv/bin/python"

work="$(mktemp -d "${TMPDIR:-/tmp}/sophia-grapevine-session.XXXXXX")"
free() { python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])'; }
services="$work/services"
for s in matrix grapevine; do
  mkdir -p "$services/$s/bin"
  cp "$SOPHIA_TEST_GRAPEVINE/services/$s/service.json" "$services/$s/"
done
for f in "$services/matrix/bin/grapevine" "$services/grapevine/bin/grapevine"; do
  printf '#!/bin/sh\nexec "%s" -m grapevine.cli "$@"\n' "$py" > "$f"; chmod 700 "$f"
done
ln -s "$SOPHIA_TEST_TUWUNEL" "$services/matrix/bin/tuwunel"
if [ -n "${SOPHIA_TEST_COMPUTE:-}" ]; then ln -s "$SOPHIA_TEST_COMPUTE" "$services/choreograph"; fi

for v in SOPHIA_HOME SOPHIA_DOOR SOPHIA_TOKEN SOPHIA_GRAPH SOPHIA_MCP_PROFILE_DIR SOPHIA_MCP_BACKEND \
  SOPHIA_MCP_TOKEN GARDEN_PROFILE_DIR GARDEN_LOOPBACK_TOKEN XDG_DATA_HOME XDG_CONFIG_HOME; do unset "$v"; done
export HOME="$work/a-folder-name-long-enough-that-the-chat-socket-path-would-not-fit/inside-the-profile"
export SOPHIA_MCP_NO_UPDATE_CHECK=1 NO_COLOR=1 SOPHIA_MCP_GARDEN_BIN="$SOPHIA_TEST_GARDEND"
export SOPHIA_MCP_LOCAL_PORT="$(free)" GARDEN_SERVICES_DIR="$services"
mkdir -p "$HOME"
cleanup() { "$sophia" grapevine off >/dev/null 2>&1 || true; "$sophia" down >/dev/null 2>&1 || true; rm -rf "$work"; }
trap cleanup EXIT
step() { printf '\n$ %s\n' "$*"; }
fail() { echo "CHECK FAILED: $*" >&2; exit 1; }
try() { set +e; out="$("$@" </dev/null)"; code=$?; set -e; }
echo "(the profile's matrix folder path is $(printf %s "$HOME/sophia/services/matrix" | wc -c) bytes)"

step sophia grapevine setup "(no consent given, not a terminal)"
try "$sophia" grapevine setup; echo "$out"; [ "$code" = 2 ] || fail "exit $code"
[ ! -e "$HOME/sophia/services" ] || fail "something was changed before consent"

port="$(free)"
step sophia grapevine setup --allow-grapevine --client-port "<free port>"
try "$sophia" grapevine setup --allow-grapevine --client-port "$port"; echo "$out"; [ "$code" = 0 ] || fail "exit $code"
grep -q "fixed forever" <<<"$out" || fail "the server name was not said to be permanent"
grep -q '"grant":"grapevine"' "$HOME/sophia/services/grapevine.grant.json" || fail "no grant"
pw="$(jq -r .password "$HOME/sophia/services/matrix/owner.json")"
if grep -qF -- "$pw" <<<"$out"; then fail "the owner's password was printed"; fi; unset pw

step "python3 scripts/matrix-ask.py <profile> http://127.0.0.1:<port> 'is the fence holding?'"
reply="$(python3 -I "$repo/scripts/matrix-ask.py" "$HOME/sophia" "http://127.0.0.1:$port" "is the fence holding?")" || fail "no reply: $reply"
echo "$reply" | jq -c '{agent, reply}'

step sophia grapevine status
try "$sophia" grapevine status; echo "$out"; [ "$code" = 0 ] || fail "exit $code"
try "$sophia" grapevine status --json
jq -e '[.services[] | select(.service != "choreograph") | .state] == ["running","running"] and .localOnly == true and (.room | startswith("!"))' <<<"$out" >/dev/null || fail "status: $out"

step sophia grapevine off
try "$sophia" grapevine off; echo "$out"; [ "$code" = 0 ] || fail "exit $code"
[ ! -e "$HOME/sophia/services/grapevine.grant.json" ] || fail "the grant was not withdrawn"
"$sophia" down --json | jq -c '{stopped}'
sleep 1
left="$(pgrep -af "$work" || true)"; [ -z "$left" ] || fail "still running: $left"
echo; echo "grapevine session: every check passed"
