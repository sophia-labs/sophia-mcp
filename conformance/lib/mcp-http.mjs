// MCP over HTTP: stateless JSON-RPC POSTs. Never throws on HTTP errors;
// returns what came back so a check can say exactly why it failed.
let nextId = 1;

export async function rpc(url, method, params, { token, timeoutMs = 20000, headers = {} } = {}) {
  const id = nextId++;
  let status = 0, text = '';
  try {
    const r = await fetch(url, {
      method: 'POST',
      headers: { 'content-type': 'application/json', accept: 'application/json, text/event-stream', ...(token ? { authorization: `Bearer ${token}` } : {}), ...headers },
      body: JSON.stringify({ jsonrpc: '2.0', id, method, ...(params === undefined ? {} : { params }) }),
      signal: AbortSignal.timeout(timeoutMs),
    });
    status = r.status;
    text = await r.text();
  } catch (e) {
    return { status: 0, text: '', transportError: String(e.cause?.code || e.message || e) };
  }
  let body;
  try { body = JSON.parse(text); } catch {}
  const rpcBody = body && body.jsonrpc === '2.0';
  return { status, text, body, result: rpcBody ? body.result : undefined, error: rpcBody ? body.error : undefined };
}

/** The tool result's payload: structuredContent, else the first text block parsed as JSON. */
export function toolPayload(result) {
  if (!result) return undefined;
  if (result.structuredContent !== undefined) return result.structuredContent;
  const t = result.content?.find?.((c) => c.type === 'text')?.text;
  if (t === undefined) return undefined;
  try { return JSON.parse(t); } catch { return t; }
}

export async function callTool(url, name, args, opts) {
  const r = await rpc(url, 'tools/call', { name, arguments: args }, opts);
  r.payload = toolPayload(r.result);
  r.isError = Boolean(r.result?.isError);
  r.ok = r.status === 200 && !r.error && r.result && !r.isError;
  return r;
}

/** One line: what a reply was, for a check's reason. */
export function brief(r, max = 160) {
  if (!r) return 'no reply';
  if (r.transportError) return `transport error ${r.transportError}`;
  let s = `HTTP ${r.status}`;
  if (r.error) s += ` rpc error ${r.error.code} ${r.error.message}`;
  else if (r.isError) s += ` tool error ${JSON.stringify(r.payload).slice(0, max)}`;
  else if (r.status !== 200 || !r.body) s += ` ${String(r.text || '').replace(/\s+/g, ' ').slice(0, max)}`;
  return s;
}

/** Graph ids from a list_graphs payload, whichever shape it has. */
export function graphIds(payload) {
  const rows = Array.isArray(payload) ? payload : payload?.graphs || [];
  return rows.map((g) => g.graphId ?? g.graph_id).filter(Boolean);
}
