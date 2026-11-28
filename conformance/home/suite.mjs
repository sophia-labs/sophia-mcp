// The home suite: one Sophia per home, found by every tool, shared by every
// client, never broken by a client, and durable once it says yes.
//
//   node conformance/home/suite.mjs --engine <gardend> --mcp <sophia-mcp> [--keep] [--serial]
//
// Every scenario runs on its own temporary HOME and free port. Clients run
// with SOPHIA_MCP_LOCAL_HEALTH_TIMEOUT=10 so a client that cannot start fails
// in 10 s instead of 30 s.
import fs from 'node:fs';
import path from 'node:path';
import { Engine, toolEnv } from '../lib/engine.mjs';
import { brief, callTool, graphIds, rpc } from '../lib/mcp-http.mjs';
import { StdioClient } from '../lib/mcp-stdio.mjs';
import { alive, describeProc, enginesUnder, findFiles, makeRoot, procsUnder, readJson, reap, run, sleep, tilde } from '../lib/proc.mjs';
import { Suite, ensure, parseArgs, printMatrix } from '../lib/runner.mjs';
import { resolverGroup } from './resolver.mjs';

const CLIENT_TIMEOUT_S = 10;
const REQUEST_MS = (CLIENT_TIMEOUT_S + 10) * 1000;
let clientSeq = 0;

function makeClient(ctx, root, home, args) {
  const log = path.join(root, 'logs', `client-${++clientSeq}.log`);
  fs.mkdirSync(path.dirname(log), { recursive: true });
  const env = toolEnv(root, home, ctx.engine, { SOPHIA_MCP_LOCAL_HEALTH_TIMEOUT: String(CLIENT_TIMEOUT_S) });
  return new StdioClient(ctx.mcp, ['--backend', 'local', ...args], { env, log, cwd: root }).start();
}

/** initialize + list_graphs; never throws: { ok, ids, ms } or { ok:false, err }. */
async function ready(c) {
  const t0 = Date.now();
  try {
    await c.initialize(REQUEST_MS);
    const r = await c.callTool('list_graphs', {}, REQUEST_MS);
    if (!r.ok) return { ok: false, err: `list_graphs: ${JSON.stringify(r.error || r.payload).slice(0, 200)}`, ms: Date.now() - t0 };
    return { ok: true, ids: graphIds(r.payload), ms: Date.now() - t0 };
  } catch (e) {
    return { ok: false, err: e.message, ms: Date.now() - t0 };
  }
}

const said = (r) => (r.ok ? `listed [${r.ids.join(',')}] in ${r.ms} ms` : `failed after ${r.ms} ms: ${r.err}`);

/** Profile directories under a home: any directory holding a key or a record. */
function profileDirs(home) {
  return [...new Set([...findFiles(home, 'selfhost-key.json'), ...findFiles(home, 'loopback.json')].map((f) => path.dirname(f)))];
}

/** Sample engine processes and a record while something happens. */
function watch(root, engineBin, recordPath, expectPid) {
  const seen = { samples: 0, maxEngines: 0, pids: new Map(), recordMissing: 0, recordOther: new Set() };
  let stop = false;
  const loop = (async () => {
    while (!stop) {
      const es = enginesUnder(root, engineBin);
      seen.maxEngines = Math.max(seen.maxEngines, es.length);
      for (const e of es) seen.pids.set(e.pid, e);
      if (recordPath) {
        if (!fs.existsSync(recordPath)) seen.recordMissing++;
        else { const j = readJson(recordPath); if (j && j.pid !== expectPid) seen.recordOther.add(j.pid); }
      }
      seen.samples++;
      await sleep(50);
    }
  })();
  return { seen, stop: async () => { stop = true; await loop; } };
}

/** Descendants of pid among procs. */
function descendants(pid, procs) {
  const out = new Set([pid]);
  let grew = true;
  while (grew) { grew = false; for (const p of procs) if (out.has(p.ppid) && !out.has(p.pid)) { out.add(p.pid); grew = true; } }
  return out;
}

/**
 * After every client is gone: either no engine is left, or exactly one is,
 * it is the one its record names, it answers, and a new client can use it
 * without starting another.
 */
async function nothingUnusableLeft(ctx, root, home, t) {
  const es = enginesUnder(root, ctx.engine);
  if (es.length === 0) return 'no engine left';
  ensure(es.length === 1, () => `${es.length} engines left: ${es.map(describeProc).join('; ')}`);
  const e = es[0];
  const rec = findFiles(home, 'loopback.json').map((f) => ({ f, j: readJson(f) })).find((x) => x.j?.pid === e.pid);
  ensure(rec, () => `engine pid ${e.pid} (ppid ${e.ppid}) left with no discovery record naming it`);
  const h = await rpc(rec.j.mcpUrl, 'tools/list', {}, { token: rec.j.token, timeoutMs: 5000 });
  ensure(h.status === 200, () => `engine pid ${e.pid} left; its record does not reach it: ${brief(h)}`);
  const c = makeClient(ctx, root, home, []);
  const w = watch(root, ctx.engine);
  const r = await ready(c);
  await w.stop();
  await c.close('eof');
  ensure(r.ok, () => `engine pid ${e.pid} (ppid ${e.ppid}) left running; the next client cannot use it: ${r.err}`);
  ensure(w.seen.maxEngines === 1, () => `engine pid ${e.pid} left; the next client started another (${w.seen.maxEngines} engines seen)`);
  return `one engine left (pid ${e.pid}), discoverable, and the next client shares it`;
}

// ---------------------------------------------------------------- scenarios

/** Every tool, with no flags, resolves the same home. */
async function noFlags(t, ctx) {
  const root = path.join(ctx.root, 'no-flags'); const home = path.join(root, 'home');
  const eng = new Engine({ bin: ctx.engine, root, home, name: 'serve' });
  await eng.start();
  const t0 = Date.now();
  const dirs = { 'gardend serve': eng.profileDir };
  const g = await callTool(eng.mcpUrl, 'create_graph', { graph_id: 'home-probe', title: 'home probe' }, { token: eng.key });
  if (!g.ok) throw new Error(`create_graph on the engine: ${brief(g)}`);

  const u = await run(ctx.engine, ['url'], { env: eng.env() });
  const key = (u.stdout.match(/#key=(\S+)/) || [])[1];
  dirs['gardend url'] = key
    ? profileDirs(home).find((d) => readJson(path.join(d, 'selfhost-key.json'))?.key === key) || '(a key no profile under HOME holds)'
    : `(no link: ${(u.stdout + u.stderr).trim().slice(0, 80)})`;

  const tc = await run(ctx.engine, ['token', 'create', '--label', 'home-probe', '--grant', 'member', '--json'], { env: eng.env() });
  let tok; try { tok = JSON.parse(tc.stdout); } catch {}
  if (!tok?.token) dirs['gardend token'] = `(token create failed: exit ${tc.code})`;
  else {
    const r = await rpc(eng.mcpUrl, 'tools/list', {}, { token: tok.token });
    dirs['gardend token'] = r.status === 200 ? eng.profileDir
      : profileDirs(home).find((d) => { try { return fs.readFileSync(path.join(d, 'loopback-client-tokens.json'), 'utf8').includes(tok.record.tokenId); } catch { return false; } }) || '(token store not under HOME)';
  }

  const before = new Set(profileDirs(home));
  const c = makeClient(ctx, root, home, []);
  const r = await ready(c);
  const created = profileDirs(home).filter((d) => !before.has(d));
  dirs['sophia-mcp'] = r.ok && r.ids.includes('home-probe') ? eng.profileDir : created[0] || `(none found; client ${r.ok ? 'ok' : 'failed'})`;
  await c.close('eof');
  await eng.stop();

  const resolveMs = Date.now() - t0;
  await t.check('same-home-no-flags', { known: 'D1', ms: resolveMs }, () => {
    const distinct = new Set(Object.values(dirs));
    const map = Object.entries(dirs).map(([k, v]) => `${k} -> ${tilde(v, home)}`).join('; ');
    ensure(distinct.size === 1, `${distinct.size} homes: ${map}`);
    return map;
  });
  await t.check('no-flags-client-sees-engine-graph', { known: 'D1', ms: r.ms }, () => {
    ensure(r.ok, `client ${said(r)}`);
    ensure(r.ids.includes('home-probe'), `engine has [home-probe]; client ${said(r)}`);
  });
}

/** A served engine plus two clients on its profile: one engine, same graphs, record untouched. */
async function attach(t, ctx) {
  const root = path.join(ctx.root, 'attach'); const home = path.join(root, 'home'); const profile = path.join(root, 'profile');
  const eng = new Engine({ bin: ctx.engine, root, home, profile, name: 'serve' });
  await eng.start();
  const g = await callTool(eng.mcpUrl, 'create_graph', { graph_id: 'attach-probe', title: 'attach probe' }, { token: eng.key });
  if (!g.ok) throw new Error(`create_graph on the engine: ${brief(g)}`);
  const w = watch(root, ctx.engine, eng.recordPath, eng.pid);
  const t0 = Date.now();
  const c1 = makeClient(ctx, root, home, ['--profile-dir', profile]);
  const c2 = makeClient(ctx, root, home, ['--profile-dir', profile]);
  const [r1, r2] = await Promise.all([ready(c1), ready(c2)]);
  await w.stop();
  const s = w.seen;
  const startMs = Date.now() - t0;

  await t.check('live-record-never-removed', { known: 'D2', ms: startMs }, () => {
    ensure(s.recordMissing === 0 && s.recordOther.size === 0,
      `while 2 clients started, the live engine's loopback.json was missing in ${s.recordMissing}/${s.samples} samples` +
      (s.recordOther.size ? `; it named other pids [${[...s.recordOther]}]` : ''));
  });
  await t.check('engine-plus-two-clients-one-engine', { ms: startMs }, () => {
    ensure(s.maxEngines === 1, `${s.maxEngines} engine processes at once while 2 clients started (pids ${[...s.pids.keys()].join(',')}; served pid ${eng.pid})`);
  });
  await t.check('both-clients-list-same-graphs', { known: 'D2', ms: startMs }, () => {
    ensure(r1.ok && r2.ok, `client 1 ${said(r1)}; client 2 ${said(r2)}`);
    ensure(r1.ids.includes('attach-probe') && r1.ids.join() === r2.ids.join(), `client 1 [${r1.ids}], client 2 [${r2.ids}], engine has attach-probe`);
  });

  const t1 = Date.now();
  await Promise.all([c1.close('eof'), c2.close('eof')]);
  await sleep(500);
  await t.check('record-intact-after-clients-exit', { known: 'D2', ms: Date.now() - t1 }, () => {
    const j = readJson(eng.recordPath);
    ensure(alive(eng.pid), `the served engine pid ${eng.pid} is gone`);
    ensure(j, `loopback.json is gone while engine pid ${eng.pid} still serves port ${eng.port}`);
    ensure(j.pid === eng.pid, `loopback.json names pid ${j.pid}, the engine is ${eng.pid}`);
  });
  await t.check('gardend-url-after-clients-exit', { known: 'D2' }, async () => {
    const u = await run(ctx.engine, ['url', '--profile', profile], { env: eng.env() });
    const out = (u.stdout + u.stderr).trim().replace(/#key=\S+/g, '#key=…').replace(/\s+/g, ' ');
    ensure(!/no gardend is serving/.test(u.stdout + u.stderr) && u.stdout.includes(`127.0.0.1:${eng.port}/`), `engine serves port ${eng.port}; gardend url said: ${tilde(out, root)}`);
  });
  await t.check('no-extra-process-after-clients-exit', {}, () => {
    const procs = procsUnder(root);
    const mine = descendants(eng.pid, procs);
    const extra = procs.filter((p) => !mine.has(p.pid));
    ensure(extra.length === 0, `left running: ${extra.map(describeProc).join('; ')}`);
  });
  await eng.stop();
}

/** No engine yet: the first client causes exactly one; a second shares it. */
async function spawnShare(t, ctx) {
  const root = path.join(ctx.root, 'spawn-share'); const home = path.join(root, 'home');
  fs.mkdirSync(home, { recursive: true });
  const c1 = makeClient(ctx, root, home, []);
  const r1 = await ready(c1);
  const es1 = enginesUnder(root, ctx.engine);
  await t.check('first-client-causes-one-engine', { ms: r1.ms }, () => {
    ensure(r1.ok, `client 1 ${said(r1)}`);
    ensure(es1.length === 1, `${es1.length} engines after client 1 was ready: ${es1.map(describeProc).join('; ')}`);
  });
  let made = { ok: false };
  if (r1.ok) made = await c1.callTool('create_graph', { graph_id: 'share-probe', title: 'share probe' }, REQUEST_MS).catch((e) => ({ ok: false, error: e.message }));
  const recordPath = es1[0] && findFiles(home, 'loopback.json').find((f) => readJson(f)?.pid === es1[0].pid);
  const w = watch(root, ctx.engine, recordPath, es1[0]?.pid);
  const c2 = makeClient(ctx, root, home, []);
  const r2 = await ready(c2);
  await w.stop();
  await t.check('second-client-shares-engine', { known: 'D2', ms: r2.ms }, () => {
    ensure(made.ok, `setup: client 1 could not create share-probe: ${JSON.stringify(made.error || made.payload).slice(0, 160)}`);
    ensure(r2.ok, `client 2 ${said(r2)}; ${w.seen.maxEngines} engines seen, client 1's record missing in ${w.seen.recordMissing}/${w.seen.samples} samples`);
    ensure(r2.ids.includes('share-probe'), `client 2 listed [${r2.ids}], client 1 created share-probe`);
    ensure(w.seen.maxEngines === 1, `${w.seen.maxEngines} engines at once while client 2 started`);
  });
  await c2.close('eof');
  await c1.close('eof');
  await sleep(1000);
  await t.check('after-clients-exit-nothing-unusable-left', {}, () => nothingUnusableLeft(ctx, root, home, t));
  await reap(root);
}

/** The client that started the engine exits by EOF, SIGTERM or SIGKILL. */
async function clientExit(t, ctx) {
  const modes = { eof: 'stdin-eof', term: 'sigterm', kill: 'sigkill' };
  const runs = await Promise.all(Object.keys(modes).map(async (mode) => {
    const root = path.join(ctx.root, `exit-${mode}`); const home = path.join(root, 'home');
    fs.mkdirSync(home, { recursive: true });
    const c = makeClient(ctx, root, home, []);
    const r = await ready(c);
    const closed = await c.close(mode);
    await sleep(1500);
    return { mode, root, home, r, closed };
  }));
  for (const x of runs) {
    await t.check(`client-${modes[x.mode]}-leaves-nothing-unusable`, x.mode === 'kill' ? { known: 'D3' } : {}, async () => {
      ensure(x.r.ok, `client ${said(x.r)}`);
      return `client ended by ${x.closed.how}; ` + await nothingUnusableLeft(ctx, x.root, x.home, t);
    });
    await reap(x.root);
  }
}

/** A stale record (engine killed -9) is replaced by the next client. */
async function staleRecord(t, ctx) {
  const root = path.join(ctx.root, 'stale'); const home = path.join(root, 'home'); const profile = path.join(root, 'profile');
  const eng = new Engine({ bin: ctx.engine, root, home, profile, name: 'serve' });
  await eng.start();
  const g = await callTool(eng.mcpUrl, 'create_graph', { graph_id: 'stale-probe', title: 'stale probe' }, { token: eng.key });
  if (!g.ok) throw new Error(`create_graph on the engine: ${brief(g)}`);
  const oldPid = eng.pid;
  await eng.kill9();
  if (!readJson(eng.recordPath) || alive(oldPid)) throw new Error('could not make a stale record (kill -9 left no record, or the pid lives)');
  const c = makeClient(ctx, root, home, ['--profile-dir', profile]);
  const r = await ready(c);
  const j = readJson(eng.recordPath);
  await t.check('stale-record-replaced-by-client', { ms: r.ms }, () => {
    ensure(r.ok, `client on a profile with a stale record ${said(r)}`);
    ensure(r.ids.includes('stale-probe'), `client listed [${r.ids}], profile has stale-probe`);
    ensure(j && j.pid !== oldPid && alive(j.pid), `record after client start: ${j ? `pid ${j.pid} (alive ${alive(j.pid)})` : 'missing'}; old pid ${oldPid}`);
  });
  await c.close('eof');
  await reap(root);
}

/** An edit confirmed over MCP survives kill -9 and a restart. */
async function durability(t, ctx) {
  const root = path.join(ctx.root, 'durable'); const home = path.join(root, 'home'); const profile = path.join(root, 'profile');
  const eng = new Engine({ bin: ctx.engine, root, home, profile, name: 'serve' });
  await eng.start();
  const g = await callTool(eng.mcpUrl, 'create_graph', { graph_id: 'durable-probe', title: 'durable probe' }, { token: eng.key });
  if (!g.ok) throw new Error(`create_graph on the engine: ${brief(g)}`);
  const marker = `durable-marker-${Date.now()}`;
  const wr = await callTool(eng.mcpUrl, 'write_document', { graphId: 'durable-probe', documentId: 'durable-doc', title: 'durable', content: marker }, { token: eng.key });
  const confirmed = wr.ok && wr.payload?.success === true;
  const oldPid = eng.pid;
  const t0 = Date.now();
  await eng.kill9();
  await eng.start();
  const rd = await callTool(eng.mcpUrl, 'read_document', { graphId: 'durable-probe', documentId: 'durable-doc' }, { token: eng.key });
  const cycleMs = Date.now() - t0;
  await t.check('confirmed-edit-survives-kill9', { ms: cycleMs }, () => {
    ensure(confirmed, `write was not confirmed: ${brief(wr)}`);
    ensure(rd.ok && JSON.stringify(rd.payload).includes(marker), `after kill -9 and restart: ${brief(rd)} ${JSON.stringify(rd.payload || '').slice(0, 120)}`);
    return `write said success (durability "${wr.payload?.durability}"); kill -9, restart in ${eng.startMs} ms, marker read back`;
  });
  await t.check('restart-replaces-stale-record', {}, () => {
    const j = readJson(eng.recordPath);
    ensure(j?.pid === eng.pid && eng.pid !== oldPid, `record names pid ${j?.pid}; new engine ${eng.pid}, old ${oldPid}`);
  });
  await eng.stop();
}

export const scenarios = { noFlags, attach, spawnShare, clientExit, staleRecord, durability, resolver: resolverGroup };

/** Run the suite. ctx: { engine, mcp, root?, serial? }. Returns the Suite. */
export async function runHome(ctx) {
  const suite = new Suite('home', { tags: ['local'] });
  const ownRoot = !ctx.root;
  ctx = { ...ctx, root: ctx.root || makeRoot('sophia-home-') };
  const list = Object.entries(scenarios);
  const go = ([name, fn]) => suite.scenario(name, (t) => fn(t, ctx));
  if (ctx.serial) { for (const s of list) await go(s); } else await Promise.all(list.map(go));
  const left = await reap(ctx.root);
  suite.leftovers = left.map(describeProc);
  if (ownRoot && !ctx.keep) fs.rmSync(ctx.root, { recursive: true, force: true });
  return suite;
}

if (import.meta.url === `file://${process.argv[1]}`) {
  const a = parseArgs(process.argv.slice(2));
  if (!a.engine || !a.mcp) { console.error('usage: node conformance/home/suite.mjs --engine <gardend> --mcp <sophia-mcp> [--sophia <sophia>] [--keep] [--serial]'); process.exit(2); }
  const t0 = Date.now();
  const s = await runHome({ engine: path.resolve(a.engine), mcp: path.resolve(a.mcp), sophia: a.sophia && path.resolve(a.sophia), keep: a.keep, serial: a.serial });
  printMatrix(s.sorted());
  console.log(`home suite wall-clock ${((Date.now() - t0) / 1000).toFixed(1)} s`);
  process.exit(s.sorted().some((r) => r.result === 'fail' || r.result === 'error') ? 1 : 0);
}
