// The check runner. A check is a named async function that returns (pass,
// optionally with a note), throws Fail (red: the contract does not hold),
// throws Skip (declared, not run), or throws anything else (error: a harness
// problem, also red, and shown as such so it is never mistaken for a defect).
export class Fail extends Error {}
export class Skip extends Error {}
export const fail = (reason) => { throw new Fail(reason); };
export const skip = (reason) => { throw new Skip(reason); };
export const ensure = (cond, reason) => { if (!cond) throw new Fail(typeof reason === 'function' ? reason() : reason); };

const oneLine = (s) => String(s).replace(/\s+/g, ' ').trim().slice(0, 400);

export class Suite {
  constructor(name, { tags = ['both'] } = {}) { this.name = name; this.tags = tags; this.records = []; this.scenarios = 0; }

  /**
   * Run `fn(t)` as one scenario; `t.check(...)` records rows in declaration
   * order. A throw outside any check is recorded as a scenario setup error.
   */
  async scenario(name, fn) {
    const index = this.scenarios++;
    let seq = 0;
    const t = {
      check: (check, opts, body) => this.check(check, opts, body, { scenario: name, index, seq: seq++ }),
      skip: (check, opts, reason) => this.check(check, opts, () => skip(reason), { scenario: name, index, seq: seq++ }),
    };
    const t0 = performance.now();
    try {
      await fn(t);
    } catch (e) {
      this.records.push({ suite: this.name, scenario: name, check: `${name}: setup`, tags: ['harness'], result: 'error', ms: Math.round(performance.now() - t0), reason: oneLine(e?.message || e), index, seq: seq++ });
    }
  }

  async check(check, { tags = this.tags, known, ms } = {}, body, pos = { scenario: '', index: this.scenarios++, seq: 0 }) {
    const t0 = performance.now();
    let result = 'pass', reason = '';
    try {
      const note = await body();
      if (typeof note === 'string') reason = note;
    } catch (e) {
      if (e instanceof Skip) { result = 'skip'; reason = e.message; }
      else if (e instanceof Fail) { result = 'fail'; reason = e.message; }
      else { result = 'error'; reason = 'harness: ' + (e?.message || e); }
    }
    const rec = { suite: this.name, scenario: pos.scenario, check, tags, result, ms: Math.round(ms ?? performance.now() - t0), reason: oneLine(reason), ...(known ? { known } : {}), index: pos.index, seq: pos.seq };
    this.records.push(rec);
    return rec;
  }

  sorted() {
    return [...this.records].sort((a, b) => a.index - b.index || a.seq - b.seq).map(({ index, seq, ...r }) => r);
  }
}

/** Tiny argv parser: --key value, --flag (true). */
export function parseArgs(argv) {
  const out = {};
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (!a.startsWith('--')) continue;
    const k = a.slice(2);
    if (argv[i + 1] !== undefined && !argv[i + 1].startsWith('--')) out[k] = argv[++i]; else out[k] = true;
  }
  return out;
}

const mark = { pass: 'PASS', fail: 'FAIL', error: 'ERROR', skip: 'skip' };

/** The compact matrix and a summary line. */
export function printMatrix(records, out = process.stdout) {
  const w1 = Math.max(5, ...records.map((r) => r.suite.length));
  const w2 = Math.max(5, ...records.map((r) => r.check.length));
  out.write(`${'suite'.padEnd(w1)}  ${'check'.padEnd(w2)}  result  ${'ms'.padStart(6)}  reason\n`);
  for (const r of records) {
    const why = [r.known ? `[${r.known}${r.knownStatus === 'fixed' ? ' fixed' : ''}${r.knownStatus === 'open' && r.result === 'pass' ? ' UNEXPECTED PASS' : ''}]` : '', r.reason].filter(Boolean).join(' ');
    out.write(`${r.suite.padEnd(w1)}  ${r.check.padEnd(w2)}  ${mark[r.result].padEnd(6)}  ${String(r.ms).padStart(6)}  ${why}\n`);
  }
  const n = (k) => records.filter((r) => r.result === k).length;
  out.write(`\n${records.length} checks: ${n('pass')} pass, ${n('fail')} fail, ${n('error')} harness error, ${n('skip')} skip\n`);
}

export const isRed = (r) => r.result === 'fail' || r.result === 'error';
