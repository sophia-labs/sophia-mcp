#!/usr/bin/env node
// The scoreboard: run the suites against given binaries, print a matrix and
// the demonstrations, write JSON lines, exit non-zero when anything is red,
// leave no process.
//
//   node conformance/prove.mjs --engine <gardend> --mcp <sophia-mcp> [--sophia <sophia>]
//        [--target laptop] [--only home,engine,door,cli] [--door-target auto|bare,adapter,native]
//        [--vehicle <vehicle>] [--engine-archive-dir <unpacked release>] [--network]
//        [--json out.jsonl] [--keep] [--verbose] [--allow-known-red]
//        [--compute-service <built choreograph service folder>] (the session suite: over a minute, only when given)
//
// --verbose also prints, under each demonstration, what its checks do not cover.
// --network: the fresh suite lets `sophia up` fetch the released engine from GitHub
// (off by default: the engine given with --engine is used).
// --allow-open-red: exit 0 when the only red is FAIL on checks whose label is
// open in known.json; a red on a fixed label is a regression and blocks.
// --allow-known-red: exit 0 when the only red is FAIL on checks labelled with a
// known defect; any harness ERROR or unlabelled FAIL still exits 1 (for CI).
//
// door targets: `bare` is the engine itself at the hosted shapes; `adapter`
// is the engine behind door/fixtures/door-adapter.mjs; `native` is the engine
// itself when it serves the hosted shapes (it answers /me/capabilities).
// `auto` (default): native when the engine answers /me/capabilities, else bare
// and adapter.
import fs from 'node:fs';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { runHome } from './home/suite.mjs';
import { runDoor } from './door/suite.mjs';
import { runEngine } from './engine/suite.mjs';
import { runCli } from './cli/suite.mjs';
import { runRide } from './ride/suite.mjs';
import { runWeb } from './web/suite.mjs';
import { runOps } from './ops/suite.mjs';
import { runChat } from './chat/suite.mjs';
import { runFresh } from './fresh/suite.mjs';
import { runCommands } from './commands/suite.mjs';
import { runTravel } from './travel/suite.mjs';
import { runVerbs } from './verbs/suite.mjs';
import { runRideHost } from './ride/host.mjs';
import { runDaily } from './daily/suite.mjs';
import { runUpdate } from './update/suite.mjs';
import { runTokens } from './tokens/suite.mjs';
import { runIntegrity } from './integrity/suite.mjs';
import { runRecovery } from './recovery/suite.mjs';
import { runSession } from './session/suite.mjs';
import { Engine, portRetries } from './lib/engine.mjs';
import { brief, callTool } from './lib/mcp-http.mjs';
import { cleanEnv, describeProc, freePort, listProcs, makeRoot, procsUnder, reap, run, sleep } from './lib/proc.mjs';
import { Suite, isRed, parseArgs, printMatrix } from './lib/runner.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const a = parseArgs(process.argv.slice(2));
const usage = 'usage: node conformance/prove.mjs --engine <gardend> --mcp <sophia-mcp> [--sophia <sophia>] [--target laptop] [--only home,engine,door,cli] [--door-target auto|bare,adapter,native] [--vehicle <vehicle>] [--engine-archive-dir <dir>] [--ride-suite-dir <vehicle>/conformance/ride-host] [--onboarding-archive <tar.gz>] [--ui-dir <built ui>] [--tuwunel <tuwunel> --grapevine <checkout> --python <python>] [--compute-service <built choreograph service folder>] [--old-engine <older gardend>] [--ops-old-engine <gardend before c4bae66>] [--network] [--json out.jsonl] [--keep] [--verbose] [--allow-known-red | --allow-open-red] [--serial | --jobs <n>]';
if (!a.engine || !a.mcp) { console.error(usage); process.exit(2); }
const target = a.target || 'laptop';
if (target !== 'laptop') { console.error(`--target ${target}: only the laptop target can run here (cf-local and cf-real need a deployment)`); process.exit(2); }
const engine = path.resolve(a.engine), mcp = path.resolve(a.mcp);
const sophia = a.sophia ? path.resolve(a.sophia) : undefined;
const vehicle = a.vehicle ? path.resolve(a.vehicle) : undefined;
const archiveDir = a['engine-archive-dir'] ? path.resolve(a['engine-archive-dir']) : undefined;
const rideSuiteDir = a['ride-suite-dir'] ? path.resolve(a['ride-suite-dir']) : undefined;
const onboardingArchive = a['onboarding-archive'] ? path.resolve(a['onboarding-archive']) : undefined;
const uiDir = a['ui-dir'] ? path.resolve(a['ui-dir']) : undefined;
// The older engine that builds stuck notes: --old-engine, else the release
// archive's engine (the one people have), when --engine-archive-dir is given.
const oldEngine = a['old-engine'] ? path.resolve(a['old-engine']) : archiveDir && fs.existsSync(path.join(archiveDir, 'gardend')) ? path.join(archiveDir, 'gardend') : undefined;
const allowKnownRed = Boolean(a['allow-known-red']);
const allowOpenRed = Boolean(a['allow-open-red']);
for (const f of [engine, mcp]) if (!fs.existsSync(f)) { console.error(`not found: ${f}`); process.exit(2); }
const only = new Set(String(a.only || 'home,engine,integrity,recovery,ops,chat,session,door,tokens,cli,ride,ride-host,web,fresh,travel,verbs,daily,update,commands').split(','));
const root = makeRoot('sophia-prove-');
const t00 = Date.now();

// Whatever happens, kill what this run started.
const killAllNow = () => { for (const p of procsUnder(root)) { try { process.kill(p.pid, 'SIGKILL'); } catch {} } };
for (const sig of ['SIGINT', 'SIGTERM']) process.on(sig, () => { killAllNow(); process.exit(130); });
process.on('uncaughtException', (e) => { console.error('prove: harness crashed:', e); killAllNow(); process.exit(3); });
process.on('unhandledRejection', (e) => { console.error('prove: harness crashed:', e); killAllNow(); process.exit(3); });

const version = async (bin, args) => (await run(bin, args, { env: cleanEnv(), timeoutMs: 10000 })).stdout.trim().split('\n')[0];
console.log(`target  ${target}`);
console.log(`engine  ${engine}\n        ${await version(engine, ['--version'])}`);
console.log(`client  ${mcp}\n        ${await version(mcp, ['--version'])}`);
console.log(`sophia  ${sophia ? `${sophia}\n        ${await version(sophia, ['--version'])}` : '(none given)'}`);
console.log(`vehicle ${vehicle || '(none given)'}`);
console.log(`archive ${archiveDir || '(none given)'}`);
console.log(`root    ${root}\n`);

// Each suite is a task with its own temporary root (and so its own homes and
// ports). Independent tasks run concurrently (--jobs, default 4; --serial for
// one at a time); their rows are printed in this fixed order whatever order
// they finish in. The commands suite runs last, on everyone's rows.
const timings = [];
const notes = [];
let laptopDoor;
const jobs = a.serial ? 1 : Math.max(1, Number(a.jobs || 4));

async function doorTask() {
  const out = [];
  const droot = path.join(root, 'door');
  const setup = new Suite('door-setup', { tags: ['harness'] });
  const eng = new Engine({ bin: engine, root: droot, home: path.join(droot, 'home'), profile: path.join(droot, 'profile'), name: 'engine', envExtra: { GARDEN_SERVICES_DIR: path.join(here, 'door', 'fixtures', 'services') } });
  let viewer, editor, native = false;
  await setup.scenario('setup', async (t) => {
    await t.check('engine-starts', {}, async () => { await eng.start(); return `port ${eng.port} in ${eng.startMs} ms`; });
    await t.check('door-graphs-created', {}, async () => {
      for (const id of ['door-probe', 'door-other']) {
        const r = await callTool(eng.mcpUrl, 'create_graph', { graph_id: id, title: id }, { token: eng.key });
        if (!r.ok) throw new Error(`create_graph ${id}: ${brief(r)}`);
      }
    });
    await t.check('role-tokens-minted', {}, async () => {
      viewer = await eng.mintToken('read-only', 'door-viewer');
      editor = await eng.mintToken('member', 'door-editor');
    });
    try { native = (await fetch(`${eng.base}/me/capabilities`, { headers: { authorization: `Bearer ${eng.key}` }, signal: AbortSignal.timeout(5000) })).status === 200; } catch {}
  });
  if (setup.records.some(isRed)) out.push(setup);
  else {
    const want = String(a['door-target'] || 'auto');
    const targets = new Set(want === 'auto' ? (native ? ['native'] : ['bare', 'adapter']) : want.split(','));
    notes.push(`door: the engine ${native ? 'answers' : 'does not answer'} /me/capabilities; door targets run: ${[...targets].join(', ')}`);
    const hooks = { mint: () => eng.mintToken('read-only', 'door-revoke-probe'), revoke: (id) => eng.revokeToken(id) };
    const roles = {
      owner: { token: eng.key, as: "the profile's master key (selfhost-key.json)" },
      editor: { token: editor.token, as: 'a `member` grant token' },
      viewer: { token: viewer.token, as: 'a `read-only` grant token' },
    };
    const common = { owner: 'user:owner', graph: 'door-probe', otherGraph: 'door-other', roles, hooks, mcp, sophia, root: droot, service: 'echo' };
    for (const name of ['native', 'bare']) {
      if (!targets.has(name)) continue;
      const s = await timed(`door[${name}]`, () => runDoor({ ...common, name: `door[${name}]`, base: eng.base }));
      out.push(s);
      if (name === 'native') laptopDoor = s;
    }
    if (targets.has('adapter')) {
      const port = await freePort();
      const log = fs.openSync(path.join(droot, 'logs', 'adapter.log'), 'a');
      const adapter = spawn(process.execPath, [path.join(here, 'door', 'fixtures', 'door-adapter.mjs')], { env: cleanEnv({ HOME: path.join(droot, 'home'), UPSTREAM: eng.base, PORT: String(port) }), stdio: ['ignore', log, log] });
      fs.closeSync(log);
      const base = `http://127.0.0.1:${port}`;
      for (let i = 0; i < 100; i++) { try { if ((await fetch(`${base}/__log`)).ok) break; } catch {} await sleep(50); }
      out.push(await timed('door[adapter]', () => runDoor({ ...common, name: 'door[adapter]', base })));
      adapter.kill('SIGTERM');
    }
    notes.push(`door roles: ${out.find((s) => s.roles)?.roles}`);
  }
  await eng.stop();
  return out;
}

const timed = async (label, fn) => { const t0 = Date.now(); const s = await fn(); timings.push([label, Date.now() - t0]); return s; };
const tasks = [
  ['home', async () => { const s = await runHome({ engine, mcp, sophia, root: path.join(root, 'home') }); if (s.leftovers.length) notes.push(`home suite reaped at its end: ${s.leftovers.join('; ')}`); return [s]; }],
  ['engine', async () => [await runEngine({ engine, root: path.join(root, 'engine') })]],
  ['cli', async () => [await runCli({ engine, sophia, root: path.join(root, 'cli') })]],
  ['ride', async () => [await runRide({ engine, sophia, vehicle, root: path.join(root, 'ride') })]],
  ['ride-host', async () => runRideHost({ dir: rideSuiteDir, parts: ['ride-host'], root: path.join(root, 'ride-host') })],
  ['ride-host[sqlite]', async () => runRideHost({ dir: rideSuiteDir, parts: ['ride-host[sqlite]'], root: path.join(root, 'ride-host-sqlite') })],
  ['ride-durability[sqlite]', async () => runRideHost({ dir: rideSuiteDir, parts: ['ride-durability[sqlite]'], loops: 2, root: path.join(root, 'ride-durability-sqlite') })],
  // Two Workers runtimes at once do not start reliably on a loaded machine: the worker suite and its crash test share one task.
  ['ride-host[worker]', async () => runRideHost({ dir: rideSuiteDir, parts: ['ride-host[worker]', 'ride-durability[worker]'], loops: 2, root: path.join(root, 'ride-host-worker') })],
  ['web', async () => [await runWeb({ archiveDir, sophia, root: path.join(root, 'web') })]],
  // The same journey with the engine under test serving a built UI (--ui-dir); absent without it.
  ...(uiDir ? [['web[fixed-ui]', async () => [await runWeb({ archiveDir, uiDir, engine, sophia, root: path.join(root, 'web-fixed-ui') })]]] : []),
  ['travel', async () => [await runTravel({ engine, sophia, onboardingArchive, root: path.join(root, 'travel') })]],
  ['verbs', async () => [await runVerbs({ engine, sophia, mcp, root: path.join(root, 'verbs') })]],
  ['daily', async () => [await runDaily({ engine, sophia, root: path.join(root, 'daily') })]],
  ['tokens', async () => [await runTokens({ engine, root: path.join(root, 'tokens') })]],
  ['integrity', async () => [await runIntegrity({ engine, oldEngine, root: path.join(root, 'integrity') })]],
  ['recovery', async () => [await runRecovery({ engine, oldEngine, sophia, root: path.join(root, 'recovery') })]],
  ['chat', async () => [await runChat({ engine, sophia, archiveDir, tuwunel: a.tuwunel && path.resolve(a.tuwunel), grapevine: a.grapevine && path.resolve(a.grapevine), python: a.python && path.resolve(a.python) })]],
  // Waits over a minute by nature (a 75 s idle); it runs only with --compute-service, and starts first.
  ['session', async () => runSession({ engine, computeService: a['compute-service'] && path.resolve(a['compute-service']), archiveDir, root: path.join(root, 'session') })],
  ['ops', async () => [await runOps({ engine, oldEngine: a['ops-old-engine'] ? path.resolve(a['ops-old-engine']) : oldEngine, archiveDir, grapevine: a.grapevine && path.resolve(a.grapevine), python: a.python && path.resolve(a.python), root: path.join(root, 'ops') })]],
  ['update', async () => [await runUpdate({ sophia, mcp, root: path.join(root, 'update') })]],
  ['fresh', async () => { const f = await runFresh({ sophia, mcp, engine, network: Boolean(a.network), root: path.join(root, 'fresh') }); if (f.mode) notes.push(`fresh: ${f.mode}` + (f.firstGraphSeconds ? `; install start to first graph ${f.firstGraphSeconds.toFixed(1)} s` : '')); return [f]; }],
  ['door', doorTask],
].filter(([name]) => only.has(name) || (only.has('ride-host') && /^ride-(host|durability)/.test(name)) || (only.has('web') && name === 'web[fixed-ui]'));

const slots = new Array(tasks.length);
// Start the longest suites first so they overlap the rest; print in task order.
const LONG = ['session', 'daily', 'ride-host[worker]', 'chat', 'travel', 'integrity', 'ops', 'web', 'web[fixed-ui]', 'fresh', 'recovery', 'cli'];
const startOrder = tasks.map((_, i) => i).sort((x, y) => (LONG.indexOf(tasks[x][0]) + 1 || 99) - (LONG.indexOf(tasks[y][0]) + 1 || 99) || x - y);
let next = 0;
const tWall = Date.now();
await Promise.all(Array.from({ length: Math.min(jobs, tasks.length) }, async () => {
  while (next < tasks.length) {
    const i = startOrder[next++];
    const [name, fn] = tasks[i];
    const t0 = Date.now();
    slots[i] = await fn();
    if (name !== 'door') timings.push([name, Date.now() - t0]); else timings.push(['door (all targets)', Date.now() - t0]);
  }
}));
const suites = slots.flat();
// Last: the commands manifest, checked against this run's own rows.
if (only.has('commands')) suites.push(await timed('commands', () => runCommands({ sophia, records: suites.flatMap((x) => x.sorted()), doorSuite: laptopDoor?.name, root: path.join(root, 'commands') })));
const wallMs = Date.now() - tWall;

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
const known = JSON.parse(fs.readFileSync(path.join(here, 'known.json'), 'utf8')).labels;
for (const r of records) if (r.known) r.knownStatus = known[r.known]?.status || 'unregistered';
printMatrix(records);
const order = (l) => { const i = tasks.findIndex(([n]) => l === n || l.startsWith(`${n}[`) || l.startsWith(`${n} `)); return i < 0 ? 99 : i; };
timings.sort((x, y) => order(x[0]) - order(y[0]));
console.log(timings.map(([l, ms]) => `${l} ${(ms / 1000).toFixed(1)} s`).join(' · ') + ` · suites wall ${(wallMs / 1000).toFixed(1)} s (${jobs === 1 ? 'serial' : `${jobs} at a time`}) · total ${((Date.now() - t00) / 1000).toFixed(1)} s`);
for (const r of portRetries) notes.push(`port moved once: ${r}`);
for (const n of notes) console.log(n);

// ---- demonstrations
const demos = JSON.parse(fs.readFileSync(path.join(here, 'demonstrations.json'), 'utf8'));
const bySuite = new Map();
for (const r of records) bySuite.set(`${r.suite}/${r.check}`, r);
const resolve = (ref) => {
  const [suite, ...rest] = ref.split('/');
  const name = suite === 'door' ? laptopDoor?.name : suite;
  return name ? bySuite.get(`${name}/${rest.join('/')}`) : undefined;
};
const demoRows = demos.demonstrations.map((d) => {
  const cells = {};
  for (const t of demos.targets) {
    const refs = d[t] || [];
    if (!refs.length) { cells[t] = 'no check yet'; continue; }
    // `<suite>/*` stands for every row of that suite in this run.
    const recs = refs.flatMap((ref) => (ref.endsWith('/*') ? (records.filter((r) => r.suite === ref.slice(0, -2)).length ? records.filter((r) => r.suite === ref.slice(0, -2)) : [undefined]) : [resolve(ref)]));
    // Another target's column is judged only from rows that ran for it here
    // (the worker ride host is the first cf-local host that runs on a laptop).
    // A row counts for another target only if its suite was run for that
    // target (tagged with it), so laptop door rows never fill cf-local.
    if (t !== target) {
      const forT = recs.map((r) => (r && (r.tags || []).includes(t) ? r : undefined));
      if (!forT.some((r) => r && r.result !== 'skip')) { cells[t] = 'not run'; continue; }
      recs.splice(0, recs.length, ...forT);
    }
    const missing = recs.filter((r) => !r).length;
    const red = recs.filter((r) => r && isRed(r)).length;
    const skipped = recs.filter((r) => r?.result === 'skip').length;
    const pass = recs.filter((r) => r?.result === 'pass').length;
    cells[t] = red ? `red (${red}/${recs.length} red)` : missing || skipped ? `incomplete (${pass}/${recs.length} pass, ${skipped} skipped, ${missing} not run)` : `green (${pass}/${recs.length})`;
  }
  const notes = (d.notes || []).map((n) => {
    const recs = n.checks.map(resolve);
    const red = recs.filter((r) => r && isRed(r)).length, pass = recs.filter((r) => r?.result === 'pass').length;
    return `${n.label}: ${red ? `red (${red}/${recs.length} red)` : pass === recs.length ? `green (${pass}/${recs.length})` : `not run (${recs.filter((r) => r?.result === 'skip').map((r) => r.reason)[0] || 'suite not run'})`} (a note; not counted)`;
  });
  return { id: d.id, title: d.title, ...cells, notCovered: d.notCovered || [], notes };
});
const w = Math.max(...demoRows.map((r) => r.title.length));
console.log(`\ndemonstrations (laptop door = ${laptopDoor?.name || 'none: the engine does not serve the hosted shapes, so door checks count as not run'})`);
console.log(`${'#'.padStart(2)}  ${'demonstration'.padEnd(Math.min(w, 70))}  ${demos.targets.map((t) => t.padEnd(46)).join('')}`);
for (const r of demoRows) {
  console.log(`${String(r.id).padStart(2)}  ${r.title.slice(0, 70).padEnd(Math.min(w, 70))}  ${demos.targets.map((t) => r[t].padEnd(46)).join('')}`);
  for (const n of r.notes) console.log(`    ${n}`);
  if (a.verbose) for (const n of r.notCovered) console.log(`    not covered: ${n}`);
}

if (a.json) {
  const lines = records.map((r) => JSON.stringify(r));
  for (const r of demoRows) lines.push(JSON.stringify({ type: 'demonstration', ...r }));
  lines.push(JSON.stringify({ type: 'summary', target, engine, mcp, sophia: sophia || null, at: new Date().toISOString(), timings: Object.fromEntries(timings), wallMs, jobs, red: records.filter(isRed).length, harnessErrors: records.filter((r) => r.result === 'error').length, total: records.length }));
  fs.writeFileSync(a.json, lines.join('\n') + '\n');
}
if (!a.keep) fs.rmSync(root, { recursive: true, force: true });
else console.log(`kept ${root}`);
// --allow-known-red: a FAIL on a check labelled with a known defect does not fail the run;
// a harness ERROR, or a FAIL on an unlabelled check, always does.
const knownRed = records.filter((r) => r.result === 'fail' && r.known);
// Known-defect labels, told apart: still-open red, red on a label whose fix
// is newer than the tools under test, and an open label that did not fire.
const byLabel = (rs) => Object.entries(rs.reduce((m, r) => ((m[r.known] = (m[r.known] || 0) + 1), m), {})).map(([l, n]) => `${l} x${n}`).join(', ');
const openRed = knownRed.filter((r) => r.knownStatus === 'open');
const fixedRed = knownRed.filter((r) => r.knownStatus === 'fixed');
const unexpected = records.filter((r) => r.result === 'pass' && r.knownStatus === 'open');
const unregistered = records.filter((r) => r.knownStatus === 'unregistered');
console.log(`\nknown-defect labels: open and red: ${openRed.length ? byLabel(openRed) : 'none'}`);
if (fixedRed.length) console.log(`  red on labels already fixed (the tools under test are older than: ${[...new Set(fixedRed.map((r) => known[r.known].fixedIn))].join('; ')}): ${byLabel(fixedRed)}`);
console.log(`  unexpected passes (open label, check passed): ${unexpected.length ? unexpected.map((r) => `${r.suite}/${r.check} [${r.known}]`).join(', ') : 'none'}`);
if (unregistered.length) console.log(`  labels not in known.json: ${byLabel(unregistered)}`);
const allowed = (r) => (allowKnownRed && r.known) || (allowOpenRed && r.knownStatus === 'open');
const blocking = records.filter((r) => r.result === 'error' || (r.result === 'fail' && !allowed(r)));
if (allowKnownRed || allowOpenRed) {
  const mode = allowKnownRed ? '--allow-known-red (any labelled red)' : '--allow-open-red (only open labels; red on a fixed label blocks)';
  console.log(`\n${mode}: ${records.filter((r) => r.result === 'fail' && allowed(r)).length} red allowed; ${blocking.length} blocking (${blocking.filter((r) => r.result === 'error').length} harness error)`);
  for (const r of blocking) console.log(`  blocking: ${r.suite}/${r.check} ${r.result.toUpperCase()}${r.known ? ` [${r.known} ${r.knownStatus}]` : ''}`);
}
process.exit(blocking.length ? 1 : 0);
