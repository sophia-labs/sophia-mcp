// The daily suite: the everyday verbs (graph use, doc ls|read|write|append|rm,
// find, query), locally and through the engine's own address as a door with
// an editor token and a viewer token, plus an adversarial pass.
//
//   node conformance/daily/suite.mjs --sophia <sophia> --engine <gardend>
import fs from 'node:fs';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { pathToFileURL } from 'node:url';
import { toolEnv } from '../lib/engine.mjs';
import { callTool } from '../lib/mcp-http.mjs';
import { makeRoot, readJson, reap } from '../lib/proc.mjs';
import { Suite, ensure, fail, parseArgs, printMatrix, skip } from '../lib/runner.mjs';

// Key order does not matter in JSON objects; compare canonically.
const canon = (x) => JSON.stringify(x, (k, v) => (v && typeof v === 'object' && !Array.isArray(v) ? Object.fromEntries(Object.keys(v).sort().map((key) => [key, v[key]])) : v));
const parse = (s) => { try { return JSON.parse(s); } catch {} for (const l of String(s).trim().split('\n').reverse()) { try { return JSON.parse(l); } catch {} } return undefined; };
const said = (r) => `exit ${r.code ?? r.signal}; ${(r.stderr || r.stdout || '').toString().trim().split('\n').slice(-1)[0]?.slice(0, 160) || 'no output'}`;

/** Run with optional stdin (string or Buffer); stdout kept as a Buffer too. */
function sh(bin, args, { env, cwd, input, closeStdout = false, timeoutMs = 60000 } = {}) {
  return new Promise((resolve) => {
    const t0 = Date.now();
    const c = spawn(bin, args, { env, cwd, stdio: ['pipe', 'pipe', 'pipe'] });
    const out = []; let stderr = '';
    if (closeStdout) c.stdout.destroy(); else c.stdout.on('data', (d) => out.push(d));
    c.stderr.on('data', (d) => { stderr += d; });
    c.stdin.on('error', () => {});
    const timer = setTimeout(() => c.kill('SIGKILL'), timeoutMs);
    c.on('close', (code, signal) => { clearTimeout(timer); const buf = Buffer.concat(out); resolve({ code, signal, stdout: buf.toString('utf8'), buf, stderr, ms: Date.now() - t0 }); });
    c.stdin.end(input ?? '');
  });
}

export async function runDaily(ctx) {
  const suite = new Suite('daily', { tags: ['local'] });
  if (!ctx.sophia || !ctx.engine) { await suite.scenario('daily', (t) => t.skip('daily-suite', {}, 'needs --sophia and --engine')); return suite; }
  const ownRoot = !ctx.root;
  const root = ctx.root || makeRoot('sophia-daily-');
  const home = path.join(root, 'home'); fs.mkdirSync(home, { recursive: true });
  const env = toolEnv(root, home, ctx.engine, { SOPHIA_MCP_NO_UPDATE_CHECK: '1' });
  const go = (args, o = {}) => sh(ctx.sophia, args, { cwd: root, ...o, env: { ...env, ...(o.env || {}) } });
  const man = parse((await go(['commands', '--json'])).stdout);
  const has = (v) => (man?.commands || []).some((c) => c.path.join(' ') === v);
  const missingVerbs = ['graph use', 'doc ls', 'doc read', 'doc write', 'doc append', 'doc rm', 'find', 'query'].filter((v) => !has(v));
  if (missingVerbs.length) {
    await suite.scenario('daily', (t) => t.skip('daily-suite', {}, `this sophia lacks: ${missingVerbs.join(', ')}`));
    if (ownRoot) fs.rmSync(root, { recursive: true, force: true });
    return suite;
  }

  await suite.scenario('daily', async (t) => {
    const up = await go(['up', '--json']);
    const uj = parse(up.stdout);
    if (up.code !== 0 || !uj?.home) throw new Error(`sophia up: ${said(up)}`);
    const rec = readJson(path.join(uj.home, 'loopback.json'));
    const key = readJson(path.join(uj.home, 'selfhost-key.json'))?.key;
    const base = `http://127.0.0.1:${rec.port}`, mcpUrl = `${base}/mcp`;
    for (const g of ['daily-l', 'daily-d', 'daily-other', 'daily-bulk', 'daily-q', 'daily-adv']) { const r = await go(['graph', 'new', g, '--json']); if (r.code !== 0) throw new Error(`graph new ${g}: ${said(r)}`); }
    const tok = async (role) => parse((await go(['token', 'new', '--label', `daily-${role}`, '--role', role, '--json'])).stdout)?.token;
    const editor = await tok('editor'), viewer = await tok('viewer');
    if (!editor || !viewer) throw new Error('could not mint editor and viewer tokens');
    if ((await go(['door', 'add', 'here', base, '--json'])).code !== 0) throw new Error('door add here failed');
    if ((await go(['login', 'here', '--json'], { input: `${editor}\n` })).code !== 0) throw new Error('login here failed');
    const V = { SOPHIA_TOKEN: viewer };

    // -------- graph use: with no graph chosen (before any default exists)
    const nogr = await go(['doc', 'ls']);
    await t.check('no-graph-chosen-exits-2-and-lists-graphs', { ms: nogr.ms }, () => {
      ensure(nogr.code === 2, `doc ls with no graph chosen: ${said(nogr)} (expected exit 2)`);
      ensure(['daily-l', 'daily-d'].every((g) => nogr.stderr.includes(g)), `the message does not list the door's graphs: ${nogr.stderr.trim().slice(0, 160)}`);
    });
    // Rows that touch no default share nothing but the engine: they run as
    // concurrent groups, each on its own graph, and print in this order.
    // The engine cuts a list_documents page by bytes: with 96-character titles
    // a page holds about 270 rows, so 300 documents need two pages.
    const BULK = 300;
    const lines = Array.from({ length: 3000 }, (_, i) => `Line ${String(i + 1).padStart(5, '0')} of a long document that the engine has to page.`);
    const long = `# Long\n\n${lines.join('\n\n')}\n`;
    // Fixtures built once, in the background, while the default-graph rows run.
    const longWritten = go(['doc', 'write', 'long', '--door', 'here', '--graph', 'daily-d'], { input: long });
    const bulkReady = (async () => {
      for (let i = 0; i < BULK; i += 10) {
        const rs = await Promise.all(Array.from({ length: Math.min(10, BULK - i) }, (_, k) => callTool(mcpUrl, 'write_document', { graphId: 'daily-bulk', documentId: `bulk-${String(i + k).padStart(3, '0')}`, title: `Bulk ${String(i + k).padStart(3, '0')} ${'a longer title '.repeat(6)}`.slice(0, 96), content: `bulk ${i + k}`, format: 'markdown' }, { token: key, timeoutMs: 60000 })));
        const bad = rs.find((r) => !r.ok);
        if (bad) throw new Error(`building the bulk fixture: HTTP ${bad.status} ${bad.transportError || String(JSON.stringify(bad.error || bad.payload)).slice(0, 160)}`);
      }
      const f = (await callTool(mcpUrl, 'create_folder', { graphId: 'daily-bulk', name: 'Shelf' }, { token: key })).payload;
      await callTool(mcpUrl, 'move_documents', { graphId: 'daily-bulk', documentIds: ['bulk-000', 'bulk-001'], parentId: f?.folderId }, { token: key });
      return f;
    })();
    const group = (name, fn) => suite.scenario(name, fn);
    await Promise.all([
      group('graph use', async (t) => {
    for (const [target, door] of [['local', []], ['door', ['--door', 'here']]]) {
      const G = target === 'local' ? 'daily-l' : 'daily-d';
      await t.check(`${target}-graph-use-sets-the-default`, {}, async () => {
        const r = await go(['graph', 'use', G, ...door, '--json']);
        ensure(r.code === 0, `graph use ${G}: ${said(r)}`);
        const ls = parse((await go(['door', 'ls', '--json'])).stdout);
        const entry = (ls?.doors || []).find((d) => (d.door ?? d.name) === (target === 'local' ? 'local' : 'here'));
        ensure(entry?.graph === G, `door ls shows graph ${entry?.graph} for that door`);
        if (target === 'local') { const st = parse((await go(['status', '--json'])).stdout); ensure(st?.defaultGraph === G, `status shows defaultGraph ${st?.defaultGraph}`); }
        const w = await go(['doc', 'write', `${G}-marker`, ...door], { input: `marker of ${G}\n` });
        ensure(w.code === 0 && w.stdout.includes(G), `doc write with no --graph: ${said(w)}`);
      });
      await t.check(`${target}-graph-flag-and-env-override-the-default`, {}, async () => {
        await go(['doc', 'write', 'other-marker', ...door, '--graph', 'daily-other'], { input: 'marker of daily-other\n' });
        const viaFlag = parse((await go(['doc', 'ls', ...door, '--graph', 'daily-other', '--json'])).stdout);
        const viaEnv = parse((await go(['doc', 'ls', ...door, '--json'], { env: { SOPHIA_GRAPH: 'daily-other' } })).stdout);
        const plain = parse((await go(['doc', 'ls', ...door, '--json'])).stdout);
        ensure(viaFlag?.graph === 'daily-other' && viaEnv?.graph === 'daily-other' && plain?.graph === G, `--graph -> ${viaFlag?.graph}, SOPHIA_GRAPH -> ${viaEnv?.graph}, default -> ${plain?.graph}`);
      });
      await t.check(`${target}-graph-use-of-an-unlisted-graph-exits-1-stores-nothing`, {}, async () => {
        const before = JSON.stringify(parse((await go(['door', 'ls', '--json'])).stdout));
        const r = await go(['graph', 'use', 'conformance-no-such-graph', ...door, '--json']);
        ensure(r.code === 1, `graph use <unlisted>: ${said(r)} (expected exit 1)`);
        ensure(JSON.stringify(parse((await go(['door', 'ls', '--json'])).stdout)) === before, 'door ls changed');
      });
    }

      }),
      group('doc ls', async (t) => {
    // -------- doc ls: enough documents to cross a page, a folder, a viewer
    const N = BULK;
    const folder = await bulkReady;
    await t.check('doc-ls-lists-every-document-across-pages', {}, async () => {
      const r = await go(['doc', 'ls', '--door', 'here', '--graph', 'daily-bulk', '--json']);
      const docs = parse(r.stdout)?.documents || [];
      const bulk = docs.filter((d) => /^bulk-/.test(d.documentId));
      ensure(r.code === 0 && bulk.length === N, `doc ls listed ${bulk.length} of ${N} bulk documents (${docs.length} in all)`);
      ensure(docs.every((d) => d.documentId && d.title !== undefined), 'a row lacks id or title');
      // Evidence that the engine really pages this graph at the verb's request size.
      const first = await callTool(mcpUrl, 'list_documents', { graphId: 'daily-bulk', limit: 500 }, { token: key });
      const p1 = first.payload || {};
      const next = p1.page?.nextCursor;
      ensure(next, `the engine answered all ${(p1.documents || []).length} documents in one page: the paging path was not exercised`);
      return `${docs.length} documents; the engine's first page held ${(p1.documents || []).length}, so the verb followed page.nextCursor`;
    });
    await t.check('doc-ls-folder-lists-only-that-folder', {}, async () => {
      ensure(folder?.folderId, 'setup: no folder');
      const tries = [folder.folderId, 'Shelf'];
      let last;
      for (const f of tries) {
        last = await go(['doc', 'ls', '--door', 'here', '--graph', 'daily-bulk', '--folder', f, '--json']);
        const ids = (parse(last.stdout)?.documents || []).map((d) => d.documentId).sort();
        if (last.code === 0 && ids.join() === 'bulk-000,bulk-001') return `--folder ${f === 'Shelf' ? 'by name' : 'by id'}`;
      }
      fail(`--folder by id or name: ${said(last)}`);
    });
    await t.check('doc-ls-viewer-can-list', {}, async () => {
      const r = await go(['doc', 'ls', '--door', 'here', '--graph', 'daily-bulk', '--json'], { env: V });
      ensure(r.code === 0 && (parse(r.stdout)?.documents || []).length >= N, `viewer doc ls: ${said(r)}`);
    });

      }),
      group('doc read write', async (t) => {
    // -------- doc read / write / append / rm, on the door graph daily-d (default of `here`)
    const D = ['--door', 'here', '--graph', 'daily-d'];
    const wl = await longWritten;
    await t.check('doc-write-says-created-then-replaced', {}, async () => {
      ensure(wl.code === 0 && /created/i.test(wl.stdout), `first write: ${said(wl)}`);
      const again = await go(['doc', 'write', 'long', ...D], { input: long });
      ensure(again.code === 0 && /replaced/i.test(again.stdout), `second write: ${said(again)}`);
    });
    const ra = await go(['doc', 'read', 'long', ...D]);
    await t.check('doc-read-prints-the-whole-paged-document-and-nothing-else', { ms: ra.ms }, () => {
      ensure(ra.code === 0, `doc read: ${said(ra)}`);
      const found = lines.filter((l) => ra.stdout.includes(l)).length;
      ensure(found === lines.length, `${found} of ${lines.length} lines (${ra.stdout.length} bytes; the engine pages at 65536 characters)`);
      ensure(ra.stdout.trimStart().startsWith('# Long') && ra.stdout.trimEnd().endsWith(lines.at(-1)), `stdout has more than the document: starts ${JSON.stringify(ra.stdout.slice(0, 30))}, ends ${JSON.stringify(ra.stdout.slice(-40))}`);
      return `${ra.stdout.length} bytes`;
    });
    await t.check('doc-read-closed-pipe-exits-0', {}, async () => {
      const r = await go(['doc', 'read', 'long', ...D], { closeStdout: true });
      ensure(r.code === 0 && !/panicked/.test(r.stderr), `exit ${r.code}: ${r.stderr.trim().split('\n')[0]?.slice(0, 120)}`);
    });
    await t.check('doc-read-missing-id-exits-1', {}, async () => {
      const r = await go(['doc', 'read', 'conformance-missing', ...D]);
      ensure(r.code === 1, said(r));
    });
    await t.check('doc-read-viewer-gets-the-same', {}, async () => {
      const r = await go(['doc', 'read', 'long', ...D], { env: V });
      ensure(r.code === 0 && r.stdout === ra.stdout, `viewer: ${said(r)}; ${r.stdout === ra.stdout ? 'same' : 'different'} output`);
    });
    await t.check('doc-read-pipe-doc-write-is-byte-identical', {}, async () => {
      const w = await go(['doc', 'write', 'long-copy', ...D], { input: ra.buf });
      ensure(w.code === 0, `doc write long-copy: ${said(w)}`);
      const rb = await go(['doc', 'read', 'long-copy', ...D]);
      ensure(rb.buf.equals(ra.buf), `long-copy reads back ${rb.buf.length} bytes, long ${ra.buf.length}; first difference at ${[...rb.buf].findIndex((b, i) => b !== ra.buf[i])}`);
    });
    const refused = async (id, input, what) => {
      const r = await go(['doc', 'write', id, ...D], { input });
      ensure(r.code === 1, `${what}: ${said(r)} (expected exit 1)`);
      const back = await go(['doc', 'read', id, ...D]);
      ensure(back.code === 1, `${what}: the document exists afterwards`);
    };
    await t.check('doc-write-refuses-nul-bytes', {}, () => refused('bad-nul', Buffer.from('a\u0000b\n'), 'input with a NUL byte'));
    await t.check('doc-write-refuses-invalid-utf8', {}, () => refused('bad-utf8', Buffer.from([0x61, 0xff, 0xfe, 0x0a]), 'invalid UTF-8'));
    await t.check('doc-write-refuses-more-than-8-mib', {}, () => refused('bad-big', Buffer.alloc(8 * 1024 * 1024 + 16, 0x61), 'more than 8 MiB'));
    await t.check('doc-write-viewer-exits-4-writes-nothing', {}, async () => {
      const r = await go(['doc', 'write', 'viewer-wrote', ...D], { input: 'no\n', env: V });
      ensure(r.code === 4, `viewer doc write: ${said(r)}`);
      ensure((await go(['doc', 'read', 'viewer-wrote', ...D])).code === 1, 'the document exists');
    });
    await t.check('doc-append-lands-last', {}, async () => {
      await go(['doc', 'write', 'app', ...D], { input: 'first paragraph\n' });
      const a = await go(['doc', 'append', 'app', ...D], { input: 'appended paragraph\n' });
      ensure(a.code === 0, `doc append: ${said(a)}`);
      const r = await go(['doc', 'read', 'app', ...D]);
      ensure(r.stdout.trimEnd().endsWith('appended paragraph') && r.stdout.includes('first paragraph'), `read back: ${JSON.stringify(r.stdout.slice(-80))}`);
    });
    await t.check('doc-append-missing-id-exits-1-pointing-to-doc-write', {}, async () => {
      const r = await go(['doc', 'append', 'conformance-missing', ...D], { input: 'x\n' });
      ensure(r.code === 1 && /doc write/.test(r.stderr + r.stdout), said(r));
    });
    await t.check('doc-append-viewer-exits-4', {}, async () => {
      const r = await go(['doc', 'append', 'app', ...D], { input: 'viewer\n', env: V });
      ensure(r.code === 4 && !(await go(['doc', 'read', 'app', ...D])).stdout.includes('viewer'), said(r));
    });
    // Deleting needs a grant with deletes (the owner, here the local door);
    // an editor (member grant) has none by the engine's design.
    await t.check('doc-rm-needs-yes-then-deletes', {}, async () => {
      const L = ['--door', 'local', '--graph', 'daily-l'];
      await go(['doc', 'write', 'gone', ...L], { input: 'to delete\n' });
      const no = await go(['doc', 'rm', 'gone', ...L]);
      ensure(no.code === 2 && (await go(['doc', 'read', 'gone', ...L])).code === 0, `without --yes: ${said(no)}`);
      const yes = await go(['doc', 'rm', 'gone', '--yes', ...L]);
      ensure(yes.code === 0, `with --yes (owner): ${said(yes)}`);
      const ls = parse((await go(['doc', 'ls', ...L, '--json'])).stdout)?.documents || [];
      ensure(!ls.some((d) => d.documentId === 'gone'), 'doc ls still lists it');
      const ed = await go(['doc', 'rm', 'app', '--yes', ...D]);
      return `owner deletes; an editor through the door exits ${ed.code} (${(ed.stderr.match(/missing required scope [\w.]+/) || [''])[0]})`;
    });
    await t.check('doc-rm-viewer-exits-4', {}, async () => {
      const r = await go(['doc', 'rm', 'app', '--yes', ...D], { env: V });
      ensure(r.code === 4 && (await go(['doc', 'read', 'app', ...D])).code === 0, said(r));
    });

      }),
      group('find query', async (t) => {
    const D = ['--door', 'here', '--graph', 'daily-q'];
    // -------- find / query
    await go(['doc', 'write', 'findme', ...D], { input: 'The zebrafinch met a quokka.\n' });
    await t.check('find-lexical-finds-the-words', {}, async () => {
      const r = await go(['find', 'quokka', ...D, '--json']);
      const j = parse(r.stdout);
      ensure(r.code === 0 && (j?.hits || []).some((h) => h.documentId === 'findme'), `find quokka: ${said(r)} ${r.stdout.slice(0, 160)}`);
      return `mode ${j.mode}`;
    });
    await t.check('find-semantic-says-whether-the-index-answered', {}, async () => {
      const r = await go(['find', 'quokka', '--semantic', ...D, '--json']);
      const j = parse(r.stdout);
      ensure(r.code === 0 && typeof j?.semantic === 'string' && j.semantic.length, `find --semantic: ${said(r)}`);
      return j.semantic.slice(0, 100);
    });
    await t.check('find-viewer-can-search', {}, async () => {
      const r = await go(['find', 'quokka', ...D, '--json'], { env: V });
      ensure(r.code === 0 && (parse(r.stdout)?.hits || []).some((h) => h.documentId === 'findme'), `viewer find: ${said(r)}`);
    });
    const Q = 'PREFIX doc: <http://mnemosyne.dev/doc#> SELECT ?d WHERE { GRAPH ?g { ?d a doc:Document } } ORDER BY ?d LIMIT 5';
    await t.check('query-json-is-the-engines-sparql-result', {}, async () => {
      const r = await go(['query', Q, ...D, '--json']);
      const engine = await callTool(`${base}/o/user%3Aowner/g/daily-q/mcp`, 'sparql_query', { query: Q }, { token: editor });
      const mine = parse(r.stdout);
      ensure(r.code === 0 && mine, `sophia query --json: ${said(r)}`);
      const strip = canon;
      ensure(strip(mine) === strip(engine.payload), `differs from the engine's sparql_query: ${strip(mine).slice(0, 100)} vs ${strip(engine.payload).slice(0, 100)}`);
    });
    await t.check('query-zero-rows-without-graph-hints-on-stderr-only', {}, async () => {
      const q = 'SELECT ?s WHERE { ?s ?p ?o } LIMIT 1';
      const r = await go(['query', q, ...D, '--json']);
      const engine = await callTool(`${base}/o/user%3Aowner/g/daily-q/mcp`, 'sparql_query', { query: q }, { token: editor });
      ensure(r.code === 0 && /GRAPH/.test(r.stderr), `stderr: ${r.stderr.trim().slice(0, 120)}`);
      ensure(canon(parse(r.stdout)) === canon(engine.payload) && !/hint/i.test(r.stdout), `stdout is not just the engine's result: ${r.stdout.slice(0, 120)}`);
    });

    // XML writes that name a block id twice, or one the document holds: warned, never stored twice.
    const P = (id, text) => `<paragraph data-block-id="${id}">${text}</paragraph>`;
    await t.check('doc-write-xml-naming-an-id-twice-warns', {}, async () => {
      const r = await go(['doc', 'write', 'xml-twice', ...D, '--format', 'xml', '--json'], { input: P('block-twice', 'a') + P('block-twice', 'b') });
      const j = parse(r.stdout);
      ensure(r.code === 0 && /warning: block-contract duplicate id/.test(r.stderr), `doc write --format xml with an id twice: ${said(r)}; stderr ${r.stderr.trim().slice(0, 120)}`);
      ensure(Array.isArray(j?.warnings) && j.warnings.length, `.warnings is ${JSON.stringify(j?.warnings)}`);
      return r.stderr.trim().split('\n').find((l) => /duplicate id/.test(l))?.slice(0, 140);
    });
    // Older engines answer inserted 0 and the CLI warns "not inserted" (exit 0); from engine 24701eb other text under
    // a held id is refused naming the id, "nothing was inserted" (exit 1). Either way the document is unchanged.
    await t.check('doc-append-xml-with-a-present-id-inserts-nothing', {}, async () => {
      await go(['doc', 'write', 'xml-have', ...D, '--format', 'xml'], { input: P('block-have', 'a') });
      const before = (await go(['doc', 'read', 'xml-have', ...D, '--format', 'xml'])).stdout;
      const r = await go(['doc', 'append', 'xml-have', ...D, '--format', 'xml', '--json'], { input: P('block-have', 'again') });
      const j = parse(r.stdout), out = r.stdout + r.stderr;
      const after = (await go(['doc', 'read', 'xml-have', ...D, '--format', 'xml'])).stdout;
      const warned = r.code === 0 && /not inserted/.test(out) && out.includes('block-have') && j?.blocksInserted === 0;
      const refused = r.code === 1 && /nothing was inserted/.test(out) && out.includes('block-have');
      ensure(warned || refused, `doc append --format xml with a present id and other text: ${said(r)}; .blocksInserted ${JSON.stringify(j?.blocksInserted)}`);
      ensure(after === before, 'the document changed');
      return `${warned ? 'exit 0, warned not inserted' : 'exit 1, refused: nothing was inserted'}, naming block-have; the document is unchanged`;
    });
      }),
      group('adversarial', async (t) => {
    const D = ['--door', 'here', '--graph', 'daily-adv'];
    // -------- adversarial, day one
    const roundTrip = async (id, body, extra = []) => {
      const w = await go(['doc', 'write', id, ...D, ...extra], { input: body });
      if (w.code !== 0) return { refused: w };
      const r = await go(['doc', 'read', id, ...D]);
      return { w, r };
    };
    for (const [name, id] of [['space', 'with space'], ['slash', 'with/slash']]) {
      await t.check(`adversarial-document-id-with-a-${name}`, { known: name === 'slash' ? undefined : undefined }, async () => {
        const x = await roundTrip(id, `id with a ${name}\n`);
        if (x.refused) { ensure(x.refused.code === 1 || x.refused.code === 2, `refused with exit ${x.refused.code}`); return `refused cleanly: ${said(x.refused)}`; }
        ensure(x.r.code === 0 && x.r.stdout.includes(`id with a ${name}`), `written (exit 0) but reading it back: ${said(x.r)}`);
        const ls = (parse((await go(['doc', 'ls', ...D, '--json'])).stdout)?.documents || []).map((d) => d.documentId);
        ensure(ls.includes(id), `written and readable, but doc ls does not list "${id}"`);
        return 'written, read back and listed';
      });
    }
    await t.check('adversarial-title-with-quotes-and-a-newline', {}, async () => {
      const title = 'He said "hi"\nand left';
      const w = await go(['doc', 'write', 'quoted', ...D, '--title', title], { input: 'body\n' });
      if (w.code !== 0) return `refused: ${said(w)}`;
      const got = (parse((await go(['doc', 'ls', ...D, '--json'])).stdout)?.documents || []).find((d) => d.documentId === 'quoted')?.title;
      ensure(got === title, `title stored as ${JSON.stringify(got)}`);
    });
    await t.check('adversarial-code-fence-holding-a-rule', {}, async () => {
      const body = '# Fence\n\n```\n---\nnot a rule\n```\n\nafter the fence\n';
      const x = await roundTrip('fence', body);
      ensure(!x.refused, `refused: ${said(x.refused || {})}`);
      const back = await go(['doc', 'write', 'fence-copy', ...D], { input: x.r.buf });
      const r2 = await go(['doc', 'read', 'fence-copy', ...D]);
      ensure(/```[\s\S]*---[\s\S]*not a rule[\s\S]*```/.test(x.r.stdout), `the fence did not survive: ${JSON.stringify(x.r.stdout.slice(0, 120))}`);
      ensure(back.code === 0 && r2.buf.equals(x.r.buf), 'read | write of the fenced document is not byte-identical');
    });
    await t.check('adversarial-empty-stdin-to-doc-write', {}, async () => {
      const w = await go(['doc', 'write', 'empty', ...D], { input: '' });
      const r = await go(['doc', 'read', 'empty', ...D]);
      if (w.code !== 0) { ensure(r.code === 1, `refused (exit ${w.code}) yet the document exists`); return `refused: ${said(w)}`; }
      ensure(r.code === 0, `exit 0 on empty input, but the document cannot be read: ${said(r)}`);
      return `created an empty document (${JSON.stringify(r.stdout.slice(0, 20))})`;
    });
    await t.check('adversarial-two-appends-racing', {}, async () => {
      await go(['doc', 'write', 'race', ...D], { input: 'start\n' });
      const [a, b] = await Promise.all([go(['doc', 'append', 'race', ...D], { input: 'alpha line\n' }), go(['doc', 'append', 'race', ...D], { input: 'beta line\n' })]);
      const r = await go(['doc', 'read', 'race', ...D]);
      ensure(a.code === 0 && b.code === 0, `appends: ${said(a)} / ${said(b)}`);
      ensure(r.stdout.includes('alpha line') && r.stdout.includes('beta line') && r.stdout.includes('start'), `after two racing appends: ${JSON.stringify(r.stdout)}`);
    });
      }),
    ]);
    await go(['down', '--json']);
  });
  await reap(root);
  if (ownRoot && !ctx.keep) fs.rmSync(root, { recursive: true, force: true });
  return suite;
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  const a = parseArgs(process.argv.slice(2));
  const t0 = Date.now();
  const s = await runDaily({ engine: a.engine && path.resolve(a.engine), sophia: a.sophia && path.resolve(a.sophia), keep: a.keep });
  printMatrix(s.sorted());
  console.log(`daily suite wall-clock ${((Date.now() - t0) / 1000).toFixed(1)} s`);
  process.exit(s.sorted().some((r) => r.result === 'fail' || r.result === 'error') ? 1 : 0);
}
