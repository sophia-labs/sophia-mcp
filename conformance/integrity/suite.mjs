// The integrity suite: a confirmed create keeps the identity the client
// asked for, and nothing confirmed is wiped by a re-sent create.
//
//   node conformance/integrity/suite.mjs --engine <gardend> [--old-engine <older gardend>] [--creates 12]
//
// After two reproduction scripts from the app and engine seats: push-then-blob.mjs (the identity window) and
// damage-then-open.mjs (the wipe), cut down to what a check needs.
import fs from 'node:fs';
import path from 'node:path';
import { randomUUID } from 'node:crypto';
import { pathToFileURL } from 'node:url';
import { Engine } from '../lib/engine.mjs';
import { makeRoot, reap, sleep } from '../lib/proc.mjs';
import { Suite, ensure, parseArgs, printMatrix, skip } from '../lib/runner.mjs';

const GRAPH = 'garden';

/** An engine on `profile` with the helpers the checks need. */
async function open(bin, root, profile, name, envExtra) {
  const eng = new Engine({ bin, root, home: path.join(root, 'home'), profile, name, envExtra });
  await eng.start();
  const H = { authorization: `Bearer ${eng.key}`, 'content-type': 'application/json', accept: 'application/json, text/event-stream' };
  let id = 0;
  const call = async (tool, args) => {
    const r = await fetch(`${eng.base}/mcp`, { method: 'POST', headers: H, body: JSON.stringify({ jsonrpc: '2.0', id: ++id, method: 'tools/call', params: { name: tool, arguments: args } }) });
    const j = await r.json();
    if (j.error) return { rpcError: j.error };
    return j.result?.structuredContent ?? JSON.parse(j.result?.content?.[0]?.text ?? 'null');
  };
  const blob = async (doc) => {
    const g = await fetch(`${eng.base}/documents/${GRAPH}/${encodeURIComponent(doc)}/blob`, { headers: H, cache: 'no-store' });
    await g.arrayBuffer();
    return { status: g.status, inc: g.headers.get('x-document-incarnation') };
  };
  const content = async (doc) => (await call('read_document', { graphId: GRAPH, documentId: doc, format: 'markdown' }))?.content;
  // An editor: the document's room over websocket, with the identity it holds; synced on the first message.
  const room = (doc, inc) => new Promise((resolve) => {
    const ws = new WebSocket(`${eng.base.replace(/^http/, 'ws')}/hocuspocus/docs/${GRAPH}/${encodeURIComponent(doc)}?document_incarnation=${inc}`, [`bearer.${eng.key}`]);
    ws.binaryType = 'arraybuffer';
    let settled = false;
    const end = (v) => { if (!settled) { settled = true; clearTimeout(timer); resolve(v); } };
    const timer = setTimeout(() => end({ ok: false, why: 'timeout' }), 5000);
    ws.onopen = () => ws.send(new Uint8Array([0, 0, 1, 0]));
    ws.onmessage = () => end({ ok: true, close: () => ws.close() });
    ws.onerror = () => end({ ok: false, why: 'refused' });
    ws.onclose = () => end({ ok: false, why: 'closed' });
  });
  return { eng, call, blob, content, room };
}

const treeBytes = (d) => { let n = 0; const walk = (x) => { for (const e of fs.readdirSync(x, { withFileTypes: true })) { const p = path.join(x, e.name); try { if (e.isDirectory()) walk(p); else n += fs.statSync(p).size; } catch {} } }; try { walk(d); } catch {} return n; };
const createOp = (documentId) => ({ kind: 'documentLifecycle', operationId: `int-${randomUUID()}`, action: 'create', documentId, title: documentId, newDocumentIncarnation: randomUUID() });
const receipt = (res) => res?.receipts?.[0]?.status;

export async function runIntegrity(ctx) {
  const suite = new Suite('integrity', { tags: ['both'] });
  const ownRoot = !ctx.root;
  const root = ctx.root || makeRoot('sophia-integrity-');
  fs.mkdirSync(root, { recursive: true });
  const n = Number(ctx.creates || 12);

  await suite.scenario('integrity', async (t) => {
    // ---- (a) and (b): reads while a create is in flight, then the blob.
    const e = await open(ctx.engine, path.join(root, 'window'), path.join(root, 'window', 'profile'), 'engine');
    await e.call('create_graph', { graph_id: GRAPH, title: 'Garden' });
    const gi = (await e.call('source_pull', { graphId: GRAPH }))?.graphIncarnation;
    const tally = { other: 0, notApplied: 0, blobOther: 0, blobMissing: 0 };
    const t0 = Date.now();
    for (let i = 0; i < n; i++) {
      const op = createOp(`doc-int-${i}-${randomUUID().slice(0, 6)}`);
      let done = false;
      const push = e.call('source_push', { graphId: GRAPH, graphIncarnation: gi, operations: [op] }).finally(() => { done = true; });
      while (!done) { const b = await e.blob(op.documentId); if (b.status === 200 && b.inc !== op.newDocumentIncarnation) tally.other++; }
      const res = await push;
      if (!(res?.ok === true && receipt(res) === 'applied')) tally.notApplied++;
      const after = await e.blob(op.documentId);
      if (after.status !== 200) tally.blobMissing++; else if (after.inc !== op.newDocumentIncarnation) tally.blobOther++;
      if (i === 0) tally.first = `push ok=${res?.ok} receipt=${receipt(res)}`;
    }
    const ms = Date.now() - t0;
    await t.check('create-keeps-the-asked-identity-under-reads', { known: 'create-identity-window', ms }, () => {
      ensure(gi, 'setup: source_pull gave no graph incarnation');
      ensure(tally.other === 0 && tally.notApplied === 0, `${n} creates with the blob read while each was in flight: ${tally.other} reads saw an identity the client did not ask for; ${tally.notApplied} pushes not applied (first: ${tally.first})`);
      return `${n} creates, every push applied, no foreign identity seen`;
    });
    await t.check('acknowledged-create-blob-carries-the-identity', { known: 'create-identity-window' }, () => {
      ensure(tally.blobOther === 0 && tally.blobMissing === 0, `after the push answered: ${tally.blobOther} blobs carry another identity, ${tally.blobMissing} are missing`);
    });
    // ---- (c'): a re-send of an acknowledged create keeps the content written since.
    await t.check('resent-acknowledged-create-keeps-content', {}, async () => {
      const op = createOp(`doc-resend-${randomUUID().slice(0, 6)}`);
      const r1 = await e.call('source_push', { graphId: GRAPH, graphIncarnation: gi, operations: [op] });
      ensure(receipt(r1) === 'applied', `setup: the create was not applied (${receipt(r1)})`);
      const w = await e.call('write_document', { graphId: GRAPH, document_id: op.documentId, content: 'written after the create' });
      ensure(w?.success, 'setup: write_document failed');
      const r2 = await e.call('source_push', { graphId: GRAPH, graphIncarnation: gi, operations: [op] });
      const c = await e.content(op.documentId);
      ensure(String(c).includes('written after the create'), `after re-sending the acknowledged create (receipt ${receipt(r2)}): content ${JSON.stringify(c)}`);
      return `re-send receipt ${receipt(r2)}${r2?.receipts?.[0]?.duplicate ? ' (duplicate)' : ''}; content kept`;
    });
    await e.eng.stop();

    // ---- (c) with (d): a damaged create (made by an older engine), then a re-send here.
    await t.check('resent-stuck-create-keeps-content', { known: 'create-resend-wipes' }, async () => {
      if (!ctx.oldEngine || !fs.existsSync(ctx.oldEngine)) skip('no --old-engine given: a stuck create cannot be made by racing a fixed engine');
      const droot = path.join(root, 'damage'), profile = path.join(droot, 'profile');
      let o = await open(ctx.oldEngine, droot, profile, 'old');
      await o.call('create_graph', { graph_id: GRAPH, title: 'Garden' });
      const dgi = (await o.call('source_pull', { graphId: GRAPH }))?.graphIncarnation;
      let damaged, op;
      for (let tries = 0; tries < 20 && !damaged; tries++) {
        op = createOp(`doc-damaged-${randomUUID().slice(0, 6)}`);
        let done = false;
        const push = o.call('source_push', { graphId: GRAPH, graphIncarnation: dgi, operations: [op] }).finally(() => { done = true; });
        while (!done) await o.blob(op.documentId);
        const res = await push;
        const b = await o.blob(op.documentId);
        if (b.status === 200 && b.inc !== op.newDocumentIncarnation && !(res?.ok && receipt(res) === 'applied')) damaged = true;
      }
      if (!damaged) { await o.eng.stop(); skip('the --old-engine did not leave a stuck create in 20 tries (it may already be fixed)'); }
      const w = await o.call('write_document', { graphId: GRAPH, document_id: op.documentId, content: 'written under the foreign identity' });
      await o.eng.stop();
      ensure(w?.success, 'setup: the old engine would not write the damaged document');
      const ne = await open(ctx.engine, droot, profile, 'engine');
      try {
        const before = await ne.content(op.documentId);
        const again = await ne.call('source_push', { graphId: GRAPH, graphIncarnation: dgi, operations: [op] });
        const after = await ne.content(op.documentId);
        ensure(String(before).includes('written under the foreign identity'), `setup: the reopened document reads ${JSON.stringify(before)}`);
        ensure(String(after).includes('written under the foreign identity'), `one re-send of the stuck create (receipt ${receipt(again)}) left the content ${JSON.stringify(after)}`);
        return `damaged with the older engine; re-send receipt ${receipt(again)}; content kept`;
      } finally { await ne.eng.stop(); }
    });
    // ---- recreate: an applied recreate re-sent is a duplicate; a stuck one re-sent keeps the content.
    await t.check('resent-applied-recreate-keeps-content', {}, async () => {
      const re = await open(ctx.engine, path.join(root, 'recreate'), path.join(root, 'recreate', 'profile'), 'engine');
      try {
        await re.call('create_graph', { graph_id: GRAPH, title: 'Garden' });
        const g = (await re.call('source_pull', { graphId: GRAPH }))?.graphIncarnation;
        const c = createOp(`doc-rc-${randomUUID().slice(0, 6)}`);
        await re.call('source_push', { graphId: GRAPH, graphIncarnation: g, operations: [c] });
        const rc = { kind: 'documentLifecycle', operationId: `int-r-${randomUUID()}`, action: 'recreate', documentId: c.documentId, title: c.documentId, expectedDocumentIncarnation: c.newDocumentIncarnation, newDocumentIncarnation: randomUUID() };
        const p = await re.call('source_push', { graphId: GRAPH, graphIncarnation: g, operations: [rc] });
        ensure(receipt(p) === 'applied', `setup: the recreate was not applied (${receipt(p)})`);
        await re.call('write_document', { graphId: GRAPH, document_id: c.documentId, content: 'written after the recreate' });
        const again = await re.call('source_push', { graphId: GRAPH, graphIncarnation: g, operations: [rc] });
        const after = await re.content(c.documentId);
        ensure(String(after).includes('written after the recreate'), `the re-sent recreate (receipt ${receipt(again)}) left ${JSON.stringify(after)}`);
        return `re-send receipt ${receipt(again)}${again?.receipts?.[0]?.duplicate ? ' (duplicate)' : ''}; content kept`;
      } finally { await re.eng.stop(); }
    });
    await t.check('resent-stuck-recreate-keeps-content', { known: 'recreate-resend-wipes' }, async () => {
      if (!ctx.oldEngine || !fs.existsSync(ctx.oldEngine)) skip('no --old-engine given: a stuck recreate cannot be made by racing a fixed engine');
      const droot = path.join(root, 'damage-recreate'), profile = path.join(droot, 'profile');
      let o = await open(ctx.oldEngine, droot, profile, 'old');
      await o.call('create_graph', { graph_id: GRAPH, title: 'Garden' });
      const g = (await o.call('source_pull', { graphId: GRAPH }))?.graphIncarnation;
      let rc, stuck = false;
      for (let tries = 0; tries < 20 && !stuck; tries++) {
        const c = createOp(`doc-rdmg-${randomUUID().slice(0, 6)}`);
        await o.call('source_push', { graphId: GRAPH, graphIncarnation: g, operations: [c] });
        rc = { kind: 'documentLifecycle', operationId: `int-rd-${randomUUID()}`, action: 'recreate', documentId: c.documentId, title: c.documentId, expectedDocumentIncarnation: c.newDocumentIncarnation, newDocumentIncarnation: randomUUID() };
        let done = false;
        const push = o.call('source_push', { graphId: GRAPH, graphIncarnation: g, operations: [rc] }).finally(() => { done = true; });
        while (!done) await o.blob(rc.documentId);
        const res = await push;
        const b = await o.blob(rc.documentId);
        if (!(res?.ok && receipt(res) === 'applied') && b.inc !== rc.newDocumentIncarnation) stuck = true;
      }
      if (!stuck) { await o.eng.stop(); skip('the --old-engine did not leave a stuck recreate in 20 tries (it may already be fixed)'); }
      await o.call('write_document', { graphId: GRAPH, document_id: rc.documentId, content: 'written after the recreate' });
      await o.eng.stop();
      const ne = await open(ctx.engine, droot, profile, 'engine');
      try {
        const before = await ne.content(rc.documentId);
        const again = await ne.call('source_push', { graphId: GRAPH, graphIncarnation: g, operations: [rc] });
        const after = await ne.content(rc.documentId);
        ensure(String(before).includes('written after the recreate'), `setup: the reopened document reads ${JSON.stringify(before)}`);
        ensure(String(after).includes('written after the recreate'), `one re-send of the stuck recreate (receipt ${receipt(again)}) left the content ${JSON.stringify(after)}`);
        return `damaged with the older engine; re-send receipt ${receipt(again)}; content kept`;
      } finally { await ne.eng.stop(); }
    });
    // ---- repair and pull, on notes an older engine left stuck: one old session
    // makes all of them, one session of the engine under test judges them.
    {
      const rroot = path.join(root, 'repair'), profile = path.join(rroot, 'profile');
      const names = ['repair-adopts-the-client-identity', 'repair-does-not-adopt-a-named-identity', 'a-refused-repair-names-its-error-and-is-not-re-run', 'repair-keeps-history-of-a-wiped-note', 'a-pull-does-not-wipe-a-note-with-a-stuck-create', 'repair-adopts-after-the-editor-leaves-and-fences-it', 'repair-waits-while-an-editor-is-connected'];
      const labels = { 'a-pull-does-not-wipe-a-note-with-a-stuck-create': 'pull-rewipes', 'a-refused-repair-names-its-error-and-is-not-re-run': 'refused-effect-unnamed', 'repair-adopts-after-the-editor-leaves-and-fences-it': 'repair-waits-for-hosted-room', 'repair-waits-while-an-editor-is-connected': 'repair-waits-for-hosted-room' };
      if (!ctx.oldEngine || !fs.existsSync(ctx.oldEngine)) {
        for (const n of names) await t.skip(n, { known: labels[n] || 'stuck-create-repair' }, 'no --old-engine given: a stuck create cannot be made by racing a fixed engine');
      } else {
        const update = (doc, inc) => ({ kind: 'documentUpdate', operationId: `int-u-${randomUUID()}`, documentId: doc, documentIncarnation: inc, updateBase64: 'AAA=' });
        const o = await open(ctx.oldEngine, rroot, profile, 'old');
        await o.call('create_graph', { graph_id: GRAPH, title: 'Garden' });
        const g = (await o.call('source_pull', { graphId: GRAPH }))?.graphIncarnation;
        const stuck = async (label) => {
          for (let tries = 0; tries < 20; tries++) {
            const op = createOp(`doc-${label}-${randomUUID().slice(0, 6)}`);
            let done = false;
            const push = o.call('source_push', { graphId: GRAPH, graphIncarnation: g, operations: [op] }).finally(() => { done = true; });
            while (!done) await o.blob(op.documentId);
            const res = await push;
            const b = await o.blob(op.documentId);
            if (b.status === 200 && b.inc !== op.newDocumentIncarnation && !(res?.ok && receipt(res) === 'applied')) return { op, X: b.inc };
          }
          return undefined;
        };
        const S = { adopt: await stuck('adopt'), named: await stuck('named'), wiped: await stuck('wiped'), pull: await stuck('pull'), left: await stuck('left'), held: await stuck('held') };
        // The old engine re-runs every stuck create on any later push or pull,
        // emptying it: so the wipe and the named update come first, and the
        // text the other notes must keep is written last.
        const write = (s, label) => s && o.call('write_document', { graphId: GRAPH, document_id: s.op.documentId, content: `written under the foreign identity (${label})` });
        await write(S.wiped, 'wiped');
        if (S.wiped) await o.call('source_push', { graphId: GRAPH, graphIncarnation: g, operations: [S.wiped.op] });
        const wipedBefore = S.wiped && await o.content(S.wiped.op.documentId);
        if (S.named) await o.call('source_push', { graphId: GRAPH, graphIncarnation: g, operations: [update(S.named.op.documentId, S.named.X)] });
        await write(S.named, 'named'); await write(S.adopt, 'adopt'); await write(S.left, 'left'); await write(S.held, 'held'); await write(S.pull, 'pull');
        await o.eng.stop();
        const ne = await open(ctx.engine, rroot, profile, 'engine');
        const editors = {};
        try {
          const need = (s) => { if (!s) skip('the --old-engine left no stuck create in 20 tries (it may already be fixed)'); };
          const adopted = (r) => r?.receipts?.[0]?.outcome?.adoptedIdentity;
          let namedReceipt;
          // Editors join the two room notes first, holding the foreign identity, so that no pull or push repairs them before their rows.
          for (const k of ['left', 'held']) if (S[k]) editors[k] = await ne.room(S[k].op.documentId, S[k].X);
          // First, before any push here: a pull alone must not empty a stuck note.
          await t.check('a-pull-does-not-wipe-a-note-with-a-stuck-create', { known: 'pull-rewipes' }, async () => {
            need(S.pull);
            const doc = S.pull.op.documentId;
            const before = await ne.content(doc);
            ensure(String(before).includes('written under the foreign identity'), `setup: reopened, the note reads ${JSON.stringify(before)}`);
            await ne.call('source_pull', { graphId: GRAPH });
            const after = await ne.content(doc);
            ensure(String(after).includes('written under the foreign identity'), `one source_pull left the note ${JSON.stringify(after)}`);
          });
          await t.check('repair-adopts-the-client-identity', { known: 'stuck-create-repair' }, async () => {
            need(S.adopt);
            const { op, X } = S.adopt;
            const r = await ne.call('source_push', { graphId: GRAPH, graphIncarnation: g, operations: [op] });
            ensure(receipt(r) === 'applied' && adopted(r), `the re-sent create: receipt ${receipt(r)}, adoptedIdentity ${JSON.stringify(adopted(r))}`);
            ensure(String(await ne.content(op.documentId)).includes('written under the foreign identity'), 'the content did not survive the repair');
            const uR = await ne.call('source_push', { graphId: GRAPH, graphIncarnation: g, operations: [update(op.documentId, op.newDocumentIncarnation)] });
            const uX = await ne.call('source_push', { graphId: GRAPH, graphIncarnation: g, operations: [update(op.documentId, X)] });
            ensure(receipt(uR) === 'applied', `an update under the client's identity: ${receipt(uR) ?? JSON.stringify(uR?.rpcError)}`);
            ensure(receipt(uX) !== 'applied', `an update under the foreign identity was applied`);
            return `adopted (replaced ${String(adopted(r).replaced).slice(0, 8)}); update under the client's identity applied; under the foreign one ${receipt(uX) ?? uX?.rpcError?.data?.code ?? 'refused'}`;
          });
          await t.check('repair-does-not-adopt-a-named-identity', { known: 'stuck-create-repair' }, async () => {
            need(S.named);
            const { op, X } = S.named;
            const r = await ne.call('source_push', { graphId: GRAPH, graphIncarnation: g, operations: [op] });
            namedReceipt = r?.receipts?.[0];
            const now = (await ne.blob(op.documentId)).inc;
            ensure(!adopted(r) && now === X, `a create whose foreign identity another client named: adoptedIdentity ${JSON.stringify(adopted(r))}, identity now ${now === X ? 'the foreign one' : now === op.newDocumentIncarnation ? "the client's" : now}`);
            return `not adopted (receipt ${receipt(r)}); the identity stays the one a client named`;
          });
          await t.check('a-refused-repair-names-its-error-and-is-not-re-run', { known: 'refused-effect-unnamed' }, async () => {
            need(S.named);
            ensure(namedReceipt, 'setup: the named-identity row left no receipt');
            const { op, X } = S.named;
            const { effectErrorCode: code, effectRetryable: retry } = namedReceipt;
            ensure(code === 'stale_document_incarnation' && retry === false, `the refused create's receipt: status ${namedReceipt.status}, effectErrorCode ${JSON.stringify(code)}, effectRetryable ${JSON.stringify(retry)}`);
            const before = await ne.content(op.documentId);
            await ne.call('source_pull', { graphId: GRAPH });
            await ne.call('source_push', { graphId: GRAPH, graphIncarnation: g, operations: [update(S.adopt?.op.documentId || op.documentId, S.adopt?.op.newDocumentIncarnation || X)] });
            const after = await ne.content(op.documentId);
            const now = (await ne.blob(op.documentId)).inc;
            ensure(after === before && now === X, `after a pull and a push the named note reads ${JSON.stringify(String(after).slice(0, 60))} under ${now === X ? 'the named identity' : 'another identity'}`);
            return `effectErrorCode ${code}, effectRetryable false; a later pull and push left the note and its identity alone`;
          });
          await t.check('repair-adopts-after-the-editor-leaves-and-fences-it', { known: 'repair-waits-for-hosted-room' }, async () => {
            need(S.left);
            const { op, X } = S.left;
            const ed = editors.left;
            ensure(ed?.ok, `setup: an editor with the foreign identity could not open the room (${ed?.why})`);
            ed.close(); await sleep(1500);
            const r = await ne.call('source_push', { graphId: GRAPH, graphIncarnation: g, operations: [op] });
            const a = adopted(r);
            ensure(a, `re-sent after the editor left: receipt ${receipt(r)}, effectErrorCode ${r?.receipts?.[0]?.effectErrorCode}, not adopted`);
            ensure(Number(a.atMs) > 0 && Number.isInteger(Number(a.ledgerRevision)), `the adoption record lacks atMs or ledgerRevision: ${JSON.stringify(a).slice(0, 160)}`);
            const back = await ne.room(op.documentId, X);
            back.close?.();
            ensure(!back.ok, 'an editor reconnecting with the old identity synced: not fenced');
            const fresh = await ne.room(op.documentId, op.newDocumentIncarnation);
            fresh.close?.();
            ensure(fresh.ok, `with the client's identity the room does not open (${fresh.why})`);
            ensure(String(await ne.content(op.documentId)).includes('written under the foreign identity'), 'the content did not survive the repair');
            return `adopted after the editor left (atMs, ledgerRevision ${a.ledgerRevision}); the old identity is refused (${back.why}), the client's opens`;
          });
          await t.check('repair-waits-while-an-editor-is-connected', { known: 'repair-waits-for-hosted-room' }, async () => {
            need(S.held);
            const { op, X } = S.held;
            const ed = editors.held;
            ensure(ed?.ok, `setup: an editor with the foreign identity could not open the room (${ed?.why})`);
            let r1;
            try {
              r1 = await ne.call('source_push', { graphId: GRAPH, graphIncarnation: g, operations: [op] });
              const now = (await ne.blob(op.documentId)).inc;
              ensure(!adopted(r1) && now === X, `re-sent while an editor is connected: ${adopted(r1) ? 'adopted' : 'not adopted'}, identity ${now === X ? 'the foreign one' : 'changed'}`);
              ensure(r1?.receipts?.[0]?.effectRetryable === true, `effectRetryable is ${JSON.stringify(r1?.receipts?.[0]?.effectRetryable)} (code ${r1?.receipts?.[0]?.effectErrorCode})`);
            } finally { ed.close(); }
            await sleep(1500);
            const r2 = await ne.call('source_push', { graphId: GRAPH, graphIncarnation: g, operations: [op] });
            ensure(adopted(r2), `re-sent after the editor left: receipt ${receipt(r2)}, not adopted`);
            return `while connected: not adopted, ${r1.receipts[0].effectErrorCode}, retryable true; after it left: adopted`;
          });
          await t.check('repair-keeps-history-of-a-wiped-note', { known: 'stuck-create-repair' }, async () => {
            need(S.wiped);
            const { op } = S.wiped;
            const r = await ne.call('source_push', { graphId: GRAPH, graphIncarnation: g, operations: [op] });
            ensure(adopted(r), `the re-sent create of a wiped note: receipt ${receipt(r)}, not adopted`);
            const snaps = (await ne.call('get_document_history', { graphId: GRAPH, documentId: op.documentId }))?.snapshots || [];
            let found = null;
            for (const s of snaps) { const x = await ne.call('read_document_at_snapshot', { graphId: GRAPH, documentId: op.documentId, snapshotId: s.snapshotId }); if (JSON.stringify(x).includes('written under the foreign identity')) { found = s.snapshotId; break; } }
            ensure(found, `the pre-wipe text is in none of ${snaps.length} snapshots`);
            return `wiped at the source (${JSON.stringify(wipedBefore)}); adopted; the pre-wipe text is in snapshot ${found.slice(0, 22)}…`;
          });
        } finally { for (const ed of Object.values(editors)) ed?.close?.(); await ne.eng.stop(); }
      }
    }
    // ---- the crash gap: the engine aborts between a create's write and the publication of its identity.
    await t.check('a-create-survives-a-crash-before-its-identity-is-published', { known: 'create-crash-loses-identity' }, async () => {
      const croot = path.join(root, 'crash'), cprofile = path.join(croot, 'profile');
      const s0 = await open(ctx.engine, croot, cprofile, 'crash-setup');
      await s0.call('create_graph', { graph_id: GRAPH, title: 'Garden' });
      const g = (await s0.call('source_pull', { graphId: GRAPH }))?.graphIncarnation;
      await s0.eng.stop();
      const op = createOp(`doc-crash-${randomUUID().slice(0, 8)}`);
      const c = await open(ctx.engine, croot, cprofile, 'crash', { GARDEN_SOURCE_SYNC_TEST_CRASH_AFTER_CREATE_WRITE_DOCUMENT_ID: op.documentId });
      await c.call('source_push', { graphId: GRAPH, graphIncarnation: g, operations: [op] }).catch(() => undefined);
      const exit = await Promise.race([c.eng.exited, sleep(5000).then(() => undefined)]);
      if (!exit) { await c.eng.stop(); skip('the engine did not abort at the crash seam (GARDEN_SOURCE_SYNC_TEST_CRASH_AFTER_CREATE_WRITE_DOCUMENT_ID): it predates 3877581, which added the seam with the fix'); }
      const r = await open(ctx.engine, croot, cprofile, 'crash-restart');
      try {
        const b = await r.blob(op.documentId);
        const again = await r.call('source_push', { graphId: GRAPH, graphIncarnation: g, operations: [op] });
        const rc = again?.receipts?.[0];
        ensure(b.status === 200 && b.inc === op.newDocumentIncarnation, `after the crash and a restart a reader sees ${b.status === 200 ? (b.inc ? 'another identity' : 'no identity') : `HTTP ${b.status}`}`);
        ensure(rc?.status === 'applied' && !rc?.outcome?.adoptedIdentity, `the re-sent create: ${rc?.status}${rc?.outcome?.adoptedIdentity ? ', adopted (a repair, not the requested identity kept)' : ''} ${rc?.effectErrorCode ?? ''}`);
        const moved = [s0, c, r].map((x) => x.eng.portNote).filter(Boolean);
        return `the engine aborted (${JSON.stringify(exit)}); after restart the reader's identity is the requested one; the re-send is applied without adoptedIdentity` + (moved.length ? `; ${moved.join('; ')}` : '');
      } finally { await r.eng.stop(); }
    });
    // ---- the offline pull's budget: a bundle that carries a few dozen notes.
    let growth;
    await t.check('offline-pull-admits-what-the-bundle-carries', { known: 'pull-budget-counts-store' }, async () => {
      const proot = path.join(root, 'budget'), pdir = path.join(proot, 'profile');
      const p = await open(ctx.engine, proot, pdir, 'engine');
      try {
        await p.call('create_graph', { graph_id: GRAPH, title: 'Garden' });
        const g = (await p.call('source_pull', { graphId: GRAPH }))?.graphIncarnation;
        const N = 40; // on 0.1.4 the store passes the old 32 MiB line between 30 and 40 one-line notes
        const pushMs = [], grew = [];
        for (let i = 0; i < N; i++) {
          const op = createOp(`note-${i}`);
          const s0 = treeBytes(pdir), t0 = Date.now();
          await p.call('source_push', { graphId: GRAPH, graphIncarnation: g, operations: [op] });
          pushMs.push(Date.now() - t0); grew.push(treeBytes(pdir) - s0);
          await p.call('write_document', { graphId: GRAPH, document_id: op.documentId, content: `A line for note ${i}.` });
        }
        growth = { pushMs, grew, store: treeBytes(pdir), N };
        const pull = await p.call('source_pull', { graphId: GRAPH });
        ensure(!pull?.rpcError, `source_pull of ${N} one-line notes: ${pull?.rpcError?.data?.code ?? pull?.rpcError?.message}`);
        return `${N} notes; the bundle is ${(JSON.stringify(pull).length / 1024).toFixed(0)} KiB of JSON`;
      } finally { await p.eng.stop(); }
    });
    // The engine seat's line: at 200 notes a create takes at most 300 ms and adds at most 200 KiB, the store under 64 MiB.
    // At 40 notes, judged on the store only (a loaded machine moves the clock: the ratio of late to early creates
    // reached 3.4 on a fixed engine): each create adds at most 200 KiB and the store stays under 64 * 40 / 200 MiB.
    // An engine that replays every projection adds about 1.5 MiB a create. The times are reported, not judged.
    await t.check('creates-stay-small-as-the-graph-grows', { known: 'push-replays-every-projection' }, () => {
      ensure(growth, 'cannot judge: the 40-note graph was not built');
      const { pushMs, grew, store, N } = growth;
      const med = (xs) => [...xs].sort((a, b) => a - b)[Math.floor(xs.length / 2)];
      const early = med(pushMs.slice(0, 10)), late = med(pushMs.slice(-10)), big = Math.max(...grew), cap = 64 * 1024 * 1024 * N / 200;
      ensure(big <= 200 * 1024, `a create added ${(big / 1024).toFixed(0)} KiB to the store`);
      ensure(store <= cap, `the store is ${(store / 1048576).toFixed(1)} MiB at ${N} notes (cap ${(cap / 1048576).toFixed(1)} MiB)`);
      return `median create ${early} ms (first ten) and ${late} ms (last ten)${late > 300 ? ', over the 300 ms line on this machine' : ''}; at most ${(big / 1024).toFixed(0)} KiB each; store ${(store / 1048576).toFixed(1)} MiB at ${N} notes`;
    });
  });
  await reap(root);
  if (ownRoot && !ctx.keep) fs.rmSync(root, { recursive: true, force: true });
  return suite;
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  const a = parseArgs(process.argv.slice(2));
  const t0 = Date.now();
  const s = await runIntegrity({ engine: path.resolve(a.engine), oldEngine: a['old-engine'] && path.resolve(a['old-engine']), creates: a.creates, keep: a.keep });
  printMatrix(s.sorted());
  console.log(`integrity suite wall-clock ${((Date.now() - t0) / 1000).toFixed(1)} s`);
  process.exit(s.sorted().some((r) => r.result === 'fail' || r.result === 'error') ? 1 : 0);
}
