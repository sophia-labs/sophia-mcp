// The ride suite: the chat client (`vehicle`) with no flags must reach the
// same engine the other tools use.
//
//   node conformance/ride/suite.mjs --vehicle <vehicle> --engine <gardend> [--sophia <sophia>]
//
// The probe is `vehicle sessions --json`: read-only, needs no model key. A
// control run with explicit `--gardend <engine url> --key-file <home>/selfhost-key.json`
// records what this engine answers (a session list, or e.g. 503 "local service
// is not running" on an engine without the ride service); the no-flag run
// must answer the same. Engines are started by `sophia up` when --sophia is
// given, else by `gardend serve --profile <resolved home> --port <free>`.
import fs from 'node:fs';
import net from 'node:net';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { toolEnv } from '../lib/engine.mjs';
import { freePort, makeRoot, readJson, reap, run, sleep, stripAnsi } from '../lib/proc.mjs';
import { Suite, ensure, parseArgs, printMatrix, skip } from '../lib/runner.mjs';
import { spawn } from 'node:child_process';

/** What a ride run amounted to, comparable across runs. */
function outcome(r) {
  if (r.code === 0) {
    let n; try { n = JSON.parse(r.stdout).length; } catch {}
    return `ok (${n ?? '?'} sessions)`;
  }
  const err = stripAnsi(r.stderr).split('\n').find((l) => /^Error: /.test(l)) || stripAnsi(r.stderr).trim().split('\n')[0] || `exit ${r.code}`;
  return err.replace(/127\.0\.0\.1:\d+/g, '127.0.0.1:<port>').slice(0, 160);
}

const portOpen = (port) => new Promise((resolve) => {
  const s = net.connect({ host: '127.0.0.1', port }, () => { s.destroy(); resolve(true); });
  s.on('error', () => resolve(false));
  s.setTimeout(1000, () => { s.destroy(); resolve(false); });
});

async function startEngine(ctx, root, home, env, expectRel) {
  if (ctx.sophia) {
    const up = await run(ctx.sophia, ['up', '--json'], { env, cwd: root, timeoutMs: 40000 });
    let j; try { j = JSON.parse(up.stdout); } catch {}
    if (up.code !== 0 || !j?.home) throw new Error(`sophia up: exit ${up.code} ${up.stderr.trim().split('\n')[0]}`);
    return { dir: j.home, port: j.engine?.port, how: 'sophia up' };
  }
  const dir = path.join(home, expectRel);
  const port = await freePort();
  const child = spawn(ctx.engine, ['serve', '--profile', dir, '--port', String(port)], { env, stdio: 'ignore', detached: false });
  for (let i = 0; i < 300; i++) { if (readJson(path.join(dir, 'loopback.json'))?.pid === child.pid) break; await sleep(100); }
  return { dir, port, how: 'gardend serve --profile' };
}

export async function runRide(ctx) {
  const suite = new Suite('ride', { tags: ['local'] });
  if (!ctx.vehicle || !fs.existsSync(ctx.vehicle)) {
    await suite.scenario('ride', (t) => t.skip('ride-suite', {}, ctx.vehicle ? `no vehicle binary at ${ctx.vehicle}` : 'no --vehicle given'));
    return suite;
  }
  const ownRoot = !ctx.root;
  const root = ctx.root || makeRoot('sophia-ride-');
  const busy7674 = await portOpen(7674);

  const worlds = [
    { check: 'no-flag-ride-reaches-engine-on-non-default-port', dirs: [], rel: 'sophia', what: 'the engine on a free port in the resolved home (~/sophia)' },
    { check: 'no-flag-ride-reaches-engine-in-app-data-home', dirs: ['.local/share/sophia'], rel: '.local/share/sophia', what: 'the home is the application-data directory (~/.local/share/sophia)' },
  ];
  await suite.scenario('ride', async (t) => {
    for (const w of worlds) {
      const wroot = path.join(root, w.check);
      const home = path.join(wroot, 'home');
      fs.mkdirSync(home, { recursive: true });
      for (const d of w.dirs) fs.mkdirSync(path.join(home, d), { recursive: true });
      const env = toolEnv(wroot, home, ctx.engine);
      const t0 = Date.now();
      let eng, control, plain, err;
      try {
        eng = await startEngine(ctx, wroot, home, env, w.rel);
        const key = path.join(eng.dir, 'selfhost-key.json');
        control = await run(ctx.vehicle, ['sessions', '--json', '--gardend', `http://127.0.0.1:${eng.port}`, '--key-file', key], { env, cwd: wroot, timeoutMs: 20000 });
        plain = await run(ctx.vehicle, ['sessions', '--json'], { env, cwd: wroot, timeoutMs: 20000 });
      } catch (e) { err = e.message; }
      await t.check(w.check, { known: 'ride-home', ms: Date.now() - t0 }, () => {
        if (busy7674) skip('cannot judge: something already listens on 127.0.0.1:7674, the address a ride defaults to');
        ensure(!err, `setup: ${err}`);
        const c = outcome(control), p = outcome(plain);
        ensure(!/cannot reach|no credential/.test(c), `control run with explicit flags did not reach the engine: ${c}`);
        ensure(c === p, `no flags: "${p}"; with --gardend/--key-file for ${w.what} (port ${eng.port}): "${c}"`);
        return `${eng.how} -> ~/${path.relative(home, eng.dir)} port ${eng.port}; ride with no flags: ${p}`;
      });
      if (ctx.sophia) await run(ctx.sophia, ['down', '--json'], { env, cwd: wroot, timeoutMs: 30000 });
      await reap(wroot);
    }

    // The door address: SOPHIA_DOOR=<base>/o/<owner>/g/<graph> must reach the
    // same ride service as the bare address bound to that graph. The owner
    // comes from the engine's own /me/capabilities, never a guess.
    const droot = path.join(root, 'door-address');
    const dhome = path.join(droot, 'home'); fs.mkdirSync(dhome, { recursive: true });
    const denv = toolEnv(droot, dhome, ctx.engine);
    const t0 = Date.now();
    let eng, control, door, err, owner;
    try {
      eng = await startEngine(ctx, droot, dhome, denv, 'sophia');
      const keyFile = path.join(eng.dir, 'selfhost-key.json');
      const key = readJson(keyFile)?.key;
      const base = `http://127.0.0.1:${eng.port}`;
      const caps = await fetch(`${base}/me/capabilities`, { headers: { authorization: `Bearer ${key}` } })
        .then(async (r) => ({ status: r.status, j: await r.json().catch(() => undefined) })).catch(() => ({ status: 0 }));
      owner = caps.j?.subject || caps.j?.engine?.owners?.[0];
      if (!owner) throw new Error(`no owner to build the door address: GET /me/capabilities answered HTTP ${caps.status}`);
      const cg = await fetch(`${base}/mcp`, { method: 'POST', headers: { authorization: `Bearer ${key}`, 'content-type': 'application/json' }, body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'tools/call', params: { name: 'create_graph', arguments: { graph_id: 'ride-door', title: 'ride door' } } }) });
      if (cg.status !== 200) throw new Error(`create_graph ride-door: HTTP ${cg.status}`);
      control = await run(ctx.vehicle, ['sessions', '--json', '--gardend', base, '--key-file', keyFile, '--graph', 'ride-door'], { env: denv, cwd: droot, timeoutMs: 20000 });
      door = await run(ctx.vehicle, ['sessions', '--json'], { env: { ...denv, SOPHIA_DOOR: `${base}/o/${owner}/g/ride-door`, SOPHIA_TOKEN: key }, cwd: droot, timeoutMs: 20000 });
    } catch (e) { err = e.message; }
    await t.check('ride-through-the-door-address', { known: 'door-services', ms: Date.now() - t0 }, () => {
      ensure(!err, err);
      const c = outcome(control), d = outcome(door);
      ensure(!/cannot reach|no credential/.test(c), `control run did not reach the engine: ${c}`);
      ensure(c === d, `SOPHIA_DOOR=<base>/o/${owner}/g/ride-door: "${d}"; bare address with --graph: "${c}"`);
      return `owner ${owner} from /me/capabilities; both: ${d}`;
    });
    if (ctx.sophia) await run(ctx.sophia, ['down', '--json'], { env: denv, cwd: droot, timeoutMs: 30000 });
    await reap(droot);
  });

  await reap(root);
  if (ownRoot && !ctx.keep) fs.rmSync(root, { recursive: true, force: true });
  return suite;
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  const a = parseArgs(process.argv.slice(2));
  if (!a.engine) { console.error('usage: node conformance/ride/suite.mjs --vehicle <vehicle> --engine <gardend> [--sophia <sophia>]'); process.exit(2); }
  const t0 = Date.now();
  const s = await runRide({ vehicle: a.vehicle && path.resolve(a.vehicle), engine: path.resolve(a.engine), sophia: a.sophia && path.resolve(a.sophia), keep: a.keep });
  printMatrix(s.sorted());
  console.log(`ride suite wall-clock ${((Date.now() - t0) / 1000).toFixed(1)} s`);
  process.exit(s.sorted().some((r) => r.result === 'fail' || r.result === 'error') ? 1 : 0);
}
