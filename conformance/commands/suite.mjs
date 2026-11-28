// The commands suite: `sophia commands --json` against the run's own checks.
//
//   node conformance/commands/suite.mjs --sophia <sophia> [--records run.jsonl]
//
// Shape (sophia.commands/1):
//   {"schema":"sophia.commands/1","version":"<v>","commands":[{"path":["graph","ls"],
//    "summary":"…","hosts":["local","door"],"json":true,"exitCodes":[0,1,3,4],
//    "proofs":["door/<check name>"]}]}
// A proof id is <suite>/<check>; `door` means the run's native door
// (door[native]), as in demonstrations.json. Skips with a plain note when the
// binary has no `commands` verb.
import fs from 'node:fs';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { cleanEnv, makeRoot, reap, run } from '../lib/proc.mjs';
import { Suite, ensure, parseArgs, printMatrix } from '../lib/runner.mjs';

const parse = (s) => { try { return JSON.parse(s); } catch {} return undefined; };

/** Verbs safe to run with --json in an empty HOME: they read, start nothing, write nothing. */
export const SAFE_JSON_VERBS = [['home'], ['status'], ['doctor'], ['door', 'ls'], ['logs']];

/** Subcommand names from clap's `--help` "Commands:" section (minus `help`). */
function helpVerbs(text) {
  const lines = text.split('\n');
  const i = lines.findIndex((l) => /^Commands:/.test(l.trim()));
  if (i < 0) return [];
  const out = [];
  for (const l of lines.slice(i + 1)) {
    if (!/^\s{2,}\S/.test(l)) break;
    const name = l.trim().split(/\s+/)[0];
    if (name && name !== 'help') out.push(name);
  }
  return out;
}

/** records: the run's check rows (for proofs). doorSuite: the name `door/` resolves to. */
export async function runCommands(ctx) {
  const suite = new Suite('commands', { tags: ['local'] });
  if (!ctx.sophia) { await suite.scenario('commands', (t) => t.skip('commands-suite', {}, 'no --sophia given')); return suite; }
  const ownRoot = !ctx.root;
  const root = ctx.root || makeRoot('sophia-commands-');
  const home = path.join(root, 'home'); fs.mkdirSync(home, { recursive: true });
  const env = cleanEnv({ HOME: home, TMPDIR: root, SOPHIA_MCP_LOCAL_PORT: '0', SOPHIA_MCP_NO_UPDATE_CHECK: '1', PATH: '/usr/bin:/bin' });
  const go = (args) => run(ctx.sophia, args, { env, cwd: root, timeoutMs: 20000 });
  const m = await go(['commands', '--json']);
  const man = parse(m.stdout);
  if (m.code !== 0 && !man) {
    await suite.scenario('commands', (t) => t.skip('commands-suite', {}, `this sophia has no \`commands\` verb yet (sophia commands --json: exit ${m.code})`));
    await reap(root); if (ownRoot) fs.rmSync(root, { recursive: true, force: true });
    return suite;
  }
  await suite.scenario('commands', async (t) => {
    const cmds = Array.isArray(man?.commands) ? man.commands : [];
    const id = (c) => (c.path || []).join(' ');
    await t.check('manifest-parses-with-schema', { ms: m.ms }, () => {
      ensure(man, `sophia commands --json printed no JSON: exit ${m.code}`);
      ensure(man.schema === 'sophia.commands/1', `schema ${JSON.stringify(man.schema)}`);
      ensure(cmds.length, 'no commands');
      const bad = cmds.filter((c) => !Array.isArray(c.path) || !c.path.length || typeof c.summary !== 'string' || !Array.isArray(c.hosts) || typeof c.json !== 'boolean' || !Array.isArray(c.exitCodes) || !Array.isArray(c.proofs));
      ensure(!bad.length, `${bad.length} entries miss a field: ${bad.map(id).join(', ')}`);
      return `version ${man.version}, ${cmds.length} verbs`;
    });

    const byId = new Map((ctx.records || []).map((r) => [`${r.suite}/${r.check}`, r]));
    const resolve = (p) => { const [s, ...rest] = p.split('/'); return byId.get(`${s === 'door' ? ctx.doorSuite || 'door[native]' : s}/${rest.join('/')}`); };
    await t.check('every-proof-names-a-passing-check', {}, () => {
      ensure(ctx.records, 'cannot judge: no run records given (run under prove.mjs, or pass --records <jsonl>)');
      // A proof in a suite this run skipped as a whole (no binary, no
      // archive, no vehicle) cannot be checked here; it is named, not failed.
      const skippedSuites = new Set((ctx.records || []).filter((r) => r.result === 'skip' && /-suite$/.test(r.check)).map((r) => r.suite));
      const suiteOf = (p) => { const s0 = p.split('/')[0]; return s0 === 'door' ? ctx.doorSuite || 'door[native]' : s0; };
      const all0 = cmds.flatMap((c) => c.proofs.map((p) => ({ verb: id(c), p, r: resolve(p) })));
      const ranSuites = new Set((ctx.records || []).map((r) => r.suite));
      // A proof in a suite this run skipped as a whole, or did not run at all
      // (--only), cannot be checked here: it is named, not failed.
      // So is a row that skipped in a suite whose inputs this run lacks (it says so with its own <suite>-suite skip,
      // as chat does when it runs only the rows that need no chat inputs). Any other skip still counts as not passing.
      const notHere = all0.filter((x) => (!x.r || x.r.result === 'skip') && (skippedSuites.has(suiteOf(x.p)) || !ranSuites.has(suiteOf(x.p))));
      const all = all0.filter((x) => !notHere.includes(x));
      const missing = all.filter((x) => !x.r), red = all.filter((x) => x.r && x.r.result !== 'pass');
      ensure(!missing.length && !red.length,
        [missing.length && `no such check in this run: ${missing.map((x) => `${x.verb} -> ${x.p}`).join(', ')}`,
          red.length && `not passing: ${red.map((x) => `${x.verb} -> ${x.p} (${x.r.result})`).join(', ')}`].filter(Boolean).join('; '));
      return `${all.length} proofs, all passing` + (notHere.length ? `; ${notHere.length} not checkable in this run (suite skipped or not run): ${notHere.map((x) => `${x.verb} -> ${x.p}`).join(', ')}` : '');
    });

    const unproven = cmds.filter((c) => !c.proofs?.length).map(id);
    // A standing rule, not a defect label: the row fails, unlabelled, the moment any verb lacks a proof.
    await t.check('every-verb-has-a-proof', {}, () => {
      ensure(!unproven.length, `${unproven.length} verbs with no proofs: ${unproven.join(', ')}`);
      return `${cmds.length} verbs, each names a proof`;
    });

    await t.check('help-names-exactly-the-manifest-verbs', {}, async () => {
      const top = helpVerbs((await go(['--help'])).stdout);
      const want = [...new Set(cmds.map((c) => c.path[0]))];
      const diffs = [];
      const cmp = (where, have, need) => {
        const extra = have.filter((v) => !need.includes(v)), lack = need.filter((v) => !have.includes(v));
        if (extra.length || lack.length) diffs.push(`${where}: help only [${extra}], manifest only [${lack}]`);
      };
      cmp('sophia --help', top, want);
      for (const g of want) {
        const subs = cmds.filter((c) => c.path[0] === g && c.path.length > 1).map((c) => c.path[1]);
        if (!subs.length) continue;
        cmp(`sophia ${g} --help`, helpVerbs((await go([g, '--help'])).stdout), [...new Set(subs)]);
      }
      ensure(!diffs.length, diffs.join('; '));
      return `${want.length} top-level verbs agree`;
    });

    await t.check('json-verbs-print-json', {}, async () => {
      const ran = [], bad = [];
      for (const c of cmds.filter((c) => c.json && SAFE_JSON_VERBS.some((s) => s.join(' ') === id(c)))) {
        const r = await go([...c.path, '--json']);
        ran.push(`${id(c)} (exit ${r.code})`);
        if (!parse(r.stdout)) bad.push(`${id(c)}: not JSON (exit ${r.code}) ${r.stdout.slice(0, 60)}`);
        else if (!c.exitCodes.includes(r.code)) bad.push(`${id(c)}: exit ${r.code} not among ${JSON.stringify(c.exitCodes)}`);
      }
      ensure(!bad.length, bad.join('; '));
      return `ran: ${ran.join(', ') || 'none of the safe verbs is marked json'}`;
    });
  });
  await reap(root);
  if (ownRoot && !ctx.keep) fs.rmSync(root, { recursive: true, force: true });
  return suite;
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  const a = parseArgs(process.argv.slice(2));
  const records = a.records ? fs.readFileSync(a.records, 'utf8').trim().split('\n').map((l) => JSON.parse(l)).filter((r) => !r.type) : undefined;
  const s = await runCommands({ sophia: a.sophia && path.resolve(a.sophia), records, doorSuite: a['door-suite'] });
  printMatrix(s.sorted());
  process.exit(s.sorted().some((r) => r.result === 'fail' || r.result === 'error') ? 1 : 0);
}
