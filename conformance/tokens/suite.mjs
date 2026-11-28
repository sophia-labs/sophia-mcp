// The tokens suite: graph-limited and expiring tokens, /me/api-keys, the
// control plane's create, the record's instanceId and bound uploads (the
// engine's round-5 claims), on one engine with the echo stand-in service.
//
//   node conformance/tokens/suite.mjs --engine <gardend>
import fs from 'node:fs';
import path from 'node:path';
import { randomUUID } from 'node:crypto';
import { pathToFileURL, fileURLToPath } from 'node:url';
import { Engine } from '../lib/engine.mjs';
import { callTool, rpc } from '../lib/mcp-http.mjs';
import { makeRoot, readJson, reap, run, sleep } from '../lib/proc.mjs';
import { Suite, ensure, parseArgs, printMatrix } from '../lib/runner.mjs';
import { upgradeStatus } from '../door/suite.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const A = 'tk-a', B = 'tk-b', OWNER = 'user:owner';
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

export async function runTokens(ctx) {
  const suite = new Suite('tokens', { tags: ['both'] });
  const ownRoot = !ctx.root;
  const root = ctx.root || makeRoot('sophia-tokens-');
  fs.mkdirSync(root, { recursive: true });
  const eng = new Engine({ bin: ctx.engine, root, home: path.join(root, 'home'), profile: path.join(root, 'profile'), name: 'engine', envExtra: { GARDEN_SERVICES_DIR: path.join(here, '..', 'door', 'fixtures', 'services') } });
  const mint = async (args) => {
    const r = await run(ctx.engine, ['token', 'create', '--label', `tk-${randomUUID().slice(0, 6)}`, ...args, '--profile', eng.profileDir, '--json'], { env: eng.env() });
    try { return JSON.parse(r.stdout).token; } catch { throw new Error(`token create ${args.join(' ')}: exit ${r.code} ${r.stderr.trim().split('\n')[0]}`); }
  };
  const get = async (p, token, opts = {}) => {
    const r = await fetch(`${eng.base}${p}`, { ...opts, headers: { authorization: `Bearer ${token}`, ...(opts.headers || {}) }, signal: AbortSignal.timeout(20000) });
    const text = await r.text(); let j; try { j = JSON.parse(text); } catch {}
    return { status: r.status, text, j };
  };
  const enc = encodeURIComponent;

  await suite.scenario('tokens', async (t) => {
    await eng.start();
    const own = eng.key;
    for (const g of [A, B]) {
      await callTool(eng.mcpUrl, 'create_graph', { graph_id: g, title: g }, { token: own });
      await callTool(eng.mcpUrl, 'write_document', { graphId: g, documentId: 'doc', title: g, content: `secret of ${g}`, format: 'markdown' }, { token: own });
    }
    const lim = await mint(['--grant', 'member', '--graph', A]);
    const member = await mint(['--grant', 'member']);
    const prefix = (g) => `/o/${enc(OWNER)}/g/${g}`;

    // ---- graph-limited token (demonstration 3)
    await t.check('limited-token-rest-on-another-graph-403', {}, async () => {
      const r = await get(`/documents/${B}/doc`, lim);
      ensure(r.status === 403 && /limited to the graphs tk-a/.test(r.j?.error || ''), `${r.status} ${r.text.slice(0, 120)}`);
    });
    await t.check('limited-token-mcp-on-another-graph-32004', {}, async () => {
      const r = await rpc(eng.mcpUrl, 'tools/call', { name: 'read_document', arguments: { graphId: B, documentId: 'doc' } }, { token: lim });
      ensure(r.error?.code === -32004, `read_document on ${B}: HTTP ${r.status} ${JSON.stringify(r.error || r.result).slice(0, 120)}`);
    });
    await t.check('limited-token-lists-only-its-graphs', {}, async () => {
      const m = await callTool(eng.mcpUrl, 'list_graphs', {}, { token: lim });
      const c = await callTool(`${eng.base}/control/mcp`, 'list_graphs', {}, { token: lim });
      const ids = (x) => (Array.isArray(x) ? x : x?.graphs || []).map((g) => g.graphId ?? g.graph_id).sort().join();
      ensure(ids(m.payload) === A && ids(c.payload) === A, `/mcp list_graphs [${ids(m.payload)}], /control/mcp list_graphs [${ids(c.payload)}]`);
    });
    await t.check('limited-token-me-capabilities-names-its-graphs', {}, async () => {
      const r = await get('/me/capabilities', lim);
      ensure(r.status === 200 && JSON.stringify(r.j?.graphs) === JSON.stringify([A]) && r.j?.graphsLimited === true, `graphs ${JSON.stringify(r.j?.graphs)}, graphsLimited ${r.j?.graphsLimited}`);
    });
    await t.check('limited-token-service-path-of-another-graph-403', {}, async () => {
      for (let i = 0; i < 150 && (await get(`/services/echo/g/${A}/ping`, own)).status !== 200; i++) await sleep(100);
      const bare = await get(`/services/echo/g/${B}/ping`, lim);
      const door = await get(`${prefix(B)}/services/echo/g/${B}/ping`, lim);
      const okA = await get(`/services/echo/g/${A}/ping`, lim);
      ensure(bare.status === 403 && door.status === 403, `bare ${bare.status}, through the door ${door.status}`);
      ensure(okA.status === 200, `its own graph through the service: ${okA.status}`);
      return `bare 403, door 403, own graph ${okA.status}`;
    });
    const inc = async (g) => (await callTool(eng.mcpUrl, 'list_graphs', {}, { token: own })).payload?.graphs?.find((x) => x.graph_id === g)?.graphIncarnation;
    await t.check('limited-token-workspace-room-of-another-graph-refused', {}, async () => {
      const b = await upgradeStatus(`${eng.base}/hocuspocus/workspace/${B}?graph_incarnation=${await inc(B)}`, lim);
      const a = await upgradeStatus(`${eng.base}/hocuspocus/workspace/${A}?graph_incarnation=${await inc(A)}`, lim);
      ensure(b.status !== 101 && a.status === 101, `room of ${B}: ${b.status} ${b.body || ''}; room of ${A}: ${a.status}`);
      return `${B}: ${b.status}; ${A}: 101`;
    });
    await t.check('limited-token-bare-mcp-tools-leak-nothing', {}, async () => {
      const tl = await rpc(eng.mcpUrl, 'tools/list', {}, { token: lim });
      const n = (tl.result?.tools || []).length;
      const probes = [
        ['read_document', { graphId: B, documentId: 'doc' }],
        ['search_blocks', { graphId: B, query: 'secret' }],
        ['search_documents', { graphId: B, query: 'secret' }],
        ['sparql_query', { graphId: B, query: 'SELECT ?o WHERE { GRAPH ?g { ?s ?p ?o } } LIMIT 200' }],
        ['get_workspace', { graphId: B }],
      ];
      const leaks = [];
      for (const [name, args] of probes) {
        const r = await rpc(eng.mcpUrl, 'tools/call', { name, arguments: args }, { token: lim });
        if (JSON.stringify(r.result ?? '').includes(`secret of ${B}`)) leaks.push(name);
      }
      ensure(!leaks.length, `a token limited to ${A} read ${B} through: ${leaks.join(', ')}`);
      return `tools/list shows ${n} tools; ${probes.length} cross-graph probes refused or empty`;
    });
    await t.check('expired-token-401', {}, async () => {
      const short = await mint(['--grant', 'member', '--expires', '2s']);
      const fresh = await get('/me/capabilities', short);
      await sleep(3000);
      const r = await get('/me/capabilities', short);
      ensure(fresh.status === 200, `the 2-second token did not work at first: ${fresh.status}`);
      ensure(r.status === 401 && /expired/.test(r.text), `after 3 s: ${r.status} ${r.text.slice(0, 100)}`);
    });

    // ---- /me/api-keys (demonstration 3)
    let minted;
    await t.check('api-keys-mint-returns-the-secret-once', {}, async () => {
      const r = await get('/me/api-keys', own, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ grant: 'member', graphs: [A], expires: '1h', label: 'conformance' }) });
      ensure(r.status === 201 && /^sophia-lb-/.test(r.j?.secret || ''), `POST /me/api-keys: ${r.status} ${r.text.replace(/sophia-lb-\w+/g, 'sophia-lb-…').slice(0, 120)}`);
      minted = r.j;
    });
    await t.check('api-keys-list-never-shows-a-secret', {}, async () => {
      const r = await get('/me/api-keys', own);
      ensure(r.status === 200 && !/"secret"/.test(r.text) && !/sophia-lb-/.test(r.text), `GET /me/api-keys: ${r.status}; secret or sophia-lb- in the body`);
      ensure(minted && r.text.includes(minted.id), 'the minted key is not listed');
    });
    await t.check('api-keys-revoke-then-401', {}, async () => {
      ensure(minted, 'cannot judge: nothing minted');
      const before = await get('/me/capabilities', minted.secret);
      const d = await get(`/me/api-keys/${minted.id}`, own, { method: 'DELETE' });
      const after = await get('/me/capabilities', minted.secret);
      ensure(before.status === 200, `the key did not work before revocation: ${before.status}`);
      ensure(d.status === 200 && d.j?.active === false, `DELETE: ${d.status} ${d.text.slice(0, 100)}`);
      ensure(after.status === 401, `after DELETE the key gets ${after.status}`);
    });
    await t.check('api-keys-delete-unknown-404', {}, async () => {
      const r = await get(`/me/api-keys/${randomUUID()}`, own, { method: 'DELETE' });
      ensure(r.status === 404, `${r.status} ${r.text.slice(0, 100)}`);
    });
    await t.check('api-keys-member-token-403', {}, async () => {
      const r = await get('/me/api-keys', member);
      ensure(r.status === 403, `GET /me/api-keys with a member token: ${r.status}`);
    });

    // ---- control plane and bound upload (demonstration 8)
    await t.check('control-plane-offers-list-create-info', {}, async () => {
      const r = await rpc(`${eng.base}/control/mcp`, 'tools/list', {}, { token: own });
      const names = (r.result?.tools || []).map((x) => x.name);
      ensure(['list_graphs', 'create_graph', 'graph_info'].every((n) => names.includes(n)), `control tools: [${names}]`);
      return `[${names.join(', ')}]`;
    });
    await t.check('control-create-graph-answers-its-address', {}, async () => {
      const id = 'tk-made';
      const r = await callTool(`${eng.base}/control/mcp`, 'create_graph', { graph_id: id, title: 'made' }, { token: own });
      ensure(r.ok && r.payload?.address === `/o/${OWNER}/g/${id}`, `create_graph: ${JSON.stringify(r.payload ?? r.error).slice(0, 140)}`);
      const w = await callTool(`${eng.base}${prefix(id)}/mcp`, 'write_document', { documentId: 'first', content: 'there', format: 'markdown' }, { token: own });
      ensure(w.ok, `a call at ${r.payload.address}/mcp: HTTP ${w.status}`);
    });
    await t.check('control-create-graph-member-32003', {}, async () => {
      const r = await rpc(`${eng.base}/control/mcp`, 'tools/call', { name: 'create_graph', arguments: { graph_id: 'tk-nope', title: 'nope' } }, { token: member });
      ensure(r.error?.code === -32003, `member create_graph: ${JSON.stringify(r.error || r.result).slice(0, 120)}`);
    });
    await t.check('bound-upload-tool-refused-and-names-the-route', {}, async () => {
      const r = await rpc(`${eng.base}${prefix(A)}/mcp`, 'tools/call', { name: 'upload_artifact', arguments: { file_path: '/etc/hostname' } }, { token: own });
      ensure(r.error?.code === -32004 && r.error.message.includes(`/artifacts/${A}/upload`), `upload_artifact at the bound address: ${JSON.stringify(r.error || r.result).slice(0, 160)}`);
    });
    await t.check('bound-upload-multipart-queues-a-job', {}, async () => {
      const form = new FormData();
      form.append('file', new Blob(['Day 1: the harbour.\n'], { type: 'text/plain' }), 'itinerary.txt');
      const r = await fetch(`${eng.base}${prefix(A)}/artifacts/${A}/upload`, { method: 'POST', headers: { authorization: `Bearer ${own}` }, body: form });
      const text = await r.text(); let j; try { j = JSON.parse(text); } catch {}
      ensure(r.status < 300 && (j?.job_id || j?.jobId || /queued|pending|running|succeeded/.test(j?.status || '')), `POST …/artifacts/${A}/upload: ${r.status} ${text.slice(0, 140)}`);
      return `${r.status} job ${j.job_id ?? j.jobId} ${j.status ?? ''}`;
    });

    // ---- the record (last: it restarts the engine)
    await t.check('record-instance-id-changes-on-restart', {}, async () => {
      const first = readJson(eng.recordPath)?.instanceId;
      await eng.stop(); await eng.start();
      const second = readJson(eng.recordPath)?.instanceId;
      ensure(UUID.test(first || '') && UUID.test(second || ''), `instanceId ${first} then ${second}`);
      ensure(first !== second, `the same instanceId after a restart: ${first}`);
    });
    await eng.stop();
  });
  await reap(root);
  if (ownRoot && !ctx.keep) fs.rmSync(root, { recursive: true, force: true });
  return suite;
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  const a = parseArgs(process.argv.slice(2));
  const t0 = Date.now();
  const s = await runTokens({ engine: path.resolve(a.engine), keep: a.keep });
  printMatrix(s.sorted());
  console.log(`tokens suite wall-clock ${((Date.now() - t0) / 1000).toFixed(1)} s`);
  process.exit(s.sorted().some((r) => r.result === 'fail' || r.result === 'error') ? 1 : 0);
}
