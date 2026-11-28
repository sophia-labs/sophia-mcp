// Drive a stdio MCP server (a `sophia-mcp` child) with newline-delimited JSON-RPC.
import fs from 'node:fs';
import { spawn } from 'node:child_process';
import { alive, sleep, stripAnsi, waitGone } from './proc.mjs';
import { toolPayload } from './mcp-http.mjs';

export class StdioClient {
  /** @param {string} bin @param {string[]} args @param {{env:object, log:string}} o */
  constructor(bin, args, { env, log, cwd }) {
    this.bin = bin; this.args = args; this.env = env; this.log = log; this.cwd = cwd;
    this.pending = new Map(); this.nextId = 1; this.stderrTail = []; this.buf = '';
  }

  start() {
    const logFd = fs.openSync(this.log, 'a');
    this.child = spawn(this.bin, this.args, { env: this.env, cwd: this.cwd, stdio: ['pipe', 'pipe', 'pipe'] });
    this.pid = this.child.pid;
    this.child.stdin.on('error', () => {});
    this.child.stdout.on('data', (d) => {
      this.buf += d;
      let i;
      while ((i = this.buf.indexOf('\n')) >= 0) {
        const line = this.buf.slice(0, i).trim(); this.buf = this.buf.slice(i + 1);
        if (!line) continue;
        let msg; try { msg = JSON.parse(line); } catch { continue; }
        const p = this.pending.get(msg.id);
        if (p) { this.pending.delete(msg.id); p.resolve(msg); }
      }
    });
    this.child.stderr.on('close', () => { try { fs.closeSync(logFd); } catch {} });
    this.child.stderr.on('data', (d) => {
      try { fs.writeSync(logFd, d); } catch {}
      for (const l of stripAnsi(d).split('\n')) if (l.trim()) this.stderrTail.push(l);
      if (this.stderrTail.length > 200) this.stderrTail.splice(0, this.stderrTail.length - 200);
    });
    this.exited = new Promise((resolve) => this.child.on('exit', (code, signal) => {
      this.exit = { code, signal };
      for (const p of this.pending.values()) p.reject(new Error(`client exited (${code ?? signal}) before replying: ${this.errorSummary()}`));
      this.pending.clear();
      resolve(this.exit);
    }));
    return this;
  }

  /** The error chain the client printed, on one line. */
  errorSummary() {
    const t = this.stderrTail;
    const i = t.findIndex((l) => /^Error: /.test(l));
    if (i >= 0) return t.slice(i).filter((l) => !/^Caused by:?$/.test(l.trim())).map((l) => l.trim()).join(' / ').slice(0, 300);
    const errs = t.filter((l) => /ERROR|error/.test(l));
    return (errs.at(-1) || t.at(-1) || 'no stderr').trim().slice(0, 300);
  }

  request(method, params, timeoutMs = 20000) {
    if (this.exit) return Promise.reject(new Error(`client already exited (${this.exit.code ?? this.exit.signal}): ${this.errorSummary()}`));
    const id = this.nextId++;
    const t0 = Date.now();
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => { this.pending.delete(id); reject(new Error(`no reply to ${method} in ${timeoutMs} ms`)); }, timeoutMs);
      this.pending.set(id, {
        resolve: (m) => { clearTimeout(timer); m.ms = Date.now() - t0; resolve(m); },
        reject: (e) => { clearTimeout(timer); reject(e); },
      });
      this.child.stdin.write(JSON.stringify({ jsonrpc: '2.0', id, method, ...(params === undefined ? {} : { params }) }) + '\n');
    });
  }

  notify(method, params) {
    if (!this.exit) this.child.stdin.write(JSON.stringify({ jsonrpc: '2.0', method, ...(params ? { params } : {}) }) + '\n');
  }

  async initialize(timeoutMs) {
    const r = await this.request('initialize', { protocolVersion: '2025-03-26', capabilities: {}, clientInfo: { name: 'conformance', version: '0' } }, timeoutMs);
    if (r.error) throw new Error(`initialize: ${r.error.message}`);
    this.notify('notifications/initialized');
    return r.result;
  }

  /** tools/call -> { ok, payload, error, isError } (throws only on no reply). */
  async callTool(name, args = {}, timeoutMs) {
    const r = await this.request('tools/call', { name, arguments: args }, timeoutMs);
    const payload = toolPayload(r.result);
    const isError = Boolean(r.result?.isError);
    return { ok: !r.error && !isError && r.result !== undefined, payload, error: r.error, isError, ms: r.ms };
  }

  /**
   * End the client the way a host would.
   * mode 'eof': close stdin, wait; then SIGTERM; then SIGKILL.
   * mode 'term': SIGTERM, wait; then SIGKILL.  mode 'kill': SIGKILL.
   * Returns { how, ms }: which step actually ended it.
   */
  async close(mode = 'eof', graceMs = 5000) {
    if (!this.child || this.exit) return { how: 'already-exited', ms: 0 };
    const t0 = Date.now();
    const steps = mode === 'eof' ? ['eof', 'SIGTERM', 'SIGKILL'] : mode === 'term' ? ['SIGTERM', 'SIGKILL'] : ['SIGKILL'];
    for (const s of steps) {
      if (s === 'eof') this.child.stdin.end(); else this.child.kill(s);
      if (await waitGone(this.pid, s === 'SIGKILL' ? 3000 : graceMs)) { await this.exited; return { how: s, ms: Date.now() - t0 }; }
    }
    return { how: 'still-alive', ms: Date.now() - t0 };
  }

  get alive() { return alive(this.pid); }
}

export { sleep };
