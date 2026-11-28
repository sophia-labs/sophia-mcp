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
import { makeRoot, reap } from '../lib/proc.mjs';
import { Suite, ensure, parseArgs, printMatrix, skip } from '../lib/runner.mjs';

const GRAPH = 'garden';

/** An engine on `profile` with the helpers the checks need. */
async function open(bin, root, profile, name) {
  const eng = new Engine({ bin, root, home: path.join(root, 'home'), profile, name });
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
  return { eng, call, blob, content };
}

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
