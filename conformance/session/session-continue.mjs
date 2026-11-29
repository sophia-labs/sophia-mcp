// A headed workspace-chat session in Sophia Compute, continued: message 1 creates it, 2 and 3 continue the live
// generation, the session passivates, 4 revives it, 5 continues the revived generation. Prints each command's outcome and the session's event log.
//
//   node session-continue.mjs <gardend binary> <services folder containing choreograph/ (or the choreograph folder)>
//
// Exit 0 when every message got a completed assistant message and the session never faulted; 1 otherwise.
// Mock model only (CHOREOGRAPH_WORKSPACE_CHAT_MODEL=mock:text); no model key; 127.0.0.1 only; throwaway home.
//
// The Compute seat's driver, kept here as it was written, with two changes for the conformance suite
// (session/suite.mjs runs it and reads its lines): its folders are made under $TMPDIR, and after each answer it
// prints one `ANSWER <json>` line naming the command that asked and the commandId the answering event carries.
import fs from 'node:fs'; import os from 'node:os'; import path from 'node:path'; import net from 'node:net'; import { spawn, execFileSync } from 'node:child_process';

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const bin = path.resolve(process.argv[2] ?? '');
let svc = path.resolve(process.argv[3] ?? ''); let holder;
if (!fs.existsSync(bin) || !fs.existsSync(svc)) { console.error('usage: session-continue.mjs <gardend> <services dir>'); process.exit(2); }
if (fs.existsSync(path.join(svc, 'service.json'))) {
  // A bare choreograph folder: give the engine a services dir that holds it.
  holder = fs.mkdtempSync(path.join(os.tmpdir(), 'cmp-svc.')); fs.symlinkSync(svc, path.join(holder, 'choreograph')); svc = holder;
}
const IDLE_WAIT_MS = Number(process.env.IDLE_WAIT_MS ?? 75_000);
const root = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'cmp.')));
const profile = path.join(root, 'p');
const env = { ...process.env };
for (const k of Object.keys(env)) if (/^(GARDEN_|SOPHIA_|VEHICLE_|XDG_)/.test(k)) delete env[k];
Object.assign(env, { HOME: path.join(root, 'h'), TMPDIR: root, GARDEN_SERVICES_DIR: svc, GARDEN_NO_UPDATE_CHECK: '1', NO_COLOR: '1', RUST_BACKTRACE: '0' });
fs.mkdirSync(env.HOME, { recursive: true });
const freePort = async () => { for (;;) { const p = 20000 + Math.floor(Math.random() * 10000); if (p === 7674) continue;
  if (await new Promise((res) => { const s = net.createServer(); s.once('error', () => res(false)); s.listen(p, '127.0.0.1', () => s.close(() => res(true))); })) return p; } };
const port = await freePort();
const cli = (args) => execFileSync(bin, [...args, '--profile', profile], { env, stdio: ['ignore', 'pipe', 'pipe'] }).toString();
const t0 = Date.now(); const ts = () => `+${((Date.now() - t0) / 1000).toFixed(1)}s`;
const log = (...a) => console.log(ts(), ...a);
let eng; let ok = true;
const fail = (why) => { ok = false; log('FAIL', why); };
try {
  fs.mkdirSync(path.join(profile, 'services'), { recursive: true });
  fs.writeFileSync(path.join(profile, 'services', 'choreograph.env'), 'CHOREOGRAPH_WORKSPACE_CHAT_MODEL=mock:text\n', { mode: 0o600 });
  eng = spawn(bin, ['serve', '--profile', profile, '--port', String(port)], { env, stdio: ['ignore', 'ignore', fs.openSync(path.join(root, 'engine.log'), 'w')] });
  const readJson = (f) => { try { return JSON.parse(fs.readFileSync(f, 'utf8')); } catch { return undefined; } };
  for (let i = 0; i < 600 && readJson(path.join(profile, 'loopback.json'))?.pid !== eng.pid; i++) await sleep(100);
  const key = readJson(path.join(profile, 'selfhost-key.json')).key; const base = `http://127.0.0.1:${port}`;
  const call = async (method, p, body) => { const r = await fetch(base + p, { method, headers: { Authorization: `Bearer ${key}`, 'Content-Type': 'application/json', ...(method === 'POST' && p.endsWith('/api/invocations') ? { Prefer: 'respond-async' } : {}) }, ...(body === undefined ? {} : { body: JSON.stringify(body) }) });
    const text = await r.text(); let json; try { json = JSON.parse(text); } catch {} return { status: r.status, text, json }; };
  const C = (p) => `/services/choreograph${p}`;
  const G = 'chat-g';
  const mk = await call('POST', '/mcp', { jsonrpc: '2.0', id: 1, method: 'tools/call', params: { name: 'create_graph', arguments: { graph_id: G, title: 'chat' } } });
  log('create_graph', mk.status);
  cli(['service', 'enable', 'choreograph']);
  for (let i = 0; ; i++) { const st = (await call('GET', '/api/services/choreograph/status')).json ?? {};
    if (st.healthy === true || st.health?.ok === true || st.state === 'healthy') { log('Compute healthy'); break; }
    if (i > 300) throw new Error('Compute not healthy: ' + JSON.stringify(st).slice(0, 300)); await sleep(200); }
  const wf = (await call('GET', C('/api/workflows'))).json?.workflows?.find((w) => w.name === 'workspace-chat-v1');
  if (!wf) throw new Error('workspace-chat-v1 not registered');
  const digest = wf.scriptSha256 ?? wf.definitionDigest ?? wf.digest;
  const actor = (await call('POST', C('/api/invocations'), { schema: 'choreograph.invocation-envelope.v1', invocationId: 'probe', target: { workflowName: 'x', definitionDigest: 'x' }, actorRef: 'probe' })).json;
  const actorRef = actor?.error?.details?.authenticatedActorRef ?? actor?.details?.authenticatedActorRef ?? 'user:owner';
  const inv = await call('POST', C('/api/invocations'), {
    schema: 'choreograph.invocation-envelope.v1', invocationId: `inv-${Date.now()}`, actorRef,
    target: { workflowName: 'workspace-chat-v1', workflowUri: wf.uri ?? wf.workflowUri, definitionDigest: digest },
    graph: { graphId: G }, input: { trigger: { kind: 'message', text: 'message one' }, interactionMode: 'headed' } });
  log('invoke workspace-chat-v1 (message 1):', inv.status, inv.text.slice(0, 200));
  const runId = inv.json?.runId; if (!runId) throw new Error('no run');
  let sessionId;
  for (let i = 0; i < 300 && !sessionId; i++) { sessionId = (await call('GET', C(`/api/workflows/runs/${runId}/agents`))).json?.agents?.[0]?.sessionId; if (!sessionId) await sleep(200); }
  if (!sessionId) throw new Error('no session for run ' + runId);
  log('session', sessionId);
  let since = 0; const seen = [];
  const pull = async () => { const r = await call('GET', C(`/api/agent-sessions/${sessionId}/events?since=${since}`));
    for (const e of r.json ?? []) { since = Math.max(since, e.seq ?? since); seen.push(e);
      if (!['message.delta', 'budget.ledger_updated', 'capability.called'].includes(e.type)) log(`  ev#${e.seq} ${e.type} ${JSON.stringify(e.payload ?? {}).slice(0, 150)}`); } };
  const session = async () => (await call('GET', C(`/api/agent-sessions/${sessionId}`))).json;
  const state = async () => { const s = await session(); const d = s?.session ?? s; return `status=${d?.status} generation=${d?.sandboxGeneration} sandbox=${String(d?.sandboxId).slice(0, 8)}`; };
  // Wait for the first answer.
  // A message is answered when a message.completed (or a turn.failed: a refusal that says why) follows the point it was sent.
  const outcome = (fromSeq) => seen.find((e) => e.seq > fromSeq && (e.type === 'message.completed' || e.type === 'turn.failed'));
  const waitFor = async (fromSeq, commandId, ms) => { const end = Date.now() + ms; while (Date.now() < end) { await pull(); const o = outcome(fromSeq); if (o) return o;
    if (commandId) { const c = (await call('GET', C(`/api/agent-sessions/${sessionId}/commands`))).json?.commands?.find((x) => x.command_id === commandId);
      if (c && ['completed', 'failed', 'rejected', 'cancelled'].includes(c.state)) { await sleep(1500); await pull(); return outcome(fromSeq); } }
    await sleep(300); } return undefined; };
  const answerOf = (e) => e?.payload?.commandId ?? e?.payload?.value?.commandId ?? e?.commandId ?? null;
  const answer = (n, asked, e) => console.log('ANSWER ' + JSON.stringify({ message: n, asked, type: e?.type ?? null, commandId: answerOf(e) }));
  const first = await waitFor(0, undefined, 60_000);
  answer(1, null, first);
  log('message 1 answered:', first?.type ?? 'no', '| session', await state());
  if (first?.type !== 'message.completed') fail('message 1 got no completed message');
  const claim = await call('POST', C(`/api/agent-sessions/${sessionId}/driver`), { clientId: 'client-a' });
  log('driver claim client-a:', claim.status, claim.text.slice(0, 160));
  const send = async (n, name) => {
    await pull(); const fromSeq = since;
    const r = await call('POST', C(`/api/agent-sessions/${sessionId}/commands`), { clientId: 'client-a', commandId: `cmd-${n}`, idempotencyKey: `cmd-${n}`, name, payload: { text: `message ${n}` } });
    log(`message ${n} (${name}):`, r.status, JSON.stringify({ state: r.json?.command?.state, gen: r.json?.command?.target_generation, liveDelivery: r.json?.liveDelivery, error: r.json?.error }));
    const o = await waitFor(fromSeq, `cmd-${n}`, 60_000); const answered = o?.type ?? 'nothing';
    answer(n, `cmd-${n}`, o);
    const cmd = (await call('GET', C(`/api/agent-sessions/${sessionId}/commands`))).json?.commands?.find((c) => c.command_id === `cmd-${n}`);
    const res = cmd?.result ?? {}; const users = Array.isArray(res.messages) ? res.messages.filter((m) => m.role === 'user').length : '-';
    log(`message ${n} answered: ${answered} | command ${cmd?.state}${cmd?.error ? ' error=' + JSON.stringify(cmd.error) : ''} result{status:${res.status}, turns:${res.turns}, tokens:${res.tokens}, userMessagesInTranscript:${users}} | session ${await state()}`);
    if (answered !== 'message.completed') fail(`message ${n}: ${answered}${o?.payload?.message ? ' (' + o.payload.message + ')' : ''}`);
  };
  await send(2, 'follow_up');
  await send(3, 'prompt');
  if (process.env.RACE === '1') {
    // Probe (not part of the default run): a steer and a prompt back to back, neither waited for.
    await pull(); const fromSeq = since;
    for (const [n, name] of [[6, 'steer'], [7, 'prompt']]) {
      const r = await call('POST', C(`/api/agent-sessions/${sessionId}/commands`), { clientId: 'client-a', commandId: `cmd-${n}`, idempotencyKey: `cmd-${n}`, name, payload: { text: `message ${n}` } });
      log(`message ${n} (${name}, not awaited):`, r.status, r.json?.command?.state);
    }
    await sleep(5000); await pull();
    const cmds = (await call('GET', C(`/api/agent-sessions/${sessionId}/commands`))).json?.commands ?? [];
    for (const n of [6, 7]) { const c = cmds.find((x) => x.command_id === `cmd-${n}`); log(`message ${n}: command ${c?.state}${c?.error ? ' error=' + JSON.stringify(c.error) : ''}`); }
    const outs = seen.filter((e) => e.seq > fromSeq && ['message.completed', 'turn.failed'].includes(e.type)).map((e) => e.type);
    log('race outcomes:', JSON.stringify(outs));
    if (outs.length < 2 || outs.includes('turn.failed')) fail('race: ' + JSON.stringify(outs));
  }
  log(`waiting ${IDLE_WAIT_MS / 1000}s for passivation (idlePassivateMs is fixed at 60s in the chat's runtime profile)`);
  const until = Date.now() + IDLE_WAIT_MS; while (Date.now() < until) { await pull(); await sleep(2000); }
  log('session before message 4:', await state());
  if (process.env.PILE === '1') {
    // Probe (not part of the default run): two messages to the passivated session, the second not waiting for the first.
    await pull(); const fromSeq = since;
    for (const [n, name] of [[4, 'follow_up'], [5, 'prompt']]) {
      const r = await call('POST', C(`/api/agent-sessions/${sessionId}/commands`), { clientId: 'client-a', commandId: `cmd-${n}`, idempotencyKey: `cmd-${n}`, name, payload: { text: `message ${n}` } });
      log(`message ${n} (${name}, not awaited):`, r.status, r.json?.command?.state, 'gen', r.json?.command?.target_generation);
    }
    await sleep(8000); await pull();
    const cmds = (await call('GET', C(`/api/agent-sessions/${sessionId}/commands`))).json?.commands ?? [];
    for (const n of [4, 5]) { const c = cmds.find((x) => x.command_id === `cmd-${n}`); log(`message ${n}: command ${c?.state}${c?.error ? ' error=' + JSON.stringify(c.error) : ''}`); }
    const outEvents = seen.filter((e) => e.seq > fromSeq && ['message.completed', 'turn.failed'].includes(e.type));
    for (const e of outEvents) answer('pile', 'cmd-4|cmd-5', e);
    const outs = outEvents.map((e) => e.type);
    log('pile outcomes:', JSON.stringify(outs));
    if (outs.length < 2 || outs.includes('turn.failed')) fail('pile: ' + JSON.stringify(outs));
  } else {
    await send(4, 'follow_up');
    // A second message to the revived generation, while it is still live.
    await send(5, 'prompt');
  }
  await sleep(2000); await pull();
  const final = await state(); log('session at end:', final);
  if (/faulted|failed/.test(final)) fail('session ended ' + final);
  const types = seen.map((e) => e.type ?? e.name).filter((t) => t !== 'message.delta');
  log('event types:', JSON.stringify(types));
  try { const logs = (await call('GET', '/api/services/choreograph/logs')).text; fs.writeFileSync(path.join(process.env.LOG_OUT ?? root, 'compute.log'), logs); if (process.env.LOG_OUT) log('compute log saved'); } catch {}
  try { cli(['service', 'disable', 'choreograph']); } catch {}
} catch (e) { fail(e.stack ?? String(e)); }
finally {
  if (eng) { eng.kill('SIGTERM'); for (let i = 0; i < 100 && eng.exitCode === null && eng.signalCode === null; i++) await sleep(100); if (eng.exitCode === null && eng.signalCode === null) eng.kill('SIGKILL'); }
  // anything left under the throwaway home
  for (const d of fs.readdirSync('/proc').filter((x) => /^\d+$/.test(x))) { try { const c = fs.readFileSync(`/proc/${d}/cmdline`, 'utf8'); const e = fs.readFileSync(`/proc/${d}/environ`, 'utf8');
    if (c.includes(root) || e.includes(`HOME=${root}/`)) { process.kill(Number(d), 'SIGKILL'); log('reaped leftover', d, c.replace(/\0/g, ' ').slice(0, 100)); } } catch {} }
  fs.rmSync(root, { recursive: true, force: true }); if (holder) fs.rmSync(holder, { recursive: true, force: true });
  log(ok ? 'RESULT: green' : 'RESULT: red');
  process.exit(ok ? 0 : 1);
}
