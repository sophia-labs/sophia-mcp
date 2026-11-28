// The ride-host suite, folded into the board: the vehicle repo's own host
// conformance (conformance/ride-host/run.mjs) run against its reference host
// (conformance/ride-host/reference-host/serve.mjs), started here on a free
// port with two tokens and stopped afterwards.
//
//   prove.mjs ... --ride-suite-dir <vehicle>/conformance/ride-host
import fs from 'node:fs';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { cleanEnv, freePort, reap, run, sleep } from '../lib/proc.mjs';
import { Suite } from '../lib/runner.mjs';
// Rows are recorded as given; their verdicts are copied from run.mjs's own JSON lines.

export async function runRideHost(ctx) {
  const suite = new Suite('ride-host', { tags: ['local'] });
  const dir = ctx.dir;
  const runner = dir && path.join(dir, 'run.mjs'), host = dir && path.join(dir, 'reference-host', 'serve.mjs');
  if (!dir || !fs.existsSync(runner) || !fs.existsSync(host)) {
    await suite.scenario('ride-host', (t) => t.skip('ride-host-suite', {}, dir ? `no run.mjs and reference-host/serve.mjs under ${dir}` : 'no --ride-suite-dir given'));
    return suite;
  }
  const root = ctx.root; fs.mkdirSync(root, { recursive: true });
  const env = cleanEnv({ HOME: root, TMPDIR: root });
  const port = await freePort();
  const [ta, tb] = [randomUUID(), randomUUID()];
  const log = fs.openSync(path.join(root, 'reference-host.log'), 'a');
  const h = spawn(process.execPath, [host, '--port', String(port), '--token', ta, '--token2', tb], { env, cwd: root, stdio: ['ignore', log, log] });
  fs.closeSync(log);
  for (let i = 0; i < 100; i++) { try { await fetch(`http://127.0.0.1:${port}/`); break; } catch { await sleep(50); } }
  const out = path.join(root, 'ride-host.jsonl');
  const base = `http://127.0.0.1:${port}/services/vehicle/g/notes`;
  const r = await run(process.execPath, [runner, '--base', base, '--token', ta, '--token2', tb, '--graph', 'notes', '--json', out], { env, cwd: root, timeoutMs: 120000 });
  h.kill('SIGTERM');
  await reap(root);
  let rows = [];
  try { rows = fs.readFileSync(out, 'utf8').trim().split('\n').map((l) => JSON.parse(l)).filter((x) => !x.type); } catch {}
  await suite.scenario('ride-host', async (t) => {
    if (!rows.length) { await t.check('ride-host-suite', { tags: ['harness'] }, () => { throw new Error(`run.mjs wrote no rows: exit ${r.code}; ${(r.stderr || r.stdout).trim().split('\n').slice(-1)[0]}`); }); return; }
    for (const x of rows) await t.check(x.check, { ms: x.ms }, () => x.reason || '');
  });
  // Keep the host suite's own verdicts (pass / fail / error / skip) exactly.
  const byCheck = new Map(rows.map((x) => [x.check, x]));
  for (const rec of suite.records) { const x = byCheck.get(rec.check); if (x) rec.result = x.result; }
  return suite;
}
