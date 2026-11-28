# conformance

These are black-box checks for the local engine (`gardend`), its clients (`sophia-mcp`, `sophia`) and the hosted address shapes.

- Every suite takes binaries, or a base address plus credentials.
- Every suite runs on temporary homes and free ports. It never uses 7674: clients get `SOPHIA_MCP_LOCAL_PORT=0`.
- A full laptop run takes about 5 to 25 s.
- Needs Node 22 and no npm dependencies.

```
node conformance/prove.mjs --engine <gardend> --mcp <sophia-mcp> [--sophia <sophia>]
     [--target laptop] [--only home,engine,door,cli] [--door-target auto|bare,adapter,native]
     [--json out.jsonl] [--keep]
```

`prove.mjs` runs the suites and prints one row per check: suite, check, result, ms, `[defect]` and the reason. After the matrix it prints one line per demonstration (see below).

- With `--json` it writes JSON lines: one per check, one per demonstration and a final `summary` line.
- It exits 1 when any check is FAIL or ERROR.
- At the end it reaps everything it started and checks `/proc` for any `gardend` left from its run.
- FAIL means the contract does not hold. ERROR means the harness itself broke. A skip is declared, never faked.
- `--target` is `laptop` (the default). `cf-local` and `cf-real` need a deployment, so here they are only printed as "not run".

## demonstrations (`demonstrations.json`)

The plan has fifteen demonstrations. For each target, `demonstrations.json` maps each one to the checks that prove it, and `gaps` says what those checks leave out.

On each target, `door/...` means that target's real door. On the laptop that is `door[native]` when the engine serves the hosted shapes, else `door[bare]`. The adapter fixture never counts.

A demonstration on a target reads one of:
- `green (n/n)`
- `red (k/n red)`
- `incomplete` (some checks skipped or not run)
- `not run`
- `no check yet`

Today, 1, 2, 3, 4, 5 and 8 have laptop checks; 6 has declared hosted skips only; 7 and 9 to 15 have no check yet.

## home suite (`home/suite.mjs`, tag `local`, about 2.5 s once fixed, about 12 s on 0.6.2)

This suite proves four things: there is one Sophia per home, every tool finds it, every client shares it, and no client breaks it. An edit is durable once the engine says yes.

To run it standalone: `node conformance/home/suite.mjs --engine <gardend> --mcp <sophia-mcp>`.

Clients run with `SOPHIA_MCP_LOCAL_HEALTH_TIMEOUT=10`, so a client that cannot start fails in 10 s. `gardend` is put on `PATH`, so no flag names it.

| scenario | checks |
|---|---|
| no flags (HOME = temp dir) | `same-home-no-flags`, `no-flags-client-sees-engine-graph` |
| served engine + two clients on its profile | `live-record-never-removed`, `engine-plus-two-clients-one-engine`, `both-clients-list-same-graphs`, `record-intact-after-clients-exit`, `gardend-url-after-clients-exit`, `no-extra-process-after-clients-exit` |
| no engine, two clients | `first-client-causes-one-engine`, `second-client-shares-engine`, `after-clients-exit-nothing-unusable-left` |
| the starting client ends by EOF / SIGTERM / SIGKILL | `client-{stdin-eof,sigterm,sigkill}-leaves-nothing-unusable` |
| stale record (engine killed -9) | `stale-record-replaced-by-client` |
| durability | `confirmed-edit-survives-kill9`, `restart-replaces-stale-record` |

The three `client-*-leaves-nothing-unusable` checks pass in one of two cases: no engine is left, or exactly one is left that its record names, that answers, and that the next client uses without starting a second.

## engine suite (`engine/suite.mjs`, tag `local`, under 1 s; about 5.5 s on an old engine)

- `unknown-verb-exits-2`
- `unknown-verb-boots-nothing`: no process, and nothing written under HOME or TMPDIR. The port is pinned to a free one, so an old engine that boots anyway cannot take a real port.
- `cell-verb-boots-and-answers-health`
- `record-carries-engine-version-and-storage-format`
- `sigterm-removes-record`
- `kill9-leaves-record`
- `token-create-accepts--profile` and `token-create-accepts--profile-dir`

An engine that predates one of these behaviours fails that check with "engine predates this:" and the evidence. It is a FAIL, not an ERROR. Note that the old and new engines both report version 0.1.4, so the suite judges by behaviour, not by version.

## door suite (`door/suite.mjs`, tags `both` unless noted, under 1 s)

```
node conformance/door/suite.mjs --base <url> --owner <owner> [--graph <id>] [--other-graph <id>]
     --owner-token <t> [--editor-token <t>] --viewer-token <t>
     [--roles-as owner=...,editor=...,viewer=...] [--hooks <module.mjs>] [--mcp <sophia-mcp>]
```

Options:
- **Roles:** credentials are passed per role. `--roles-as` says which credential stands in for which role, and the first row (`credentials-for-roles`) prints it. `prove.mjs` uses the profile master key as owner, a `member` token as editor and a `read-only` token as viewer.
- **`--hooks`:** a module exporting `mint()` and `revoke(id)`. `door/local-hooks.mjs` does this with the `gardend token` CLI.
- **`--mcp`:** drives that `sophia-mcp`, unmodified, in gateway mode through the door.

The address shapes were checked against the gateway source (`routes.rs`, `graph_routes_v1.rs::strip_owner_graph_prefix`):
- `/control/mcp` and `/me/capabilities` sit at the base.
- `POST /o/{owner}/g/{graph}/activate` is answered by the gateway.
- Any other `/o/{owner}/g/{graph}/{rest}` reaches the cell as `/{rest}`. So the REST read is `<prefix>/documents/{graph}/{doc}` and the socket is `<prefix>/hocuspocus/workspace/{graph}`, which are the cell's own paths. The round-1 guesses were right.

Checks:
- **Catalogue and activation:** `catalogue-lists-graphs`, `activate-answers-ready`
- **MCP under the prefix:** `mcp-initialize-under-prefix`, `mcp-tools-list-under-prefix`
- **Owner:** `owner-writes-without-graph-argument`, `owner-reads-back-without-graph-argument`
- **Viewer:** `viewer-reads-document`, `viewer-write-refused`
- **Editor:** `editor-writes-and-reads`
- **Isolation:** `another-graph-under-prefix-refused` (a call naming `--other-graph` under this graph's prefix), `wrong-owner-gives-404`
- **Forged headers:** `client-set-identity-headers-change-nothing` (`x-pn-user-id`, `x-pn-user-role`, `x-sophia-cell-lease`)
- **Client:** `unmodified-client-through-door`
- **Tokens:** `revoked-token-fails-next-request`
- **REST:** `rest-read-under-prefix`
- **Workspace socket:** `workspace-socket-without-incarnation-428`, `workspace-socket-wrong-incarnation-409`, `workspace-socket-syncs`
- **Capabilities:** `me-capabilities-answers`
- **Hosted-only (`hosted`), declared skips:** `cell-sleeps-when-idle`, `cell-wakes-on-next-request`, `stale-incarnation-fenced-after-wake`

A check whose owner path does not work reports "cannot judge" instead of passing on a 404.

`prove.mjs --door-target auto` runs `door[native]` when the engine answers `/me/capabilities`. Otherwise it runs `door[bare]` (the engine at the hosted shapes) and `door[adapter]` (the engine behind `door/fixtures/door-adapter.mjs`). The adapter is a prototype: it carries no WebSocket upgrades and no `/me/capabilities`, and it lets a `graphId` argument override the path.

## cli suite (`cli/suite.mjs`, tag `local`, about 1 s)

Run it as `--sophia <path>` (in `prove.mjs`, `--sophia`). Without it, the whole suite is one skip with its reason.

On a clean temporary HOME it checks, in order:
1. `doctor-on-clean-home`
2. `up-starts-one-engine`
3. `status-shows-engine`
4. `call-create-graph-then-list` (`sophia call <tool> '<json>' --json`)
5. `second-up-attaches-same-pid`
6. `mcp-over-stdio-lists-same-graph`
7. `down-stops-engine`
8. `status-after-down-shows-no-engine`
9. `unknown-verb-exits-2`

## Red today, and what turns it green

| defect | red checks | turns green when |
|---|---|---|
| D1: engine and client default to different homes | `same-home-no-flags`, `no-flags-client-sees-engine-graph` | one default home (green with client 0.7.0) |
| D2: a client on a served profile deletes the live record and fails | `live-record-never-removed`, `both-clients-list-same-graphs`, `record-intact-after-clients-exit`, `gardend-url-after-clients-exit`, `second-client-shares-engine` | the client attaches to a live record (green with 0.7.0) |
| D3: a SIGKILLed client leaves an engine the next client cannot use | `client-sigkill-leaves-nothing-unusable` | the next client attaches (green with 0.7.0) |
| D4: the engine does not serve `/o/{owner}/g/{graph}/…`, `/control/mcp`, `/me/capabilities` | all of `door[bare]` except the skips; on `door[adapter]`, the socket checks, `me-capabilities-answers` and `another-graph-under-prefix-refused` | the engine serves the hosted shapes itself (`door[native]`) |
| D5: `read-only` and `authoring` tokens get 403 `missing required scope mcp.tools.call` | `viewer-reads-document` | a read-only grant may call read tools over MCP |
| engine predates round 1 | the engine suite's checks, except `kill9-leaves-record` and `token-create-accepts--profile-dir` | round-1 engine (green) |
