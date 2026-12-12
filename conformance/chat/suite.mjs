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
    'grapevine-settings-on-disk-unchanged-by-the-service-calls', 'grapevine-setup-asks-run-records-consent-separately', 'grapevine-declining-withdraws-earlier-records-consent',
    'grapevine-run-records-declined-reply-still-arrives', 'grapevine-run-records-kept-with-consent', 'grapevine-run-records-declined-are-never-filed-later', 'grapevine-reads-no-file-of-the-chat-server',
    'grapevine-status-shows-the-homeserver-version', 'grapevine-status-says-whether-run-records-are-kept', 'grapevine-off-withdraws-run-records-consent',
    'grapevine-run-records-unavailable-on-engine-without-compute-grant', 'grapevine-without-the-status-route-says-too-old'];
  const root = makeRoot('sophia-gv-');
  try {
    // withCompute: true (the archive's Compute), 'other-grant' (the same, its manifest requesting the grapevine grant:
    // an engine then offers it no compute grant), false, or null (no chat services at all). tree: a Grapevine tree
    // other than the checkout, run with the checkout's interpreter and the tree's own src first.
    const lay = (dir, withCompute, tree = ctx.grapevine) => {
      const services = path.join(dir, 'services');
      if (withCompute === null) { fs.mkdirSync(services, { recursive: true }); return services; } // not installed
      for (const id of ['matrix', 'grapevine']) {
        fs.mkdirSync(path.join(services, id, 'bin'), { recursive: true });
        fs.copyFileSync(path.join(tree, 'services', id, 'service.json'), path.join(services, id, 'service.json'));
      }
      const pre = tree === ctx.grapevine ? '' : `PYTHONPATH="${path.join(tree, 'src')}" `;
      for (const f of [path.join(services, 'matrix', 'bin', 'grapevine'), path.join(services, 'grapevine', 'bin', 'grapevine')]) fs.writeFileSync(f, `#!/bin/sh\n${pre}exec "${ctx.python}" -m grapevine.cli "$@"\n`, { mode: 0o700 });
      fs.symlinkSync(ctx.tuwunel, path.join(services, 'matrix', 'bin', 'tuwunel'));
      if (withCompute === 'other-grant') {
        const c = path.join(services, 'choreograph'); fs.mkdirSync(c);
        for (const n of fs.readdirSync(compute)) if (n !== 'service.json') fs.symlinkSync(path.join(compute, n), path.join(c, n));
        fs.writeFileSync(path.join(c, 'service.json'), JSON.stringify({ ...JSON.parse(fs.readFileSync(path.join(compute, 'service.json'), 'utf8')), requestsGrant: 'grapevine' }, null, 2));
      } else if (withCompute) fs.symlinkSync(compute, path.join(services, 'choreograph'));
      return services;
    };
    const person = async (name, withCompute, long, tree) => {
      const dir = path.join(root, name);
      // Deep enough that the chat socket's path would not fit inside the profile (a Unix socket path is short).
      const home = long ? path.join(dir, 'a-folder-name-long-enough-that-the-chat-socket-path-would-not-fit', 'inside-the-profile') : path.join(dir, 'home');
      fs.mkdirSync(home, { recursive: true });
      const env = toolEnv(dir, home, ctx.engine, { SOPHIA_MCP_NO_UPDATE_CHECK: '1', NO_COLOR: '1', SOPHIA_MCP_GARDEN_BIN: ctx.engine, GARDEN_SERVICES_DIR: lay(dir, withCompute, tree), SOPHIA_MCP_LOCAL_PORT: String(await freePort()) });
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
      const SV = path.join(p.profile, 'services');
      const computeGrant = () => { const f = path.join(SV, 'choreograph.grant.json'); return fs.existsSync(f) ? parse(fs.readFileSync(f, 'utf8')) : null; };
      const statusJson = async () => parse((await p.go(['grapevine', 'status', '--json'])).stdout);
      const ask = async (q) => { const r = await run(ctx.python, ['-I', path.join(REPO, 'scripts', 'matrix-ask.py'), p.profile, `http://127.0.0.1:${port}`, q], { cwd: p.dir, timeoutMs: 240000 }); p.outputs.push(r.stdout, r.stderr || ''); return { r, j: parse(r.stdout.trim().split('\n').slice(-1)[0]) }; };
      const query = async (q) => parse((await p.go(['query', '--graph', 'grapevine', '--json', q])).stdout)?.results?.bindings?.map((b) => Object.fromEntries(Object.entries(b).map(([k, v]) => [k, v.value]))) ?? [];
      const count = async (cls) => Number(String((await query(`SELECT (COUNT(DISTINCT ?s) AS ?n) WHERE { GRAPH ?g { ?s a <${cls}> } }`))[0]?.n ?? '-1').replace(/^"?(\d+).*/, '$1'));
      const SESSION = 'http://mnemosyne.dev/agent#Session', RUN = 'http://mnemosyne.dev/workflow#Run';
      // A. Grapevine's consent alone: the run records' consent is its own question.
      const setup = await p.go(['grapevine', 'setup', '--allow-grapevine', '--client-port', String(port), '--model', 'mock:done']);
      const text = setup.stdout + setup.stderr;
      const offAtFirst = { grant: computeGrant(), status: await statusJson() };
      // A2. Keep run records, then A3 decline them: the decline withdraws the earlier consent.
      const keep1 = await p.go(['grapevine', 'setup', '--allow-grapevine', '--keep-run-records', '--model', 'mock:done']);
      const kept1 = computeGrant();
      const decline = await p.go(['grapevine', 'setup', '--allow-grapevine', '--no-run-records', '--model', 'mock:done']);
      const declined = { grant: computeGrant(), status: await statusJson() };
      // B. A model-backed reply while records are declined.
      const { r: ask1, j: asked } = setup.code === 0 ? await ask('is the fence holding?') : { r: { code: -1, stdout: '' } };
      await sleep(10000);
      const whileDeclined = { sessions: await count(SESSION), runs: await count(RUN) };
      // C. Consent again; a reply; its records.
      const keep2 = await p.go(['grapevine', 'setup', '--allow-grapevine', '--keep-run-records', '--model', 'mock:done']);
      const settingsOf = () => { const out = {};
        for (const f of ['matrix.autostart', 'grapevine.autostart', 'choreograph.autostart', 'grapevine.grant.json', 'choreograph.grant.json', 'matrix.env']) { const x = path.join(SV, f); out[f] = fs.existsSync(x) ? { text: fs.readFileSync(x, 'utf8'), mode: (fs.statSync(x).mode & 0o777).toString(8) } : null; }
        return out; };
      const afterSetup = settingsOf();
      const keptStatus = await statusJson();
      const askedAt = new Date(Date.now() - 1000).toISOString();
      const { j: asked2 } = await ask('and now?');
      const thatReply = () => query(`PREFIX wf: <http://mnemosyne.dev/workflow#> PREFIX agt: <http://mnemosyne.dev/agent#> PREFIX prov: <http://www.w3.org/ns/prov#> PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
        SELECT ?run ?session ?model ?turns WHERE {
          GRAPH ?g1 { ?run a wf:Run ; wf:workflowName "grapevine.respond" ; wf:status "completed" ; prov:startedAtTime ?t . FILTER(?t >= "${askedAt}"^^xsd:dateTime) }
          GRAPH ?g2 { ?r a agt:Run ; agt:realizedBy ?run ; agt:ofSession ?session . ?session a agt:Session ; agt:model ?model ; agt:turnCount ?turns } }`);
      let recs = [];
      for (let i = 0; i < 60 && !recs.length; i++) { recs = await thatReply(); if (!recs.length) await sleep(1000); }
      const sessionsAfter = await count(SESSION);
      const recordTexts = JSON.stringify(await query('SELECT ?o WHERE { GRAPH ?g { ?s a ?t . ?s ?p ?o . FILTER(?t IN (<http://mnemosyne.dev/agent#Session>, <http://mnemosyne.dev/agent#Run>, <http://mnemosyne.dev/agent#Turn>, <http://mnemosyne.dev/workflow#Run>)) } }'));
      // D. The verbs with the chat server's folder hidden: an empty tmpfs of decoys over services/matrix, in a mount
      // namespace of their own (the services run outside and see the real folder), as the CLI seat's
      // scripts/sophia-grapevine-session.sh does it.
      const M = path.join(SV, 'matrix');
      const realOwner = readJson(path.join(M, 'owner.json'))?.user_id, realRoom = readJson(path.join(M, 'provisioned.json'))?.room_id;
      const hidden = (args) => sh('unshare', ['-m', '--propagation', 'private', 'sh', '-c', `m="$1"; shift
        mount -t tmpfs -o mode=000 none "$m" || exit 97
        printf %s '{"user_id":"@decoy:not-this-server","password":"decoy"}' > "$m/owner.json"
        printf %s '{"room_id":"!decoy:not-this-server","space_id":"!decoy-space:not-this-server"}' > "$m/provisioned.json"
        chmod 000 "$m"/*.json
        exec "$@"`, 'hidden', M, ...args], { env: p.env, cwd: p.dir });
      const control = await hidden(['cat', path.join(M, 'owner.json')]);
      const hiddenStatus = await hidden([ctx.sophia, 'grapevine', 'status', '--json']);
      const hiddenSetup = await hidden([ctx.sophia, 'grapevine', 'setup', '--allow-grapevine']);
      p.outputs.push(hiddenStatus.stdout, hiddenStatus.stderr, hiddenSetup.stdout, hiddenSetup.stderr);
      // E. Status.
      const st = await p.go(['grapevine', 'status']);
      const sj = await p.go(['grapevine', 'status', '--json']);
      const status = parse(sj.stdout);

      await t.check('grapevine-setup-says-the-name-is-forever-before-the-first-start', {}, () => {
        ensure(setup.code === 0, `setup --allow-grapevine: ${said(setup)}`);
        const i = text.search(/fixed forever/), j = text.search(/chat server.{0,40}(start|running)|started the chat server/i);
        ensure(i >= 0, 'setup never says the server name is fixed forever');
        ensure(j < 0 || i < j, 'it says the name is fixed forever only after the chat server started');
        return text.split('\n').find((l) => /fixed forever/.test(l)).trim().slice(0, 140);
      });
      await t.check('grapevine-setup-answers-a-mention-in-the-thread', {}, () => {
        ensure(asked?.reply, `no reply in the thread from ${asked?.agent ?? 'the Agent'}: ${said(ask1)}`);
        ensure(/^@_grapevine_sophia:/.test(asked.agent), `the reply came from ${asked.agent}`);
        ensure(asked.reply === MOCK_OUTPUT, `the reply reads ${JSON.stringify(asked.reply).slice(0, 100)} (the mock model says "${MOCK_OUTPUT}")`);
        return `${asked.agent} answered in the thread: "${asked.reply}"`;
      });
      await t.check('grapevine-setup-asks-run-records-consent-separately', {}, () => {
        ensure(setup.code === 0, `setup --allow-grapevine: ${said(setup)}`);
        ensure(!offAtFirst.grant && offAtFirst.status?.runRecords?.state === 'off', `after setup with Grapevine's consent alone: compute grant ${JSON.stringify(offAtFirst.grant)}, run records ${JSON.stringify(offAtFirst.status?.runRecords)}`);
        ensure(/--keep-run-records/.test(text), `setup does not say how to keep run records: ${text.trim().slice(-200)}`);
        return `Grapevine's consent alone keeps no run records (state off, no compute grant); setup names --keep-run-records`;
      });
      await t.check('grapevine-declining-withdraws-earlier-records-consent', {}, () => {
        ensure(keep1.code === 0 && kept1?.grant === 'compute', `setup --keep-run-records: ${said(keep1)}; grant ${JSON.stringify(kept1)}`);
        ensure(decline.code === 0 && !declined.grant && declined.status?.runRecords?.state === 'off', `setup --no-run-records after a consent: ${said(decline)}; grant ${JSON.stringify(declined.grant)}, state ${declined.status?.runRecords?.state}`);
        return 'kept: choreograph.grant.json {compute, [grapevine]}; then --no-run-records: the file is gone, status says off';
      });
      await t.check('grapevine-run-records-declined-reply-still-arrives', {}, () => {
        ensure(asked?.reply === MOCK_OUTPUT, `the reply with run records declined: ${JSON.stringify(asked?.reply)} (${said(ask1)})`);
        ensure(whileDeclined.sessions === 0 && whileDeclined.runs === 0, `10 s after the reply: agt:Session ${whileDeclined.sessions}, wf:Run ${whileDeclined.runs}`);
        return `the model-backed reply arrived; 10 s later the graph holds no agt:Session and no wf:Run`;
      });
      await t.check('grapevine-run-records-kept-with-consent', {}, () => {
        ensure(keep2.code === 0 && asked2?.reply === MOCK_OUTPUT, `setup --keep-run-records: ${said(keep2)}; the reply ${JSON.stringify(asked2?.reply)}`);
        ensure(recs.length, 'no wf:Run of grapevine.respond, started after the question, realized by an agt:Run of an agt:Session, within 60 s');
        ensure(!/and now\?|Mock sandbox validation/.test(recordTexts), 'a run record holds the message or the reply text');
        return `that reply's run: ${String(recs[0].run).slice(0, 60)}…, its agt:Session (model ${recs[0].model}, ${String(recs[0].turns).replace(/\^\^.*/, '')} turns); no record holds the message or reply text`;
      });
      await t.check('grapevine-run-records-declined-are-never-filed-later', { known: 'declined-runs-filed-later' }, () => {
        ensure(recs.length, 'cannot judge: no records for the consented reply');
        ensure(sessionsAfter === 1, `NOT YET (Sophia Compute): ${sessionsAfter} agt:Session after one reply under consent; the run made while records were declined was filed once consent was given`);
        return 'one agt:Session after one consented reply: the run made while declined stays unrecorded';
      });
      await t.check('grapevine-reads-no-file-of-the-chat-server', {}, () => {
        if (control.code === 97 || /Operation not permitted|unshare failed/i.test(control.stderr)) skip(`unshare -m with a tmpfs mount is not permitted here: ${control.stderr.trim().slice(0, 100)}`);
        ensure(/@decoy:not-this-server/.test(control.stdout) || control.code !== 0 && /Permission denied/.test(control.stderr), `the control: inside the namespace owner.json reads ${control.stdout.slice(0, 80)} ${control.stderr.slice(0, 80)}`);
        const hs = parse(hiddenStatus.stdout);
        ensure(hiddenStatus.code === 0 && hs?.owner === realOwner && hs?.room === realRoom, `status with the folder hidden: ${said(hiddenStatus)}; owner ${hs?.owner} room ${hs?.room} (real ${realOwner} ${realRoom})`);
        ensure(hiddenSetup.code === 0 && hiddenSetup.stdout.includes(`Your chat user is ${realOwner}.`), `setup with the folder hidden: ${said(hiddenSetup)}`);
        ensure(!/decoy/.test(hiddenStatus.stdout + hiddenStatus.stderr + hiddenSetup.stdout + hiddenSetup.stderr), 'a verb read a decoy');
        return `with services/matrix an empty folder of decoys (root here reads the decoy): status and setup name the real owner ${realOwner} and room, from the engine`;
      });
      await t.check('grapevine-status-shows-services-room-and-reply', {}, () => {
        const states = Object.fromEntries((status?.services || []).map((x) => [x.service, x.state]));
        ensure(st.code === 0 && sj.code === 0, `status: ${said(st)} / ${said(sj)}`);
        ensure(['matrix', 'grapevine', 'choreograph'].every((id) => states[id] === 'running'), `services: ${JSON.stringify(states)}`);
        ensure(String(status.room ?? '').startsWith('!') && /_grapevine_sophia/.test(JSON.stringify(status)), `room ${status.room}; agent ${JSON.stringify(status.agent ?? status.mention)}`);
        ensure(status.localOnly === true && /127\.0\.0\.1 only, federation off/.test(st.stdout), `localOnly ${status.localOnly}; the text: ${st.stdout.trim().slice(0, 160)}`);
        ensure(status.modelBacked === true || /model-backed/.test(st.stdout), `whether replies are model-backed: ${JSON.stringify(status.modelBacked)}`);
        ensure(status.owner === realOwner && status.homeserver && status.runRecords?.state, `owner ${status.owner}, homeserver ${JSON.stringify(status.homeserver)}, run records ${JSON.stringify(status.runRecords)}`);
        return `three services running; room ${status.room.slice(0, 12)}…; owner ${status.owner}; model-backed ${status.modelBacked}; run records ${status.runRecords.state}; "127.0.0.1 only, federation off"`;
      });
      await t.check('grapevine-status-shows-the-homeserver-version', {}, () => {
        const line = st.stdout.split('\n').find((l) => /^chat server/.test(l)) ?? '';
        ensure(/^chat server +running +healthy \(tuwunel [0-9]/.test(line), `the chat server line: ${JSON.stringify(line)}`);
        return line.trim().replace(/\s+/g, ' ');
      });
      await t.check('grapevine-status-says-whether-run-records-are-kept', {}, () => {
        ensure(offAtFirst.status?.runRecords?.state === 'off' && keptStatus?.runRecords?.state === 'kept', `run records: before consent ${offAtFirst.status?.runRecords?.state}, after --keep-run-records ${keptStatus?.runRecords?.state}`);
        ensure(/^run records: /m.test(st.stdout), `the status text has no run records line: ${st.stdout.trim().slice(-160)}`);
        return `off before the consent, kept after; "${st.stdout.split('\n').find((l) => /^run records:/.test(l)).slice(0, 100)}"`;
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
      await t.check('grapevine-off-withdraws-run-records-consent', {}, () => {
        ensure(off.code === 0 && keptStatus?.runRecords?.state === 'kept', `cannot judge: off ${said(off)}; records before off ${keptStatus?.runRecords?.state}`);
        ensure(!computeGrant(), `after off choreograph.grant.json is ${JSON.stringify(computeGrant())}`);
        return `records were kept before; after off no choreograph.grant.json ("${off.stdout.split('\n')[0].slice(0, 100)}")`;
      });
      const afterOff = settingsOf();
      await t.check('grapevine-settings-on-disk-unchanged-by-the-service-calls', {}, () => {
        ensure(setup.code === 0 && off.code === 0, `cannot judge: setup ${said(setup)}; off ${said(off)}`);
        const bad = [];
        for (const id of ['matrix', 'grapevine', 'choreograph']) {
          if (afterSetup[`${id}.autostart`]?.text !== 'on\n') bad.push(`after setup ${id}.autostart ${JSON.stringify(afterSetup[`${id}.autostart`]?.text)}`);
          if (afterOff[`${id}.autostart`]?.text !== 'off\n') bad.push(`after off ${id}.autostart ${JSON.stringify(afterOff[`${id}.autostart`]?.text)}`);
        }
        const g = parse(afterSetup['grapevine.grant.json']?.text ?? ''), c = parse(afterSetup['choreograph.grant.json']?.text ?? '');
        if (g?.grant !== 'grapevine' || JSON.stringify(g?.graphs) !== '["grapevine"]') bad.push(`after setup grapevine.grant.json ${JSON.stringify(afterSetup['grapevine.grant.json']?.text)}`);
        if (c?.grant !== 'compute' || JSON.stringify(c?.graphs) !== '["grapevine"]') bad.push(`after setup with the run records' consent, choreograph.grant.json ${JSON.stringify(afterSetup['choreograph.grant.json']?.text)}`);
        if (!/^MATRIX_CLIENT_PORT=\d+$/m.test(afterSetup['matrix.env']?.text ?? '')) bad.push(`after setup matrix.env holds no MATRIX_CLIENT_PORT line`);
        if (afterOff['grapevine.grant.json'] || afterOff['choreograph.grant.json']) bad.push('after off a grant file is still there');
        const modes = [...Object.entries(afterSetup), ...Object.entries(afterOff)].filter(([, v]) => v && v.mode !== '600').map(([f, v]) => `${f} ${v.mode}`);
        if (modes.length) bad.push(`not mode 600: ${modes.join(', ')}`);
        ensure(!bad.length, bad.join('; '));
        return 'after setup with both consents: matrix, grapevine and choreograph .autostart "on", grapevine.grant.json {grapevine, [grapevine]}, choreograph.grant.json {compute, [grapevine]}, matrix.env; after off: the three "off" and no grant file; every one mode 600';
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

      // A Compute whose manifest requests another grant: an engine that offers it no `compute` grant.
      const o = await person('compute-other-grant', 'other-grant', false);
      const so = await o.go(['grapevine', 'setup', '--allow-grapevine', '--keep-run-records', '--client-port', String(await freePort())]);
      const oGrant = fs.existsSync(path.join(o.profile, 'services', 'choreograph.grant.json'));
      const oStatus = parse((await o.go(['grapevine', 'status', '--json'])).stdout);
      await o.go(['grapevine', 'off']); await o.go(['down', '--json']);
      await t.check('grapevine-run-records-unavailable-on-engine-without-compute-grant', {}, () => {
        ensure(so.code === 0, `setup --keep-run-records: ${said(so)}`);
        ensure(/this engine cannot keep them/.test(so.stdout + so.stderr) && !oGrant, `it does not say records cannot be kept (or left a compute grant ${oGrant}): ${(so.stdout + so.stderr).trim().slice(-200)}`);
        ensure(oStatus?.runRecords?.state !== 'kept', `status says ${JSON.stringify(oStatus?.runRecords)}`);
        return `exit 0, chat works: "${(so.stdout + so.stderr).split('\n').find((l) => /cannot keep them/.test(l))?.trim().slice(0, 120)}"; no compute grant`;
      });
      // An older Grapevine (the checkout's commit before its matrix status route): the CLI says it is too old.
      const oldTree = path.join(root, 'grapevine-old');
      const arch = await run('sh', ['-c', `mkdir -p "$2" && git -C "$1" archive d94ef45^ services src | tar -x -C "$2"`, 'x', ctx.grapevine, oldTree], { timeoutMs: 60000 });
      let tooOld;
      if (arch.code === 0) {
        const g = await person('grapevine-too-old', false, false, oldTree);
        tooOld = { setup: await g.go(['grapevine', 'setup', '--allow-grapevine', '--no-run-records', '--client-port', String(await freePort())]), status: await g.go(['grapevine', 'status']) };
        await g.go(['grapevine', 'off']); await g.go(['down', '--json']);
      }
      await t.check('grapevine-without-the-status-route-says-too-old', {}, () => {
        if (!tooOld) skip(`no older Grapevine tree: \`git archive d94ef45^\` in the checkout failed (${arch.stderr.trim().slice(0, 100)})`);
        const re = /this Grapevine is too old for `sophia grapevine (setup|status)`.*does not answer \/services\/matrix\/status/;
        ensure(tooOld.setup.code === 1 && re.test(tooOld.setup.stdout + tooOld.setup.stderr), `setup: ${said(tooOld.setup)}`);
        ensure(re.test(tooOld.status.stdout + tooOld.status.stderr), `status: ${said(tooOld.status)}`);
        return `setup exit 1 and status: "${(tooOld.setup.stdout + tooOld.setup.stderr).match(re)[0].slice(0, 110)}…"`;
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
