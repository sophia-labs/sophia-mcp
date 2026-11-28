// The fresh suite: the whole first-run path on a machine that has nothing.
//
//   node conformance/fresh/suite.mjs --sophia <sophia> --mcp <sophia-mcp> --engine <gardend> [--network]
//
// 1. Builds a release in the shape .github/workflows/release.yml writes
//    (sophia-mcp-v<ver>-<target>.tar.gz holding both binaries and the docs,
//    SHA256SUMS, release.json) from the given binaries, and serves it from a
//    local static server at the GitHub path layout.
// 2. In a temporary HOME with a minimal PATH, runs scripts/install.sh with
//    SOPHIA_MCP_UPDATE_URL at that server; then, with only the installed
//    binary: doctor, up, call create_graph, connect claude (in a project
//    outside HOME) and one call through the written entry, down, uninstall,
//    and a look at what is left.
// 3. A tampered release (the archive no longer matches SHA256SUMS): install
//    must refuse and leave nothing.
//
// Engine for `up`: by default --engine, on the minimal PATH (outside HOME).
// With --network nothing is placed and `sophia up` fetches the released
// engine from GitHub. The output says which mode ran.
import crypto from 'node:crypto';
import fs from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { graphIds } from '../lib/mcp-http.mjs';
import { StdioClient } from '../lib/mcp-stdio.mjs';
import { cleanEnv, describeProc, listTree, makeRoot, procsUnder, reap, run } from '../lib/proc.mjs';
import { Fail, Suite, ensure, fail, parseArgs, printMatrix } from '../lib/runner.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const repo = path.resolve(here, '..', '..');
const target = `${{ x64: 'x86_64', arm64: 'aarch64' }[os.arch()] || os.arch()}-${process.platform === 'darwin' ? 'apple-darwin' : 'unknown-linux-gnu'}`;
const sha256 = (file) => crypto.createHash('sha256').update(fs.readFileSync(file)).digest('hex');
const parse = (s) => { try { return JSON.parse(s); } catch {} for (const l of String(s).trim().split('\n').reverse()) { try { return JSON.parse(l); } catch {} } return undefined; };
const said = (r) => `exit ${r.code ?? r.signal}; ${(r.stderr || r.stdout || '').trim().split('\n').slice(-1)[0]?.slice(0, 140) || 'no output'}`;

/** Build a release directory laid out like GitHub's download paths. */
async function buildRelease(dir, ctx) {
  const v = (await run(ctx.sophia, ['--version'], { env: cleanEnv() })).stdout.trim().split(' ')[1];
  const tag = `v${v}`;
  const name = `sophia-mcp-${tag}-${target}`;
  const stage = path.join(dir, 'stage', name);
  fs.mkdirSync(stage, { recursive: true });
  for (const [src, dst] of [[ctx.mcp, 'sophia-mcp'], [ctx.sophia, 'sophia']]) fs.copyFileSync(src, path.join(stage, dst));
  for (const f of ['README.md', 'LICENSE-MIT', 'CHANGELOG.md']) if (fs.existsSync(path.join(repo, f))) fs.copyFileSync(path.join(repo, f), path.join(stage, f));
  const rel = path.join(dir, 'releases', 'download', tag);
  fs.mkdirSync(rel, { recursive: true });
  const tgz = path.join(rel, `${name}.tar.gz`);
  const t = await run('tar', ['-C', path.join(dir, 'stage'), '-czf', tgz, name], { env: cleanEnv(), timeoutMs: 120000 });
  if (t.code !== 0) throw new Error(`tar: ${t.stderr}`);
  fs.writeFileSync(path.join(rel, 'SHA256SUMS'), `${sha256(tgz)}  ${name}.tar.gz\n`);
  const manifest = JSON.stringify({ name: 'sophia-mcp', version: v, assets: { [target]: `${name}.tar.gz` } });
  fs.writeFileSync(path.join(rel, 'release.json'), manifest);
  fs.mkdirSync(path.join(dir, 'releases', 'latest', 'download'), { recursive: true });
  fs.writeFileSync(path.join(dir, 'releases', 'latest', 'download', 'release.json'), manifest);
  fs.rmSync(path.join(dir, 'stage'), { recursive: true, force: true });
  return { version: v, asset: `${name}.tar.gz` };
}

/** A static file server for `dir` on a free port. */
function serve(dir) {
  return new Promise((resolve) => {
    const server = http.createServer((req, res) => {
      const p = path.join(dir, decodeURIComponent(new URL(req.url, 'http://x').pathname));
      if (!p.startsWith(dir) || !fs.existsSync(p) || !fs.statSync(p).isFile()) { res.writeHead(404); return res.end('not found'); }
      res.writeHead(200, { 'content-type': 'application/octet-stream' });
      fs.createReadStream(p).pipe(res);
    });
    server.listen(0, '127.0.0.1', () => resolve({ server, base: `http://127.0.0.1:${server.address().port}` }));
  });
}

/** A fresh machine: HOME, TMPDIR, a minimal PATH (plus the engine dir unless --network). */
function machine(root, ctx, base) {
  const home = path.join(root, 'home'), tmp = path.join(root, 'tmp'), engineDir = path.join(root, 'engine-bin');
  for (const d of [home, tmp]) fs.mkdirSync(d, { recursive: true });
  const pathDirs = ['/usr/bin', '/bin'];
  if (!ctx.network) {
    fs.mkdirSync(engineDir, { recursive: true });
    fs.symlinkSync(fs.realpathSync(ctx.engine), path.join(engineDir, 'gardend'));
    pathDirs.unshift(engineDir);
  }
  // No inherited Sophia, engine or XDG settings; a port of 0 so nothing takes 7674.
  const env = { ...cleanEnv({ HOME: home, TMPDIR: tmp, PATH: pathDirs.join(':'), SOPHIA_MCP_UPDATE_URL: base, SOPHIA_MCP_LOCAL_PORT: '0' }) };
  for (const k of ['SOPHIA_ENGINE_URL', 'NODE_PATH']) delete env[k];
  return { home, tmp, env, bin: path.join(home, '.local', 'bin') };
}

export async function runFresh(ctx) {
  const suite = new Suite('fresh', { tags: ['local'] });
  const missing = ['sophia', 'mcp'].filter((k) => !ctx[k] || !fs.existsSync(ctx[k]));
  if (!ctx.network && (!ctx.engine || !fs.existsSync(ctx.engine))) missing.push('engine');
  const script = path.join(repo, 'scripts', 'install.sh');
  if (missing.length || !fs.existsSync(script)) {
    await suite.scenario('fresh', (t) => t.skip('fresh-suite', {}, missing.length ? `needs --${missing.join(', --')}` : 'no scripts/install.sh in this checkout'));
    return suite;
  }
  const ownRoot = !ctx.root;
  const root = ctx.root || makeRoot('sophia-fresh-');
  fs.mkdirSync(root, { recursive: true });
  suite.mode = ctx.network ? 'network: `sophia up` fetches the released engine from GitHub' : 'local: --engine on the minimal PATH, no network';

  await suite.scenario('fresh', async (t) => {
    await t.check('mode', { tags: ['harness'] }, () => suite.mode);
    const relDir = path.join(root, 'release');
    const rel = await buildRelease(relDir, ctx);
    const srv = await serve(relDir);
    const m = machine(path.join(root, 'machine'), ctx, srv.base);
    const sophia = path.join(m.bin, 'sophia');
    const go = (args, opts = {}) => run(sophia, args, { env: m.env, cwd: m.home, timeoutMs: 120000, ...opts });
    try {
      const t0 = Date.now();
      const inst = await run('sh', [script], { env: m.env, cwd: m.home, timeoutMs: 60000 });
      await t.check('install-script-installs-both-binaries', { ms: inst.ms }, () => {
        ensure(inst.code === 0, `install.sh: ${said(inst)}`);
        const v = fs.existsSync(sophia) && fs.statSync(sophia).mode & 0o111;
        ensure(v && fs.existsSync(path.join(m.bin, 'sophia-mcp')), `after install ${m.bin} holds [${fs.existsSync(m.bin) ? fs.readdirSync(m.bin) : 'nothing'}]`);
        const line = inst.stdout.trim();
        return `sophia ${rel.version} into ~/.local/bin` + (line ? `; it printed the PATH line: ${line}` : '');
      });
      const doc = await go(['doctor', '--json']);
      await t.check('doctor-on-the-fresh-machine', { ms: doc.ms }, () => {
        const j = parse(doc.stdout);
        ensure(j, `doctor printed no JSON: ${said(doc)}`);
        const errors = (j.findings || []).filter((f) => f.severity === 'error').map((f) => f.code);
        if (ctx.network) ensure(errors.every((c) => c === 'no-gardend'), `errors: ${errors}`);
        else ensure(doc.code === 0, `doctor: ${said(doc)}; errors ${errors}`);
        return `exit ${doc.code}; findings [${(j.findings || []).map((f) => f.code).join(', ')}]`;
      });
      const up = await go(['up', '--json']);
      const upj = parse(up.stdout);
      await t.check('up-starts-the-engine', { ms: up.ms }, () => {
        ensure(up.code === 0 && upj?.engine?.pid, `sophia up: ${said(up)}`);
        return `engine ${upj.engine.engineVersion ?? '?'} pid ${upj.engine.pid}` + (upj.fetchedEngine ? `; fetched engine ${upj.fetchedEngine.version} (${upj.fetchedEngine.asset}, downloaded ${upj.fetchedEngine.downloaded})` : '; engine found on PATH') + `; home ~/${path.relative(m.home, upj.home)}`;
      });
      const cg = await go(['call', 'create_graph', JSON.stringify({ graph_id: 'fresh-probe', title: 'fresh probe' }), '--json']);
      const firstGraphS = (Date.now() - t0) / 1000;
      suite.firstGraphSeconds = firstGraphS;
      await t.check('first-graph-created', { ms: cg.ms }, () => {
        ensure(cg.code === 0, `sophia call create_graph: ${said(cg)}`);
        return `${firstGraphS.toFixed(1)} s from install start to the first graph`;
      });
      const project = path.join(root, 'project'); fs.mkdirSync(project, { recursive: true });
      const cc = await go(['connect', 'claude', '--json'], { cwd: project });
      await t.check('connect-claude-entry-answers', { ms: cc.ms }, async () => {
        ensure(cc.code === 0, `sophia connect claude: ${said(cc)}`);
        const entry = JSON.parse(fs.readFileSync(path.join(project, '.mcp.json'), 'utf8')).mcpServers?.sophia;
        ensure(entry?.command, 'no mcpServers.sophia in .mcp.json');
        const c = new StdioClient(entry.command, entry.args || [], { env: { ...m.env, ...(entry.env || {}) }, log: path.join(root, 'connect-entry.log'), cwd: project }).start();
        try {
          await c.initialize(20000);
          const r = await c.callTool('list_graphs', {}, 20000);
          ensure(r.ok && graphIds(r.payload).includes('fresh-probe'), `list_graphs through the entry: ${JSON.stringify(r.error || r.payload).slice(0, 140)}`);
        } catch (e) { if (e instanceof Fail) throw e; fail(`the entry: ${e.message.slice(0, 160)}`); } finally { await c.close('eof'); }
        return `${path.basename(entry.command)} ${(entry.args || []).join(' ')} lists fresh-probe`;
      });
      const down = await go(['down', '--json']);
      await t.check('down-stops-the-engine', { ms: down.ms }, () => {
        ensure(down.code === 0, `sophia down: ${said(down)}`);
        const left = procsUnder(root).filter((p) => /gardend/.test(path.basename(p.exe || p.cmd[0] || '')));
        ensure(left.length === 0, `engines still running: ${left.map(describeProc).join('; ')}`);
      });
      const un = await go(['uninstall', '--json']);
      await t.check('uninstall-leaves-only-the-home', { known: 'uninstall-leftovers', ms: un.ms }, () => {
        ensure(un.code === 0, `sophia uninstall: ${said(un)}`);
        const homeRel = upj?.home ? path.relative(m.home, upj.home) : 'sophia';
        // What may remain: the home, the two binaries the person deletes by
        // hand (uninstall says so), and empty directories.
        const allowed = (f) => f === `${homeRel}/` || f.startsWith(`${homeRel}/`) || f === '.local/bin/sophia' || f === '.local/bin/sophia-mcp' || f.endsWith('/');
        const left = listTree(m.home).filter((f) => !allowed(f));
        const tmpLeft = listTree(m.tmp);
        const procs = procsUnder(root);
        ensure(!left.length, `left under HOME besides the home: ${left.slice(0, 8).join(', ')}${left.length > 8 ? ` (+${left.length - 8})` : ''}`);
        ensure(!tmpLeft.length, `left in TMPDIR: ${tmpLeft.slice(0, 6).join(', ')}`);
        ensure(!procs.length, `processes left: ${procs.map(describeProc).join('; ')}`);
        return `left: ~/${homeRel} and ~/.local/bin/{sophia,sophia-mcp} (uninstall leaves the binaries for the person to delete)`;
      });
    } finally {
      await reap(path.join(root, 'machine'));
      srv.server.close();
    }

    // Tampered: the archive no longer matches SHA256SUMS.
    const tDir = path.join(root, 'tampered');
    fs.cpSync(relDir, tDir, { recursive: true });
    const tgz = path.join(tDir, 'releases', 'download', `v${rel.version}`, rel.asset);
    const fd = fs.openSync(tgz, 'r+'); const byte = Buffer.alloc(1); fs.readSync(fd, byte, 0, 1, 1000); byte[0] ^= 0xff; fs.writeSync(fd, byte, 0, 1, 1000); fs.closeSync(fd);
    const tsrv = await serve(tDir);
    const tm = machine(path.join(root, 'tampered-machine'), { ...ctx, network: true }, tsrv.base);
    const ti = await run('sh', [script], { env: tm.env, cwd: tm.home, timeoutMs: 60000 });
    tsrv.server.close();
    await t.check('tampered-release-refused-and-nothing-left', { ms: ti.ms }, () => {
      ensure(ti.code !== 0, `install.sh accepted a tampered archive: ${said(ti)}`);
      const left = [...listTree(tm.home), ...listTree(tm.tmp).map((f) => `$TMPDIR/${f}`)];
      ensure(!left.length, `after the refusal: ${left.slice(0, 6).join(', ')}`);
      return (ti.stderr.trim().split('\n').slice(-1)[0] || '').replace(/[0-9a-f]{64}/g, '<sha>').slice(0, 140);
    });
  });
  await reap(root);
  if (ownRoot && !ctx.keep) fs.rmSync(root, { recursive: true, force: true });
  return suite;
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  const a = parseArgs(process.argv.slice(2));
  const t0 = Date.now();
  const s = await runFresh({ sophia: a.sophia && path.resolve(a.sophia), mcp: a.mcp && path.resolve(a.mcp), engine: a.engine && path.resolve(a.engine), network: Boolean(a.network), keep: a.keep });
  printMatrix(s.sorted());
  console.log(`fresh suite (${s.mode || 'skipped'}) wall-clock ${((Date.now() - t0) / 1000).toFixed(1)} s` + (s.firstGraphSeconds ? `; install start to first graph ${s.firstGraphSeconds.toFixed(1)} s` : ''));
  process.exit(s.sorted().some((r) => r.result === 'fail' || r.result === 'error') ? 1 : 0);
}
