// Prototype: a thin "front door" that gives a LOCAL gardend the HOSTED URL grammar.
// Not product code: an experiment to measure how small the difference is.
// Test fixture for conformance/door: the only change from the experiment is that
// the listen port comes from PORT (default 7700) so runs can use a free port.
import http from 'node:http';
const UP = process.env.UPSTREAM || 'http://127.0.0.1:7674';
const OWNER = 'user:owner';
const json = (res, code, body) => { res.writeHead(code, { 'content-type': 'application/json' }); res.end(JSON.stringify(body)); };
const read = (req) => new Promise((ok) => { const c = []; req.on('data', (d) => c.push(d)); req.on('end', () => ok(Buffer.concat(c))); });
async function up(path, method, headers, body) {
  const r = await fetch(UP + path, { method, headers: { authorization: headers.authorization || '', 'content-type': 'application/json' }, body: body?.length ? body : undefined });
  return { status: r.status, text: await r.text() };
}
const log = [];
http.createServer(async (req, res) => {
  const url = new URL(req.url, 'http://x'); const body = await read(req);
  log.push(`${req.method} ${url.pathname}`);
  try {
    if (url.pathname === '/__log') return json(res, 200, log);
    if (url.pathname === '/control/mcp' && req.method === 'POST') {
      const m = JSON.parse(body.toString());
      if (m.method === 'initialize') return json(res, 200, { jsonrpc: '2.0', id: m.id, result: { protocolVersion: '2025-03-26', capabilities: { tools: {} }, serverInfo: { name: 'local-door', version: '0' } } });
      if (m.method === 'tools/list') return json(res, 200, { jsonrpc: '2.0', id: m.id, result: { tools: [{ name: 'list_graphs', description: 'List graphs on this Sophia.', inputSchema: { type: 'object', properties: {} } }] } });
      if (m.method === 'tools/call' && m.params?.name === 'list_graphs') {
        const r = await up('/mcp', 'POST', req.headers, Buffer.from(JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'tools/call', params: { name: 'list_graphs', arguments: {} } })));
        const reply = JSON.parse(r.text).result || {}; const payload = reply.structuredContent || JSON.parse(reply.content?.[0]?.text || '{}'); const rows = (payload.graphs || []).map((g) => ({ graphId: g.graph_id, owner: OWNER, ownerPrincipal: OWNER, role: 'owner', lifecycleState: 'active', title: g.title }));
        return json(res, 200, { jsonrpc: '2.0', id: m.id, result: { content: [{ type: 'text', text: JSON.stringify(rows) }], structuredContent: rows } });
      }
      return json(res, 200, { jsonrpc: '2.0', id: m.id, error: { code: -32601, message: 'unknown control method' } });
    }
    const m = url.pathname.match(/^\/o\/([^/]+)\/g\/([^/]+)(\/.*)?$/);
    if (m) {
      const [, owner, graph, rest = '/'] = m;
      if (decodeURIComponent(owner) !== OWNER) return json(res, 404, { code: 'graph_not_found' });
      if (rest === '/activate') return json(res, 200, { ready: true, status: 'ready', phase: 'ready' });
      let out = body;
      if (rest === '/mcp' && body.length) {            // the cell boundary: bind the graph named by the path
        const rpc = JSON.parse(body.toString());
        if (rpc.method === 'tools/call') { const a = (rpc.params.arguments ||= {}); if (!a.graphId && !a.graph_id) a.graphId = graph; out = Buffer.from(JSON.stringify(rpc)); }
      }
      const r = await up(rest + url.search, req.method, req.headers, out);
      res.writeHead(r.status, { 'content-type': 'application/json' }); return res.end(r.text);
    }
    return json(res, 404, { code: 'not_found' });
  } catch (e) { return json(res, 502, { code: 'door_error', message: String(e) }); }
}).listen(Number(process.env.PORT || 7700), '127.0.0.1', function () { console.error(`door on ${this.address().port} ->`, UP); });
