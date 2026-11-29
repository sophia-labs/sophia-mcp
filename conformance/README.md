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

On each target, `door/...` means that target's native door. On the laptop that is `door[native]`, the engine itself serving the hosted shapes. `door[bare]` and the adapter fixture never count; without a native door, the door checks count as not run. Each demonstration's `notCovered` notes say what its checks do not prove; `--verbose` prints them.

A demonstration on a target reads one of:
- `green (n/n)`
- `red (k/n red)`
- `incomplete` (some checks skipped or not run)
- `not run`
- `no check yet`

Today, 1, 2, 3, 4, 5, 7, 8 and 10 have laptop checks; 3, 4, 6, 8 and 10 also name `cf-local` rows (6 has declared hosted skips only); 9 and 11 to 15 have no check yet.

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

**resolver group** (needs `--sophia`). `home/resolver-cases.json` holds one world per case: directories and files under a temporary HOME, environment names, and an optional flag. Each case expects a rule id and a directory relative to HOME. The cases cover all eight rule ids the client prints, and the precedence between every neighbouring pair of rules. Per case, the group runs:
- `sophia home --json [--profile-dir <flag>]`, giving the row `resolver-client-<case>`.
- When the engine has a `home` verb, `gardend home --json [--profile <flag>]`, giving the row `resolver-engine-<case>`. Until then that row is a skip saying "engine has no home verb yet".

Each row compares rule id and directory, and checks that resolving created no files. `resolver-cases-cover-every-client-rule` checks that the cases produce every rule the client knows.

The three `client-*-leaves-nothing-unusable` checks pass in one of two cases: no engine is left, or exactly one is left that its record names, that answers, and that the next client uses without starting a second.

## engine suite (`engine/suite.mjs`, tag `local`, under 1 s; about 5.5 s on an old engine)

- `unknown-verb-exits-2`
- `unknown-verb-boots-nothing`: no process, and nothing written under HOME or TMPDIR. The port is pinned to a free one, so an old engine that boots anyway cannot take a real port.
- `cell-verb-boots-and-answers-health`
- `record-carries-engine-version-and-storage-format`
- `sigterm-removes-record`
- `kill9-leaves-record`
- `token-create-accepts--profile` and `token-create-accepts--profile-dir`

Write fidelity, on one engine of its own, after the engine seat's scripts. The labels are fixed in engine >= c2e51a7 unless noted.
- `xml-write-over-content-keeps-marks-whole` (`write-splits-marks`): bold, italic, code, strike and underline, written fresh and over two kinds of content.
- `xml-write-replaces-empty-only-note` (`xml-write-keeps-empty-block`): a full XML write over an empty block, with the same id or another, replaces it exactly.
- `no-write-stores-a-block-id-twice` (`xml-write-keeps-empty-block`): xml and tiptapJson writes naming an id twice, insert_blocks with a present id or a new id twice, and update_blocks to a present id.
- `delete-blocks-refuses-stale-expected-revision` (`delete-blocks-ignores-revision`).
- `insert-held-id-receipt-or-refusal` (`insert-drops-held-id-silently`, fixed in engine >= 24701eb): insert_blocks under an id the document holds. The same text gets a "block-contract existing id" receipt and nothing is added. Other text is refused, naming the id and saying "nothing was inserted". The document is unchanged either way.
- `snapshot-restore-equals-the-snapshot` (`snapshot-restore-inexact`): the brief gave this row no label. Without one it would be unlabelled red on the released engine, which has no `.tiptapXml`, and that would block the released-engine CI job.

The last two map to demonstration 5, since a stale delete loses an edit and an inexact restore loses blocks. The first three are formatting and identity fidelity, not loss of confirmed content, so they are left unmapped.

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
- **Workspace socket:** `workspace-socket-without-incarnation-428`, `workspace-socket-wrong-incarnation-409`, `workspace-socket-syncs`. The incarnation comes from the `x-graph-incarnation` header of `GET <prefix>/documents/{graph}/workspace/blob`, as the hosted app and smoke test learn it.
- **Capabilities:** `me-capabilities-answers`
- **Hosted-only (`hosted`), declared skips:** `cell-sleeps-when-idle`, `cell-wakes-on-next-request`, `stale-incarnation-fenced-after-wake`

A check whose owner path does not work reports "cannot judge" instead of passing on a 404.

`prove.mjs --door-target auto` runs `door[native]` when the engine answers `/me/capabilities`. Otherwise it runs `door[bare]` (the engine at the hosted shapes) and `door[adapter]` (the engine behind `door/fixtures/door-adapter.mjs`). The adapter is a prototype: it carries no WebSocket upgrades and no `/me/capabilities`, and it lets a `graphId` argument override the path.

### local services through the door (door suite)

`prove.mjs` starts the door engine with `GARDEN_SERVICES_DIR=door/fixtures/services`. That directory holds `echo`, a stand-in service with no dependencies. It echoes the forwarded path and the graph headers, streams three events 150 ms apart at `…/events`, and long-polls at `…/poll?waitMs=`.

The rows:
- `door-service-path-same-status-as-bare`
- `door-service-path-naming-another-graph-403`: the error says "this address is bound to the graph".
- `door-service-path-without-a-graph-403`: the error says "must name it".
- `door-service-event-stream-arrives-unbuffered`: three `id:` lines, at least 200 ms apart from first to last.
- `door-service-long-poll-waits`
- `prefixed-rest-naming-another-graph-is-404`: the same document id exists in both graphs; the same graph answers 200 and the other answers 404.

These map into demonstration 8.

### cli-door group (inside the door suite; needs `--sophia`)

This group runs the claims of `scripts/sophia-door-session.sh` as checks, against the door under test. It uses a fresh HOME with no engine of its own. The door is added by URL, and the editor and viewer credentials are the role tokens.

The checks:
- `cli-door-add-with-url`
- `cli-door-login-from-stdin-stores-0600`: the token is not in `doors.toml`.
- `cli-door-login-refuses-a-token-argument`: exit 2, and the stored token is unchanged.
- `cli-door-graph-ls-via-control-plane`: needs `grammar: true`.
- `cli-door-call-graph-writes-then-reads`
- `cli-door-call-naming-another-graph-exits-4`
- `cli-door-viewer-reads` and `cli-door-viewer-write-exits-4`: the viewer token is passed in `SOPHIA_TOKEN`.
- `cli-door-graph-new-with-graphs-write-creates` (a token holding `graphs.write` creates through the control plane, and a call at the new address answers) and `cli-door-graph-new-with-a-member-token-exits-4` (both under the label `control-create`, fixed in engine >= 33c8211)
- `cli-door-closed-pipe-exits-0`: stdout is closed before the program writes.
- `cli-door-logout-then-graph-ls-fails-plainly`: exit 1, with no panic or backtrace.

They are mapped into demonstration 4.

## cli suite (`cli/suite.mjs`, tag `local`, about 1 s)

Run it as `--sophia <path>` (in `prove.mjs`, `--sophia`). Without it, the whole suite is one skip with its reason.

On a clean temporary HOME it checks, in order:
1. `doctor-on-clean-home`
2. `up-starts-one-engine`
3. `status-shows-engine`
4. `call-create-graph-then-list` (`sophia call <tool> '<json>' --json`)
5. `second-up-attaches-same-pid`
6. `mcp-over-stdio-lists-same-graph`
7. `token-new-viewer`, `token-ls-lists-without-secrets`, `token-revoke-takes-effect` (the revoked token gets 401 from the engine)
8. `connect-claude-writes-a-working-mcp-json`: run in a project directory that already has another server in `.mcp.json`. The written entry is then started and must list the graph; the existing entry must be kept; the file must be mode 600.
9. `up-withholds-key-when-not-a-terminal`: no key in piped output, and `keyWithheld: true` under `--json`.
10. `down-stops-engine`, `status-after-down-shows-no-engine`, `unknown-verb-exits-2`
11. `up-then-bare-serve-same-home`: `sophia up` on a fresh HOME, then `sophia down`, then `gardend serve` with no flags (port from `GARDEN_LOOPBACK_PORT`). It passes only if both used one directory. It is red until the engine adopts the home rule.

Steps 7 to 9 skip with a reason when the binary lacks the verb or flag.

## ride suite (`ride/suite.mjs`, tag `local`, about 1 s)

This suite needs `--vehicle <path>` (the chat client); without it the suite is one skip. The probe is `vehicle sessions --json`, which is read-only and needs no model key.

For each world, the engine starts the way the other tools would start it: `sophia up` when `--sophia` is given, else `gardend serve --profile <resolved home> --port <free>`. Then:
1. A control run with `--gardend <engine url> --key-file <home>/selfhost-key.json` records what this engine answers: a session list, or 503 "local service is not running" on an engine without the ride service.
2. The no-flag run must get the same answer.

The two worlds:
- `no-flag-ride-reaches-engine-on-non-default-port`: the home is `~/sophia` and the port is free, not 7674.
- `no-flag-ride-reaches-engine-in-app-data-home`: `~/.local/share/sophia` exists, so it is the home.

If something already listens on 7674, the check is a skip ("cannot judge").

## web suite (`web/suite.mjs`, tag `local`, about 6 s; about 33 s when it fails)

This suite needs `--engine-archive-dir <unpacked release>` (gardend with `ui/` beside it), `--sophia`, and a `require('playwright')` that resolves. Otherwise it is one skip with the reason.

The journey:
1. `sophia up --show-key` on a temporary HOME.
2. Open the link and wait for the app.
3. Create a note and type a line.
4. Reload: the line is still there.
5. Read the same line through `sophia call read_document`.

It waits with `domcontentloaded` plus explicit waits, and locators that pierce the app's shadow roots. When typing fails, it names the app's status banners and saves a screenshot in the run root (kept with `--keep`).

The suite is mapped as a "browser journey" note under demonstrations 1 and 2. The note is printed but not counted.

## fresh suite (`fresh/suite.mjs`, tag `local`, about 15 to 20 s)

This suite walks the first-run path on a machine that has nothing:

1. Build a release in the shape `release.yml` writes, from the given `sophia` and `sophia-mcp`: `sophia-mcp-v<ver>-<target>.tar.gz`, `SHA256SUMS` and `release.json`.
2. Serve that release from a local static server at GitHub's download paths.
3. Run `scripts/install.sh` with `SOPHIA_MCP_UPDATE_URL` pointing at the server, in a temporary HOME whose PATH is only `/usr/bin:/bin`.
4. With only the installed binary, check in order: `install-script-installs-both-binaries`, `doctor-on-the-fresh-machine`, `up-starts-the-engine`, `first-graph-created` (with the seconds from install start), `connect-claude-entry-answers` (one call through the written `.mcp.json` entry, in a project outside HOME), `down-stops-the-engine` and `uninstall-leaves-only-the-home`.
   - After uninstall, only the home, `~/.local/bin/{sophia,sophia-mcp}` (which uninstall tells the person to delete) and empty directories may remain.
   - Nothing may remain in TMPDIR, and no process may be left.
5. Check `tampered-release-refused-and-nothing-left`: the archive is changed by one byte, so install must refuse and leave nothing.

By default the engine is `--engine`, placed on the minimal PATH outside HOME. With `--network`, nothing is placed and `sophia up` fetches the released engine from GitHub. The first row (`mode`) and the scoreboard notes say which mode ran.

## commands suite (`commands/suite.mjs`; needs `--sophia`)

This suite reads `sophia commands --json` (schema `sophia.commands/1`). Without that verb it is one skip with a plain note. It runs last in `prove.mjs` so that each proof id can be checked against the run's own rows; `door/` means `door[native]`.

The checks:
- `manifest-parses-with-schema`
- `every-proof-names-a-passing-check` A proof in a suite this run skipped or did not run is named but not failed. So is a row that skipped in a suite whose own `<suite>-suite` skip says the run lacks its inputs. Any other skip counts as not passing.
- `every-verb-has-a-proof`: a standing rule with no label. It fails the moment any verb lacks a proof.
- `help-names-exactly-the-manifest-verbs`: `sophia --help` and each group's `--help`.
- `json-verbs-print-json`: runs only the verbs in `SAFE_JSON_VERBS`, which neither start nor change anything in an empty HOME: `home`, `status`, `doctor`, `door ls`, `logs`.

`commands/proposed-proofs.json` lists the proof ids this harness would give each verb today.

## travel suite (`travel/suite.mjs`; needs `--sophia`)

The source home is started with `sophia up`, and a graph with two documents is written there.

Engine-level checks, with no CLI:
- `engine-export-job-returns-the-graph`: `POST /graphs/{graph}/export` returns a job whose result is a TriG dump holding both documents.
- `engine-export-leaves-source-unchanged`: same documents, same RDF count, same incarnation afterwards.

CLI checks, each a plain skip until `sophia commands --json` lists `graph export` and `graph import`:
- `cli-export-file-matches-printed-sha256`
- `cli-export-leaves-source-unchanged`
- `cli-interrupted-export-leaves-no-partial-file`: SIGKILL 30 ms in. The reason says whether the CLI had already finished.
- `cli-import-into-another-home-reproduces-the-graph`: a second, separate home; two documents and the RDF count must match.
- `cli-import-onto-existing-graph-refused`: the existing graph must be unchanged.

What "my graph came back" means to a person. Each row below is red today under the open label `travel-lossy`, because v0 export is the engine's RDF dump and v0 import rebuilds the graph through tools:
- `travel-folder-and-place-survive`
- `travel-document-history-survives`: three writes at the source.
- `travel-restore-point-survives`
- `travel-artifact-survives`
- `travel-created-at-survives`

Pinned green: `travel-block-ids-and-formatting-survive` (a heading and bold).

Two more rows, each with its own label:
- `travel-export-carries-no-absolute-path` (`export-leaks-paths`): a privacy defect.
- `engine-archive-import-ends-succeeded` (`archive-import-false-failure`): imports the onboarding archive given with `--onboarding-archive` (in the engine source at `src-tauri/resources/onboarding/onboarding-v2.tar.gz`). It is started early because the route takes tens of seconds.

`graph backup` and `graph restore`, the local way a graph travels whole. The same source graph is backed up and restored into a second home:
- While the engine runs, it depends on the engine:
  - An engine with backup_graph (label `backup-graph-absent` for older ones): `backup-while-running-uses-the-engine-copy` (exit 0, `.via` names backup_graph, sha256 matches) and `backup-leaves-no-temporary-copy`. A writer keeps writing one note during the backup, and the archive is restored into a home of its own:
    - `backup-while-running-is-one-point-in-time`: every write succeeds; the copy holds a value written before the backup, and the live graph holds the last.
    - `backup-while-running-restores-every-note-it-holds`
    - `backup-while-running-keeps-the-restore-point`
    - `backup-while-running-a-write-lands-after-restore`
  - An engine without it (0.1.4, c4bae66): `backup-on-an-engine-without-backup-graph-says-upgrade` (exit 1, says upgrade, nothing left beside `--out`). It skips on newer engines.
- `backup-after-down-matches-its-printed-sha256`: after `sophia down` it exits 0, and `.sha256` equals the file's. It is its own step, with its own `--out`.
- The archive lists the manifest first and no LOCK, LOG or `.lock` files.
- `--door <url>` exits 3 for either verb.
- `restore --as <new>`. The suite asks the engine's control plane, as the CLI does, whether it lists `duplicate_graph_from_folder` (gardend >= 5126bf8), and judges by that, not by version. Such an engine copies the archive from a temporary folder outside the home; an older one places it under its own id, copies and purges, so it needs that id free.
  - In the restored home, beside the live graph the archive came from (which has moved on since): `restore-as-beside-the-live-graph-reads-the-older-copy` (exit 0, `.route` names the tool, the copy reads the backed-up text and the live graph its newer one), `restore-as-beside-leaves-the-live-graph-files-unchanged` (its files hashed before and after, LOCK and LOG left out) and `restore-as-from-folder-leaves-no-temporary-folder` (TMPDIR empty afterwards, and the engine started for it stopped again). On an older engine these three fail under `folder-dup-absent` (fixed in engine >= 5126bf8), and `restore-as-on-an-engine-without-from-folder-needs-the-id-free` judges instead: exit 3, nothing placed under graphs/, the live graph's files unchanged (it skips on newer engines). It replaced `restore-as-with-the-archive-id-taken-refuses-and-changes-nothing`.
  - `restore-as-with-the-engine-running-leaves-it-running`: the same pid runs afterwards. With the tool the copy reads; without it, exit 1 says to stop it with `sophia down` and nothing changes.
  - `restore-as-onto-a-taken-new-id-refuses`: exit 1, the home unchanged.
  - With the archive's id free, in a fresh home: `restore-as-keeps-every-note`, `restore-as-keeps-createdAt`, `restore-as-keeps-the-restore-point-and-restoring-to-it-works`, and `restore-as-leaves-no-original-and-no-engine-running`, whichever route the engine takes. The createdAt and restore-point rows carry `duplicate-drops-restore-points`. `restore-as-carries-published-operations` (`duplicate-drops-operations`, fixed in engine >= b6e11a4): an Operation published in the source before the backup is in the copy's `:projection:api`.
  - A step that fails. Only the older route places anything, so `restore-as-says-what-is-left-when-a-step-fails` runs on engines without the tool: the engine named by `--garden-bin` starts once (for the probe) and cannot start again for the copy, so exit 1 says what is left under which id. It skips on newer engines. There, `restore-as-from-folder-a-refused-copy-leaves-nothing`: an archive whose folder holds only `graph.json` (its manifest agrees, so the CLI's checks pass) is refused by the engine (`no_store`); exit 1 says nothing was restored and the temporary copy is removed, and no graph, temporary folder or engine is left.
  - `restore-as-without-an-engine-places-nothing`: exit 1, and nothing is placed.
- A second restore exits 1 and changes nothing.
- These archives exit 1 and place nothing, not even an empty `.graph-staging` directory, in a home of their own: one with a byte changed inside a file, and one whose manifest says storageFormat 99.
- The restored graph keeps its documents, folder and place, history, restore point, artifact, createdAt and block ids.
- `backup-carries-no-source-path` (`backup-carries-source-path`, fixed in engine >= c4bae66): neither archive, stopped or running, names the source home.

Demonstration 7 counts the backup and restore rows. The export and import rows are a note on it: the v0 that works through a door and loses things, with its rows still labelled. `notCovered` lists what 7 still lacks.

## web[fixed-ui] (`--ui-dir <built ui>`)

With `--ui-dir`, the browser journey runs a second time as `web[fixed-ui]`. The engine under test is hardlinked into a directory of its own, with the built UI linked beside it as `ui/` (the engine looks beside its real executable) and the archive's `services/`. `app-loads-with-the-link` checks that the served index.html is the given one. The rows carry no label.

The plain `web` run stays on the release archive's engine and its 0.1.4 UI, under `new-note-race`. That UI races a new note against the engine, so those rows pass or fail with machine load, and an unexpected pass there is not news. Both runs are notes on demonstrations 1 and 2.

## ops suite (`ops/suite.mjs`; `--engine`, optional `--engine-archive-dir` for Compute, `--ops-old-engine` for the moved-home heal)

What a local engine offers agents and services beyond documents. Every engine here runs on its own temporary profile and free port.

Generic ingest:
- `generic-ingest-refuses-a-derived-class` (`ingest-authors-derived-class`, fixed in engine >= 7fd8383): POST /emporium/ingest with the garden-pdf-source vocab's derived `PdfOriginal` is refused. It was red on 02b0cb7 and 52e88b8, where the request came back 200.
- `generic-ingest-takes-a-current-state-class`: the workflow vocab's `Operation` ingests.

Publishing an Operation: a workflow source in a code block, its `wf:Workflow` in user:rdf, and its `Operation` and `WorkflowBinding` ingested into projection:api.
- `publish-operation-owner-only`: an rdf-admin token (rdf.update, no services.manage) gets 403.
- `publish-operation-converges`: two publishes leave one Operation, and the second inserts and deletes nothing.
- `invoke-published-operation-through-door`: POST `/o/<owner>/g/<graph>/operations/<id>/invoke` returns the workflow's answer, with the release archive's Compute enabled. It skips, saying why, when no archive gives Compute.

The grapevine grant, on two graphs:
- `grapevine-grant-needs-a-graph-list`: minting it with no `--graph` is refused.
- `grapevine-grant-reads-and-updates-rdf`: judged by the token's scopes, as minted. On an engine whose grapevine grant holds `rdf.update.grapevine` (gardend >= 2f81013), the token reads the owner's conduct rule in `:user:rdf`, updates each of its four lanes (`:source:zulip`, `:source:matrix`, `:derived:grapevine`, `:grapevine:conduct`) and deletes from one. On an older engine it holds `rdf.update`, and the row checks a SPARQL query and update on its graph. Either way the other graph gets 403.
- The fence (`grapevine-grant-unfenced`, fixed in engine >= 2f81013). Each refusal is a 403 naming the grapevine lanes, and `:user:rdf` is compared before and after:
  - `grapevine-grant-cannot-write-the-owners-graph`: `:user:rdf`; the owner's rule is unchanged.
  - `grapevine-grant-cannot-write-projections`: `:projection:session`, `:projection:api`, a made-up `:grapevine:made-up`, `:source:discord`.
  - `grapevine-grant-cannot-write-the-default-graph`: INSERT DATA with no GRAPH.
  - `grapevine-grant-fence-covers-with-and-using`: `WITH <:user:rdf>`, `USING <:user:rdf>` while writing a lane, a lane quad beside a `:user:rdf` quad, and a lane of another graph id under this graph's address.
  - `grapevine-grant-cannot-clear-all`: DROP ALL, CLEAR ALL and DROP NAMED; its own lanes keep their quads.
  - `grapevine-grant-cannot-reach-ingest`: the full `/emporium/ingest` that `rdf.update` used to open gets 403, and nothing lands.
- `service-grant-only-with-owner-consent`: the `probe` fixture's manifest says `requestsGrant: grapevine`, and that alone gives it no `SOPHIA_SERVICE_GRANT` and no `SOPHIA_SERVICE_GRAPHS`. After `gardend service enable probe --grant grapevine --graph <g>` it has both.
- An operations.invoke caller (the grapevine token), against a published Operation with Compute running:
  - `operations-invoke-caller-starts-published-operation`
  - `operations-invoke-caller-cannot-write-documents`
  - `operations-invoke-caller-cannot-publish-or-stop-services`: publish, stop and start all get 403.
- `read-only-cannot-invoke`
- `capabilities-report-grant` (`capabilities-omit-grant`, fixed in engine >= e5466ee): /me/capabilities and the control plane's list_graphs both name the grant.

The supervisor, with fixture services:
- `service-after-waits-for-health`: alpha is `after: ["omega"]`, and omega answers /health only 3 s after it starts. Alpha is stopped right after boot and is started after omega; the engine log says so.
- `service-after-refuses-manual-start`: with omega stopped, starting alpha by hand is refused (400).
- `service-missing-command-unavailable`: bridge's `requires.commands` names a tool that is not on PATH. Its status is `unavailable` and names the tool.
- `service-requires-unknown-key-refused`: oddreq's `requires.python` is refused. The service is unconfigured, and the log names the unknown field.

SPARQL under a bound address (`door-sparql-unbound`, fixed in engine >= b38b22e, on all but the last row):
- `door-sparql-update-then-query-under-bound-address`: an update with no graph in its body lands in the bound graph, and a query under the same address reads it back.
- `door-sparql-body-naming-another-graph-refused`: 403, "bound to the graph".
- `door-sparql-query-scope-cannot-update`: a member token (rdf.query, no rdf.update) can query, its update gets 403, and nothing is written.
- `door-sparql-token-for-another-graph-refused`: a token limited to another graph gets 403.

A home that moved folders (`backup-carries-source-path`, fixed in engine >= c4bae66):
- `moved-home-reads-and-writes`: make a profile with two notes, an uploaded original and a restore point, stop the engine, and rename the folder. Reopened, all of them read and a write lands. No RDF literal and no record at rest names the old path; the RDF store's own LOG files are left out of the scan.
- `old-folder-paths-heal-on-save`: the same profile, written by an older engine (`--ops-old-engine`, else prove.mjs's `--old-engine`) and opened by the engine under test after the move. Reads work, and the saved note's record no longer names the old path. The row's note lists the records that still name it because they were not saved, which is expected: a save rewrites a record.

Backup while the engine runs: `backup_graph` on the control plane (POST /control/mcp). Label `backup-graph-absent`, fixed in engine >= d74cc39; older engines have no such tool.
- `backup-is-owner-only`: a member token gets -32003.
- `backup-while-running-is-consistent`: a writer keeps writing one note during the backup, and every write succeeds. The live note holds the last write.
- `backup-refuses-existing-dir`: -32000 "already exists". A relative dir is -32602.
- `backup-copy-restores-whole`: the copy, placed under graphs/ in a second home, reads all 40 notes and the restore point, and takes a write. Its busy note holds a value written before the backup, and its quad count equals the source's when the backup started.
- `backup-of-old-folder-carries-no-source-path`: a folder that an older engine wrote, backed up by the engine under test. No file in the copy names the old home. Every file is scanned, the store included.

duplicate_graph as a restore under a new id (`duplicate-drops-restore-points`, fixed in engine >= 7f57b32):
- `duplicate-carries-restore-points`: the copy lists the source's restore point, and the answer has `restorePointCount`.
- `duplicate-preserve-created-at`: `preserveCreatedAt: true` keeps the source's createdAt (also in the answer's `.createdAt`). The default stamps now.
- `restore-as-restores-to-carried-point`: restoring the copy to the carried point makes the copy read the old text while the source still reads the new. The point keeps its id.

duplicate_graph_from_folder on the control plane, profile key only (`folder-dup-absent`, fixed in engine >= 5126bf8; an older engine fails these saying it has no such tool). A graph is backed up with `backup_graph`, then moves on:
- `folder-dup-refusals-by-reason`: a member token gets -32003 `not_owner`; a relative folder, a folder without `graph.json`, one without its store, one under the home's `graphs/`, and an id that exists get -32602 with `folder_not_absolute`, `no_graph_record`, `no_store`, `folder_in_home` and `graph_exists` in `error.data.reason`. No graph is made.
- `folder-dup-carries-docs-and-restore-points`: the copy reads the documents as backed up, not the live graph's later writes; it carries the restore point with its id, and restoring the copy to it works while the live graph keeps its newer text; `preserveCreatedAt` keeps createdAt; the answer names no path of the folder.
- `folder-dup-source-unchanged`: every file of the folder hashed before and after; no scratch is left in the home.
- `folder-dup-carries-published-operations` (`duplicate-drops-operations`, fixed in engine >= b6e11a4): an Operation published before the backup is in the copy's `:projection:api`. The same holds for a live `duplicate_graph` (`duplicate-carries-published-operations`, in the duplicate group below), and through the CLI for `sophia graph restore --as` (`travel/restore-as-carries-published-operations`). On 50cd76d each copy's `:projection:api` was empty.

A failed Operation (`operation-failure-stack`, fixed in engine >= adfb62d), with the archive's Compute: a published workflow that throws, invoked through the door.
- `operation-failure-message-is-one-line`: `error.message` is the workflow's reason on one line, and `error.cause` and a runId are present.
- `operation-failure-names-no-machine-path`: the whole answer names no path. On 7f57b32 the message is the stack trace, naming Compute's files.

A service that needs the owner (`needs-owner-restarts`, fixed in engine >= 0b90b14). The `waiter` fixture exits 78 with a last line `needs-owner: <why>` until `WAITER_ROOM` is set.
- `needs-owner-exit-not-restarted`: state `needs_owner` 1.5 s after boot and 4 s later, no pid, no restarts. On 7f57b32 it restarts in a loop.
- `needs-owner-reason-in-status`: the status's `reason` is the service's line, and `gardend service status` says it.
- `needs-owner-survives-restart`: after the engine restarts it is still `needs_owner`, not started at boot.
- `enable-clears-needs-owner`: after `gardend service env set` and `gardend service enable`, it runs and no needs-owner marker is left.

Service settings on the control plane, profile key only (`settings-routes-absent`, fixed in engine >= 50cd76d): `service_enable`, `service_disable`, `service_env_set`, `service_env_unset`, `service_grant_consent`, `service_grant_withdraw`, `service_settings`, on the `probe` fixture (it requests the grapevine grant) and `omega` (it requests none).
- `settings-routes-owner-only`: each with a member token gets -32003 `not_owner`, and nothing is written.
- `consent-refuses-unrequested-grant`: consent for a service that requests no grant, or for another grant than it requests, gets -32602 `grant_not_requested`.
- `settings-files-match-verbs`: the same settings made through the calls on one profile and through `gardend service ...` on another leave byte-equal files (`.autostart`, `.env`, `.grant.json`), mode 600, after enable and again after unset, withdraw and disable.
- `env-value-never-answered`: `service_settings` names the env, and the value set is in no answer.

Ingest facts that hold today, written to stay true when a consented lane for Compute's run records lands (no label):
- `ingest-member-token-refused-rdf-update`: a plain member token, with no grant and no consent, gets 403 naming `rdf.update` on generic ingest, and nothing lands.
- `agent-core-mode-not-ingestable`: a `sophia-agent-core` Mode is refused even with the owner key (that vocab has no projection write target), and nothing lands.
- `ingest-refuses-undeclared-field`: a record with a field its vocab does not declare is refused naming the field, and nothing of the batch lands.

The runs lane (`runs-lane-absent`, fixed in engine >= b690fc0): Sophia Compute files its runs' records by the owner's consent. The grant profile `compute` is the member grant plus `emporium.ingest.runs`. The engine mints it for the service `choreograph` alone (`gardend token create` offers no such grant), once the owner runs `gardend service enable choreograph --grant compute --graph <g>`. With consent the supervisor sets `WORKFLOW_EMPORIUM_INGEST_URL` and `WORKFLOW_EMPORIUM_INGEST_BEARER`. So every lane row needs the archive's Compute (it skips, saying so, without one): the fence rows use Compute's own token, read from its environment. The rows about Compute's records also need `--grapevine <checkout>`: its `AGENT_SOURCE` is published as an agentic Operation and run with the mock model `mock:done`.
- `compute-grant-needs-consent-and-graph-list`: no compute token by hand; consent without `--graph` is refused; Compute holds no grant until the consent, then `compute` on the named graph. A consent for another service (`probe`) gives it no compute grant.
- `ingest-lane-env-engine-owned`: both names are refused by `gardend service env set` ("cannot be overridden") and by `service_env_set` (`owned_name`). Without consent Compute has neither. With consent it has the URL, and its own token as the bearer.
- `runs-lane-records-land-with-consent`: after one invoke, wf:Run and wf:AgentRun in `:user:rdf`, and agt:Session, agt:Run and agt:Turn in `:projection:session`, by SPARQL through the door.
- `runs-lane-nothing-lands-without-consent` (no label): the reply is the mock model's, and none of those land.
- `runs-lane-run-record-rdf-only`: the documents and folders are the same before and after Compute's run, and a run-record carrying a script is refused.
- `runs-lane-refuses-other-vocab`, `runs-lane-fence-localid` (a record at a Mode IRI is refused, one under `urn:sophia:wf-run:` lands), `runs-lane-no-replace-class`, `runs-lane-refuses-agent-world-approval`: each refusal names the runs lane.
- `runs-lane-token-cannot-sparql-update`: refused over MCP (-32003) and at the door (403), both naming `rdf.update`, and nothing is written.
- `runs-lane-token-limited-to-its-graphs`: ingest to another graph gets 403, and write_document there gets -32004.
- `run-doc-id-no-leading-dash` (`run-doc-id-leading-dash`, fixed in engine >= b690fc0): the owner's run-record for a workflow with no document link makes ids such as `grapevine-respond-prov`. 7f57b32 made `-prov` and `-run-wfr-abc`.
- `testimony-projections-not-authority` (open label `testimony-agent-listed`): an agt:Agent the owner files into `:projection:session` through the session vocab, set against one written into `:user:rdf`. `agent_self_image` refuses the testimony-only agent and serves the other. An agt:Mode cannot be placed in `:projection:session` from outside: SPARQL update refuses the reserved graph, and the session vocab has no Mode class. So the mode readers are seen only to serve a `:user:rdf` Mode. Red on b6e11a4: `agent_status` lists the testimony-only agent, and `status` accepts a body report for it.

## chat suite (`chat/suite.mjs`; `--tuwunel`, `--grapevine <checkout>`, `--python`, and the archive's Compute)

Local chat end to end. The engine under test supervises a Tuwunel homeserver (matrix), Grapevine and Sophia Compute, and the owner's Matrix client mentions the Agent. Nothing is reimplemented: `chat/shim.py` loads the checkout's `scripts/local_chat_run.py` and calls its `run()` the way the checkout's tests do, with Compute's mock model `mock:done` (no key, no network). Everything listens on 127.0.0.1, and nothing is downloaded. Without every input the suite is one skip that names what is missing.

Rows, from what the run saw:
- `chat-agent-replies-in-the-thread-from-its-own-user`: the reply comes from the Agent's own user, in the thread, and is the mock model's output.
- `chat-message-is-testimony-through-the-door`: SPARQL through the door finds the message as testimony.
- `chat-without-consent-grapevine-does-not-start`: stopped, and it says what to run.
- `chat-supervisor-restarts-matrix`, `-grapevine` and `-compute`: after a SIGKILL there is a new pid, and the Agent answers again.
- `chat-leaves-nothing-running`

`sophia grapevine setup | status | off`, driven as a person would, in throwaway homes (scenario `grapevine`). The verbs go only through the engine's control-plane service calls (`service_enable`, `service_disable`, `service_env_set`, `service_settings`; gardend >= 50cd76d) and write no engine file. The suite asks a probe engine's control plane whether it lists them, and judges by that:
- `grapevine-on-an-engine-without-service-calls-says-too-old`: on an engine without them (0.1.4, 7f57b32), all three verbs exit 1 saying the engine is too old for `sophia grapevine`, and no services setting is placed. It skips on newer engines. Every other row below skips on such an engine, saying why.
- `grapevine-not-installed-exits-3`: with no matrix and grapevine service folders, all three verbs exit 3 saying local chat is not installed, and nothing is placed. It needs only `--engine` and `--sophia`.
- The rest need the chat inputs. One home has Compute, a home path deep enough that the chat socket would not fit inside the profile, and a dummy `OPENROUTER_API_KEY` set by name in `services.env`:
  - `grapevine-setup-asks-consent-before-anything`: exit 2, nothing made.
  - `grapevine-setup-says-the-name-is-forever-before-the-first-start`
  - `grapevine-setup-answers-a-mention-in-the-thread`: through `scripts/matrix-ask.py`, with the mock model's output.
  - `grapevine-status-shows-services-room-and-reply`
  - `grapevine-off-stops-all-and-leaves-nothing-running`
  - `grapevine-setup-checks-the-model-key-by-name-only`: `.modelKeySet` is true, and the key's value is in no command's output.
  - `grapevine-setup-never-prints-the-password`
  - `grapevine-under-a-long-home-path`
  - Run records, a second consent (`--keep-run-records` / `--no-run-records`; with neither and no terminal, the earlier answer stands). In order:
    - `grapevine-setup-asks-run-records-consent-separately`: Grapevine's consent alone keeps none (state off, no `choreograph.grant.json`), and setup names `--keep-run-records`.
    - `grapevine-declining-withdraws-earlier-records-consent`: `--keep-run-records` writes the compute grant, and `--no-run-records` then removes it.
    - `grapevine-run-records-declined-reply-still-arrives`: the model-backed reply arrives, and 10 s later the graph holds no agt:Session or wf:Run.
    - `grapevine-run-records-kept-with-consent`: after a reply under consent, a wf:Run of grapevine.respond started after the question, realized by an agt:Run of an agt:Session. No record holds the message or reply text.
    - `grapevine-run-records-declined-are-never-filed-later` (open label `declined-runs-filed-later`): red today. After one consented reply there are two agt:Sessions: the run made while records were declined is filed once consent is given. The defect is in Sophia Compute (the released 0.1.4 has it), and its seat is fixing it.
    - `grapevine-status-says-whether-run-records-are-kept`: off before the consent, kept after, and a `run records:` line in the text.
    - `grapevine-off-withdraws-run-records-consent`: no `choreograph.grant.json` after off.
  - `grapevine-reads-no-file-of-the-chat-server`: status and setup run in a mount namespace of their own, where `services/matrix` is an empty tmpfs holding decoy `owner.json` and `provisioned.json`, as the CLI seat's `scripts/sophia-grapevine-session.sh` does it. They name the real owner and room, from the engine, and no decoy. It skips, saying so, where `unshare -m` is not permitted.
  - `grapevine-status-shows-the-homeserver-version`: the chat server line reads `running healthy (tuwunel <version>)`. `grapevine-status-shows-services-room-and-reply` also checks the owner, the homeserver and the run records' state.
  - `grapevine-run-records-unavailable-on-engine-without-compute-grant`: a Compute whose manifest requests the grapevine grant (the archive's Compute, linked, with its service.json changed), so the engine offers it no compute grant. Setup with `--keep-run-records` exits 0, says the records cannot be kept, and writes no compute grant.
  - `grapevine-without-the-status-route-says-too-old`: the checkout's commit before its matrix status route (`git archive d94ef45^`, run with the checkout's interpreter and that tree's `src` first). Setup exits 1, and status says the Grapevine is too old. It skips when that commit is not in the checkout.
  - `grapevine-settings-on-disk-unchanged-by-the-service-calls`: after setup with both consents, the matrix, grapevine and choreograph `.autostart` files read "on", `grapevine.grant.json` names the grant and the graph `grapevine`, `choreograph.grant.json` names `compute` on `grapevine`, and `matrix.env` holds the client port; after off, the three read "off" and the grant file is gone. Every one is mode 600: what `gardend service ...` writes.
- A second home without Compute: `grapevine-setup-without-compute-says-the-reply`.

No demonstration covers local Matrix chat, so these rows are unmapped. Ten (one ride suite on both chat hosts) is the vehicle client's chat host, not this.

## session suite (`session/suite.mjs`; `--compute-service <built choreograph service folder>`, optional `--engine-archive-dir`)

A headed workspace-chat session in Sophia Compute is continued, passivated and revived. The suite runs the Compute seat's driver, `session/session-continue.mjs`, and reads its lines; it does not reimplement Compute's protocol. The driver sends five messages to one session with the mock chat model `mock:text` (no key, 127.0.0.1 only, a throwaway home) and waits 75 s, so the session passivates (`idlePassivateMs` is 60 s) and the next message revives it. With `PILE=1` it sends the two messages after the idle at once. The only changes to the driver: its folders go under `$TMPDIR`, and after each answer it prints an `ANSWER` line naming the asking command and the commandId the answer carries.

Each service runs twice (plain and with `PILE=1`), and all the runs go at once. So the suite takes about 100 s, whatever else runs; `prove.mjs` starts it first, and on a full board it is the longest task. It runs only with `--compute-service`; otherwise it is one skip. The suites:
- `session[built]`: the service folder given.
- `session[0.1.4]`: the release archive's Compute, the one people have, when `--engine-archive-dir` is given too. Its continuation rows carry the open label `session-continuation-lost`: the fix (choreograph 53b0eb9) is in no release.

The rows:
- `session-first-message-answered`: the invocation's first message gets a message.completed. It passes on 0.1.4 too, so it carries no label.
- `session-follow-up-answered` and `session-prompt-answered`: a follow_up, then a prompt, to the live session.
- `session-revived-after-idle-answers`: after the idle the session's generation goes up, and messages 4 and 5 (the second to the revived generation) are answered; it does not end faulted or failed.
- `session-two-messages-to-a-passivated-session-both-answered`: with `PILE=1`, two message.completed.
- `session-answer-names-its-command` (`answer-unnamed-command`, fixed in choreograph >= 5ea326c, in no release): each message.completed for messages 2 to 5 carries the commandId that asked, and the two sent at once carry cmd-4 and cmd-5. It is red on 53b0eb9 and on 0.1.4.

On 0.1.4, messages 2, 3 and 5 get no answer (the command completes and no message.completed follows), and of the two sent at once only one is answered.

## verbs suite (`verbs/suite.mjs`; needs `--sophia`)

Small checks for the verbs no other suite proves:
- `open`: prints the link and launches no browser when stdout is not a terminal. `xdg-open`, `sensible-browser`, `x-www-browser` and `$BROWSER` are recorders that leave a mark if anything launches them.
- `logs`: no key in the output.
- `door ls`, `door use`, `door rm`: the default marker moves, and `rm` removes the token file.
- `graph info`: local, and through the engine's own address as a door, where the answer names its `/o/<owner>/g/` address.
- `mcp home`: agrees with `home`.
- `commands`: the text output names every manifest verb.
- `skill`: SKILL.md has front matter and names every verb.
- `chat`, `ride`: with no `vehicle` (PATH entries that hold one are removed), exit 3 and one line on stderr. A stand-in `vehicle` prints its arguments and environment and exits 7. Through a door logged in with a minted member token, `chat ... sessions --json` passes `sessions --json --graph <g>`, `SOPHIA_DOOR=<base>/o/<owner>/g/<g>` and the door's token as `SOPHIA_TOKEN`, removes `VEHICLE_GARDEND`, and returns 7. On the owner-key door `SOPHIA_HOME` is set and `SOPHIA_TOKEN` is not. `ride` prefixes `ride`.
- `doctor --json` has `.vehicle`.

## ride-host (`ride/host.mjs`; `--ride-suite-dir <vehicle>/conformance/ride-host`)

This runs the vehicle repo's own ride-host suite (`run.mjs`, 33 checks) against each host it ships, and its crash test (`durability.mjs`) against the durable ones. The rows keep their own verdicts.

The suites:
- `ride-host`: the reference host in memory.
- `ride-host[sqlite]`: the reference host on SQLite.
- `ride-host[worker]`: the Durable Object host under the local Workers runtime (`wrangler dev --local`). Started in its own process group and stopped as a group. It runs only when `worker-host/node_modules` exists; otherwise it is a plain skip.
- `ride-durability[sqlite]` and `ride-durability[worker]`: the crash test, with `--loops 5`.

Demonstration 10 maps the memory and SQLite rows to the laptop column, and the worker rows to the `cf-local` column. These are the first rows that column can show. A column other than the run's target is judged only from rows that ran for it here. A ref ending in `/*` stands for every row of that suite.

## running time

Ports: `freePort` takes them below the kernel's ephemeral range (20000 up to `ip_local_port_range`'s low end). A port from bind(0) sits in that range, where every outgoing connection on the machine also takes its source port, so it can be gone again before the engine binds it. `gardend serve` then exits 1 if its probe sees the port taken, and exit 2 ("gardend API setup failed: bind loopback API: Address already in use") if the port is taken after the probe; `gardend cell` on a held port shows the exit 2 directly. On either of those messages `Engine.start` takes another port and starts once more. The row's note and prove.mjs's notes say when this happened ("port moved once"). Any other early exit fails with the log's last lines, and the log is kept in `$TMPDIR/sophia-conformance-kept-logs/`.

ride-host[worker]: the start budget for the local Workers runtime is 60 s times the one-minute load per core, between one and three times. The wait stops early if wrangler exits.

Each suite (task) has its own temporary root, so its own homes and ports, and `freePort` never hands out the same port twice. `prove.mjs` runs the tasks concurrently: `--jobs 4` by default, or `--serial` for one at a time. Rows print in a fixed order whatever order the tasks finish in. The commands suite runs last, on everyone's rows. The time line shows each task, then the wall time and the mode.

How the time is kept down:
- The longest tasks start first: the worker ride host, travel, daily, fresh, web, cli.
- The ride hosts are separate tasks. The worker host's suite and its crash test share one task, because two Workers runtimes at once do not start reliably on a loaded machine. The crash tests run with `--loops 2`; the row set is the same.
- The daily rows run in concurrent groups on separate graphs, with their fixtures built once in the background.

## daily suite (`daily/suite.mjs`; needs `--sophia`)

This suite checks the everyday verbs, both locally and through the engine's own address as a door (editor token stored with `login`, viewer token passed in `SOPHIA_TOKEN`):
- `graph use`: sets the default, which `door ls` and `status` show. `--graph` and `SOPHIA_GRAPH` override it. An unlisted graph exits 1 and stores nothing. With no graph chosen, a verb exits 2 and lists the graphs.
- `doc ls`: 230 documents across pages; `--folder`; works for a viewer.
- `doc read`: a 180 KB document the engine pages; a closed pipe exits 0; a missing id exits 1; a viewer gets the same bytes.
- `doc write`: says created, then replaced. `doc read a | doc write b` is byte-identical. NUL bytes, invalid UTF-8 and more than 8 MiB are each refused with exit 1 and nothing written. A viewer exits 4.
- `doc append`: the new text lands last. A missing id exits 1 and points to `doc write`. A viewer exits 4.
- `doc rm`: needs `--yes`, and the owner deletes. An editor through the door exits 4, because a member grant has no deletes. A viewer exits 4.
- `find`: lexical search; `--semantic` says whether the index answered; works for a viewer.
- `query --json`: the engine's `sparql_query` result, compared canonically. A zero-row SELECT without a GRAPH clause puts its hint on stderr only.

The adversarial pass covers:
- ids with a space or a slash (refused cleanly);
- a title with quotes and a newline;
- a code fence holding `---`;
- empty stdin;
- two appends racing.

## update suite (`update/suite.mjs`; needs `--sophia` and `--mcp`)

`sophia mcp update` runs against a local release server, with copies of the installed binaries. The newer release's binaries are stand-ins that report the newer version and run the real binaries otherwise. The checks:
- `--check` reports the newer version and changes nothing.
- The update installs after verifying the checksum.
- Each binary stays what it was. This one is red under `update-swaps-binaries`: `sophia mcp update` replaces the `sophia` executable with the `sophia-mcp` one.
- A tampered archive is refused, both binaries are unchanged, and nothing is left behind.

The verbs suite also runs one MCP exchange (tools/list, then a list_graphs call) through `sophia mcp` and through `sophia-mcp`. Both must give identical answers.

## integrity suite (`integrity/suite.mjs`; `--old-engine` optional)

This suite makes a dozen `source_push` creates with a client-minted identity, reading the blob while each create is in flight. It checks:
- `create-keeps-the-asked-identity-under-reads`: no read sees a foreign identity, and every push is applied.
- `acknowledged-create-blob-carries-the-identity`: the blob carries the requested identity afterwards.
- `resent-acknowledged-create-keeps-content`: a re-send of an acknowledged create keeps content written since.
- `resent-stuck-create-keeps-content`: a create left stuck by `--old-engine` keeps its content after one re-send on the engine under test. Without `--old-engine` it skips.

Repair and pull, on notes that `--old-engine` left stuck. `prove.mjs` defaults the old engine to the release archive's engine, the one people have. A single old session makes all the stuck notes, and a single session of the engine under test judges them:
- `a-pull-does-not-wipe-a-note-with-a-stuck-create` (`pull-rewipes`, fixed in engine >= e267925). It runs first, before any push.
- `repair-adopts-the-client-identity`: adopted, content kept, an update under the client's identity applied, one under the foreign identity refused.
- `repair-does-not-adopt-a-named-identity`
- `a-refused-repair-names-its-error-and-is-not-re-run`: the receipt of that refused create has `effectErrorCode` `stale_document_incarnation` and `effectRetryable` false, and a later pull and push leave the note alone. Label `refused-effect-unnamed`, fixed in engine >= 0b927f5. Only the receipt fields tell engines apart; on 9a20b5e the note is also left alone.
- `repair-keeps-history-of-a-wiped-note`

The three other repair rows carry `stuck-create-repair`, fixed in engine >= 9a20b5e.

Two room rows use an editor: a websocket client on the document's room, holding the foreign identity. Both editors join before the pull row, so that nothing repairs their notes early. Label `repair-waits-for-hosted-room`, fixed in engine >= 6e71e7e.
- `repair-adopts-after-the-editor-leaves-and-fences-it`: adopted once the editor leaves, and the adoption record has `atMs` and `ledgerRevision`. A reconnect with the old identity is refused, and the client's identity opens.
- `repair-waits-while-an-editor-is-connected`: not adopted while the editor is connected, with `effectRetryable` true. Adopted after it leaves.

`a-create-survives-a-crash-before-its-identity-is-published` (label `create-crash-loses-identity`, fixed in engine >= 3877581): the engine runs with `GARDEN_SOURCE_SYNC_TEST_CRASH_AFTER_CREATE_WRITE_DOCUMENT_ID` and aborts between a create's write and the publication of its identity. After a restart, a reader's identity is the requested one, and the re-sent create is applied without `adoptedIdentity`. The seam came with the fix, so older engines skip this row rather than show it red.

`creates-stay-small-as-the-graph-grows` (label `push-replays-every-projection`, fixed in engine >= a714d11) reuses the 40-note graph of the budget row. It scales the engine seat's line for 200 notes (a create at most 300 ms and 200 KiB, the store under 64 MiB). At 40 notes the row judges the store only: each create under 200 KiB (older engines add about 1.5 MiB) and the store under 12.8 MiB. Create times are reported, not judged. On a loaded machine one create on 6e71e7e took 2 s, and the late-to-early ratio reached 3.4.

Then `offline-pull-admits-what-the-bundle-carries`: 40 one-line notes and one `source_pull` (`pull-budget-counts-store`, fixed in engine >= 6d07207). On 0.1.4 the store passes the old 32 MiB line between 30 and 40 notes.

The labels are `create-identity-window` and `create-resend-wipes`, both fixed in engine >= e267925. The rows map to demonstration 5.

## recovery suite (`recovery/suite.mjs`; needs `--sophia` and an old 0.1.4 engine)

Three notes are wiped with the 0.1.4 engine by `scripts/make-wiped-note.mjs`; the third is then repaired by the newest engine. The newest engine then serves the home, through a named door with an owner token.

The rows:
- `doctor --wiped` lists a wiped note with its snapshot and the exact restore command, and exits 1.
- `doc history` marks the wipe.
- `doc read --at` prints exactly the lost text.
- `doc restore` without `--yes` previews and changes nothing.
- An empty snapshot is refused.
- `--yes` restores the text.
- The preview exits 2 and its `.confirm` ends with `--yes --revision <n>`.
- Running that command after an edit exits 1 with "refused, nothing written", and the edit is kept. The row carries `restore-overwrites-concurrent-edit`, fixed.
- `--yes` alone on a note with content exits 1. `--yes` alone on an empty note restores it (`restore-yes-alone-on-an-empty-note-restores`, on the repaired note).
- `doc-restore-is-one-xml-write-with-the-snapshot-blocks`: `--yes --revision n --json` on the wiped two-paragraph note gives `.revision` n+1 and a `.route` naming xml. The block ids from `doc read --format xml` equal those of `doc read --at <snap> --format xml`, with no id twice and no trailing empty block.
- `doctor-ledger-places-the-wipe-before-the-repair`: for the note 0.1.4 wiped and the newest engine repaired, `--ledger` exits 1 and the signal says "before the repair at".
- `a-repaired-note-emptied-after-its-restore-is-not-flagged`: once that note is restored and then emptied with `doc write`, doctor exits 0 and lists it in `.emptiedNotFlagged`, saying "after the engine repaired its create".
- `doc-read-at-format-xml-exits-3-on-0-1-4`, on the old home.
- A pull after restoring holds on the newest engine.
- `doctor --wiped` is clean after the restores.
- A note emptied on purpose is not flagged.
- `--ledger` names the adoption, and the default signal still flags the repaired note.

`order-rule-on-0-1-4-a-restore-does-not-survive-a-pull`: on a second home that only 0.1.4 ever opened, a restored note reads empty after one pull. The row passes while that holds, carries no label, and fails if the restore ever survives, which would mean the rule no longer needs stating. The rule: upgrade the engine first, then restore.

The rows map to demonstration 5.

## tokens suite (`tokens/suite.mjs`)

This suite runs on its own engine, with the echo stand-in service. It checks the engine's round-5 claims.

Graph-limited tokens (`token create --graph A`):
- REST on another graph answers 403 "limited to the graphs A".
- MCP on another graph answers -32004.
- `list_graphs`, on `/mcp` and on `/control/mcp`, shows only A.
- `/me/capabilities` answers `graphs: ["A"]` and `graphsLimited: true`.
- A service path of B answers 403, bare and through the door.
- The workspace room of B is refused; the room of A opens.
- Five cross-graph tool probes at bare `/mcp` read nothing of B.

Expiry: a token made with `--expires 2s` gets 401 "expired" after 3 s.

`/me/api-keys`:
- POST answers 201 with the secret.
- GET never shows a secret.
- DELETE then makes the key 401.
- DELETE of an unknown id answers 404.
- A member token gets 403.

Control plane:
- It offers `list_graphs`, `create_graph` and `graph_info`.
- `create_graph` answers `address: /o/<owner>/g/<id>`, and a call there works.
- A member token's `create_graph` answers -32003.

Bound upload: `upload_artifact` at a bound address answers -32004 and names `/artifacts/G/upload`; the multipart route queues a job.

Record: `instanceId` is a UUID that changes on restart.

Mapping: the token rows go to demonstration 3; the control-plane, upload and record rows go to demonstration 8.

## known-defect labels (`known.json`)

Every label a check carries is registered in `known.json`, as `open` or as `fixed` (with `fixedIn`).
- A red on an open label is expected.
- A red on a fixed label means the tools under test are older than the fix, and the scoreboard says so.
- An open label whose check passes is printed as an UNEXPECTED PASS, since that is news.
- `--allow-known-red` lets labelled red through either way. A harness ERROR, or a red on an unlabelled check, still fails the run.

## CI (`.github/workflows/conformance.yml`)

On every push and pull request the workflow runs three jobs:
- **`build engine`** (45 min timeout). It checks out `sophia-labs/gardend` at `GARDEND_COMMIT` and builds the headless engine with the command `src-tauri/build-gardend-headless.sh` runs, plus `--locked`: `cargo build --release --locked --no-default-features --features headless --example gardend`. It installs the apt packages gardend's own `gardend-binaries.yml` installs. Two caches:
  - the finished binary, keyed on the commit, so a second run of the same commit skips the build entirely;
  - cargo registry plus target, keyed on the commit and `Cargo.lock`.
- **`built engine, only open reds allowed`**: `prove.mjs --allow-open-red`. Red on an `open` label passes; red on a `fixed` label, a harness ERROR, or an unlabelled red fails the job.
- **`released engine, known reds allowed`**: the newest prebuilt engine on `main-latest` (`GARDEND_SHA`, checked against its `.sha256`), run with `prove.mjs --only home,engine,door,cli,ride,web,fresh,travel,verbs --allow-known-red`. The commands suite is left out there: its proofs are judged on the built engine, where every verb's proofs must pass.

Neither job has the chat inputs, the release archive or the vehicle client, so the suites that need them run as a skip (in the built-engine job the chat suite still runs the `grapevine-*` rows that need only the engine and `sophia`). Run the full board locally with every input to see those.

Both prove jobs upload their JSON lines.

## Red today, and what turns it green

| defect | red checks | turns green when |
|---|---|---|
| D1: engine and client default to different homes | `same-home-no-flags`, `no-flags-client-sees-engine-graph` | one default home (green with client 0.7.0) |
| D2: a client on a served profile deletes the live record and fails | `live-record-never-removed`, `both-clients-list-same-graphs`, `record-intact-after-clients-exit`, `gardend-url-after-clients-exit`, `second-client-shares-engine` | the client attaches to a live record (green with 0.7.0) |
| D3: a SIGKILLed client leaves an engine the next client cannot use | `client-sigkill-leaves-nothing-unusable` | the next client attaches (green with 0.7.0) |
| D4: the engine does not serve `/o/{owner}/g/{graph}/…`, `/control/mcp`, `/me/capabilities` | all of `door[bare]` except the skips; on `door[adapter]`, the socket checks, `me-capabilities-answers` and `another-graph-under-prefix-refused` | the engine serves the hosted shapes itself (`door[native]`) |
| split home: `sophia` defaults to `~/sophia`, a bare `gardend serve` to `~/.local/share/sophia` | `cli/up-then-bare-serve-same-home` (resolver engine rows skip) | the engine adopts the home rule and gains `gardend home --json` |
| ride-home: `vehicle` defaults to 127.0.0.1:7674 and `~/sophia/selfhost-key.json` and reads no discovery record | both ride checks | the ride client resolves the home and reads its record |
| uninstall-leftovers: `sophia uninstall` leaves `~/.cache/sophia-mcp/update-check.json` | `fresh/uninstall-leaves-only-the-home` | uninstall also removes the update-check cache |
| D5: `read-only` and `authoring` tokens get 403 `missing required scope mcp.tools.call` | `viewer-reads-document` | a read-only grant may call read tools over MCP |
| engine predates round 1 (label `engine-round-1`) | the engine suite's checks, except `kill9-leaves-record` and `token-create-accepts--profile-dir` | round-1 engine (green) |
