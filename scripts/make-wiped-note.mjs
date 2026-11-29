// Make a note wiped the way the 0.1.4 engine wipes one, in a profile you
// name, for testing recovery (`sophia doctor --wiped`, `sophia doc history`,
// `sophia doc restore`). After the app and engine seats' damage-then-open.mjs:
//
//   1. a create pushed through source_push while its blob is read: the
//      reader mints an identity, and the create is left stuck (not applied);
//   2. content written under that identity;
//   3. the client re-sends the stuck create, and the 0.1.4 engine re-runs
//      the create's empty write over the note.
//
//   node scripts/make-wiped-note.mjs <0.1.4 gardend> <profile dir> [--text <the lost text>] [--then <newer gardend>]
//
// --then: afterwards, open the profile with a newer engine and re-send the
// stuck create once, as the client does after an upgrade (an engine with
// identity adoption repairs the create; the text stays lost). `resent` in
// the output is that push's receipt.
//
// Needs an engine with the defect (0.1.4); a fixed engine never leaves the
// create stuck, and the script says so and exits 3. The profile must not be
// served by another engine. Prints one JSON line: {graphId, documentId, text,
// before, after}. Stops the engine it starts.
import fs from 'node:fs';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { cleanEnv, freePort, sleep } from '../conformance/lib/proc.mjs';

const args = process.argv.slice(2);
const flag = (name, dflt) => { const i = args.indexOf(name); return i >= 0 ? args.splice(i, 2)[1] : dflt; };
const text = flag('--text', `the lost text ${randomUUID().slice(0, 8)}`);
const then = flag('--then', null);
const [bin, profile] = args.map((p) => path.resolve(p));
if (!bin || !profile) { console.error('usage: make-wiped-note.mjs <0.1.4 gardend> <profile dir> [--text <text>]'); process.exit(2); }
const GRAPH = 'garden';
const readJson = (p) => { try { return JSON.parse(fs.readFileSync(p, 'utf8')); } catch { return null; } };

fs.mkdirSync(profile, { recursive: true });
function start(bin) {
  return (async () => {
    const port = await freePort();
    const log = fs.openSync(path.join(path.dirname(profile), 'make-wiped-note.log'), 'a');
    try { fs.rmSync(path.join(profile, 'loopback.json')); } catch {}
    const env = cleanEnv({ HOME: process.env.HOME });
    const eng = spawn(bin, ['serve', '--profile', profile, '--port', String(port)], { env, stdio: ['ignore', log, log] });
    const stop = async () => { if (eng.exitCode === null) { eng.kill('SIGTERM'); await new Promise((r) => eng.once('exit', r)); } };
    for (let i = 0; i < 600 && readJson(path.join(profile, 'loopback.json'))?.pid !== eng.pid; i++) await sleep(100);
    const key = readJson(path.join(profile, 'selfhost-key.json'))?.key;
    if (!key) { await stop(); throw new Error('the engine did not come up'); }
    const base = `http://127.0.0.1:${port}`;
    const H = { authorization: `Bearer ${key}`, 'content-type': 'application/json', accept: 'application/json, text/event-stream' };
    let id = 0;
    const call = async (name, a) => {
      const r = await fetch(`${base}/mcp`, { method: 'POST', headers: H, body: JSON.stringify({ jsonrpc: '2.0', id: ++id, method: 'tools/call', params: { name, arguments: a } }) });
      const j = await r.json();
      if (j.error) return { rpcError: j.error };
      return j.result?.structuredContent ?? JSON.parse(j.result?.content?.[0]?.text ?? 'null');
    };
    const blob = async (doc) => { const g = await fetch(`${base}/documents/${GRAPH}/${encodeURIComponent(doc)}/blob`, { headers: H, cache: 'no-store' }); await g.arrayBuffer(); return { status: g.status, inc: g.headers.get('x-document-incarnation') }; };
    const content = async (doc) => (await call('read_document', { graphId: GRAPH, documentId: doc, format: 'markdown' }))?.content;
    return { call, blob, content, stop };
  })();
}

let e = await start(bin);
let out;
try {
  const { call, blob, content } = e;
  const graphs = await call('list_graphs', {});
  if (!JSON.stringify(graphs).includes(`"${GRAPH}"`)) await call('create_graph', { graph_id: GRAPH, title: 'Garden' });
  const gi = (await call('source_pull', { graphId: GRAPH }))?.graphIncarnation;
  let op;
  for (let tries = 0; tries < 20; tries++) {
    const cand = { kind: 'documentLifecycle', operationId: `wipe-${randomUUID()}`, action: 'create', documentId: `doc-wiped-${randomUUID().slice(0, 8)}`, title: 'A note', newDocumentIncarnation: randomUUID() };
    let done = false;
    const push = call('source_push', { graphId: GRAPH, graphIncarnation: gi, operations: [cand] }).finally(() => { done = true; });
    while (!done) await blob(cand.documentId);
    const res = await push;
    const b = await blob(cand.documentId);
    if (b.status === 200 && b.inc !== cand.newDocumentIncarnation && !(res?.ok && res?.receipts?.[0]?.status === 'applied')) { op = cand; break; }
  }
  if (!op) { console.error('the engine left no stuck create in 20 tries: it is not the 0.1.4 engine (already fixed)'); await e.stop(); process.exit(3); }
  const w = await call('write_document', { graphId: GRAPH, document_id: op.documentId, content: text });
  if (!w?.success) throw new Error(`write_document failed: ${JSON.stringify(w).slice(0, 200)}`);
  const before = await content(op.documentId);
  // Let the write land in history as its own revision before the wipe.
  await sleep(1500);
  await call('source_push', { graphId: GRAPH, graphIncarnation: gi, operations: [op] });
  const after = await content(op.documentId);
  out = { graphId: GRAPH, documentId: op.documentId, text, before, after };
  await e.stop();
  if (then) {
    e = await start(path.resolve(then));
    const res = await e.call('source_push', { graphId: GRAPH, graphIncarnation: gi, operations: [op] });
    const r = res?.receipts?.[0];
    out.resent = r ? { status: r.status, effectError: r.effectError ?? null, adoptedIdentity: r.outcome?.adoptedIdentity ?? null } : res;
    out.afterResend = await e.content(op.documentId);
  }
  console.log(JSON.stringify(out));
} finally {
  await e.stop();
}
