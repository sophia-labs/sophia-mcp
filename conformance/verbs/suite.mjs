// The verbs suite: small checks for the `sophia` verbs no other suite proves:
// open, logs, door ls / use / rm, graph info, mcp home, commands, skill.
//
//   node conformance/verbs/suite.mjs --sophia <sophia> --engine <gardend>
//
// One temporary HOME, an engine started by `sophia up`, and the engine's own
// address used as a door. `xdg-open`, `sensible-browser`, `x-www-browser` and
// $BROWSER are recorders on PATH: a launched browser leaves a mark.
import fs from 'node:fs';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { pathToFileURL } from 'node:url';
import { toolEnv } from '../lib/engine.mjs';
import { makeRoot, readJson, reap, run } from '../lib/proc.mjs';
import { StdioClient } from '../lib/mcp-stdio.mjs';
import { Suite, ensure, parseArgs, printMatrix, skip } from '../lib/runner.mjs';

const parse = (s) => { try { return JSON.parse(s); } catch {} for (const l of String(s).trim().split('\n').reverse()) { try { return JSON.parse(l); } catch {} } return undefined; };
const said = (r) => `exit ${r.code ?? r.signal}; ${(r.stderr || r.stdout || '').trim().split('\n').slice(-1)[0]?.slice(0, 160) || 'no output'}`;
const stdin = (bin, args, input, opts) => new Promise((resolve) => {
  const c = spawn(bin, args, { env: opts.env, cwd: opts.cwd, stdio: ['pipe', 'pipe', 'pipe'] });
  let stdout = '', stderr = '';
  c.stdout.on('data', (d) => { stdout += d; }); c.stderr.on('data', (d) => { stderr += d; });
  c.on('close', (code) => resolve({ code, stdout, stderr })); c.stdin.on('error', () => {}); c.stdin.end(input);
});

export async function runVerbs(ctx) {
  const suite = new Suite('verbs', { tags: ['local'] });
  if (!ctx.sophia || !ctx.engine) { await suite.scenario('verbs', (t) => t.skip('verbs-suite', {}, 'needs --sophia and --engine')); return suite; }
  const ownRoot = !ctx.root;
  const root = ctx.root || makeRoot('sophia-verbs-');
  const home = path.join(root, 'home'); fs.mkdirSync(home, { recursive: true });
  const env = toolEnv(root, home, ctx.engine);
  // Browser recorders: any launch writes a line to `launched`.
  const marks = path.join(root, 'launched');
  const binDir = env.PATH.split(':')[0];
  for (const b of ['xdg-open', 'sensible-browser', 'x-www-browser', 'browser-recorder']) {
    fs.writeFileSync(path.join(binDir, b), `#!/bin/sh\necho "${b} $*" >> "${marks}"\n`, { mode: 0o755 });
  }
  env.BROWSER = path.join(binDir, 'browser-recorder');
  delete env.DISPLAY; delete env.WAYLAND_DISPLAY;
  const go = (args, timeoutMs = 60000) => run(ctx.sophia, args, { env, cwd: root, timeoutMs });
  const launched = () => (fs.existsSync(marks) ? fs.readFileSync(marks, 'utf8').trim() : '');
  const man = parse((await go(['commands', '--json'])).stdout);
  const verbs = (man?.commands || []).map((c) => c.path.join(' '));
  const has = (v) => verbs.includes(v);
  const lacks = (v) => `this sophia has no \`${v}\` verb (not in \`sophia commands --json\`)`;

  await suite.scenario('verbs', async (t) => {
    await t.check('open-prints-the-link-and-launches-nothing-when-not-a-terminal', {}, async () => {
      if (!has('open')) skip(lacks('open'));
      const r = await go(['open', '--json']);
      const j = parse(r.stdout);
      ensure(r.code === 0 && j?.url, `sophia open --json: ${said(r)}`);
      ensure(!String(j.url).includes('#key='), 'the link carries the key into a pipe');
      ensure(!launched(), `a browser was launched: ${launched()}`);
      return `url ${String(j.url).replace(/:\d+/, ':<port>')}, keyWithheld ${j.keyWithheld}`;
    });
    await t.check('open-show-key-prints-the-key-and-still-launches-nothing', {}, async () => {
      if (!has('open')) skip(lacks('open'));
      const r = await go(['open', '--json', '--show-key']);
      const j = parse(r.stdout);
      ensure(r.code === 0 && String(j?.url).includes('#key='), `sophia open --show-key: ${said(r)}`);
      ensure(!launched(), `a browser was launched: ${launched()}`);
    });
    const homeJ = parse((await go(['home', '--json'])).stdout);
    const key = homeJ && readJson(path.join(homeJ.home, 'selfhost-key.json'))?.key;
    const record = homeJ && readJson(path.join(homeJ.home, 'loopback.json'));
    const base = record && `http://127.0.0.1:${record.port}`;

    await t.check('logs-tail-without-the-key', {}, async () => {
      if (!has('logs')) skip(lacks('logs'));
      const r = await go(['logs', '--json', '-n', '30']);
      ensure(r.code === 0 && parse(r.stdout), `sophia logs --json: ${said(r)}`);
      ensure(key && !r.stdout.includes(key) && !r.stderr.includes(key), 'the engine key appears in the logs output');
      const lines = parse(r.stdout).lines ?? parse(r.stdout).log;
      return `${Array.isArray(lines) ? lines.length : '?'} lines, no key`;
    });

    const doorLs = async () => parse((await go(['door', 'ls', '--json'])).stdout);
    const nameOf = (d) => d.name ?? d.door;
    const defaults = (ls) => (ls?.doors || []).filter((d) => d.default === true).map(nameOf);
    const isDefault = (ls, name) => Boolean(ls) && ls.default === name && defaults(ls).length === 1 && defaults(ls)[0] === name;
    await t.check('door-ls-lists-local-as-default', {}, async () => {
      if (!has('door ls')) skip(lacks('door ls'));
      const ls = await doorLs();
      ensure(ls, 'door ls --json printed no JSON');
      ensure((ls.doors || []).some((d) => nameOf(d) === 'local'), `no local door: ${JSON.stringify(ls).slice(0, 140)}`);
      ensure(isDefault(ls, 'local'), `local is not the one default: ${JSON.stringify(ls).slice(0, 160)}`);
    });
    await t.check('door-use-moves-the-default-marker', {}, async () => {
      if (!has('door use')) skip(lacks('door use'));
      ensure(base, 'cannot judge: no engine address');
      const add = await go(['door', 'add', 'here', base, '--json']);
      ensure(add.code === 0, `door add: ${said(add)}`);
      const use = await go(['door', 'use', 'here', '--json']);
      ensure(use.code === 0, `door use here: ${said(use)}`);
      const ls = await doorLs();
      ensure(isDefault(ls, 'here'), `after door use here: ${JSON.stringify(ls).slice(0, 200)}`);
      const back = await go(['door', 'use', 'local', '--json']);
      ensure(back.code === 0 && isDefault(await doorLs(), 'local'), `door use local: ${said(back)}`);
    });
    await t.check('door-use-unknown-name-exits-1-and-changes-nothing', {}, async () => {
      if (!has('door use')) skip(lacks('door use'));
      const before = JSON.stringify(await doorLs());
      const r = await go(['door', 'use', 'conformance-no-such-door', '--json']);
      ensure(r.code === 1, `door use <unknown>: ${said(r)} (expected exit 1)`);
      ensure(JSON.stringify(await doorLs()) === before, 'door ls changed');
    });
    await t.check('graph-info-local-and-through-the-door', { known: 'D4' }, async () => {
      if (!has('graph info')) skip(lacks('graph info'));
      const g = await go(['graph', 'new', 'verbs-info', '--json']);
      ensure(g.code === 0, `graph new (local): ${said(g)}`);
      const fields = (j) => ['owner', 'role', 'state', 'title'].filter((k) => j?.graph?.[k] === undefined && j?.[k] === undefined);
      const li = await go(['graph', 'info', 'verbs-info', '--json']);
      const lj = parse(li.stdout);
      ensure(li.code === 0 && lj, `graph info (local): ${said(li)}`);
      ensure(!fields(lj).length, `local graph info lacks ${fields(lj)}`);
      const login = await stdin(ctx.sophia, ['login', 'here', '--json'], `${key}\n`, { env, cwd: root });
      ensure(login.code === 0, `login here: ${said(login)}`);
      const di = await go(['graph', 'info', 'verbs-info', '--door', 'here', '--json']);
      const dj = parse(di.stdout);
      ensure(di.code === 0 && dj, `graph info --door here: ${said(di)}`);
      ensure(!fields(dj).length, `door graph info lacks ${fields(dj)}`);
      ensure(/\/o\/[^/]+\/g\/verbs-info\/mcp$/.test(String(dj.address || '')), `the door answer does not name /o/<owner>/g/verbs-info/mcp: ${dj.address}`);
      const missing = await go(['graph', 'info', 'no-such-graph-here', '--door', 'here', '--json']);
      ensure(missing.code === 1, `graph info on a missing graph exits ${missing.code} (expected 1)`);
      return `owner, role, state, title local and through the door; address ${String(dj.address).replace(/:\d+/, ':<port>')}; a missing graph exits 1`;
    });
    // chat and ride dispatch to `vehicle` (beside sophia, else on PATH).
    for (const verb of ['chat', 'ride']) {
      await t.check(`${verb}-without-vehicle-exits-3-with-one-line`, {}, async () => {
        if (!has(verb)) skip(lacks(verb));
        if (fs.existsSync(path.join(path.dirname(ctx.sophia), 'vehicle'))) skip('a vehicle sits beside sophia');
        const bare = { ...env, PATH: env.PATH.split(':').filter((d) => !fs.existsSync(path.join(d, 'vehicle'))).join(':') };
        const r = await run(ctx.sophia, [verb, '--door', 'here', '--graph', 'verbs-info', 'sessions'], { env: bare, cwd: root, timeoutMs: 30000 });
        const lines = r.stderr.trim().split('\n').filter(Boolean);
        ensure(r.code === 3 && lines.length === 1, `sophia ${verb} with no vehicle: exit ${r.code}, stderr ${lines.length} lines: ${lines[0]?.slice(0, 120)}`);
        return lines[0].slice(0, 120);
      });
    }
    const stand = path.join(root, 'stand-in'); fs.mkdirSync(stand, { recursive: true });
    fs.writeFileSync(path.join(stand, 'vehicle'), `#!/bin/sh\nnode -e 'console.log(JSON.stringify({argv: process.argv.slice(1), door: process.env.SOPHIA_DOOR ?? null, token: process.env.SOPHIA_TOKEN ?? null, home: process.env.SOPHIA_HOME ?? null, vehicleGardend: process.env.VEHICLE_GARDEND ?? null}))' -- "$@"\nexit 7\n`, { mode: 0o755 });
    const withV = { ...env, PATH: `${stand}:${env.PATH}`, VEHICLE_GARDEND: 'http://should-be-removed' };
    const goV = (args) => run(ctx.sophia, args, { env: withV, cwd: root, timeoutMs: 30000 });
    const owner = parse((await run(ctx.sophia, ['graph', 'info', 'verbs-info', '--door', 'here', '--json'], { env, cwd: root })).stdout)?.owner;
    // A door logged in with a minted member token, beside `here` (the owner key).
    const minted = parse((await run(ctx.engine, ['token', 'create', '--label', 'verbs-vehicle', '--grant', 'member', '--json'], { env, cwd: root })).stdout)?.token
      || parse((await go(['token', 'new', '--label', 'verbs-vehicle', '--role', 'editor', '--json'])).stdout)?.token; // an engine without --grant
    const there = minted && (await go(['door', 'add', 'there', base, '--json'])).code === 0
      && (await stdin(ctx.sophia, ['login', 'there', '--json'], `${minted}\n`, { env, cwd: root })).code === 0;
    // vehicle.rs: the bound address <base>/o/<owner>/g/<graph> for a door that speaks the grammar (answers
    // /me/capabilities), else the door's base.
    const grammar = await fetch(`${base}/me/capabilities`, { headers: { authorization: `Bearer ${key}` } }).then((r) => r.ok).catch(() => false);
    const bound = grammar ? `${base}/o/${owner}/g/verbs-info` : base;
    await t.check('chat-dispatches-to-vehicle-bound-to-door-and-graph', {}, async () => {
      if (!has('chat')) skip(lacks('chat'));
      ensure(there, 'could not mint a member token and log a second door in with it');
      const r = await goV(['chat', '--door', 'there', '--graph', 'verbs-info', 'sessions', '--json']);
      const j = parse(r.stdout);
      ensure(j, `the stand-in printed nothing: ${said(r)}`);
      ensure(JSON.stringify(j.argv) === JSON.stringify(['sessions', '--json', '--graph', 'verbs-info']), `vehicle got ${JSON.stringify(j.argv)}`);
      ensure((!grammar || owner) && decodeURIComponent(String(j.door)) === bound, `SOPHIA_DOOR ${j.door}, expected ${bound}`);
      ensure(j.token === minted, `SOPHIA_TOKEN is ${j.token ? 'another value' : 'unset'}, not the door's token`);
      ensure(j.vehicleGardend === null, `VEHICLE_GARDEND left in the child: ${j.vehicleGardend}`);
      ensure(r.code === 7, `the child's exit code 7 came back as ${r.code}`);
      return `vehicle ${j.argv.join(' ')}; SOPHIA_DOOR ${grammar ? '<base>/o/<owner>/g/verbs-info' : "the door's base (this engine does not speak the grammar)"}; SOPHIA_TOKEN the door's; exit 7 passed through`;
    });
    await t.check('chat-on-the-owner-key-door-passes-the-home-not-the-key', {}, async () => {
      if (!has('chat')) skip(lacks('chat'));
      const r = await goV(['chat', '--door', 'here', '--graph', 'verbs-info', 'sessions']);
      const j = parse(r.stdout);
      ensure(j, `the stand-in printed nothing: ${said(r)}`);
      ensure(j.token === null && j.home, `SOPHIA_TOKEN ${j.token ? 'set' : 'unset'}, SOPHIA_HOME ${j.home}`);
      ensure(decodeURIComponent(String(j.door)) === bound && r.code === 7, `SOPHIA_DOOR ${j.door}, exit ${r.code}`);
      return 'SOPHIA_HOME set, SOPHIA_TOKEN unset (vehicle reads the owner key itself)';
    });
    await t.check('ride-dispatches-to-vehicle-ride-bound-to-door-and-graph', {}, async () => {
      if (!has('ride')) skip(lacks('ride'));
      ensure(there, 'could not mint a member token and log a second door in with it');
      const r = await goV(['ride', '--door', 'there', '--graph', 'verbs-info']);
      const j = parse(r.stdout);
      ensure(j && j.argv[0] === 'ride', `vehicle got ${JSON.stringify(j?.argv)} (${said(r)})`);
      ensure((!grammar || owner) && decodeURIComponent(String(j.door)) === bound && j.token === minted, `SOPHIA_DOOR ${j.door}, token ${j.token ? 'set' : 'unset'}`);
      ensure(r.code === 7, `the child's exit code 7 came back as ${r.code}`);
      return `vehicle ${j.argv.join(' ')}; exit 7 passed through`;
    });
    await t.check('doctor-json-reports-vehicle', {}, async () => {
      const r = parse((await run(ctx.sophia, ['doctor', '--json'], { env: withV, cwd: root })).stdout);
      ensure(r && 'vehicle' in r, `doctor --json has no .vehicle: keys ${Object.keys(r || {})}`);
      return `.vehicle ${JSON.stringify(r.vehicle).slice(0, 100)}`;
    });
    await t.check('door-ls-shows-url-and-token-state-never-the-token', {}, async () => {
      if (!has('door ls')) skip(lacks('door ls'));
      const r = await go(['door', 'ls', '--json']); const t2 = await go(['door', 'ls']);
      const ls = parse(r.stdout);
      const here = (ls?.doors || []).find((d) => nameOf(d) === 'here');
      ensure(here, 'cannot judge: door here is not listed');
      ensure(here.url === base && here.loggedIn === true, `door here: url ${here.url}, loggedIn ${here.loggedIn}`);
      ensure([key, minted].filter(Boolean).every((v) => !r.stdout.includes(v) && !t2.stdout.includes(v)), 'door ls printed a stored token');
    });
    await t.check('door-rm-forgets-the-door-and-its-token', {}, async () => {
      if (!has('door rm')) skip(lacks('door rm'));
      const cred = path.join(home, '.config', 'sophia', 'credentials', 'here.token');
      ensure(fs.existsSync(cred), 'cannot judge: no stored token for door here (login did not store a file)');
      const use = await go(['door', 'use', 'here', '--json']);
      ensure(use.code === 0, `door use here before rm: ${said(use)}`);
      const rm = await go(['door', 'rm', 'here', '--json']);
      ensure(rm.code === 0, `door rm here: ${said(rm)}`);
      ensure(!fs.existsSync(cred), 'the token file is still there');
      const ls = await doorLs();
      ensure(!(ls?.doors || []).some((d) => nameOf(d) === 'here'), 'door ls still lists here');
      ensure(isDefault(ls, 'local'), `the removed door was the default; now: ${JSON.stringify(ls).slice(0, 160)}`);
      const rl = await go(['door', 'rm', 'local', '--json']);
      ensure(rl.code !== 0 && (await doorLs())?.doors?.some((d) => nameOf(d) === 'local'), `door rm local: ${said(rl)} (expected a refusal)`);
      return `default fell back to local; door rm local exits ${rl.code}`;
    });
    await t.check('sophia-mcp-verb-answers-as-sophia-mcp-does', {}, async () => {
      if (!ctx.mcp) skip('no --mcp given: needs the sophia-mcp binary to compare with');
      const canon = (x) => JSON.stringify(x, (k, v) => (v && typeof v === 'object' && !Array.isArray(v) ? Object.fromEntries(Object.keys(v).sort().map((key) => [key, v[key]])) : v));
      const exchange = async (bin, args, log) => {
        const c = new StdioClient(bin, args, { env, log: path.join(root, log), cwd: root }).start();
        try {
          await c.initialize(30000);
          const tl = await c.request('tools/list', {}, 30000);
          const lg = await c.callTool('list_graphs', {}, 30000);
          return { tools: (tl.result?.tools || []).map((x) => ({ name: x.name, inputSchema: x.inputSchema })).sort((p, q) => p.name.localeCompare(q.name)), answer: lg.payload };
        } finally { await c.close('eof'); }
      };
      const verb = await exchange(ctx.sophia, ['mcp'], 'sophia-mcp-verb.log');
      const bin = await exchange(ctx.mcp, [], 'sophia-mcp-binary.log');
      ensure(verb.tools.length && canon(verb.tools) === canon(bin.tools), `tools/list differs: sophia mcp ${verb.tools.length} tools, sophia-mcp ${bin.tools.length}`);
      ensure(canon(verb.answer) === canon(bin.answer), `list_graphs differs: ${canon(verb.answer).slice(0, 80)} vs ${canon(bin.answer).slice(0, 80)}`);
      return `${verb.tools.length} tools and the list_graphs answer identical`;
    });
    await t.check('mcp-home-agrees-with-home', {}, async () => {
      if (!has('mcp home')) skip(lacks('mcp home'));
      const m = parse((await go(['mcp', 'home', '--json'])).stdout);
      ensure(m && homeJ && m.home === homeJ.home && m.rule === homeJ.rule, `sophia mcp home: ${JSON.stringify(m)}; sophia home: ${JSON.stringify(homeJ)}`);
      return `${m.rule}`;
    });
    await t.check('commands-text-names-every-manifest-verb', {}, async () => {
      if (!has('commands')) skip(lacks('commands'));
      const r = await go(['commands']);
      const missing = verbs.filter((v) => !r.stdout.includes(v));
      ensure(r.code === 0 && !missing.length, `sophia commands (text) lacks: ${missing.join(', ')}`);
      return `${verbs.length} verbs`;
    });
    await t.check('skill-writes-skill-md-naming-every-verb', {}, async () => {
      if (!has('skill')) skip(lacks('skill'));
      const out = path.join(root, 'skill');
      const r = await go(['skill', '--out', out, '--json']);
      const f = path.join(out, 'SKILL.md');
      ensure(r.code === 0 && fs.existsSync(f), `sophia skill --out: ${said(r)}`);
      const text = fs.readFileSync(f, 'utf8');
      const missing = verbs.filter((v) => !text.includes(`sophia ${v}`) && !text.includes(v));
      ensure(!missing.length, `SKILL.md does not name: ${missing.join(', ')}`);
      ensure(/^---\n[\s\S]*?name:/.test(text), 'SKILL.md has no front matter with a name');
      return `${text.length} bytes, ${verbs.length} verbs named`;
    });
    await go(['down', '--json'], 30000);
  });
  await reap(root);
  if (ownRoot && !ctx.keep) fs.rmSync(root, { recursive: true, force: true });
  return suite;
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  const a = parseArgs(process.argv.slice(2));
  const s = await runVerbs({ engine: a.engine && path.resolve(a.engine), sophia: a.sophia && path.resolve(a.sophia), mcp: a.mcp && path.resolve(a.mcp), keep: a.keep });
  printMatrix(s.sorted());
  process.exit(s.sorted().some((r) => r.result === 'fail' || r.result === 'error') ? 1 : 0);
}
