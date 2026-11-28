// Process and filesystem helpers shared by every suite. No dependencies.
import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { spawn } from 'node:child_process';

export const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/** A port that was free a moment ago. Never 7674, and never one this process handed out before (suites run
 * concurrently). Taken below the kernel's ephemeral range: a port from bind(0) is in that range, where every
 * outgoing connection on the machine (other seats' too) also takes its source port, so one can be taken between
 * this check and the engine's bind (gardend serve then exits 2, "bind loopback API: Address already in use"). */
const handedOut = new Set();
const ephemeralLow = (() => { try { return Number(fs.readFileSync('/proc/sys/net/ipv4/ip_local_port_range', 'utf8').trim().split(/\s+/)[0]) || 32768; } catch { return 32768; } })();
const PORT_LOW = 20000, PORT_HIGH = Math.max(PORT_LOW + 1000, Math.min(ephemeralLow, 32768));
const canBind = (port) => new Promise((resolve) => {
  const s = net.createServer();
  s.once('error', () => resolve(false));
  s.listen(port, '127.0.0.1', () => s.close(() => resolve(true)));
});
export async function freePort() {
  for (let i = 0; i < 2000; i++) {
    const port = PORT_LOW + Math.floor(Math.random() * (PORT_HIGH - PORT_LOW));
    if (port === 7674 || handedOut.has(port)) continue;
    if (await canBind(port)) { handedOut.add(port); return port; }
  }
  throw new Error(`no free port in ${PORT_LOW}-${PORT_HIGH}`);
}

/** A fresh temporary directory (real path, so /proc matching is exact). */
export function makeRoot(prefix = 'sophia-conformance-') {
  return fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), prefix)));
}

/**
 * The environment for every child: the caller's, minus anything that would
 * steer an engine or client to a real profile, plus `extra`.
 */
export function cleanEnv(extra = {}) {
  const env = { ...process.env };
  for (const k of Object.keys(env)) {
    if (/^(GARDEN_|SOPHIA_MCP_|SOPHIA_HOME$|SOPHIA_TOKEN$|SOPHIA_DOOR$|VEHICLE_|XDG_DATA_HOME$|XDG_CONFIG_HOME$|XDG_STATE_HOME$)/.test(k)) delete env[k];
  }
  return { ...env, RUST_BACKTRACE: '0', NO_COLOR: '1', GARDEN_NO_UPDATE_CHECK: '1', ...extra };
}

/** Every live process with pid, ppid, argv, environ and exe. */
export function listProcs() {
  const out = [];
  for (const d of fs.readdirSync('/proc')) {
    if (!/^\d+$/.test(d)) continue;
    try {
      const stat = fs.readFileSync(`/proc/${d}/stat`, 'utf8');
      const rest = stat.slice(stat.lastIndexOf(')') + 2).split(' ');
      const cmd = fs.readFileSync(`/proc/${d}/cmdline`, 'utf8').split('\0').filter(Boolean);
      let env = '';
      try { env = fs.readFileSync(`/proc/${d}/environ`, 'utf8'); } catch {}
      let exe = '';
      try { exe = fs.readlinkSync(`/proc/${d}/exe`).replace(/ \(deleted\)$/, ''); } catch {}
      out.push({ pid: Number(d), state: rest[0], ppid: Number(rest[1]), cmd, env, exe });
    } catch {}
  }
  return out;
}

/** Live (non-zombie) processes that belong to a test root: argv or HOME under it. */
export function procsUnder(root) {
  // `root` must match as a whole path: a sibling such as <run>/ride-host is
  // not under <run>/ride (suites run concurrently in sibling roots).
  const inside = (p) => p === root || p.startsWith(root + '/');
  return listProcs().filter((p) =>
    p.state !== 'Z' && p.pid !== process.pid &&
    (p.cmd.some((arg) => inside(arg) || arg.split(/[=:,]/).some(inside)) ||
      p.env.split('\0').some((kv) => kv.startsWith('HOME=') && inside(kv.slice(5)))));
}

/** Engine instances under a root: processes of the engine binary whose parent is not one. */
export function enginesUnder(root, engineBin) {
  const real = fs.realpathSync(engineBin);
  const all = procsUnder(root).filter((p) => p.exe === real);
  const pids = new Set(all.map((p) => p.pid));
  return all.filter((p) => !pids.has(p.ppid));
}

export const describeProc = (p) => `pid ${p.pid} (ppid ${p.ppid}) ${path.basename(p.cmd[0] || p.exe)} ${p.cmd.slice(1).join(' ')}`.trim();

export function alive(pid) {
  try { process.kill(pid, 0); } catch { return false; }
  try {
    const stat = fs.readFileSync(`/proc/${pid}/stat`, 'utf8');
    return stat.slice(stat.lastIndexOf(')') + 2)[0] !== 'Z';
  } catch { return false; }
}

export async function waitGone(pid, ms) {
  const end = Date.now() + ms;
  while (Date.now() < end) { if (!alive(pid)) return true; await sleep(50); }
  return !alive(pid);
}

/** SIGTERM everything under root, then SIGKILL what is left. Returns what it found. */
export async function reap(root, graceMs = 5000) {
  const found = procsUnder(root);
  for (const p of found) { try { process.kill(p.pid, 'SIGTERM'); } catch {} }
  await Promise.all(found.map((p) => waitGone(p.pid, graceMs)));
  for (const p of found) { if (alive(p.pid)) { try { process.kill(p.pid, 'SIGKILL'); } catch {} } }
  await Promise.all(found.map((p) => waitGone(p.pid, 2000)));
  return found;
}

/** Run a command to completion: { code, signal, stdout, stderr, ms }. */
export function run(bin, args, { env, timeoutMs = 20000, cwd, input } = {}) {
  return new Promise((resolve) => {
    const t0 = Date.now();
    // `input`: written to the child's stdin, which is then closed (stdin is otherwise ignored).
    const child = spawn(bin, args, { env, cwd, stdio: [input === undefined ? 'ignore' : 'pipe', 'pipe', 'pipe'] });
    if (input !== undefined) { child.stdin.on('error', () => {}); child.stdin.end(input); }
    let stdout = '', stderr = '';
    child.stdout.on('data', (d) => { stdout += d; });
    child.stderr.on('data', (d) => { stderr += d; });
    const timer = setTimeout(() => child.kill('SIGKILL'), timeoutMs);
    child.on('error', (e) => { clearTimeout(timer); resolve({ code: -1, signal: null, stdout, stderr: String(e), ms: Date.now() - t0 }); });
    child.on('close', (code, signal) => { clearTimeout(timer); resolve({ code, signal, stdout, stderr, ms: Date.now() - t0 }); });
  });
}

/** Every file under `dir` (relative paths), for "left nothing behind" checks. */
export function listTree(dir) {
  const out = [];
  const walk = (d) => {
    let entries;
    try { entries = fs.readdirSync(d, { withFileTypes: true }); } catch { return; }
    for (const e of entries) { const p = path.join(d, e.name); out.push(path.relative(dir, p) + (e.isDirectory() ? '/' : '')); if (e.isDirectory()) walk(p); }
  };
  walk(dir);
  return out;
}

/** Files named `name` under `dir`, at most `depth` levels down. */
export function findFiles(dir, name, depth = 6) {
  const out = [];
  const walk = (d, n) => {
    let entries;
    try { entries = fs.readdirSync(d, { withFileTypes: true }); } catch { return; }
    for (const e of entries) {
      const p = path.join(d, e.name);
      if (e.isFile() && e.name === name) out.push(p);
      else if (e.isDirectory() && n > 0) walk(p, n - 1);
    }
  };
  walk(dir, depth);
  return out;
}

export function readJson(file) {
  try { return JSON.parse(fs.readFileSync(file, 'utf8')); } catch { return undefined; }
}

/** `p` shown relative to `home` as `~/...`, for one-line reasons. */
export const tilde = (p, home) => (p && home && p.startsWith(home) ? '~' + p.slice(home.length) : p);

export const stripAnsi = (s) => String(s).replace(/\x1b\[[0-9;]*m/g, '');
