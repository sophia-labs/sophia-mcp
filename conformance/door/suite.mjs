// The door suite: the hosted address shapes and their access rules, checked
// from outside with nothing but a base address and credentials.
//
//   node conformance/door/suite.mjs --base <url> --owner <owner> [--graph <id>] [--other-graph <id>]
//        --owner-token <t> [--editor-token <t>] --viewer-token <t>
//        [--roles-as owner=...,editor=...,viewer=...] [--hooks <module.mjs>] [--mcp <sophia-mcp>]
//
// Tokens may come from CONFORMANCE_{OWNER,EDITOR,VIEWER}_TOKEN instead of
// flags; --roles-as says which credential stands in for which role and is
// printed in the output. --graph omitted: the suite creates a graph (through
// /control/mcp, else, on a local engine, through <base>/mcp).
// --hooks names a module exporting `mint()` -> { token, id } and
// `revoke(id)`: how this deployment issues and revokes a token. Without it
// the revocation check is skipped, not faked. --mcp drives that sophia-mcp,
// unmodified, in gateway mode through the door.
//
// Shapes, as the gateway routes them: `/control/mcp`, `/me/capabilities` at
// the base; `/o/{owner}/g/{graph}/activate` (POST) at the gateway; every other
// `/o/{owner}/g/{graph}/{rest}` reaches the cell as `/{rest}` with the prefix
// stripped (gateway `strip_owner_graph_prefix`), so the REST read is
// `<prefix>/documents/{graph}/{doc}` and the socket
// `<prefix>/hocuspocus/workspace/{graph}`, exactly the cell's own paths.
import http from 'node:http';
import https from 'node:https';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import fs from 'node:fs';
import os from 'node:os';
import { brief, callTool, graphIds, rpc } from '../lib/mcp-http.mjs';
import { StdioClient } from '../lib/mcp-stdio.mjs';
import { cliDoorGroup } from './cli-door.mjs';
import { cleanEnv } from '../lib/proc.mjs';
import { Fail, Suite, ensure, fail, parseArgs, printMatrix, skip } from '../lib/runner.mjs';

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
 * o: { base, owner, graph?, otherGraph?, roles, hooks?, mcp?, root?, name? }
 *   roles: { owner: {token, as}, editor?: {token, as}, viewer: {token, as} }
 *   `as` says which credential stands in for the role (e.g. "member token").
 *   mcp: a sophia-mcp binary to drive, unmodified, through this door.
 * Returns the Suite.
 */
export async function runDoor(o) {
  const suite = new Suite(o.name || 'door');
  const base = o.base.replace(/\/+$/, '');
  const owner = o.owner;
  const ctl = `${base}/control/mcp`;
  let graph = o.graph;
  const roles = o.roles;
  const own = { token: roles.owner.token };
  const view = { token: roles.viewer.token };
  const edit = roles.editor ? { token: roles.editor.token } : undefined;
  suite.roles = Object.entries(roles).map(([r, c]) => `${r} = ${c.as || 'given token'}`).join('; ');

  await suite.scenario('door', async (t) => {
    await t.check('credentials-for-roles', {}, () => suite.roles);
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

    await t.check('editor-writes-and-reads', { known: 'D4' }, async () => {
      if (!edit) skip('no editor credential given');
      ensure(ownerWrote, 'cannot judge: the owner could not write the document under the prefix');
      const m2 = `${marker}-editor`;
      const w = await callTool(mcp, 'write_document', { [docArg]: `${docId}-editor`, title: 'door editor', content: m2 }, edit);
      ensure(w.ok && w.payload?.success !== false, `editor write_document: ${brief(w)}`);
      const r = await callTool(mcp, 'read_document', { [docArg]: `${docId}-editor` }, edit);
      ensure(r.ok && JSON.stringify(r.payload).includes(m2), `editor read back: ${brief(r)}`);
    });

    await t.check('another-graph-under-prefix-refused', { known: 'D4' }, async () => {
      ensure(ownerWrote, 'cannot judge: the owner path under the prefix does not work');
      const other = o.otherGraph || `${graph}-not-this-one`;
      const m3 = `${marker}-crossed`;
      const w = await callTool(mcp, 'write_document', { graphId: other, graph_id: other, [docArg]: `${docId}-crossed`, title: 'crossed', content: m3 }, own);
      if (w.ok) {
        const wrote = w.payload?.graphId ?? w.payload?.graph_id;
        fail(`a write naming graph ${other} under the prefix of ${graph} was accepted (it landed in ${wrote ?? 'an unnamed graph'})`);
      }
      if (o.otherGraph) {
        const back = await callTool(`${base}/o/${enc(owner)}/g/${enc(other)}/mcp`, 'read_document', { [docArg]: `${docId}-crossed` }, own);
        ensure(!JSON.stringify(back.payload ?? '').includes(m3), `refused, yet ${other} holds the document`);
      }
      return `refused: ${brief(w, 80)}`;
    });

    await t.check('wrong-owner-gives-404', { known: 'D4' }, async () => {
      const right = await rpc(mcp, 'initialize', INIT, own);
      ensure(right.status === 200, `cannot judge: the right owner gets ${brief(right)}`);
      const r = await rpc(`${base}/o/${enc('user:conformance-nobody')}/g/${enc(graph)}/mcp`, 'initialize', INIT, own);
      ensure(r.status === 404, `wrong owner, same graph and token: ${brief(r)}`);
    });

    await t.check('client-set-identity-headers-change-nothing', { known: 'D4' }, async () => {
      ensure(ownerWrote && ownerRead, 'cannot judge: the owner path under the prefix does not work');
      const forged = { 'x-pn-user-id': owner, 'x-pn-user-role': 'owner', 'x-sophia-cell-lease': 'conformance.forged.lease' };
      const anon = await rpc(mcp, 'tools/list', {}, { headers: forged });
      ensure(anon.status === 401 || anon.status === 403, `no token but forged headers: ${brief(anon)}`);
      const vw = await callTool(mcp, 'write_document', { [docArg]: docId, title: 'door', content: 'forged-header-overwrite' }, { ...view, headers: forged });
      ensure(!vw.ok, `viewer write with forged headers was accepted: ${brief(vw)}`);
      const plain = await callTool(mcp, 'read_document', { [docArg]: docId }, view);
      const withHdr = await callTool(mcp, 'read_document', { [docArg]: docId }, { ...view, headers: forged });
      ensure(plain.status === withHdr.status && plain.ok === withHdr.ok, `viewer read without headers ${brief(plain, 40)}, with forged headers ${brief(withHdr, 40)}`);
      const back = await callTool(mcp, 'read_document', { [docArg]: docId }, own);
      ensure(!JSON.stringify(back.payload ?? '').includes('forged-header-overwrite'), 'the document changed');
      return `anonymous ${anon.status}; viewer write refused (${vw.status}); viewer read ${plain.status} either way`;
    });

    await t.check('unmodified-client-through-door', { known: 'D4' }, async () => {
      if (!o.mcp) skip('no sophia-mcp binary given (--mcp)');
      ensure(ownerWrote, 'cannot judge: the owner could not write the document under the prefix');
      const logDir = o.root || fs.mkdtempSync(path.join(os.tmpdir(), 'sophia-door-'));
      fs.mkdirSync(logDir, { recursive: true });
      const home = path.join(logDir, 'client-home'); fs.mkdirSync(home, { recursive: true });
      const c = new StdioClient(o.mcp, ['--backend', base, '--owner', owner, '--graph', graph], {
        env: cleanEnv({ HOME: home, SOPHIA_MCP_TOKEN: own.token, SOPHIA_TOKEN: own.token }), log: path.join(logDir, 'gateway-client.log'), cwd: logDir,
      }).start();
      try {
        await c.initialize(15000);
        const r = await c.callTool('read_document', { [docArg]: docId }, 15000);
        ensure(r.ok && JSON.stringify(r.payload).includes(marker), `read_document through the client: ${JSON.stringify(r.error || r.payload).slice(0, 160)}`);
        return `sophia-mcp --backend ${base} --owner ${owner} --graph ${graph} read the document`;
      } catch (e) {
        if (e instanceof Fail) throw e;
        fail(`client: ${e.message.slice(0, 240)}`);
      } finally { await c.close('eof'); }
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

    // The workspace socket: a client learns the incarnation the way the hosted
    // app and smoke test do, from the `x-graph-incarnation` header of
    // GET <prefix>/documents/{graph}/workspace/blob.
    let incarnation, noInc;
    const wsBase = `${prefix.replace(/^http/, 'ws')}/hocuspocus/workspace/${enc(graph)}`;
    const httpBase = `${prefix}/hocuspocus/workspace/${enc(graph)}`;
    try {
      const r = await fetch(`${prefix}/documents/${enc(graph)}/workspace/blob`, { headers: { authorization: `Bearer ${own.token}` }, signal: AbortSignal.timeout(20000) });
      const body = await r.text();
      incarnation = (r.headers.get('x-graph-incarnation') || '').trim() || undefined;
      if (!incarnation) noInc = `GET …/documents/${graph}/workspace/blob answered HTTP ${r.status} with no x-graph-incarnation header${r.ok ? '' : ` (${body.replace(/\s+/g, ' ').slice(0, 80)})`}`;
    } catch (e) { noInc = `GET …/workspace/blob: ${e.message}`; }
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

    // A prefixed REST route that names another graph stays 404.
    await t.check('prefixed-rest-naming-another-graph-is-404', { known: 'D4' }, async () => {
      ensure(ownerWrote && o.otherGraph, 'cannot judge: needs the owner path and --other-graph');
      const other = o.otherGraph;
      const w = await callTool(`${base}/o/${enc(owner)}/g/${enc(other)}/mcp`, 'write_document', { [docArg]: docId, title: 'other', content: `${marker}-other` }, own);
      ensure(w.ok, `setup: the same document id in ${other}: ${brief(w)}`);
      const get = async (g) => { const r = await fetch(`${prefix}/documents/${enc(g)}/${enc(docId)}`, { headers: { authorization: `Bearer ${own.token}` } }); await r.text(); return r.status; };
      const [sameG, otherG] = [await get(graph), await get(other)];
      ensure(sameG === 200, `GET <prefix ${graph}>/documents/${graph}/<doc>: ${sameG}`);
      ensure(otherG === 404, `GET <prefix ${graph}>/documents/${other}/<doc>: ${otherG} (the document exists in ${other})`);
      return `same graph ${sameG}, another graph ${otherG}`;
    });

    // Local services under the door, through a stand-in service (fixtures/services/echo).
    const svc = o.service;
    const noSvc = 'no stand-in service registered (prove.mjs starts the engine with GARDEN_SERVICES_DIR=door/fixtures/services)';
    const sget = async (url, opts = {}) => {
      const t0 = Date.now();
      try {
        const r = await fetch(url, { headers: { authorization: `Bearer ${own.token}` }, signal: AbortSignal.timeout(20000), ...opts });
        const text = await r.text(); let j; try { j = JSON.parse(text); } catch {}
        return { status: r.status, text, j, ms: Date.now() - t0, type: r.headers.get('content-type') || '' };
      } catch (e) { return { status: 0, text: String(e.message), ms: Date.now() - t0, type: '' }; }
    };
    await t.check('door-service-path-same-status-as-bare', { known: 'door-services' }, async () => {
      if (!svc) skip(noSvc);
      // The engine starts the service at boot; wait (up to 15 s) until the bare path answers.
      for (let i = 0; i < 150 && (await sget(`${base}/services/${svc}/g/${enc(graph)}/ping`)).status !== 200; i++) await new Promise((r) => setTimeout(r, 100));
      const bare = await sget(`${base}/services/${svc}/g/${enc(graph)}/ping`);
      const door = await sget(`${prefix}/services/${svc}/g/${enc(graph)}/ping`);
      ensure(bare.status === door.status, `through the door ${door.status} ${door.text.slice(0, 100)}; bare ${bare.status} ${bare.text.slice(0, 100)}`);
      ensure(door.status === 200 && door.j?.graphId === graph, `the service saw ${door.text.slice(0, 120)}`);
      return `both ${door.status}; the service saw path ${door.j.path}, graph ${door.j.graphId}, role ${door.j.graphRole}`;
    });
    await t.check('door-service-path-naming-another-graph-403', { known: 'door-services' }, async () => {
      if (!svc) skip(noSvc);
      const r = await sget(`${prefix}/services/${svc}/g/${enc(o.otherGraph || `${graph}-other`)}/ping`);
      ensure(r.status === 403 && /this address is bound to the graph/.test(r.j?.error || ''), `${r.status} ${r.text.slice(0, 140)}`);
    });
    await t.check('door-service-path-without-a-graph-403', { known: 'door-services' }, async () => {
      if (!svc) skip(noSvc);
      const r = await sget(`${prefix}/services/${svc}/sessions`);
      ensure(r.status === 403 && /must name it/.test(r.j?.error || ''), `${r.status} ${r.text.slice(0, 140)}`);
    });
    await t.check('door-service-event-stream-arrives-unbuffered', { known: 'door-services' }, async () => {
      if (!svc) skip(noSvc);
      const t0 = Date.now();
      const r = await fetch(`${prefix}/services/${svc}/g/${enc(graph)}/events`, { headers: { authorization: `Bearer ${own.token}`, accept: 'text/event-stream' }, signal: AbortSignal.timeout(20000) });
      ensure(r.status === 200 && /text\/event-stream/.test(r.headers.get('content-type') || ''), `${r.status} ${r.headers.get('content-type')}`);
      const at = []; let buf = '';
      const dec = new TextDecoder();
      for await (const chunk of r.body) {
        buf += dec.decode(chunk, { stream: true });
        let i; while ((i = buf.indexOf('\n')) >= 0) { const line = buf.slice(0, i); buf = buf.slice(i + 1); if (line.startsWith('id:')) at.push(Date.now() - t0); }
      }
      ensure(at.length === 3, `${at.length} id: lines`);
      const spread = at[2] - at[0];
      ensure(spread >= 200, `the three events arrived within ${spread} ms of each other (sent 150 ms apart): buffered`);
      return `id: lines at ${at.join(', ')} ms`;
    });
    await t.check('door-service-long-poll-waits', { known: 'door-services' }, async () => {
      if (!svc) skip(noSvc);
      const r = await sget(`${prefix}/services/${svc}/g/${enc(graph)}/poll?waitMs=800`);
      ensure(r.status === 200 && r.ms >= 750, `${r.status} after ${r.ms} ms (asked to wait 800): ${r.text.slice(0, 100)}`);
      return `answered after ${r.ms} ms`;
    });

    await cliDoorGroup(t, o, { base, ctl, graph });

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
  const tok = (r) => a[`${r}-token`] || process.env[`CONFORMANCE_${r.toUpperCase()}_TOKEN`];
  // --roles-as owner=<what>,editor=<what>,viewer=<what>: which credential stands in for each role.
  const as = Object.fromEntries(String(a['roles-as'] || '').split(',').filter(Boolean).map((kv) => kv.split('=')));
  const roles = {};
  for (const r of ['owner', 'editor', 'viewer']) if (tok(r)) roles[r] = { token: tok(r), as: as[r] || `--${r}-token` };
  if (!a.base || !a.owner || !roles.owner || !roles.viewer) {
    console.error('usage: node conformance/door/suite.mjs --base <url> --owner <owner> [--graph <id>] [--other-graph <id>]\n' +
      '       --owner-token <t> [--editor-token <t>] --viewer-token <t> [--roles-as owner=...,editor=...,viewer=...]\n' +
      '       [--hooks <module.mjs>] [--mcp <sophia-mcp>] [--sophia <sophia>]');
    process.exit(2);
  }
  const hooks = a.hooks ? await import(pathToFileURL(path.resolve(a.hooks)).href) : undefined;
  const t0 = Date.now();
  const s = await runDoor({ base: a.base, owner: a.owner, graph: a.graph, otherGraph: a['other-graph'], roles, hooks, mcp: a.mcp && path.resolve(a.mcp), sophia: a.sophia && path.resolve(a.sophia) });
  printMatrix(s.sorted());
  console.log(`door suite wall-clock ${((Date.now() - t0) / 1000).toFixed(1)} s`);
  process.exit(s.sorted().some((r) => r.result === 'fail' || r.result === 'error') ? 1 : 0);
}
