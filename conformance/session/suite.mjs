// The session suite: a headed workspace-chat session in Sophia Compute, continued, passivated and revived.
//
//   node conformance/session/suite.mjs --engine <gardend> --compute-service <built choreograph folder> [--engine-archive-dir <release>]
//
// It runs the Compute seat's driver, session/session-continue.mjs, unchanged in what it does (five messages to one
// headed session with the mock chat model mock:text, a 75 s idle so the session passivates, then messages to the
// revived generation; PILE=1 sends the two after the idle at once), and reads the lines it prints. Nothing of
// Compute's protocol is reimplemented here. Each service runs twice (once plain, once with PILE=1), all runs at
// once: the suite takes about 100 s whatever else runs. It runs only with --compute-service; the release archive's
// Compute (--engine-archive-dir), the one people have, runs beside it as session[0.1.4], its continuation rows under
// the open label session-continuation-lost.
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { cleanEnv, makeRoot, reap, run } from '../lib/proc.mjs';
import { Suite, ensure, parseArgs, printMatrix } from '../lib/runner.mjs';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const DRIVER = path.join(HERE, 'session-continue.mjs');

/** One run of the driver; what it saw, from its lines. */
async function drive(engine, service, root, pile) {
  const dir = path.join(root, pile ? 'pile' : 'plain'); fs.mkdirSync(dir, { recursive: true });
  const r = await run(process.execPath, [DRIVER, engine, service], { env: cleanEnv({ TMPDIR: dir, ...(pile ? { PILE: '1' } : {}) }), cwd: dir, timeoutMs: 420000 });
  const out = r.stdout + r.stderr;
  const answered = {}; for (const m of out.matchAll(/message (\d) answered: (\S+)/g)) answered[m[1]] = m[2];
  const answers = [...out.matchAll(/^ANSWER (.*)$/gm)].map((m) => { try { return JSON.parse(m[1]); } catch { return {}; } });
  const gen = (label) => { const m = out.match(new RegExp(`${label}: status=(\\S+) generation=(\\S+)`)); return m ? { status: m[1], generation: m[2] } : undefined; };
  let pileOut; try { pileOut = JSON.parse(out.match(/pile outcomes: (\[.*\])/)?.[1] ?? 'null'); } catch {}
  return { code: r.code, answered, answers, before4: gen('session before message 4'), end: gen('session at end'), pile: pileOut, fails: [...out.matchAll(/FAIL (.*)$/gm)].map((m) => m[1].slice(0, 160)), last: out.trim().split('\n').slice(-1)[0]?.slice(0, 160) };
}

export async function runSession(ctx) {
  const services = [];
  if (ctx.computeService) services.push(['built', ctx.computeService, {}]);
  const released = ctx.archiveDir && path.join(ctx.archiveDir, 'services', 'choreograph');
  if (ctx.computeService && released && fs.existsSync(path.join(released, 'service.json'))) services.push(['0.1.4', released, { known: 'session-continuation-lost' }]);
  if (!ctx.engine || !ctx.computeService || !fs.existsSync(path.join(ctx.computeService, 'service.json'))) {
    const s = new Suite('session', { tags: ['local'] });
    await s.scenario('session', (t) => t.skip('session-suite', {}, !ctx.engine ? 'needs --engine' : !ctx.computeService ? 'no --compute-service <built choreograph service folder> given (the suite waits over a minute by nature, so it runs only when asked)' : `no service.json in --compute-service ${path.basename(ctx.computeService)}`));
    return [s];
  }
  const ownRoot = !ctx.root;
  const root = ctx.root || makeRoot('sophia-session-');
  const runs = await Promise.all(services.map(async ([name, dir]) => [name, await Promise.all([false, true].map((pile) => drive(ctx.engine, dir, path.join(root, name), pile)))]));
  const suites = [];
  for (const [name, [plain, pile]] of runs) {
    const label = services.find((x) => x[0] === name)[2];
    const s = new Suite(`session[${name}]`, { tags: ['local'] });
    const said = (x) => `driver exit ${x.code}; ${x.fails.join('; ') || x.last}`;
    await s.scenario('session', async (t) => {
      const answeredRow = (row, n, what, lbl) => t.check(row, lbl, () => {
        ensure(plain.answered[n] === 'message.completed', `${what}: ${plain.answered[n] ?? 'not sent'} (${said(plain)})`);
        return `${what}: message.completed`;
      });
      await answeredRow('session-first-message-answered', 1, 'message 1, which creates the session', {});
      await answeredRow('session-follow-up-answered', 2, 'message 2, a follow_up to the live session', label);
      await answeredRow('session-prompt-answered', 3, 'message 3, a prompt to the live session', label);
      await t.check('session-revived-after-idle-answers', label, () => {
        ensure(plain.before4 && plain.end && Number(plain.end.generation) > Number(plain.before4.generation), `generation before message 4 ${plain.before4?.generation}, at the end ${plain.end?.generation}: the session was not revived (${said(plain)})`);
        ensure(plain.answered[4] === 'message.completed' && plain.answered[5] === 'message.completed', `after the 75 s idle: message 4 ${plain.answered[4] ?? 'not sent'}, message 5 (to the revived generation) ${plain.answered[5] ?? 'not sent'}`);
        ensure(!/faulted|failed/.test(plain.end.status), `the session ended ${plain.end.status}`);
        return `revived as generation ${plain.end.generation}; messages 4 and 5 answered; the session ended ${plain.end.status}`;
      });
      await t.check('session-two-messages-to-a-passivated-session-both-answered', label, () => {
        ensure(Array.isArray(pile.pile), `no pile outcome (${said(pile)})`);
        ensure(pile.pile.length === 2 && pile.pile.every((x) => x === 'message.completed'), `two messages sent at once to the passivated session: ${JSON.stringify(pile.pile)}`);
        return 'both answered: message.completed twice';
      });
      await t.check('session-answer-names-its-command', { known: 'answer-unnamed-command' }, () => {
        const asked = plain.answers.filter((x) => x.asked);
        const wrong = asked.filter((x) => x.type !== 'message.completed' || x.commandId !== x.asked);
        const piled = pile.answers.filter((x) => x.message === 'pile').map((x) => x.commandId).sort();
        ensure(asked.length === 4 && !wrong.length, `of ${asked.length} commands, these answers do not carry the asking command's id: ${wrong.map((x) => `message ${x.message} (${x.asked}): ${x.type ?? 'no answer'} with commandId ${x.commandId}`).join('; ')}`);
        ensure(JSON.stringify(piled) === '["cmd-4","cmd-5"]', `the two answers to the messages sent at once carry ${JSON.stringify(piled)}`);
        return 'messages 2 to 5: each message.completed carries the commandId that asked; the two sent at once carry cmd-4 and cmd-5';
      });
    });
    suites.push(s);
  }
  await reap(root);
  if (ownRoot && !ctx.keep) fs.rmSync(root, { recursive: true, force: true });
  return suites;
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  const a = parseArgs(process.argv.slice(2));
  const t0 = Date.now();
  const r = (k) => a[k] && path.resolve(a[k]);
  const ss = await runSession({ engine: r('engine'), computeService: r('compute-service'), archiveDir: r('engine-archive-dir'), keep: a.keep });
  const rows = ss.flatMap((s) => s.sorted());
  printMatrix(rows);
  console.log(`session suite wall-clock ${((Date.now() - t0) / 1000).toFixed(1)} s`);
  process.exit(rows.some((x) => x.result === 'fail' || x.result === 'error') ? 1 : 0);
}
