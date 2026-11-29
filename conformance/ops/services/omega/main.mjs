// Becomes healthy only after 3 s, like a homeserver that takes a while.
import http from 'node:http'; const started = Date.now();
setTimeout(() => http.createServer((q, s) => s.end(JSON.stringify({ ok: true, upAfterMs: Date.now() - started }))).listen(Number(process.env.PORT), '127.0.0.1'), 3000);
