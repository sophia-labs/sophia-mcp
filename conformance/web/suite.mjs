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

export async function runWeb(ctx) {
  const suite = new Suite('web', { tags: ['local'] });
  const dir = ctx.archiveDir;
  const pw = loadPlaywright();
  const why = !dir ? 'no --engine-archive-dir given (the web UI ships only in the release archive)'
    : !fs.existsSync(path.join(dir, 'gardend')) || !fs.existsSync(path.join(dir, 'ui', 'index.html')) ? `${dir} holds no gardend with ui/ beside it`
      : !ctx.sophia ? 'no --sophia given (the journey starts with `sophia up`)'
        : !pw ? 'Playwright does not resolve (require("playwright"))' : '';
  if (why) { await suite.scenario('web', (t) => t.skip('web-suite', {}, why)); return suite; }

  const ownRoot = !ctx.root;
  const root = ctx.root || makeRoot('sophia-web-');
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
    await t.check('app-loads-with-the-link', {}, async () => {
      ensure(up.code === 0 && url, `sophia up: exit ${up.code} ${up.stderr.trim().split('\n')[0]}`);
      browser = await pw.chromium.launch({ env });  // HOME under the run root, so the no-leftover check sees the browser too
      page = await browser.newPage();
      await page.goto(url, { waitUntil: 'domcontentloaded', timeout: 20000 });
      await page.getByRole('button', { name: 'New document' }).first().waitFor({ timeout: 20000 });
      return `engine ${j.engine?.engineVersion ?? 'release'} on port ${j.engine?.port}; title "${await page.title()}"`;
    });
    const editor = () => page.locator('.ProseMirror:not([aria-label="Message Sophia"])').first();
    await t.check('note-created-and-line-typed', {}, async () => {
      ensure(page, 'cannot judge: the app did not load');
      await page.getByRole('button', { name: 'New document' }).first().click();
      await page.getByPlaceholder('Untitled document').fill(title);
      await page.getByRole('button', { name: 'Create', exact: true }).click();
      await editor().waitFor({ timeout: 15000 });
      // A fresh note's editor can attach before its document has synced, and
      // keystrokes that land then are lost; type, confirm, and retry once more.
      // Locators pierce the app's shadow roots; document.querySelectorAll does not.
      let attempts = 0;
      for (; attempts < 3; attempts++) {
        await page.waitForTimeout(1000);
        await editor().click();
        await page.keyboard.type(line);
        try { await editor().filter({ hasText: line }).waitFor({ timeout: 3000 }); break; } catch {}
      }
      if (attempts >= 3) {
        const shot = path.join(root, 'web-typing-failed.png');
        try { await page.screenshot({ path: shot }); } catch {}
        const seen = await editor().innerText().catch(() => '?');
        const banners = [];
        for (const text of ['Deleted remotely', 'Disconnected', 'Read-only', 'Reconnecting']) {
          if (await page.getByText(text).first().isVisible().catch(() => false)) banners.push(text);
        }
        fail(`the editor took no input in 3 attempts (it holds ${JSON.stringify(seen.slice(0, 40))}` +
          (banners.length ? `; the app shows: ${banners.join(', ')}` : '') + `; screenshot ${path.basename(shot)} in the run root)`);
      }
      return attempts ? `the line took ${attempts + 1} attempts to stick` : 'typed on the first attempt';
    });
    await t.check('line-survives-reload', {}, async () => {
      ensure(page, 'cannot judge: the app did not load');
      await page.waitForTimeout(1500); // let the edit flush before the reload
      await page.reload({ waitUntil: 'domcontentloaded' });
      await page.getByText(title, { exact: true }).first().click({ timeout: 20000 });
      try {
        await page.locator('.ProseMirror:not([aria-label="Message Sophia"])').filter({ hasText: line }).first().waitFor({ timeout: 15000 });
      } catch { fail(`after reload the note "${title}" does not show the typed line`); }
    });
    await t.check('line-readable-over-mcp', {}, async () => {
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
  });
  try { await browser?.close(); } catch {}
  await sophia(['down', '--json'], 30000);
  await reap(root);
  if (ownRoot && !ctx.keep) fs.rmSync(root, { recursive: true, force: true });
  return suite;
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  const a = parseArgs(process.argv.slice(2));
  const t0 = Date.now();
  const s = await runWeb({ archiveDir: a['engine-archive-dir'] && path.resolve(a['engine-archive-dir']), sophia: a.sophia && path.resolve(a.sophia), keep: a.keep });
  printMatrix(s.sorted());
  console.log(`web suite wall-clock ${((Date.now() - t0) / 1000).toFixed(1)} s`);
  process.exit(s.sorted().some((r) => r.result === 'fail' || r.result === 'error') ? 1 : 0);
}
