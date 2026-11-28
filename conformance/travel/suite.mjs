// The travel suite: a graph leaves one home and arrives in another intact.
//
//   node conformance/travel/suite.mjs --engine <gardend> --sophia <sophia>
//
// CLI checks use `sophia graph export <graph> --out <file>` and
// `sophia graph import <file> [--as <graph>]`; each skips plainly until
// `sophia commands --json` lists those paths. Two engine-level checks use the
// engine's own export route (POST /graphs/{graph}/export -> a job whose result
// is a TriG dump) and do not depend on the CLI.
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { pathToFileURL } from 'node:url';
import { toolEnv } from '../lib/engine.mjs';
import { callTool, toolPayload } from '../lib/mcp-http.mjs';
import { makeRoot, readJson, reap, run, sleep, waitGone } from '../lib/proc.mjs';
import { Suite, ensure, fail, parseArgs, printMatrix, skip } from '../lib/runner.mjs';

const parse = (s) => { try { return JSON.parse(s); } catch {} for (const l of String(s).trim().split('\n').reverse()) { try { return JSON.parse(l); } catch {} } return undefined; };
const said = (r) => `exit ${r.code ?? r.signal}; ${(r.stderr || r.stdout || '').trim().split('\n').slice(-1)[0]?.slice(0, 160) || 'no output'}`;
const sha256 = (f) => crypto.createHash('sha256').update(fs.readFileSync(f)).digest('hex');
const hexes = (v, out = []) => { if (typeof v === 'string' && /^[0-9a-f]{64}$/i.test(v)) out.push(v.toLowerCase()); else if (v && typeof v === 'object') for (const x of Object.values(v)) hexes(x, out); return out; };

const GRAPH = 'travel';
const DOCS = { 'travel-a': 'Travel note A: OSPREY-41.', 'travel-b': 'Travel note B: HERON-73.' };

/** A home with an engine started by `sophia up`; returns how to reach it. */
async function home(ctx, root, name) {
  const dir = path.join(root, name); const h = path.join(dir, 'home'); fs.mkdirSync(h, { recursive: true });
  const env = toolEnv(dir, h, ctx.engine);
  const go = (args, timeoutMs = 60000) => run(ctx.sophia, args, { env, cwd: dir, timeoutMs });
  const up = await go(['up', '--json']);
  const j = parse(up.stdout);
  if (up.code !== 0 || !j?.home) throw new Error(`sophia up in ${name}: ${said(up)}`);
  const rec = readJson(path.join(j.home, 'loopback.json'));
  const key = readJson(path.join(j.home, 'selfhost-key.json'))?.key;
  return { dir, env, go, base: `http://127.0.0.1:${rec.port}`, mcp: `http://127.0.0.1:${rec.port}/mcp`, key };
}

/** The graph's documents, their RDF counts, and its incarnation. */
async function snapshot(h, graph = GRAPH) {
  const lg = await callTool(h.mcp, 'list_graphs', {}, { token: h.key });
  const row = (lg.payload?.graphs || []).find((g) => g.graph_id === graph);
  const docs = {};
  let rdf = 0;
  for (const id of Object.keys(DOCS)) {
    const r = await callTool(h.mcp, 'read_document', { graphId: graph, documentId: id, format: 'markdown' }, { token: h.key });
    docs[id] = r.ok ? String(r.payload?.content ?? '') : null;
    rdf += Number(r.payload?.rdfTripleCount || 0);
  }
  return { exists: Boolean(row), incarnation: row?.graphIncarnation ?? row?.graph_incarnation, docs, rdf };
}
const same = (a, b) => JSON.stringify(a.docs) === JSON.stringify(b.docs) && a.rdf === b.rdf;

export async function runTravel(ctx) {
  const suite = new Suite('travel', { tags: ['local'] });
  if (!ctx.sophia || !ctx.engine) { await suite.scenario('travel', (t) => t.skip('travel-suite', {}, 'needs --sophia and --engine')); return suite; }
  const ownRoot = !ctx.root;
  const root = ctx.root || makeRoot('sophia-travel-');
  fs.mkdirSync(root, { recursive: true });

  await suite.scenario('travel', async (t) => {
    const A = await home(ctx, root, 'home-a');
    const cg = await callTool(A.mcp, 'create_graph', { graph_id: GRAPH, title: 'Travel' }, { token: A.key });
    if (!cg.ok) throw new Error(`create_graph: ${cg.status}`);
    for (const [id, content] of Object.entries(DOCS)) {
      const w = await callTool(A.mcp, 'write_document', { graphId: GRAPH, documentId: id, title: id, content, format: 'markdown' }, { token: A.key });
      if (!w.ok) throw new Error(`write_document ${id}: HTTP ${w.status}`);
    }
    const before = await snapshot(A);

    // Engine level: the export route, no CLI.
    let engineExport;
    await t.check('engine-export-job-returns-the-graph', {}, async () => {
      const r = await fetch(`${A.base}/graphs/${GRAPH}/export`, { method: 'POST', headers: { authorization: `Bearer ${A.key}`, 'content-type': 'application/json' }, body: '{}' });
      const job = await r.json().catch(() => ({}));
      ensure(r.status === 202 || r.status === 200, `POST /graphs/${GRAPH}/export: HTTP ${r.status}`);
      const link = job.detail?.links?.result || `/graphs/jobs/${job.job_id}/result`;
      let res;
      for (let i = 0; i < 50; i++) { res = await fetch(`${A.base}${link}`, { headers: { authorization: `Bearer ${A.key}` } }); if (res.status === 200) break; await sleep(100); }
      engineExport = await res.json().catch(() => ({}));
      ensure(res.status === 200, `GET ${link}: HTTP ${res.status}`);
      const data = String(engineExport.data || '');
      const missing = Object.values(DOCS).filter((c) => !data.includes(c));
      ensure(!missing.length, `the ${engineExport.format} dump lacks: ${missing.join(' | ')}`);
      return `${engineExport.format} (${engineExport.mediaType}), ${data.length} bytes, both documents present`;
    });
    await t.check('engine-export-leaves-source-unchanged', {}, async () => {
      const after = await snapshot(A);
      ensure(same(before, after), `documents or RDF count changed: before ${JSON.stringify(before.docs)} (${before.rdf}), after ${JSON.stringify(after.docs)} (${after.rdf})`);
      ensure(before.incarnation === after.incarnation, `incarnation ${before.incarnation} -> ${after.incarnation}`);
      return `incarnation ${before.incarnation ?? 'not exposed'}; ${before.rdf} RDF triples across 2 documents`;
    });

    // CLI level.
    const man = parse((await A.go(['commands', '--json'])).stdout);
    const has = (p) => (man?.commands || []).some((c) => c.path?.join(' ') === p);
    const noExport = !has('graph export') && 'this sophia has no `graph export` verb yet (not in `sophia commands --json`)';
    const noImport = !has('graph import') && 'this sophia has no `graph import` verb yet (not in `sophia commands --json`)';
    const out = path.join(root, 'out', 'travel.export');
    fs.mkdirSync(path.dirname(out), { recursive: true });
    let ex;
    await t.check('cli-export-file-matches-printed-sha256', {}, async () => {
      if (noExport) skip(noExport);
      ex = await A.go(['graph', 'export', GRAPH, '--out', out, '--json']);
      ensure(ex.code === 0, `sophia graph export: ${said(ex)}`);
      ensure(fs.existsSync(out), `no file at --out ${path.basename(out)}`);
      const printed = hexes(parse(ex.stdout)), actual = sha256(out);
      ensure(printed.length, `the verb printed no sha256: ${ex.stdout.trim().slice(0, 140)}`);
      ensure(printed.includes(actual), `printed ${printed[0]}, the file is ${actual}`);
      return `${fs.statSync(out).size} bytes, sha256 ${actual.slice(0, 16)}…`;
    });
    await t.check('cli-export-leaves-source-unchanged', {}, async () => {
      if (noExport) skip(noExport);
      ensure(ex?.code === 0, 'cannot judge: the export did not run');
      const after = await snapshot(A);
      ensure(same(before, after), 'documents or RDF count changed');
      ensure(before.incarnation === after.incarnation, `incarnation ${before.incarnation} -> ${after.incarnation}`);
    });
    await t.check('cli-interrupted-export-leaves-no-partial-file', {}, async () => {
      if (noExport) skip(noExport);
      const dest = path.join(root, 'out', 'interrupted.export');
      const c = spawn(ctx.sophia, ['graph', 'export', GRAPH, '--out', dest, '--json'], { env: A.env, cwd: A.dir, stdio: 'ignore' });
      const t0 = Date.now();
      await sleep(30);
      const finishedFirst = c.exitCode !== null;
      try { process.kill(c.pid, 'SIGKILL'); } catch {}
      await waitGone(c.pid, 5000);
      const others = fs.readdirSync(path.dirname(dest)).filter((f) => !['travel.export', 'interrupted.export'].includes(f));
      if (fs.existsSync(dest)) {
        ensure(ex?.code === 0 && fs.readFileSync(dest).equals(fs.readFileSync(out)), `a file was left at the destination after SIGKILL at ${Date.now() - t0} ms, and it is not a complete export`);
      }
      return `SIGKILL ${finishedFirst ? 'after the CLI had already exited' : `at ${Date.now() - t0} ms`}; destination ${fs.existsSync(dest) ? 'holds a complete export' : 'empty'}` + (others.length ? `; other files in the directory: ${others.join(', ')}` : '');
    });

    let B;
    await t.check('cli-import-into-another-home-reproduces-the-graph', {}, async () => {
      if (noImport) skip(noImport);
      ensure(ex?.code === 0, 'cannot judge: no export to import');
      B = await home(ctx, root, 'home-b');
      const im = await B.go(['graph', 'import', out, '--json']);
      ensure(im.code === 0, `sophia graph import: ${said(im)}`);
      const got = await snapshot(B);
      ensure(got.exists, `no graph ${GRAPH} in the second home after import`);
      ensure(same(before, got), `documents ${JSON.stringify(got.docs)} RDF ${got.rdf}; expected ${JSON.stringify(before.docs)} RDF ${before.rdf}`);
      return `2 documents and ${got.rdf} RDF triples reproduced`;
    });
    await t.check('cli-import-onto-existing-graph-refused', {}, async () => {
      if (noImport) skip(noImport);
      ensure(B, 'cannot judge: the first import did not run');
      const pre = await snapshot(B);
      const again = await B.go(['graph', 'import', out, '--json']);
      ensure(again.code !== 0, `a second import onto ${GRAPH} was accepted: ${said(again)}`);
      const post = await snapshot(B);
      ensure(same(pre, post) && pre.incarnation === post.incarnation, 'the existing graph changed');
      return `refused: ${said(again)}`;
    });

    for (const h of [A, B].filter(Boolean)) await h.go(['down', '--json'], 30000);
  });
  await reap(root);
  if (ownRoot && !ctx.keep) fs.rmSync(root, { recursive: true, force: true });
  return suite;
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  const a = parseArgs(process.argv.slice(2));
  const t0 = Date.now();
  const s = await runTravel({ engine: a.engine && path.resolve(a.engine), sophia: a.sophia && path.resolve(a.sophia), keep: a.keep });
  printMatrix(s.sorted());
  console.log(`travel suite wall-clock ${((Date.now() - t0) / 1000).toFixed(1)} s`);
  process.exit(s.sorted().some((r) => r.result === 'fail' || r.result === 'error') ? 1 : 0);
}
