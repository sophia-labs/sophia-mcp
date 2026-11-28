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
