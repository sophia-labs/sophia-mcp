// The chat suite: local chat end to end, as Grapevine's own script runs it. The engine under test supervises
// a Tuwunel homeserver (matrix), Grapevine and Sophia Compute; the owner's Matrix client mentions the Agent.
//
//   node conformance/chat/suite.mjs --engine <gardend> --tuwunel <tuwunel> --grapevine <checkout> --python <python> [--engine-archive-dir <release>]
//
// Nothing is reimplemented here: chat/shim.py loads the checkout's scripts/local_chat_run.py and calls its
// run() the way the checkout's tests do (Compute from the release archive, Compute's mock model `mock:done`,
// no key, no network), then prints what the run saw. Everything listens on 127.0.0.1 only; nothing is
// downloaded. Without all of the inputs the suite is one skip that names what is missing.
import fs from 'node:fs';
import path from 'node:path';
import { pathToFileURL, fileURLToPath } from 'node:url';
import { procsUnder, run } from '../lib/proc.mjs';
import { Suite, ensure, parseArgs, printMatrix } from '../lib/runner.mjs';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const AGENT = '@_grapevine_sophia:sophia.localhost';
const MOCK_MODEL = 'mock:done', MOCK_OUTPUT = 'Mock sandbox validation completed.';

export async function runChat(ctx) {
  const suite = new Suite('chat', { tags: ['local'] });
  const compute = ctx.archiveDir && path.join(ctx.archiveDir, 'services', 'choreograph');
  const script = ctx.grapevine && path.join(ctx.grapevine, 'scripts', 'local_chat_run.py');
  const why = !ctx.engine ? 'needs --engine'
    : !ctx.tuwunel || !fs.existsSync(ctx.tuwunel) ? 'no --tuwunel <homeserver binary> given'
      : !script || !fs.existsSync(script) ? 'no --grapevine <checkout> with scripts/local_chat_run.py given'
        : !ctx.python || !fs.existsSync(ctx.python) ? "no --python given (an interpreter that imports the checkout's grapevine package, e.g. its .venv/bin/python)"
          : !compute || !fs.existsSync(path.join(compute, 'service.json')) ? 'no Compute: give --engine-archive-dir with services/choreograph'
            : '';
  if (why) { await suite.scenario('chat', (t) => t.skip('chat-suite', {}, why)); return suite; }

  await suite.scenario('chat', async (t) => {
    const r = await run(ctx.python, ['-I', path.join(HERE, 'shim.py'), '--grapevine', ctx.grapevine, '--gardend', ctx.engine, '--tuwunel', ctx.tuwunel, '--compute', compute, '--agent-model', MOCK_MODEL], { cwd: '/tmp', timeoutMs: 600000 });
    const line = r.stdout.split('\n').find((l) => /^(SEEN|FAILED) /.test(l)) ?? '';
    let seen; try { seen = JSON.parse(line.replace(/^(SEEN|FAILED) /, '')); } catch {}
    const steps = r.stderr.trim().split('\n');
    if (!line.startsWith('SEEN')) {
      const msg = `Grapevine's local_chat_run.py did not finish: ${seen?.error ?? `exit ${r.code ?? r.signal}`}; its last step: ${steps.slice(-1)[0]?.slice(0, 200)}`;
      for (const n of ['chat-agent-replies-in-the-thread-from-its-own-user', 'chat-message-is-testimony-through-the-door', 'chat-without-consent-grapevine-does-not-start', 'chat-supervisor-restarts-matrix', 'chat-supervisor-restarts-grapevine', 'chat-supervisor-restarts-compute', 'chat-leaves-nothing-running']) await t.check(n, {}, () => ensure(false, msg));
      return;
    }
    await t.check('chat-agent-replies-in-the-thread-from-its-own-user', {}, () => {
      const rel = seen.reply?.content?.['m.relates_to'];
      ensure(seen.reply?.sender === AGENT, `the reply came from ${seen.reply?.sender}`);
      ensure(rel?.rel_type === 'm.thread' && rel.event_id === seen.asked, `the reply is not in the asked message's thread: ${JSON.stringify(rel)}`);
      ensure(seen.reply.content.body === MOCK_OUTPUT, `the reply reads ${JSON.stringify(seen.reply.content.body).slice(0, 100)}, not the mock model's output`);
      return `${AGENT} answered in the thread: "${MOCK_OUTPUT}" (Compute's mock model, through the published Operation)`;
    });
    await t.check('chat-message-is-testimony-through-the-door', {}, () => {
      ensure(seen.testimony_rows >= 1, `SPARQL through /o/<owner>/g/grapevine found ${seen.testimony_rows} source events for the message`);
      return `${seen.testimony_rows} source event in the graph's matrix source lane`;
    });
    await t.check('chat-without-consent-grapevine-does-not-start', {}, () => {
      const w = seen.without_consent;
      ensure(w?.state === 'stopped' && /--grant grapevine --graph grapevine/.test(w.said ?? ''), `without consent: ${JSON.stringify(w).slice(0, 200)}`);
      return String(w.said).slice(0, 160);
    });
    for (const [id, key] of [['matrix', 'matrix'], ['grapevine', 'grapevine'], ['compute', 'choreograph']]) {
      await t.check(`chat-supervisor-restarts-${id}`, {}, () => {
        const a = seen[`after_${key}_crash`];
        ensure(a && a.new_pid !== a.old_pid && a.restarts >= 1, `after SIGKILL of ${key}: ${JSON.stringify(a)}`);
        ensure(a.reply === MOCK_OUTPUT, `asked again after the ${key} crash, the Agent said ${JSON.stringify(a.reply).slice(0, 80)}`);
        return `killed pid ${a.old_pid}; restarted as ${a.new_pid} (restarts ${a.restarts}); the Agent answered again`;
      });
    }
    await t.check('chat-leaves-nothing-running', {}, () => {
      const ours = seen.workdir ? procsUnder(seen.workdir) : [];
      ensure(seen.engine_exit === 0, `the engine exited ${seen.engine_exit} on SIGTERM`);
      ensure(!seen.left_running.length && !seen.left_by_path.length && !ours.length, `left running: ${JSON.stringify([seen.left_running, seen.left_by_path, ours.map((p) => p.pid)])}`);
      return 'engine exit 0 on SIGTERM; none of the processes it ran is alive; nothing names the run\'s folder';
    });
  });
  return suite;
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  const a = parseArgs(process.argv.slice(2));
  const t0 = Date.now();
  const r = (k) => a[k] && path.resolve(a[k]);
  const s = await runChat({ engine: r('engine'), tuwunel: r('tuwunel'), grapevine: r('grapevine'), python: a.python && path.resolve(a.python), archiveDir: r('engine-archive-dir') });
  printMatrix(s.sorted());
  console.log(`chat suite wall-clock ${((Date.now() - t0) / 1000).toFixed(1)} s`);
  process.exit(s.sorted().some((x) => x.result === 'fail' || x.result === 'error') ? 1 : 0);
}
