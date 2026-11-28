// The cli-door group: the `sophia` command line through a door, as checks.
// It follows the claims of scripts/sophia-door-session.sh, on a fresh HOME
// with no engine of its own, against whatever door the suite was given.
// Exit codes: 0 done, 1 failed, 2 usage, 3 not offered by this door,
// 4 refused by a role or a binding.
import fs from 'node:fs';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { rpc } from '../lib/mcp-http.mjs';
import { cleanEnv, listTree, run } from '../lib/proc.mjs';
import { ensure, skip } from '../lib/runner.mjs';

const parse = (s) => { try { return JSON.parse(s); } catch {} for (const l of String(s).trim().split('\n').reverse()) { try { return JSON.parse(l); } catch {} } return undefined; };
const said = (r) => `exit ${r.code ?? r.signal}; ${(r.stderr || r.stdout || '').trim().split('\n').slice(-1)[0]?.slice(0, 140) || 'no output'}`;

/** Run with stdin text. */
function runIn(bin, args, input, opts) {
  return new Promise((resolve) => {
    const c = spawn(bin, args, { env: opts.env, cwd: opts.cwd, stdio: ['pipe', 'pipe', 'pipe'] });
    let stdout = '', stderr = '';
    c.stdout.on('data', (d) => { stdout += d; }); c.stderr.on('data', (d) => { stderr += d; });
    const timer = setTimeout(() => c.kill('SIGKILL'), 30000);
    c.on('close', (code, signal) => { clearTimeout(timer); resolve({ code, signal, stdout, stderr }); });
    c.stdin.on('error', () => {}); c.stdin.end(input);
  });
}

/** Run with the reader of stdout gone before the program writes. */
function runClosedPipe(bin, args, opts) {
  return new Promise((resolve) => {
    const c = spawn(bin, args, { env: opts.env, cwd: opts.cwd, stdio: ['ignore', 'pipe', 'pipe'] });
    c.stdout.destroy();
    let stderr = '';
    c.stderr.on('data', (d) => { stderr += d; });
    const timer = setTimeout(() => c.kill('SIGKILL'), 30000);
    c.on('close', (code, signal) => { clearTimeout(timer); resolve({ code, signal, stderr }); });
  });
}

/**
 * t: the door scenario; o: runDoor's options (base, owner, graph, otherGraph,
 * roles, sophia, root); door name `d`.
 */
export async function cliDoorGroup(t, o, { base, ctl, graph }) {
  if (!o.sophia) { await t.skip('cli-door', {}, 'no --sophia given: the cli-door group drives the `sophia` binary'); return; }
  const editor = o.roles.editor?.token, viewer = o.roles.viewer?.token;
  const root = fs.mkdtempSync(path.join(o.root || fs.mkdtempSync(path.join(process.env.TMPDIR || '/tmp', 'sophia-cli-door-')), 'cli-door-'));
  const home = path.join(root, 'home'); fs.mkdirSync(home, { recursive: true });
  const env = cleanEnv({ HOME: home, TMPDIR: root, SOPHIA_MCP_LOCAL_PORT: '0', SOPHIA_MCP_NO_UPDATE_CHECK: '1' });
  const go = (args, extra = {}) => run(o.sophia, args, { env: { ...env, ...extra }, cwd: root, timeoutMs: 30000 });
  const name = 'conf';
  const cred = path.join(home, '.config', 'sophia', 'credentials', `${name}.token`);
  const doorsFile = path.join(home, '.config', 'sophia', 'doors.toml');

  const add = await go(['door', 'add', name, base, '--json']);
  await t.check('cli-door-add-with-url', { known: 'D4', ms: add.ms }, () => {
    ensure(add.code === 0 && parse(add.stdout)?.door === name, `sophia door add ${name} <base>: ${said(add)}`);
  });

  await t.check('cli-door-login-from-stdin-stores-0600', { known: 'D4' }, async () => {
    ensure(editor, 'no editor credential given');
    const r = await runIn(o.sophia, ['login', name, '--json'], `${editor}\n`, { env, cwd: root });
    const j = parse(r.stdout);
    ensure(r.code === 0 && j?.door === name, `printf <token> | sophia login: ${said(r)}`);
    if (j.stored === 'file') {
      const mode = fs.statSync(cred).mode & 0o777;
      ensure(mode === 0o600, `credential file mode ${mode.toString(8)}, expected 600`);
    }
    const inDoors = fs.existsSync(doorsFile) && fs.readFileSync(doorsFile, 'utf8').includes(editor);
    ensure(!inDoors, 'the token was written into doors.toml');
    return `stored: ${j.stored}`;
  });

  await t.check('cli-door-login-refuses-a-token-argument', { known: 'D4' }, async () => {
    const before = fs.existsSync(cred) ? fs.readFileSync(cred, 'utf8') : '';
    const r = await go(['login', name, 'conformance-not-a-real-token']);
    const after = fs.existsSync(cred) ? fs.readFileSync(cred, 'utf8') : '';
    ensure(r.code === 2, `sophia login ${name} <token>: ${said(r)} (expected exit 2, usage)`);
    ensure(before === after, 'the stored credential changed');
  });

  const ls = await go(['graph', 'ls', '--door', name, '--json']);
  const lsj = parse(ls.stdout);
  const grammar = lsj?.grammar;
  await t.check('cli-door-graph-ls-via-control-plane', { known: 'D4', ms: ls.ms }, () => {
    ensure(ls.code === 0 && lsj, `sophia graph ls --door: ${said(ls)}`);
    ensure(grammar === true, `the door does not speak the door grammar (grammar: ${grammar}), so the list did not come from the control plane`);
    const ids = (lsj.graphs || []).map((g) => g.graphId ?? g.graph_id);
    ensure(ids.includes(graph), `graph ls lists [${ids}], not ${graph}`);
    return `${ids.length} graphs, grammar true`;
  });

  const content = `Through the door: CONF-${Date.now().toString(36)}.`;
  await t.check('cli-door-call-graph-writes-then-reads', { known: 'D4' }, async () => {
    const w = await go(['call', 'write_document', '--door', name, '--graph', graph, JSON.stringify({ document_id: 'cli-door-doc', title: 'cli door', content, format: 'markdown' }), '--json']);
    ensure(w.code === 0 && parse(w.stdout)?.structuredContent?.success === true, `call write_document --graph ${graph}: ${said(w)}`);
    const r = await go(['call', 'read_document', '--door', name, '--graph', graph, JSON.stringify({ document_id: 'cli-door-doc', format: 'markdown' }), '--json']);
    const got = parse(r.stdout)?.structuredContent?.content;
    ensure(r.code === 0 && got === content, `call read_document: ${r.code === 0 ? `content ${JSON.stringify(got)?.slice(0, 80)}` : said(r)}`);
  });

  await t.check('cli-door-call-naming-another-graph-exits-4', { known: 'D4' }, async () => {
    const other = o.otherGraph || `${graph}-not-this-one`;
    const r = await go(['call', 'read_document', '--door', name, '--graph', graph, JSON.stringify({ graph_id: other, document_id: 'cli-door-doc' }), '--json']);
    ensure(r.code === 4, `a call under --graph ${graph} naming graph_id ${other}: ${said(r)} (expected exit 4, refused by the binding)`);
  });

  await t.check('cli-door-viewer-reads', { known: 'D4' }, async () => {
    if (!viewer) skip('no viewer credential given');
    const r = await go(['call', 'read_document', '--door', name, '--graph', graph, JSON.stringify({ document_id: 'cli-door-doc', format: 'markdown' }), '--json'], { SOPHIA_TOKEN: viewer });
    ensure(r.code === 0 && r.stdout.includes(content), `SOPHIA_TOKEN=<viewer> call read_document: ${said(r)}`);
  });

  await t.check('cli-door-viewer-write-exits-4', { known: 'D4' }, async () => {
    if (!viewer) skip('no viewer credential given');
    const r = await go(['call', 'write_document', '--door', name, '--graph', graph, JSON.stringify({ document_id: 'cli-door-doc', content: 'A viewer must not write this.' }), '--json'], { SOPHIA_TOKEN: viewer });
    ensure(r.code === 4, `SOPHIA_TOKEN=<viewer> call write_document: ${said(r)} (expected exit 4)`);
    const back = await go(['call', 'read_document', '--door', name, '--graph', graph, JSON.stringify({ document_id: 'cli-door-doc', format: 'markdown' }), '--json']);
    ensure(back.stdout.includes(content) && !back.stdout.includes('must not write'), 'the document changed');
  });

  // Graph creation through a grammar door's control plane (engine >= 33c8211):
  // a token holding graphs.write creates and the new address answers; a
  // member token is refused (exit 4).
  await t.check('cli-door-graph-new-with-graphs-write-creates', { known: 'control-create' }, async () => {
    const owner = 'conf-owner';
    ensure((await go(['door', 'add', owner, base, '--json'])).code === 0, 'door add conf-owner failed');
    try {
      const li = await runIn(o.sophia, ['login', owner, '--json'], `${o.roles.owner.token}\n`, { env, cwd: root });
      ensure(li.code === 0, `login with the owner key: ${said(li)}`);
      const id = `cli-door-new-${Date.now().toString(36)}`;
      const r = await go(['graph', 'new', id, '--door', owner, '--json']);
      ensure(r.code === 0, `sophia graph new --door (owner key): ${said(r)}`);
      const w = await go(['call', 'write_document', '--door', owner, '--graph', id, JSON.stringify({ document_id: 'first', content: 'made through the door', format: 'markdown' }), '--json']);
      ensure(w.code === 0, `a call at the new graph's address: ${said(w)}`);
      return `created ${id} ${parse(r.stdout)?.via ? `via ${parse(r.stdout).via}` : ''}; a write at its address answered`;
    } finally { await go(['door', 'rm', owner, '--json']); } // the row fails on its own; it must not leave a token for the logout row
  });
  await t.check('cli-door-graph-new-with-a-member-token-exits-4', { known: 'control-create' }, async () => {
    const r = await go(['graph', 'new', `cli-door-member-${Date.now().toString(36)}`, '--door', name, '--json']);
    ensure(r.code === 4, `sophia graph new --door with a member token: ${said(r)} (expected exit 4)`);
  });

  await t.check('cli-door-closed-pipe-exits-0', { known: 'D4' }, async () => {
    const r = await runClosedPipe(o.sophia, ['call', 'list_graphs', '{}', '--door', name, '--json'], { env, cwd: root });
    ensure(!/panicked/.test(r.stderr), `panicked on a closed pipe: ${r.stderr.trim().split('\n')[0].slice(0, 140)}`);
    ensure(r.code === 0, `exit ${r.code ?? r.signal} with stdout closed: ${r.stderr.trim().split('\n').slice(-1)[0]?.slice(0, 140)}`);
  });

  await t.check('cli-door-logout-then-graph-ls-fails-plainly', { known: 'D4' }, async () => {
    const out = await go(['logout', name, '--json']);
    ensure(out.code === 0 && parse(out.stdout)?.forgotten === true, `sophia logout: ${said(out)}`);
    ensure(!fs.existsSync(cred), 'the credential file is still there');
    const r = await go(['graph', 'ls', '--door', name, '--json']);
    ensure(r.code === 1, `graph ls after logout: ${said(r)} (expected exit 1)`);
    ensure(!/panicked|stack backtrace/i.test(r.stderr), 'it failed with a panic or a backtrace');
    return (r.stderr.trim().split('\n').find((l) => l.trim()) || '').slice(0, 140);
  });
  const left = listTree(home).filter((f) => /token/.test(f) && !f.endsWith('/'));
  if (left.length) await t.check('cli-door-no-token-left-after-logout', {}, () => ensure(false, `left: ${left.join(', ')}`));
}
