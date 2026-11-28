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
import { toolEnv } from '../lib/engine.mjs';
import { graphIds, toolPayload } from '../lib/mcp-http.mjs';
import { StdioClient } from '../lib/mcp-stdio.mjs';
import { alive, describeProc, enginesUnder, makeRoot, reap, run, waitGone } from '../lib/proc.mjs';
import { Suite, ensure, fail, parseArgs, printMatrix } from '../lib/runner.mjs';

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
