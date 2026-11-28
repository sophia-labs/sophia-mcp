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
import { pathToFileURL, fileURLToPath } from 'node:url';
import { Engine } from '../lib/engine.mjs';
import { makeRoot, reap, run, sleep } from '../lib/proc.mjs';
import { Suite, ensure, fail, parseArgs, printMatrix, skip } from '../lib/runner.mjs';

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
  const workflow = async (e, G) => {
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

  await reap(root);
  if (ownRoot && !ctx.keep) fs.rmSync(root, { recursive: true, force: true });
  return suite;
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  const a = parseArgs(process.argv.slice(2));
  const t0 = Date.now();
  const s = await runOps({ engine: a.engine && path.resolve(a.engine), oldEngine: a['old-engine'] && path.resolve(a['old-engine']), archiveDir: a['engine-archive-dir'] && path.resolve(a['engine-archive-dir']), keep: a.keep });
  printMatrix(s.sorted());
  console.log(`ops suite wall-clock ${((Date.now() - t0) / 1000).toFixed(1)} s`);
  process.exit(s.sorted().some((r) => r.result === 'fail' || r.result === 'error') ? 1 : 0);
}
