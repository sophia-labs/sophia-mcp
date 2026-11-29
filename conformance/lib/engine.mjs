// Start, stop and query a `gardend serve` on a temporary home and a free port.
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { alive, cleanEnv, findFiles, freePort, readJson, run, sleep, waitGone } from './proc.mjs';

/** A bin directory holding `gardend` -> engine, so tools can find it on PATH with no flag. */
export function binDirFor(root, engineBin) {
  const dir = path.join(root, 'bin');
  fs.mkdirSync(dir, { recursive: true });
  const link = path.join(dir, 'gardend');
  if (!fs.existsSync(link)) fs.symlinkSync(fs.realpathSync(engineBin), link);
  return dir;
}

/** The environment a tool sees in a test: HOME and PATH point into the root. */
export function toolEnv(root, home, engineBin, extra = {}) {
  // SOPHIA_MCP_LOCAL_PORT=0: a client that starts an engine must never take
  // the real default port 7674 (some clients default to it when it is free).
  return cleanEnv({ HOME: home, PATH: `${binDirFor(root, engineBin)}:${process.env.PATH}`, SOPHIA_MCP_LOCAL_PORT: '0', ...extra });
}

/** Engine starts that had to move port once (prove.mjs prints them). */
export const portRetries = [];
/** Copy a failed engine's log out of the suite root, which is removed when the suite ends. */
function keepLog(file, name) {
  try {
    const dir = path.join(process.env.CONFORMANCE_KEEP_DIR || path.join(os.tmpdir(), 'sophia-conformance-kept-logs'));
    fs.mkdirSync(dir, { recursive: true });
    const dest = path.join(dir, `${name}-${Date.now()}.log`);
    fs.copyFileSync(file, dest);
    return dest;
  } catch { return file; }
}

export class Engine {
  /**
   * @param {object} o
   * @param {string} o.bin      engine binary
   * @param {string} o.root     test root (logs and bin dir live here)
   * @param {string} o.home     HOME for the engine
   * @param {string} [o.profile] --profile; omitted = the engine's own default
   * @param {number} [o.port]   --port; default a free one
   * @param {string} [o.name]   log name
   */
  constructor(o) {
    Object.assign(this, o);
    this.name ||= 'engine';
    fs.mkdirSync(this.home, { recursive: true });
    fs.mkdirSync(path.join(this.root, 'logs'), { recursive: true });
    this.starts = 0;
  }

  get base() { return `http://127.0.0.1:${this.port}`; }
  get mcpUrl() { return `${this.base}/mcp`; }
  env(extra) { return toolEnv(this.root, this.home, this.bin, { ...(this.envExtra || {}), ...(extra || {}) }); }

  /** Spawn and wait until /health answers and a discovery record for this port names our pid. */
  async start({ timeoutMs = 30000 } = {}) {
    this.port ||= await freePort();
    const args = ['serve'];
    if (this.profile) args.push('--profile', this.profile);
    args.push('--port', String(this.port));
    const log = fs.openSync(path.join(this.root, 'logs', `${this.name}.${++this.starts}.log`), 'a');
    this.child = spawn(this.bin, args, { env: this.env(), stdio: ['ignore', log, log] });
    fs.closeSync(log);
    this.exited = new Promise((resolve) => this.child.on('exit', (code, signal) => resolve({ code, signal })));
    this.pid = this.child.pid;
    const t0 = Date.now();
    let early;
    this.exited.then((x) => { early = x; });
    while (Date.now() - t0 < timeoutMs) {
      if (early) {
        const logFile = path.join(this.root, 'logs', `${this.name}.${this.starts}.log`);
        let tail = ''; try { tail = fs.readFileSync(logFile, 'utf8').trim().split('\n').slice(-12).join('\n'); } catch {}
        // The port was taken between our check and the engine's bind (exit 1 "is not free" from serve's probe,
        // exit 2 "bind loopback API: Address already in use" after it): once, on another port.
        if (!this.portRetried && /is not free|bind loopback API: Address already in use/.test(tail)) {
          this.portRetried = true;
          const was = this.port;
          this.port = await freePort();
          this.portNote = `port ${was} was taken before the engine bound it (exit ${early.code}); started again on another port`;
          portRetries.push(`${this.name}: ${this.portNote}`);
          return this.start({ timeoutMs });
        }
        const kept = keepLog(logFile, this.name);
        throw new Error(`engine exited during start (${JSON.stringify(early)}); log kept at ${kept}; last lines: ${tail.split('\n').slice(-3).join(' | ').slice(0, 400)}`);
      }
      const rec = this.findRecord();
      if (rec && rec.json.pid === this.pid) {
        try {
          const r = await fetch(`${this.base}/health`, { signal: AbortSignal.timeout(2000) });
          if (r.ok) {
            this.recordPath = rec.file;
            this.profileDir = path.dirname(rec.file);
            this.key = readJson(path.join(this.profileDir, 'selfhost-key.json'))?.key || rec.json.token;
            this.startMs = Date.now() - t0;
            return this;
          }
        } catch {}
      }
      await sleep(100);
    }
    throw new Error(`engine not ready after ${timeoutMs} ms (no live loopback.json for port ${this.port})`);
  }

  /** The discovery record for this engine: under --profile, else anywhere under HOME with our port. */
  findRecord() {
    const files = this.profile ? [path.join(this.profile, 'loopback.json')] : findFiles(this.home, 'loopback.json');
    for (const file of files) {
      const json = readJson(file);
      if (json && json.port === this.port) return { file, json };
    }
    return undefined;
  }

  /** SIGTERM and wait; SIGKILL after graceMs. */
  async stop(graceMs = 15000) {
    if (!this.child || !alive(this.pid)) return { already: true };
    const t0 = Date.now();
    this.child.kill('SIGTERM');
    // Gone means reaped: until node sees the exit, the pid is a zombie that kill(pid, 0) still finds, and an engine
    // started next on the same profile reads it as "Sophia is already running" (and exits 0).
    const reaped = () => Promise.race([this.exited, sleep(5000)]);
    if (await waitGone(this.pid, graceMs)) { await reaped(); return { ms: Date.now() - t0, forced: false }; }
    this.child.kill('SIGKILL');
    await waitGone(this.pid, 3000);
    await reaped();
    return { ms: Date.now() - t0, forced: true };
  }

  async kill9() {
    this.child.kill('SIGKILL');
    // Wait for the exit event, not for the pid to look dead. A killed process is a
    // zombie as soon as its main thread goes, while its other threads can still hold
    // the listening socket for a moment; a restart in that window meets a port that
    // still accepts and a pid that still has a /proc entry, and the engine rightly
    // says "already running". The exit event comes only after the whole process is
    // reaped, so every socket and lock it held is closed.
    await Promise.race([this.exited, sleep(5000)]);
    await waitGone(this.pid, 5000);
  }

  /** Run a gardend subcommand with this engine's environment. */
  cli(args, opts = {}) { return run(this.bin, args, { env: this.env(), timeoutMs: 20000, ...opts }); }

  /** Mint a scoped token: { token, id }. */
  async mintToken(grant, label = `conf-${grant}`) {
    const args = ['token', 'create', '--label', label, '--grant', grant, '--json'];
    if (this.profileDir) args.push('--profile-dir', this.profileDir);
    const r = await this.cli(args);
    const j = (() => { try { return JSON.parse(r.stdout); } catch { return undefined; } })();
    if (r.code !== 0 || !j?.token) throw new Error(`token create --grant ${grant} failed: exit ${r.code} ${r.stderr.trim().slice(0, 200)}`);
    return { token: j.token, id: j.record?.tokenId };
  }

  async revokeToken(id) {
    const args = ['token', 'revoke', id];
    if (this.profileDir) args.push('--profile-dir', this.profileDir);
    const r = await this.cli(args);
    if (r.code !== 0) throw new Error(`token revoke failed: exit ${r.code} ${r.stderr.trim().slice(0, 200)}`);
  }
}
