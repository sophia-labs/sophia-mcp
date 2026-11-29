// The travel suite: a graph leaves one home and arrives in another intact.
//
//   node conformance/travel/suite.mjs --engine <gardend> --sophia <sophia>
//
// CLI checks use `sophia graph export <graph> --out <file>` and
// `sophia graph import <file> [--as <graph>]`; each skips plainly until
// `sophia commands --json` lists those paths. Two engine-level checks use the
// engine's own export route (POST /graphs/{graph}/export -> a job whose result
// is a TriG dump) and do not depend on the CLI. `sophia graph backup` and
// `graph restore` (the whole folder, engine stopped) carry the same source
// graph into a third home.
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
    // What a person means by "my graph came back": a folder holding a
    // document, a document with history (3 writes), a heading and bold, a
    // restore point, an artifact. Taken before any export.
    const call = async (name, args) => { const r = await callTool(A.mcp, name, { graphId: GRAPH, ...args }, { token: A.key }); if (!r.ok) throw new Error(`${name}: HTTP ${r.status} ${JSON.stringify(r.error || r.payload).slice(0, 120)}`); return r.payload; };
    const folder = await call('create_folder', { name: 'Trips' });
    await call('move_documents', { documentIds: ['travel-b'], parentId: folder.folderId ?? folder.id });
    for (let i = 1; i <= 3; i++) await call('write_document', { documentId: 'travel-h', title: 'History', content: `# Plan\n\nVersion ${i}, **bold** words.`, format: 'markdown' });
    await call('create_restore_point', { label: 'before the trip' });
    const incarnation = (await callTool(A.mcp, 'list_graphs', {}, { token: A.key })).payload?.graphs?.find((g) => g.graph_id === GRAPH)?.graphIncarnation;
    await callTool(A.mcp, 'create_artifact_text', { graph_id: GRAPH, graph_incarnation: incarnation, artifact_id: 'travel-artifact', operation_id: `op-travel-${Date.now()}`, filename: 'itinerary.txt', mime_type: 'text/plain', text: 'Day 1: the harbour.' }, { token: A.key });
    // The engine's archive route is slow (tens of seconds); start it now on
    // its own graph id and judge it at the end.
    const archiveJob = ctx.onboardingArchive && fs.existsSync(ctx.onboardingArchive) ? (async () => {
      const form = new FormData();
      form.append('new_graph_id', 'onboarding-copy');
      form.append('file', new Blob([fs.readFileSync(ctx.onboardingArchive)], { type: 'application/gzip' }), path.basename(ctx.onboardingArchive));
      const t0 = Date.now();
      const r = await fetch(`${A.base}/graphs/import`, { method: 'POST', headers: { authorization: `Bearer ${A.key}` }, body: form });
      const job = await r.json().catch(() => ({}));
      if (r.status >= 300 || !job.job_id) return { error: `POST /graphs/import: HTTP ${r.status} ${JSON.stringify(job).slice(0, 120)}` };
      let status;
      for (let i = 0; i < 900; i++) {
        status = (await fetch(`${A.base}/graphs/jobs/${job.job_id}`, { headers: { authorization: `Bearer ${A.key}` } }).then((x) => x.json()).catch(() => ({}))).status;
        if (['succeeded', 'failed', 'cancelled'].includes(status)) break;
        await sleep(100);
      }
      const arrived = (await callTool(A.mcp, 'list_graphs', {}, { token: A.key })).payload?.graphs?.some((g) => g.graph_id === 'onboarding-copy');
      return { status, secs: ((Date.now() - t0) / 1000).toFixed(1), arrived };
    })() : undefined;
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

    // "My graph came back": what v0 loses (open label travel-lossy), what it
    // keeps (block ids, formatting), and the export's own privacy.
    const facts = async (h) => {
      if (!h) return undefined;
      const tc = (name, args) => callTool(h.mcp, name, { graphId: GRAPH, ...args }, { token: h.key }).then((r) => r.payload);
      const ws = await tc('get_workspace', { depth: 3 });
      const graphCreatedAt = ((await callTool(h.mcp, 'list_graphs', {}, { token: h.key })).payload?.graphs || []).find((g) => g.graph_id === GRAPH)?.created_at;
      const folders = ws?.folders || [];
      const docs = ws?.documents || [];
      const trips = folders.find((f) => (f.name ?? f.title) === 'Trips');
      const placed = docs.find((d) => (d.documentId ?? d.id) === 'travel-b');
      const hist = await tc('get_document_history', { documentId: 'travel-h' });
      const doc = await tc('read_document', { documentId: 'travel-h' });
      const a = await tc('read_document', { documentId: 'travel-a' });
      const rps = await tc('list_restore_points', {});
      const arts = ws?.artifacts || [];
      const xml = String(doc?.content || '');
      return {
        folders: folders.length, inTrips: Boolean(trips && placed && placed.parentId === (trips.folderId ?? trips.id)), parentOfB: placed?.parentId ?? null,
        snapshots: hist?.snapshotCount ?? hist?.snapshot_count ?? 0, revision: doc?.revision,
        restorePoints: (rps?.restorePoints || []).length,
        artifact: arts.some((x) => /itinerary/.test(JSON.stringify(x))), artifacts: arts.length,
        createdAt: a?.created_at ?? a?.createdAt, graphCreatedAt,
        blockIds: [...xml.matchAll(/data-block-id="([^"]+)"/g)].map((m) => m[1]), heading: /<heading/.test(xml), bold: /<(strong|bold)|"bold"|marks?="[^"]*bold/.test(xml),
      };
    };
    const fa = await facts(A), fb = await facts(B);
    const needB = () => { if (noImport) skip(noImport); ensure(fb, 'cannot judge: no import into a second home'); };
    await t.check('travel-folder-and-place-survive', { known: 'travel-lossy' }, () => {
      needB();
      ensure(fa.inTrips, `setup: travel-b is not in the folder Trips at the source (parent ${fa.parentOfB})`);
      ensure(fb.inTrips, `source: ${fa.folders} folder(s), travel-b in Trips; after the trip: ${fb.folders} folder(s), travel-b's parent ${fb.parentOfB}`);
    });
    await t.check('travel-document-history-survives', { known: 'travel-lossy' }, () => {
      needB();
      ensure(fb.snapshots === fa.snapshots && fb.revision === fa.revision, `source: ${fa.snapshots} snapshots, revision ${fa.revision}; after: ${fb.snapshots} snapshots, revision ${fb.revision}`);
    });
    await t.check('travel-restore-point-survives', { known: 'travel-lossy' }, () => {
      needB();
      ensure(fb.restorePoints >= fa.restorePoints && fa.restorePoints > 0, `restore points: source ${fa.restorePoints}, after ${fb.restorePoints}`);
    });
    await t.check('travel-artifact-survives', { known: 'travel-lossy' }, () => {
      needB();
      ensure(fa.artifact, 'setup: no artifact at the source');
      ensure(fb.artifact, `source has itinerary.txt (${fa.artifacts} artifacts); after: ${fb.artifacts} artifacts`);
    });
    await t.check('travel-created-at-survives', { known: 'travel-lossy' }, () => {
      needB();
      ensure(fa.createdAt && fb.createdAt === fa.createdAt, `createdAt of travel-a: source ${fa.createdAt}, after ${fb.createdAt}`);
    });
    await t.check('travel-block-ids-and-formatting-survive', {}, () => {
      needB();
      ensure(fa.blockIds.length && fa.blockIds.join() === fb.blockIds.join(), `block ids: source [${fa.blockIds}], after [${fb.blockIds}]`);
      ensure(fb.heading && fb.bold, `after the trip: heading ${fb.heading}, bold ${fb.bold}`);
      return `${fb.blockIds.length} block ids kept, heading and bold kept`;
    });
    await t.check('travel-export-carries-no-absolute-path', { known: 'export-leaks-paths' }, () => {
      if (noExport) skip(noExport);
      ensure(ex?.code === 0, 'cannot judge: no export');
      const text = fs.readFileSync(out, 'utf8');
      const leaks = [...new Set([...text.matchAll(/(localPath|ydocStatePath|[A-Za-z]*[Pp]ath)[^\n]{0,40}?(\/(?:tmp|home|root|Users|var)\/[^\s"'<>]+)/g)].map((m) => m[1]))];
      ensure(!text.includes(root) && !leaks.length, `the export names paths of the source machine: ${leaks.join(', ') || 'the source home'}`);
    });

    // The engine's own archive route: the bundled onboarding archive, imported under a new id.
    await t.check('engine-archive-import-ends-succeeded', { known: 'archive-import-false-failure' }, async () => {
      if (!archiveJob) skip('no onboarding archive given (--onboarding-archive; the engine source keeps it at src-tauri/resources/onboarding/onboarding-v2.tar.gz)');
      const { status, secs, arrived, error } = await archiveJob;
      ensure(!error, error);
      ensure(status === 'succeeded', `the job ended ${status} after ${secs} s; the graph ${arrived ? 'did arrive' : 'did not arrive'}`);
      return `succeeded in ${secs} s`;
    });

    // -------- graph backup / graph restore: the local way a graph travels whole.
    const noBackup = !(has('graph backup') && has('graph restore')) && 'this sophia has no `graph backup` and `graph restore` verbs yet';
    const bk = path.join(root, 'out', 'travel.tar.gz');
    const tree = (d) => { const out = []; const walk = (x) => { for (const e of fs.readdirSync(x, { withFileTypes: true })) { const p = path.join(x, e.name); out.push(path.relative(d, p)); if (e.isDirectory()) walk(p); } }; if (fs.existsSync(d)) walk(d); return out.sort().join('\n'); };
    if (archiveJob) await archiveJob; // the archive job runs on A: let it end before A stops
    // A published Operation (the workflow vocab's Operation in :projection:api, which no file of the graph rebuilds).
    const published = await fetch(`${A.base}/emporium/ingest/${GRAPH}`, { method: 'POST', headers: { authorization: `Bearer ${A.key}`, 'content-type': 'application/json' }, body: JSON.stringify({ vocab: 'workflow', payload: { kind: 'generic', records: [
      { kind: 'Operation', localId: 'travel.plan', operationId: 'travel.plan', method: 'POST', path: '/travel/plan', summary: 'Plan' }] } }) }).then((r) => r.status).catch(() => 0);
    const opsOf = async (h, g) => { const r = await fetch(`${h.base}/o/user:owner/g/${g}/api/sparql/query`, { method: 'POST', headers: { authorization: `Bearer ${h.key}`, 'content-type': 'application/json' }, body: JSON.stringify({ query: `SELECT ?s WHERE { GRAPH <urn:mnemosyne:local:graph:${g}:projection:api> { ?s a <http://mnemosyne.dev/workflow#Operation> } }` }) }); return ((await r.json().catch(() => ({}))).rows ?? []).map((b) => String(b.s)); };
    // While the engine runs: an engine with backup_graph makes the copy at one point in time; an older one is
    // refused with "upgrade". Either way nothing is left beside --out but the archive.
    const runDir = path.join(root, 'out-running'); fs.mkdirSync(runDir, { recursive: true });
    const bkRun = path.join(runDir, 'travel-running.tar.gz');
    // As the CLI decides: does the control plane list backup_graph?
    const tl = await fetch(`${A.base}/control/mcp`, { method: 'POST', headers: { authorization: `Bearer ${A.key}`, 'content-type': 'application/json', accept: 'application/json, text/event-stream' }, body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'tools/list', params: {} }) }).then((r) => r.text()).catch(() => '');
    const offers = /"backup_graph"/.test(tl);
    // The same probe for `restore --as`: an engine whose control plane lists duplicate_graph_from_folder (gardend
    // >= 5126bf8) copies the archive from a temporary folder, beside the graph it came from; an older one needs the
    // archive's own id free.
    const fromFolder = /"duplicate_graph_from_folder"/.test(tl);
    const noFromFolder = !fromFolder && 'this engine has no duplicate_graph_from_folder (it predates 5126bf8): see restore-as-on-an-engine-without-from-folder-needs-the-id-free';
    const noRunning = !offers && 'this engine has no backup_graph (it predates d74cc39): see backup-on-an-engine-without-backup-graph-says-upgrade';
    let bjr, writes = [], busyAfter;
    if (!noBackup && offers) {
      await callTool(A.mcp, 'write_document', { graphId: GRAPH, documentId: 'busy', title: 'busy', content: 'busy before', format: 'markdown' }, { token: A.key });
      let writing = true, k = 0;
      const writer = (async () => { while (writing) { const v = `during ${k++}`; const w = await callTool(A.mcp, 'write_document', { graphId: GRAPH, documentId: 'busy', title: 'busy', content: v, format: 'markdown' }, { token: A.key }); writes.push({ v, ok: w.ok }); } })();
      await sleep(100);
      const r = await A.go(['graph', 'backup', GRAPH, '--out', bkRun, '--json']);
      await sleep(100);
      writing = false; await writer;
      bjr = { r, j: parse(r.stdout) };
      busyAfter = String((await callTool(A.mcp, 'read_document', { graphId: GRAPH, documentId: 'busy', format: 'markdown' }, { token: A.key })).payload?.content ?? '');
    }
    await t.check('backup-on-an-engine-without-backup-graph-says-upgrade', {}, async () => {
      if (noBackup) skip(noBackup);
      if (offers) skip('this engine offers backup_graph: see backup-while-running-uses-the-engine-copy');
      const r = await A.go(['graph', 'backup', GRAPH, '--out', bkRun, '--json']);
      const left = fs.readdirSync(runDir);
      ensure(r.code === 1 && /upgrade/.test(r.stdout + r.stderr), `backup with an old engine up: ${said(r)}`);
      ensure(!left.length, `left beside --out: ${left.join(', ')}`);
      return `exit 1, says to stop or upgrade; nothing left beside --out`;
    });
    await t.check('backup-while-running-uses-the-engine-copy', { known: 'backup-graph-absent' }, async () => {
      if (noBackup) skip(noBackup);
      if (!offers) fail(noRunning);
      ensure(bjr.r.code === 0 && fs.existsSync(bkRun), `backup with the engine running: ${said(bjr.r)}`);
      ensure(/backup_graph/.test(JSON.stringify(bjr.j?.via ?? '')), `.via is ${JSON.stringify(bjr.j?.via)}`);
      ensure(bjr.j?.sha256 === sha256(bkRun), `.sha256 ${bjr.j?.sha256}, the file is ${sha256(bkRun)}`);
      return `exit 0; via ${bjr.j.via.copy}; sha256 matches`;
    });
    await t.check('backup-leaves-no-temporary-copy', { known: 'backup-graph-absent' }, async () => {
      if (noBackup) skip(noBackup);
      if (!offers) fail(noRunning);
      const left = fs.readdirSync(runDir).filter((f) => f !== path.basename(bkRun));
      ensure(!left.length, `beside --out after the backup: ${left.join(', ')}`);
      return 'only the archive is beside --out';
    });
    let bj;
    await t.check('backup-after-down-matches-its-printed-sha256', {}, async () => {
      if (noBackup) skip(noBackup);
      await A.go(['down', '--json'], 30000);
      const r = await A.go(['graph', 'backup', GRAPH, '--out', bk, '--json']);
      bj = parse(r.stdout);
      ensure(r.code === 0 && fs.existsSync(bk), `backup after sophia down: ${said(r)}`);
      ensure(bj?.sha256 === sha256(bk), `.sha256 ${bj?.sha256}, the file is ${sha256(bk)}`);
      return `${bj.files} files, ${fs.statSync(bk).size} bytes, sha256 matches`;
    });
    const tarList = async (f) => (await run('tar', ['-tzf', f], { timeoutMs: 30000 })).stdout.trim().split('\n').filter(Boolean);
    await t.check('backup-archive-holds-no-lock-or-log-files', {}, async () => {
      if (noBackup) skip(noBackup);
      ensure(bj, 'cannot judge: no backup');
      const names = await tarList(bk);
      const bad = names.filter((n) => /(^|\/)(LOCK|LOG(\.old.*)?)$|\.lock$/.test(n));
      ensure(names[0] === 'sophia-backup.json', `the first entry is ${names[0]}`);
      ensure(!bad.length, `the archive holds ${bad.join(', ')}`);
      return `${names.length} entries, the manifest first, no LOCK, LOG or .lock`;
    });
    for (const verb of ['backup', 'restore']) {
      await t.check(`${verb}-through-a-door-exits-3`, {}, async () => {
        if (noBackup) skip(noBackup);
        const args = verb === 'backup' ? ['graph', 'backup', GRAPH, '--out', path.join(root, 'out', 'door.tar.gz')] : ['graph', 'restore', bk];
        const r = await A.go([...args, '--door', 'http://127.0.0.1:9', '--json']);
        ensure(r.code === 3, `graph ${verb} --door <url>: ${said(r)}`);
      });
    }
    // The second home: up once (the engine records its storage format), down, restore.
    let C, fc;
    const cHome = path.join(root, 'home-c', 'home');
    await t.check('restore-into-another-home', {}, async () => {
      if (noBackup) skip(noBackup);
      ensure(bj, 'cannot judge: no backup');
      C = await home(ctx, root, 'home-c');
      await C.go(['down', '--json'], 30000);
      const r = await C.go(['graph', 'restore', bk, '--json']);
      ensure(r.code === 0, `graph restore: ${said(r)}`);
      return said(r);
    });
    await t.check('restore-a-second-time-exits-1', {}, async () => {
      if (noBackup) skip(noBackup);
      ensure(C, 'cannot judge: no first restore');
      const pre = tree(cHome);
      const r = await C.go(['graph', 'restore', bk, '--json']);
      ensure(r.code === 1 && tree(cHome) === pre, `a second restore: ${said(r)}; home changed: ${tree(cHome) !== pre}`);
    });
    // Damaged archives, into a home of their own: nothing may be placed.
    const remade = async (name, edit) => {
      const x = path.join(root, 'out', `${name}.d`); fs.mkdirSync(x, { recursive: true });
      const names = await tarList(bk);
      await run('tar', ['-xzf', bk, '-C', x], { timeoutMs: 30000 });
      edit(x, names);
      const f = path.join(root, 'out', `${name}.tar.gz`);
      const r = await run('tar', ['-czf', f, '-C', x, '--no-recursion', ...names], { timeoutMs: 30000 });
      if (r.code !== 0) throw new Error(`tar: ${said(r)}`);
      fs.rmSync(x, { recursive: true, force: true });
      return f;
    };
    let D;
    const damaged = async (f) => {
      if (!D) { D = await home(ctx, root, 'home-d'); await D.go(['down', '--json'], 30000); }
      const dHome = path.join(D.dir, 'home');
      const pre = tree(dHome);
      const r = await D.go(['graph', 'restore', f, '--json']);
      const was = new Set(pre.split('\n')), added = tree(dHome).split('\n').filter((n) => n && !was.has(n));
      const placed = added.filter((n) => !fs.statSync(path.join(dHome, n)).isDirectory()), dirs = added.filter((n) => !placed.includes(n));
      ensure(r.code === 1 && !placed.length, `restore of a damaged archive: ${said(r)}; files placed: ${placed.slice(0, 4).join(', ')}`);
      ensure(!dirs.length, `exit 1 and no file placed, but it left ${dirs.join(', ')}`);
      return 'exit 1; nothing placed, no directory left';
    };
    await t.check('restore-of-an-archive-with-one-changed-byte-exits-1-and-places-nothing', {}, async () => {
      if (noBackup) skip(noBackup);
      ensure(bj, 'cannot judge: no backup');
      const f = await remade('flipped', (x, names) => {
        const victim = names.map((n) => path.join(x, n)).find((p) => !p.endsWith('sophia-backup.json') && fs.statSync(p).isFile() && fs.statSync(p).size > 0);
        const b = fs.readFileSync(victim); b[Math.floor(b.length / 2)] ^= 0x01; fs.writeFileSync(victim, b);
      });
      return damaged(f);
    });
    await t.check('restore-of-a-newer-storage-format-exits-1-and-places-nothing', {}, async () => {
      if (noBackup) skip(noBackup);
      ensure(bj, 'cannot judge: no backup');
      const f = await remade('format99', (x) => {
        const p = path.join(x, 'sophia-backup.json'); const m = JSON.parse(fs.readFileSync(p, 'utf8'));
        m.engine = { ...(m.engine || {}), storageFormat: 99 }; fs.writeFileSync(p, JSON.stringify(m));
      });
      return damaged(f);
    });
    if (C) {
      const up = await C.go(['up', '--json']);
      const j = parse(up.stdout);
      if (up.code === 0 && j?.home) {
        const rec = readJson(path.join(j.home, 'loopback.json'));
        C = { ...C, base: `http://127.0.0.1:${rec.port}`, mcp: `http://127.0.0.1:${rec.port}/mcp`, key: readJson(path.join(j.home, 'selfhost-key.json'))?.key };
        // A's own engine is down: the source facts are fa, taken while it ran.
        fc = await facts(C);
      }
    }
    const readOn = async (h, g, d) => String((await callTool(h.mcp, 'read_document', { graphId: g, documentId: d, format: 'markdown' }, { token: h.key })).payload?.content ?? '');
    const graphsOf = (h) => { const g = path.join(h, 'sophia', 'graphs'); return fs.existsSync(g) ? fs.readdirSync(g) : []; };
    const engineUp = (h) => { const rec = readJson(path.join(h, 'sophia', 'loopback.json')); try { return Boolean(rec?.pid) && process.kill(rec.pid, 0); } catch { return false; } };
    const needC = () => { if (noBackup) skip(noBackup); ensure(fc, 'cannot judge: no restored home to read'); };
    await t.check('backup-keeps-documents-folder-and-place', {}, async () => {
      needC();
      const got = await snapshot(C);
      ensure(same(before, got), `documents ${JSON.stringify(got.docs)} RDF ${got.rdf}; expected ${JSON.stringify(before.docs)} RDF ${before.rdf}`);
      ensure(fc.inTrips, `after restore: ${fc.folders} folder(s), travel-b's parent ${fc.parentOfB}`);
      return `2 documents and ${got.rdf} RDF triples; travel-b in Trips`;
    });
    await t.check('backup-keeps-document-history', {}, () => {
      needC();
      ensure(fc.snapshots === fa.snapshots && fc.revision === fa.revision, `source: ${fa.snapshots} snapshots, revision ${fa.revision}; restored: ${fc.snapshots}, revision ${fc.revision}`);
      return `${fc.snapshots} snapshots, revision ${fc.revision}`;
    });
    await t.check('backup-keeps-the-restore-point', {}, () => {
      needC();
      ensure(fa.restorePoints > 0 && fc.restorePoints === fa.restorePoints, `restore points: source ${fa.restorePoints}, restored ${fc.restorePoints}`);
    });
    await t.check('backup-keeps-the-artifact', {}, () => {
      needC();
      ensure(fc.artifact, `restored: ${fc.artifacts} artifacts, no itinerary.txt`);
    });
    await t.check('backup-keeps-created-at-and-block-ids', {}, () => {
      needC();
      ensure(fa.createdAt && fc.createdAt === fa.createdAt, `createdAt of travel-a: source ${fa.createdAt}, restored ${fc.createdAt}`);
      ensure(fa.blockIds.join() === fc.blockIds.join() && fc.heading && fc.bold, `block ids or formatting differ`);
      return `createdAt ${fc.createdAt}; ${fc.blockIds.length} block ids`;
    });
    // restore --as beside the live graph it came from (home C holds the restored travel, which then moves on).
    const OLD_A = DOCS['travel-a'], NEW_A = 'Travel note A: OSPREY-41, changed after the backup.';
    const liveFiles = (d) => { const out = {}; for (const n of tree(d).split('\n').filter(Boolean)) { const p = path.join(d, n); if (fs.statSync(p).isFile() && !/^(LOCK|LOG|LOG\.old\..*|\.lock)$/.test(path.basename(n))) out[n] = sha256(p); } return out; };
    const pidOf = (h) => readJson(path.join(h, 'sophia', 'loopback.json'))?.pid;
    const alive = (pid) => { try { return Boolean(pid) && process.kill(pid, 0); } catch { return false; } };
    let running, beside, besideFacts;
    const cTmp = path.join(root, 'tmp-c'); fs.mkdirSync(cTmp, { recursive: true });
    const cGo = (args) => run(ctx.sophia, args, { env: { ...C.env, TMPDIR: cTmp }, cwd: C.dir, timeoutMs: 120000 });
    if (fc) {
      await callTool(C.mcp, 'write_document', { graphId: GRAPH, documentId: 'travel-a', title: 'travel-a', content: NEW_A, format: 'markdown' }, { token: C.key });
      await callTool(C.mcp, 'create_graph', { graph_id: 'taken-here', title: 'taken here' }, { token: C.key });
      // With the engine running.
      const pid = pidOf(cHome), pre = tree(cHome);
      const r = await cGo(['graph', 'restore', bk, '--as', 'travel-older-running', '--json']);
      running = { r, j: parse(r.stdout), pid, pidAfter: pidOf(cHome), alive: alive(pid), preTree: pre, postTree: tree(cHome), read: r.code === 0 ? await readOn(C, 'travel-older-running', 'travel-a') : undefined };
      // With the engine stopped: the live graph's files before and after.
      await C.go(['down', '--json'], 30000);
      const before = liveFiles(path.join(cHome, 'sophia', 'graphs', GRAPH)), preTree = tree(cHome);
      const b = await cGo(['graph', 'restore', bk, '--as', 'travel-older', '--json']);
      beside = { r: b, j: parse(b.stdout), before, after: liveFiles(path.join(cHome, 'sophia', 'graphs', GRAPH)), preTree, postTree: tree(cHome), up: engineUp(cHome), tmpLeft: fs.readdirSync(cTmp) };
      const up = parse((await C.go(['up', '--json'])).stdout);
      const rec = up?.home && readJson(path.join(up.home, 'loopback.json'));
      if (rec) {
        C = { ...C, base: `http://127.0.0.1:${rec.port}`, mcp: `http://127.0.0.1:${rec.port}/mcp`, key: readJson(path.join(up.home, 'selfhost-key.json'))?.key };
        besideFacts = { copy: b.code === 0 ? await readOn(C, 'travel-older', 'travel-a') : undefined, live: await readOn(C, GRAPH, 'travel-a') };
      }
    }
    const needBeside = () => { if (noBackup) skip(noBackup); ensure(beside, 'cannot judge: no restored home to restore beside'); };
    const besideRow = { known: 'folder-dup-absent' };
    await t.check('restore-as-on-an-engine-without-from-folder-needs-the-id-free', {}, () => {
      needBeside();
      if (fromFolder) skip('this engine copies from a folder (duplicate_graph_from_folder): see restore-as-beside-the-live-graph-reads-the-older-copy');
      // The CLI starts the engine to ask what it offers and stops it again, so the engine's own runtime files move;
      // the claim is about the graphs: nothing placed, and the live graph's files unchanged.
      const g = (t) => t.split('\n').filter((n) => n.startsWith('sophia/graphs/') && !/(^|\/)(LOCK|LOG|LOG\.old\..*|\.lock)$/.test(n));
      const was = g(beside.preTree), now = g(beside.postTree);
      const delta = [...now.filter((n) => !was.includes(n)).map((n) => `+${n}`), ...was.filter((n) => !now.includes(n)).map((n) => `-${n}`)];
      const changed = Object.keys(beside.before).filter((k) => beside.before[k] !== beside.after[k]);
      ensure(beside.r.code === 3 && !delta.length && !changed.length, `restore --as while ${GRAPH} is taken here, on an engine without duplicate_graph_from_folder: ${said(beside.r)}; under graphs/: ${delta.slice(0, 8).join(' ') || 'nothing added or removed'}; ${changed.length} of the live graph's files changed`);
      return `${said(beside.r).replace(/\/tmp\/\S+/g, '<home>').slice(0, 120)}; nothing placed under graphs/, the live graph's ${Object.keys(beside.before).length} files unchanged`;
    });
    await t.check('restore-as-beside-the-live-graph-reads-the-older-copy', besideRow, () => {
      needBeside();
      if (!fromFolder) fail(noFromFolder);
      ensure(beside.r.code === 0, `restore --as travel-older beside the live ${GRAPH}: ${said(beside.r)}`);
      ensure(/duplicate_graph_from_folder/.test(String(beside.j?.route)), `.route is ${JSON.stringify(beside.j?.route)}`);
      ensure(besideFacts?.copy?.includes(OLD_A) && !besideFacts.copy.includes('changed after') && besideFacts.live.includes(NEW_A), `travel-older/travel-a reads ${JSON.stringify(besideFacts?.copy?.slice(0, 60))}; ${GRAPH}/travel-a reads ${JSON.stringify(besideFacts?.live?.slice(0, 60))}`);
      return `exit 0 via ${beside.j.route.split(' ')[0]}; the copy reads the backed-up text, the live graph its newer one (${beside.j.restorePointCount} restore point(s) carried)`;
    });
    await t.check('restore-as-beside-leaves-the-live-graph-files-unchanged', besideRow, () => {
      needBeside();
      if (!fromFolder) fail(noFromFolder);
      ensure(beside.r.code === 0, `cannot judge: ${said(beside.r)}`);
      const keys = [...new Set([...Object.keys(beside.before), ...Object.keys(beside.after)])];
      const changed = keys.filter((k) => beside.before[k] !== beside.after[k]);
      ensure(keys.length && !changed.length, `graphs/${GRAPH}: ${changed.length} of ${keys.length} files differ: ${changed.slice(0, 4).join(', ')}`);
      return `${keys.length} files of graphs/${GRAPH} hashed before and after (LOCK and LOG left out): all the same`;
    });
    await t.check('restore-as-from-folder-leaves-no-temporary-folder', besideRow, () => {
      needBeside();
      if (!fromFolder) fail(noFromFolder);
      ensure(beside.r.code === 0, `cannot judge: ${said(beside.r)}`);
      const added = beside.postTree.split('\n').filter((n) => n && !beside.preTree.split('\n').includes(n) && !n.startsWith('sophia/graphs/travel-older'));
      ensure(!beside.tmpLeft.length, `left in TMPDIR: ${beside.tmpLeft.join(', ')}`);
      ensure(!added.some((n) => /sophia-restore-/.test(n)), `left in the home: ${added.filter((n) => /sophia-restore-/.test(n)).join(', ')}`);
      ensure(!beside.up, 'the engine started for the copy is still running');
      return 'TMPDIR empty afterwards, nothing staged in the home, and the engine started for it stopped again';
    });
    await t.check('restore-as-with-the-engine-running-leaves-it-running', {}, () => {
      needBeside();
      ensure(running.alive && running.pidAfter === running.pid, `the engine (pid ${running.pid}) after restore --as: ${running.alive ? 'alive' : 'gone'}, the record names pid ${running.pidAfter}`);
      if (fromFolder) {
        ensure(running.r.code === 0 && running.read?.includes(OLD_A), `restore --as with the engine up: ${said(running.r)}; the copy reads ${JSON.stringify(running.read?.slice(0, 60))}`);
        return `exit 0; the same engine (pid ${running.pid}) still runs and serves travel-older-running`;
      }
      ensure(running.r.code === 1 && /sophia down/.test(running.r.stdout + running.r.stderr) && running.postTree === running.preTree, `restore --as with an engine too old to copy from a folder up: ${said(running.r)}; home changed: ${running.postTree !== running.preTree}`);
      return `an engine without duplicate_graph_from_folder: exit 1, says to stop it with \`sophia down\`; the engine (pid ${running.pid}) still runs, nothing changed`;
    });
    await t.check('restore-as-onto-a-taken-new-id-refuses', {}, async () => {
      needBeside();
      if (C.key) await C.go(['down', '--json'], 30000);
      const pre = tree(cHome);
      const r = await cGo(['graph', 'restore', bk, '--as', 'taken-here', '--json']);
      ensure(r.code === 1 && tree(cHome) === pre && /already has a graph taken-here/.test(r.stdout + r.stderr), `restore --as taken-here (a graph of this home): ${said(r)}; home changed: ${tree(cHome) !== pre}`);
      return said(r).replace(/\/tmp\/\S+/g, '<home>');
    });

    // The running copy, restored into a home of its own.
    let F, fF;
    if (!noBackup && offers && bjr?.r.code === 0) {
      F = await home(ctx, root, 'home-f');
      await F.go(['down', '--json'], 30000);
      const rr = await F.go(['graph', 'restore', bkRun, '--json']);
      if (rr.code === 0) {
        const up = parse((await F.go(['up', '--json'])).stdout);
        const rec = up?.home && readJson(path.join(up.home, 'loopback.json'));
        if (rec) F = { ...F, base: `http://127.0.0.1:${rec.port}`, mcp: `http://127.0.0.1:${rec.port}/mcp`, key: readJson(path.join(up.home, 'selfhost-key.json'))?.key };
        fF = rec && await facts(F);
      } else fF = { restoreFailed: said(rr) };
    }
    const needF = () => { if (noBackup) skip(noBackup); if (!offers) fail(noRunning); ensure(fF && !fF.restoreFailed, `cannot judge: the running copy did not restore (${fF?.restoreFailed ?? 'no copy'})`); };
    await t.check('backup-while-running-is-one-point-in-time', { known: 'backup-graph-absent' }, async () => {
      needF();
      const busy = await readOn(F, GRAPH, 'busy');
      const failed = writes.filter((w) => !w.ok);
      ensure(writes.length && !failed.length, `${failed.length} of ${writes.length} writes during the backup failed`);
      ensure(busyAfter.includes(writes.at(-1).v), `the live note reads ${busyAfter.slice(0, 40)}, the last write was ${writes.at(-1).v}`);
      ensure(/busy before|during \d+/.test(busy) && !busy.includes(writes.at(-1).v), `the copy's busy note reads ${busy.slice(0, 40)}; the last write was ${writes.at(-1).v}`);
      return `${writes.length} writes during the backup, all succeeded; the copy holds "${busy.trim().slice(0, 20)}", the live graph the last ("${writes.at(-1).v}")`;
    });
    await t.check('backup-while-running-restores-every-note-it-holds', { known: 'backup-graph-absent' }, async () => {
      needF();
      const got = await snapshot(F);
      ensure(same(before, got) && fF.inTrips && fF.snapshots === fa.snapshots && fF.artifact && fF.createdAt === fa.createdAt, `restored: documents ${JSON.stringify(got.docs)}, in Trips ${fF.inTrips}, ${fF.snapshots} snapshots (source ${fa.snapshots}), artifact ${fF.artifact}, createdAt ${fF.createdAt}`);
      return `the notes, folder and place, ${fF.snapshots} snapshots, the artifact and createdAt`;
    });
    await t.check('backup-while-running-keeps-the-restore-point', { known: 'backup-graph-absent' }, () => {
      needF();
      ensure(fF.restorePoints === fa.restorePoints && fa.restorePoints > 0, `restore points: source ${fa.restorePoints}, the running copy ${fF.restorePoints}`);
    });
    await t.check('backup-while-running-a-write-lands-after-restore', { known: 'backup-graph-absent' }, async () => {
      needF();
      const w = await callTool(F.mcp, 'write_document', { graphId: GRAPH, documentId: 'after', title: 'after', content: 'written after the restore', format: 'markdown' }, { token: F.key });
      ensure(w.ok && (await readOn(F, GRAPH, 'after')).includes('written after the restore'), `a write after the restore: HTTP ${w.status}`);
    });
    if (F) await F.go(['down', '--json'], 30000);

    // restore --as <new> while the archive's own id is free: the engine copies it to the new id.
    const fresh = async (name) => { const h = await home(ctx, root, name); await h.go(['down', '--json'], 30000); return h; };
    let E, ej, eHome;
    if (!noBackup && bj) {
      E = await fresh('home-e'); eHome = path.join(E.dir, 'home');
      const r = await E.go(['graph', 'restore', bk, '--as', 'travel-copy', '--json']);
      ej = { r, j: parse(r.stdout) };
    }
    let eUp;
    const needE = async () => {
      if (noBackup) skip(noBackup);
      ensure(ej?.r.code === 0, `graph restore --as travel-copy: ${ej ? said(ej.r) : 'no backup'}`);
      if (!eUp) {
        const up = parse((await E.go(['up', '--json'])).stdout);
        const rec = up?.home && readJson(path.join(up.home, 'loopback.json'));
        ensure(rec, 'sophia up after the restore did not start');
        eUp = { base: `http://127.0.0.1:${rec.port}`, mcp: `http://127.0.0.1:${rec.port}/mcp`, key: readJson(path.join(up.home, 'selfhost-key.json'))?.key };
      }
      return eUp;
    };
    const leftAfterAs = E && { graphs: graphsOf(eHome), running: engineUp(eHome) };
    await t.check('restore-as-leaves-no-original-and-no-engine-running', {}, async () => {
      await needE();
      ensure(!leftAfterAs.graphs.includes(GRAPH) && leftAfterAs.graphs.includes('travel-copy'), `graphs after --as: ${leftAfterAs.graphs.join(', ')}`);
      ensure(!leftAfterAs.running, 'an engine is still running after restore --as');
      return `graphs: ${leftAfterAs.graphs.join(', ')}; the engine was stopped again (engineStoppedAgain ${ej.j?.engineStoppedAgain})`;
    });
    await t.check('restore-as-keeps-every-note', {}, async () => {
      const h = await needE();
      const got = {}; for (const id of [...Object.keys(DOCS), 'travel-h']) got[id] = String((await callTool(h.mcp, 'read_document', { graphId: 'travel-copy', documentId: id, format: 'markdown' }, { token: h.key })).payload?.content ?? '');
      ensure(Object.entries(DOCS).every(([id, c]) => got[id].includes(c)) && got['travel-h'].includes('Version 3'), `notes under travel-copy: ${JSON.stringify(got).slice(0, 200)}`);
      return 'travel-a, travel-b and travel-h read under the new id';
    });
    await t.check('restore-as-keeps-createdAt', { known: 'duplicate-drops-restore-points' }, async () => {
      const h = await needE();
      const lg = await callTool(h.mcp, 'list_graphs', {}, { token: h.key });
      const row = (lg.payload?.graphs || []).find((g) => g.graph_id === 'travel-copy');
      ensure(String(row?.created_at) === String(fa.graphCreatedAt) && fa.graphCreatedAt, `createdAt: source ${fa.graphCreatedAt}, travel-copy ${row?.created_at}`);
      return `created_at ${row.created_at}, the source's`;
    });
    await t.check('restore-as-keeps-the-restore-point-and-restoring-to-it-works', { known: 'duplicate-drops-restore-points' }, async () => {
      const h = await needE();
      const rps = (await callTool(h.mcp, 'list_restore_points', { graphId: 'travel-copy' }, { token: h.key })).payload?.restorePoints || [];
      const rp = rps.find((x) => x.label === 'before the trip');
      ensure(rp, `restore points under travel-copy: ${JSON.stringify(rps.map((x) => x.label))} (restorePointCount ${ej.j?.restorePointCount})`);
      const op = (await callTool(h.mcp, 'restore_to_restore_point', { graphId: 'travel-copy', restorePointId: rp.restorePointId }, { token: h.key })).payload?.operationId;
      let phase;
      for (let i = 0; i < 100 && op; i++) { phase = (await callTool(h.mcp, 'get_restore_operation', { graphId: 'travel-copy', operationId: op }, { token: h.key })).payload?.phase; if (phase === 'succeeded' || phase === 'failed') break; await sleep(100); }
      ensure(phase === 'succeeded', `restoring travel-copy to "before the trip": ${phase ?? 'no operation'}`);
      return '"before the trip" is there, and restoring to it succeeded';
    });
    await t.check('restore-as-carries-published-operations', { known: 'duplicate-drops-operations' }, async () => {
      const h = await needE();
      ensure(published === 200, `setup: publishing an Operation in ${GRAPH}: HTTP ${published}`);
      const got = await opsOf(h, 'travel-copy');
      ensure(got.length === 1 && got[0].includes(':travel-copy:projection:api:operation:travel.plan'), `travel-copy's :projection:api holds ${JSON.stringify(got)} (route: ${ej.j?.route})`);
      return `travel-copy holds ${got[0].replace(/^<|>$/g, '')} (route: ${String(ej.j?.route).split(' ')[0]})`;
    });
    if (eUp) await E.go(['down', '--json'], 30000);
    // A step fails after something is placed. Only the older route places anything (under the archive's own id,
    // then the engine copies it and purges the original): an engine that starts once, for the probe, and cannot
    // start again for the copy leaves the placed original, and the CLI must say so. An engine that copies from a
    // folder places nothing in the home, so the step that can fail is the engine's copy itself: an archive whose
    // folder holds only graph.json (its manifest says so, so the CLI's checks pass) is refused by the engine as
    // no_store, and nothing may be left.
    await t.check('restore-as-says-what-is-left-when-a-step-fails', {}, async () => {
      if (noBackup) skip(noBackup);
      ensure(bj, 'cannot judge: no backup');
      if (fromFolder) skip('this engine copies from a folder and places nothing under the archive\'s id, so no step leaves anything: see restore-as-from-folder-a-refused-copy-leaves-nothing');
      const H = await fresh('home-h');
      const hHome = path.join(H.dir, 'home');
      const once = path.join(H.dir, 'gardend-that-starts-once');
      fs.writeFileSync(once, `#!/bin/sh\nif [ "$1" = serve ]; then\n  n=$(cat "$0.starts" 2>/dev/null || echo 0); n=$((n+1)); echo $n > "$0.starts"\n  [ $n -ge 2 ] && exit 1\nfi\nexec ${JSON.stringify(ctx.engine)} "$@"\n`, { mode: 0o755 });
      const r = await run(ctx.sophia, ['graph', 'restore', bk, '--as', 'travel-copy', '--garden-bin', once, '--json'], { env: { ...H.env, SOPHIA_MCP_LOCAL_HEALTH_TIMEOUT: '5' }, cwd: H.dir, timeoutMs: 90000 });
      const said2 = String(parse(r.stdout)?.error ?? r.stderr);
      const now = graphsOf(hHome);
      const starts = fs.readFileSync(`${once}.starts`, 'utf8').trim();
      ensure(r.code === 1, `restore --as with an engine that starts once (${starts} starts asked): ${said(r)}`);
      ensure(/What is left/.test(said2) && now.includes(GRAPH) && said2.includes(`graphs/${GRAPH}`) && !now.includes('travel-copy'), `what it said: ${said2.slice(-220)}; graphs now: ${now.join(', ')}`);
      return `${starts} starts asked, the second refused; ` + said2.match(/What is left[^;]*/)?.[0]?.replace(/\/tmp\/[^ :]+/g, '<home>').slice(0, 160);
    });
    await t.check('restore-as-from-folder-a-refused-copy-leaves-nothing', { known: 'folder-dup-absent' }, async () => {
      if (noBackup) skip(noBackup);
      ensure(bj, 'cannot judge: no backup');
      if (!fromFolder) fail(noFromFolder);
      const f = await remade('storeless', (x, names) => {
        const p = path.join(x, 'sophia-backup.json'); const m = JSON.parse(fs.readFileSync(p, 'utf8'));
        m.files = m.files.filter((e) => e.path === 'graph.json'); fs.writeFileSync(p, JSON.stringify(m));
        names.splice(0, names.length, 'sophia-backup.json', `${GRAPH}/graph.json`);
      });
      const I = await fresh('home-i');
      const iHome = path.join(I.dir, 'home');
      const iTmp = path.join(root, 'tmp-i'); fs.mkdirSync(iTmp, { recursive: true });
      const pre = graphsOf(iHome).join();
      const r = await run(ctx.sophia, ['graph', 'restore', f, '--as', 'travel-copy', '--json'], { env: { ...I.env, TMPDIR: iTmp }, cwd: I.dir, timeoutMs: 90000 });
      const said2 = String(parse(r.stdout)?.error ?? r.stderr);
      ensure(r.code === 1 && /duplicate_graph_from_folder/.test(said2), `restore --as of an archive without its store: ${said(r)}`);
      ensure(/nothing restored as travel-copy/.test(said2) && /temporary copy is removed/.test(said2), `what it said: ${said2.slice(-220)}`);
      ensure(graphsOf(iHome).join() === pre && !fs.readdirSync(iTmp).length && !engineUp(iHome), `graphs before [${pre}], after [${graphsOf(iHome)}]; TMPDIR holds [${fs.readdirSync(iTmp)}]; engine still up: ${engineUp(iHome)}`);
      return `exit 1: ${said2.replace(/\/tmp\/\S+/g, '<tmp>').slice(0, 200)}; no graph made, TMPDIR empty, the engine stopped again`;
    });
    await t.check('restore-as-without-an-engine-places-nothing', {}, async () => {
      if (noBackup) skip(noBackup);
      ensure(bj, 'cannot judge: no backup');
      const G2 = await fresh('home-g');
      const gHome = path.join(G2.dir, 'home');
      const pre = tree(gHome);
      const bare = { ...G2.env, PATH: G2.env.PATH.split(':').filter((d) => !fs.existsSync(path.join(d, 'gardend'))).join(':') };
      delete bare.SOPHIA_MCP_GARDEN_BIN;
      const r = await run(ctx.sophia, ['graph', 'restore', bk, '--as', 'travel-copy', '--json'], { env: bare, cwd: G2.dir, timeoutMs: 60000 });
      ensure(r.code === 1 && tree(gHome) === pre, `restore --as with no engine to be found: ${said(r)}; home changed: ${tree(gHome) !== pre}`);
      return said(r);
    });
    await t.check('backup-carries-no-source-path', { known: 'backup-carries-source-path' }, async () => {
      if (noBackup) skip(noBackup);
      ensure(bj, 'cannot judge: no backup');
      const srcHome = path.join(A.dir, 'home');
      const scan = async (f, tag) => {
        const x = path.join(root, 'out', `scan-${tag}.d`); fs.mkdirSync(x, { recursive: true });
        await run('tar', ['-xzf', f, '-C', x], { timeoutMs: 30000 });
        const hits = tree(x).split('\n').filter((n) => { const p = path.join(x, n); return fs.statSync(p).isFile() && fs.readFileSync(p).includes(srcHome); });
        fs.rmSync(x, { recursive: true, force: true });
        return hits.map((h) => `${tag}: ${h}`);
      };
      const hits = [...await scan(bk, 'stopped'), ...(fs.existsSync(bkRun) ? await scan(bkRun, 'running') : [])];
      ensure(!hits.length, `the source home's path is inside ${hits.length} file(s): ${hits.slice(0, 4).join(', ')}`);
      return `neither archive (${fs.existsSync(bkRun) ? 'stopped and running' : 'stopped'}) names the source home`;
    });
    for (const h of [C, D].filter(Boolean)) await h.go(['down', '--json'], 30000);

    for (const h of [A, B].filter(Boolean)) await h.go(['down', '--json'], 30000);
  });
  await reap(root);
  if (ownRoot && !ctx.keep) fs.rmSync(root, { recursive: true, force: true });
  return suite;
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  const a = parseArgs(process.argv.slice(2));
  const t0 = Date.now();
  const s = await runTravel({ engine: a.engine && path.resolve(a.engine), sophia: a.sophia && path.resolve(a.sophia), onboardingArchive: a['onboarding-archive'] && path.resolve(a['onboarding-archive']), keep: a.keep });
  printMatrix(s.sorted());
  console.log(`travel suite wall-clock ${((Date.now() - t0) / 1000).toFixed(1)} s`);
  process.exit(s.sorted().some((r) => r.result === 'fail' || r.result === 'error') ? 1 : 0);
}
