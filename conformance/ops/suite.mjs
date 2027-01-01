// The ops suite: what a local engine offers agents and services beyond documents. Generic ingest, publishing and
// invoking an Operation, the narrow grapevine grant and its roles, the service supervisor, SPARQL under a bound
// address, and a home that moved folders.
//
//   node conformance/ops/suite.mjs --engine <gardend> [--old-engine <gardend before c4bae66>] [--engine-archive-dir <release>]
//
// Each engine here runs on a temporary profile and free port. Services come from fixture manifests in
// ops/services/, and Compute is the release archive's services/choreograph, linked into a services directory of
// the run's own (GARDEN_SERVICES_DIR).
import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import { spawnSync } from 'node:child_process';
import { pathToFileURL, fileURLToPath } from 'node:url';
import { Engine } from '../lib/engine.mjs';
import { makeRoot, readJson, reap, run, sleep } from '../lib/proc.mjs';
import { Suite, ensure, fail, parseArgs, printMatrix, skip } from '../lib/runner.mjs';

/** Read named string constants from a Python file without importing it. */
function require_ast(python, file) {
  const r = spawnSync(python, ['-I', '-c', `import ast,json,sys
t=ast.parse(open(sys.argv[1]).read()); out={}
for n in t.body:
    if isinstance(n, ast.Assign) and isinstance(n.targets[0], ast.Name) and n.targets[0].id == 'AGENT_SOURCE':
        out['AGENT_SOURCE']=ast.literal_eval(n.value)
print(json.dumps(out))`, file], { encoding: 'utf8', timeout: 20000 });
  return r.stdout;
}

const HERE = path.dirname(fileURLToPath(import.meta.url));
const OWNER = 'user:owner';

/** A services directory holding the named fixtures (and, when given, the archive's Compute). */
function servicesDir(root, names, archiveDir) {
  const d = path.join(root, 'services'); fs.mkdirSync(d, { recursive: true });
  for (const n of names) fs.symlinkSync(path.join(HERE, 'services', n), path.join(d, n));
  const compute = archiveDir && path.join(archiveDir, 'services', 'choreograph');
  if (compute && fs.existsSync(path.join(compute, 'service.json'))) fs.symlinkSync(compute, path.join(d, 'choreograph'));
  return d;
}

/** Publish one Operation (the workflow vocab's current-state class) into a graph's :projection:api, as the owner. */
const publishOp = (e, g, id) => e.post(`/emporium/ingest/${g}`, { vocab: 'workflow', payload: { kind: 'generic', records: [
  { kind: 'Operation', localId: id, operationId: id, method: 'POST', path: `/${id}`, summary: id }] } });
/** The Operation subjects in a graph's :projection:api, by SPARQL through the door. */
const opsIn = async (e, g) => ((await e.post(`${e.door(g)}/api/sparql/query`, { query: `SELECT ?s WHERE { GRAPH <urn:mnemosyne:local:graph:${g}:projection:api> { ?s a <http://mnemosyne.dev/workflow#Operation> } }` })).json?.rows ?? []).map((b) => String(b.s));

/** An engine on a profile of its own, with the helpers the rows need. */
async function open(bin, root, name, envExtra = {}, profile = path.join(root, 'profile')) {
  const eng = new Engine({ bin, root, home: path.join(root, 'home'), profile, name, envExtra });
  await eng.start();
  const env = eng.env();
  const req = async (method, p, body, bearer = eng.key) => {
    const r = await fetch(eng.base + p, { method, headers: { authorization: `Bearer ${bearer}`, 'content-type': 'application/json' }, body: body === undefined ? undefined : JSON.stringify(body) });
    const text = await r.text(); let json; try { json = JSON.parse(text); } catch {}
    return { status: r.status, text, json };
  };
  const post = (p, body, bearer) => req('POST', p, body ?? {}, bearer);
  const mcpAt = async (p, name, args, bearer) => {
    const r = await post(p, { jsonrpc: '2.0', id: 1, method: 'tools/call', params: { name, arguments: args } }, bearer);
    const j = r.json;
    const payload = j?.result?.structuredContent ?? (() => { try { return JSON.parse(j?.result?.content?.[0]?.text ?? 'null'); } catch { return j?.result?.content?.[0]?.text; } })();
    return { status: r.status, error: j?.error ?? (j?.result?.isError ? { message: String(j.result.content?.[0]?.text ?? '') } : undefined), payload, text: r.text };
  };
  const mcp = (name, args, bearer) => mcpAt('/mcp', name, args, bearer);
  const cli = (args) => run(bin, [...args, '--profile', eng.profileDir], { env, timeoutMs: 60000 });
  const token = async (...args) => { const r = await cli(['token', 'create', '--label', `ops-${crypto.randomUUID().slice(0, 6)}`, ...args, '--json']); try { return JSON.parse(r.stdout).token; } catch { return undefined; } };
  return { eng, env, req, post, mcp, mcpAt, cli, token, door: (g) => `/o/${OWNER}/g/${g}` };
}

export async function runOps(ctx) {
  const suite = new Suite('ops', { tags: ['local'] });
  if (!ctx.engine) { await suite.scenario('ops', (t) => t.skip('ops-suite', {}, 'needs --engine')); return suite; }
  const ownRoot = !ctx.root;
  const root = ctx.root || makeRoot('sophia-ops-');
  fs.mkdirSync(root, { recursive: true });

  // ---- 1. Generic ingest authors current-state classes only, never a derived one.
  await suite.scenario('ingest', async (t) => {
    const e = await open(ctx.engine, path.join(root, 'ingest'), 'ingest');
    try {
      const G = 'ops-ingest';
      await e.mcp('create_graph', { graph_id: G, title: 'Ingest' });
      await e.mcp('write_document', { graphId: G, document_id: 'pdf-doc', content: 'a note that is not a PDF' });
      await t.check('generic-ingest-refuses-a-derived-class', { known: 'ingest-authors-derived-class' }, async () => {
        const r = await e.post(`/emporium/ingest/${G}`, { vocab: 'garden-pdf-source', payload: { kind: 'generic', records: [{
          kind: 'PdfOriginal', localId: 'forged', document: `urn:mnemosyne:local:graph:${G}:doc:pdf-doc`, documentId: 'pdf-doc',
          sha256: 'a'.repeat(64), byteLength: 1234, attestation: 'declared-source-unverified' }] } });
        const ok = r.status < 300 && r.json?.ok !== false;
        ensure(!ok, `POST /emporium/ingest with a derived PdfOriginal: HTTP ${r.status} ${r.text.slice(0, 160)}`);
        return `refused: HTTP ${r.status} ${r.text.slice(0, 120)}`;
      });
      await t.check('generic-ingest-takes-a-current-state-class', {}, async () => {
        const r = await e.post(`/emporium/ingest/${G}`, { vocab: 'workflow', payload: { kind: 'generic', records: [
          { kind: 'Operation', localId: 'ops.ingest', operationId: 'ops.ingest', method: 'POST', path: '/ops/ingest', summary: 'ingest probe' }] } });
        ensure(r.status < 300 && r.json?.ok !== false, `POST /emporium/ingest with the workflow vocab's Operation: HTTP ${r.status} ${r.text.slice(0, 160)}`);
        return `HTTP ${r.status}`;
      });
    } finally { await e.eng.stop(); }
  });

  // ---- 2. Publishing an Operation (the workflow vocab into projection:api) and invoking it through the door.
  const computeDir = ctx.archiveDir && path.join(ctx.archiveDir, 'services', 'choreograph');
  const hasCompute = Boolean(computeDir && fs.existsSync(path.join(computeDir, 'service.json')));
  const SOURCE = `export const meta = {
  name: "ops.respond",
  execution: { controller: "program", modelUse: "none", isolation: "sandbox", effects: "pure", reproducibility: "pure" },
  inputs: { type: "object", properties: { text: { type: "string" } }, required: ["text"], additionalProperties: false },
  outputs: { type: "object", properties: { reply: { type: "string" } }, required: ["reply"], additionalProperties: false },
}
phase("reply")
return { reply: "heard: " + args.text }
`;
  /** Write the workflow's source and its wf:Workflow, and return the records that publish it. */
  const workflow = async (e, G, source = SOURCE) => {
    const SOURCE = source;
    const digest = crypto.createHash('sha256').update(SOURCE).digest('hex');
    await e.mcp('write_document', { graphId: G, document_id: 'wf-respond', tiptapJson: { type: 'doc', content: [
      { type: 'codeBlock', attrs: { 'data-block-id': 'block-src', language: 'javascript' }, content: [{ type: 'text', text: SOURCE }] }] } });
    const wfUri = 'urn:sophia:wf:ops-respond';
    const up = await e.post(`${e.door(G)}/api/sparql/update`, { update: `PREFIX wf: <http://mnemosyne.dev/workflow#>
INSERT DATA { GRAPH <urn:mnemosyne:local:graph:${G}:user:rdf> { <${wfUri}> a wf:Workflow ; wf:name "ops.respond" ; wf:scriptBlock <urn:mnemosyne:local:graph:${G}:doc:wf-respond#block-src> ; wf:scriptSha256 "${digest}" . } }` });
    if (up.status >= 300) throw new Error(`setup: wf:Workflow into user:rdf: HTTP ${up.status} ${up.text.slice(0, 120)}`);
    const opSubject = `urn:mnemosyne:local:graph:${G}:projection:api:operation:ops.respond`;
    return [
      { kind: 'Operation', localId: 'ops.respond', operationId: 'ops.respond', method: 'POST', path: '/ops/respond', summary: 'Answer' },
      { kind: 'WorkflowBinding', localId: 'ops.respond', operationId: 'ops.respond', bindsOperation: opSubject, bindsWorkflow: wfUri,
        workflowName: 'ops.respond', definitionDigest: digest, executor: 'dumb', controller: 'program', modelUse: 'none',
        isolation: 'sandbox', effects: 'pure', reproducibility: 'pure', runtimeKind: 'node', minimumRole: 'editor', dangerousOps: false, mayInvokeChildren: false },
    ];
  };
  const startCompute = async (e) => {
    const en = await e.cli(['service', 'enable', 'choreograph']);
    for (let i = 0; i < 300; i++) {
      const st = (await e.req('GET', '/api/services/choreograph/status')).json;
      if (st?.healthy === true || st?.health?.ok === true || st?.state === 'healthy' || st?.state === 'running' && st?.healthy !== false && i > 5) return { ok: true, ms: i * 200 };
      await sleep(200);
    }
    return { ok: false, why: `Compute did not become healthy in 60 s (${en.stdout.trim().split('\n').slice(-1)[0] || en.stderr.trim().slice(0, 100)})` };
  };
  await suite.scenario('publish', async (t) => {
    const proot = path.join(root, 'publish');
    const e = await open(ctx.engine, proot, 'publish', { GARDEN_SERVICES_DIR: servicesDir(proot, [], ctx.archiveDir) });
    let compute;
    try {
      const G = 'ops-publish';
      await e.mcp('create_graph', { graph_id: G, title: 'Publish' });
      const records = await workflow(e, G);
      const ingest = (bearer) => e.post(`/emporium/ingest/${G}`, { vocab: 'workflow', payload: { kind: 'generic', records } }, bearer);
      await t.check('publish-operation-owner-only', {}, async () => {
        const admin = await e.token('--grant', 'rdf-admin');
        ensure(admin, 'setup: could not mint an rdf-admin token');
        const r = await ingest(admin);
        ensure(r.status === 403, `publishing with an rdf-admin token (rdf.update, no services.manage): HTTP ${r.status} ${r.text.slice(0, 140)}`);
        return `rdf-admin token: HTTP 403 ${r.text.slice(0, 100)}`;
      });
      const count = async () => {
        const q = await e.post(`${e.door(G)}/api/sparql/query`, { query: 'PREFIX wf: <http://mnemosyne.dev/workflow#> SELECT (COUNT(DISTINCT ?s) AS ?n) WHERE { GRAPH ?g { ?s a wf:Operation } }' });
        return Number(JSON.stringify(q.json ?? q.text).match(/"n"[^0-9]*([0-9]+)/)?.[1] ?? NaN);
      };
      await t.check('publish-operation-converges', {}, async () => {
        const r1 = await ingest();
        ensure(r1.status === 200, `the owner's first publish: HTTP ${r1.status} ${r1.text.slice(0, 160)}`);
        const r2 = await ingest();
        ensure(r2.status === 200, `the second publish: HTTP ${r2.status} ${r2.text.slice(0, 160)}`);
        const ins = Number(r2.text.match(/"rdfInsert":(\d+)/)?.[1] ?? NaN);
        const n = await count();
        ensure(n === 1, `after two publishes ${n} Operations (expected one)`);
        ensure(ins === 0, `the second publish inserted ${r2.text.match(/"rdfInsert":\d+,"rdfDelete":\d+/)?.[0] ?? r2.text.slice(0, 100)}`);
        return `two publishes, one Operation; the second ${r2.text.match(/"rdfInsert":\d+,"rdfDelete":\d+/)?.[0]}`;
      });
      await t.check('invoke-published-operation-through-door', {}, async () => {
        if (!hasCompute) skip('no Compute: give --engine-archive-dir with services/choreograph (the release archive has it)');
        compute = await startCompute(e);
        ensure(compute.ok, compute.why);
        const r = await e.post(`${e.door(G)}/operations/ops.respond/invoke`, { text: 'hello' });
        ensure(r.status === 200 && r.text.includes('heard: hello'), `invoke under ${e.door(G)}: HTTP ${r.status} ${r.text.slice(0, 200)}`);
        return `HTTP 200 with "heard: hello" (Compute healthy after ${compute.ms} ms)`;
      });
    } finally { if (compute) await e.cli(['service', 'disable', 'choreograph']); await e.eng.stop(); }
  });

  // ---- 3. The grapevine grant: graph-bound, owner-consented for a service, and what an operations.invoke caller can do.
  await suite.scenario('grant', async (t) => {
    const groot = path.join(root, 'grant');
    const e = await open(ctx.engine, groot, 'grant', { GARDEN_SERVICES_DIR: servicesDir(groot, ['probe'], ctx.archiveDir) });
    let compute;
    try {
      const G = 'ops-grape', O = 'ops-other';
      await e.mcp('create_graph', { graph_id: G, title: 'Grapevine' });
      await e.mcp('create_graph', { graph_id: O, title: 'Other' });
      await t.check('grapevine-grant-needs-a-graph-list', {}, async () => {
        const r = await e.cli(['token', 'create', '--label', 'gv-nograph', '--grant', 'grapevine', '--json']);
        ensure(r.code !== 0 && !/"token"/.test(r.stdout), `minting the grapevine grant with no --graph: exit ${r.code} ${r.stdout.slice(0, 80)}`);
        return `exit ${r.code}: ${(r.stderr || r.stdout).trim().split('\n')[0].slice(0, 140)}`;
      });
      const gv = await e.token('--grant', 'grapevine', '--graph', G);
      // Is the grant fenced (gardend >= 2f81013): does its token hold rdf.update.grapevine in place of rdf.update?
      const minted = await e.cli(['token', 'create', '--label', 'ops-gv-scopes', '--grant', 'grapevine', '--graph', G, '--json']);
      const scopes = (() => { try { return JSON.parse(minted.stdout).record?.scopes ?? []; } catch { return []; } })();
      const fenced = scopes.includes('rdf.update.grapevine');
      const R = `urn:mnemosyne:local:graph:${G}`, U = `${R}:user:rdf`;
      const LANES = [':source:zulip', ':source:matrix', ':derived:grapevine', ':grapevine:conduct'];
      const upd = (update, bearer = gv) => e.post(`${e.door(G)}/api/sparql/update`, { update }, bearer);
      const ins = (g) => `INSERT DATA { GRAPH <${g}> { <urn:sophia:grapevine:probe> <urn:p> "from-the-chat-edge" } }`;
      const userRdf = async () => (await e.post(`${e.door(G)}/api/sparql/query`, { query: `SELECT ?s ?p ?o WHERE { GRAPH <${U}> { ?s ?p ?o } } ORDER BY ?s ?p ?o` })).text;
      const rule = await upd(`INSERT DATA { GRAPH <${U}> { <urn:sophia:grapevine:room:r1> <http://mnemosyne.dev/grapevine#conduct> <urn:ops:c1> . <urn:ops:c1> <http://mnemosyne.dev/grapevine#maxAgentTurns> 3 } }`, e.eng.key);
      const fenceSays = (r) => r.status === 403 && /grapevine lanes \(rdf\.update\.grapevine\) refuse this update/.test(r.text);
      const F = { known: 'grapevine-grant-unfenced' };
      const unfenced = `this engine's grapevine grant holds ${scopes.filter((x) => x.startsWith('rdf.update')).join(', ') || 'no rdf.update scope'}, not rdf.update.grapevine (it predates 2f81013)`;
      const needFence = () => { ensure(gv && rule.status === 200, `setup: grapevine token ${Boolean(gv)}, the owner's rule HTTP ${rule.status}`); if (!fenced) fail(unfenced); };
      const refusedAll = async (cases) => {
        const before = await userRdf(); const bad = [];
        for (const [label, u] of cases) { const r = await upd(u); if (!fenceSays(r)) bad.push(`${label}: HTTP ${r.status} ${r.text.slice(0, 110)}`); }
        const after = await userRdf();
        ensure(!bad.length, bad.join('; '));
        ensure(before === after, ':user:rdf changed');
        return `${cases.map(([l]) => l).join(', ')}: each 403 from the grapevine lanes' fence; :user:rdf unchanged`;
      };
      await t.check('grapevine-grant-reads-and-updates-rdf', {}, async () => {
        ensure(gv, 'setup: could not mint a grapevine token for one graph');
        const oq = await e.post(`${e.door(O)}/api/sparql/query`, { query: 'ASK { ?s ?p ?o }' }, gv);
        const ou = await e.post(`${e.door(O)}/api/sparql/update`, { update: 'INSERT DATA { <urn:ops:t> <urn:ops:says> "x" }' }, gv);
        ensure(oq.status === 403 && ou.status === 403, `on another graph: query HTTP ${oq.status}, update HTTP ${ou.status}`);
        if (!fenced) {
          // Before the fence: rdf.update on its whole graph.
          const q = await e.post(`${e.door(G)}/api/sparql/query`, { query: 'ASK { ?s ?p ?o }' }, gv);
          const u = await upd('INSERT DATA { <urn:ops:t> <urn:ops:says> "testimony" }');
          ensure(q.status === 200 && u.status === 200, `on its graph: query HTTP ${q.status}, update HTTP ${u.status} ${u.text.slice(0, 100)}`);
          return `an engine whose grant holds rdf.update (${unfenced}): query and update on its graph; another graph refused (403)`;
        }
        ensure(rule.status === 200, `setup: the owner's rule into :user:rdf: HTTP ${rule.status}`);
        const read = await e.post(`${e.door(G)}/api/sparql/query`, { query: `SELECT ?o WHERE { GRAPH <${U}> { <urn:sophia:grapevine:room:r1> <http://mnemosyne.dev/grapevine#conduct> ?c . ?c ?p ?o } }` }, gv);
        ensure(read.status === 200 && String(read.json?.rows?.[0]?.o ?? '').startsWith('"3"'), `the token reads the owner's rule in :user:rdf: HTTP ${read.status} ${read.text.slice(0, 120)}`);
        const bad = [];
        for (const l of LANES) { const r = await upd(ins(R + l)); if (r.status !== 200) bad.push(`${l}: HTTP ${r.status} ${r.text.slice(0, 100)}`); }
        const del = await upd(`DELETE DATA { GRAPH <${R}:derived:grapevine> { <urn:sophia:grapevine:probe> <urn:p> "from-the-chat-edge" } }`);
        if (del.status !== 200) bad.push(`DELETE DATA from :derived:grapevine: HTTP ${del.status}`);
        ensure(!bad.length, bad.join('; '));
        return `scopes ${scopes.join(', ')}: it reads the owner's rule; updates each of ${LANES.join(', ')} and deletes from :derived:grapevine; another graph refused (403)`;
      });
      await t.check('grapevine-grant-cannot-write-the-owners-graph', F, async () => {
        needFence();
        return refusedAll([[':user:rdf', ins(U)]]);
      });
      await t.check('grapevine-grant-cannot-write-projections', F, async () => {
        needFence();
        return refusedAll([[':projection:session', ins(`${R}:projection:session`)], [':projection:api', ins(`${R}:projection:api`)], ['a made-up :grapevine:made-up', ins(`${R}:grapevine:made-up`)], [':source:discord', ins(`${R}:source:discord`)]]);
      });
      await t.check('grapevine-grant-cannot-write-the-default-graph', F, async () => {
        needFence();
        return refusedAll([['INSERT DATA with no GRAPH', 'INSERT DATA { <urn:ops:s> <urn:ops:p> "x" }']]);
      });
      await t.check('grapevine-grant-fence-covers-with-and-using', F, async () => {
        needFence();
        return refusedAll([
          ['WITH <:user:rdf> DELETE/INSERT', `WITH <${U}> DELETE { ?s <http://mnemosyne.dev/grapevine#conduct> ?c } INSERT { ?s <urn:p> "loose" } WHERE { ?s <http://mnemosyne.dev/grapevine#conduct> ?c }`],
          ['USING <:user:rdf> while writing a lane', `INSERT { GRAPH <${R}:derived:grapevine> { ?s <urn:p> ?o } } USING <${U}> WHERE { ?s <urn:p> ?o }`],
          ['a lane quad beside a :user:rdf quad', `INSERT DATA { GRAPH <${R}:derived:grapevine> { <urn:a> <urn:p> 1 } GRAPH <${U}> { <urn:a> <urn:p> 1 } }`],
          ['a lane of another graph id under this address', ins('urn:mnemosyne:local:graph:ops-other:source:zulip')],
        ]);
      });
      await t.check('grapevine-grant-cannot-clear-all', F, async () => {
        needFence();
        const own = await upd(ins(`${R}:source:zulip`));
        ensure(own.status === 200, `setup: a quad in its own :source:zulip: HTTP ${own.status}`);
        const out = await refusedAll([['DROP ALL', 'DROP ALL'], ['CLEAR ALL', 'CLEAR ALL'], ['DROP NAMED', 'DROP NAMED']]);
        const still = (await e.post(`${e.door(G)}/api/sparql/query`, { query: `ASK { GRAPH <${R}:source:zulip> { ?s ?p ?o } }` })).json?.boolean;
        ensure(still === true, 'the lanes it wrote are gone');
        return `${out}; its own lanes still hold their quads`;
      });
      await t.check('grapevine-grant-cannot-reach-ingest', F, async () => {
        needFence();
        const r = await e.post(`/emporium/ingest/${G}`, { vocab: 'workflow', payload: { kind: 'generic', records: [{ kind: 'Operation', localId: 'gv.forged', operationId: 'gv.forged', method: 'POST', path: '/gv/forged', summary: 'forged' }] } }, gv);
        const landed = (await e.post(`${e.door(G)}/api/sparql/query`, { query: `ASK { GRAPH ?g { <${R}:projection:api:operation:gv.forged> ?p ?o } }` })).json?.boolean;
        ensure(r.status === 403, `generic ingest with the grapevine token: HTTP ${r.status} ${r.text.slice(0, 140)}`);
        ensure(landed !== true, 'the Operation landed anyway');
        return `HTTP 403 ${r.text.slice(0, 110)}; nothing landed`;
      });
      await t.check('service-grant-only-with-owner-consent', {}, async () => {
        const report = async () => { for (let i = 0; i < 75; i++) { const r = await e.req('GET', '/services/probe/report'); if (r.status === 200 && r.json) return r.json; await sleep(200); } return undefined; };
        await e.cli(['service', 'enable', 'probe']);
        const before = await report();
        ensure(before, 'setup: the probe service never answered');
        ensure(before.grantEnv === null && before.graphsEnv === null, `with requestsGrant alone the service got SOPHIA_SERVICE_GRANT ${before.grantEnv}, SOPHIA_SERVICE_GRAPHS ${before.graphsEnv}`);
        await e.cli(['service', 'disable', 'probe']);
        const en = await e.cli(['service', 'enable', 'probe', '--grant', 'grapevine', '--graph', G]);
        ensure(en.code === 0, `service enable --grant grapevine --graph ${G}: exit ${en.code} ${en.stderr.trim().slice(0, 120)}`);
        let after;
        for (let i = 0; i < 25; i++) { after = await report(); if (after?.grantEnv) break; await sleep(200); }
        ensure(after?.grantEnv === 'grapevine' && String(after?.graphsEnv).split(',').includes(G), `after consent: SOPHIA_SERVICE_GRANT ${after?.grantEnv}, SOPHIA_SERVICE_GRAPHS ${after?.graphsEnv}`);
        return `requestsGrant alone: no grant; after enable --grant: SOPHIA_SERVICE_GRANT ${after.grantEnv}, SOPHIA_SERVICE_GRAPHS ${after.graphsEnv}`;
      });
      await e.cli(['service', 'disable', 'probe']);
      // The roles: a published Operation and Compute, then what a grapevine (operations.invoke) caller can do.
      const records = await workflow(e, G);
      const pub = await e.post(`/emporium/ingest/${G}`, { vocab: 'workflow', payload: { kind: 'generic', records } });
      const ro = await e.token('--grant', 'read-only');
      await t.check('operations-invoke-caller-starts-published-operation', {}, async () => {
        if (!hasCompute) skip('no Compute: give --engine-archive-dir with services/choreograph');
        ensure(pub.status === 200, `setup: publish HTTP ${pub.status} ${pub.text.slice(0, 100)}`);
        compute = await startCompute(e);
        ensure(compute.ok, compute.why);
        const r = await e.post(`${e.door(G)}/operations/ops.respond/invoke`, { text: 'from the grant' }, gv);
        ensure(r.status === 200 && r.text.includes('heard: from the grant'), `the grapevine token invokes: HTTP ${r.status} ${r.text.slice(0, 160)}`);
        return 'HTTP 200 "heard: from the grant"';
      });
      await t.check('operations-invoke-caller-cannot-write-documents', {}, async () => {
        const r = await e.mcpAt(`${e.door(G)}/mcp`, 'write_document', { document_id: 'gv-doc', content: 'not allowed' }, gv);
        const read = await e.mcp('read_document', { graphId: G, documentId: 'gv-doc' });
        ensure(r.error && !String(read.payload?.content ?? '').includes('not allowed'), `write_document with the grapevine token: ${r.error ? 'refused' : 'accepted'} (${r.text.slice(0, 140)})`);
        return `refused: ${String(r.error.message).slice(0, 100)}`;
      });
      await t.check('operations-invoke-caller-cannot-publish-or-stop-services', {}, async () => {
        const p = await e.post(`/emporium/ingest/${G}`, { vocab: 'workflow', payload: { kind: 'generic', records } }, gv);
        const st = await e.post('/api/services/choreograph/stop', {}, gv);
        const sa = await e.post('/api/services/probe/start', {}, gv);
        ensure(p.status === 403 && st.status === 403 && sa.status === 403, `publish HTTP ${p.status}, stop a service HTTP ${st.status}, start a service HTTP ${sa.status}`);
        return 'publish, stop and start: 403';
      });
      await t.check('read-only-cannot-invoke', {}, async () => {
        ensure(ro, 'setup: could not mint a read-only token');
        const r = await e.post(`${e.door(G)}/operations/ops.respond/invoke`, { text: 'x' }, ro);
        ensure(r.status === 403, `a read-only token invokes: HTTP ${r.status} ${r.text.slice(0, 140)}`);
        return `HTTP 403 ${r.text.slice(0, 100)}`;
      });
      await t.check('capabilities-report-grant', { known: 'capabilities-omit-grant' }, async () => {
        const caps = (await e.req('GET', '/me/capabilities', undefined, gv)).json;
        const lg = await e.mcpAt('/control/mcp', 'list_graphs', {}, gv);
        const rows = lg.payload?.graphs ?? lg.payload ?? [];
        const row = (Array.isArray(rows) ? rows : []).find((x) => x.graphId === G);
        ensure(caps?.grant === 'grapevine' && (caps.graphs || []).includes(G), `/me/capabilities: ${JSON.stringify({ role: caps?.role, grant: caps?.grant, graphs: caps?.graphs })}`);
        ensure(row?.grant === 'grapevine', `list_graphs: ${JSON.stringify(row ?? lg.payload).slice(0, 160)}`);
        return `/me/capabilities role ${caps.role}, grant ${caps.grant}, graphs [${caps.graphs}]; list_graphs names the grant`;
      });
    } finally { if (compute) await e.cli(['service', 'disable', 'choreograph']); await e.cli(['service', 'disable', 'probe']); await e.eng.stop(); }
  });

  // ---- 4. The supervisor: `after` for start order, `requires` that names what is missing.
  await suite.scenario('supervisor', async (t) => {
    const sroot = path.join(root, 'supervisor');
    const e = await open(ctx.engine, sroot, 'supervisor', { GARDEN_SERVICES_DIR: servicesDir(sroot, ['alpha', 'omega', 'bridge', 'oddreq']), RUST_LOG: 'info' });
    try {
      const status = async (id) => (await e.req('GET', `/api/services/${id}/status`)).json;
      const until = async (id, want, ms) => { let st; for (const end = Date.now() + ms; Date.now() < end;) { st = await status(id); if (st?.state === want) return st; await sleep(100); } return st; };
      await t.check('service-after-waits-for-health', {}, async () => {
        // omega answers /health only 3 s after it starts; alpha is `after: ["omega"]`.
        const early = await status('alpha');
        await until('alpha', 'running', 30000);
        const a = await status('alpha'), o = await status('omega');
        const log = fs.readFileSync(path.join(sroot, 'logs', 'supervisor.1.log'), 'utf8');
        ensure(early?.state !== 'running', `alpha was already running right after boot (${early?.state})`);
        ensure(/alpha: starts once omega is healthy/.test(log) || early?.state === 'stopped', `no sign alpha waited: alpha right after boot ${early?.state}`);
        ensure(a?.state === 'running' && o?.state === 'running', `alpha ${a?.state}, omega ${o?.state}`);
        ensure(/alpha: started \(pid \d+\) after omega/.test(log), 'the engine log does not say alpha started after omega');
        return `alpha ${early?.state} right after boot; started after omega was healthy`;
      });
      await t.check('service-after-refuses-manual-start', {}, async () => {
        const so = await e.post('/api/services/omega/stop');
        await e.post('/api/services/alpha/stop');
        const r = await e.post('/api/services/alpha/start');
        const st = await status('alpha');
        ensure(so.status === 200, `setup: stopping omega: HTTP ${so.status}`);
        ensure(r.status >= 400 && st?.state !== 'running', `starting alpha while omega is stopped: HTTP ${r.status} ${r.text.slice(0, 160)}; alpha ${st?.state}`);
        return `HTTP ${r.status} ${(r.json?.error ?? r.text).toString().slice(0, 120)}`;
      });
      await t.check('service-missing-command-unavailable', {}, async () => {
        const st = await status('bridge');
        const why = JSON.stringify(st);
        ensure(st?.state === 'unavailable' && /sophia-conformance-missing-tool/.test(why), `bridge (requires.commands names a missing tool): ${why.slice(0, 200)}`);
        return String(st.reason ?? st.lastError ?? why).slice(0, 140);
      });
      await t.check('service-requires-unknown-key-refused', {}, async () => {
        const st = await status('oddreq');
        const log = fs.readFileSync(path.join(sroot, 'logs', 'supervisor.1.log'), 'utf8');
        ensure(st?.state !== 'running' && st?.configured !== true, `oddreq (requires.python, an unknown key): ${JSON.stringify(st).slice(0, 160)}`);
        ensure(/unknown field `python`/.test(log), 'the engine log does not name the unknown requires key');
        return `${st?.state}; the log names: ${log.match(/unknown field `python`[^\n]*/)?.[0].slice(0, 80)}`;
      });
    } finally { for (const id of ['alpha', 'omega']) await e.post(`/api/services/${id}/stop`); await e.eng.stop(); }
  });

  // ---- 5. SPARQL under a bound address /o/<owner>/g/<graph>/api/sparql/{query,update}, with its scopes.
  await suite.scenario('door-sparql', async (t) => {
    const e = await open(ctx.engine, path.join(root, 'door-sparql'), 'door-sparql');
    try {
      const G = 'ops-door', O = 'ops-door-other';
      await e.mcp('create_graph', { graph_id: G, title: 'Door' });
      await e.mcp('create_graph', { graph_id: O, title: 'Other' });
      const D = e.door(G);
      await t.check('door-sparql-update-then-query-under-bound-address', { known: 'door-sparql-unbound' }, async () => {
        const u = await e.post(`${D}/api/sparql/update`, { update: 'INSERT DATA { <urn:ops:a> <urn:ops:b> "door" }' });
        const q = await e.post(`${D}/api/sparql/query`, { query: 'SELECT ?o WHERE { GRAPH ?g { <urn:ops:a> <urn:ops:b> ?o } }' });
        const bare = await e.post('/api/sparql/query', { graph_id: O, query: 'SELECT ?o WHERE { GRAPH ?g { <urn:ops:a> <urn:ops:b> ?o } }' });
        ensure(u.status === 200, `update under ${D} with no graph in the body: HTTP ${u.status} ${u.text.slice(0, 120)}`);
        ensure(q.status === 200 && q.text.includes('door'), `query under ${D}: HTTP ${q.status} ${q.text.slice(0, 120)}`);
        ensure(bare.status === 200 && !bare.text.includes('door'), `the other graph holds the triple: ${bare.text.slice(0, 120)}`);
        return 'the update lands in the bound graph and the query reads it back; the other graph does not hold it';
      });
      await t.check('door-sparql-body-naming-another-graph-refused', { known: 'door-sparql-unbound' }, async () => {
        const r = await e.post(`${D}/api/sparql/query`, { graph_id: O, query: 'ASK { ?s ?p ?o }' });
        ensure(r.status === 403 && /bound to the graph/.test(r.text), `a body naming ${O} under ${D}: HTTP ${r.status} ${r.text.slice(0, 120)}`);
        return `HTTP 403 ${(r.json?.error ?? '').slice(0, 100)}`;
      });
      await t.check('door-sparql-query-scope-cannot-update', { known: 'door-sparql-unbound' }, async () => {
        const member = await e.token('--grant', 'member');
        ensure(member, 'setup: could not mint a member token');
        const q = await e.post(`${D}/api/sparql/query`, { query: 'ASK { ?s ?p ?o }' }, member);
        const u = await e.post(`${D}/api/sparql/update`, { update: 'INSERT DATA { <urn:ops:m> <urn:ops:b> "member" }' }, member);
        const back = await e.post(`${D}/api/sparql/query`, { query: 'ASK { GRAPH ?g { <urn:ops:m> <urn:ops:b> "member" } }' });
        ensure(q.status === 200, `a member (rdf.query) queries: HTTP ${q.status}`);
        ensure(u.status === 403 && /rdf\.update/.test(u.text), `a member updates: HTTP ${u.status} ${u.text.slice(0, 120)}`);
        ensure(back.json?.boolean === false, 'the refused update was written anyway');
        return `query 200; update 403 (${(u.json?.error ?? '').slice(0, 80)}); nothing written`;
      });
      await t.check('door-sparql-token-for-another-graph-refused', {}, async () => {
        const onlyOther = await e.token('--grant', 'member', '--graph', O);
        const r = await e.post(`${D}/api/sparql/query`, { query: 'ASK { ?s ?p ?o }' }, onlyOther);
        ensure(r.status === 403, `a token limited to ${O} queries under ${D}: HTTP ${r.status}`);
        return `HTTP 403 ${(r.json?.error ?? '').slice(0, 100)}`;
      });
    } finally { await e.eng.stop(); }
  });

  // ---- 6. A home that moved folders: everything still reads, writes land, and nothing at rest names the old path.
  /** Files under dir (store logs aside: the RDF store's own LOG files) that hold needle. */
  const naming = (dir, needle) => { const out = []; const walk = (d) => { for (const x of fs.readdirSync(d, { withFileTypes: true })) { const p = path.join(d, x.name);
    if (x.isDirectory()) walk(p); else if (!/store\.oxigraph/.test(p) && fs.readFileSync(p).includes(needle)) out.push(path.relative(dir, p)); } }; if (fs.existsSync(dir)) walk(dir); return out; };
  /** Build a graph on `bin` in profile A: two notes, an uploaded original, a restore point. Stop, move A to B. */
  const buildAndMove = async (bin, mroot, name) => {
    const A = path.join(mroot, 'profile-a'), B = path.join(mroot, 'profile-b');
    const e = await open(bin, mroot, `${name}-a`, {}, A);
    const G = 'ops-moved';
    try {
      await e.mcp('create_graph', { graph_id: G, title: 'Moved' });
      await e.mcp('write_document', { graphId: G, document_id: 'doc-one', content: '# One\n\nfirst words' });
      await e.mcp('write_document', { graphId: G, document_id: 'doc-two', content: 'second words' });
      const src = path.join(mroot, 'note.txt'); fs.writeFileSync(src, 'an uploaded note with distinctive words');
      const up = await e.mcp('upload_artifact', { graph_id: G, file_path: src, label: 'note' });
      const job = up.payload?.jobId;
      for (let i = 0; i < 50 && job; i++) { const st = await e.mcp('get_job_status', { job_id: job }); if (/succeeded|completed|failed/.test(JSON.stringify(st.payload?.status ?? st.payload))) break; await sleep(200); }
      await e.mcp('create_restore_point', { graphId: G, label: 'before the move' });
      await sleep(1500);
    } finally { await e.eng.stop(); }
    fs.renameSync(A, B);
    return { A, B, G };
  };
  const reopen = async (bin, mroot, name, B, A, G) => {
    const e = await open(bin, mroot, `${name}-b`, {}, B);
    const ws = (await e.mcp('get_workspace', { graphId: G, depth: 3 })).payload;
    // Older engines turn an upload into a document; newer ones keep it as an artifact, listed and read apart from documents.
    const asDocument = (ws?.documents || []).map((d) => d.documentId ?? d.id).find((id) => !['doc-one', 'doc-two'].includes(id));
    const asArtifact = asDocument ? undefined : (ws?.artifacts || []).find((a) => a.title === 'note')?.id;
    const uploaded = asDocument ?? asArtifact;
    const readUpload = () => (asDocument ? e.mcp('read_document', { graphId: G, documentId: asDocument }) : e.mcp('read_artifact_text', { graphId: G, artifactId: asArtifact }));
    return {
      e,
      one: String((await e.mcp('read_document', { graphId: G, documentId: 'doc-one' })).payload?.content ?? ''),
      uploaded, upText: uploaded ? JSON.stringify((await readUpload()).payload ?? '') : '',
      points: ((await e.mcp('list_restore_points', { graphId: G })).payload?.restorePoints || []).length,
      write: await e.mcp('write_document', { graphId: G, document_id: 'doc-two', content: 'second words, edited after the move' }),
      two: async () => String((await e.mcp('read_document', { graphId: G, documentId: 'doc-two' })).payload?.content ?? ''),
      rdf: async () => { const q = await e.mcp('sparql_query', { graphId: G, query: `SELECT ?o WHERE { GRAPH ?g { ?s ?p ?o FILTER(isLiteral(?o) && CONTAINS(STR(?o), ${JSON.stringify(A)})) } } LIMIT 5` }); return q.payload?.results?.bindings ?? q.payload; },
    };
  };
  await suite.scenario('moved-home', async (t) => {
    const mroot = path.join(root, 'moved');
    await t.check('moved-home-reads-and-writes', { known: 'backup-carries-source-path' }, async () => {
      const { A, B, G } = await buildAndMove(ctx.engine, mroot, 'moved');
      const r = await reopen(ctx.engine, mroot, 'moved', B, A, G);
      try {
        ensure(r.one.includes('first words'), `doc-one after the move: ${r.one.slice(0, 80)}`);
        ensure(r.uploaded && /distinctive words/.test(r.upText), `the uploaded original after the move: ${r.uploaded ?? 'no uploaded document or artifact'} ${r.upText.slice(0, 80)}`);
        ensure(r.points > 0, 'no restore point after the move');
        ensure(!r.write.error && (await r.two()).includes('edited after the move'), `a write after the move: ${r.write.error?.message ?? 'not read back'}`);
        const rows = await r.rdf();
        ensure(Array.isArray(rows) && !rows.length, `RDF literals naming the old path: ${JSON.stringify(rows).slice(0, 160)}`);
        await sleep(1500);
      } finally { await r.e.eng.stop(); }
      const files = naming(path.join(B, 'graphs'), A);
      ensure(!files.length, `files at rest naming the old path: ${files.slice(0, 4).join(', ')}`);
      return `doc-one, the uploaded original and ${r.points} restore point read; a write landed; no RDF literal or record names the old path`;
    });
    await t.check('old-folder-paths-heal-on-save', { known: 'backup-carries-source-path' }, async () => {
      if (!ctx.oldEngine || !fs.existsSync(ctx.oldEngine)) skip('no --ops-old-engine (an engine before c4bae66) to write the old folder');
      const hroot = path.join(root, 'heal');
      const { A, B, G } = await buildAndMove(ctx.oldEngine, hroot, 'heal');
      const record = path.join(B, 'graphs', G, 'documents', 'doc-two', 'document.json');
      const before = fs.readFileSync(record).includes(A);
      const r = await reopen(ctx.engine, hroot, 'heal', B, A, G);
      try {
        ensure(r.one.includes('first words') && r.points > 0 && /distinctive words/.test(r.upText), `reads after the move: doc-one ${r.one.slice(0, 40)}, ${r.points} restore points, upload ${r.upText.slice(0, 40)}`);
        ensure(!r.write.error, `the save: ${r.write.error?.message}`);
        await sleep(1500);
      } finally { await r.e.eng.stop(); }
      ensure(before, 'setup: the old engine did not write the old path into the record (nothing to heal)');
      ensure(!fs.readFileSync(record).includes(A), "the saved document's record still names the old path");
      const unsaved = naming(path.join(B, 'graphs'), A);
      return `reads work; doc-two's record named the old path and no longer does after a save` + (unsaved.length ? `; not yet saved, still naming it: ${unsaved.join(', ')}` : '');
    });
  });

  // ---- 7. backup_graph on the control plane: a whole graph folder as of one point, while the engine runs.
  await suite.scenario('backup-running', async (t) => {
    const broot = path.join(root, 'backup-running');
    const e = await open(ctx.engine, broot, 'backup', {}, path.join(broot, 'home-a'));
    const G = 'ops-backup', N = 40;
    const backup = (args, bearer) => e.mcpAt('/control/mcp', 'backup_graph', args, bearer);
    const quads = async (x, g) => Number(String(JSON.stringify((await x.mcp('sparql_query', { graphId: g, query: 'SELECT (COUNT(*) AS ?n) WHERE { GRAPH ?g { ?s ?p ?o } }' })).payload?.results?.bindings?.[0]?.n?.value ?? '')).match(/\d+/)?.[0] ?? NaN);
    let copy, lastLive, live;
    try {
      await e.mcp('create_graph', { graph_id: G, title: 'Backup' });
      for (let i = 0; i < N; i++) await e.mcp('write_document', { graphId: G, document_id: `n${i}`, content: `# Note ${i}\n\nSome **bold** words about item ${i}.` });
      await e.mcp('create_restore_point', { graphId: G, label: 'before backup' });
      await e.mcp('write_document', { graphId: G, document_id: 'busy', content: 'busy before' });
      await t.check('backup-is-owner-only', { known: 'backup-graph-absent' }, async () => {
        const member = await e.token('--grant', 'member');
        const r = await backup({ graphId: G, dir: path.join(broot, 'by-member') }, member);
        ensure(r.error?.code === -32003 && /owner/.test(r.error.message), `backup_graph with a member token: ${String(JSON.stringify(r.error ?? r.payload)).slice(0, 160)}`);
        ensure(!fs.existsSync(path.join(broot, 'by-member')), 'a folder was written anyway');
        return `${r.error.code} ${r.error.message.slice(0, 80)}`;
      });
      await t.check('backup-while-running-is-consistent', { known: 'backup-graph-absent' }, async () => {
        let writing = true, k = 0; const results = [];
        const writer = (async () => { while (writing) { const v = `during ${k++}`; const r = await e.mcp('write_document', { graphId: G, document_id: 'busy', content: v }); results.push({ v, ok: !r.error }); } })();
        await sleep(150);
        const before = await quads(e, G);
        const dir = path.join(broot, 'copy');
        const b = await backup({ graphId: G, dir });
        await sleep(150);
        writing = false; await writer;
        ensure(!b.error, `backup_graph: ${String(JSON.stringify(b.error)).slice(0, 160)}`);
        copy = b.payload?.path ?? dir;
        ensure(fs.existsSync(path.join(copy, 'graph.json')), `no graph folder at ${b.payload?.path ?? dir}`);
        const failed = results.filter((x) => !x.ok);
        ensure(results.length && !failed.length, `${failed.length} of ${results.length} writes during the backup failed`);
        lastLive = results.at(-1).v;
        live = String((await e.mcp('read_document', { graphId: G, documentId: 'busy' })).payload?.content ?? '');
        ensure(live.includes(lastLive), `the live note reads ${live.slice(0, 60)}, the last write was ${lastLive}`);
        copy = { dir: copy, before, writes: results.length };
        return `${results.length} writes during the backup, all succeeded; the live note holds the last (${lastLive}); source quads at the start ${before}`;
      });
      await t.check('backup-refuses-existing-dir', { known: 'backup-graph-absent' }, async () => {
        ensure(copy?.dir, 'cannot judge: no backup was made');
        const r = await backup({ graphId: G, dir: copy.dir });
        const rel = await backup({ graphId: G, dir: 'relative/dir' });
        ensure(r.error?.code === -32000 && /already exists/.test(r.error.message), `a backup into the existing copy: ${String(JSON.stringify(r.error ?? r.payload)).slice(0, 160)}`);
        ensure(rel.error?.code === -32602, `a relative dir: ${String(JSON.stringify(rel.error ?? rel.payload)).slice(0, 120)}`);
        return `existing dir: ${r.error.code} "already exists"; relative dir: ${rel.error.code}`;
      });
    } finally { await e.eng.stop(); }
    await t.check('backup-copy-restores-whole', { known: 'backup-graph-absent' }, async () => {
      ensure(copy?.dir, 'cannot judge: no backup was made');
      const homeB = path.join(broot, 'home-b'); fs.mkdirSync(path.join(homeB, 'graphs'), { recursive: true });
      fs.cpSync(copy.dir, path.join(homeB, 'graphs', G), { recursive: true });
      const b = await open(ctx.engine, broot, 'backup-b', {}, homeB);
      try {
        let n = 0; for (let i = 0; i < N; i++) if (String((await b.mcp('read_document', { graphId: G, documentId: `n${i}` })).payload?.content ?? '').includes(`Note ${i}<`)) n++;
        const rps = JSON.stringify((await b.mcp('list_restore_points', { graphId: G })).payload ?? '');
        const busy = String((await b.mcp('read_document', { graphId: G, documentId: 'busy' })).payload?.content ?? '');
        const q = await quads(b, G);
        const w = await b.mcp('write_document', { graphId: G, document_id: 'after', content: 'written in the restored copy' });
        ensure(n === N, `${n} of ${N} notes read back`);
        ensure(/before backup/.test(rps), 'the restore point is missing');
        ensure(/busy before|during \d+/.test(busy) && !busy.includes(lastLive), `the copy's busy note reads ${busy.slice(0, 60)} (the live one ${lastLive})`);
        ensure(q === copy.before, `the copy holds ${q} quads; the source held ${copy.before} when the backup started`);
        ensure(!w.error, `a write in the restored copy: ${w.error?.message}`);
        return `${n} of ${N} notes, the restore point, busy reads ${busy.replace(/<[^>]+>/g, '').slice(0, 20)} (written before the backup), ${q} quads as at the start; it takes a write`;
      } finally { await b.eng.stop(); }
    });
    await t.check('backup-of-old-folder-carries-no-source-path', { known: 'backup-graph-absent' }, async () => {
      if (!ctx.oldEngine || !fs.existsSync(ctx.oldEngine)) skip('no older engine (--ops-old-engine, else --old-engine) to write the folder');
      const homeC = path.join(broot, 'home-c');
      const o = await open(ctx.oldEngine, broot, 'backup-old', {}, homeC);
      try {
        await o.mcp('create_graph', { graph_id: 'old', title: 'Old' });
        for (let i = 0; i < 3; i++) await o.mcp('write_document', { graphId: 'old', document_id: `o${i}`, content: `old ${i}` });
        const src = path.join(broot, 'up.txt'); fs.writeFileSync(src, 'an artifact');
        await o.mcp('upload_artifact', { graph_id: 'old', file_path: src }); await sleep(1500);
      } finally { await o.eng.stop(); }
      const all = (dir) => { const out = []; const walk = (d) => { for (const x of fs.readdirSync(d, { withFileTypes: true })) { const p = path.join(d, x.name); if (x.isDirectory()) walk(p); else if (fs.readFileSync(p).includes(homeC)) out.push(path.relative(dir, p)); } }; walk(dir); return out; };
      const wrote = all(path.join(homeC, 'graphs', 'old'));
      const n = await open(ctx.engine, broot, 'backup-new', {}, homeC);
      let b;
      try { b = await n.mcpAt('/control/mcp', 'backup_graph', { graphId: 'old', dir: path.join(broot, 'old-copy') }); } finally { await n.eng.stop(); }
      ensure(!b.error, `backup_graph of the old folder: ${String(JSON.stringify(b.error)).slice(0, 160)}`);
      ensure(wrote.length, 'setup: the older engine wrote no file naming its home (nothing to normalise)');
      const left = all(b.payload?.path ?? path.join(broot, 'old-copy'));
      ensure(!left.length, `files in the copy naming the old home (the store included): ${left.slice(0, 5).join(', ')}`);
      return `the old folder had ${wrote.length} files naming its home; the copy has none, the store included${b.payload?.pathsNormalised !== undefined ? ` (pathsNormalised ${JSON.stringify(b.payload.pathsNormalised)})` : ''}`;
    });
  });

  // ---- 8. duplicate_graph as a restore under a new id: restore points and, when asked, the creation time carried.
  await suite.scenario('duplicate', async (t) => {
    const e = await open(ctx.engine, path.join(root, 'duplicate'), 'duplicate');
    try {
      const S = 'ops-src';
      await e.mcp('create_graph', { graph_id: S, title: 'Source' });
      await e.mcp('write_document', { graphId: S, document_id: 'a', content: 'first version' });
      const rp = (await e.mcp('create_restore_point', { graphId: S, label: 'first' })).payload;
      const rpId = rp?.restorePointId ?? rp?.restore_point_id;
      await e.mcp('write_document', { graphId: S, document_id: 'a', content: 'second version' });
      const pubS = await publishOp(e, S, 'ops.summarize');
      await sleep(1200); // creation times are milliseconds: let a stamped-now time differ
      const dup = async (id, preserve) => (await e.mcp('duplicate_graph', { source_graph_id: S, new_graph_id: id, ...(preserve === undefined ? {} : { preserveCreatedAt: preserve }) }));
      const plain = await dup('ops-copy-plain');
      const kept = await dup('ops-copy-kept', true);
      const created = async (g) => { const lg = (await e.mcp('list_graphs', {})).payload; const row = (lg?.graphs ?? lg ?? []).find?.((x) => (x.graphId ?? x.id) === g); return String(row?.createdAt ?? ''); };
      const points = async (g) => ((await e.mcp('list_restore_points', { graphId: g })).payload?.restorePoints || []);
      await t.check('duplicate-carries-restore-points', { known: 'duplicate-drops-restore-points' }, async () => {
        ensure(!plain.error && !kept.error, `duplicate_graph: ${plain.error?.message ?? kept.error?.message}`);
        const p = await points('ops-copy-plain');
        ensure(p.some((x) => x.label === 'first'), `the copy's restore points: ${JSON.stringify(p.map((x) => x.label))}`);
        ensure(plain.payload?.restorePointCount === 1, `.restorePointCount is ${JSON.stringify(plain.payload?.restorePointCount)}`);
        return `restorePointCount ${plain.payload.restorePointCount}; the copy lists "first"`;
      });
      await t.check('duplicate-preserve-created-at', { known: 'duplicate-drops-restore-points' }, async () => {
        const src = await created(S), cp = await created('ops-copy-plain'), ck = await created('ops-copy-kept');
        ensure(src && ck === src, `preserveCreatedAt true: source ${src}, copy ${ck}`);
        ensure(cp && cp !== src, `the default stamps now: source ${src}, copy ${cp}`);
        ensure(String(kept.payload?.createdAt) === src, `the answer's .createdAt is ${kept.payload?.createdAt}`);
        return `true keeps ${src}; the default stamps ${cp}`;
      });
      await t.check('duplicate-carries-published-operations', { known: 'duplicate-drops-operations' }, async () => {
        ensure(pubS.status === 200, `setup: publishing an Operation in ${S}: HTTP ${pubS.status} ${pubS.text.slice(0, 100)}`);
        const src = await opsIn(e, S), cp = await opsIn(e, 'ops-copy-plain');
        ensure(src.length === 1, `setup: ${S} holds ${src.length} Operations`);
        ensure(cp.length === 1 && cp[0].includes(':ops-copy-plain:projection:api:operation:ops.summarize'), `the copy's :projection:api holds ${JSON.stringify(cp)}`);
        return `the copy holds ${cp[0].replace(/^<|>$/g, '')}`;
      });
      await t.check('restore-as-restores-to-carried-point', { known: 'duplicate-drops-restore-points' }, async () => {
        const p = await points('ops-copy-kept');
        const carried = p.find((x) => x.label === 'first');
        ensure(carried, 'no carried restore point in the copy');
        ensure((carried.restorePointId ?? carried.id) === rpId, `the carried point's id is ${carried.restorePointId ?? carried.id}, the source's ${rpId}`);
        const r = await e.mcp('restore_to_restore_point', { graphId: 'ops-copy-kept', restorePointId: carried.restorePointId ?? carried.id });
        ensure(!r.error, `restore_to_restore_point on the copy: ${r.error?.message}`);
        let copyA = '';
        for (let i = 0; i < 20 && !copyA.includes('first version'); i++) { await sleep(200); copyA = String((await e.mcp('read_document', { graphId: 'ops-copy-kept', documentId: 'a' })).payload?.content ?? ''); }
        const srcA = String((await e.mcp('read_document', { graphId: S, documentId: 'a' })).payload?.content ?? '');
        ensure(copyA.includes('first version'), `the copy reads ${copyA.slice(0, 80)} after the restore`);
        ensure(srcA.includes('second version'), `the source reads ${srcA.slice(0, 80)}`);
        return 'the copy reads "first version", the source "second version"; the point kept its id';
      });
    } finally { await e.eng.stop(); }
  });

  // ---- 9. A failed Operation says why in one line, and names no machine path (operation-failure-stack, fixed in
  // engine >= adfb62d; error.cause and runId came with 9c52124).
  await suite.scenario('operation-failure', async (t) => {
    const froot = path.join(root, 'operation-failure');
    const e = await open(ctx.engine, froot, 'operation-failure', { GARDEN_SERVICES_DIR: servicesDir(froot, [], ctx.archiveDir) });
    let compute, r;
    try {
      const G = 'ops-fail';
      await e.mcp('create_graph', { graph_id: G, title: 'Failing' });
      const failing = SOURCE.replace('return { reply: "heard: " + args.text }', 'throw new Error("a model provider key is required for this step: set one with gardend chat key set")');
      const records = await workflow(e, G, failing);
      const pub = await e.post(`/emporium/ingest/${G}`, { vocab: 'workflow', payload: { kind: 'generic', records } });
      if (hasCompute && pub.status === 200) { compute = await startCompute(e); if (compute.ok) r = await e.post(`${e.door(G)}/operations/ops.respond/invoke`, { text: 'hello' }); }
      const need = () => {
        if (!hasCompute) skip('no Compute: give --engine-archive-dir with services/choreograph (the release archive has it)');
        ensure(pub.status === 200, `setup: publishing the failing Operation: HTTP ${pub.status} ${pub.text.slice(0, 120)}`);
        ensure(compute?.ok, compute?.why);
        ensure(r && r.status >= 400 && r.json?.error, `invoke of a workflow that throws: HTTP ${r?.status} ${r?.text.slice(0, 160)}`);
        return r.json.error;
      };
      await t.check('operation-failure-message-is-one-line', { known: 'operation-failure-stack' }, () => {
        const err = need();
        const msg = String(err.message ?? '');
        ensure(msg && !msg.includes('\n'), `error.message has ${msg.split('\n').length} lines: ${String(JSON.stringify(msg)).slice(0, 200)}`);
        ensure(/model provider key is required/.test(msg), `error.message does not carry the workflow's reason: ${msg.slice(0, 120)}`);
        ensure(err.cause && (err.runId ?? err.cause.runId), `error.cause ${JSON.stringify(err.cause)?.slice(0, 80)}, runId ${err.runId ?? err.cause?.runId}`);
        return `HTTP ${r.status} ${err.code}: "${msg.slice(0, 100)}"; error.cause present, runId ${String(err.runId ?? err.cause.runId).slice(0, 8)}…`;
      });
      await t.check('operation-failure-names-no-machine-path', { known: 'operation-failure-stack' }, () => {
        need();
        const paths = [...new Set(r.text.match(/(file:\/\/)?\/(tmp|home|root|Users|var|usr|opt)\/[^\s"'\\)]+/g) ?? [])];
        ensure(!paths.length && !r.text.includes(froot), `the answer names ${paths.length} path(s): ${paths.slice(0, 2).join(', ').slice(0, 200)}`);
        return `the whole answer (${r.text.length} bytes, error.cause included) names no path`;
      });
    } finally { if (compute) await e.cli(['service', 'disable', 'choreograph']); await e.eng.stop(); }
  });

  // ---- 10. duplicate_graph_from_folder on the control plane (folder-dup-absent, fixed in engine >= 5126bf8): a graph made
  // from a backup folder, beside the live graph it came from.
  await suite.scenario('folder-dup', async (t) => {
    const droot = path.join(root, 'folder-dup');
    const e = await open(ctx.engine, droot, 'folder-dup');
    try {
      const control = (name, args, bearer) => e.mcpAt('/control/mcp', name, args, bearer);
      const offers = ((await e.post('/control/mcp', { jsonrpc: '2.0', id: 1, method: 'tools/list', params: {} })).json?.result?.tools ?? []).some((x) => x.name === 'duplicate_graph_from_folder');
      const why = 'this engine has no duplicate_graph_from_folder on its control plane (it predates 5126bf8)';
      const G = 'ops-notes';
      await e.mcp('create_graph', { graph_id: G, title: 'Notes' });
      await e.mcp('write_document', { graphId: G, document_id: 'a', content: 'alpha, first version' });
      await e.mcp('write_document', { graphId: G, document_id: 'b', content: 'beta note' });
      const rp0 = (await e.mcp('create_restore_point', { graphId: G, label: 'first' })).payload; const rpId = rp0?.restorePointId ?? rp0?.restore_point_id;
      await e.mcp('write_document', { graphId: G, document_id: 'a', content: 'alpha, second version' });
      const pubG = await publishOp(e, G, 'notes.summarize');
      const bk = await control('backup_graph', { graphId: G, dir: path.join(droot, 'backup') });
      const folder = bk.payload?.path;
      const hashes = (dir) => { const out = {}; const walk = (d) => { for (const x of fs.readdirSync(d, { withFileTypes: true })) { const p = path.join(d, x.name); if (x.isDirectory()) walk(p); else if (x.isFile()) out[path.relative(dir, p)] = crypto.createHash('sha256').update(fs.readFileSync(p)).digest('hex'); } }; walk(dir); return out; };
      const before = folder && fs.existsSync(folder) ? hashes(folder) : undefined;
      // The live graph moves on after the backup.
      await e.mcp('write_document', { graphId: G, document_id: 'a', content: 'alpha, third version (after the backup)' });
      await e.mcp('write_document', { graphId: G, document_id: 'c', content: 'gamma, only in the live graph' });
      const need = () => { if (!offers) fail(why); ensure(folder && before, `setup: backup_graph: ${String(JSON.stringify(bk.error ?? bk.payload)).slice(0, 120)}`); };
      await t.check('folder-dup-refusals-by-reason', { known: 'folder-dup-absent' }, async () => {
        need();
        const member = await e.token('--grant', 'member');
        const empty = path.join(droot, 'empty'); fs.mkdirSync(empty, { recursive: true });
        const noStore = path.join(droot, 'nostore'); fs.mkdirSync(noStore, { recursive: true }); fs.copyFileSync(path.join(folder, 'graph.json'), path.join(noStore, 'graph.json'));
        const cases = [
          ['not_owner', -32003, { folder, newGraphId: 'x' }, member],
          ['folder_not_absolute', -32602, { folder: 'backup/ops-notes', newGraphId: 'x' }],
          ['no_graph_record', -32602, { folder: empty, newGraphId: 'x' }],
          ['no_store', -32602, { folder: noStore, newGraphId: 'x' }],
          ['folder_in_home', -32602, { folder: path.join(e.eng.profileDir, 'graphs', G), newGraphId: 'x' }],
          ['graph_exists', -32602, { folder, newGraphId: G }],
        ];
        const bad = [], seen = [];
        for (const [reason, code, args, bearer] of cases) {
          const r = await control('duplicate_graph_from_folder', args, bearer);
          seen.push(`${reason} ${r.error?.code}`);
          if (r.error?.code !== code || r.error?.data?.reason !== reason) bad.push(`${reason}: ${String(JSON.stringify(r.error ?? r.payload)).slice(0, 140)}`);
        }
        const made = ((await e.mcp('list_graphs', {})).payload?.graphs ?? []).filter((g) => g.graphId === 'x');
        ensure(!bad.length && !made.length, `${bad.join('; ')}${made.length ? '; a graph x was made' : ''}`);
        return seen.join(', ');
      });
      let made;
      await t.check('folder-dup-carries-docs-and-restore-points', { known: 'folder-dup-absent' }, async () => {
        need();
        made = await control('duplicate_graph_from_folder', { folder, newGraphId: 'ops-notes-restored', preserveCreatedAt: true });
        ensure(!made.error, `duplicate_graph_from_folder: ${String(JSON.stringify(made.error)).slice(0, 160)}`);
        const p = made.payload, text = JSON.stringify(p);
        const read = async (g, d) => String((await e.mcp('read_document', { graphId: g, documentId: d })).payload?.content ?? '');
        const created = async (g) => String(((await e.mcp('list_graphs', {})).payload?.graphs ?? []).find((x) => x.graphId === g)?.createdAt ?? '');
        ensure(p?.documentCount === 2 && p?.restorePointCount === 1, `documentCount ${p?.documentCount}, restorePointCount ${p?.restorePointCount}`);
        ensure(!text.includes(folder) && !text.includes(droot), `the answer names the folder: ${text.slice(0, 160)}`);
        const ca = await read('ops-notes-restored', 'a'), cb = await read('ops-notes-restored', 'b'), cc = (await e.mcp('read_document', { graphId: 'ops-notes-restored', documentId: 'c' }));
        ensure(ca.includes('alpha, second version') && cb.includes('beta note') && !String(cc.payload?.content ?? '').includes('gamma'), `the copy reads a ${ca.slice(0, 60)}, b ${cb.slice(0, 40)}, c ${String(JSON.stringify(cc.payload?.content ?? cc.error?.message)).slice(0, 60)}`);
        const src = await created(G), cp = await created('ops-notes-restored');
        // One instant in either form: list_graphs answers ISO 8601, the duplicate's own answer epoch milliseconds.
        const ms = (v) => (/^\d+$/.test(String(v)) ? Number(v) : Date.parse(v));
        ensure(src && cp === src && ms(p.createdAt) === ms(src), `createdAt: source ${src}, copy ${cp}, answer ${p.createdAt}`);
        const rps = (await e.mcp('list_restore_points', { graphId: 'ops-notes-restored' })).payload?.restorePoints ?? [];
        const rp = rps.find((x) => x.label === 'first');
        ensure(rp && rp.restorePointId === rpId, `the copy's restore points ${JSON.stringify(rps.map((x) => [x.label, x.restorePointId]))}; the source's id ${rpId}`);
        const rr = await e.mcp('restore_to_restore_point', { graphId: 'ops-notes-restored', restorePointId: rp.restorePointId });
        ensure(!rr.error, `restore_to_restore_point on the copy: ${rr.error?.message}`);
        let now = '';
        for (let i = 0; i < 30 && !now.includes('first version'); i++) { await sleep(200); now = await read('ops-notes-restored', 'a'); }
        const live = await read(G, 'a');
        ensure(now.includes('alpha, first version') && live.includes('third version'), `after restoring the copy to "first": the copy reads ${now.slice(0, 60)}, the live graph ${live.slice(0, 60)}`);
        return `2 documents as backed up (not the live graph's later writes), the restore point "first" with its id, createdAt kept; restoring the copy to it reads "first version" while the live graph reads its third; the answer names no path`;
      });
      await t.check('folder-dup-carries-published-operations', { known: 'duplicate-drops-operations' }, async () => {
        need();
        ensure(made && !made.error, 'cannot judge: no copy was made');
        ensure(pubG.status === 200, `setup: publishing an Operation: HTTP ${pubG.status} ${pubG.text.slice(0, 100)}`);
        const cp = await opsIn(e, 'ops-notes-restored');
        ensure(cp.length === 1 && cp[0].includes(':ops-notes-restored:projection:api:operation:notes.summarize'), `the copy's :projection:api holds ${JSON.stringify(cp)} (the source ${JSON.stringify(await opsIn(e, G))})`);
        return `the copy from the folder holds ${cp[0].replace(/^<|>$/g, '')}`;
      });
      await t.check('folder-dup-source-unchanged', { known: 'folder-dup-absent' }, () => {
        need();
        ensure(made && !made.error, 'cannot judge: no copy was made');
        const after = hashes(folder);
        const keys = [...new Set([...Object.keys(before), ...Object.keys(after)])];
        const changed = keys.filter((k) => before[k] !== after[k]);
        ensure(!changed.length, `${changed.length} of ${keys.length} files of the folder changed: ${changed.slice(0, 4).join(', ')}`);
        const scratch = path.join(e.eng.profileDir, '.folder-duplicates');
        const left = fs.existsSync(scratch) ? fs.readdirSync(scratch) : [];
        ensure(!left.length, `left in the home: .folder-duplicates/${left.join(', ')}`);
        return `${keys.length} files hashed before and after: all the same`;
      });
    } finally { await e.eng.stop(); }
  });

  // ---- 11. A service that needs the owner exits 78 with a last line `needs-owner: <why>` (needs-owner-restarts, fixed in
  // engine >= 0b90b14): not restarted, the reason in its status, still so after a restart, cleared by enable.
  await suite.scenario('needs-owner', async (t) => {
    const nroot = path.join(root, 'needs-owner');
    const svc = servicesDir(nroot, ['waiter']);
    const profile = path.join(nroot, 'profile');
    let e = await open(ctx.engine, nroot, 'needs-owner', { GARDEN_SERVICES_DIR: svc }, profile);
    const REASON = 'no room is set: gardend service env set WAITER_ROOM --service waiter';
    const status = async () => (await e.req('GET', '/api/services/waiter/status')).json ?? {};
    const brief = (st) => JSON.stringify({ state: st.state, pid: st.pid, restarts: st.restarts, reason: st.reason, lastError: st.lastError });
    try {
      await sleep(1500);
      const first = await status();
      await sleep(4000);
      const later = await status();
      await t.check('needs-owner-exit-not-restarted', { known: 'needs-owner-restarts' }, () => {
        ensure(first.state === 'needs_owner' && later.state === 'needs_owner' && !later.pid && !(later.restarts > 0), `1.5 s after boot ${brief(first)}; 4 s later ${brief(later)}`);
        return `needs_owner 1.5 s after boot and 4 s later, restarts ${later.restarts ?? 0}, no pid`;
      });
      await t.check('needs-owner-reason-in-status', { known: 'needs-owner-restarts' }, async () => {
        const said = await e.cli(['service', 'status', 'waiter']);
        ensure(later.reason === REASON, `status .reason is ${JSON.stringify(later.reason)}; the service said "needs-owner: ${REASON}"`);
        ensure(said.stdout.includes(`needs the owner: ${REASON}`), `gardend service status waiter: ${said.stdout.trim().slice(0, 200)}`);
        return `state needs_owner, reason "${REASON}"; \`gardend service status\` says it too`;
      });
      await e.eng.stop();
      e = await open(ctx.engine, nroot, 'needs-owner-again', { GARDEN_SERVICES_DIR: svc }, profile);
      await sleep(1500);
      const again = await status();
      await t.check('needs-owner-survives-restart', { known: 'needs-owner-restarts' }, () => {
        ensure(again.state === 'needs_owner' && again.reason === REASON && !again.pid, `after the engine restarts: ${brief(again)}`);
        return `after the engine restarts: needs_owner with its reason, not started at boot`;
      });
      await t.check('enable-clears-needs-owner', { known: 'needs-owner-restarts' }, async () => {
        const set = await run(ctx.engine, ['service', 'env', 'set', 'WAITER_ROOM', '--service', 'waiter', '--profile', profile], { env: e.env, input: '!room:local', timeoutMs: 30000 });
        ensure(set.code === 0, `gardend service env set: exit ${set.code} ${set.stderr.slice(0, 120)}`);
        const en = await e.cli(['service', 'enable', 'waiter']);
        let st = {};
        for (let i = 0; i < 50 && st.state !== 'running'; i++) { await sleep(200); st = await status(); }
        const marker = fs.readdirSync(path.join(profile, 'services')).filter((f) => /needs-owner/.test(f));
        ensure(st.state === 'running' && st.pid && !st.reason, `after env set and enable: ${brief(st)} (${en.stdout.trim().split('\n').pop()})`);
        ensure(!marker.length, `still on disk: ${marker.join(', ')}`);
        return `running (pid ${st.pid}), no reason, no needs-owner marker left`;
      });
    } finally { await e.post('/api/services/waiter/stop'); await e.eng.stop(); }
  });

  // ---- 12. Service settings on the control plane, profile key only (settings-routes-absent, fixed in engine >= 50cd76d):
  // the files they write are what the `gardend service ...` verbs write.
  await suite.scenario('settings-routes', async (t) => {
    const sroot = path.join(root, 'settings-routes');
    const svc = servicesDir(sroot, ['probe', 'omega']);
    const A = await open(ctx.engine, path.join(sroot, 'a'), 'settings-routes', { GARDEN_SERVICES_DIR: svc });
    const B = await open(ctx.engine, path.join(sroot, 'b'), 'settings-verbs', { GARDEN_SERVICES_DIR: svc });
    const SECRET = `matrix.example-${crypto.randomUUID().slice(0, 8)}`;
    const answers = [];
    const control = async (name, args, bearer) => { const r = await A.mcpAt('/control/mcp', name, args, bearer); answers.push(r.text); return r; };
    try {
      const TOOLS = ['service_enable', 'service_disable', 'service_env_set', 'service_env_unset', 'service_grant_consent', 'service_grant_withdraw', 'service_settings'];
      const listed = ((await A.post('/control/mcp', { jsonrpc: '2.0', id: 1, method: 'tools/list', params: {} })).json?.result?.tools ?? []).map((x) => x.name);
      const missing = TOOLS.filter((x) => !listed.includes(x));
      const need = () => { if (missing.length) fail(`this engine has no ${missing.join(', ')} on its control plane (it predates 50cd76d)`); };
      await t.check('settings-routes-owner-only', { known: 'settings-routes-absent' }, async () => {
        need();
        const member = await A.token('--grant', 'member');
        const args = { serviceId: 'probe', name: 'MATRIX_CLIENT_PORT', value: '1', grant: 'grapevine', graphs: ['notes'] };
        const bad = [];
        for (const tool of TOOLS) { const r = await control(tool, args, member); if (r.error?.code !== -32003 || r.error?.data?.reason !== 'not_owner') bad.push(`${tool}: ${String(JSON.stringify(r.error ?? r.payload)).slice(0, 100)}`); }
        ensure(!bad.length, bad.join('; '));
        ensure(!fs.existsSync(path.join(A.eng.profileDir, 'services', 'probe.autostart')) && !fs.existsSync(path.join(A.eng.profileDir, 'services', 'probe.env')), 'a member call left a settings file');
        return `all ${TOOLS.length} calls with a member token: -32003 not_owner, nothing written`;
      });
      await t.check('consent-refuses-unrequested-grant', { known: 'settings-routes-absent' }, async () => {
        need();
        const plain = await control('service_grant_consent', { serviceId: 'omega', grant: 'grapevine', graphs: ['notes'] });
        const other = await control('service_grant_consent', { serviceId: 'probe', grant: 'member', graphs: ['notes'] });
        const ok = (r) => r.error?.code === -32602 && r.error?.data?.reason === 'grant_not_requested';
        ensure(ok(plain) && ok(other), `a service whose manifest requests no grant: ${String(JSON.stringify(plain.error ?? plain.payload)).slice(0, 120)}; another grant than requested: ${String(JSON.stringify(other.error ?? other.payload)).slice(0, 120)}`);
        ensure(!fs.existsSync(path.join(A.eng.profileDir, 'services', 'omega.grant.json')) && !fs.existsSync(path.join(A.eng.profileDir, 'services', 'probe.grant.json')), 'a refused consent left a grant file');
        return `-32602 grant_not_requested for both: "${plain.error.message.slice(0, 80)}"`;
      });
      const files = ['probe.autostart', 'probe.env', 'probe.grant.json'];
      const read = (e) => Object.fromEntries(files.map((f) => { const p = path.join(e.eng.profileDir, 'services', f); return [f, fs.existsSync(p) ? { text: fs.readFileSync(p, 'utf8'), mode: (fs.statSync(p).mode & 0o777).toString(8) } : null]; }));
      let settings;
      await t.check('settings-files-match-verbs', { known: 'settings-routes-absent' }, async () => {
        need();
        const calls = [
          ['service_env_set', { serviceId: 'probe', name: 'MATRIX_SERVER_NAME', value: SECRET }],
          ['service_env_set', { serviceId: 'probe', name: 'MATRIX_CLIENT_PORT', value: '8448' }],
          ['service_grant_consent', { serviceId: 'probe', grant: 'grapevine', graphs: ['notes'] }],
          ['service_enable', { serviceId: 'probe', grant: 'grapevine', graphs: ['notes'] }],
        ];
        for (const [n, a] of calls) { const r = await control(n, a); ensure(!r.error, `${n}: ${String(JSON.stringify(r.error)).slice(0, 140)}`); }
        settings = await control('service_settings', { serviceId: 'probe' });
        const verb = async (args, input) => { const r = await run(ctx.engine, [...args, '--profile', B.eng.profileDir], { env: B.env, input, timeoutMs: 30000 }); ensure(r.code === 0, `gardend ${args.join(' ')}: exit ${r.code} ${r.stderr.slice(0, 120)}`); };
        await verb(['service', 'env', 'set', 'MATRIX_SERVER_NAME', '--service', 'probe'], SECRET);
        await verb(['service', 'env', 'set', 'MATRIX_CLIENT_PORT', '--service', 'probe'], '8448');
        await verb(['service', 'enable', 'probe', '--grant', 'grapevine', '--graph', 'notes']);
        const ra = read(A), rb = read(B);
        const diff1 = files.filter((f) => JSON.stringify(ra[f]) !== JSON.stringify(rb[f]) || !ra[f] || ra[f].mode !== '600');
        for (const [n, a] of [['service_env_unset', { serviceId: 'probe', name: 'MATRIX_CLIENT_PORT' }], ['service_grant_withdraw', { serviceId: 'probe' }], ['service_disable', { serviceId: 'probe' }]]) { const r = await control(n, a); ensure(!r.error, `${n}: ${String(JSON.stringify(r.error)).slice(0, 140)}`); }
        await verb(['service', 'env', 'unset', 'MATRIX_CLIENT_PORT', '--service', 'probe']);
        await verb(['service', 'disable', 'probe']);
        const da = read(A), db = read(B);
        const diff2 = files.filter((f) => JSON.stringify(da[f]) !== JSON.stringify(db[f]) || (da[f] && da[f].mode !== '600'));
        const show = (x) => String(JSON.stringify(Object.fromEntries(Object.entries(x).map(([f, v]) => [f, v && { ...v, text: v.text.replace(SECRET, '<value>').slice(-60) }])))).slice(0, 300);
        ensure(ra['probe.autostart']?.text === 'on\n' && /^MATRIX_CLIENT_PORT=8448$/m.test(ra['probe.env']?.text ?? ''), `after enable: ${show(ra)}`);
        ensure(!/MATRIX_CLIENT_PORT/.test(da['probe.env']?.text ?? '') && /^MATRIX_SERVER_NAME=/m.test(da['probe.env']?.text ?? ''), `after unset, probe.env: ${show(da)}`);
        ensure(!diff1.length, `after enable, the calls and the verbs differ (or not mode 600) in ${diff1.join(', ')}: calls ${show(ra)}; verbs ${show(rb)}`);
        ensure(!diff2.length && da['probe.autostart']?.text === 'off\n' && !da['probe.grant.json'], `after disable they differ in ${diff2.join(', ')}: calls ${show(da)}; verbs ${show(db)}`);
        return `after enable: ${files.join(', ')} byte-equal to the verbs', mode 600 (autostart "on"); after unset, withdraw and disable: autostart "off", no grant file, env without the port, equal again`;
      });
      await t.check('env-value-never-answered', { known: 'settings-routes-absent' }, () => {
        need();
        ensure(settings && !settings.error, `cannot judge: service_settings ${String(JSON.stringify(settings?.error)).slice(0, 100)}`);
        const names = JSON.stringify(settings.payload);
        ensure(/MATRIX_SERVER_NAME/.test(names), `service_settings does not name MATRIX_SERVER_NAME: ${names.slice(0, 160)}`);
        const hits = answers.filter((x) => x.includes(SECRET)).length;
        ensure(!hits, `the value appears in ${hits} of ${answers.length} answers`);
        return `service_settings names the env (${(settings.payload?.services?.[0]?.env ?? []).join(', ')}), and the value is in none of ${answers.length} answers`;
      });
    } finally { for (const e of [A, B]) { await e.post('/api/services/probe/stop'); await e.eng.stop(); } }
  });

  // ---- 13. Ingest facts that hold today and must stay true when a consented lane for Compute's run records lands:
  // each is about a caller or a record that no lane admits.
  await suite.scenario('ingest-fence', async (t) => {
    const e = await open(ctx.engine, path.join(root, 'ingest-fence'), 'ingest-fence');
    try {
      const G = 'ops-fence';
      await e.mcp('create_graph', { graph_id: G, title: 'Fence' });
      const ingest = (vocab, records, bearer) => e.post(`/emporium/ingest/${G}`, { vocab, payload: { kind: 'generic', records } }, bearer);
      const ask = async (q) => (await e.post(`${e.door(G)}/api/sparql/query`, { query: q })).json?.boolean;
      const agent = 'urn:sophia:agent:fence-probe';
      const session = [{ kind: 'Agent', localId: agent, agentId: 'fence-probe', voicing: 'http://mnemosyne.dev/agent#Monovocal', hasVoice: [`${agent}#voice:monovocal`] },
        { kind: 'Voice', localId: `${agent}#voice:monovocal`, voiceOf: agent, voiceId: 'monovocal' }];
      await t.check('ingest-member-token-refused-rdf-update', {}, async () => {
        const member = await e.token('--grant', 'member');
        ensure(member, 'setup: could not mint a member token');
        const r = await ingest('wf-agent-session-projection', session, member);
        const landed = await ask(`ASK { GRAPH ?g { <${agent}> ?p ?o } }`);
        ensure(r.status === 403 && /rdf\.update/.test(r.text), `a plain member token (no grant, no consent) on generic ingest: HTTP ${r.status} ${r.text.slice(0, 140)}`);
        ensure(landed === false, `the records landed anyway (ASK ${landed})`);
        return `HTTP 403 ${r.text.slice(0, 90)}; nothing written`;
      });
      await t.check('agent-core-mode-not-ingestable', {}, async () => {
        const r = await ingest('sophia-agent-core', [{ kind: 'Mode', localId: 'urn:sophia:mode:fence-reader', access: 'write', allowsTool: ['sparql_update'] }]);
        const landed = await ask('ASK { GRAPH ?g { <urn:sophia:mode:fence-reader> ?p ?o } }');
        ensure(r.status >= 400 && r.status < 500 && /no 'projection:\*' write_target/.test(r.text), `a sophia-agent-core Mode through generic ingest, with the owner key: HTTP ${r.status} ${r.text.slice(0, 160)}`);
        ensure(landed === false, `the Mode landed anyway (ASK ${landed})`);
        return `HTTP ${r.status} with the owner key: ${r.text.replace(/^.*"error":"/, '').slice(0, 110)}; nothing written`;
      });
      await t.check('ingest-refuses-undeclared-field', {}, async () => {
        const r = await ingest('wf-agent-session-projection', [...session, { kind: 'Session', localId: `${agent}:session:s1`, ofAgent: agent, sessionId: 's1', ownerUserId: 'owner', ranInMode: 'urn:sophia:mode:writer' }]);
        const landed = await ask(`ASK { GRAPH ?g { <${agent}> ?p ?o } }`);
        ensure(r.status >= 400 && r.status < 500 && /unknown field\(s\) \[\\?"ranInMode\\?"\]/.test(r.text), `a Session with an undeclared field (ranInMode), with the owner key: HTTP ${r.status} ${r.text.slice(0, 160)}`);
        ensure(landed === false, `part of the batch landed anyway (ASK ${landed})`);
        return `HTTP ${r.status} naming ranInMode; nothing of the batch written`;
      });
    } finally { await e.eng.stop(); }
  });

  // ---- 14. The runs lane (runs-lane-absent, fixed in engine >= b690fc0): Sophia Compute files its runs' records by
  // the owner's consent. The grant profile `compute` (member + emporium.ingest.runs) needs a graph list; the service
  // `choreograph` gets it with `gardend service enable choreograph --grant compute --graph <g>`, and the supervisor
  // then sets WORKFLOW_EMPORIUM_INGEST_URL and _BEARER, names it owns. The engine mints that token for Compute alone
  // (`gardend token create` offers no compute grant), so every lane row needs the archive's Compute: the fence rows
  // use Compute's own token, read from its environment; the rows about its records also need the agent Operation
  // from a Grapevine checkout (its AGENT_SOURCE, with the mock model mock:done).
  await suite.scenario('runs-lane', async (t) => {
    const lroot = path.join(root, 'runs-lane');
    const e = await open(ctx.engine, lroot, 'runs-lane', { GARDEN_SERVICES_DIR: servicesDir(lroot, ['probe'], ctx.archiveDir) });
    let computeOn = false;
    try {
      const G = 'ops-runs', OTHER = 'ops-runs-other';
      for (const g of [G, OTHER]) await e.mcp('create_graph', { graph_id: g, title: g });
      const gi = (lane) => `urn:mnemosyne:local:graph:${G}:${lane}`;
      let tok, lane = false, consent, bare, noGraph, probe;
      const ingest = (g, body, bearer = tok) => e.post(`/emporium/ingest/${g}`, body, bearer);
      const lane403 = (r) => r.status === 403 && /runs lane \(emporium\.ingest\.runs\) refuses/.test(r.text);
      const rows = async (q) => (await e.post(`${e.door(G)}/api/sparql/query`, { query: q })).json?.rows ?? [];
      const typeCount = async (laneName, t) => Number(/"(\d+)"/.exec((await rows(`SELECT (COUNT(?s) AS ?n) WHERE { GRAPH <${gi(laneName)}> { ?s a <http://mnemosyne.dev/${t}> } }`))[0]?.n ?? '"0"')?.[1] ?? 0);
      const docCount = async () => { const ws = (await e.mcp('get_workspace', { graphId: G, depth: 5 })).payload; return { docs: (ws?.documents ?? []).length, folders: (ws?.folders ?? []).length }; };

      // Compute, without and then with consent.
      const envOf = async (id) => { const st = (await e.req('GET', `/api/services/${id}/status`)).json ?? {}; if (!st.pid) return {};
        try { return Object.fromEntries(fs.readFileSync(`/proc/${st.pid}/environ`, 'utf8').split('\0').filter(Boolean).map((l) => [l.slice(0, l.indexOf('=')), l.slice(l.indexOf('=') + 1)])); } catch { return {}; } };
      const env = () => envOf('choreograph');
      const agentSource = (() => { try { const f = ctx.grapevine && path.join(ctx.grapevine, 'src', 'grapevine', 'local_setup.py'); if (!f || !fs.existsSync(f) || !hasCompute) return undefined;
        const r = JSON.parse(require_ast(ctx.python || 'python3', f)); return r.AGENT_SOURCE?.replace('__MODEL__', JSON.stringify('mock:done')).replace(': failed ? "I could not answer this time." : said', ': said'); } catch { return undefined; } })();
      const noCompute = !hasCompute ? 'no Compute: give --engine-archive-dir with services/choreograph (the release archive has it); the compute token is the engine\'s to mint for Compute alone' : '';
      const noAgent = !agentSource ? 'no agent Operation: give --grapevine <checkout> (its src/grapevine/local_setup.py AGENT_SOURCE, run with mock:done)' : '';
      const L = { known: 'runs-lane-absent' };
      const lastLine = (r) => (r.stderr || r.stdout).trim().split('\n').filter(Boolean)[0]?.slice(0, 110);
      const needLane = () => { if (noCompute) skip(noCompute); if (!lane) fail(`this engine does not give Compute the compute grant (it predates b690fc0): \`gardend service enable choreograph --grant compute --graph ${G}\`: exit ${consent?.code} ${consent ? lastLine(consent) : ''}`); };
      let before, during, round;
      if (!noCompute) {
        if (agentSource) {
          const digest = crypto.createHash('sha256').update(agentSource).digest('hex'), opId = 'gv.agent', wfUri = `urn:sophia:wf:${G}:grapevine.respond`;
          await e.mcp('write_document', { graphId: G, document_id: 'wf-gv-agent', tiptapJson: { type: 'doc', content: [{ type: 'codeBlock', attrs: { 'data-block-id': 'source', language: 'javascript' }, content: [{ type: 'text', text: agentSource }] }] } });
          await e.post(`${e.door(G)}/api/sparql/update`, { update: `PREFIX wf: <http://mnemosyne.dev/workflow#>
INSERT DATA { GRAPH <${gi('user:rdf')}> { <${wfUri}> a wf:Workflow ; wf:name "grapevine.respond" ; wf:scriptBlock <${gi('doc:wf-gv-agent')}#source> ; wf:scriptSha256 "${digest}" . } }` });
          await e.post(`/emporium/ingest/${G}`, { vocab: 'workflow', payload: { kind: 'generic', records: [
            { kind: 'Operation', localId: opId, operationId: opId, method: 'POST', path: `/${opId}`, summary: opId },
            { kind: 'WorkflowBinding', localId: opId, operationId: opId, bindsOperation: `${gi('projection:api')}:operation:${opId}`, bindsWorkflow: wfUri, workflowName: 'grapevine.respond', definitionDigest: digest,
              executor: 'gated', controller: 'composite', modelUse: 'agentic', isolation: 'sandbox', effects: 'capability-bound', reproducibility: 'nondeterministic', capability: ['choreograph.agent', 'garden.graph'],
              minimumRole: 'editor', dangerousOps: false, mayInvokeChildren: false }] } });
          const input = { trigger: { eventId: '$ev1', agentRef: 'urn:sophia:agent:gv' }, replyPolicy: { targetId: '!room:local', replyToMessageId: '$ev1', maxReplyChars: 500 } };
          round = async () => {
            const d0 = await docCount();
            const r = await e.post(`${e.door(G)}/operations/${opId}/invoke`, input);
            await sleep(4000);
            const counts = {}; for (const [l, ty] of [['user:rdf', 'workflow#Run'], ['user:rdf', 'workflow#AgentRun'], ['projection:session', 'agent#Session'], ['projection:session', 'agent#Run'], ['projection:session', 'agent#Turn']]) counts[`${ty} in :${l}`] = await typeCount(l, ty);
            return { status: r.status, reply: r.json?.response?.text ?? r.text.slice(0, 120), counts, d0, d1: await docCount(), env: await env() };
          };
        }
        bare = await e.cli(['token', 'create', '--label', 'ops-compute-by-hand', '--grant', 'compute', '--graph', G, '--json']);
        probe = await e.cli(['service', 'enable', 'probe', '--grant', 'compute', '--graph', G]);
        await sleep(1500);
        probe.env = await envOf('probe');
        await e.cli(['service', 'disable', 'probe']);
        noGraph = await e.cli(['service', 'enable', 'choreograph', '--grant', 'compute']);
        const c1 = await startCompute(e); computeOn = true;
        before = !c1.ok ? { why: c1.why } : agentSource ? await round() : { env: await env() };
        consent = await e.cli(['service', 'enable', 'choreograph', '--grant', 'compute', '--graph', G]);
        if (consent.code === 0) {
          // Wait without enabling again: a plain `service enable` would withdraw the consent.
          let c2 = { ok: false, why: 'Compute did not become healthy in 60 s after the consent' };
          for (let i = 0; i < 300 && !c2.ok; i++) { const st = (await e.req('GET', '/api/services/choreograph/status')).json; if (st?.state === 'running' && st?.health?.ok === true) c2 = { ok: true }; else await sleep(200); }
          during = !c2.ok ? { why: c2.why } : agentSource ? await round() : { env: await env() };
          tok = during.env?.MNEMOSYNE_MCP_ACCESS_TOKEN;
          lane = during.env?.SOPHIA_SERVICE_GRANT === 'compute' && Boolean(tok);
        }
      }
      await t.check('compute-grant-needs-consent-and-graph-list', L, async () => {
        needLane();
        const bad = [];
        if (bare.code === 0) bad.push(`gardend token create --grant compute made a token by hand: ${bare.stdout.slice(0, 60)}`);
        if (noGraph.code === 0) bad.push(`service enable choreograph --grant compute with no --graph: exit 0 ${lastLine(noGraph)}`);
        if (probe.env?.SOPHIA_SERVICE_GRANT === 'compute') bad.push(`service enable probe --grant compute (probe is not choreograph, and requests grapevine) gave probe the compute grant`);
        if (before?.env?.SOPHIA_SERVICE_GRANT) bad.push(`Compute without consent holds the grant ${before.env.SOPHIA_SERVICE_GRANT}`);
        if (during.env.SOPHIA_SERVICE_GRAPHS !== G) bad.push(`with consent SOPHIA_SERVICE_GRAPHS is ${during.env.SOPHIA_SERVICE_GRAPHS}`);
        ensure(!bad.length, bad.join('; '));
        return `by hand: exit ${bare.code} "${lastLine(bare)}"; consent without --graph: exit ${noGraph.code} "${lastLine(noGraph)}"; for probe (not choreograph): exit ${probe.code}, and probe holds grant ${probe.env?.SOPHIA_SERVICE_GRANT ?? 'none'}; Compute holds no grant until the consent, then compute on ${G}`;
      });
      const MOCK = 'Mock sandbox validation completed.';
      await t.check('ingest-lane-env-engine-owned', L, async () => {
        needLane();
        const bad = [];
        for (const name of ['WORKFLOW_EMPORIUM_INGEST_URL', 'WORKFLOW_EMPORIUM_INGEST_BEARER']) {
          const r = await run(ctx.engine, ['service', 'env', 'set', name, '--service', 'choreograph', '--profile', e.eng.profileDir], { env: e.env, input: 'http://127.0.0.1:9', timeoutMs: 30000 });
          if (r.code === 0 || !/cannot be overridden/.test(r.stderr + r.stdout)) bad.push(`gardend service env set ${name}: exit ${r.code} ${(r.stderr || r.stdout).trim().slice(0, 100)}`);
          const c = await e.mcpAt('/control/mcp', 'service_env_set', { serviceId: 'choreograph', name, value: 'x' });
          if (c.error?.data?.reason !== 'owned_name') bad.push(`service_env_set ${name}: ${String(JSON.stringify(c.error ?? c.payload)).slice(0, 100)}`);
        }
        const saved = path.join(e.eng.profileDir, 'services', 'choreograph.env');
        if (fs.existsSync(saved) && /WORKFLOW_EMPORIUM_INGEST/.test(fs.readFileSync(saved, 'utf8'))) bad.push('choreograph.env holds an ingest name');
        {
          if (before?.env?.WORKFLOW_EMPORIUM_INGEST_URL || before?.env?.SOPHIA_SERVICE_GRANT) bad.push(`without consent Compute has ingest URL ${Boolean(before?.env?.WORKFLOW_EMPORIUM_INGEST_URL)}, grant ${before?.env?.SOPHIA_SERVICE_GRANT}`);
          const x = during?.env ?? {};
          if (x.SOPHIA_SERVICE_GRANT !== 'compute' || !x.WORKFLOW_EMPORIUM_INGEST_URL || !x.WORKFLOW_EMPORIUM_INGEST_BEARER || x.WORKFLOW_EMPORIUM_INGEST_BEARER !== x.MNEMOSYNE_MCP_ACCESS_TOKEN) bad.push(`with consent: grant ${x.SOPHIA_SERVICE_GRANT}, ingest URL ${Boolean(x.WORKFLOW_EMPORIUM_INGEST_URL)}, bearer is Compute's own token ${Boolean(x.WORKFLOW_EMPORIUM_INGEST_BEARER) && x.WORKFLOW_EMPORIUM_INGEST_BEARER === x.MNEMOSYNE_MCP_ACCESS_TOKEN}`);
        }
        ensure(!bad.length, bad.join('; '));
        return 'both names refused by the verb ("cannot be overridden") and the call (owned_name); Compute without consent has neither; with consent, grant compute, the URL, and its own token as the bearer';
      });
      await t.check('runs-lane-records-land-with-consent', L, () => {
        needLane();
        if (noAgent) skip(noAgent);
        ensure(during && !during.why, `cannot judge: ${during?.why}`);
        const missing = Object.entries(during.counts).filter(([, n]) => !n).map(([k]) => k);
        ensure(during.status === 200 && during.reply === MOCK, `the invoke with consent: HTTP ${during.status} ${during.reply}`);
        ensure(!missing.length, `none of: ${missing.join(', ')} (counts ${JSON.stringify(during.counts)})`);
        return Object.entries(during.counts).map(([k, n]) => `${k.replace('workflow#', 'wf:').replace('agent#', 'agt:')} ${n}`).join(', ') + ' (SPARQL through the door)';
      });
      await t.check('runs-lane-nothing-lands-without-consent', {}, () => {
        if (noCompute || noAgent) skip(noCompute || noAgent);
        ensure(before && !before.why, `cannot judge: ${before?.why}`);
        ensure(before.status === 200 && before.reply === MOCK, `the invoke without consent: HTTP ${before.status} ${before.reply}`);
        const landed = Object.entries(before.counts).filter(([, n]) => n).map(([k, n]) => `${k} ${n}`);
        ensure(!landed.length, `landed without consent: ${landed.join(', ')}`);
        return `the reply is the mock model's; no wf:Run, wf:AgentRun, agt:Session, agt:Run or agt:Turn`;
      });
      await t.check('runs-lane-run-record-rdf-only', L, async () => {
        needLane();
        const script = await ingest(G, { vocab: 'workflow', payload: { kind: 'workflow', parsed: { kind: 'run-record', name: 'n', scriptSha256: 'aa', script: 'return 1', run: { runId: 'wfr-x', status: 'done', startTimeMs: 1, endTimeMs: 2, totalTokens: 0, agentCount: 0, durationMs: 1, agents: [] } } } });
        ensure(lane403(script) && /no phases, nodes, edges, script or judgment/.test(script.text), `a run-record carrying a script: HTTP ${script.status} ${script.text.slice(0, 140)}`);
        if (noAgent) return `a run-record carrying a script is refused; Compute's own run not observed (${noAgent})`;
        ensure(during && !during.why && Object.values(during.counts).some(Boolean), 'cannot judge: nothing landed with consent');
        ensure(during.d1.docs === during.d0.docs && during.d1.folders === during.d0.folders, `documents ${during.d0.docs} -> ${during.d1.docs}, folders ${during.d0.folders} -> ${during.d1.folders}`);
        return `Compute's run: ${during.d0.docs} documents and ${during.d0.folders} folders before and after; a run-record carrying a script is refused`;
      });
      const anchor = (localId) => ({ vocab: 'wf-agent-session-projection', payload: { kind: 'generic', records: [{ kind: 'WorkflowRunAnchor', localId }] } });
      await t.check('runs-lane-refuses-other-vocab', L, async () => {
        needLane();
        const r = await ingest(G, { vocab: 'workflow', payload: { kind: 'generic', records: [{ kind: 'Operation', localId: 'x', operationId: 'x', method: 'POST', path: '/x', summary: 'x' }] } });
        ensure(lane403(r) && /takes only a wf-agent-session-projection batch or a workflow run-record/.test(r.text), `a workflow Operation with the compute token: HTTP ${r.status} ${r.text.slice(0, 160)}`);
        return `HTTP 403: ${r.json?.error?.slice(0, 120)}`;
      });
      await t.check('runs-lane-fence-localid', L, async () => {
        needLane();
        const out = await ingest(G, anchor('urn:sophia:mode:writer'));
        const inside = await ingest(G, anchor('urn:sophia:wf-run:conformance-probe'));
        ensure(lane403(out) && /localId must be an IRI in urn:sophia:wf-run:/.test(out.text), `an anchor at a Mode IRI: HTTP ${out.status} ${out.text.slice(0, 140)}`);
        ensure(inside.status === 200, `an anchor inside the fence: HTTP ${inside.status} ${inside.text.slice(0, 140)}`);
        return 'a record at urn:sophia:mode:writer: 403 "its localId must be an IRI in urn:sophia:wf-run:"; one in the fence: 200';
      });
      await t.check('runs-lane-no-replace-class', L, async () => {
        needLane();
        const r = await ingest(G, { ...anchor('urn:sophia:wf-run:x'), replace_class: true });
        ensure(lane403(r) && /never replaces a whole class/.test(r.text), `replace_class with the compute token: HTTP ${r.status} ${r.text.slice(0, 140)}`);
        return `HTTP 403: ${r.json?.error?.slice(0, 110)}`;
      });
      await t.check('runs-lane-refuses-agent-world-approval', L, async () => {
        needLane();
        const r = await ingest(G, { vocab: 'wf-agent-world-runtime', payload: { kind: 'generic', records: [{ kind: 'SessionApproval', localId: 'urn:sophia:agent:a:session:s:approval:1', inSession: 'urn:sophia:agent:a:session:s', approvalId: '1', approvalStatus: 'approved' }] } });
        ensure(lane403(r), `a SessionApproval into :projection:agent-world with the compute token: HTTP ${r.status} ${r.text.slice(0, 140)}`);
        return `HTTP 403: ${r.json?.error?.slice(0, 110)}`;
      });
      await t.check('runs-lane-token-cannot-sparql-update', L, async () => {
        needLane();
        const upd = `INSERT DATA { GRAPH <${gi('user:rdf')}> { <urn:conformance:x> <urn:conformance:y> "z" } }`;
        const m = await e.mcp('sparql_update', { graphId: G, update: upd }, tok);
        const d = await e.post(`${e.door(G)}/api/sparql/update`, { update: upd }, tok);
        const landed = (await e.post(`${e.door(G)}/api/sparql/query`, { query: 'ASK { GRAPH ?g { <urn:conformance:x> ?p ?o } }' })).json?.boolean;
        ensure(m.error?.code === -32003 && /rdf\.update/.test(m.error.message), `sparql_update over MCP: ${String(JSON.stringify(m.error ?? m.payload)).slice(0, 120)}`);
        ensure(d.status === 403 && /rdf\.update/.test(d.text), `the door's sparql update: HTTP ${d.status} ${d.text.slice(0, 120)}`);
        ensure(landed === false, `the triple landed (ASK ${landed})`);
        return 'MCP sparql_update -32003 and the door route 403, both naming rdf.update; nothing written';
      });
      await t.check('runs-lane-token-limited-to-its-graphs', L, async () => {
        needLane();
        const r = await ingest(OTHER, anchor('urn:sophia:wf-run:x'));
        const w = await e.mcp('write_document', { graphId: OTHER, document_id: 'x', content: 'x' }, tok);
        ensure(r.status === 403 && /limited to the graphs ops-runs\b/.test(r.text), `a session batch to ${OTHER}: HTTP ${r.status} ${r.text.slice(0, 140)}`);
        ensure(w.error?.code === -32004, `write_document to ${OTHER}: ${String(JSON.stringify(w.error ?? w.payload)).slice(0, 120)}`);
        return `ingest to ${OTHER}: 403 "limited to the graphs ${G}"; write_document there: -32004`;
      });
      await t.check('run-doc-id-no-leading-dash', { known: 'run-doc-id-leading-dash' }, async () => {
        const R = 'ops-rundoc';
        await e.mcp('create_graph', { graph_id: R, title: R });
        const user = `urn:mnemosyne:local:graph:${R}:user:rdf`;
        await e.post(`${e.door(R)}/api/sparql/update`, { update: `INSERT DATA { GRAPH <${user}> { <urn:sophia:wf:${R}:grapevine.respond> a <http://mnemosyne.dev/workflow#Workflow> ; <http://mnemosyne.dev/workflow#name> "grapevine.respond" ; <http://mnemosyne.dev/workflow#scriptSha256> "aa" . } }` });
        const r = await e.post(`/emporium/ingest/${R}`, { vocab: 'workflow', dry_run: false, payload: { kind: 'workflow', parsed: { kind: 'run-record', name: 'grapevine.respond', scriptSha256: 'bb', script: '', phases: [], nodes: [], edges: [],
          run: { runId: 'wfr-abc', status: 'done', startTimeMs: 1, endTimeMs: 2, totalTokens: 0, agentCount: 1, durationMs: 1, agents: [{ label: 'agent', phaseIndex: 0, model: 'm', state: 'done', tokens: 0, toolCalls: 0, durationMs: 1, queuedAt: 1, startedAt: 1, cached: false }] } } } });
        ensure(r.status === 200, `the owner's run-record: HTTP ${r.status} ${r.text.slice(0, 140)}`);
        const ids = (r.json?.steps ?? []).map((x) => x.docId ?? x.folderId).filter(Boolean);
        ensure(ids.length, `the ingest names no document: ${r.text.slice(0, 160)}`);
        ensure(!ids.some((x) => x.startsWith('-')), `ids with a leading dash: ${ids.join(', ')}`);
        return `a run-record for a workflow with no document link: ${[...new Set(ids)].join(', ')}`;
      });
      // Testimony is not authority: an agt:Agent the owner files into :projection:session through the session vocab
      // (an agt:Mode cannot be placed there from outside: SPARQL update refuses the reserved graph, and the vocab has
      // no Mode class), against the same filed into :user:rdf.
      await t.check('testimony-projections-not-authority', { known: 'testimony-agent-listed' }, async () => {
        const T = 'ops-testimony', AGT = 'http://mnemosyne.dev/agent#';
        await e.mcp('create_graph', { graph_id: T, title: T });
        const ga = 'agent-aaaaaaaaaaaaaaaa', gb = 'agent-bbbbbbbbbbbbbbbb', A = `urn:sophia:agent:${ga}`;
        const filed = await e.post(`/emporium/ingest/${T}`, { vocab: 'wf-agent-session-projection', payload: { kind: 'generic', records: [
          { kind: 'Agent', localId: A, agentId: ga, voicing: `${AGT}Monovocal`, hasVoice: [`${A}#voice:monovocal`] }, { kind: 'Voice', localId: `${A}#voice:monovocal`, voiceOf: A, voiceId: 'monovocal' }] } });
        const mode = await e.post(`/emporium/ingest/${T}`, { vocab: 'wf-agent-session-projection', payload: { kind: 'generic', records: [{ kind: 'Mode', localId: 'urn:sophia:mode:planted', imageTransform: 'x' }] } });
        const sq = await e.post(`${e.door(T)}/api/sparql/update`, { update: `INSERT DATA { GRAPH <urn:mnemosyne:local:graph:${T}:projection:session> { <urn:sophia:mode:planted> a <${AGT}Mode> } }` });
        await e.post(`${e.door(T)}/api/sparql/update`, { update: `INSERT DATA { GRAPH <urn:mnemosyne:local:graph:${T}:user:rdf> { <urn:sophia:agent:${gb}> a <${AGT}Agent> . <urn:sophia:mode:authored> a <${AGT}Mode> ; <${AGT}imageTransform> "make it blue" . } }` });
        const where = (await e.post(`${e.door(T)}/api/sparql/query`, { query: `ASK { GRAPH <urn:mnemosyne:local:graph:${T}:projection:session> { <${A}> a <${AGT}Agent> } }` })).json?.boolean;
        ensure(filed.status === 200 && where === true, `setup: filing an agt:Agent into :projection:session: HTTP ${filed.status} ${filed.text.slice(0, 100)}; there: ${where}`);
        const img = (agentId, extra = {}) => e.mcp('agent_self_image', { graphId: T, agentId, ...extra });
        const dA = await img(ga, { action: 'describe' }), dB = await img(gb, { action: 'describe' });
        await img(gb, { action: 'generate', generator: 'local-sigil', prompt: 'a small owl' });
        const mA = await img(gb, { action: 'mode_variant', modeIri: 'urn:sophia:mode:authored', generator: 'local-sigil' });
        const st = (await e.mcp('agent_status', { graphId: T })).payload;
        const listed = (st?.agents ?? []).map((x) => x.agentId);
        const inc = ((await e.mcp('list_graphs', {})).payload?.graphs ?? []).find((g) => g.graphId === T)?.graphIncarnation;
        const rep = await e.mcp('status', { graphId: T, graphIncarnation: inc, agentId: ga, bodyId: 'conformance', activity: 'a report for an agent known only as testimony', ttlSeconds: 60, origin: 'operator-reported' });
        const seen = [
          `agent_self_image describe: testimony-only agent ${dA.error ? `refused ("${dA.error.message.slice(0, 50)}")` : 'answered'}, the user:rdf agent ${dB.error ? 'refused' : 'answered'}`,
          `an agt:Mode cannot be filed there (the session vocab: HTTP ${mode.status}; SPARQL update: HTTP ${sq.status}); a user:rdf Mode ${mA.error ? 'refused' : 'derives a variant'}`,
          `agent_status lists [${listed.join(', ')}]`,
          `status for the testimony-only agent: ${rep.error ? `refused ("${rep.error.message.slice(0, 50)}")` : 'accepted'}`,
        ];
        const bad = [];
        if (!dA.error || dB.error) bad.push('agent_self_image');
        if (mode.status < 400 || sq.status < 400 || mA.error) bad.push('mode');
        if (listed.includes(ga)) bad.push('agent_status lists the agent filed only as testimony');
        if (!rep.error) bad.push('status accepts a report for it');
        ensure(!bad.length, `${bad.join('; ')}. What was seen: ${seen.join('; ')}`);
        return seen.join('; ');
      });
    } finally { if (computeOn) await e.cli(['service', 'disable', 'choreograph']); await e.eng.stop(); }
  });

  await reap(root);
  if (ownRoot && !ctx.keep) fs.rmSync(root, { recursive: true, force: true });
  return suite;
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  const a = parseArgs(process.argv.slice(2));
  const t0 = Date.now();
  const s = await runOps({ engine: a.engine && path.resolve(a.engine), grapevine: a.grapevine && path.resolve(a.grapevine), python: a.python && path.resolve(a.python), oldEngine: (a['ops-old-engine'] || a['old-engine']) && path.resolve(a['ops-old-engine'] || a['old-engine']), archiveDir: a['engine-archive-dir'] && path.resolve(a['engine-archive-dir']), keep: a.keep });
  printMatrix(s.sorted());
  console.log(`ops suite wall-clock ${((Date.now() - t0) / 1000).toFixed(1)} s`);
  process.exit(s.sorted().some((r) => r.result === 'fail' || r.result === 'error') ? 1 : 0);
}
