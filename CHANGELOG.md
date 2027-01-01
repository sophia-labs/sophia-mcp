# Changelog

## 0.7.1 (unreleased)

Against the cloud-4 front door (a hosted door on Cloudflare); nothing changes
for `--backend local`.

- **An agent label.** `--agent LABEL` / `SOPHIA_MCP_AGENT` is sent as
  `x-sophia-agent` on every request, local or remote, so that the writes,
  comments and history entries this agent makes say which agent made them. It is
  a claim: the server records it beside the user and connected app it knows, shows
  it as claimed, and never decides access by it. A call's own `agentLabel`
  argument wins. Several agents on one key each set their own.
- **A personal API key.** `--api-key` / `SOPHIA_API_KEY` (`sph_ak1_…`) is sent
  as `Authorization: Bearer <key>`. With a key and no backend named, the
  backend is `https://api.garden.sophia-labs.com`; with `--graph` and no
  `--owner`, the owner is read from the graph list. A key is refused together
  with `--token` or `--on-behalf-of`, and never calls `…/activate`, which the
  door does not allow keys on. If the control plane answers a key 403, the
  session goes on with the bound graph's tools (no `control_*`, no `graph_id`
  routing).
- **Lazy wake.** Starting sophia-mcp sends nothing to a hosted graph (the
  control plane is still probed). The first graph tool call wakes it, with a
  bounded retry on `503 graph_waking`. Control tools never wake it. The
  connect-time kick and the background wait are back behind `--warm`.
- **`tools/list` does not wake.** The cell catalogue is saved the last time the
  graph is awake (`~/.sophia-mcp/cache`, `--cache-dir`) and answers
  `tools/list` while the graph sleeps.
- **No poll of a remote graph.** `--mode-poll-ms` defaults to 0 for a remote
  backend (15000 for local, as before).
- **The `local-garden-lib` feature is gone.** Its only function answered "not
  implemented". A local engine is started as a process, as before.

## 0.7.0 — 2026-11-28

- **One engine per Sophia home.** `--backend local` no longer starts a
  private engine of its own. If an engine already serves the home (a
  `gardend serve` you started, another MCP client, the app), sophia-mcp
  attaches to it with the owner key from `<home>/selfhost-key.json`. If none
  does, it starts `gardend serve --profile <home> --port <port>` in the
  background and attaches; that engine keeps running after sophia-mcp exits.
  Without `--local-port` it gets port 7674 if nothing listens there, else an
  OS-assigned port.
  Two clients starting together end up on the same engine.
- **The discovery record is the engine's.** sophia-mcp no longer deletes
  `<home>/loopback.json` before starting (it used to, even while an engine
  was using it). A stale record is replaced by the next engine.
- **The home moved.** It is now `--profile-dir`, else `SOPHIA_HOME`, else the
  older `SOPHIA_MCP_PROFILE_DIR` / `GARDEN_PROFILE_DIR`, else `~/sophia` if it
  exists, else the engine's default profile if it exists, else the old
  default `~/.sophia-mcp/profile` if it exists, else `~/sophia`. Existing
  0.6 users therefore keep their data without setting anything.
  `sophia-mcp home [--json]` prints the home and the rule that chose it.
- **`--ephemeral`** keeps the old private engine for those who want it. It is
  now stopped with SIGTERM, a short wait, then a kill (it used to be killed
  outright, which orphaned the services it supervised), and it refuses a home
  an engine already serves.
- **New env names:** `SOPHIA_HOME`, `SOPHIA_DOOR` (for `--backend`) and
  `SOPHIA_TOKEN` (for `--token`). The older names still work; the new ones win.
- **`sophia`, a second binary** (version 0 of the verbs): `sophia up`, `down`,
  `status`, `call <tool> '<json>'`, `doctor`, `home`, and `sophia mcp` (which
  is exactly `sophia-mcp`). Every verb takes `--json`; exit codes are 0 done,
  1 failed, 2 usage. Release tarballs carry both binaries.
- **`sophia token new|ls|revoke`** (roles viewer/editor/owner = engine grants
  read-only/member/session-all; a viewer token cannot call MCP tools on
  today's engine, and `new` says so) and **`sophia connect claude`** (writes
  `./.mcp.json` with `sophia mcp`, `SOPHIA_HOME` and an editor token;
  `--print` for any harness). `--backend local` now attaches with
  `--token` / `SOPHIA_TOKEN` when one is given, instead of the owner key.
- **`sophia up`** fetches a verified engine release when no `gardend` is
  installed (`SOPHIA_ENGINE_URL`), withholds the key from the link unless
  stdout is a terminal or `--show-key` is given, and `--from garden.tar`
  fills a new home from a take-home archive.
- **`sophia down` checks the engine's identity** before signalling it: the
  port must answer `/health`, accept the home's key and report the record's
  start time (and, on Linux, the pid must hold `.lock`).
- **Trust roots.** HTTPS clients trust the system's certificate store (or
  `SSL_CERT_FILE` / `SSL_CERT_DIR`) as well as the compiled-in roots, so the
  self update, the engine fetch and remote backends work behind a
  TLS-inspecting proxy. Verification is never turned off.
- **`scripts/install.sh`**, **`sophia uninstall`** (fetched engines, logs and
  notes; `--purge --yes` also the home), **`sophia open`** and **`sophia
  logs`** (a detached engine now logs to sophia's data directory).
- An engine whose storage format differs from the home's is refused before
  it starts.
- `connect` keeps `.mcp.json` out of git and revokes the token of an entry
  it replaces.
- **Doors.** `sophia door add|ls|use|rm`, `sophia login|logout` (token from
  stdin or a file, kept in the OS keychain or an owner-only file),
  `--door` / `SOPHIA_DOOR` on `graph` and `call`, and `sophia graph
  ls|info|new`. A door that answers `/me/capabilities` is spoken to through
  its grammar (control plane, per-graph addresses); an older engine through
  `/mcp`. New exit codes: 3 not offered by this door, 4 refused by a role or
  a binding.
- `sophia call ... | head` no longer panics on a closed pipe.
- **The daily verbs**: `sophia graph use`, `doc ls|read|write|append|rm`,
  `find` and `query`, through any door, on the door's default graph or
  `--graph` / `SOPHIA_GRAPH`. The skill now opens with the daily loop.
- **`sophia graph export` / `graph import`, v0**: export writes the engine's
  own export (a TriG dump) untouched, atomically, with a sha256; import
  rebuilds a graph from it through the engine's tools (documents from their
  projected XML, the graph's own RDF), or sends an archive to
  `/graphs/import`; an existing graph is refused. History, restore points,
  folders, timestamps and artifact files do not travel. Not the planned
  checkpoint archive.
- **`sophia commands [--json]`** and **`sophia skill [--out <dir>]`**, from
  one built-in manifest that also supplies `--help`.
- Exit codes 3 and 4 come from a typed `UpstreamError` (HTTP status and
  JSON-RPC code) carried up from the remote layer, never from message text.
- `sophia mcp --backend <door> --graph <g>` takes the owner from the door's
  `/me/capabilities` when none is given or stored.
- `uninstall` also removes the update-check cache and the doors config and
  stored tokens.
- The resolver, the record reader and the liveness test live in a small new
  crate in this repository, `sophia-home` (serde and serde_json only). The
  record reader also reads `engineVersion`, `storageFormat` and
  `engineCommit` when a newer engine writes them.
- Releases build macOS on `macos-15` (`macos-14` runners were retired).

## 0.6.2 — 2026-10-12

- **Behind Cloudflare Access.** `--cf-access-client-id` /
  `--cf-access-client-secret` (env `CF_ACCESS_CLIENT_ID` /
  `CF_ACCESS_CLIENT_SECRET`) send an Access service token as
  `CF-Access-Client-Id` / `CF-Access-Client-Secret`, so sophia-mcp can reach a
  self-hosted Sophia behind a Cloudflare Tunnel and Access application directly
  (`--backend https://sophia.example.com/mcp`). See README *Behind Cloudflare
  Access*.
- **Extra request headers.** `--header 'Name: value'` (repeatable) and
  `SOPHIA_MCP_HEADERS` (one per line, or `;`-separated). Like the Access pair,
  they go on every request to the remote `--backend` and nowhere else: never a
  `--sub`, never a redirect (none are followed), and never plain `http://` to a
  non-loopback host without `--allow-insecure-http`. Values are never logged.
  Headers sophia-mcp sets itself (`Authorization`, `Origin`,
  `x-pn-on-behalf-of`, `X-User-ID`), framing headers and duplicate names are
  refused. Ignored for `--backend local`.
- **Access refusals are named.** A redirect to Access's login page, a non-JSON
  401/403 from the Cloudflare edge, or an HTML page where JSON was expected now
  fails with an error that says Cloudflare Access refused and what to check,
  instead of a JSON parse error. Sophia's own JSON 401/403 and a proxy's HTML
  5xx keep their previous handling; a Cloudflare bot challenge is named as such.
- `--help` no longer prints the values of `SOPHIA_MCP_TOKEN`,
  `SOPHIA_MCP_SUB_TOKENS` or `CF_ACCESS_CLIENT_SECRET` when they are set.

## 0.6.1 — 2026-09-23

- **Per-sub acting identity.** `--sub-on-behalf-of <prefix>=<subject>`
  (env `SOPHIA_MCP_SUB_ON_BEHALF_OF`) sends `x-pn-on-behalf-of` to that one
  sub-MCP, alongside its own `--sub-token`. It is refused without a matching
  `--sub` and bearer, and the primary backend's acting user is never reused
  for a sub. This is what mounts Sirin's hosted notebook MCP
  (`/o/{owner}/g/{graph}/notebooks/mcp`) as `notebooks_*` tools; graph-defined
  modes filter those names like any other tool.

## 0.6.0 — 2026-09-23

- **Declare your agent over MCP.** Every graph-bound session exposes
  `sophia_agent_declare { agentId }`, `sophia_agent_status` and
  `sophia_agent_clear`. Undeclared sessions keep the full catalogue. Declaring
  selects the agent's default mode (or controls only), adds the
  `sophia_mode_*` tools and sends `notifications/tools/list_changed`;
  clearing restores the full catalogue. `--agent-id` is now an optional
  startup preset.
- **Live mode definitions.** Replaces 0.4.0's pin-at-start/fail-closed-on-edit:
  the agent's modes are re-read before `tools/list`/`tools/call` (TTL
  `--mode-cache-ttl-ms`, default 3 s) and polled in the background
  (`--mode-poll-ms`, default 15 s). Edits and new modes apply without a
  restart and emit `list_changed`; a revoked active mode falls back to the
  default with a notice on the next call; an unreadable graph fails calls
  closed with a retryable error while controls stay available.
- The stdio server now writes backend-initiated notifications between
  responses (stdout stays pure JSON-RPC).
- A declared agent is a claim by the caller; binding agent identity to
  credentials is future work (see README *MCP modes*).

## 0.5.0 — 2026-09-23

- **Self-update.** `sophia-mcp update` replaces the running binary with the
  newest GitHub Release after verifying its tarball against the release's
  `SHA256SUMS` and proving the new binary runs (`--version`). `sophia-mcp
  update --check` only reports. `SOPHIA_MCP_UPDATE_URL` points at a fork or
  mirror.
- **Startup update check.** At most once a day (stamp under the user cache
  dir), non-blocking, and on **stderr only** — stdout stays the MCP JSON-RPC
  channel. Disabled by `SOPHIA_MCP_NO_UPDATE_CHECK=1` and whenever `CI` is set.
- **Release pipeline.** A `v*` tag builds linux x86_64/aarch64 and macOS
  aarch64/x86_64 tarballs and publishes them with `SHA256SUMS` and
  `release.json` on a GitHub Release.

## 0.4.0 and earlier

See the git history.
