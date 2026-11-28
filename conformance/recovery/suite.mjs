// The recovery suite: finding and restoring notes the 0.1.4 engine wiped,
// with the CLI's doctor --wiped, doc history, doc read --at and doc restore.
//
//   node conformance/recovery/suite.mjs --sophia <sophia> --engine <newest gardend> --old-engine <0.1.4 gardend>
//
// Notes are wiped with the old engine by scripts/make-wiped-note.mjs; the
// newest engine then serves the home, reached through a named door with an
// owner token. A second home that only the old engine ever opened shows the
// order rule (restore, then one pull).
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { spawn } from 'node:child_process';
import { toolEnv } from '../lib/engine.mjs';
import { makeRoot, reap, run, sleep } from '../lib/proc.mjs';
import { Suite, ensure, parseArgs, printMatrix, skip } from '../lib/runner.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const MAKER = path.resolve(here, '..', '..', 'scripts', 'make-wiped-note.mjs');
const parse = (s) => { try { return JSON.parse(s); } catch {} for (const l of String(s).trim().split('\n').reverse()) { try { return JSON.parse(l); } catch {} } return undefined; };
const said = (r) => `exit ${r.code ?? r.signal}; ${(r.stderr || r.stdout || '').trim().split('\n').slice(-1)[0]?.slice(0, 160) || 'no output'}`;
const sh = (bin, args, { env, cwd, input }) => new Promise((resolve) => {
  const c = spawn(bin, args, { env, cwd, stdio: ['pipe', 'pipe', 'pipe'] });
  let stdout = '', stderr = ''; c.stdout.on('data', (d) => { stdout += d; }); c.stderr.on('data', (d) => { stderr += d; });
  c.on('close', (code) => resolve({ code, stdout, stderr })); c.stdin.end(input ?? '');
});

export async function runRecovery(ctx) {
  const suite = new Suite('recovery', { tags: ['local'] });
  const why = !ctx.sophia ? 'needs --sophia' : !ctx.oldEngine || !fs.existsSync(ctx.oldEngine) ? 'needs --old-engine (the 0.1.4 engine that wipes)' : !fs.existsSync(MAKER) ? 'no scripts/make-wiped-note.mjs in this checkout' : '';
  if (why) { await suite.scenario('recovery', (t) => t.skip('recovery-suite', {}, why)); return suite; }
  const man = parse((await run(ctx.sophia, ['commands', '--json'], { env: { ...process.env, HOME: '/nonexistent' } })).stdout);
  const lacks = ['doc history', 'doc restore'].filter((v) => !(man?.commands || []).some((c) => c.path.join(' ') === v));
  if (lacks.length) { await suite.scenario('recovery', (t) => t.skip('recovery-suite', {}, `this sophia lacks ${lacks.join(', ')}`)); return suite; }
  const ownRoot = !ctx.root;
  const root = ctx.root || makeRoot('sophia-recovery-');
  fs.mkdirSync(root, { recursive: true });

  const home = path.join(root, 'home'); fs.mkdirSync(home, { recursive: true });
  const env = toolEnv(root, home, ctx.engine, { SOPHIA_MCP_NO_UPDATE_CHECK: '1', SOPHIA_MCP_GARDEN_BIN: ctx.engine });
  const go = (args, o = {}) => sh(ctx.sophia, args, { env: { ...env, ...(o.env || {}) }, cwd: root, input: o.input });
  const wipe = async (profile, text, then) => {
    const r = await run(process.execPath, [MAKER, ctx.oldEngine, profile, '--text', text, ...(then ? ['--then', then] : [])], { env: toolEnv(root, home, ctx.oldEngine), cwd: root, timeoutMs: 120000 });
    const j = parse(r.stdout);
    if (r.code !== 0 || !j?.documentId) throw new Error(`make-wiped-note: ${said(r)}`);
    return j;
  };

  await suite.scenario('recovery', async (t) => {
    const lost = { a: 'Remember the milk and the eggs.', b: 'The plan: ask Ana about the boat on Friday.', c: 'Adopted, but the words were gone.' };
    const profile = path.join(home, 'sophia');
    const wa = await wipe(profile, lost.a), wb = await wipe(profile, lost.b), wc = await wipe(profile, lost.c, ctx.engine);
    const up = await go(['up', '--json']);
    if (up.code !== 0) throw new Error(`sophia up (newest engine): ${said(up)}`);
    const port = parse(up.stdout)?.engine?.port;
    if ((await go(['door', 'add', 'here', `http://127.0.0.1:${port}`, '--json'])).code !== 0) throw new Error('door add');
    const owner = parse((await go(['token', 'new', '--label', 'recovery', '--role', 'owner', '--json'])).stdout)?.token;
    const D = ['--graph', 'garden', '--door', 'here'];
    const E = { env: { SOPHIA_TOKEN: owner } };

    // Before any restore: the ledger names the adoption; the default signal still flags it.
    const led = await go(['doctor', '--wiped', ...D, '--ledger', '--json'], E);
    const ledj = parse(led.stdout);
    await t.check('doctor-ledger-names-the-adopted-identity', {}, () => {
      const row = (ledj?.wiped || []).find((w) => w.documentId === wc.documentId);
      ensure(wc.resent?.adoptedIdentity, `setup: the newest engine did not adopt ${wc.documentId}'s identity (${JSON.stringify(wc.resent).slice(0, 100)})`);
      ensure(row && /adopt/i.test(JSON.stringify(row.signal)), `--ledger signal for the repaired note: ${JSON.stringify(row?.signal ?? ledj).slice(0, 160)}`);
      return String(row.signal).slice(0, 140);
    });
    const dflt = await go(['doctor', '--wiped', ...D, '--json'], E);
    const dj = parse(dflt.stdout);
    await t.check('a-repaired-note-is-still-flagged-by-the-default-signal', {}, () => {
      ensure((dj?.wiped || []).some((w) => w.documentId === wc.documentId), `doctor --wiped without --ledger does not flag the note 0.1.4 wiped and the newest engine repaired: ${JSON.stringify((dj?.wiped || []).map((w) => w.documentId))}`);
    });
    await t.check('doctor-wiped-lists-the-note-with-the-restore-command', {}, async () => {
      const text = await go(['doctor', '--wiped', ...D], E);
      const row = (dj?.wiped || []).find((w) => w.documentId === wb.documentId);
      ensure(dflt.code === 1 && text.code === 1, `doctor --wiped exits ${text.code} (json ${dflt.code}); expected 1 when notes are flagged`);
      ensure(row?.restoreFrom?.snapshotId, `no .wiped[].restoreFrom.snapshotId for ${wb.documentId}`);
      ensure(text.stdout.includes(`doc restore ${wb.documentId} --at ${row.restoreFrom.snapshotId}`), 'stdout does not carry the exact restore command');
      return `${(dj.wiped || []).length} flagged; the restore command is on stdout`;
    });
    const snapB = (dj?.wiped || []).find((w) => w.documentId === wb.documentId)?.restoreFrom?.snapshotId;
    await t.check('doc-history-marks-the-wipe', {}, async () => {
      const h = parse((await go(['doc', 'history', wb.documentId, ...D, '--json'], E)).stdout);
      ensure(h?.snapshots?.[0]?.wipe === true, `.snapshots[0].wipe is ${h?.snapshots?.[0]?.wipe}`);
    });
    await t.check('doc-read-at-prints-exactly-the-lost-text', {}, async () => {
      ensure(snapB, 'cannot judge: no snapshot');
      const r = await go(['doc', 'read', wb.documentId, '--at', snapB, ...D], E);
      ensure(r.code === 0 && r.stdout.trimEnd() === lost.b, `doc read --at: ${JSON.stringify(r.stdout)} (exit ${r.code})`);
    });
    await t.check('doc-restore-without-yes-previews-and-changes-nothing', {}, async () => {
      const r = await go(['doc', 'restore', wb.documentId, '--at', snapB, ...D], E);
      const now = await go(['doc', 'read', wb.documentId, ...D], E);
      ensure(r.code === 2 && r.stdout.includes(lost.b), `restore without --yes: ${said(r)}`);
      ensure(now.stdout.trim() === '', `the note changed: ${JSON.stringify(now.stdout)}`);
    });
    await t.check('restoring-an-empty-snapshot-is-refused', {}, async () => {
      const h = parse((await go(['doc', 'history', wb.documentId, ...D, '--json'], E)).stdout);
      const empty = h?.snapshots?.[0];
      ensure(empty?.wipe === true, 'setup: no empty snapshot at the top of the history');
      const r = await go(['doc', 'restore', wb.documentId, '--at', empty.snapshotId ?? empty.id, '--yes', ...D], E);
      ensure(r.code === 1, `restoring the empty snapshot: ${said(r)}`);
    });
    await t.check('doc-restore-yes-brings-the-text-back', {}, async () => {
      // --yes alone, on a note that is empty: the one case it replaces.
      const r = await go(['doc', 'restore', wb.documentId, '--at', snapB, '--yes', ...D, '--json'], E);
      const now = await go(['doc', 'read', wb.documentId, ...D], E);
      ensure(parse(r.stdout)?.applied === true, `restore --yes: ${said(r)}`);
      ensure(now.stdout.trimEnd() === lost.b, `doc read after the restore: ${JSON.stringify(now.stdout)}`);
    });
    // The confirm: a preview names its revision; --yes --revision <n> writes only while the note is at n.
    const snapA = (dj?.wiped || []).find((w) => w.documentId === wa.documentId)?.restoreFrom?.snapshotId;
    let pr;
    await t.check('doc-restore-preview-names-its-revision-and-the-confirming-command', {}, async () => {
      ensure(snapA, 'setup: no snapshot for the first note');
      const r = await go(['doc', 'restore', wa.documentId, '--at', snapA, ...D, '--json'], E);
      pr = parse(r.stdout);
      const n = pr?.replaces?.revision;
      ensure(r.code === 2 && pr, `preview: ${said(r)}`);
      ensure(Number.isInteger(n) && new RegExp(`--yes --revision ${n}$`).test(String(pr.confirm ?? '').trim()), `.confirm is ${JSON.stringify(pr.confirm)}, revision ${n}`);
      return `exit 2; .confirm ends with --yes --revision ${n}`;
    });
    const editText = 'An edit made after the preview.';
    await t.check('restore-refuses-after-a-concurrent-edit-since-the-preview', { known: 'restore-overwrites-concurrent-edit' }, async () => {
      ensure(pr?.replaces, 'setup: no preview');
      await go(['doc', 'write', wa.documentId, ...D], { ...E, input: `${editText}\n` });
      const r = await go(['doc', 'restore', wa.documentId, '--at', snapA, '--yes', '--revision', String(pr.replaces.revision), ...D], E);
      const now = (await go(['doc', 'read', wa.documentId, ...D], E)).stdout;
      ensure(r.code === 1 && /refused, nothing written/.test(r.stdout + r.stderr), `the preview's confirm after an edit: ${said(r)}`);
      ensure(now.includes(editText), `the edit is gone: the note reads ${JSON.stringify(now.slice(0, 60))}`);
      return `exit 1, refused, nothing written; the edit is kept`;
    });
    await t.check('restore-yes-alone-on-a-note-with-content-exits-1', {}, async () => {
      const r = await go(['doc', 'restore', wa.documentId, '--at', snapA, '--yes', ...D], E);
      const now = (await go(['doc', 'read', wa.documentId, ...D], E)).stdout;
      ensure(r.code === 1 && now.includes(editText), `--yes alone on a note with content: ${said(r)}; the note reads ${JSON.stringify(now.slice(0, 60))}`);
      return said(r);
    });
    // Put the other two back, then a pull, then the doctor.
    for (const w of [wa, wc]) {
      const snap = (dj.wiped.find((x) => x.documentId === w.documentId) || {}).restoreFrom?.snapshotId;
      if (snap) await go(['doc', 'restore', w.documentId, '--at', snap, '--yes', ...D], E);
    }
    await t.check('restore-then-pull-holds-on-the-newest-engine', {}, async () => {
      await go(['call', 'source_pull', '{"graphId":"garden"}', ...D, '--json'], E);
      const r = await go(['doc', 'read', wb.documentId, ...D], E);
      ensure(r.stdout.trimEnd() === lost.b, `after one pull the restored note reads ${JSON.stringify(r.stdout)}`);
    });
    await t.check('doctor-wiped-is-clean-after-the-restores', {}, async () => {
      const r = await go(['doctor', '--wiped', ...D, '--json'], E);
      ensure(r.code === 0, `doctor --wiped after restoring: ${said(r)} ${JSON.stringify((parse(r.stdout)?.wiped || []).map((w) => w.documentId))}`);
    });
    await t.check('a-note-emptied-on-purpose-is-not-flagged', {}, async () => {
      await go(['doc', 'write', 'on-purpose', ...D], { ...E, input: 'Shopping: bread\n' });
      await sleep(2000);
      await go(['doc', 'write', 'on-purpose', ...D], { ...E, input: '' });
      const r = await go(['doctor', '--wiped', ...D, '--ledger', '--json'], E);
      const j = parse(r.stdout);
      ensure(r.code === 0 && !(j?.wiped || []).some((w) => w.documentId === 'on-purpose'), `doctor flags it (exit ${r.code})`);
      ensure((j?.emptiedNotFlagged || []).some((w) => w.documentId === 'on-purpose'), 'not listed in .emptiedNotFlagged');
    });
    await go(['down', '--json']);

    // The order rule, on a home only the 0.1.4 engine has opened: there a
    // restore does not survive the next pull, so upgrade first, then restore.
    // This row passes while that holds; a failure means the rule no longer
    // needs stating.
    await t.check('order-rule-on-0-1-4-a-restore-does-not-survive-a-pull', {}, async () => {
      const h2 = path.join(root, 'home-old'); fs.mkdirSync(h2, { recursive: true });
      const w = await wipe(path.join(h2, 'sophia'), 'Only the old engine saw this.');
      const env2 = toolEnv(root, h2, ctx.oldEngine, { SOPHIA_MCP_NO_UPDATE_CHECK: '1', SOPHIA_MCP_GARDEN_BIN: ctx.oldEngine });
      const g2 = (args, input) => sh(ctx.sophia, args, { env: env2, cwd: root, input });
      try {
        await g2(['up', '--json']);
        const doc = parse((await g2(['doctor', '--wiped', '--graph', 'garden', '--json'])).stdout);
        const snap = (doc?.wiped || []).find((x) => x.documentId === w.documentId)?.restoreFrom?.snapshotId;
        ensure(snap, 'setup: doctor --wiped found nothing on the old engine');
        await g2(['doc', 'restore', w.documentId, '--at', snap, '--yes', '--graph', 'garden']);
        const before = (await g2(['doc', 'read', w.documentId, '--graph', 'garden'])).stdout.trimEnd();
        await g2(['call', 'source_pull', '{"graphId":"garden"}', '--graph', 'garden', '--json']);
        const after = (await g2(['doc', 'read', w.documentId, '--graph', 'garden'])).stdout.trimEnd();
        ensure(before === 'Only the old engine saw this.', `setup: the restore read back ${JSON.stringify(before)}`);
        ensure(after === '', `restored on the 0.1.4 engine, one source_pull later the note still reads ${JSON.stringify(after.slice(0, 60))}: the order rule may no longer need stating`);
        return 'restored, then one source_pull emptied it again: upgrade the engine first, then restore';
      } finally { await g2(['down', '--json']); }
    });
  });
  await reap(root);
  if (ownRoot && !ctx.keep) fs.rmSync(root, { recursive: true, force: true });
  return suite;
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  const a = parseArgs(process.argv.slice(2));
  const t0 = Date.now();
  const s = await runRecovery({ sophia: a.sophia && path.resolve(a.sophia), engine: path.resolve(a.engine), oldEngine: a['old-engine'] && path.resolve(a['old-engine']), keep: a.keep });
  printMatrix(s.sorted());
  console.log(`recovery suite wall-clock ${((Date.now() - t0) / 1000).toFixed(1)} s`);
  process.exit(s.sorted().some((r) => r.result === 'fail' || r.result === 'error') ? 1 : 0);
}
