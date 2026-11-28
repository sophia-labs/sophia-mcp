// The ride-host suites, folded into the board: the vehicle repo's own host
// conformance (conformance/ride-host/run.mjs, 33 checks) against each host it
// ships, and its crash test (durability.mjs) against the durable ones.
//
//   prove.mjs ... --ride-suite-dir <vehicle>/conformance/ride-host
//
//   ride-host              the reference host, in memory
//   ride-host[sqlite]      the reference host on SQLite (--store sqlite:<file>)
//   ride-host[worker]      the Durable Object host under the local Workers runtime
//                          (wrangler dev --local), when worker-host/node_modules exists
//   ride-durability[sqlite], ride-durability[worker]   durability.mjs --host reference|worker
// Rows keep run.mjs's and durability.mjs's own verdicts. Every host here is a no-model host, so run.mjs gets --no-model.
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { cleanEnv, freePort, reap, run, sleep } from '../lib/proc.mjs';
import { Suite } from '../lib/runner.mjs';

const readRows = (file) => { try { return fs.readFileSync(file, 'utf8').trim().split('\n').map((l) => JSON.parse(l)).filter((x) => !x.type); } catch { return []; } };

/** A Suite holding rows as given (their verdicts copied over). */
async function fold(name, rows, failure, tags = ['local']) {
  const suite = new Suite(name, { tags });
  await suite.scenario(name, async (t) => {
    if (!rows.length) { await t.check(`${name}-suite`, { tags: ['harness'] }, () => { throw new Error(failure); }); return; }
    for (const x of rows) await t.check(x.check, { ms: x.ms }, () => x.reason || '');
  });
  const by = new Map(rows.map((x) => [x.check, x]));
  for (const rec of suite.records) { const x = by.get(rec.check); if (x) rec.result = x.result; }
  return suite;
}
async function skipped(name, why, tags = ['local']) {
  const s = new Suite(name, { tags });
  await s.scenario(name, (t) => t.skip(`${name}-suite`, {}, why));
  return s;
}
const waitPort = async (port, ms) => { for (const end = Date.now() + ms; Date.now() < end;) { try { await fetch(`http://127.0.0.1:${port}/`); return true; } catch { await sleep(100); } } return false; };

/** Run run.mjs against a started host; fold the rows. */
async function suiteAgainst(name, dir, root, env, base, ta, tb, stop, tags) {
  const out = path.join(root, `${name.replace(/\W+/g, '-')}.jsonl`);
  const r = await run(process.execPath, [path.join(dir, 'run.mjs'), '--base', base, '--token', ta, '--token2', tb, '--graph', 'notes', '--no-model', '--json', out], { env, cwd: root, timeoutMs: 180000 });
  await stop();
  return fold(name, readRows(out), `run.mjs wrote no rows: exit ${r.code}; ${(r.stderr || r.stdout).trim().split('\n').slice(-1)[0]}`, tags);
}

export async function runRideHost(ctx) {
  const dir = ctx.dir;
  const runner = dir && path.join(dir, 'run.mjs'), host = dir && path.join(dir, 'reference-host', 'serve.mjs');
  if (!dir || !fs.existsSync(runner) || !fs.existsSync(host)) {
    if (ctx.parts && !ctx.parts.includes('ride-host')) return []; // one skip row, from the ride-host task
    return [await skipped('ride-host', dir ? `no run.mjs and reference-host/serve.mjs under ${dir}` : 'no --ride-suite-dir given')];
  }
  const root = ctx.root; fs.mkdirSync(root, { recursive: true });
  // ctx.parts: which of the five suites to run (default all); the board runs
  // each as its own task so they overlap.
  const want = (name) => !ctx.parts || ctx.parts.includes(name);
  const env = cleanEnv({ HOME: root, TMPDIR: root });
  const out = [];
  const tokens = () => [randomUUID(), randomUUID()];

  // The reference host, in memory and on SQLite.
  for (const [name, store] of [['ride-host', 'memory'], ['ride-host[sqlite]', `sqlite:${path.join(root, 'ride.sqlite')}`]]) {
    if (!want(name)) continue;
    if (store !== 'memory' && !fs.existsSync(path.join(dir, 'reference-host', 'store-sqlite.mjs'))) { out.push(await skipped(name, 'this reference host has no SQLite store')); continue; }
    const port = await freePort(); const [ta, tb] = tokens();
    const log = fs.openSync(path.join(root, `${name.replace(/\W+/g, '-')}.log`), 'a');
    const h = spawn(process.execPath, [host, '--port', String(port), '--token', ta, '--token2', tb, '--store', store], { env, cwd: root, stdio: ['ignore', log, log] });
    fs.closeSync(log);
    await waitPort(port, 10000);
    out.push(await suiteAgainst(name, dir, root, env, `http://127.0.0.1:${port}/services/vehicle/g/notes`, ta, tb, async () => { h.kill('SIGTERM'); await sleep(200); }));
  }

  // The Durable Object host under the local Workers runtime: the cf-local target.
  const workerDir = path.join(dir, 'worker-host');
  const wrangler = path.join(workerDir, 'node_modules', '.bin', 'wrangler');
  const hasWorker = fs.existsSync(wrangler);
  if (!want('ride-host[worker]')) { /* not this task */ } else if (!hasWorker) out.push(await skipped('ride-host[worker]', `no ${path.relative(dir, wrangler)}: install the worker host's dependencies to run the Durable Object host`, ['cf-local']));
  else {
    const port = await freePort(); const [ta, tb] = tokens();
    const log = fs.openSync(path.join(root, 'worker-host.log'), 'a');
    const w = spawn(wrangler, ['dev', '--local', '--port', String(port), '--ip', '127.0.0.1', '--persist-to', path.join(root, 'worker-state'), '--var', `RIDE_TOKENS:${ta}=token:1,${tb}=token:2`], { env, cwd: workerDir, stdio: ['ignore', log, log], detached: true });
    fs.closeSync(log);
    // Stop the whole process group (a pid alone leaves workerd children) and wait.
    const stop = async () => { try { process.kill(-w.pid, 'SIGTERM'); } catch {} for (let i = 0; i < 100; i++) { try { process.kill(-w.pid, 0); await sleep(100); } catch { return; } } try { process.kill(-w.pid, 'SIGKILL'); } catch {} };
    // The local Workers runtime starts slowly on a busy machine: 60 s, scaled by the one-minute load per core
    // (at most three times), and given up early if wrangler exits.
    const perCore = os.loadavg()[0] / Math.max(1, os.cpus().length);
    const budget = Math.round(60000 * Math.min(3, Math.max(1, perCore)));
    let gone = false; w.once('exit', () => { gone = true; });
    const t0 = Date.now();
    let up = false;
    while (!gone && Date.now() - t0 < budget) { if (await waitPort(port, 1000)) { up = true; break; } }
    if (!up) { await stop(); out.push(await fold('ride-host[worker]', [], `wrangler dev did not answer within ${Math.round((Date.now() - t0) / 1000)} s (budget ${budget / 1000} s at load ${os.loadavg()[0].toFixed(1)} on ${os.cpus().length} cores${gone ? '; wrangler exited' : ''}); see worker-host.log`, ['cf-local'])); }
    else out.push(await suiteAgainst('ride-host[worker]', dir, root, env, `http://127.0.0.1:${port}/services/vehicle/g/notes`, ta, tb, stop, ['cf-local']));
  }

  // The crash test against the durable hosts.
  const durability = path.join(dir, 'durability.mjs');
  for (const [name, args, tags] of [['ride-durability[sqlite]', ['--host', 'reference'], ['local']], ['ride-durability[worker]', ['--host', 'worker', '--worker-dir', workerDir], ['cf-local']]]) {
    if (!want(name)) continue;
    if (!fs.existsSync(durability)) { out.push(await skipped(name, 'no durability.mjs in this ride-host suite', tags)); continue; }
    if (name.includes('worker') && !hasWorker) { out.push(await skipped(name, 'no worker host dependencies (see ride-host[worker])', tags)); continue; }
    const file = path.join(root, `${name.replace(/\W+/g, '-')}.jsonl`);
    const r = await run(process.execPath, [durability, ...args, '--loops', String(ctx.loops || 5), '--json', file], { env, cwd: root, timeoutMs: 300000 });
    out.push(await fold(name, readRows(file), `durability.mjs wrote no rows: exit ${r.code}; ${(r.stderr || r.stdout).trim().split('\n').slice(-1)[0]}`, tags));
  }
  await reap(root);
  return out;
}
