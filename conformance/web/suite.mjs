// The web suite: a browser journey against a released engine (its web UI
// lives in ui/ beside the binary).
//
//   node conformance/web/suite.mjs --engine-archive-dir <unpacked release> --sophia <sophia>
//
// Runs only when the archive dir holds gardend and ui/, `sophia` is given and
// Playwright (with Chromium) resolves; otherwise one skip with the reason.
// Journey: `sophia up` on a temp HOME, open the link with its key, wait for
// the app, create a note and type a line, reload, the line is still there,
// and the same text is readable over MCP (`sophia call`). Waits are explicit:
// the app holds sockets open, so network-idle never fires.
import fs from 'node:fs';
import path from 'node:path';
import { createRequire } from 'node:module';
import { pathToFileURL } from 'node:url';
import { toolEnv } from '../lib/engine.mjs';
import { makeRoot, readJson, reap, run } from '../lib/proc.mjs';
import { Suite, ensure, fail, parseArgs, printMatrix } from '../lib/runner.mjs';

function loadPlaywright() {
  for (const base of [import.meta.url, pathToFileURL(path.join(process.cwd(), 'x')).href]) {
    try { return createRequire(base)('playwright'); } catch {}
  }
  return undefined;
}

const parse = (s) => { try { return JSON.parse(s); } catch { return undefined; } };
/** The payload of a `sophia call --json` reply. */
function callPayload(stdout) {
  const j = parse(stdout);
  if (!j) return undefined;
  if (j.structuredContent !== undefined) return j.structuredContent;
  const t = j.content?.find?.((c) => c.type === 'text')?.text;
  return t !== undefined ? parse(t) ?? t : j;
}

/**
 * ctx.uiDir + ctx.engine: serve that built UI from the engine under test instead of the release archive's engine
 * and UI. The engine looks for ui/ beside its real executable, so the engine is hardlinked into a directory of its
 * own with ui/ (and the archive's services/) linked beside it. That run is web[fixed-ui], with no defect label.
 */
function fixedUiDir(ctx, root) {
  const d = path.join(root, 'engine-with-ui'); fs.mkdirSync(d, { recursive: true });
  const exe = path.join(d, 'gardend');
  if (!fs.existsSync(exe)) { try { fs.linkSync(fs.realpathSync(ctx.engine), exe); } catch { fs.copyFileSync(fs.realpathSync(ctx.engine), exe); fs.chmodSync(exe, 0o755); } }
  if (!fs.existsSync(path.join(d, 'ui'))) fs.symlinkSync(path.resolve(ctx.uiDir), path.join(d, 'ui'));
  const services = ctx.archiveDir && path.join(ctx.archiveDir, 'services');
  if (services && fs.existsSync(services) && !fs.existsSync(path.join(d, 'services'))) fs.symlinkSync(services, path.join(d, 'services'));
  return d;
}

export async function runWeb(ctx) {
  const fixed = Boolean(ctx.uiDir);
  const suite = new Suite(fixed ? 'web[fixed-ui]' : 'web', { tags: ['local'] });
  // The released 0.1.4 UI races a new note against the engine: its rows pass or fail with machine load.
  const race = fixed ? undefined : 'new-note-race';
  const pw = loadPlaywright();
  const why0 = fixed && (!ctx.engine ? 'web[fixed-ui] needs --engine' : !fs.existsSync(path.join(ctx.uiDir, 'index.html')) ? `${ctx.uiDir} holds no index.html` : '');
  if (why0) { await suite.scenario('web', (t) => t.skip('web-suite', {}, why0)); return suite; }
  const ownRoot = !ctx.root;
  const root = ctx.root || makeRoot('sophia-web-');
  fs.mkdirSync(root, { recursive: true });
  const dir = fixed ? fixedUiDir(ctx, root) : ctx.archiveDir;
  const why = !dir ? 'no --engine-archive-dir given (the web UI ships only in the release archive)'
    : !fs.existsSync(path.join(dir, 'gardend')) || !fs.existsSync(path.join(dir, 'ui', 'index.html')) ? `${dir} holds no gardend with ui/ beside it`
      : !ctx.sophia ? 'no --sophia given (the journey starts with `sophia up`)'
        : !pw ? 'Playwright does not resolve (require("playwright"))' : '';
  if (why) { await suite.scenario('web', (t) => t.skip('web-suite', {}, why)); if (ownRoot) fs.rmSync(root, { recursive: true, force: true }); return suite; }

  const home = path.join(root, 'home'); fs.mkdirSync(home, { recursive: true });
  const engine = path.join(dir, 'gardend');
  const env = toolEnv(root, home, engine);
  const sophia = (args, timeoutMs = 40000) => run(ctx.sophia, args, { env, cwd: root, timeoutMs });
  const title = `Browser journey ${Date.now().toString(36)}`;
  const line = `typed in the browser ${Math.random().toString(36).slice(2, 10)}`;
  let browser;

  await suite.scenario('web', async (t) => {
    const up = await sophia(['up', '--json', '--show-key']);
    const j = parse(up.stdout);
    let url = j?.url;
    if (url && !url.includes('#key=')) { const key = readJson(path.join(j.home, 'selfhost-key.json'))?.key; if (key) url = `${url.replace(/#.*$/, '')}#key=${key}`; }
    let page;
    // A timeline for diagnosis: sockets, console, page errors and the app's own
    // connection banners, in ms since the page was opened.
    const trace = [];
    let t0 = Date.now();
    const mark = (kind, detail = '') => trace.push({ ms: Date.now() - t0, kind, detail: String(detail).slice(0, 300) });
    await t.check('app-loads-with-the-link', {}, async () => {
      ensure(up.code === 0 && url, `sophia up: exit ${up.code} ${up.stderr.trim().split('\n')[0]}`);
      browser = await pw.chromium.launch({ env });  // HOME under the run root, so the no-leftover check sees the browser too
      page = await browser.newPage();
      page.on('console', (m) => { if (['error', 'warning'].includes(m.type())) mark(`console.${m.type()}`, m.text()); });
      page.on('pageerror', (e) => mark('pageerror', e.message));
      const short = (u) => u.replace(/^https?:\/\/[^/]+/, '').replace(/[?#].*$/, '');
      page.on('request', (q) => { if (q.method() !== 'GET' && !/\/mcp$/.test(q.url())) mark('http.send', `${q.method()} ${short(q.url())}`); });
      page.on('response', (r) => { if (r.status() >= 400 || r.request().method() !== 'GET') mark(`http.${r.status()}`, `${r.request().method()} ${short(r.url())}`); });
      page.on('websocket', (ws) => {
        const u = ws.url().replace(/[?#].*$/, '').replace(/^ws:\/\/[^/]+/, '');
        mark('ws.open', u);
        ws.on('close', () => mark('ws.close', u));
        ws.on('socketerror', (e) => mark('ws.error', `${u} ${e}`));
      });
      t0 = Date.now();
      await page.goto(url, { waitUntil: 'domcontentloaded', timeout: 20000 });
      await page.getByRole('button', { name: 'New document' }).first().waitFor({ timeout: 20000 });
      mark('app.ready');
      if (fixed) {
        const served = await fetch(new URL('/', url).href).then((r) => r.text()).catch(() => '');
        ensure(served === fs.readFileSync(path.join(ctx.uiDir, 'index.html'), 'utf8'), 'the engine does not serve the --ui-dir index.html');
      }
      return `engine ${j.engine?.engineVersion ?? 'release'} on port ${j.engine?.port}; title "${await page.title()}"`;
    });
    const editor = () => page.locator('.ProseMirror:not([aria-label="Message Sophia"])').first();
    const banner = async () => {
      const seen = [];
      for (const text of ['Deleted remotely', 'Disconnected', 'Connected', 'Reconnecting', 'Read-only']) {
        if (await page.getByText(text, { exact: text !== 'Deleted remotely' }).first().isVisible().catch(() => false)) seen.push(text);
      }
      return seen.join('+') || 'none';
    };
    let watching = true, lastBanner = '', typedOk = false;
    const watchBanners = (async () => {
      while (watching && page) { const b = await banner(); if (b !== lastBanner) { mark('banner', b); lastBanner = b; } await new Promise((r) => setTimeout(r, 200)); }
    })();
    await t.check('note-created-and-line-typed', { known: race }, async () => {
      ensure(page, 'cannot judge: the app did not load');
      await page.getByRole('button', { name: 'New document' }).first().click();
      await page.getByPlaceholder('Untitled document').fill(title);
      mark('create.click');
      await page.getByRole('button', { name: 'Create', exact: true }).click();
      await editor().waitFor({ timeout: 15000 });
      mark('editor.visible');
      // Type when the app itself says the document is live: its status bar
      // shows "Connected" (the user's signal too). One attempt, no retry.
      // Locators pierce the app's shadow roots; document.querySelectorAll does not.
      try { await page.getByText('Connected', { exact: true }).first().waitFor({ timeout: 10000 }); mark('status.connected'); }
      catch { mark('status.never-connected'); }
      await editor().click();
      await page.keyboard.type(line);
      mark('typed');
      try { await editor().filter({ hasText: line }).waitFor({ timeout: 5000 }); mark('line.visible'); typedOk = true; }
      catch {
        mark('line.missing');
        const shot = path.join(root, 'web-typing-failed.png');
        try { await page.screenshot({ path: shot }); } catch {}
        fs.writeFileSync(path.join(root, 'web-trace.json'), JSON.stringify(trace, null, 1));
        const logs = await sophia(['logs'], 15000);
        fs.writeFileSync(path.join(root, 'engine-log-tail.txt'), logs.stdout + logs.stderr);
        suite.failedRoot = root;
        const seen = await editor().innerText().catch(() => '?');
        const brief = trace.filter((e) => /banner|status|ws\.close|ws\.error|pageerror/.test(e.kind)).map((e) => `${e.ms}ms ${e.kind}${e.detail ? ` ${e.detail}` : ''}`).slice(-6).join('; ');
        fail(`${fixed ? '' : 'released 0.1.4 UI (passes or fails with load): '}the editor did not take the line (it holds ${JSON.stringify(seen.slice(0, 40))}); now: ${await banner()}; timeline: ${brief}`);
      }
      return `${fixed ? 'fixed UI: ' : 'released 0.1.4 UI (passes or fails with load): '}typed once; ${trace.find((e) => e.kind === 'status.connected') ? 'status Connected' : 'status never Connected'} at ${trace.find((e) => e.kind.startsWith('status'))?.ms} ms`;
    });
    await t.check('line-survives-reload', { known: race }, async () => {
      ensure(page, 'cannot judge: the app did not load');
      ensure(typedOk, 'cannot judge: the line was never typed (see note-created-and-line-typed)');
      await page.waitForTimeout(1500); // let the edit flush before the reload
      await page.reload({ waitUntil: 'domcontentloaded' });
      await page.getByText(title, { exact: true }).first().click({ timeout: 20000 });
      try {
        await page.locator('.ProseMirror:not([aria-label="Message Sophia"])').filter({ hasText: line }).first().waitFor({ timeout: 15000 });
      } catch { fail(`after reload the note "${title}" does not show the typed line`); }
    });
    await t.check('line-readable-over-mcp', { known: race }, async () => {
      ensure(typedOk, 'cannot judge: the line was never typed (see note-created-and-line-typed)');
      const lg = await sophia(['call', 'list_graphs', '{}', '--json']);
      const graphs = (callPayload(lg.stdout)?.graphs || []).map((g) => g.graph_id ?? g.graphId);
      ensure(graphs.length, `list_graphs: ${lg.stdout.trim().slice(0, 120)}`);
      for (const g of graphs) {
        const ws = callPayload((await sophia(['call', 'get_workspace', JSON.stringify({ graphId: g }), '--json'])).stdout);
        const doc = (ws?.documents || []).find((d) => d.title === title);
        if (!doc) continue;
        const rd = await sophia(['call', 'read_document', JSON.stringify({ graphId: g, documentId: doc.documentId ?? doc.id }), '--json']);
        ensure(rd.stdout.includes(line), `read_document ${g}/${doc.id} lacks the line: ${rd.stdout.slice(0, 160)}`);
        return `${g}/${doc.documentId ?? doc.id} holds the line`;
      }
      fail(`no document titled "${title}" in graphs [${graphs}]`);
    });
    watching = false; await watchBanners.catch(() => {});
    suite.trace = trace;
  });
  try { await browser?.close(); } catch {}
  await sophia(['down', '--json'], 30000);
  await reap(root);
  if (ownRoot && !ctx.keep && !(ctx.keepFailed && suite.failedRoot)) fs.rmSync(root, { recursive: true, force: true });
  return suite;
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  const a = parseArgs(process.argv.slice(2));
  const t0 = Date.now();
  const s = await runWeb({ archiveDir: a['engine-archive-dir'] && path.resolve(a['engine-archive-dir']), uiDir: a['ui-dir'] && path.resolve(a['ui-dir']), engine: a.engine && path.resolve(a.engine), sophia: a.sophia && path.resolve(a.sophia), keep: a.keep, keepFailed: a['keep-failed'] });
  printMatrix(s.sorted());
  if (s.failedRoot) console.log(`kept the failed run: ${s.failedRoot}`);
  if (a.trace && s.trace) console.log(JSON.stringify(s.trace));
  console.log(`web suite wall-clock ${((Date.now() - t0) / 1000).toFixed(1)} s`);
  process.exit(s.sorted().some((r) => r.result === 'fail' || r.result === 'error') ? 1 : 0);
}
