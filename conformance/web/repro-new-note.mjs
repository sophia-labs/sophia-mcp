// Smallest reproduction of the web flake: a new note that never goes live.
//
//   node conformance/web/repro-new-note.mjs --engine-archive-dir <unpacked release> [--trials 20]
//
// Starts the release's gardend on a temporary profile and a free port, opens
// the app once, then creates --trials notes one after another in the same
// page. A trial is "live" when the note's own document socket
// (/hocuspocus/docs/<graph>/<doc>) opens within 5 s of Create; otherwise it
// prints what the app showed (its banners) and any HTTP error seen after
// Create. No typing is involved: the fault, when it shows, is before input.
import fs from 'node:fs';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { createRequire } from 'node:module';
import { pathToFileURL } from 'node:url';
import { cleanEnv, freePort, makeRoot, readJson, reap, sleep } from '../lib/proc.mjs';
import { parseArgs } from '../lib/runner.mjs';

const a = parseArgs(process.argv.slice(2));
const dir = a['engine-archive-dir'] && path.resolve(a['engine-archive-dir']);
if (!dir || !fs.existsSync(path.join(dir, 'gardend'))) { console.error('usage: node conformance/web/repro-new-note.mjs --engine-archive-dir <unpacked release> [--trials 20]'); process.exit(2); }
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
let events = [];
page.on('websocket', (ws) => events.push({ t: Date.now(), kind: 'ws', url: ws.url().replace(/[?#].*$/, '') }));
page.on('request', (q) => { if (/\/mcp$/.test(q.url()) && q.method() === 'POST') { try { const b = JSON.parse(q.postData() || '{}'); if (b.method === 'tools/call') events.push({ t: Date.now(), kind: 'mcp', url: b.params?.name }); } catch {} } else if (q.method() !== 'GET') events.push({ t: Date.now(), kind: 'send', url: `${q.method()} ${q.url().replace(/^https?:\/\/[^/]+/, '')}` }); });
page.on('response', (r) => { if (r.status() >= 400) events.push({ t: Date.now(), kind: `http ${r.status()}`, url: `${r.request().method()} ${r.url().replace(/^https?:\/\/[^/]+/, '')}` }); });
await page.goto(`http://127.0.0.1:${port}/#key=${key}`, { waitUntil: 'domcontentloaded' });
await page.getByRole('button', { name: 'New document' }).first().waitFor({ timeout: 20000 });

let dead = 0;
for (let i = 1; i <= trials; i++) {
  const title = `Repro ${i} ${Date.now().toString(36)}`;
  await page.getByRole('button', { name: 'New document' }).first().click();
  await page.getByPlaceholder('Untitled document').fill(title);
  events = [];
  const t0 = Date.now();
  await page.getByRole('button', { name: 'Create', exact: true }).click();
  let live = false;
  while (Date.now() - t0 < 5000) { if (events.some((e) => e.kind === 'ws' && /\/hocuspocus\/docs\//.test(e.url))) { live = true; break; } await sleep(50); }
  const banners = [];
  for (const text of ['Deleted remotely', 'Disconnected']) if (await page.getByText(text, { exact: text !== 'Deleted remotely' }).first().isVisible().catch(() => false)) banners.push(text);
  const errs = events.filter((e) => e.kind.startsWith('http') || e.kind === 'send' || (e.kind === 'mcp' && !/^(list_|get_|read_|search|context|recall)/.test(e.url))).map((e) => `${e.t - t0}ms ${e.kind} ${e.url}`);
  if (!live) dead++;
  console.log(`trial ${String(i).padStart(2)}: ${live ? 'live' : 'NOT LIVE'}${banners.length ? ` (app shows: ${banners.join(', ')})` : ''}${errs.length ? `; ${errs.join('; ')}` : ''}`);
}
console.log(`\n${dead} of ${trials} new notes never opened their document socket within 5 s`);
await browser.close();
eng.kill('SIGTERM');
await reap(root);
if (!a.keep) fs.rmSync(root, { recursive: true, force: true }); else console.log(`kept ${root}`);
process.exit(dead ? 1 : 0);
