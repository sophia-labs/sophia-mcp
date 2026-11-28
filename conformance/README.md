# conformance

Black-box proof for the local engine (`gardend`) and its client (`sophia-mcp`),
and for the hosted address shapes. Every suite takes binaries or a base address
plus credentials, runs on temporary homes and free ports (never 7674), and
finishes in seconds. Node 22, no npm dependencies.

```
node conformance/prove.mjs --engine <gardend> --mcp <sophia-mcp> \
     [--only home,door] [--door-target bare,adapter] [--json out.jsonl] [--keep]
```

`prove.mjs` runs the suites, prints one row per check (suite, check, result,
ms, `[defect]` and reason), writes JSON lines with `--json` (one per check and a
final `summary` line), exits 1 when any check is FAIL or ERROR, and at the end
reaps everything it started and checks `/proc` for any `gardend` from its run.
FAIL means the contract does not hold; ERROR means the harness itself broke;
skip is declared, never faked.

## home suite (`home/suite.mjs`, tags `local`, ~12 s)

One Sophia per home, found by every tool, shared by every client, never broken
by a client, durable once it says yes. Runs standalone too:
`node conformance/home/suite.mjs --engine <gardend> --mcp <sophia-mcp>`.
Clients run with `SOPHIA_MCP_LOCAL_HEALTH_TIMEOUT=10`, so a client that cannot
start fails in 10 s, not 30 s. `gardend` is put on `PATH` so no flag names it.

| scenario | checks |
|---|---|
| no flags (HOME = temp dir) | `same-home-no-flags`: `gardend serve`, `gardend url`, `gardend token create` and `sophia-mcp --backend local` resolve one profile; `no-flags-client-sees-engine-graph` |
| served engine + two clients on its profile | `live-record-never-removed` (loopback.json sampled every 50 ms), `engine-plus-two-clients-one-engine`, `both-clients-list-same-graphs`, then after both exit: `record-intact-after-clients-exit`, `gardend-url-after-clients-exit`, `no-extra-process-after-clients-exit` |
| no engine, two clients | `first-client-causes-one-engine`, `second-client-shares-engine`, `after-clients-exit-nothing-unusable-left` |
| the client that started the engine exits by stdin EOF, SIGTERM, SIGKILL | `client-{stdin-eof,sigterm,sigkill}-leaves-nothing-unusable`: either no engine is left, or exactly one, named by its record, answering, and usable by the next client without a second engine |
| stale record (engine killed -9) | `stale-record-replaced-by-client` |
| durability | `confirmed-edit-survives-kill9` (write_document success, kill -9, restart, read), `restart-replaces-stale-record` |

## door suite (`door/suite.mjs`, tags `both` unless noted, <1 s)

The hosted address shapes and their access rules, parameterized only by the door:

```
node conformance/door/suite.mjs --base <url> --owner <owner> [--graph <id>] \
     --owner-token <t> --viewer-token <t> [--hooks <module.mjs>]
```

Tokens may come from `CONFORMANCE_OWNER_TOKEN` / `CONFORMANCE_VIEWER_TOKEN`.
Without `--graph` it creates one (via `/control/mcp`, else a local `<base>/mcp`).
`--hooks` names a module exporting `mint()` -> `{token, id}` and `revoke(id)`;
`door/local-hooks.mjs` does it with the `gardend token` CLI (set
`CONFORMANCE_ENGINE`, `CONFORMANCE_PROFILE`). Without hooks the revocation
check is skipped.

Checks: `catalogue-lists-graphs` (POST `/control/mcp` list_graphs, an array of
rows with `owner`, `graphId`, `lifecycleState`), `activate-answers-ready`,
`mcp-initialize-under-prefix`, `mcp-tools-list-under-prefix`,
`owner-writes-without-graph-argument`, `owner-reads-back-without-graph-argument`,
`viewer-reads-document`, `viewer-write-refused` (and the document unchanged),
`revoked-token-fails-next-request`, `rest-read-under-prefix`
(GET `<prefix>/documents/{graph}/{doc}`), `workspace-socket-without-incarnation-428`,
`workspace-socket-wrong-incarnation-409`, `workspace-socket-syncs` (y-sync step 1
in, step 2 back), `me-capabilities-answers`. Hosted-only (`hosted`, skipped
with a reason): `cell-sleeps-when-idle`, `cell-wakes-on-next-request`,
`stale-incarnation-fenced-after-wake`. `<prefix>` is `<base>/o/{owner}/g/{graph}`.

`prove.mjs` runs it twice on one engine: `door[bare]` (the engine itself) and
`door[adapter]` (the engine behind `door/fixtures/door-adapter.mjs`, a small
prototype that emulates the hosted shapes; it does not carry WebSocket
upgrades or `/me/capabilities`).

## Red today, and what turns it green

Against gardend 0.1.4 and sophia-mcp 0.6.2:

| defect | red checks | turns green when |
|---|---|---|
| D1: `gardend` defaults to `~/.local/share/sophia`, `sophia-mcp --backend local` to `~/.sophia-mcp/profile` | `same-home-no-flags`, `no-flags-client-sees-engine-graph` | both tools resolve one default home (and the client attaches to the engine serving it) |
| D2: `sophia-mcp --backend local` on a served profile deletes the live loopback.json, spawns a second engine that refuses the lock, fails after the health timeout; `gardend url` then says nothing serves | `live-record-never-removed`, `both-clients-list-same-graphs`, `record-intact-after-clients-exit`, `gardend-url-after-clients-exit`, `second-client-shares-engine` | the client attaches to a live record instead of clearing it, and only replaces a record whose pid is dead |
| D3: a client killed with SIGKILL leaves its engine running (ppid 1), and the next client cannot use it | `client-sigkill-leaves-nothing-unusable` | the engine dies with its client, or the next client attaches to it (D2's fix) |
| D4: the local engine answers 404 for `/o/{owner}/g/{graph}/…`, `/control/mcp`, `/me/capabilities` | all of `door[bare]` except the skips; `door[adapter]`: the three socket checks and `me-capabilities-answers` | the engine serves the hosted shapes itself (the adapter shows nine checks go green with path routing alone) |
| D5: `read-only` and `authoring` tokens get 403 `missing required scope mcp.tools.call` on every tools/call | `viewer-reads-document` (on both targets) | a read-only grant may call read tools over MCP (and still not write) |

Passing today, and guarding what must not regress: `engine-plus-two-clients-one-engine`
(the second engine D2 spawns exits at once), `no-extra-process-after-clients-exit`,
`first-client-causes-one-engine`, the EOF and SIGTERM exit checks,
`stale-record-replaced-by-client`, both durability checks, and on `door[adapter]`
`viewer-write-refused` (refused, today only because no MCP call is allowed) and
`revoked-token-fails-next-request`.
