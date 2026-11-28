#!/usr/bin/env node
// The scoreboard: run the suites against given binaries, print a matrix,
// write JSON lines, exit non-zero when anything is red, leave no process.
//
//   node conformance/prove.mjs --engine <gardend> --mcp <sophia-mcp>
//        [--only home,door] [--door-target bare,adapter] [--json out.jsonl] [--keep]
//
// door targets: `bare` is the engine itself; `adapter` is the engine behind
// door/fixtures/door-adapter.mjs (the hosted address shapes, emulated).
import fs from 'node:fs';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { runHome } from './home/suite.mjs';
import { runDoor } from './door/suite.mjs';
import { Engine } from './lib/engine.mjs';
import { brief, callTool } from './lib/mcp-http.mjs';
import { cleanEnv, describeProc, freePort, listProcs, makeRoot, procsUnder, reap, run, sleep } from './lib/proc.mjs';
import { Suite, isRed, parseArgs, printMatrix } from './lib/runner.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const a = parseArgs(process.argv.slice(2));
if (!a.engine || !a.mcp) {
  console.error('usage: node conformance/prove.mjs --engine <gardend> --mcp <sophia-mcp> [--only home,door] [--door-target bare,adapter] [--json out.jsonl] [--keep]');
  process.exit(2);
}
const engine = path.resolve(a.engine), mcp = path.resolve(a.mcp);
for (const f of [engine, mcp]) if (!fs.existsSync(f)) { console.error(`not found: ${f}`); process.exit(2); }
const only = new Set(String(a.only || 'home,door').split(','));
const doorTargets = new Set(String(a['door-target'] || 'bare,adapter').split(','));
const root = makeRoot('sophia-prove-');

// Whatever happens, kill what this run started.
const killAllNow = () => { for (const p of procsUnder(root)) { try { process.kill(p.pid, 'SIGKILL'); } catch {} } };
for (const sig of ['SIGINT', 'SIGTERM']) process.on(sig, () => { killAllNow(); process.exit(130); });
process.on('uncaughtException', (e) => { console.error('prove: harness crashed:', e); killAllNow(); process.exit(3); });
process.on('unhandledRejection', (e) => { console.error('prove: harness crashed:', e); killAllNow(); process.exit(3); });

const version = async (bin, args) => (await run(bin, args, { env: cleanEnv(), timeoutMs: 10000 })).stdout.trim().split('\n')[0];
console.log(`engine  ${engine}\n        ${await version(engine, ['--version'])}`);
console.log(`client  ${mcp}\n        ${await version(mcp, ['--version'])}`);
console.log(`root    ${root}\n`);

const suites = [];
const timings = [];
const timed = async (label, fn) => { const t0 = Date.now(); const s = await fn(); timings.push([label, Date.now() - t0]); return s; };

if (only.has('home')) {
  const home = await timed('home', () => runHome({ engine, mcp, root: path.join(root, 'home') }));
  if (home.leftovers.length) console.log(`home suite reaped at its end: ${home.leftovers.join('; ')}`);
  suites.push(home);
}

if (only.has('door')) {
  const droot = path.join(root, 'door');
  const setup = new Suite('door-setup', { tags: ['harness'] });
  const eng = new Engine({ bin: engine, root: droot, home: path.join(droot, 'home'), profile: path.join(droot, 'profile'), name: 'engine' });
  let viewer, adapter;
  await setup.scenario('setup', async (t) => {
    await t.check('engine-starts', {}, async () => { await eng.start(); return `port ${eng.port} in ${eng.startMs} ms`; });
    await t.check('door-graph-created', {}, async () => {
      const r = await callTool(eng.mcpUrl, 'create_graph', { graph_id: 'door-probe', title: 'door probe' }, { token: eng.key });
      if (!r.ok) throw new Error(`create_graph: ${brief(r)}`);
    });
    await t.check('viewer-token-minted', {}, async () => { viewer = await eng.mintToken('read-only', 'door-viewer'); return 'grant read-only'; });
  });
  if (setup.records.some(isRed)) suites.push(setup);
  else {
    const hooks = { mint: () => eng.mintToken('read-only', 'door-revoke-probe'), revoke: (id) => eng.revokeToken(id) };
    const common = { owner: 'user:owner', graph: 'door-probe', ownerToken: eng.key, viewerToken: viewer.token, hooks };
    if (doorTargets.has('bare')) suites.push(await timed('door[bare]', () => runDoor({ ...common, name: 'door[bare]', base: eng.base })));
    if (doorTargets.has('adapter')) {
      const port = await freePort();
      const log = fs.openSync(path.join(droot, 'logs', 'adapter.log'), 'a');
      adapter = spawn(process.execPath, [path.join(here, 'door', 'fixtures', 'door-adapter.mjs')], { env: cleanEnv({ HOME: path.join(droot, 'home'), UPSTREAM: eng.base, PORT: String(port) }), stdio: ['ignore', log, log] });
      fs.closeSync(log);
      const base = `http://127.0.0.1:${port}`;
      for (let i = 0; i < 100; i++) { try { if ((await fetch(`${base}/__log`)).ok) break; } catch {} await sleep(50); }
      suites.push(await timed('door[adapter]', () => runDoor({ ...common, name: 'door[adapter]', base })));
      adapter.kill('SIGTERM');
    }
  }
  await eng.stop();
}

// No process may outlive the run.
const left = await reap(root);
const after = procsUnder(root);
const gardendLines = listProcs().filter((p) => p.state !== 'Z' && /gardend/.test(p.cmd.join(' ')) && p.pid !== process.pid);
const harness = new Suite('prove', { tags: ['harness'] });
await harness.check('no-process-left-behind', {}, () => {
  if (left.length || after.length) {
    console.error(`\n!!! prove: processes outlived their suites and were killed: ${[...left, ...after].map(describeProc).join('; ')}`);
    throw new Error(`killed ${left.length + after.length} leftover processes: ${[...left, ...after].map(describeProc).join('; ')}`);
  }
  const ours = gardendLines.filter((p) => p.cmd.join(' ').includes(root) || p.env.includes(`HOME=${root}`));
  if (ours.length) throw new Error(`pgrep still finds ours: ${ours.map(describeProc).join('; ')}`);
  return `pgrep gardend: ${gardendLines.length} live lines, none from this run`;
});
suites.push(harness);

const records = suites.flatMap((s) => s.sorted());
printMatrix(records);
console.log(timings.map(([l, ms]) => `${l} ${(ms / 1000).toFixed(1)} s`).join(' · '));

if (a.json) {
  const lines = records.map((r) => JSON.stringify(r));
  lines.push(JSON.stringify({ type: 'summary', engine, mcp, at: new Date().toISOString(), timings: Object.fromEntries(timings), red: records.filter(isRed).length, total: records.length }));
  fs.writeFileSync(a.json, lines.join('\n') + '\n');
}
if (!a.keep) fs.rmSync(root, { recursive: true, force: true });
else console.log(`kept ${root}`);
process.exit(records.some(isRed) ? 1 : 0);
