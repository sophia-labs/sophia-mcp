// The chat suite: local chat end to end, as Grapevine's own script runs it. The engine under test supervises
// a Tuwunel homeserver (matrix), Grapevine and Sophia Compute; the owner's Matrix client mentions the Agent.
//
//   node conformance/chat/suite.mjs --engine <gardend> --tuwunel <tuwunel> --grapevine <checkout> --python <python> [--engine-archive-dir <release>]
//
// Nothing is reimplemented here: chat/shim.py loads the checkout's scripts/local_chat_run.py and calls its
// run() the way the checkout's tests do (Compute from the release archive, Compute's mock model `mock:done`,
// no key, no network), then prints what the run saw. Everything listens on 127.0.0.1 only; nothing is
// downloaded. Without all of the inputs the suite is one skip that names what is missing.
import fs from 'node:fs';
import path from 'node:path';
import { pathToFileURL, fileURLToPath } from 'node:url';
import crypto from 'node:crypto';
import { spawn } from 'node:child_process';
import { toolEnv } from '../lib/engine.mjs';
import { freePort, makeRoot, procsUnder, readJson, reap, run, sleep } from '../lib/proc.mjs';
import { Suite, ensure, parseArgs, printMatrix, skip } from '../lib/runner.mjs';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const REPO = path.resolve(HERE, '..', '..');
const AGENT = '@_grapevine_sophia:sophia.localhost';
const MOCK_MODEL = 'mock:done', MOCK_OUTPUT = 'Mock sandbox validation completed.';

export async function runChat(ctx) {
  const suite = new Suite('chat', { tags: ['local'] });
  const compute = ctx.archiveDir && path.join(ctx.archiveDir, 'services', 'choreograph');
  const script = ctx.grapevine && path.join(ctx.grapevine, 'scripts', 'local_chat_run.py');
  const why = !ctx.engine ? 'needs --engine'
    : !ctx.tuwunel || !fs.existsSync(ctx.tuwunel) ? 'no --tuwunel <homeserver binary> given'
      : !script || !fs.existsSync(script) ? 'no --grapevine <checkout> with scripts/local_chat_run.py given'
        : !ctx.python || !fs.existsSync(ctx.python) ? "no --python given (an interpreter that imports the checkout's grapevine package, e.g. its .venv/bin/python)"
          : !compute || !fs.existsSync(path.join(compute, 'service.json')) ? 'no Compute: give --engine-archive-dir with services/choreograph'
            : '';
  if (why) await suite.scenario('chat', (t) => t.skip('chat-suite', {}, why));
  else await suite.scenario('chat', async (t) => {
    const r = await run(ctx.python, ['-I', path.join(HERE, 'shim.py'), '--grapevine', ctx.grapevine, '--gardend', ctx.engine, '--tuwunel', ctx.tuwunel, '--compute', compute, '--agent-model', MOCK_MODEL], { cwd: '/tmp', timeoutMs: 600000 });
    const line = r.stdout.split('\n').find((l) => /^(SEEN|FAILED) /.test(l)) ?? '';
    let seen; try { seen = JSON.parse(line.replace(/^(SEEN|FAILED) /, '')); } catch {}
    const steps = r.stderr.trim().split('\n');
    if (!line.startsWith('SEEN')) {
      const msg = `Grapevine's local_chat_run.py did not finish: ${seen?.error ?? `exit ${r.code ?? r.signal}`}; its last step: ${steps.slice(-1)[0]?.slice(0, 200)}`;
      for (const n of ['chat-agent-replies-in-the-thread-from-its-own-user', 'chat-message-is-testimony-through-the-door', 'chat-without-consent-grapevine-does-not-start', 'chat-supervisor-restarts-matrix', 'chat-supervisor-restarts-grapevine', 'chat-supervisor-restarts-compute', 'chat-leaves-nothing-running']) await t.check(n, {}, () => ensure(false, msg));
      return;
    }
    await t.check('chat-agent-replies-in-the-thread-from-its-own-user', {}, () => {
      const rel = seen.reply?.content?.['m.relates_to'];
      ensure(seen.reply?.sender === AGENT, `the reply came from ${seen.reply?.sender}`);
      ensure(rel?.rel_type === 'm.thread' && rel.event_id === seen.asked, `the reply is not in the asked message's thread: ${JSON.stringify(rel)}`);
      ensure(seen.reply.content.body === MOCK_OUTPUT, `the reply reads ${JSON.stringify(seen.reply.content.body).slice(0, 100)}, not the mock model's output`);
      return `${AGENT} answered in the thread: "${MOCK_OUTPUT}" (Compute's mock model, through the published Operation)`;
    });
    await t.check('chat-message-is-testimony-through-the-door', {}, () => {
      ensure(seen.testimony_rows >= 1, `SPARQL through /o/<owner>/g/grapevine found ${seen.testimony_rows} source events for the message`);
      return `${seen.testimony_rows} source event in the graph's matrix source lane`;
    });
    await t.check('chat-without-consent-grapevine-does-not-start', {}, () => {
      const w = seen.without_consent;
      ensure(w?.state === 'stopped' && /--grant grapevine --graph grapevine/.test(w.said ?? ''), `without consent: ${JSON.stringify(w).slice(0, 200)}`);
      return String(w.said).slice(0, 160);
    });
    for (const [id, key] of [['matrix', 'matrix'], ['grapevine', 'grapevine'], ['compute', 'choreograph']]) {
      await t.check(`chat-supervisor-restarts-${id}`, {}, () => {
        const a = seen[`after_${key}_crash`];
        ensure(a && a.new_pid !== a.old_pid && a.restarts >= 1, `after SIGKILL of ${key}: ${JSON.stringify(a)}`);
        ensure(a.reply === MOCK_OUTPUT, `asked again after the ${key} crash, the Agent said ${JSON.stringify(a.reply).slice(0, 80)}`);
        return `killed pid ${a.old_pid}; restarted as ${a.new_pid} (restarts ${a.restarts}); the Agent answered again`;
      });
    }
    await t.check('chat-leaves-nothing-running', {}, () => {
      const ours = seen.workdir ? procsUnder(seen.workdir) : [];
      ensure(seen.engine_exit === 0, `the engine exited ${seen.engine_exit} on SIGTERM`);
      ensure(!seen.left_running.length && !seen.left_by_path.length && !ours.length, `left running: ${JSON.stringify([seen.left_running, seen.left_by_path, ours.map((p) => p.pid)])}`);
      return 'engine exit 0 on SIGTERM; none of the processes it ran is alive; nothing names the run\'s folder';
    });
  });
  await grapevineVerbs(ctx, suite, { compute, ready: !why });
  return suite;
}

/** Send stdin, collect both streams. */
const sh = (bin, args, { env, cwd, input, timeoutMs = 300000 }) => new Promise((resolve) => {
  const c = spawn(bin, args, { env, cwd, stdio: ['pipe', 'pipe', 'pipe'] });
  let stdout = '', stderr = ''; c.stdout.on('data', (d) => { stdout += d; }); c.stderr.on('data', (d) => { stderr += d; });
  const timer = setTimeout(() => c.kill('SIGKILL'), timeoutMs);
  c.on('close', (code) => { clearTimeout(timer); resolve({ code, stdout, stderr }); }); c.stdin.on('error', () => {}); c.stdin.end(input ?? '');
});
const parse = (x) => { try { return JSON.parse(x); } catch { return undefined; } };
const said = (r) => `exit ${r.code}; ${(r.stderr || r.stdout || '').trim().split('\n').slice(-1)[0]?.slice(0, 200)}`;
const tree = (d) => { const out = []; const walk = (x) => { for (const e of fs.readdirSync(x, { withFileTypes: true })) { const p = path.join(x, e.name); out.push(path.relative(d, p)); if (e.isDirectory()) walk(p); } }; if (fs.existsSync(d)) walk(d); return out.sort().join('\n'); };

/** `sophia grapevine setup | status | off`, driven as a person would, in throwaway homes. */
async function grapevineVerbs(ctx, suite, { compute, ready }) {
  const NAMES = ['grapevine-setup-asks-consent-before-anything', 'grapevine-setup-says-the-name-is-forever-before-the-first-start', 'grapevine-setup-answers-a-mention-in-the-thread',
    'grapevine-setup-checks-the-model-key-by-name-only', 'grapevine-setup-never-prints-the-password', 'grapevine-status-shows-services-room-and-reply',
    'grapevine-off-stops-all-and-leaves-nothing-running', 'grapevine-under-a-long-home-path', 'grapevine-setup-without-compute-says-the-reply',
    'grapevine-settings-on-disk-unchanged-by-the-service-calls'];
  const root = makeRoot('sophia-gv-');
  try {
    const lay = (dir, withCompute) => {
      const services = path.join(dir, 'services');
      if (withCompute === null) { fs.mkdirSync(services, { recursive: true }); return services; } // not installed
      for (const id of ['matrix', 'grapevine']) {
        fs.mkdirSync(path.join(services, id, 'bin'), { recursive: true });
        fs.copyFileSync(path.join(ctx.grapevine, 'services', id, 'service.json'), path.join(services, id, 'service.json'));
      }
      for (const f of [path.join(services, 'matrix', 'bin', 'grapevine'), path.join(services, 'grapevine', 'bin', 'grapevine')]) fs.writeFileSync(f, `#!/bin/sh\nexec "${ctx.python}" -m grapevine.cli "$@"\n`, { mode: 0o700 });
      fs.symlinkSync(ctx.tuwunel, path.join(services, 'matrix', 'bin', 'tuwunel'));
      if (withCompute) fs.symlinkSync(compute, path.join(services, 'choreograph'));
      return services;
    };
    const person = async (name, withCompute, long) => {
      const dir = path.join(root, name);
      // Deep enough that the chat socket's path would not fit inside the profile (a Unix socket path is short).
      const home = long ? path.join(dir, 'a-folder-name-long-enough-that-the-chat-socket-path-would-not-fit', 'inside-the-profile') : path.join(dir, 'home');
      fs.mkdirSync(home, { recursive: true });
      const env = toolEnv(dir, home, ctx.engine, { SOPHIA_MCP_NO_UPDATE_CHECK: '1', NO_COLOR: '1', SOPHIA_MCP_GARDEN_BIN: ctx.engine, GARDEN_SERVICES_DIR: lay(dir, withCompute), SOPHIA_MCP_LOCAL_PORT: String(await freePort()) });
      const outputs = [];
      const go = async (args, o = {}) => { const r = await sh(ctx.sophia, args, { env, cwd: dir, ...o }); outputs.push(r.stdout, r.stderr); return r; };
      return { dir, home, profile: path.join(home, 'sophia'), env, go, outputs };
    };

    // What the engine offers, as the CLI asks it: the control plane's service calls (gardend >= 50cd76d). Without
    // them `sophia grapevine` refuses before anything else, so the rows that drive it say why they cannot run.
    const CALLS = ['service_enable', 'service_disable', 'service_env_set', 'service_settings'];
    let lacks;
    if (ctx.engine && ctx.sophia) {
      const p = await person('probe', null, false);
      const up = await p.go(['up', '--json']);
      const rec = readJson(path.join(p.profile, 'loopback.json')), key = readJson(path.join(p.profile, 'selfhost-key.json'))?.key;
      const tl = rec ? await fetch(`http://127.0.0.1:${rec.port}/control/mcp`, { method: 'POST', headers: { authorization: `Bearer ${key}`, 'content-type': 'application/json', accept: 'application/json, text/event-stream' }, body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'tools/list', params: {} }) }).then((r) => r.text()).catch(() => '') : '';
      await p.go(['down', '--json']);
      if (!rec) throw new Error(`sophia up for the probe: ${said(up)}`);
      const missing = CALLS.filter((c) => !tl.includes(`"${c}"`));
      lacks = missing.length ? `this engine has no ${missing.join(', ')} on its control plane (it predates 50cd76d), so \`sophia grapevine\` refuses on it: see grapevine-on-an-engine-without-service-calls-says-too-old` : '';
    }

    // Not installed: no matrix and grapevine service folders. Needs only the engine and sophia.
    await suite.scenario('grapevine', async (t) => {
      await t.check('grapevine-on-an-engine-without-service-calls-says-too-old', {}, async () => {
        if (!ctx.engine || !ctx.sophia) skip('needs --engine and --sophia');
        if (!lacks) skip(`this engine offers ${CALLS.join(', ')}: see grapevine-not-installed-exits-3 and the setup rows`);
        // Installed, when the chat inputs are here; else the bare services folder (the refusal comes first either way).
        const p = await person('too-old', ready ? true : null, false);
        const before = tree(p.home);
        const rs = [];
        for (const v of [['setup', '--allow-grapevine'], ['status'], ['off']]) rs.push([v[0], await p.go(['grapevine', ...v])]);
        await p.go(['down', '--json']);
        const bad = rs.filter(([, r]) => r.code !== 1 || !/too old for `sophia grapevine`/.test(r.stdout + r.stderr));
        ensure(!bad.length, bad.map(([v, r]) => `grapevine ${v}: ${said(r)}`).join('; '));
        const added = tree(p.home).split('\n').filter((x) => x && !before.split('\n').includes(x));
        ensure(!added.some((x) => /^sophia\/services(\/|$)/.test(x)), `files placed: ${added.filter((x) => /services/.test(x)).slice(0, 4).join(', ')}`);
        return `setup, status and off: exit 1, "${(rs[0][1].stdout + rs[0][1].stderr).trim().split('\n').slice(-1)[0].replace(/^.*?this engine/, 'this engine').slice(0, 110)}"; no services settings placed`;
      });
      await t.check('grapevine-not-installed-exits-3', {}, async () => {
        if (!ctx.engine || !ctx.sophia) skip('needs --engine and --sophia');
        if (lacks) skip(lacks);
        const p = await person('not-installed', null, false);
        const before = tree(p.home);
        const rs = [];
        for (const v of [['setup', '--allow-grapevine'], ['status'], ['off']]) rs.push([v[0], await p.go(['grapevine', ...v])]);
        await p.go(['down', '--json']);
        const bad = rs.filter(([, r]) => r.code !== 3 || !/not installed/i.test(r.stdout + r.stderr));
        ensure(!bad.length, bad.map(([v, r]) => `grapevine ${v}: ${said(r)}`).join('; '));
        const after = tree(p.home).split('\n').filter((x) => x && !before.split('\n').includes(x) && !/loopback|selfhost-key|logs|\.lock|profile\.json|graphs$|^sophia$/.test(x));
        ensure(!after.some((x) => /services\//.test(x)), `files placed: ${after.filter((x) => /services/.test(x)).slice(0, 4).join(', ')}`);
        return `setup, status and off: exit 3, "${(rs[0][1].stdout + rs[0][1].stderr).trim().split('\n')[0].slice(0, 90)}"`;
      });
      if (!ready || !ctx.sophia || lacks) { for (const n of NAMES) await t.skip(n, {}, lacks || (ready ? 'needs --sophia' : 'needs --tuwunel, --grapevine, --python and the archive\'s Compute (see chat-suite)')); return; }

      // The person with Compute, under a long home path, with a dummy model key set by name.
      const p = await person('owner', true, true);
      const consent = await p.go(['grapevine', 'setup']);
      const untouched = !fs.existsSync(path.join(p.profile, 'services'));
      await t.check('grapevine-setup-asks-consent-before-anything', {}, () => {
        ensure(consent.code === 2 && untouched, `setup with no consent and no terminal: ${said(consent)}; services folder made: ${!untouched}`);
        return `exit 2: ${(consent.stdout + consent.stderr).trim().split('\n').find((l) => /\?/.test(l))?.slice(0, 120) ?? said(consent)}`;
      });
      const secret = `sk-proof-${crypto.randomUUID()}`;
      fs.mkdirSync(p.profile, { recursive: true });
      fs.writeFileSync(path.join(p.profile, 'services.env'), `OPENROUTER_API_KEY=${secret}\n`, { mode: 0o600 });
      const port = await freePort();
      const setup = await p.go(['grapevine', 'setup', '--allow-grapevine', '--client-port', String(port), '--model', 'mock:done']);
      const text = setup.stdout + setup.stderr;
      await t.check('grapevine-setup-says-the-name-is-forever-before-the-first-start', {}, () => {
        ensure(setup.code === 0, `setup --allow-grapevine: ${said(setup)}`);
        const i = text.search(/fixed forever/), j = text.search(/chat server.{0,40}(start|running)|started the chat server/i);
        ensure(i >= 0, 'setup never says the server name is fixed forever');
        ensure(j < 0 || i < j, 'it says the name is fixed forever only after the chat server started');
        return text.split('\n').find((l) => /fixed forever/.test(l)).trim().slice(0, 140);
      });
      const ask = setup.code === 0 ? await run(ctx.python, ['-I', path.join(REPO, 'scripts', 'matrix-ask.py'), p.profile, `http://127.0.0.1:${port}`, 'is the fence holding?'], { cwd: p.dir, timeoutMs: 240000 }) : { code: -1, stdout: '' };
      p.outputs.push(ask.stdout, ask.stderr || '');
      const asked = parse(ask.stdout.trim().split('\n').slice(-1)[0]);
      await t.check('grapevine-setup-answers-a-mention-in-the-thread', {}, () => {
        ensure(asked?.reply, `no reply in the thread from ${asked?.agent ?? 'the Agent'}: ${said(ask)}`);
        ensure(/^@_grapevine_sophia:/.test(asked.agent), `the reply came from ${asked.agent}`);
        ensure(asked.reply === MOCK_OUTPUT, `the reply reads ${JSON.stringify(asked.reply).slice(0, 100)} (the mock model says "${MOCK_OUTPUT}")`);
        return `${asked.agent} answered in the thread: "${asked.reply}"`;
      });
      // The settings the service calls leave on disk, as `gardend service ...` writes them.
      const settingsOf = () => { const d = path.join(p.profile, 'services'); const out = {};
        for (const f of ['matrix.autostart', 'grapevine.autostart', 'choreograph.autostart', 'grapevine.grant.json', 'matrix.env']) { const x = path.join(d, f); out[f] = fs.existsSync(x) ? { text: fs.readFileSync(x, 'utf8'), mode: (fs.statSync(x).mode & 0o777).toString(8) } : null; }
        return out; };
      const afterSetup = settingsOf();
      const st = await p.go(['grapevine', 'status']);
      const sj = await p.go(['grapevine', 'status', '--json']);
      const status = parse(sj.stdout);
      await t.check('grapevine-status-shows-services-room-and-reply', {}, () => {
        const states = Object.fromEntries((status?.services || []).map((x) => [x.service, x.state]));
        ensure(st.code === 0 && sj.code === 0, `status: ${said(st)} / ${said(sj)}`);
        ensure(['matrix', 'grapevine', 'choreograph'].every((id) => states[id] === 'running'), `services: ${JSON.stringify(states)}`);
        ensure(String(status.room ?? '').startsWith('!') && /_grapevine_sophia/.test(JSON.stringify(status)), `room ${status.room}; agent ${JSON.stringify(status.agent ?? status.mention)}`);
        ensure(status.localOnly === true && /127\.0\.0\.1 only, federation off/.test(st.stdout), `localOnly ${status.localOnly}; the text: ${st.stdout.trim().slice(0, 160)}`);
        ensure(status.modelBacked === true || /model-backed/.test(st.stdout), `whether replies are model-backed: ${JSON.stringify(status.modelBacked)}`);
        return `three services running; room ${status.room.slice(0, 12)}…; model-backed ${status.modelBacked}; "127.0.0.1 only, federation off"`;
      });
      const pw = readJson(path.join(p.profile, 'services', 'matrix', 'owner.json'))?.password;
      const off = await p.go(['grapevine', 'off']);
      await p.go(['down', '--json']);
      await sleep(1000);
      await t.check('grapevine-off-stops-all-and-leaves-nothing-running', {}, () => {
        const left = procsUnder(p.dir);
        ensure(off.code === 0, `off: ${said(off)}`);
        ensure(!fs.existsSync(path.join(p.profile, 'services', 'grapevine.grant.json')), 'the grant was not withdrawn');
        ensure(/stays on disk/i.test(off.stdout), `off does not list what stays on disk: ${off.stdout.trim().slice(0, 120)}`);
        ensure(!left.length, `still running: ${left.map((x) => `${x.pid} ${(x.cmd || []).join(' ').slice(0, 60)}`).join('; ')}`);
        return 'exit 0; the three services stopped, the grant withdrawn, what stays on disk listed; nothing running';
      });
      const afterOff = settingsOf();
      await t.check('grapevine-settings-on-disk-unchanged-by-the-service-calls', {}, () => {
        ensure(setup.code === 0 && off.code === 0, `cannot judge: setup ${said(setup)}; off ${said(off)}`);
        const bad = [];
        for (const id of ['matrix', 'grapevine', 'choreograph']) {
          if (afterSetup[`${id}.autostart`]?.text !== 'on\n') bad.push(`after setup ${id}.autostart ${JSON.stringify(afterSetup[`${id}.autostart`]?.text)}`);
          if (afterOff[`${id}.autostart`]?.text !== 'off\n') bad.push(`after off ${id}.autostart ${JSON.stringify(afterOff[`${id}.autostart`]?.text)}`);
        }
        const g = parse(afterSetup['grapevine.grant.json']?.text ?? '');
        if (g?.grant !== 'grapevine' || JSON.stringify(g?.graphs) !== '["grapevine"]') bad.push(`after setup grapevine.grant.json ${JSON.stringify(afterSetup['grapevine.grant.json']?.text)}`);
        if (!/^MATRIX_CLIENT_PORT=\d+$/m.test(afterSetup['matrix.env']?.text ?? '')) bad.push(`after setup matrix.env holds no MATRIX_CLIENT_PORT line`);
        if (afterOff['grapevine.grant.json']) bad.push('after off grapevine.grant.json is still there');
        const modes = [...Object.entries(afterSetup), ...Object.entries(afterOff)].filter(([, v]) => v && v.mode !== '600').map(([f, v]) => `${f} ${v.mode}`);
        if (modes.length) bad.push(`not mode 600: ${modes.join(', ')}`);
        ensure(!bad.length, bad.join('; '));
        return 'after setup: matrix, grapevine and choreograph .autostart "on", grapevine.grant.json {grapevine, [grapevine]}, matrix.env; after off: the three "off" and no grant file; every one mode 600';
      });
      await t.check('grapevine-setup-checks-the-model-key-by-name-only', {}, () => {
        const hits = p.outputs.filter((o) => o.includes(secret)).length;
        ensure(status?.modelKeySet === true, `status .modelKeySet is ${JSON.stringify(status?.modelKeySet)} with OPENROUTER_API_KEY set`);
        ensure(!hits, `the key's value appears in ${hits} output(s)`);
        return `modelKeySet true; the value is in none of ${p.outputs.length / 2} commands' output`;
      });
      await t.check('grapevine-setup-never-prints-the-password', {}, () => {
        ensure(pw, 'setup: no owner.json password to look for');
        const hits = p.outputs.filter((o) => o.includes(pw)).length;
        ensure(!hits, `the owner's first password appears in ${hits} output(s)`);
        return `the password is in none of ${p.outputs.length / 2} commands' output`;
      });
      await t.check('grapevine-under-a-long-home-path', {}, () => {
        const bytes = Buffer.byteLength(path.join(p.profile, 'services', 'matrix'));
        ensure(bytes > 100, `setup: the matrix folder path is only ${bytes} bytes`);
        ensure(setup.code === 0 && asked?.reply, 'local chat did not work under the long home');
        return `the matrix folder path is ${bytes} bytes; setup, a reply and off all worked`;
      });

      // Without Compute: the setup says what the reply will be.
      const q = await person('no-compute', false, false);
      const s2 = await q.go(['grapevine', 'setup', '--allow-grapevine', '--client-port', String(await freePort())]);
      await q.go(['grapevine', 'off']); await q.go(['down', '--json']);
      await t.check('grapevine-setup-without-compute-says-the-reply', {}, () => {
        const out = s2.stdout + s2.stderr;
        ensure(s2.code === 0, `setup without Compute: ${said(s2)}`);
        ensure(/Compute.{0,80}not (installed|running)/.test(out) && /(answers each mention|can't answer right now)/.test(out), `it does not say what the reply will be: ${out.trim().slice(-240)}`);
        return out.split('\n').find((l) => /answers each mention|can't answer/.test(l))?.trim().slice(0, 160);
      });
    });
  } finally { await reap(root); fs.rmSync(root, { recursive: true, force: true }); }
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  const a = parseArgs(process.argv.slice(2));
  const t0 = Date.now();
  const r = (k) => a[k] && path.resolve(a[k]);
  const s = await runChat({ engine: r('engine'), sophia: r('sophia'), tuwunel: r('tuwunel'), grapevine: r('grapevine'), python: a.python && path.resolve(a.python), archiveDir: r('engine-archive-dir') });
  printMatrix(s.sorted());
  console.log(`chat suite wall-clock ${((Date.now() - t0) / 1000).toFixed(1)} s`);
  process.exit(s.sorted().some((x) => x.result === 'fail' || x.result === 'error') ? 1 : 0);
}
