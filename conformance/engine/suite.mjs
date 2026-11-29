// The engine suite: the engine's own command line and discovery record.
//
//   node conformance/engine/suite.mjs --engine <gardend>
//
// An engine that predates a behaviour fails that check with a reason that
// starts "engine predates this:", never with a harness error.
import fs from 'node:fs';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { pathToFileURL } from 'node:url';
import { alive, cleanEnv, enginesUnder, describeProc, freePort, listTree, makeRoot, readJson, reap, run, sleep, waitGone } from '../lib/proc.mjs';
import { Suite, ensure, fail, parseArgs, printMatrix } from '../lib/runner.mjs';
import { Engine } from '../lib/engine.mjs';

const PREDATES = 'engine predates this:';

/** Start `gardend cell` on a profile and free port; resolves once /health answers. */
async function startCell(ctx, root, profile) {
  const port = await freePort();
  const tmp = path.join(root, 'tmp'); fs.mkdirSync(tmp, { recursive: true });
  const env = cleanEnv({ HOME: path.join(root, 'home'), TMPDIR: tmp, GARDEN_PROFILE_DIR: profile, GARDEN_LOOPBACK_PORT: String(port) });
  fs.mkdirSync(env.HOME, { recursive: true });
  let stderr = '';
  const child = spawn(ctx.engine, ['cell'], { env, stdio: ['ignore', 'ignore', 'pipe'] });
  child.stderr.on('data', (d) => { stderr += d; if (stderr.length > 20000) stderr = stderr.slice(-20000); });
  let exited; child.on('exit', (code, signal) => { exited = { code, signal }; });
  const t0 = Date.now();
  while (Date.now() - t0 < 30000) {
    if (exited) break;
    try { if ((await fetch(`http://127.0.0.1:${port}/health`, { signal: AbortSignal.timeout(1000) })).ok) break; } catch {}
    await sleep(100);
  }
  let healthy = false;
  try { healthy = (await fetch(`http://127.0.0.1:${port}/health`, { signal: AbortSignal.timeout(1000) })).ok; } catch {}
  return { child, pid: child.pid, port, healthy, exited, stderr: () => stderr, ms: Date.now() - t0, record: path.join(profile, 'loopback.json') };
}

export async function runEngine(ctx) {
  const suite = new Suite('engine', { tags: ['local'] });
  const ownRoot = !ctx.root;
  const root = ctx.root || makeRoot('sophia-engine-');
  fs.mkdirSync(root, { recursive: true });

  await suite.scenario('verbs', async (t) => {
    // An unknown verb: exit 2, no process, no profile, nothing written.
    const vroot = path.join(root, 'unknown-verb');
    const home = path.join(vroot, 'home'), tmp = path.join(vroot, 'tmp');
    fs.mkdirSync(home, { recursive: true }); fs.mkdirSync(tmp, { recursive: true });
    const port = await freePort();
    // The port is pinned so an engine that boots anyway can never take a real one.
    const env = cleanEnv({ HOME: home, TMPDIR: tmp, GARDEN_LOOPBACK_PORT: String(port) });
    const r = await run(ctx.engine, ['conformance-no-such-verb'], { env, timeoutMs: 5000 });
    const left = enginesUnder(vroot, ctx.engine);
    const written = [...listTree(home), ...listTree(tmp).map((f) => `$TMPDIR/${f}`)];
    await reap(vroot);
    await t.check('unknown-verb-exits-2', { known: 'engine-round-1', ms: r.ms }, () => {
      const said = (r.stderr || '').trim().split('\n')[0].slice(0, 120);
      if (r.signal === 'SIGKILL') fail(`${PREDATES} an unknown verb booted an engine (still running after 5 s; it said: ${said})`);
      ensure(r.code === 2, `exit ${r.code}; it said: ${said}`);
      return said;
    });
    await t.check('unknown-verb-boots-nothing', { known: 'engine-round-1', ms: r.ms }, () => {
      ensure(left.length === 0, () => `${r.signal === 'SIGKILL' ? PREDATES + ' ' : ''}engine processes after an unknown verb: ${left.map(describeProc).join('; ')}`);
      ensure(written.length === 0, () => `${r.signal === 'SIGKILL' ? PREDATES + ' ' : ''}an unknown verb wrote: ${written.slice(0, 6).join(', ')}${written.length > 6 ? ` (+${written.length - 6})` : ''}`);
    });
  });

  await suite.scenario('cell', async (t) => {
    const croot = path.join(root, 'cell');
    const profile = path.join(croot, 'profile');
    const c = await startCell(ctx, croot, profile);
    const rec = readJson(c.record);
    await t.check('cell-verb-boots-and-answers-health', { known: 'engine-round-1', ms: c.ms }, () => {
      const ignored = /ignoring argument "cell"/.test(c.stderr());
      if (ignored) fail(`${PREDATES} "cell" is not a verb (gardend: ignoring argument "cell"; it booted ${c.healthy ? 'anyway' : 'nothing usable'})`);
      ensure(c.healthy, `no /health on port ${c.port} within 30 s${c.exited ? `; exited ${JSON.stringify(c.exited)}` : ''}`);
      ensure(rec?.pid === c.pid, `loopback.json names pid ${rec?.pid}, the cell is ${c.pid}`);
      return `port ${c.port}`;
    });
    await t.check('record-carries-engine-version-and-storage-format', { known: 'engine-round-1' }, () => {
      ensure(rec, 'no loopback.json to read');
      const missing = ['engineVersion', 'storageFormat'].filter((k) => rec[k] === undefined);
      ensure(missing.length === 0, `${PREDATES} the record has no ${missing.join(', ')}`);
      return `engineVersion ${rec.engineVersion}, storageFormat ${rec.storageFormat}` + (rec.engineCommit ? `, engineCommit ${rec.engineCommit}` : ', no engineCommit');
    });
    const t0 = Date.now();
    // A cell that already exited on its own was not stopped cleanly: say so, with its exit and last stderr line.
    const before = c.child.exitCode !== null || c.child.signalCode !== null ? { code: c.child.exitCode, signal: c.child.signalCode } : null;
    if (!before && alive(c.pid)) c.child.kill('SIGTERM');
    const gone = await waitGone(c.pid, 15000);
    await t.check('sigterm-removes-record', { known: 'engine-round-1', ms: Date.now() - t0 }, () => {
      if (before) fail(`the cell exited on its own (${JSON.stringify(before)}) before it could be sent SIGTERM; its last stderr line: ${c.stderr().trim().split('\n').slice(-1)[0]?.slice(0, 200)}`);
      ensure(gone, 'the cell did not exit within 15 s of SIGTERM');
      const old = /ignoring argument "cell"/.test(c.stderr()) ? `${PREDATES} ` : '';
      const left = fs.existsSync(c.record) ? readJson(c.record) : undefined;
      ensure(!fs.existsSync(c.record), `${old}loopback.json is still there after a clean stop (SIGTERM): it names pid ${left?.pid} (the cell was ${c.pid}); the cell ended with ${JSON.stringify({ code: c.child.exitCode, signal: c.child.signalCode })}; its last stderr line: ${c.stderr().trim().split('\n').slice(-1)[0]?.slice(0, 160)}`);
    });
    const k = await startCell(ctx, croot, profile);
    const t1 = Date.now();
    if (alive(k.pid)) k.child.kill('SIGKILL');
    await waitGone(k.pid, 5000);
    await t.check('kill9-leaves-record', { ms: Date.now() - t1 }, () => {
      ensure(k.healthy, `the second boot did not answer /health${k.exited ? `; exited ${JSON.stringify(k.exited)}` : ''}`);
      const j = readJson(k.record);
      ensure(j && j.pid === k.pid, `after kill -9 the record ${j ? `names pid ${j.pid}` : 'is gone'}; the cell was ${k.pid}`);
    });
    await reap(croot);
  });

  await suite.scenario('token', async (t) => {
    const troot = path.join(root, 'token');
    const profile = path.join(troot, 'profile');
    fs.mkdirSync(profile, { recursive: true });
    const env = cleanEnv({ HOME: path.join(troot, 'home'), TMPDIR: troot });
    const created = {};
    for (const flag of ['--profile', '--profile-dir']) {
      const label = `conf${flag.replace(/-/g, '_')}`;
      created[flag] = { label, r: await run(ctx.engine, ['token', 'create', '--label', label, '--grant', 'read-only', '--json', flag, profile], { env }) };
    }
    const list = await run(ctx.engine, ['token', 'list', '--json', '--profile-dir', profile], { env });
    for (const flag of ['--profile', '--profile-dir']) {
      const { label, r } = created[flag];
      await t.check(`token-create-accepts${flag}`, { known: flag === '--profile' ? 'engine-round-1' : undefined, ms: r.ms }, () => {
        const said = (r.stderr || r.stdout).trim().split('\n')[0].slice(0, 140);
        if (/unknown grant|--profile \(the same thing\)/.test(r.stderr)) fail(`${PREDATES} ${flag} is read as a grant (${said})`);
        ensure(r.code === 0, `exit ${r.code}: ${said}`);
        ensure(list.stdout.includes(label), `token list --profile-dir does not show ${label}: the token went elsewhere`);
      });
    }
    await reap(troot);
  });

  // Write fidelity: what a full-document XML write, an insert and a delete store (after the engine seat's
  // marks-roundtrip, xml-replace, dup-ids and restore-snapshot scripts).
  await suite.scenario('writes', async (t) => {
    const wroot = path.join(root, 'writes');
    const eng = new Engine({ bin: ctx.engine, root: wroot, home: path.join(wroot, 'home'), profile: path.join(wroot, 'profile'), name: 'writes' });
    await eng.start();
    try {
      const H = { authorization: `Bearer ${eng.key}`, 'content-type': 'application/json', accept: 'application/json, text/event-stream' };
      let n = 0;
      const call = async (name, args) => {
        const r = await fetch(eng.mcpUrl, { method: 'POST', headers: H, body: JSON.stringify({ jsonrpc: '2.0', id: ++n, method: 'tools/call', params: { name, arguments: { graphId: 'g', ...args } } }) });
        const j = await r.json();
        if (j.error) return { rpcError: j.error };
        if (j.result?.isError) return { rpcError: { message: String(j.result?.content?.[0]?.text ?? '').slice(0, 200) } };
        return j.result?.structuredContent ?? JSON.parse(j.result?.content?.[0]?.text ?? 'null');
      };
      await call('create_graph', { graph_id: 'g', title: 'G' });
      const read = async (d) => (await call('read_document', { documentId: d }))?.content ?? '';
      const ids = (x) => [...String(x).matchAll(/data-block-id="([^"]+)"/g)].map((m) => m[1]);
      const twice = (x) => { const a = ids(x); return a.filter((v, i) => a.indexOf(v) !== i); };
      const p = (id, text) => `<paragraph data-block-id="${id}">${text}</paragraph>`;

      await t.check('xml-write-over-content-keeps-marks-whole', { known: 'write-splits-marks' }, async () => {
        const bad = [];
        for (const [i, mark] of ['bold', 'italic', 'code', 'strike', 'underline'].entries()) {
          const xml = `<paragraph data-block-id="block-m${i}">Some <${mark}>${mark} text</${mark}> and <${mark}>code</${mark}>.</paragraph>`;
          for (const [k, over] of [null, 'other words entirely', 'Some code and code.'].entries()) {
            const doc = `marks-${i}-${k}`;
            if (over) await call('write_document', { document_id: doc, content: over });
            await call('write_document', { document_id: doc, content: xml, format: 'xml' });
            const back = await read(doc);
            if (back !== xml) bad.push(`${mark} over ${over ? JSON.stringify(over) : 'nothing'}: ${back.slice(0, 120)}`);
          }
        }
        ensure(!bad.length, `${bad.length} of 15 round-trips differ; first: ${bad[0]}`);
        return 'bold, italic, code, strike and underline round-trip whole, fresh and over content';
      });
      const target = p('block-aaaa0001', 'first') + p('block-aaaa0002', 'second');
      const replaced = {};
      for (const [k, first] of [['same-id', p('block-aaaa0001', '')], ['other-id', p('block-zzzz0009', '')], ['content', p('block-zzzz0009', 'old') + p('block-zzzz0008', 'older')], ['new', null]]) {
        const doc = `rep-${k}`;
        if (first) await call('write_document', { document_id: doc, content: first, format: 'xml' });
        await call('write_document', { document_id: doc, content: target, format: 'xml' });
        replaced[k] = await read(doc);
      }
      await t.check('xml-write-replaces-empty-only-note', { known: 'xml-write-keeps-empty-block' }, () => {
        const bad = Object.entries(replaced).filter(([, back]) => back !== target);
        ensure(!bad.length, `a full XML write over ${bad.map(([k, b]) => `${k} left ${b.slice(0, 140)}`).join('; ')}`);
        return 'replaced exactly over an empty block (same id, other id), over content and on a new note';
      });
      await t.check('no-write-stores-a-block-id-twice', { known: 'xml-write-keeps-empty-block' }, async () => {
        const seen = {};
        for (const [k, back] of Object.entries(replaced)) seen[`xml write over ${k}`] = back;
        await call('write_document', { document_id: 'x1', content: p('block-dup1', 'a') + p('block-dup1', 'b'), format: 'xml' });
        seen['xml write naming one id twice'] = await read('x1');
        await call('write_document', { document_id: 'x2', tiptapJson: { type: 'doc', content: [
          { type: 'paragraph', attrs: { 'data-block-id': 'block-dup2' }, content: [{ type: 'text', text: 'a' }] },
          { type: 'paragraph', attrs: { 'data-block-id': 'block-dup2' }, content: [{ type: 'text', text: 'b' }] }] } });
        seen['tiptapJson write naming one id twice'] = await read('x2');
        await call('write_document', { document_id: 'x3', content: p('block-have', 'a'), format: 'xml' });
        await call('insert_blocks', { documentId: 'x3', content: p('block-have', 'again'), format: 'xml' });
        seen['insert_blocks with an id already present'] = await read('x3');
        await call('write_document', { document_id: 'x4', content: p('block-u1', 'a') + p('block-u2', 'b'), format: 'xml' });
        await call('update_blocks', { documentId: 'x4', blockId: 'block-u1', content: p('block-u2', 'c'), format: 'xml' });
        seen['update_blocks giving a block a present id'] = await read('x4');
        await call('insert_blocks', { documentId: 'x4', content: p('block-n1', 'n') + p('block-n1', 'm'), format: 'xml' });
        seen['insert_blocks naming one new id twice'] = await read('x4');
        const bad = Object.entries(seen).filter(([, x]) => twice(x).length).map(([k, x]) => `${k} (${[...new Set(twice(x))].join(', ')})`);
        ensure(!bad.length, `block ids stored twice: ${bad.join('; ')}`);
        return `${Object.keys(seen).length} writes, every block id once`;
      });
      await t.check('insert-held-id-receipt-or-refusal', { known: 'insert-drops-held-id-silently' }, async () => {
        await call('write_document', { document_id: 'held', content: p('block-held', 'kept text'), format: 'xml' });
        const before = await read('held');
        const same = await call('insert_blocks', { documentId: 'held', content: p('block-held', 'kept text'), format: 'xml' });
        const mid = await read('held');
        const other = await call('insert_blocks', { documentId: 'held', content: p('block-held', 'other text'), format: 'xml' });
        const after = await read('held');
        const sameSays = JSON.stringify(same);
        ensure(!same?.rpcError && /block-contract existing id/.test(sameSays) && sameSays.includes('block-held'), `the same text under the held id: ${sameSays.slice(0, 200)}`);
        ensure(other?.rpcError && String(other.rpcError.message).includes('block-held') && /nothing was inserted/.test(other.rpcError.message), `other text under the held id: ${JSON.stringify(other).slice(0, 200)}`);
        ensure(mid === before && after === before, `the document changed: ${after.slice(0, 120)}`);
        return 'same text: a receipt, nothing added; other text: refused naming the id; the document unchanged';
      });
      await t.check('delete-blocks-refuses-stale-expected-revision', { known: 'delete-blocks-ignores-revision' }, async () => {
        const d = await call('read_document', { documentId: 'rep-content' });
        const del = await call('delete_blocks', { documentId: 'rep-content', blockIds: ['block-aaaa0002'], expectedRevision: d.revision - 1 });
        const after = await read('rep-content');
        ensure(del?.rpcError && after.includes('block-aaaa0002'), `delete_blocks with expectedRevision ${d.revision - 1} (the note is at ${d.revision}): ${del?.rpcError ? 'refused' : 'applied'}; the block is ${after.includes('block-aaaa0002') ? 'still there' : 'gone'}`);
        return `refused: ${String(del.rpcError.message).slice(0, 100)}`;
      });
      await t.check('snapshot-restore-equals-the-snapshot', { known: 'snapshot-restore-inexact' }, async () => {
        await call('write_document', { document_id: 'snap', title: 'Restore me', format: 'markdown', content: '# A heading\n\nSome **bold** and *italic* text with `code`.\n\n- first item\n- second item\n\n- [x] a done task\n' });
        await call('write_document', { document_id: 'snap', content: 'emptied' });
        const hist = await call('get_document_history', { documentId: 'snap' });
        let snap = null;
        for (const s of hist?.snapshots || []) { const r = await call('read_document_at_snapshot', { documentId: 'snap', snapshotId: s.snapshotId }); if (r?.tiptapXml?.includes('A heading')) { snap = r; break; } }
        ensure(snap, 'no snapshot answers its stored document as XML (.tiptapXml)');
        const cur = await call('read_document', { documentId: 'snap' });
        const w = await call('write_document', { document_id: 'snap', title: snap.title, content: snap.tiptapXml, format: 'xml', expectedRevision: cur.revision });
        const after = await read('snap');
        ensure(!w?.rpcError, `the restore write: ${w?.rpcError?.message}`);
        ensure(ids(after).join() === ids(snap.tiptapXml).join(), `block ids: snapshot [${ids(snap.tiptapXml)}], restored [${ids(after)}]`);
        ensure(after === snap.tiptapXml, `the restored XML differs from the snapshot's: ${after.slice(0, 120)}`);
        return `${ids(after).length} block ids and the XML equal the snapshot's`;
      });
    } finally { await eng.stop(); }
  });

  await reap(root);
  if (ownRoot && !ctx.keep) fs.rmSync(root, { recursive: true, force: true });
  return suite;
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  const a = parseArgs(process.argv.slice(2));
  if (!a.engine) { console.error('usage: node conformance/engine/suite.mjs --engine <gardend>'); process.exit(2); }
  const t0 = Date.now();
  const s = await runEngine({ engine: path.resolve(a.engine), keep: a.keep });
  printMatrix(s.sorted());
  console.log(`engine suite wall-clock ${((Date.now() - t0) / 1000).toFixed(1)} s`);
  process.exit(s.sorted().some((r) => r.result === 'fail' || r.result === 'error') ? 1 : 0);
}
