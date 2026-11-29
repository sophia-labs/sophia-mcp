// The cli suite: the `sophia` command, on a clean temporary HOME.
//
//   node conformance/cli/suite.mjs --sophia <sophia> --engine <gardend>
//
// Written from the verb contract (up, down, status, call, doctor, home, mcp;
// each takes --json; exit 0 done, 1 failed, 2 usage). `gardend` is put on
// PATH, nothing else. Assumed spellings, which a failing check names:
//   sophia call <tool> '<json arguments>' --json
//   sophia mcp            (a stdio MCP server, like sophia-mcp)
import fs from 'node:fs';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { spawn } from 'node:child_process';
import { toolEnv } from '../lib/engine.mjs';
import { graphIds, rpc, toolPayload } from '../lib/mcp-http.mjs';
import { StdioClient } from '../lib/mcp-stdio.mjs';
import { alive, describeProc, enginesUnder, findFiles, freePort, makeRoot, readJson, reap, run, sleep, waitGone } from '../lib/proc.mjs';
import { Fail, Suite, ensure, fail, parseArgs, printMatrix, skip } from '../lib/runner.mjs';

/** Parse a --json stdout: the whole thing, else its last JSON line. */
function parseJson(stdout) {
  try { return JSON.parse(stdout); } catch {}
  for (const line of stdout.trim().split('\n').reverse()) { try { return JSON.parse(line); } catch {} }
  return undefined;
}

/** Every numeric `pid` anywhere in a value. */
function pidsIn(v, out = []) {
  if (v && typeof v === 'object') for (const [k, x] of Object.entries(v)) { if (k === 'pid' && Number.isInteger(x)) out.push(x); else pidsIn(x, out); }
  return out;
}

const said = (r) => `exit ${r.code ?? r.signal}; ${(r.stderr || r.stdout || '').trim().split('\n').slice(-1)[0]?.slice(0, 140) || 'no output'}`;

export async function runCli(ctx) {
  const suite = new Suite('cli', { tags: ['local'] });
  if (!ctx.sophia || !fs.existsSync(ctx.sophia)) {
    await suite.scenario('cli', async (t) => t.skip('cli-suite', {}, ctx.sophia ? `no sophia binary at ${ctx.sophia}` : 'no --sophia given: the sophia binary is not built yet'));
    return suite;
  }
  const ownRoot = !ctx.root;
  const root = ctx.root || makeRoot('sophia-cli-');
  const home = path.join(root, 'home'); fs.mkdirSync(home, { recursive: true });
  const env = toolEnv(root, home, ctx.engine);
  const sophia = (args, timeoutMs = 30000) => run(ctx.sophia, args, { env, cwd: root, timeoutMs });

  await suite.scenario('cli', async (t) => {
    const doctor = await sophia(['doctor', '--json']);
    await t.check('doctor-on-clean-home', { ms: doctor.ms }, () => {
      ensure(doctor.code === 0, `sophia doctor --json: ${said(doctor)}`);
      ensure(parseJson(doctor.stdout) !== undefined, 'doctor --json printed no JSON');
      ensure(enginesUnder(root, ctx.engine).length === 0, 'doctor started an engine');
    });

    const up = await sophia(['up', '--json']);
    const es = enginesUnder(root, ctx.engine);
    const pid = es[0]?.pid;
    await t.check('up-starts-one-engine', { ms: up.ms }, () => {
      ensure(up.code === 0, `sophia up --json: ${said(up)}`);
      ensure(es.length === 1, () => `${es.length} engines after up: ${es.map(describeProc).join('; ')}`);
      const named = pidsIn(parseJson(up.stdout));
      ensure(named.length === 0 || named.includes(pid), `up names pid ${named}, the engine is ${pid}`);
      return `engine pid ${pid}`;
    });

    const st = await sophia(['status', '--json']);
    await t.check('status-shows-engine', { ms: st.ms }, () => {
      ensure(st.code === 0, `sophia status --json: ${said(st)}`);
      ensure(pid && pidsIn(parseJson(st.stdout)).includes(pid), `status does not name engine pid ${pid}: ${st.stdout.trim().slice(0, 140)}`);
    });

    const cg = await sophia(['call', 'create_graph', JSON.stringify({ graph_id: 'cli-probe', title: 'cli probe' }), '--json']);
    const lg = await sophia(['call', 'list_graphs', '{}', '--json']);
    await t.check('call-create-graph-then-list', { ms: cg.ms + lg.ms }, () => {
      if (cg.code === 2) fail(`usage refused (this suite assumed \`sophia call <tool> '<json>' --json\`): ${said(cg)}`);
      ensure(cg.code === 0, `sophia call create_graph: ${said(cg)}`);
      ensure(lg.code === 0, `sophia call list_graphs: ${said(lg)}`);
      const j = parseJson(lg.stdout);
      const ids = graphIds(j?.structuredContent ?? toolPayload(j?.result ?? j) ?? j);
      ensure(ids.includes('cli-probe') || lg.stdout.includes('"cli-probe"'), `list_graphs does not show cli-probe: ${lg.stdout.trim().slice(0, 140)}`);
    });

    const up2 = await sophia(['up', '--json']);
    const es2 = enginesUnder(root, ctx.engine);
    await t.check('second-up-attaches-same-pid', { ms: up2.ms }, () => {
      ensure(up2.code === 0, `second sophia up: ${said(up2)}`);
      ensure(es2.length === 1 && es2[0].pid === pid, () => `after a second up: ${es2.map(describeProc).join('; ') || 'no engine'}; first was ${pid}`);
    });

    const c = new StdioClient(ctx.sophia, ['mcp'], { env, log: path.join(root, 'sophia-mcp-verb.log'), cwd: root }).start();
    let ids, err;
    const t0 = Date.now();
    try {
      await c.initialize(20000);
      const r = await c.callTool('list_graphs', {}, 20000);
      if (r.ok) ids = graphIds(r.payload); else err = JSON.stringify(r.error || r.payload).slice(0, 140);
    } catch (e) { err = e.message; }
    await c.close('eof');
    const es3 = enginesUnder(root, ctx.engine);
    await t.check('mcp-over-stdio-lists-same-graph', { ms: Date.now() - t0 }, () => {
      ensure(ids, `sophia mcp: ${err}`);
      ensure(ids.includes('cli-probe'), `sophia mcp listed [${ids}]`);
      ensure(es3.length === 1 && es3[0].pid === pid, () => `after sophia mcp: ${es3.map(describeProc).join('; ') || 'no engine'}`);
    });


    // ---- tokens, connect, key withholding: skipped when the binary lacks them
    const homeDir = parseJson(up.stdout)?.home;
    const rec = homeDir && readJson(path.join(homeDir, 'loopback.json'));
    const hasToken = (await sophia(['token', '--help'])).code === 0;
    const noToken = 'this sophia has no `token` verb';
    let minted;
    const tn = hasToken ? await sophia(['token', 'new', '--label', 'conf-viewer', '--role', 'viewer', '--json']) : undefined;
    await t.check('token-new-viewer', { ms: tn?.ms }, () => {
      if (!hasToken) skip(noToken);
      ensure(tn.code === 0, `sophia token new --role viewer: ${said(tn)}`);
      const j = parseJson(tn.stdout);
      ensure(j?.token && j?.record?.tokenId, `no token and tokenId in: ${tn.stdout.trim().slice(0, 120)}`);
      ensure(j.grant === 'read-only', `role viewer maps to grant ${j.grant}, expected read-only`);
      minted = { token: j.token, id: j.record.tokenId };
      return `id ${j.record.tokenId}, grant ${j.grant}`;
    });
    const tl = hasToken ? await sophia(['token', 'ls', '--json']) : undefined;
    await t.check('token-ls-lists-without-secrets', { ms: tl?.ms }, () => {
      if (!hasToken) skip(noToken);
      ensure(tl.code === 0, `sophia token ls: ${said(tl)}`);
      ensure(minted, 'cannot judge: token new failed');
      const rows = parseJson(tl.stdout)?.tokens || [];
      ensure(rows.some((r) => r.tokenId === minted.id), `ls does not list ${minted.id}`);
      ensure(!tl.stdout.includes(minted.token) && !tl.stderr.includes(minted.token), 'ls printed a token secret');
    });
    await t.check('token-revoke-takes-effect', {}, async () => {
      if (!hasToken) skip(noToken);
      ensure(minted && rec?.mcpUrl, 'cannot judge: no minted token or no engine record');
      const before = await rpc(rec.mcpUrl, 'tools/list', {}, { token: minted.token });
      ensure(before.status === 200, `the fresh viewer token gets ${before.status} on tools/list`);
      const rv = await sophia(['token', 'revoke', minted.id, '--json']);
      ensure(rv.code === 0, `sophia token revoke: ${said(rv)}`);
      const after = await rpc(rec.mcpUrl, 'tools/list', {}, { token: minted.token });
      ensure(after.status === 401 || after.status === 403, `after revoke the token gets ${after.status}`);
      return `tools/list ${before.status} before, ${after.status} after`;
    });

    const hasConnect = (await sophia(['connect', '--help'])).code === 0;
    const project = path.join(root, 'project'); fs.mkdirSync(project, { recursive: true });
    fs.writeFileSync(path.join(project, '.mcp.json'), JSON.stringify({ mcpServers: { other: { command: 'keep-me' } } }));
    const cc = hasConnect ? await run(ctx.sophia, ['connect', 'claude', '--json'], { env, cwd: project, timeoutMs: 30000 }) : undefined;
    await t.check('connect-claude-writes-a-working-mcp-json', { ms: cc?.ms }, async () => {
      if (!hasConnect) skip('this sophia has no `connect` verb');
      ensure(cc.code === 0, `sophia connect claude: ${said(cc)}`);
      const file = path.join(project, '.mcp.json');
      const doc = readJson(file);
      const entry = doc?.mcpServers?.sophia;
      ensure(entry?.command, `.mcp.json has no mcpServers.sophia: ${JSON.stringify(doc).slice(0, 120)}`);
      ensure(doc.mcpServers.other?.command === 'keep-me', 'the existing server entry was not kept');
      const mode = fs.statSync(file).mode & 0o777;
      ensure(mode === 0o600, `.mcp.json mode ${mode.toString(8)}, expected 600 (it holds a token)`);
      const cmd = path.isAbsolute(entry.command) ? entry.command : ctx.sophia;
      const c = new StdioClient(cmd, entry.args || [], { env: { ...env, ...(entry.env || {}) }, log: path.join(root, 'connect-client.log'), cwd: project }).start();
      try {
        await c.initialize(20000);
        const r = await c.callTool('list_graphs', {}, 20000);
        ensure(r.ok && graphIds(r.payload).includes('cli-probe'), `the configured server: ${JSON.stringify(r.error || r.payload).slice(0, 140)}`);
      } catch (e) { if (e instanceof Fail) throw e; fail(`the configured server: ${e.message.slice(0, 160)}`); }
      finally { await c.close('eof'); }
      return `entry ${entry.command} ${(entry.args || []).join(' ')} lists cli-probe; role ${parseJson(cc.stdout)?.role}`;
    });

    const upHelp = await sophia(['up', '--help']);
    const hasWithhold = /show-key/.test(upHelp.stdout);
    const upPipe = hasWithhold ? await sophia(['up']) : undefined;
    const upJson = hasWithhold ? await sophia(['up', '--json']) : undefined;
    await t.check('up-withholds-key-when-not-a-terminal', { ms: upPipe ? upPipe.ms + upJson.ms : 0 }, () => {
      if (!hasWithhold) skip('this sophia has no key withholding (`up --show-key`)');
      const key = homeDir && readJson(path.join(homeDir, 'selfhost-key.json'))?.key;
      ensure(upPipe.code === 0 && upJson.code === 0, `sophia up: ${said(upPipe)}; --json: ${said(upJson)}`);
      ensure(!/#key=/.test(upPipe.stdout) && !(key && upPipe.stdout.includes(key)), 'sophia up printed the key into a pipe');
      const j = parseJson(upJson.stdout);
      ensure(j?.keyWithheld === true && !(key && upJson.stdout.includes(key)), `up --json: keyWithheld ${j?.keyWithheld}, key ${key && upJson.stdout.includes(key) ? 'printed' : 'absent'}`);
    });

    const down = await sophia(['down', '--json']);
    const gone = pid ? await waitGone(pid, 10000) : false;
    await t.check('down-stops-engine', { ms: down.ms }, () => {
      ensure(down.code === 0, `sophia down --json: ${said(down)}`);
      ensure(gone, `engine pid ${pid} still alive 10 s after down`);
      ensure(enginesUnder(root, ctx.engine).length === 0, 'an engine is still running');
    });

    const st2 = await sophia(['status', '--json']);
    await t.check('status-after-down-shows-no-engine', { ms: st2.ms }, () => {
      ensure(st2.code === 0 || st2.code === 1, `sophia status --json: ${said(st2)}`);
      const named = pidsIn(parseJson(st2.stdout)).filter((p) => alive(p));
      ensure(named.length === 0, `status names live pid(s) ${named}`);
      ensure(parseJson(st2.stdout) !== undefined, 'status --json printed no JSON');
    });

    const bad = await sophia(['conformance-no-such-verb']);
    await t.check('unknown-verb-exits-2', { ms: bad.ms }, () => {
      ensure(bad.code === 2, `sophia conformance-no-such-verb: ${said(bad)}`);
      ensure(enginesUnder(root, ctx.engine).length === 0, 'an unknown verb started an engine');
    });

    // The split-home trap: `sophia up` on a fresh HOME, then a bare `gardend serve`.
    const tTrap = Date.now();
    const th = path.join(root, 'trap-home'); fs.mkdirSync(th, { recursive: true });
    const tenv = toolEnv(root, th, ctx.engine);
    const tu = await run(ctx.sophia, ['up', '--json'], { env: tenv, cwd: root, timeoutMs: 30000 });
    const sophiaHome = parseJson(tu.stdout)?.home;
    await run(ctx.sophia, ['down', '--json'], { env: tenv, cwd: root, timeoutMs: 30000 });
    const port = await freePort();
    // No flags; the port comes from the environment so nothing can take 7674.
    const serve = spawn(ctx.engine, ['serve'], { env: { ...tenv, GARDEN_LOOPBACK_PORT: String(port) }, stdio: 'ignore' });
    let serveHome;
    for (let i = 0; i < 300 && !serveHome; i++) {
      const f = findFiles(th, 'loopback.json').find((x) => readJson(x)?.port === port && readJson(x)?.pid === serve.pid);
      if (f) serveHome = path.dirname(f); else await sleep(100);
    }
    serve.kill('SIGTERM'); await waitGone(serve.pid, 15000);
    await t.check('up-then-bare-serve-same-home', { known: 'split-home', ms: Date.now() - tTrap }, () => {
      ensure(tu.code === 0 && sophiaHome, `sophia up on a fresh HOME: ${said(tu)}`);
      ensure(serveHome, 'bare gardend serve wrote no discovery record within 30 s');
      const rel = (p) => `~/${path.relative(th, p)}`;
      ensure(serveHome === sophiaHome, `sophia up used ${rel(sophiaHome)}, bare gardend serve used ${rel(serveHome)}`);
      return rel(sophiaHome);
    });
  });

  await reap(root);
  if (ownRoot && !ctx.keep) fs.rmSync(root, { recursive: true, force: true });
  return suite;
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  const a = parseArgs(process.argv.slice(2));
  if (!a.engine) { console.error('usage: node conformance/cli/suite.mjs --sophia <sophia> --engine <gardend>'); process.exit(2); }
  const t0 = Date.now();
  const s = await runCli({ sophia: a.sophia && path.resolve(a.sophia), engine: path.resolve(a.engine), keep: a.keep });
  printMatrix(s.sorted());
  console.log(`cli suite wall-clock ${((Date.now() - t0) / 1000).toFixed(1)} s`);
  process.exit(s.sorted().some((r) => r.result === 'fail' || r.result === 'error') ? 1 : 0);
}
