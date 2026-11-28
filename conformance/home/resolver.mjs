// The resolver group: one home rule, implemented by the client and (soon) the
// engine, checked case by case from resolver-cases.json.
//   client: sophia home --json [--profile-dir <flag>]
//   engine: gardend home --json [--profile <flag>]   (when the engine has the verb)
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { cleanEnv, freePort, listTree, reap, run } from '../lib/proc.mjs';
import { ensure, fail, skip } from '../lib/runner.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
export const resolverCases = () => JSON.parse(fs.readFileSync(path.join(here, 'resolver-cases.json'), 'utf8'));

/** Build a case's world under `home`; returns the env for it. */
function buildWorld(c, home) {
  fs.mkdirSync(home, { recursive: true });
  for (const d of c.dirs || []) fs.mkdirSync(path.join(home, d), { recursive: true });
  for (const f of c.files || []) { fs.mkdirSync(path.dirname(path.join(home, f)), { recursive: true }); fs.writeFileSync(path.join(home, f), ''); }
  const sub = (v) => v.replaceAll('$HOME', home);
  const env = { HOME: home };
  for (const [k, v] of Object.entries(c.env || {})) env[k] = sub(v);
  return { env, flag: c.flag && sub(c.flag) };
}

function parseOut(r) {
  try { return JSON.parse(r.stdout); } catch {}
  for (const line of r.stdout.trim().split('\n').reverse()) { try { return JSON.parse(line); } catch {} }
  return undefined;
}

/** Does this engine have a `home` verb? Never lets an old engine boot for long. */
export async function engineHasHomeVerb(engine, root) {
  const d = path.join(root, 'probe');
  fs.mkdirSync(path.join(d, 'home'), { recursive: true }); fs.mkdirSync(path.join(d, 'tmp'), { recursive: true });
  const env = cleanEnv({ HOME: path.join(d, 'home'), TMPDIR: path.join(d, 'tmp'), GARDEN_LOOPBACK_PORT: String(await freePort()) });
  const r = await run(engine, ['home', '--json'], { env, timeoutMs: 5000 });
  await reap(d);
  if (r.signal === 'SIGKILL') return { has: false, why: 'engine has no home verb yet (`gardend home` booted an engine instead)' };
  if (r.code !== 0 || !parseOut(r)) return { has: false, why: `engine has no home verb yet (\`gardend home --json\`: exit ${r.code}; ${(r.stderr || r.stdout).trim().split('\n')[0].slice(0, 100)})` };
  return { has: true };
}

/** Add the resolver rows to scenario `t`. ctx: { sophia, engine, root } */
export async function resolverGroup(t, ctx) {
  const { cases, rules } = resolverCases();
  const root = path.join(ctx.root, 'resolver');
  fs.mkdirSync(root, { recursive: true });
  if (!ctx.sophia) {
    await t.skip('resolver-client', {}, 'no --sophia given: the client side runs `sophia home --json`');
  }
  const eng = await engineHasHomeVerb(ctx.engine, root);
  const seen = new Set();
  const clientSaid = {};
  let i = 0;
  for (const c of cases) {
    const dir = path.join(root, String(i++));
    for (const side of ['client', 'engine']) {
      if (side === 'client' && !ctx.sophia) continue;
      const name = `resolver-${side}-${c.name}`;
      if (side === 'engine' && !eng.has) { await t.skip(name, {}, eng.why); continue; }
      const home = path.join(dir, side, 'home');
      const { env, flag } = buildWorld(c, home);
      const before = listTree(home).join('\n');
      const args = side === 'client'
        ? ['home', '--json', ...(flag ? ['--profile-dir', flag] : [])]
        : ['home', '--json', ...(flag ? ['--profile', flag] : [])];
      const bin = side === 'client' ? ctx.sophia : ctx.engine;
      // cleanEnv strips every GARDEN_*/SOPHIA_MCP_*/XDG_DATA_HOME; the case adds its own back.
      const base = cleanEnv({ TMPDIR: dir });
      delete base.SOPHIA_HOME;
      const r = await run(bin, args, { env: { ...base, ...env }, cwd: dir, timeoutMs: 10000 });
      await t.check(name, { ms: r.ms }, () => {
        ensure(r.code === 0, `${path.basename(bin)} ${args.join(' ')}: exit ${r.code ?? r.signal}; ${(r.stderr || '').trim().split('\n')[0].slice(0, 120)}`);
        const j = parseOut(r);
        ensure(j && j.home && j.rule, `no {home, rule} JSON: ${r.stdout.trim().slice(0, 120)}`);
        const rel = path.relative(home, j.home) || '.';
        const got = `${j.rule} -> ${rel.startsWith('..') ? j.home : `~/${rel}`}`;
        if (side === 'client') { seen.add(j.rule); clientSaid[c.name] = got; }
        const other = side === 'engine' ? `; the client said ${clientSaid[c.name] ?? '(not run)'}` : '';
        ensure(j.rule === c.expect.rule && rel === c.expect.dir, `expected ${c.expect.rule} -> ~/${c.expect.dir}; the ${side} said ${got}${other}`);
        if (side === 'engine' && clientSaid[c.name]) ensure(got === clientSaid[c.name], `the engine said ${got}; the client said ${clientSaid[c.name]}`);
        const after = listTree(home).join('\n');
        ensure(before === after, 'resolving the home created or removed files');
        return `${j.rule} -> ~/${rel}`;
      });
    }
  }
  if (ctx.sophia) {
    await t.check('resolver-cases-cover-every-client-rule', {}, () => {
      const missing = rules.filter((r) => !seen.has(r));
      const unknown = [...seen].filter((r) => !rules.includes(r));
      ensure(!unknown.length, `the client printed rule ids the cases do not know: ${unknown}`);
      ensure(!missing.length, `no case produced: ${missing}`);
      return `${rules.length} rules, ${cases.length} cases`;
    });
  }
  await reap(root);
}
