# sophia-mcp

[![CI](https://github.com/sophia-labs/sophia-mcp/actions/workflows/ci.yml/badge.svg)](https://github.com/sophia-labs/sophia-mcp/actions/workflows/ci.yml)

A tiny **stdio MCP server** that lets Claude Code (and any other MCP client) talk
to a **Mnemosyne / garden** knowledge-graph backend.

`sophia-mcp` is a **proxy**. It forwards `initialize`, `tools/list`, and
`tools/call` to a backend, and the backend's tools are **autopopulated**.
Garden owns the graph tools; sophia-mcp owns identity, graph routing, and its
optional process-local mode controls.

There are two backends, sharing the exact same proxy core:

| Backend | What it is | When |
|---|---|---|
| **LOCAL** (default) | sophia-mcp **starts** a headless garden on your machine and proxies to its loopback. Near-zero config. | Out-of-the-box. Just run `sophia-mcp`. |
| **REMOTE `<url>`** | sophia-mcp discovers and activates an authorized platform-next cell at `/o/{owner}/g/{id}/mcp` — plus the gateway's control-plane tools and `graph_id` routing to your other graphs (see *Multi-graph*) — or connects to an explicit Garden loopback `/mcp`. | You already have a hosted/shared graph. |

The only difference between them is whether sophia-mcp *starts* the backend or just
*connects* to it.

---

## Install / build

```bash
cargo build --release
# binary at ./target/release/sophia-mcp
```

Requires a recent stable Rust (edition 2021, rustc ≥ 1.85).

Prebuilt binaries (linux x86_64/aarch64, macOS aarch64/x86_64) are attached to
each [GitHub Release](https://github.com/sophia-labs/sophia-mcp/releases), with
a `SHA256SUMS` file:

```bash
curl -fsSLO https://github.com/sophia-labs/sophia-mcp/releases/latest/download/sophia-mcp-vX.Y.Z-aarch64-apple-darwin.tar.gz
```

## The `sophia` command

The same package builds a second binary, `sophia`, for a person (not an
agent) to run their Sophia. `sophia mcp` is exactly `sophia-mcp`, with the
same flags; `sophia-mcp` keeps working unchanged.

```bash
sophia graph use notes        # the default graph for this door
sophia find heron             # search document text (lexical; --semantic adds the index)
sophia doc read d1            # the document, markdown, on stdout
sophia doc write d1 < d1.md   # create or replace (stdin or --file); doc append, doc ls, doc rm --yes
sophia query 'SELECT ?d ?t WHERE { GRAPH ?g { ?d <http://purl.org/dc/terms/title> ?t } }'
sophia up          # attach to (or start) the home's engine; print the browser link
sophia up --from garden.tar   # fill a NEW home from a take-home archive first
sophia status      # home, engine pid/port/version, number of graphs
sophia call list_graphs '{}'                         # one MCP tool call
sophia call create_graph '{"graph_id":"notes","title":"Notes"}'
sophia down        # stop the engine serving this home (SIGTERM, up to 20 s)
sophia doctor      # problems, each with a one-line fix
sophia token new --label laptop --role editor   # viewer | editor | owner
sophia token ls ; sophia token revoke <id>
sophia connect claude         # token + ./.mcp.json for Claude Code
sophia connect <other> --print   # the same JSON for any other harness
sophia open        # open the link in a browser (prints it when there is no display)
sophia logs        # the tail of the engine's log
sophia uninstall   # remove fetched engines and logs; --purge --yes also the home
sophia door add work https://sophia.example.com   # a door: a name for an address
sophia login work < token.txt                     # its token (stdin or --token-file)
sophia graph ls --door work ; sophia graph new notes --title Notes
sophia call read_document --door work --graph notes '{"document_id":"d1"}'
sophia graph export notes --out notes.trig   # v0: the engine's own export, untouched
sophia graph import notes.tar.gz --as notes  # v0: the engine's own import routes
sophia commands --json        # every verb: the sophia.commands/1 manifest
sophia skill --out ./skills/sophia   # a SKILL.md for agents, from that manifest
sophia home        # which home, and why
sophia mcp         # serve MCP over stdio for an agent
```

Every verb takes `--json` (one JSON object on stdout) and `--profile-dir`.
Exit codes: 0 done, 1 failed (a tool error, an error-level doctor finding, an
engine that would not stop), 2 usage. `down` only signals the pid in a live
discovery record, and on Linux only when that process holds the home's
`.lock`. `scripts/sophia-session.sh` runs a whole session against a real
engine (`SOPHIA_TEST_GARDEND=/path/to/gardend`).

**The key.** The browser link carries the home's owner key, so `sophia up`
prints it whole only to a terminal or with `--show-key`; otherwise the link
comes without it (`--json`: `"keyWithheld": true`). `status` and `call`
never print a key.

**No engine installed?** `sophia up` then fetches the newest engine release
(`SOPHIA_ENGINE_URL`, default the engine repo's GitHub releases): it reads
`release.json`, checks the archive against `SHA256SUMS` before unpacking
(a mismatch is refused), and installs it with its `ui/` and `services/` under
`~/.local/share/sophia-cli/engines/<version>/` (macOS: `~/Library/Application
Support/sophia-cli/engines`), outside every home. Later runs use it.

**The commands manifest.** One list inside the binary describes every verb
(path, summary, hosts, `--json`, exit codes, the conformance checks that
prove it, an example). `--help` lines come from it (a verb no check
exercises says `(unproven)`), `sophia commands --json` prints it as
`sophia.commands/1`, and `sophia skill` writes an agent skill from it. A test
fails if clap's verbs and the manifest disagree, or if a proof id names a
check that does not exist in `conformance/`.

**The daily verbs** work through any door and on one graph: `--graph`,
else `SOPHIA_GRAPH`, else the door's default from `sophia graph use` (shown
by `status` and `door ls`). With none, they exit 2 and list the door's
graphs. Each is one engine tool: `doc ls` = `list_documents` (`--folder`:
`get_workspace`), `doc read` = `read_document` (all pages), `doc write` =
`write_document` (it says whether it created or replaced), `doc append` =
`insert_blocks`, `doc rm` = `delete_document`, `find` = `search_blocks`
(lexical; `--semantic` asks for hybrid and says whether the semantic index
was there), `query` = `sparql_query`, the SPARQL passed through untouched
(a SELECT with no rows and no `GRAPH` clause gets a hint on stderr). Bodies
are text only, up to 8 MiB; `doc read a | doc write b` copies a document.

**Graphs that travel (v0).** `graph export` writes what the engine's
`POST /graphs/{id}/export` returns (an RDF TriG dump of the graph: its own
RDF and the engine's projections of its documents and workspace) byte for
byte, atomically, and prints its size and sha256. `graph import` of such an
export cannot use an engine import route (they refuse the engine's own
projection graphs), so it gives the pieces back through the engine's own
tools: `create_graph`, `write_document` (format `xml`, from each document's
projected `tiptapXml`, keeping block ids and structure) and `rdf_load` for
the graph's own RDF. A `.tar.gz` in the engine's "mnemosyne-graph-export"
archive format goes to `/graphs/import`. An existing graph is refused. Not
carried: document history (B starts at revision 1), restore points,
folders and workspace order, timestamps, artifacts' files, and tokens. This
is not the planned travelling archive (a content-addressed checkpoint, not
written yet).

**Doors.** A door is one address `sophia` talks to. `local` always exists
and means this home's engine (attach or start); `sophia door add|ls|use|rm`
names others, in `~/.config/sophia/doors.toml` (owner-only; never a token).
Which door: `--door <name|url>`, else `SOPHIA_DOOR`, else `sophia door use`,
else `local`. `sophia login <door>` reads a token from stdin or
`--token-file` (never an argument) and keeps it in the OS keychain when a
secret-service is reachable (`secret-tool` on Linux, `security` on macOS),
else in an owner-only file under `~/.config/sophia/credentials/`; it says
which. `SOPHIA_TOKEN` still wins. `sophia mcp --backend <door name>` uses the
door's address and stored token too.

A door that answers `GET /me/capabilities` speaks the door grammar: `graph`
verbs go through its control plane (`/control/mcp`), and `call --graph <g>`
goes to that graph's own address (`/o/{owner}/g/{g}/mcp`, after
`/activate`), with the arguments as given; the address binds the call, so a
call naming another graph is the door's to refuse. A door that does not
answer (an older engine) is spoken to at `/mcp`, with `graph_id` added.
`graph new` uses the control plane's `create_graph` when offered; otherwise
`local` uses the engine's own tool and other doors exit 3.

Exit codes: 0 done, 1 failed, 2 usage, **3 not offered by this door**, **4
refused by a role or a binding** (HTTP 403, a missing scope, a token bound
to another graph).

**Install.** `scripts/install.sh` installs `sophia` and `sophia-mcp` from
this repository's latest GitHub release for this OS and CPU into
`~/.local/bin` (`SOPHIA_INSTALL_DIR` to change), checking the archive's
SHA-256 against the release's `SHA256SUMS` (with `sha256sum` or `shasum`)
before unpacking. No sudo; running it again changes nothing; it prints the
`export PATH=...` line to add when the directory is not on `PATH`.

**Behind a TLS-inspecting proxy.** Every HTTPS client sophia builds (self
update, engine fetch, remote backends) trusts the compiled-in roots AND the
system's store, or `SSL_CERT_FILE` / `SSL_CERT_DIR` when set.

**Storage format.** Before starting an engine on an existing home, sophia
compares the engine's `--version --json` `storageFormat` with the one the
home was written by, where that is known (the discovery record's, or what
sophia noted the last time it ran an engine there), and refuses a mismatch.

**Logs.** A detached engine sophia starts writes to
`~/.local/share/sophia-cli/logs/engine-<id>.log` (never into the home);
`sophia logs` prints its tail with keys masked.

**Tokens and roles.** `sophia token` runs the engine's own `gardend token`
verbs. Roles are today's engine grants: viewer = `read-only`, editor =
`member`, owner = `session-all`. Known gap: a viewer token cannot call MCP
tools on today's engine (HTTP 403, missing scope `mcp.tools.call`), and
`token new --role viewer` says so.

**`sophia connect claude`** mints an editor token (`--role` to change) and
writes the `sophia` server into `./.mcp.json`, keeping the other servers
there, owner-only. The file holds the token: in a git checkout `connect`
adds `.mcp.json` to `.gitignore` and says so. Replacing an earlier `sophia`
entry revokes that entry's token (named by `SOPHIA_TOKEN_ID` in its env):

```json
{"mcpServers": {"sophia": {"command": "sophia", "args": ["mcp"],
  "env": {"SOPHIA_HOME": "/home/you/sophia", "SOPHIA_TOKEN": "sophia-lb-…"}}}}
```

`sophia mcp` attaches to whatever port the engine has, so the entry survives
an engine restart on another port; with `SOPHIA_TOKEN` it sends that token
instead of the owner key, so the harness has only its role. (`command` is
the absolute path of `sophia` when that name on `PATH` is not this program.)

**Take-home archives.** `sophia up --from garden.tar` unpacks a tar (or
tar.gz) of `README.md` and `graphs/<graph-id>/...` into the home, then
starts the engine on it. It refuses a home that already has `graphs/`, any
other top-level entry, links, and names that are absolute or climb with
`..`.

---

## Updating

```bash
sophia-mcp update --check   # is there a newer release?
sophia-mcp update           # replace this binary with it
```

`update` downloads the newest release's tarball for this platform, verifies it
against the release's `SHA256SUMS`, runs the new binary's `--version` as a
smoke test, then atomically renames it over the running executable (the
install directory must be writable). Restart your MCP clients afterwards.
`SOPHIA_MCP_UPDATE_URL=https://github.com/<fork>/sophia-mcp` points it at a
fork or mirror. A binary you built from source updates the same way, or just
`git pull && cargo build --release`.

When serving, sophia-mcp checks for a newer release at most once a day
(stamp in `~/Library/Caches/sophia-mcp` or `$XDG_CACHE_HOME/sophia-mcp`,
override with `SOPHIA_MCP_CACHE_DIR`), in the background, and prints one line
to **stderr** if there is one — never to stdout, which is the MCP channel.
Set `SOPHIA_MCP_NO_UPDATE_CHECK=1` to turn it off; it is also off whenever `CI`
is set.

---

## Out-of-the-box (LOCAL backend)

```bash
sophia-mcp
```

That's it. With no arguments sophia-mcp uses **the one engine for your Sophia
home**:

1. it finds the home (see below; `sophia-mcp home` prints which one and why),
2. if an engine is already serving it (`gardend serve`, another MCP client,
   the app), it **attaches** to that engine, using the owner key in
   `<home>/selfhost-key.json`,
3. otherwise it **starts** `gardend serve --profile <home> --port <port>` in
   the background, waits for it, and attaches. That engine **keeps running**
   after sophia-mcp exits, so the next client (or your browser) finds it.

Your agent immediately sees garden's full tool catalog (`search_documents`,
`read_document`, `write_document`, `remember`, `list_graphs`, …) — **none of it
hardcoded in sophia-mcp**.

Several clients at once share one engine: if two start together, one starts
the engine and the other attaches to it. sophia-mcp never writes or deletes
the engine's discovery record (`<home>/loopback.json`); a stale record left by
an engine that died is simply replaced by the next engine.

**The home**, first match wins: `--profile-dir <dir>`; env `SOPHIA_HOME`; the
older names `SOPHIA_MCP_PROFILE_DIR` and `GARDEN_PROFILE_DIR`; `~/sophia` if
it exists; the engine's own default profile if it exists
(`~/.local/share/sophia` or `$XDG_DATA_HOME/sophia` on Linux,
`~/Library/Application Support/Sophia` on macOS, `%LOCALAPPDATA%\Sophia` on
Windows); `~/.sophia-mcp/profile` if it exists (the sophia-mcp default before
0.7); otherwise `~/sophia`.

**The port**, for an engine sophia-mcp starts: `--local-port` if given, else
7674 (the engine's usual port) if nothing listens there, else an
OS-assigned one. An engine that is already running keeps its port.

```bash
sophia-mcp home          # the directory, and the rule that chose it
sophia-mcp home --json   # {"home": ..., "rule": ..., "reason": ...}
```

**A private engine instead:** `--ephemeral` runs an engine for this client
only, the pre-0.7 behaviour. It is stopped when the client exits (SIGTERM, a
short wait, then a kill), and it refuses a home that an engine already serves.

### Prerequisite: the `gardend` binary

The LOCAL backend runs garden's headless **gardend** cell binary. Garden is
**source-available**, not OSS — it's licensed under the PolyForm Noncommercial
License 1.0.0 (see garden's own `LICENSE` / `NOTICE.md`); non-commercial use,
modification, and redistribution are permitted, commercial use requires a
separate agreement with the maintainers. sophia-mcp finds the binary via, in
order:

1. `--garden-bin <path>` (or `SOPHIA_MCP_GARDEN_BIN`),
2. a `gardend` next to the `sophia-mcp` binary,
3. the sibling garden checkout's headless build —
   `../garden/src-tauri/target/release/examples/gardend`, falling back to the
   `debug` variant,
4. `gardend` on `PATH`.

The binary needs the `serve` verb (`gardend serve --help`); `--ephemeral` runs
it with no verb instead, as before.

Build it once from the garden repo. `gardend` is a cargo **example**, not a
`[[bin]]` — garden's desktop Tauri bundler copies every manifest `[[bin]]`
into the `.app`, so gardend is deliberately kept out of `[[bin]]` and lives
under `examples/` instead (see garden's `build-gardend-headless.sh`):

```bash
# in the garden checkout:
cargo build --release --no-default-features --features headless --example gardend
# binary lands at target/release/examples/gardend
```

Then point sophia-mcp at it if it isn't already discoverable:

```bash
sophia-mcp --garden-bin /path/to/garden/src-tauri/target/release/examples/gardend
```

> **Why a subprocess, not a library link?** garden's in-process headless
> entrypoint needs a Tauri MockRuntime `AppHandle` minted via `generate_context!`,
> which would drag garden's entire native build (oxigraph, candle,
> fastembed/onnxruntime, turso, yrs, tauri-build) into sophia-mcp. The whole rest of
> the system already treats `gardend` as a process/image (the platform-next
> gateway runs the `gardend` container and never links it). sophia-mcp mirrors that.
> An experimental in-process variant is scaffolded behind the
> `local-garden-lib` feature — see `src/backend/local_lib.rs` for the blocker.

---

## Your hosted graph, with a personal key

Sophia's hosted door (`https://api.garden.sophia-labs.com`) takes a personal
API key. Make one in the app (or `POST /me/api-keys`; the secret,
`sph_ak1_…`, is shown once), then point your MCP client at the graph:

```bash
# Claude Code (the key goes in the environment, never on the command line):
claude mcp add sophia --env SOPHIA_API_KEY=sph_ak1_… -- sophia-mcp --graph my-graph
```

or, in any client's JSON config:

```json
{
  "mcpServers": {
    "sophia": {
      "command": "sophia-mcp",
      "args": ["--graph", "my-graph"],
      "env": { "SOPHIA_API_KEY": "sph_ak1_…" }
    }
  }
}
```

That is the whole setup. With a key, `--backend` defaults to the hosted door
(`--backend`/`SOPHIA_DOOR` points anywhere else), the owner is found from
your graph list (pass `--owner user:<id>` if the same graph id is listed under
two owners or your door will not list graphs for a key), and the key travels
as `Authorization: Bearer <key>` and nothing else. Give it `mcp_write` scope
if the agent should write; with `mcp_read` alone it reads.

**The graph sleeps until you use it.** Starting sophia-mcp sends nothing to
your graph, so a client session (or a subagent) that never calls a graph tool
never wakes it. The first graph tool call wakes it; a sleeping graph answers
within a few seconds, and sophia-mcp retries that wake inside
`--activation-timeout`. `tools/list` is answered from the catalogue saved the
last time the graph was awake (in `~/.sophia-mcp/cache`, or `--cache-dir`),
so clients that list tools at start do not wake it either; the very first
list, with nothing saved, does. `--warm` brings back the old behaviour of waking
the graph at start. There is no background polling of a hosted graph
(`--mode-poll-ms` defaults to 0 for remote backends; modes are re-read when a
tool is listed or called). Control tools (`control_list_graphs` and the rest)
never wake the graph.

A key cannot use the door's control plane today, so a key session has the
bound graph's tools and not the `control_*` tools or `graph_id` routing to
other graphs; use `--graph` once per graph you want in a session (a second
`sophia-mcp` entry per graph is the usual shape).

## Point at an existing backend (REMOTE)

```bash
# A platform-next gateway, naming the canonical owner tuple. Prefer the env
# var over --token: a token passed on the command line is visible to anyone
# who can list this machine's processes for as long as sophia-mcp runs.
SOPHIA_MCP_TOKEN="$PN_SERVICE_TOKEN" \
sophia-mcp --backend https://gateway.example.com \
     --owner user:$MY_COGNITO_SUB --graph my-graph \
     --on-behalf-of "$MY_COGNITO_SUB"

# …or an explicit Garden loopback:
SOPHIA_MCP_TOKEN="$LOOPBACK_TOKEN" sophia-mcp --backend http://127.0.0.1:8086/mcp
```

(`--token` still works, for one-off local testing or an environment that
already isolates argv, but `SOPHIA_MCP_TOKEN` is the one to reach for by
default.)

URL resolution:

* a cloud-2 base URL plus `--owner <typed-id> --graph <id>` first checks the
  tuple against `/control/mcp` `list_graphs`, waits for activation, and binds
  `<base>/o/<owner>/g/<id>/mcp`;
* an explicit non-gateway URL ending in `/mcp` is used as-is;
* ambiguous remote URLs fail closed.

Auth header shapes (mirroring the choreograph reference proxy):

| Mode | Headers sophia-mcp sends |
|---|---|
| Gateway **service-auth** | `Authorization: Bearer <serviceToken>` + `x-pn-on-behalf-of: <sub>` |
| Direct user (JWT) | `Authorization: Bearer <jwt>` (+ optional `X-User-ID` via `--user-id`) |
| Garden loopback | `Authorization: Bearer <loopbackToken>` |

When `--on-behalf-of` is set, sophia-mcp does **not** also send `X-User-ID` — identity
is the on-behalf-of header (the gateway runs its own per-graph ACL for that
subject).

### Behind Cloudflare Access

If your Sophia (a self-hosted `gardend`) is reached through a Cloudflare Tunnel
with a Cloudflare Access application in front, sophia-mcp passes Access with a
**service token**. In Cloudflare Zero Trust, create one under *Access controls →
Service credentials → Service Tokens* (the secret is shown once), and add it to
a policy on the application whose action is **Service Auth**. Then give
sophia-mcp the token's Client ID and Secret alongside your Sophia key. Access
and Sophia each check their own credential.

```bash
SOPHIA_MCP_TOKEN="<your Sophia key>" \
CF_ACCESS_CLIENT_ID="<client id>.access" \
CF_ACCESS_CLIENT_SECRET="<client secret>" \
sophia-mcp --backend https://sophia.example.com/mcp
```

The same in an MCP client config:

```json
{
  "mcpServers": {
    "sophia": {
      "command": "sophia-mcp",
      "args": ["--backend", "https://sophia.example.com/mcp"],
      "env": {
        "SOPHIA_MCP_TOKEN": "<your Sophia key>",
        "CF_ACCESS_CLIENT_ID": "<client id>.access",
        "CF_ACCESS_CLIENT_SECRET": "<client secret>"
      }
    }
  }
}
```

* sophia-mcp sends `CF-Access-Client-Id` and `CF-Access-Client-Secret` on
  **every** request to the `--backend` (Access issues no cookie to a service
  token) and nowhere else: not to `--sub` MCPs, and never across a redirect,
  because sophia-mcp follows none. Over plain `http://` to a non-loopback host
  it refuses to send them, as it does a bearer.
* If Access turns a request away (a redirect to its login page, a 401/403 from
  Cloudflare, or an HTML login page where JSON was expected), the error says
  that Cloudflare Access refused and what to check, instead of a JSON parse
  failure. Sophia's own refusals (a wrong key) keep their own message.
* `--cf-access-client-id` / `--cf-access-client-secret` work too, but prefer the
  env vars: a secret on the command line is visible to anyone who can list
  this machine's processes.
* For any other header a proxy in front of your backend needs, use
  `--header 'Name: value'` (repeatable) or `SOPHIA_MCP_HEADERS` (one
  `Name: value` per line, or `;`-separated). The same rules apply: backend
  only, values never logged. sophia-mcp refuses a header it sets itself
  (`Authorization` comes from `SOPHIA_MCP_TOKEN`), a framing header, and a name
  given twice.

### Multi-graph: control tools + `graph_id` routing

Against a gateway, the agent sees **one** tool catalog that is the union of two
upstreams:

| Upstream | Endpoint | Tools |
|---|---|---|
| gateway control plane | `POST {base}/control/mcp` (probed first; `{base}/mcp` only with `--unified-mcp-fallback` when `/control/mcp` is 404) | `list_graphs`, `create_graph`, `manage_access`, `tombstone_graph`, `control_job_status`, … |
| the bound graph's cell | `POST {base}/o/{owner}/g/{graph}/mcp` | garden's own tools (`search_documents`, `sparql_query`, `remember`, …) |

`tools/list` merges both. Control tools are **always** exposed as `control_<name>`
(`control_list_graphs`, `control_create_graph`, …) so the agent-facing names stay
stable across cell releases whatever a cell happens to call its own tools; cell
tool names are untouched. When the cell paginates (`nextCursor`), control tools are
appended only on the last page. `tools/call` routes by name to the right upstream;
an unknown name is a JSON-RPC `-32601` naming the tool.

Every cell tool additionally accepts an optional **`graph_id`** (or `graphId`)
argument. When it names a graph other than the bound one, sophia-mcp routes the
call to `{base}/o/{listing-owner}/g/{that_graph}/mcp` — one cached upstream
session per `(owner, graph)`. Routing is **by path**, so the gateway's ACL is the
policy enforcement point:

* the graph must appear in this identity's control-plane `list_graphs`
  (refreshed once on a miss; the listing is *replaced*, never unioned, so a
  revoked graph stops routing) — an unlisted name is refused *before* any request
  touches its path, and sophia-mcp never creates or activates it;
* the **owner comes from the listing**, never from an argument — a graph another
  user shared with you routes to *their* `/o/…` path; a graph id listed under two
  owners is refused naming both;
* rows whose `lifecycleState` is not activatable (`tombstoned`, `purging`,
  `purged`) are never activated — the refusal names the state;
* a gateway `403`/`404` on a listed graph is surfaced verbatim (status + body).

Naming a dormant graph wakes it: a node may be provisioned and the call may block
for up to `--activation-timeout`.

`graph_id` and `graphId` given together must agree, or the call is refused before
any request; the body is rewritten so the target cell sees **exactly one** graph
argument, equal to the routed path. (`graph_id` as a bare tool argument was once an
unpoliced second carrier that made cells auto-create graphs; routing it through the
gateway path and normalizing the body closes that.)

### Sub-MCPs

sophia-mcp can mount **additional, independently-owned MCP servers** above whichever
backend you've chosen (LOCAL, direct remote `/mcp`, or a gateway) — no change to
that backend required. A sub is any HTTP server speaking the same
"streamable-http-json" wire (POST JSON-RPC 2.0 to one URL: `tools/list`,
`tools/call`) that `RemoteHttp` already speaks to a cell.

```bash
sophia-mcp --backend local --sub layout=http://127.0.0.1:5199/mcp
```

* **Naming.** A sub reports **bare** tool names (`world`, `moves`, …); sophia-mcp
  exposes them to the agent as `<prefix>_<name>` (`layout_world`, `layout_moves`),
  descriptions and schemas passed through verbatim. A `tools/call` whose name
  starts with `<prefix>_` routes to that sub with the bare name, arguments
  untouched. This generalizes the `control_` merge `GatewayBackend` already does
  for the gateway's own control plane (see *Multi-graph* above) to any number of
  independently-owned upstreams — it does not change that merge, and a
  `ComposedBackend` may itself wrap a `GatewayBackend`.
* **Config.** `--sub <prefix>=<url>` (repeatable; env `SOPHIA_MCP_SUBS` as a
  comma-separated list of the same `prefix=url` pairs) and `--sub-token
  <prefix>=<token>` (repeatable; env `SOPHIA_MCP_SUB_TOKENS`) for a per-sub
  bearer, sent only on that sub's requests — never on the primary backend's, and
  never on another sub's. `prefix` must match `[a-z][a-z0-9]*` (refused at config
  parse otherwise, e.g. `Layout=`, `1x=`).
  Gateway-backed subs may also set `--sub-on-behalf-of <prefix>=<subject>`
  (env `SOPHIA_MCP_SUB_ON_BEHALF_OF`). This sends `x-pn-on-behalf-of` only to
  that sub and requires a matching `--sub-token`; the primary backend's acting
  user is never silently reused for an unrelated sub.
* **Resilience.** Each sub is probed with one `tools/list` call when sophia-mcp
  starts. A sub that fails that probe is logged to stderr (prefix + error —
  never the token) and **skipped** for the rest of the process's life: the
  primary's own catalog still serves, and `tools/call` to `<prefix>_<name>` for a
  skipped sub is a JSON-RPC `-32601` naming the tool, without ever touching the
  network. A sub error during a live `tools/call` surfaces as `BACKEND_ERROR` with
  the chain, exactly like the primary's own upstream failures.

### Waiting for a routable cell

A cloud-2 cell can be *boot-ready but not routable* (a running pod that does not
yet answer MCP), and waking a dormant cell takes minutes. sophia-mcp therefore:

1. on connect, proves the tuple via `list_graphs` on the control plane and
   answers the stdio `initialize` immediately, as `sophia-mcp`, without
   touching the graph. Only with `--warm` does it also **kick** activation
   (`POST …/activate`) and wait for the cell in the background; by default the
   graph first hears from sophia-mcp on the first cell tool call. With a
   personal API key `activate` is never POSTed (the door refuses a key
   there): the MCP `initialize` probe is the wake, and a `503 graph_waking`
   is retried with backoff;
2. before the first cell call, polls
   `GET /activations/{id}` every `--activation-poll` seconds until the gateway's
   terminal phase `ready` (`failed` is surfaced with its error), **then proves
   routability with an MCP `initialize` on the cell path** — the only two
   observations that count. A `200` from `/health`-style probes, or `activate`
   answering `ready:true`, is never treated as readiness. A cell path that still
   answers 202/502/503 is re-probed with backoff (`--activation-poll` × 2ⁿ, capped
   at 8×); `activate` is POSTed at most once per wait;
3. on any mid-session `202 graph_activating` / `502` / `503` from the cell path,
   drops the cached session, re-waits, and retries the call;
4. bounds every wait by `--activation-timeout` (default 300 s), *including* time
   spent queued behind another waiter on the same graph, and bounds every single
   HTTP request by the remaining budget and `--request-timeout` — a hung upstream
   cannot stretch a wait. On expiry the JSON-RPC error carries the elapsed
   seconds, the budget, the poll count and the **last observed activation state**
   (e.g. `phase=hydrating — cell is hydrating its registered generation`, or
   `cell path answered HTTP 503: …`, or `request timed out after 12.0s: POST …`)
   — never a fabricated "not found";
5. follows an activation `pollUrl` only on the gateway's own origin — an
   off-origin URL is refused rather than sent the bearer token — and never
   follows HTTP redirects (a `3xx` is surfaced as a gateway rejection naming
   the `Location`; reqwest would keep `x-pn-on-behalf-of` across hosts and the
   redirected body would otherwise be trusted as an activation record). A
   retryable `5xx` at the connect-time kick is logged, not fatal
   (`graph_repair_required` is typed non-retryable and surfaced at once).

`--request-timeout` now bounds every backend alike (LOCAL's proxy to
gardend's loopback, a direct `--backend <url>/mcp`, every sub-MCP, and the
gateway) — set as the reqwest client's own total-request timeout
(connect + send + full response read) at `build_client`, not just the
gateway's manual activation-wait bookkeeping. Every HTTP response body is
also read incrementally and capped at 10 MiB (`remote::MAX_RESPONSE_BYTES`),
so an oversized or slow-drip response can't grow unbounded memory before
sophia-mcp notices and aborts the read.

Progress is logged to stderr only (`SOPHIA_MCP_LOG=info`).

---

## MCP modes

Any MCP session bound to a graph (`--graph`) can **declare the agent it acts
as**, at runtime, over MCP. Three proxy tools are always present:

| Tool | Purpose |
|---|---|
| `sophia_agent_declare` | `{ "agentId": "agent-<hex>" }` — bind this MCP connection to a canonical agent in the bound graph |
| `sophia_agent_status` | Show the declared agent, its active mode, and whether the mode definitions were read recently |
| `sophia_agent_clear` | Forget the declaration; the full tool catalogue returns |

Without a declaration nothing changes: the session sees the backend's full
catalogue (plus those three tools) and calls pass straight through. Declaring
selects the agent's `agt:defaultMode` (or *controls only* if it has none),
narrows `tools/list` to that mode, and sends
`notifications/tools/list_changed` (the proxy advertises
`capabilities.tools.listChanged: true`). Once an agent is declared, three mode
tools appear as well:

| Tool | Purpose |
|---|---|
| `sophia_mode_status` | Show the selected mode and whether its definition is current |
| `sophia_mode_list` | List the modes the graph currently assigns to this agent |
| `sophia_mode_set` | Select an assigned mode by its exact `modeIri` for this MCP connection |

```sh
# Declare at runtime (recommended): no flag, the agent calls sophia_agent_declare.
sophia-mcp --backend local --graph my-graph
# Or preset the declaration at startup (same as declaring before the first request):
sophia-mcp --backend local --graph my-graph --agent-id agent-deadbeef
# The same works with a hosted gateway plus --owner and its normal auth.
```

The agent's `agt:defaultMode` and `agt:mayUseMode` assignments and each
`agt:Mode` definition live in the bound graph's
`urn:mnemosyne:local:graph:{graphId}:user:rdf` partition. The proxy reads them
through the backend's existing `sparql_query` MCP tool. Shrubbery's Modes
editor writes this RDF; no new Garden route or hosted gateway route is needed.
This works for local gardend, direct Garden `/mcp`, and the hosted gateway.

**Live definitions.** The proxy re-reads the declared agent's assignments and
modes before each `tools/list` and `tools/call` (a read counts as current for
`--mode-cache-ttl-ms`, default 3 s) and in the background every
`--mode-poll-ms` (default 15 s), so an edit made in Shrubbery's Modes editor
reaches the client as `notifications/tools/list_changed` without a call or a
restart. New modes are selectable immediately. If the active mode is revoked
or unassigned, the proxy falls back to the default mode (or controls only),
notifies, and the next call is refused with a message saying so. A call is
only admitted against a definition read within the TTL: if the graph cannot be
read, the call fails closed with a retryable error while the agent and mode
controls stay available (discovery keeps showing the last good read).

**Enforcement.** `tools/list` includes only tools in the current mode, and
`tools/call` independently rejects calls outside it. A read mode admits only
tools whose Garden scope metadata proves a read effect; unknown effects are
withheld. Graph scopes fence the bound graph and any `graphId` or `graph_id`
argument; a scoped mode also withholds tools that lack Garden's scope
metadata. Approval-required calls are denied until there is a human approval
queue.

**Open permissions question.** A declared agent is a *claim by the caller*:
any client of this MCP process can declare any agent the graph defines, or
clear the declaration and see the full catalogue. Modes narrow what an honest
agent is offered; they are not a security boundary against its own caller.
The underlying Garden/gateway credential and its ACLs remain the authority
ceiling. Binding agent identity to credentials is future work. A credential
that can edit mode RDF can change what agents are offered, live; use a
separate trusted graph writer when modes need to serve as durable policy.

Selection is per MCP connection (process) and resets on restart (to nothing,
or to the `--agent-id` preset's default). Choreograph Sessions have their own
launch-time mode pin; changing this MCP process's mode does not change an
already running Choreograph Session.

---

## CLI / config

Every flag has an env var twin. Where two names are listed, the first wins.

| Flag | Env | Default | Meaning |
|---|---|---|---|
| `--backend` | `SOPHIA_DOOR` (or `SOPHIA_MCP_BACKEND`) | `local` | `local`, or a backend URL |
| `--token` | `SOPHIA_TOKEN` (or `SOPHIA_MCP_TOKEN`) | — | bearer token for REMOTE. **Prefer the env var** — a token on the command line is visible to anyone who can list this machine's processes for as long as sophia-mcp runs |
| `--header` | `SOPHIA_MCP_HEADERS` | — | extra header for a REMOTE backend, `'Name: value'` (repeatable; env is one per line or `;`-separated); sent to the backend only, values never logged |
| `--cf-access-client-id` | `CF_ACCESS_CLIENT_ID` | — | Cloudflare Access service-token Client ID, sent as `CF-Access-Client-Id` (see *Behind Cloudflare Access*) |
| `--cf-access-client-secret` | `CF_ACCESS_CLIENT_SECRET` | — | its Client Secret, sent as `CF-Access-Client-Secret`. **Prefer the env var** |
| `--api-key` | `SOPHIA_API_KEY` | — | a personal API key (`sph_ak1_…`) for the hosted door; implies `--backend https://api.garden.sophia-labs.com` unless one is named. **Prefer the env var** (see *Your hosted graph, with a personal key*) |
| `--warm` | `SOPHIA_MCP_WARM` | off | wake the bound graph at start (gateway-only); default is to wake it on its first tool call |
| `--cache-dir` | `SOPHIA_MCP_CACHE_DIR` | `~/.sophia-mcp/cache` | where the hosted graph's tool catalogue is saved, so `tools/list` does not wake it |
| `--on-behalf-of` | `SOPHIA_MCP_ON_BEHALF_OF` | — | gateway service-auth subject |
| `--user-id` | `SOPHIA_MCP_USER_ID` | — | `X-User-ID` side-channel |
| `--owner` | `SOPHIA_MCP_OWNER` | — | stable typed owner for a gateway; with `--api-key` it may be left out and is read from the graph list |
| `--graph` | `SOPHIA_MCP_GRAPH` | — | local graph id required for cloud-2 (the *bound* graph) |
| `--agent-id` | `SOPHIA_MCP_AGENT_ID` | — | optional preset: declare canonical `agent-<hex>` in `--graph` at startup (agents can also declare at runtime with `sophia_agent_declare`) |
| `--mode-cache-ttl-ms` | `SOPHIA_MCP_MODE_CACHE_TTL_MS` | `3000` | how long a read of the declared agent's modes counts as current |
| `--mode-poll-ms` | `SOPHIA_MCP_MODE_POLL_MS` | `15000` local, `0` remote | background re-read interval for live mode edits (`0` disables; a poll would hold a hosted graph awake) |
| `--allow-insecure-http` | `SOPHIA_MCP_ALLOW_INSECURE_HTTP` | `false` | allow sending a bearer over plain `http://` to a non-loopback host (loopback is always allowed regardless) |
| `--activation-timeout` | `SOPHIA_MCP_ACTIVATION_TIMEOUT` | `300` | seconds to wait for a cell to become routable (gateway-only) |
| `--activation-poll` | `SOPHIA_MCP_ACTIVATION_POLL` | `2` | seconds between activation polls; base of the re-probe backoff (gateway-only) |
| `--request-timeout` | `SOPHIA_MCP_REQUEST_TIMEOUT` | `120` | per-request ceiling (connect + send + full response read) for any single HTTP request — applies to every backend, not just the gateway |
| `--unified-mcp-fallback` | `SOPHIA_MCP_UNIFIED_MCP_FALLBACK` | `false` | also try `{base}/mcp` for control tools when `/control/mcp` is 404 (gateway-only) |
| `--profile-dir` | `SOPHIA_HOME` (or `SOPHIA_MCP_PROFILE_DIR`, `GARDEN_PROFILE_DIR`) | see *The home* | LOCAL: the Sophia home (the engine's profile directory) |
| `--ephemeral` | — | off | LOCAL: a private engine stopped when this client exits |
| `--garden-bin` | `SOPHIA_MCP_GARDEN_BIN` | auto-discover | LOCAL `gardend` path |
| `--local-port` | `SOPHIA_MCP_LOCAL_PORT` | 7674 if free, else OS-assigned | LOCAL: port for an engine this client starts (`0` = OS-assigned; ignored when attaching) |
| `--local-health-timeout` | `SOPHIA_MCP_LOCAL_HEALTH_TIMEOUT` | `30` | seconds to wait for a LOCAL engine to come up |
| `--sub` | `SOPHIA_MCP_SUBS` | — | mount a sub-MCP, `<prefix>=<url>` (repeatable; env is comma-separated) |
| `--sub-token` | `SOPHIA_MCP_SUB_TOKENS` | — | bearer for one sub, `<prefix>=<token>` (repeatable; env is comma-separated) |
| `--sub-on-behalf-of` | `SOPHIA_MCP_SUB_ON_BEHALF_OF` | — | gateway acting subject for one sub, `<prefix>=<subject>`; requires that sub's bearer |

Logging goes to **stderr** (stdout is the MCP channel). Set `SOPHIA_MCP_LOG=debug` for
verbose output.

---

## Wire up Claude Code

Claude Code launches MCP servers over stdio. Add sophia-mcp to your `mcpServers`
config (`.mcp.json` at the project root, or your user-level Claude config):

**LOCAL (out-of-the-box):**

```json
{
  "mcpServers": {
    "mnemosyne": {
      "command": "/absolute/path/to/sophia-mcp",
      "args": ["--backend", "local"],
      "env": {
        "SOPHIA_MCP_GARDEN_BIN": "/absolute/path/to/gardend"
      }
    }
  }
}
```

**REMOTE (hosted gateway):**

```json
{
  "mcpServers": {
    "mnemosyne": {
      "command": "/absolute/path/to/sophia-mcp",
      "args": [
        "--backend", "https://gateway.example.com",
        "--owner", "user:your-cognito-sub",
        "--graph", "my-graph"
      ],
      "env": {
        "SOPHIA_MCP_TOKEN": "your-service-or-jwt-token",
        "SOPHIA_MCP_ON_BEHALF_OF": "your-cognito-sub"
      }
    }
  }
}
```

Or register it from the CLI:

```bash
claude mcp add mnemosyne -- /absolute/path/to/sophia-mcp --backend local
```

Restart Claude Code; the Mnemosyne tools appear automatically.

---

## How it works

```
Claude Code ──stdio JSON-RPC──▶ sophia-mcp ──HTTP JSON-RPC──▶ backend /mcp
            (initialize,                (same 3 methods,    (LOCAL gardend
             tools/list,                 verbatim           or REMOTE gateway
             tools/call)                 passthrough)        /o/{owner}/g/{id}/mcp
                                                             + /control/mcp)
```

* **Transport in:** newline-delimited JSON-RPC 2.0 on stdin/stdout.
* **Transport out:** "streamable-http-json" — a single JSON-RPC request POSTed
  to `/mcp`, a single JSON response. (Both gardend's loopback and the gateway
  speak this; the gateway forwards it byte-for-byte.)
* **Tools:** graph tools come from the backend's catalog (for a gateway: cell ∪
  control, see *Multi-graph*). With `--graph`, the proxy adds the three
  `sophia_agent_*` tools; once an agent is declared it adds the mode controls
  and fences both discovery and calls to the selected, live mode.
* **`structuredContent` is always an object at the client:** MCP requires it, and Claude Code rejects anything else; when an upstream answers with an array (the gateway control plane's `list_graphs` does) sophia-mcp wraps it as `{"items": [...]}` (a scalar as `{"value": …}`), leaving objects and `content` untouched — logged at `debug` once per tool.
* **Error messages to the client are bounded and redacted; full detail goes to stderr.** A failed call's full `anyhow` chain is always logged (`tracing::error!`) for operators; the JSON-RPC error message the MCP client actually sees is capped at 2 KB, and any raw upstream HTTP body embedded along the way is separately capped at 500 bytes with an explicit truncation marker before it's ever interpolated into a message — never shipped whole to an untrusted-by-default client. This is a real error-contract behavior change from 0.2.x, where the full chain (including full upstream bodies) went straight to the client — one reason this release is 0.3.0.

### Layout

```
src/
  main.rs              the sophia-mcp binary (thin: parse, then app::run)
  app.rs               build backend → serve stdio (shared with `sophia mcp`)
  bin/sophia.rs        the sophia binary (thin)
  sophia/              its verbs, one module each (up, down, status, call, doctor,
                       token, connect, open, logs, uninstall, graph, door_cmd),
                       plus doors.rs, identity.rs and takehome.rs
  engines.rs           fetching and installing an engine release
  cli_state.rs         sophia's data directory: engines, logs, per-home notes
  config.rs            clap CLI + env config
  mcp.rs               JSON-RPC 2.0 wire types + MCP method/error constants
  server.rs            stdio MCP loop (agent-facing): initialize/tools/list/tools/call
  backend/
    mod.rs             the `Backend` trait + `ToolNotFound`
    remote.rs          RemoteHttp — single-endpoint reqwest MCP client + auth headers
    gateway.rs         GatewayBackend — control ∪ cell tools, graph_id routing,
                       wait-for-routable across activation
    local.rs           LocalGarden — attach to the home's engine or start `gardend serve`; reuse RemoteHttp
    local_lib.rs       experimental in-process variant (feature `local-garden-lib`)
    composed.rs        ComposedBackend — mounts namespaced `--sub` MCPs above any backend
tests/
  remote_proxy.rs      end-to-end RemoteHttp against a mock /mcp
  gateway_multigraph.rs  end-to-end GatewayBackend against a mock gateway
  composed_subs.rs     end-to-end ComposedBackend against mock primary + sub servers
  extra_headers.rs     --header / SOPHIA_MCP_HEADERS / Cloudflare Access headers and
                       refusals against real HTTP listeners on 127.0.0.1
  local_home.rs        attach-or-start against a REAL gardend (set SOPHIA_TEST_GARDEND;
                       skipped without it)
  sophia_cli.rs        the sophia binary; lifecycle, take-home and connect tests need
                       SOPHIA_TEST_GARDEND
  engine_fetch.rs      engine fetch against a local release server (fake gardend,
                       tampered checksum, traversal), HTTPS trust via SSL_CERT_FILE;
                       one end-to-end test needs SOPHIA_TEST_GARDEND
  install_script.rs    scripts/install.sh against a local fake release
scripts/
  sophia-session.sh    one scripted sophia session against a real engine
  sophia-door-session.sh  the same through doors: grammar and fallback paths
  install.sh           installs sophia from the latest release (checksum-verified)
  real-fetch-check.sh  the real engine fetch from GitHub, end to end, with timing
crates/sophia-home/    the home resolver, discovery record, liveness test, owner key
```

---

## Tests

```bash
cargo test
# also drive a real engine (attach, two clients at once, start then attach,
# stale and live records, --ephemeral leaves nothing behind):
SOPHIA_TEST_GARDEND=/path/to/gardend cargo test --test local_home
```

149 tests: URL resolution, auth-header construction, catalog merging (prefixing,
pagination), graph-argument parsing/normalization, sub-MCP prefix parsing/validation,
`gardend` discovery resolution order (explicit `--garden-bin` wins and errors if
missing, exe-adjacent, sibling-checkout `examples/` release then debug, `PATH`
fallback last), loopback-manifest parsing (with and without the now-optional
`token` field), restart safety (a stale `loopback.json` from a prior run is
left on disk and never trusted: a pid-mismatched record is waited past),
client-facing error redaction (a huge or secret-bearing upstream/backend error
never reaches the MCP client unbounded, at both the per-site body redaction
and the final client-message cap), the plain-`http://`-plus-bearer refusal
(loopback always allowed, `--allow-insecure-http` overrides elsewhere), and
the response-size cap enforced during the read rather than after, the
stdio dispatch (initialize backfill, tools passthrough, `structuredContent`
normalization, notification handling, unknown method / unknown tool),
a wiremock-backed end-to-end of the direct remote proxy, a wiremock gateway
covering the union catalog, `graph_id` routing (listed, unlisted, revoked-on-refresh,
tombstoned, shared-by-another-owner, ambiguous, disagreeing spellings, 403, 404),
activation waiting (flip-after-N, 503-forever with backoff, hung upstream, queued
waiter, `failed`, repair-required at connect and on the cell path, off-origin
pollUrl, transient 503 at kick, health-200-is-not-readiness) and mid-session
re-activation, and a wiremock `ComposedBackend` covering the merged catalog
(descriptions verbatim), `<prefix>_<name>` routing through the real stdio dispatch,
a non-prefixed call still reaching the primary, a sub whose `tools/list` 500s at
start being skipped (`layout_x` → `-32601`, no network touched), per-sub
bearer tokens never crossing to the primary or another sub, and extra headers
(`--header`, `SOPHIA_MCP_HEADERS`, the Cloudflare Access pair): their parsing
and refusals, their arrival on every request at a real local listener (direct
and gateway) and never at a sub, a redirect target or stderr, and Access
refusals (login redirect, edge 403, HTML login page) named as such while
gardend's own JSON 401 keeps its message.

---

## License

Licensed under the [MIT license](LICENSE-MIT).

Unless you explicitly state otherwise, any contribution intentionally
submitted for inclusion in this work by you shall be licensed as above,
without any additional terms or conditions.
