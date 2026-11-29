// A stand-in for a bundled service that asks for the grapevine grant: it reports what the supervisor gave it.
import http from 'node:http';
http.createServer((req, res) => {
  if (req.url === '/health') { res.end('{"ok":true}'); return; }
  res.setHeader('content-type', 'application/json');
  res.end(JSON.stringify({ grantEnv: process.env.SOPHIA_SERVICE_GRANT ?? null, graphsEnv: process.env.SOPHIA_SERVICE_GRAPHS ?? null, hasToken: Boolean(process.env.MNEMOSYNE_MCP_ACCESS_TOKEN) }));
}).listen(Number(process.env.PORT), process.env.GARDEN_SERVICE_HOST ?? '127.0.0.1');
