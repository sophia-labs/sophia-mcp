// Records when it started; reports it on /health.
import http from 'node:http'; const at = new Date().toISOString();
http.createServer((q, s) => s.end(JSON.stringify({ ok: true, startedAt: at }))).listen(Number(process.env.PORT), '127.0.0.1');
