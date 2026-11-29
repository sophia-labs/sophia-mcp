// A stand-in local service for the door suite (no dependencies). gardend
// starts it from GARDEN_SERVICES_DIR and proxies /services/echo/... to it.
//   /health                 200
//   .../events              text/event-stream: three events, 150 ms apart
//   .../poll?waitMs=<n>     answers after n ms (at most 5000)
//   anything else           200 JSON: the forwarded path, query and graph headers
import http from 'node:http';

const port = Number(process.env.PORT);
const host = process.env.GARDEN_SERVICE_HOST || '127.0.0.1';
const json = (res, code, body) => { res.writeHead(code, { 'content-type': 'application/json' }); res.end(JSON.stringify(body)); };

http.createServer((req, res) => {
  const url = new URL(req.url, 'http://x');
  if (url.pathname === '/health') return json(res, 200, { ok: true });
  if (url.pathname.endsWith('/events')) {
    res.writeHead(200, { 'content-type': 'text/event-stream', 'cache-control': 'no-cache' });
    let n = 0;
    const tick = () => {
      n += 1;
      res.write(`id: ${n}\ndata: ${JSON.stringify({ n, at: Date.now() })}\n\n`);
      if (n < 3) setTimeout(tick, 150); else res.end();
    };
    return tick();
  }
  if (url.pathname.endsWith('/poll')) {
    const wait = Math.min(Number(url.searchParams.get('waitMs') || 0), 5000);
    const t0 = Date.now();
    return setTimeout(() => json(res, 200, { waitedMs: Date.now() - t0 }), wait);
  }
  return json(res, 200, {
    path: url.pathname,
    query: url.search,
    graphId: req.headers['x-graph-id'] ?? null,
    graphOwner: req.headers['x-graph-owner'] ?? null,
    graphRole: req.headers['x-sophia-graph-role'] ?? null,
  });
}).listen(port, host);
