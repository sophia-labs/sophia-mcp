// Smallest reproduction of the web flake: a new note that never goes live.
//
//   node conformance/web/repro-new-note.mjs --engine-archive-dir <unpacked release> [--trials 20]
//
// Starts the release's gardend on a temporary profile and a free port, opens
// the app once, then creates --trials notes one after another in the same
// page. A trial is "live" when the note's own document socket
// (/hocuspocus/docs/<graph>/<doc>) opens within 5 s of Create. Every trial
// prints what the app showed at 5 s and after --settle-ms (default 20 s), when
// the socket opened, each source_push carrying the note's create (sent,
// answered, ok, receipt) and each blob GET of the note (status, and whether its
// incarnation is the one the app minted). A dead trial is named: "engine
// foreign identity" (a blob 200 under another incarnation, or the create
// answered ok=false at receipt=accepted), "UI deletion misread" ("Deleted
// remotely"), "slow sync, live later", or "unknown".
// No typing is involved: the fault, when it shows, is before input.
import fs from 'node:fs';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { createRequire } from 'node:module';
import { pathToFileURL } from 'node:url';
import { cleanEnv, freePort, makeRoot, readJson, reap, sleep } from '../lib/proc.mjs';
import { parseArgs } from '../lib/runner.mjs';

const a = parseArgs(process.argv.slice(2));
const dir = a['engine-archive-dir'] && path.resolve(a['engine-archive-dir']);
if (!dir || !fs.existsSync(path.join(dir, 'gardend'))) { console.error('usage: node conformance/web/repro-new-note.mjs --engine-archive-dir <unpacked release> [--trials 20] [--settle-ms 20000]'); process.exit(2); }
const trials = Number(a.trials || 20);
let pw; for (const b of [import.meta.url, pathToFileURL(path.join(process.cwd(), 'x')).href]) { try { pw = createRequire(b)('playwright'); break; } catch {} }
if (!pw) { console.error('playwright does not resolve'); process.exit(2); }

const root = makeRoot('sophia-repro-');
const profile = path.join(root, 'profile'), port = await freePort();
const env = cleanEnv({ HOME: path.join(root, 'home'), TMPDIR: root });
fs.mkdirSync(env.HOME, { recursive: true });
const log = fs.openSync(path.join(root, 'engine.log'), 'a');
const eng = spawn(path.join(dir, 'gardend'), ['serve', '--profile', profile, '--port', String(port)], { env, stdio: ['ignore', log, log] });
for (let i = 0; i < 300 && readJson(path.join(profile, 'loopback.json'))?.pid !== eng.pid; i++) await sleep(100);
const key = readJson(path.join(profile, 'selfhost-key.json')).key;

const browser = await pw.chromium.launch({ env });
const page = await browser.newPage();
const settleMs = Number(a['settle-ms'] || 20000);
// Per trial: what the app showed, the document socket, every source_push (sent, answered, this note's receipt) and every
// blob GET of this note (status, incarnation it carried), at 5 s and at the end of a longer wait. Then a named cause.
let trial = null;
const pushes = new WeakMap();
const docOf = (url) => (url.match(/\/documents\/[^/]+\/([^/?#]+)\/blob/) || [])[1];
page.on('websocket', (ws) => { const m = ws.url().match(/\/hocuspocus\/docs\/[^/]+\/([^/?#]+)/); if (trial && m && !(m[1] in trial.sockets)) trial.sockets[m[1]] = Date.now() - trial.t0; });
page.on('request', (q) => {
  if (!trial || !/\/mcp$/.test(q.url()) || q.method() !== 'POST') return;
  let b; try { b = JSON.parse(q.postData() || '{}'); } catch { return; }
  if (b.method === 'tools/call' && b.params?.name === 'create_document') { trial.direct.push({ sent: Date.now() - trial.t0, documentId: b.params.arguments?.documentId ?? null }); return; }
  if (b.method === 'tools/call' && b.params?.name === 'source_pull') { const rec = { pull: true, sent: Date.now() - trial.t0, answered: null, status: null }; trial.pulls.push(rec); pushes.set(q, rec); return; }
  if (b.method !== 'tools/call' || b.params?.name !== 'source_push') return;
  const ops = b.params.arguments?.operations || [];
  const rec = { sent: Date.now() - trial.t0, answered: null, ok: null, creates: ops.filter((o) => o.kind === 'documentLifecycle' && o.action === 'create').map((o) => ({ documentId: o.documentId, operationId: o.operationId, incarnation: o.newDocumentIncarnation, status: null })) };
  for (const c of rec.creates) if (c.incarnation) trial.minted[c.documentId] = c.incarnation;
  trial.pushes.push(rec); pushes.set(q, rec);
});
page.on('response', async (r) => {
  if (!trial) return;
  const q = r.request(); const rec = pushes.get(q); const t = trial;
  if (rec?.pull) { rec.answered = Date.now() - t.t0; rec.status = r.status(); try { const j = await r.json(); if (j.error || j.result?.isError) rec.status = `${r.status()} error: ${JSON.stringify(j.error ?? j.result?.content?.[0]?.text ?? "").slice(0, 160)}`; } catch {} return; }
  if (rec) {
    try { const j = await r.json(); const sc = j.result?.structuredContent ?? JSON.parse(j.result?.content?.[0]?.text ?? 'null');
      rec.ok = sc?.ok ?? null; for (const c of rec.creates) c.status = (sc?.receipts || []).find((x) => x.operationId === c.operationId)?.status ?? null; } catch {}
    rec.answered = Date.now() - t.t0; return;
  }
  const d = docOf(r.url()); if (q.method() === 'GET' && d && d !== 'workspace') t.blobs.push({ at: Date.now() - t.t0, documentId: d, status: r.status(), incarnation: r.headers()['x-document-incarnation'] || null });
});
const BANNERS = [['Deleted remotely', false], ['Document replaced', false], ['Offline cache cannot be safely fenced', false], ['Disconnected', true]];
const banners = async () => { const out = []; for (const [text, exact] of BANNERS) if (await page.getByText(text, { exact }).first().isVisible().catch(() => false)) out.push(text); return out; };
await page.goto(`http://127.0.0.1:${port}/#key=${key}`, { waitUntil: 'domcontentloaded' });
await page.getByRole('button', { name: 'New document' }).first().waitFor({ timeout: 20000 });

const causes = {}; const results = [];
for (let i = 1; i <= trials; i++) {
  const title = `Repro ${i} ${Date.now().toString(36)}`;
  await page.getByRole('button', { name: 'New document' }).first().click();
  await page.getByPlaceholder('Untitled document').fill(title);
  trial = { t0: Date.now(), sockets: {}, pushes: [], blobs: [], minted: {}, direct: [], pulls: [] };
  await page.getByRole('button', { name: 'Create', exact: true }).click();
  // This trial's note is the create the app minted after the click (its id carries the title's slug).
  const slug = `doc-repro-${i}-`;
  const docId = () => Object.keys(trial.minted).find((d) => d.startsWith(slug)) || Object.keys(trial.sockets).find((d) => d.startsWith(slug)) || trial.blobs.find((b) => b.documentId.startsWith(slug))?.documentId || trial.direct.find((c) => c.documentId?.startsWith(slug))?.documentId || null;
  const liveAt = () => { const d = docId(); return d && d in trial.sockets ? trial.sockets[d] : null; };
  while (Date.now() - trial.t0 < 5000 && liveAt() === null) await sleep(50);
  const at5 = { live: liveAt() !== null, banners: await banners() };
  if (!at5.live) while (Date.now() - trial.t0 < settleMs && liveAt() === null) await sleep(100);
  const atEnd = at5.live ? at5 : { live: liveAt() !== null, banners: await banners() };
  const d = docId(); const minted = d ? trial.minted[d] : null;
  const myBlobs = trial.blobs.filter((b) => b.documentId === d);
  const myCreates = trial.pushes.flatMap((p) => p.creates.filter((c) => c.documentId === d).map((c) => ({ ...c, sent: p.sent, answered: p.answered, ok: p.ok })));
  const foreign = myBlobs.some((b) => b.status === 200 && minted && b.incarnation && b.incarnation !== minted) || myCreates.some((c) => c.answered !== null && c.ok === false && c.status === 'accepted');
  const stuck = trial.pushes.some((p) => p.creates.some((c) => c.status === 'accepted'));
  let cause = 'live';
  if (!at5.live) {
    if (foreign) cause = 'engine foreign identity';
    else if (atEnd.banners.includes('Deleted remotely') || at5.banners.includes('Deleted remotely')) cause = 'UI deletion misread';
    else if (atEnd.live) cause = 'slow sync, live later';
    else cause = 'unknown';
  }
  causes[cause] = (causes[cause] || 0) + 1;
  const fmtBlob = (b) => `${b.at}ms ${b.status}${b.status === 200 ? (!minted ? ' (no minted incarnation seen)' : b.incarnation === minted ? ' own-incarnation' : ' OTHER-incarnation') : ''}`;
  const fmtCreate = (c) => `sent ${c.sent}ms answered ${c.answered === null ? 'never' : c.answered + 'ms'} ok=${c.ok} receipt=${c.status}`;
  const line = `trial ${String(i).padStart(2)}: ${cause}; doc ${d ?? '(not seen)'}; socket ${liveAt() === null ? 'never' : liveAt() + 'ms'}; at 5s [${at5.banners.join(', ') || 'no banner'}]; at ${settleMs / 1000}s ${atEnd.live ? 'live' : 'dead'} [${atEnd.banners.join(', ') || 'no banner'}]; push ${myCreates.map(fmtCreate).join(' / ') || 'none'}${trial.direct.some((c) => c.documentId === d) ? '; created by a direct create_document (not through the mirror)' : ''}; blob ${myBlobs.map(fmtBlob).join(', ') || 'none'}; pulls ${trial.pulls.map((p) => `${p.sent}->${p.answered ?? 'never'}${p.status && p.status !== 200 ? ' ' + p.status : ''}`).join(' ') || 'none'}${stuck ? '; a push in this trial left a create at receipt=accepted' : ''}${(() => { const other = trial.pushes.flatMap((p) => p.creates.filter((c) => c.documentId !== d).map((c) => `${c.documentId.replace(/-[a-z0-9]+-[0-9a-f]+$/, '')}@${p.sent}ms`)); return other.length ? `; this trial's pushes also carried creates of ${other.join(', ')}` : ''; })()}`;
  console.log(line); results.push(line);
  trial = null;
}
const dead = trials - (causes.live || 0);
console.log(`\n${dead} of ${trials} new notes never opened their document socket within 5 s; by cause: ${JSON.stringify(causes)}`);
await browser.close();
eng.kill('SIGTERM');
await reap(root);
if (!a.keep) fs.rmSync(root, { recursive: true, force: true }); else console.log(`kept ${root}`);
process.exit(dead ? 1 : 0);
