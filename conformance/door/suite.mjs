// The door suite: the hosted address shapes and their access rules, checked
// from outside with nothing but a base address and credentials.
//
//   node conformance/door/suite.mjs --base <url> --owner <owner> [--graph <id>]
//        --owner-token <t> --viewer-token <t> [--hooks <module.mjs>]
//
// Tokens may come from CONFORMANCE_OWNER_TOKEN / CONFORMANCE_VIEWER_TOKEN
// instead of flags. --graph omitted: the suite creates a graph (through
// /control/mcp, else, on a local engine, through <base>/mcp).
// --hooks names a module exporting `mint()` -> { token, id } and
// `revoke(id)`: how this deployment issues and revokes a token. Without it
// the revocation check is skipped, not faked.
import http from 'node:http';
import https from 'node:https';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { brief, callTool, graphIds, rpc } from '../lib/mcp-http.mjs';
import { Suite, ensure, fail, parseArgs, printMatrix, skip } from '../lib/runner.mjs';

const INIT = { protocolVersion: '2025-03-26', capabilities: {}, clientInfo: { name: 'conformance-door', version: '0' } };
const enc = encodeURIComponent;

/** Status of a WebSocket upgrade attempt: 101, or the HTTP status refused with. */
export function upgradeStatus(url, token, timeoutMs = 5000) {
  return new Promise((resolve) => {
    const u = new URL(url);
    const mod = u.protocol === 'https:' || u.protocol === 'wss:' ? https : http;
    const req = mod.request({
      host: u.hostname, port: u.port, path: u.pathname + u.search, method: 'GET', timeout: timeoutMs,
      headers: { Connection: 'Upgrade', Upgrade: 'websocket', 'Sec-WebSocket-Version': '13', 'Sec-WebSocket-Key': 'Y29uZm9ybWFuY2Utd3MtMDE=', 'Sec-WebSocket-Protocol': `bearer.${token}` },
    });
    req.on('response', (res) => { let b = ''; res.on('data', (d) => { b += d; }); res.on('end', () => resolve({ status: res.statusCode, body: b.slice(0, 160) })); });
    req.on('upgrade', (res, sock) => { sock.destroy(); resolve({ status: 101 }); });
    req.on('timeout', () => { req.destroy(); resolve({ status: 0, body: 'timeout' }); });
    req.on('error', (e) => resolve({ status: 0, body: String(e.code || e.message) }));
    req.end();
  });
}

/** Open the socket, send sync step 1 (empty state vector), wait for sync step 2. */
export function syncOnce(url, token, timeoutMs = 8000) {
  return new Promise((resolve) => {
    const got = [];
    let ws;
    const done = (ok, why) => { clearTimeout(timer); try { ws.close(); } catch {} resolve({ ok, why, got }); };
    const timer = setTimeout(() => done(false, `no sync step 2 within ${timeoutMs} ms (frames: ${got.join(',') || 'none'})`), timeoutMs);
    try { ws = new WebSocket(url, [`bearer.${token}`]); } catch (e) { return done(false, `WebSocket: ${e.message}`); }
    ws.binaryType = 'arraybuffer';
    ws.onopen = () => ws.send(new Uint8Array([0, 0, 1, 0]));
    ws.onmessage = (e) => {
      const b = new Uint8Array(e.data);
      got.push(`${b[0]}.${b[1]}(${b.length}B)`);
      if (b[0] === 0 && b[1] === 1) done(true, `sync step 2, ${b.length} bytes`);
    };
    ws.onerror = (e) => done(false, `socket error: ${e.message || 'handshake refused'}`);
    ws.onclose = (e) => done(false, `closed ${e.code} before sync step 2`);
  });
}

/**
 * o: { base, owner, graph?, ownerToken, viewerToken, hooks?, name? }
 * Returns the Suite.
 */
export async function runDoor(o) {
  const suite = new Suite(o.name || 'door');
  const base = o.base.replace(/\/+$/, '');
  const owner = o.owner;
  const ctl = `${base}/control/mcp`;
  let graph = o.graph;
  const own = { token: o.ownerToken };
  const view = { token: o.viewerToken };

  await suite.scenario('door', async (t) => {
    if (!graph) {
      await t.check('graph-created-for-the-run', { tags: ['both'] }, async () => {
        const id = `door-${Date.now().toString(36)}`;
        let r = await callTool(ctl, 'create_graph', { graph_id: id, graphId: id, title: 'door conformance' }, own);
        let via = '/control/mcp';
        if (!r.ok) { r = await callTool(`${base}/mcp`, 'create_graph', { graph_id: id, title: 'door conformance' }, own); via = '/mcp (local engine)'; }
        ensure(r.ok, `could not create a graph: ${brief(r)}`);
        graph = id;
        return `created ${id} via ${via}`;
      });
      if (!graph) return;
    }
    const prefix = `${base}/o/${enc(owner)}/g/${enc(graph)}`;
    const mcp = `${prefix}/mcp`;
    const marker = `door-marker-${Date.now().toString(36)}`;
    const docId = `door-doc-${Date.now().toString(36)}`;
    let docArg = 'documentId';
    let ownerWrote = false, ownerRead = false;

    await t.check('catalogue-lists-graphs', { known: 'D4' }, async () => {
      const r = await callTool(ctl, 'list_graphs', {}, own);
      ensure(r.status === 200 && r.result, `POST /control/mcp list_graphs: ${brief(r)}`);
      ensure(Array.isArray(r.payload), () => `structuredContent is not an array: ${String(JSON.stringify(r.payload)).slice(0, 120)}`);
      const bad = r.payload.filter((row) => !row.owner || !row.graphId || !row.lifecycleState);
      ensure(bad.length === 0, () => `${bad.length} rows lack owner/graphId/lifecycleState: ${JSON.stringify(bad[0]).slice(0, 120)}`);
      ensure(r.payload.some((row) => row.graphId === graph && row.owner === owner), () => `no row for ${owner}/${graph} among [${graphIds(r.payload)}]`);
      return `${r.payload.length} rows`;
    });

    await t.check('activate-answers-ready', { known: 'D4' }, async () => {
      let status = 0, body;
      try {
        const r = await fetch(`${prefix}/activate`, { method: 'POST', headers: { authorization: `Bearer ${own.token}`, 'content-type': 'application/json' }, body: '{}', signal: AbortSignal.timeout(20000) });
        status = r.status; body = await r.text();
      } catch (e) { fail(`POST activate: ${e.message}`); }
      let j; try { j = JSON.parse(body); } catch {}
      ensure(status === 200 && j?.ready === true, `POST …/activate: HTTP ${status} ${String(body).slice(0, 120)}`);
    });

    await t.check('mcp-initialize-under-prefix', { known: 'D4' }, async () => {
      const r = await rpc(mcp, 'initialize', INIT, own);
      ensure(r.status === 200 && r.result?.protocolVersion, `initialize: ${brief(r)}`);
      return `protocol ${r.result.protocolVersion}, server ${r.result.serverInfo?.name}`;
    });

    await t.check('mcp-tools-list-under-prefix', { known: 'D4' }, async () => {
      const r = await rpc(mcp, 'tools/list', {}, own);
      const tools = r.result?.tools;
      ensure(r.status === 200 && Array.isArray(tools), `tools/list: ${brief(r)}`);
      const names = new Set(tools.map((x) => x.name));
      const need = ['read_document', 'write_document'].filter((n) => !names.has(n));
      ensure(need.length === 0, `missing tools: ${need}`);
      const props = tools.find((x) => x.name === 'write_document').inputSchema?.properties || {};
      if (!('documentId' in props) && 'document_id' in props) docArg = 'document_id';
      return `${tools.length} tools`;
    });

    await t.check('owner-writes-without-graph-argument', { known: 'D4' }, async () => {
      const r = await callTool(mcp, 'write_document', { [docArg]: docId, title: 'door', content: marker }, own);
      ensure(r.ok && r.payload?.success !== false, `write_document with no graph argument: ${brief(r)}`);
      ensure(!r.payload?.graphId && !r.payload?.graph_id || (r.payload.graphId ?? r.payload.graph_id) === graph, `wrote into graph ${r.payload?.graphId ?? r.payload?.graph_id}, the path names ${graph}`);
      ownerWrote = true;
    });

    await t.check('owner-reads-back-without-graph-argument', { known: 'D4' }, async () => {
      const r = await callTool(mcp, 'read_document', { [docArg]: docId }, own);
      ensure(r.ok, `read_document: ${brief(r)}`);
      ensure(JSON.stringify(r.payload ?? '').includes(marker), () => `read back without the marker: ${String(JSON.stringify(r.payload)).slice(0, 120)}`);
      ownerRead = true;
    });

    await t.check('viewer-reads-document', { known: 'D5' }, async () => {
      ensure(ownerWrote, 'cannot judge: the owner could not write the document under the prefix');
      const r = await callTool(mcp, 'read_document', { [docArg]: docId }, view);
      ensure(r.ok, `viewer read_document: ${brief(r)}`);
      ensure(JSON.stringify(r.payload).includes(marker), 'viewer read a document without the marker');
    });

    await t.check('viewer-write-refused', { known: 'D4' }, async () => {
      ensure(ownerWrote && ownerRead, 'cannot judge: the owner path under the prefix does not work, so a refusal proves nothing');
      const r = await callTool(mcp, 'write_document', { [docArg]: docId, title: 'door', content: 'viewer-overwrite' }, view);
      ensure(!r.ok, `viewer write_document was accepted: ${brief(r)}`);
      const back = await callTool(mcp, 'read_document', { [docArg]: docId }, own);
      const s = String(JSON.stringify(back.payload));
      ensure(back.ok && s.includes(marker) && !s.includes('viewer-overwrite'), `document changed after a refused viewer write: ${s.slice(0, 120)}`);
      return `refused: ${brief(r, 80)}`;
    });

    await t.check('revoked-token-fails-next-request', { known: 'D4' }, async () => {
      if (!o.hooks) skip('no --hooks module: this deployment did not say how to mint and revoke a token');
      const fresh = await o.hooks.mint();
      const before = await rpc(mcp, 'tools/list', {}, { token: fresh.token });
      ensure(before.status === 200 && before.result, `a freshly minted token is not accepted under the prefix: ${brief(before)}`);
      await o.hooks.revoke(fresh.id);
      const after = await rpc(mcp, 'tools/list', {}, { token: fresh.token });
      ensure(after.status === 401 || after.status === 403, `after revocation the next request answered ${brief(after)}`);
      return `before HTTP ${before.status}, after HTTP ${after.status}`;
    });

    await t.check('rest-read-under-prefix', { known: 'D4' }, async () => {
      ensure(ownerWrote, 'cannot judge: the owner could not write the document under the prefix');
      const url = `${prefix}/documents/${enc(graph)}/${enc(docId)}`;
      let status = 0, body = '';
      try { const r = await fetch(url, { headers: { authorization: `Bearer ${own.token}` }, signal: AbortSignal.timeout(20000) }); status = r.status; body = await r.text(); } catch (e) { fail(`GET: ${e.message}`); }
      ensure(status === 200 && body.includes(marker), `GET …/documents/${graph}/${docId}: HTTP ${status} ${body.slice(0, 100)}`);
    });

    // The workspace socket: its incarnation comes from the graph's own list_graphs row.
    let incarnation;
    const wsBase = `${prefix.replace(/^http/, 'ws')}/hocuspocus/workspace/${enc(graph)}`;
    const httpBase = `${prefix}/hocuspocus/workspace/${enc(graph)}`;
    const lg = await callTool(mcp, 'list_graphs', {}, own);
    const row = (Array.isArray(lg.payload) ? lg.payload : lg.payload?.graphs || []).find((g) => (g.graphId ?? g.graph_id) === graph);
    incarnation = row?.graphIncarnation ?? row?.graph_incarnation;
    const noInc = `no graph incarnation discoverable under the prefix (list_graphs: ${brief(lg, 60)})`;

    await t.check('workspace-socket-without-incarnation-428', { known: 'D4' }, async () => {
      const r = await upgradeStatus(httpBase, own.token);
      ensure(r.status === 428, `upgrade with no graph_incarnation: ${r.status} ${r.body || ''}`);
    });
    await t.check('workspace-socket-wrong-incarnation-409', { known: 'D4' }, async () => {
      const r = await upgradeStatus(`${httpBase}?graph_incarnation=conformance-wrong-incarnation`, own.token);
      ensure(r.status === 409, `upgrade with a wrong graph_incarnation: ${r.status} ${r.body || ''}`);
    });
    await t.check('workspace-socket-syncs', { known: 'D4' }, async () => {
      ensure(incarnation, noInc);
      const r = await syncOnce(`${wsBase}?graph_incarnation=${enc(incarnation)}`, own.token);
      ensure(r.ok, r.why);
      return r.why;
    });

    await t.check('me-capabilities-answers', { known: 'D4' }, async () => {
      let status = 0, body = '';
      try { const r = await fetch(`${base}/me/capabilities`, { headers: { authorization: `Bearer ${own.token}` }, signal: AbortSignal.timeout(20000) }); status = r.status; body = await r.text(); } catch (e) { fail(`GET: ${e.message}`); }
      let j; try { j = JSON.parse(body); } catch {}
      ensure(status === 200 && j && typeof j === 'object', `GET /me/capabilities: HTTP ${status} ${body.slice(0, 100)}`);
    });

    const hostedOnly = 'hosted-only: needs a deployment that idles cells; not faked against a local engine, and not yet implemented';
    await t.skip('cell-sleeps-when-idle', { tags: ['hosted'] }, `${hostedOnly} (sleep)`);
    await t.skip('cell-wakes-on-next-request', { tags: ['hosted'] }, `${hostedOnly} (wake)`);
    await t.skip('stale-incarnation-fenced-after-wake', { tags: ['hosted'] }, `${hostedOnly} (fence)`);
  });
  suite.graph = graph;
  return suite;
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  const a = parseArgs(process.argv.slice(2));
  const ownerToken = a['owner-token'] || process.env.CONFORMANCE_OWNER_TOKEN;
  const viewerToken = a['viewer-token'] || process.env.CONFORMANCE_VIEWER_TOKEN;
  if (!a.base || !a.owner || !ownerToken || !viewerToken) {
    console.error('usage: node conformance/door/suite.mjs --base <url> --owner <owner> [--graph <id>] --owner-token <t> --viewer-token <t> [--hooks <module.mjs>]');
    process.exit(2);
  }
  const hooks = a.hooks ? await import(pathToFileURL(path.resolve(a.hooks)).href) : undefined;
  const t0 = Date.now();
  const s = await runDoor({ base: a.base, owner: a.owner, graph: a.graph, ownerToken, viewerToken, hooks });
  printMatrix(s.sorted());
  console.log(`door suite wall-clock ${((Date.now() - t0) / 1000).toFixed(1)} s`);
  process.exit(s.sorted().some((r) => r.result === 'fail' || r.result === 'error') ? 1 : 0);
}
