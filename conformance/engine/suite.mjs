// The engine suite: the engine's own command line and discovery record.
//
//   node conformance/engine/suite.mjs --engine <gardend>
//
// An engine that predates a behaviour fails that check with a reason that
// starts "engine predates this:", never with a harness error.
import fs from 'node:fs';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { pathToFileURL } from 'node:url';
import { alive, cleanEnv, enginesUnder, describeProc, freePort, listTree, makeRoot, readJson, reap, run, sleep, waitGone } from '../lib/proc.mjs';
import { Suite, ensure, fail, parseArgs, printMatrix } from '../lib/runner.mjs';

const PREDATES = 'engine predates this:';

/** Start `gardend cell` on a profile and free port; resolves once /health answers. */
async function startCell(ctx, root, profile) {
  const port = await freePort();
  const tmp = path.join(root, 'tmp'); fs.mkdirSync(tmp, { recursive: true });
  const env = cleanEnv({ HOME: path.join(root, 'home'), TMPDIR: tmp, GARDEN_PROFILE_DIR: profile, GARDEN_LOOPBACK_PORT: String(port) });
  fs.mkdirSync(env.HOME, { recursive: true });
  let stderr = '';
  const child = spawn(ctx.engine, ['cell'], { env, stdio: ['ignore', 'ignore', 'pipe'] });
  child.stderr.on('data', (d) => { stderr += d; if (stderr.length > 20000) stderr = stderr.slice(-20000); });
  let exited; child.on('exit', (code, signal) => { exited = { code, signal }; });
  const t0 = Date.now();
  while (Date.now() - t0 < 30000) {
    if (exited) break;
    try { if ((await fetch(`http://127.0.0.1:${port}/health`, { signal: AbortSignal.timeout(1000) })).ok) break; } catch {}
    await sleep(100);
  }
  let healthy = false;
  try { healthy = (await fetch(`http://127.0.0.1:${port}/health`, { signal: AbortSignal.timeout(1000) })).ok; } catch {}
  return { child, pid: child.pid, port, healthy, exited, stderr: () => stderr, ms: Date.now() - t0, record: path.join(profile, 'loopback.json') };
}

export async function runEngine(ctx) {
  const suite = new Suite('engine', { tags: ['local'] });
  const ownRoot = !ctx.root;
  const root = ctx.root || makeRoot('sophia-engine-');
  fs.mkdirSync(root, { recursive: true });

  await suite.scenario('verbs', async (t) => {
    // An unknown verb: exit 2, no process, no profile, nothing written.
    const vroot = path.join(root, 'unknown-verb');
    const home = path.join(vroot, 'home'), tmp = path.join(vroot, 'tmp');
    fs.mkdirSync(home, { recursive: true }); fs.mkdirSync(tmp, { recursive: true });
    const port = await freePort();
    // The port is pinned so an engine that boots anyway can never take a real one.
    const env = cleanEnv({ HOME: home, TMPDIR: tmp, GARDEN_LOOPBACK_PORT: String(port) });
    const r = await run(ctx.engine, ['conformance-no-such-verb'], { env, timeoutMs: 5000 });
    const left = enginesUnder(vroot, ctx.engine);
    const written = [...listTree(home), ...listTree(tmp).map((f) => `$TMPDIR/${f}`)];
    await reap(vroot);
    await t.check('unknown-verb-exits-2', { known: 'engine-round-1', ms: r.ms }, () => {
      const said = (r.stderr || '').trim().split('\n')[0].slice(0, 120);
      if (r.signal === 'SIGKILL') fail(`${PREDATES} an unknown verb booted an engine (still running after 5 s; it said: ${said})`);
      ensure(r.code === 2, `exit ${r.code}; it said: ${said}`);
      return said;
    });
    await t.check('unknown-verb-boots-nothing', { known: 'engine-round-1', ms: r.ms }, () => {
      ensure(left.length === 0, () => `${r.signal === 'SIGKILL' ? PREDATES + ' ' : ''}engine processes after an unknown verb: ${left.map(describeProc).join('; ')}`);
      ensure(written.length === 0, () => `${r.signal === 'SIGKILL' ? PREDATES + ' ' : ''}an unknown verb wrote: ${written.slice(0, 6).join(', ')}${written.length > 6 ? ` (+${written.length - 6})` : ''}`);
    });
  });

  await suite.scenario('cell', async (t) => {
    const croot = path.join(root, 'cell');
    const profile = path.join(croot, 'profile');
    const c = await startCell(ctx, croot, profile);
    const rec = readJson(c.record);
    await t.check('cell-verb-boots-and-answers-health', { known: 'engine-round-1', ms: c.ms }, () => {
      const ignored = /ignoring argument "cell"/.test(c.stderr());
      if (ignored) fail(`${PREDATES} "cell" is not a verb (gardend: ignoring argument "cell"; it booted ${c.healthy ? 'anyway' : 'nothing usable'})`);
      ensure(c.healthy, `no /health on port ${c.port} within 30 s${c.exited ? `; exited ${JSON.stringify(c.exited)}` : ''}`);
      ensure(rec?.pid === c.pid, `loopback.json names pid ${rec?.pid}, the cell is ${c.pid}`);
      return `port ${c.port}`;
    });
    await t.check('record-carries-engine-version-and-storage-format', { known: 'engine-round-1' }, () => {
      ensure(rec, 'no loopback.json to read');
      const missing = ['engineVersion', 'storageFormat'].filter((k) => rec[k] === undefined);
      ensure(missing.length === 0, `${PREDATES} the record has no ${missing.join(', ')}`);
      return `engineVersion ${rec.engineVersion}, storageFormat ${rec.storageFormat}` + (rec.engineCommit ? `, engineCommit ${rec.engineCommit}` : ', no engineCommit');
    });
    const t0 = Date.now();
    if (alive(c.pid)) c.child.kill('SIGTERM');
    const gone = await waitGone(c.pid, 15000);
    await t.check('sigterm-removes-record', { known: 'engine-round-1', ms: Date.now() - t0 }, () => {
      ensure(gone, 'the cell did not exit within 15 s of SIGTERM');
      const old = /ignoring argument "cell"/.test(c.stderr()) ? `${PREDATES} ` : '';
      ensure(!fs.existsSync(c.record), `${old}loopback.json is still there after a clean stop (SIGTERM)`);
    });
    const k = await startCell(ctx, croot, profile);
    const t1 = Date.now();
    if (alive(k.pid)) k.child.kill('SIGKILL');
    await waitGone(k.pid, 5000);
    await t.check('kill9-leaves-record', { ms: Date.now() - t1 }, () => {
      ensure(k.healthy, `the second boot did not answer /health${k.exited ? `; exited ${JSON.stringify(k.exited)}` : ''}`);
      const j = readJson(k.record);
      ensure(j && j.pid === k.pid, `after kill -9 the record ${j ? `names pid ${j.pid}` : 'is gone'}; the cell was ${k.pid}`);
    });
    await reap(croot);
  });

  await suite.scenario('token', async (t) => {
    const troot = path.join(root, 'token');
    const profile = path.join(troot, 'profile');
    fs.mkdirSync(profile, { recursive: true });
    const env = cleanEnv({ HOME: path.join(troot, 'home'), TMPDIR: troot });
    const created = {};
    for (const flag of ['--profile', '--profile-dir']) {
      const label = `conf${flag.replace(/-/g, '_')}`;
      created[flag] = { label, r: await run(ctx.engine, ['token', 'create', '--label', label, '--grant', 'read-only', '--json', flag, profile], { env }) };
    }
    const list = await run(ctx.engine, ['token', 'list', '--json', '--profile-dir', profile], { env });
    for (const flag of ['--profile', '--profile-dir']) {
      const { label, r } = created[flag];
      await t.check(`token-create-accepts${flag}`, { known: flag === '--profile' ? 'engine-round-1' : undefined, ms: r.ms }, () => {
        const said = (r.stderr || r.stdout).trim().split('\n')[0].slice(0, 140);
        if (/unknown grant|--profile \(the same thing\)/.test(r.stderr)) fail(`${PREDATES} ${flag} is read as a grant (${said})`);
        ensure(r.code === 0, `exit ${r.code}: ${said}`);
        ensure(list.stdout.includes(label), `token list --profile-dir does not show ${label}: the token went elsewhere`);
      });
    }
    await reap(troot);
  });

  await reap(root);
  if (ownRoot && !ctx.keep) fs.rmSync(root, { recursive: true, force: true });
  return suite;
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  const a = parseArgs(process.argv.slice(2));
  if (!a.engine) { console.error('usage: node conformance/engine/suite.mjs --engine <gardend>'); process.exit(2); }
  const t0 = Date.now();
  const s = await runEngine({ engine: path.resolve(a.engine), keep: a.keep });
  printMatrix(s.sorted());
  console.log(`engine suite wall-clock ${((Date.now() - t0) / 1000).toFixed(1)} s`);
  process.exit(s.sorted().some((r) => r.result === 'fail' || r.result === 'error') ? 1 : 0);
}
