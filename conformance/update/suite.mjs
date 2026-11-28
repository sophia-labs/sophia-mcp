// The update suite: `sophia mcp update` against a local release server, no network.
//
//   node conformance/update/suite.mjs --sophia <sophia> --mcp <sophia-mcp>
//
// The installed binaries are copies in a temporary directory. The "newer"
// release (patch + 1) holds stand-in binaries: small scripts that report the
// newer version for --version and run the real binaries otherwise, so the
// update's own checks (checksum, `--version` of the download) run for real.
import crypto from 'node:crypto';
import fs from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { cleanEnv, makeRoot, reap, run } from '../lib/proc.mjs';
import { Suite, ensure, parseArgs, printMatrix } from '../lib/runner.mjs';

const target = `${{ x64: 'x86_64', arm64: 'aarch64' }[os.arch()] || os.arch()}-${process.platform === 'darwin' ? 'apple-darwin' : 'unknown-linux-gnu'}`;
const sha = (f) => crypto.createHash('sha256').update(fs.readFileSync(f)).digest('hex');
const said = (r) => `exit ${r.code ?? r.signal}; ${(r.stderr || r.stdout || '').trim().split('\n').slice(-1)[0]?.slice(0, 160) || 'no output'}`;

function serve(dir) {
  return new Promise((resolve) => {
    const server = http.createServer((req, res) => {
      const p = path.join(dir, decodeURIComponent(new URL(req.url, 'http://x').pathname));
      if (!p.startsWith(dir) || !fs.existsSync(p) || !fs.statSync(p).isFile()) { res.writeHead(404); return res.end('not found'); }
      res.writeHead(200); fs.createReadStream(p).pipe(res);
    });
    server.listen(0, '127.0.0.1', () => resolve({ server, base: `http://127.0.0.1:${server.address().port}` }));
  });
}

/** A release of version `v` whose binaries are stand-ins that run `real`. */
async function release(dir, v, real, { tamper = false } = {}) {
  const name = `sophia-mcp-v${v}-${target}`;
  const stage = path.join(dir, 'stage', name);
  fs.mkdirSync(stage, { recursive: true });
  for (const bin of ['sophia-mcp', 'sophia']) {
    fs.writeFileSync(path.join(stage, bin), `#!/bin/sh\nif [ "$1" = --version ]; then echo "${bin} ${v}"; exit 0; fi\nexec "${real[bin]}" "$@"\n`, { mode: 0o755 });
  }
  const rel = path.join(dir, 'releases', 'download', `v${v}`);
  fs.mkdirSync(rel, { recursive: true });
  const tgz = path.join(rel, `${name}.tar.gz`);
  await run('tar', ['-C', path.join(dir, 'stage'), '-czf', tgz, name], { env: cleanEnv() });
  fs.writeFileSync(path.join(rel, 'SHA256SUMS'), `${sha(tgz)}  ${name}.tar.gz\n`);
  if (tamper) { const b = fs.readFileSync(tgz); b[b.length - 40] ^= 0xff; fs.writeFileSync(tgz, b); }
  const manifest = JSON.stringify({ name: 'sophia-mcp', version: v, assets: { [target]: `${name}.tar.gz` } });
  fs.writeFileSync(path.join(rel, 'release.json'), manifest);
  fs.mkdirSync(path.join(dir, 'releases', 'latest', 'download'), { recursive: true });
  fs.writeFileSync(path.join(dir, 'releases', 'latest', 'download', 'release.json'), manifest);
}

export async function runUpdate(ctx) {
  const suite = new Suite('update', { tags: ['local'] });
  if (!ctx.sophia || !ctx.mcp) { await suite.scenario('update', (t) => t.skip('update-suite', {}, 'needs --sophia and --mcp')); return suite; }
  const ownRoot = !ctx.root;
  const root = ctx.root || makeRoot('sophia-update-');
  fs.mkdirSync(root, { recursive: true });
  const current = (await run(ctx.sophia, ['--version'], { env: cleanEnv() })).stdout.trim().split(' ')[1];
  const [M, m, p] = current.split('.').map(Number);
  const newer = `${M}.${m}.${p + 1}`;
  // The real binaries the stand-ins run, kept outside the install directory.
  const realDir = path.join(root, 'real'); fs.mkdirSync(realDir);
  const real = { sophia: path.join(realDir, 'sophia'), 'sophia-mcp': path.join(realDir, 'sophia-mcp') };
  fs.copyFileSync(ctx.sophia, real.sophia); fs.copyFileSync(ctx.mcp, real['sophia-mcp']);
  fs.chmodSync(real.sophia, 0o755); fs.chmodSync(real['sophia-mcp'], 0o755);
  const install = (name) => {
    const d = path.join(root, name); fs.mkdirSync(d);
    for (const b of ['sophia', 'sophia-mcp']) { fs.copyFileSync(real[b], path.join(d, b)); fs.chmodSync(path.join(d, b), 0o755); }
    return d;
  };
  const version = async (f) => (await run(f, ['--version'], { env: cleanEnv() })).stdout.trim();

  await suite.scenario('update', async (t) => {
    const good = path.join(root, 'release-good'); await release(good, newer, real);
    const bad = path.join(root, 'release-tampered'); await release(bad, newer, real, { tamper: true });
    const sg = await serve(good), sb = await serve(bad);
    try {
      const d1 = install('install-1');
      const env1 = cleanEnv({ HOME: path.join(root, 'home'), SOPHIA_MCP_UPDATE_URL: sg.base, SOPHIA_MCP_NO_UPDATE_CHECK: '1' });
      const before = { sophia: sha(path.join(d1, 'sophia')), mcp: sha(path.join(d1, 'sophia-mcp')) };
      const chk = await run(path.join(d1, 'sophia'), ['mcp', 'update', '--check'], { env: env1, timeoutMs: 30000 });
      await t.check('mcp-update-check-reports-the-newer-version', {}, () => {
        ensure(chk.code === 0 && chk.stdout.includes(newer), `sophia mcp update --check: ${said(chk)}`);
        ensure(sha(path.join(d1, 'sophia')) === before.sophia && sha(path.join(d1, 'sophia-mcp')) === before.mcp, '--check changed an installed binary');
        return chk.stdout.trim().split('\n')[0];
      });
      const upd = await run(path.join(d1, 'sophia'), ['mcp', 'update'], { env: env1, timeoutMs: 60000 });
      const after = { sophia: await version(path.join(d1, 'sophia')), mcp: await version(path.join(d1, 'sophia-mcp')) };
      await t.check('mcp-update-installs-the-verified-release', {}, () => {
        ensure(upd.code === 0, `sophia mcp update: ${said(upd)}`);
        ensure([after.sophia, after.mcp].some((v) => v.endsWith(newer)), `nothing reports ${newer}: sophia -> "${after.sophia}", sophia-mcp -> "${after.mcp}"`);
        return `${upd.stdout.trim().split('\n')[0]}; now sophia -> "${after.sophia}", sophia-mcp -> "${after.mcp}"`;
      });
      await t.check('mcp-update-leaves-each-binary-what-it-was', { known: 'update-swaps-binaries' }, () => {
        ensure(upd.code === 0, 'cannot judge: the update did not run');
        ensure(after.sophia.startsWith('sophia ') && after.mcp.startsWith('sophia-mcp '), `after \`sophia mcp update\`: sophia --version -> "${after.sophia}", sophia-mcp --version -> "${after.mcp}"`);
      });
      const d2 = install('install-2');
      const env2 = { ...env1, SOPHIA_MCP_UPDATE_URL: sb.base };
      const b2 = { sophia: sha(path.join(d2, 'sophia')), mcp: sha(path.join(d2, 'sophia-mcp')) };
      const tam = await run(path.join(d2, 'sophia'), ['mcp', 'update'], { env: env2, timeoutMs: 60000 });
      await t.check('mcp-update-refuses-a-tampered-archive', {}, async () => {
        ensure(tam.code !== 0, `a tampered archive was accepted: ${said(tam)}`);
        ensure(sha(path.join(d2, 'sophia')) === b2.sophia && sha(path.join(d2, 'sophia-mcp')) === b2.mcp, 'an installed binary changed');
        const v = await version(path.join(d2, 'sophia'));
        ensure(v === `sophia ${current}`, `the old binary no longer runs as before: "${v}"`);
        const stray = fs.readdirSync(d2).filter((f) => !['sophia', 'sophia-mcp'].includes(f));
        ensure(!stray.length, `left in the install directory: ${stray.join(', ')}`);
        return said(tam).replace(/[0-9a-f]{64}/g, '<sha>');
      });
    } finally { sg.server.close(); sb.server.close(); }
  });
  await reap(root);
  if (ownRoot && !ctx.keep) fs.rmSync(root, { recursive: true, force: true });
  return suite;
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  const a = parseArgs(process.argv.slice(2));
  const s = await runUpdate({ sophia: a.sophia && path.resolve(a.sophia), mcp: a.mcp && path.resolve(a.mcp), keep: a.keep });
  printMatrix(s.sorted());
  process.exit(s.sorted().some((r) => r.result === 'fail' || r.result === 'error') ? 1 : 0);
}
