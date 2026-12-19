import {recentLogs} from './storage/usage-lookup';
import { spawn, spawnSync, type ChildProcess } from 'node:child_process';
import { randomUUID, createHash } from 'node:crypto';
import path from 'node:path';
import { StringDecoder } from 'node:string_decoder';
import type { IncomingMessage, ServerResponse } from 'node:http';
import { settings, persist, models, redactError, maskMcp, maskUrl } from './state';
import { networkFetch, testRoute } from './transport';
import { GatewayError } from './queue';
import { logEvent, queryEvents, type Level } from './logbook';
import { readiness, json } from './gateway';
import { authenticate, authorizeClient } from './keys';
import { nativeEnabled } from './native-pipe';
import { serverConfig, clientIp } from './auth';
import { version } from './version';
import type { AgentMcpSelection, ApiKey, McpServer, McpSettings } from './types';
import { cancellable, detached } from './cancel';
// The MCP hub. Clients connect once to /mcp with a Polygate client API key and get the tools of every MCP server added on the MCP page,
// named "<server>__<tool>", plus Polygate's own tools (polygate__…). /mcp/<server> offers one server with its tools' own names.
// Remote servers are reached through a Polygate route (direct, a proxy, the proxy pool or WARP); local servers are programs started here.
// Local programs can only be added or changed from the Windows app or the server's own manager (sudo polygate mcp), never from a web
// dashboard: the dashboard password must not be enough to run commands on the server.

const PROTOCOLS = ['2025-06-18', '2025-03-26', '2024-11-05'];
const MASK = '••••••••';
type Msg = { jsonrpc: '2.0'; id?: string | number | null; method?: string; params?: any; result?: any; error?: { code: number; message: string; data?: unknown } };
export type McpTool = { name: string; title?: string; description?: string; inputSchema?: any; outputSchema?: any; annotations?: any };
class RpcError extends Error { constructor(message: string, public code: number) { super(message); } }
class AccessChanged extends RpcError { constructor(message: string) { super(message, -32602); } }
class SessionExpired extends Error { constructor() { super('The server ended the session'); } }
export const mcpConfig = (): McpSettings => (settings.mcp ||= { enabled: true, builtin: true, servers: [] });
const allowed = (key: ApiKey | undefined, keys?: string[]) => !key || !keys?.length || keys.includes(key.id);
// The route for a remote server: its own, else Direct. Relays only forward OpenCode and Kilo, so they cannot carry MCP traffic.
// Direct unless the user switched it off; then the selected route, or the first other one that can carry MCP traffic.
export const mcpDefaultRoute = () => settings.routes.find(r => r.id === 'direct')?.enabled !== false ? 'direct' : (settings.routes.find(r => r.id === settings.routeId && r.enabled && r.kind !== 'relay') || settings.routes.find(r => r.enabled && r.kind !== 'relay'))?.id || 'direct';
// A server sent through a route the user chose stays on it: switched off or removed, its requests are refused (the card says why) instead
// of leaving another way. Direct, the default, follows mcpDefaultRoute when it is switched off.
const routeOf = (s: McpServer) => s.routeId && s.routeId !== 'direct' ? s.routeId : mcpDefaultRoute();
export const __mcpRouteOf = routeOf;
const plain = (e: any) => redactError(String(e?.message || e)).replace(/^Error: /, '');

// ------------------------------------------------------------------------------------------------------------------- transports
// Server-sent events: calls onEvent for each event until it returns true or the stream ends.
async function readSse(body: ReadableStream<Uint8Array>, onEvent: (e: { event: string; data: string }) => boolean | void) {
  const reader = body.getReader(); const decoder = new TextDecoder(); let buffer = '';
  try {
    for (;;) {
      const { value, done } = await reader.read(); if (done) return;
      buffer += decoder.decode(value, { stream: true }); let i;
      while ((i = buffer.search(/\r?\n\r?\n/)) >= 0) {
        const block = buffer.slice(0, i); buffer = buffer.slice(i).replace(/^\r?\n\r?\n/, '');
        let event = 'message'; const data: string[] = [];
        for (const line of block.split(/\r?\n/)) { if (line.startsWith('event:')) event = line.slice(6).trim(); else if (line.startsWith('data:')) data.push(line.slice(5).replace(/^ /, '')); }
        if (onEvent({ event, data: data.join('\n') })) { await reader.cancel().catch(() => {}); return; }
      }
    }
  } finally { reader.releaseLock?.(); }
}
interface Channel { open(): Promise<void>; send(m: Msg, signal?: AbortSignal): Promise<void>; close(): void; onMessage?: (m: Msg) => void; onClose?: (why: string) => void; protocolVersion?: string }
const each = (x: any, fn: (m: Msg) => void) => { for (const m of Array.isArray(x) ? x : [x]) if (m && typeof m === 'object') fn(m); };
// Streamable HTTP (MCP 2025-03-26 and later): every message is a POST; the answer comes back as JSON or as a short event stream.
class HttpChannel implements Channel {
  session = ''; protocolVersion?: string; onMessage?: (m: Msg) => void; onClose?: (why: string) => void;
  // Everything this channel has in flight shares one signal, so closing it can stop the requests and the answer streams still being read.
  private abort = new AbortController(); private closed = false;
  constructor(private s: McpServer) {}
  async open() { new URL(this.s.url || ''); }
  private headers() { return { 'content-type': 'application/json', accept: 'application/json, text/event-stream', ...(this.s.headers || {}), ...(this.session ? { 'mcp-session-id': this.session } : {}), ...(this.protocolVersion ? { 'mcp-protocol-version': this.protocolVersion } : {}) }; }
  async send(m: Msg, signal?: AbortSignal) {
    // Every send has a deadline (a notification has none of its own) and stops when the channel closes. The initialization alone is left to
    // finish after a close: the session it starts has no name yet, so it can only be ended once its answer names it (below).
    const deadline = signal || AbortSignal.timeout(30000);
    const r = await networkFetch(this.s.url!, { method: 'POST', headers: this.headers(), body: JSON.stringify(m), signal: m.method === 'initialize' ? deadline : AbortSignal.any([deadline, this.abort.signal]) }, routeOf(this.s));
    const sid = r.headers.get('mcp-session-id');
    // The channel was closed while this request was on its way (the initialization of a server switched off meanwhile): the session it just started is
    // closed at once, and nothing is kept.
    if (this.closed) { if (sid) this.endSession(sid); await r.body?.cancel().catch(() => {}); throw new Error('The connection was closed'); }
    if (sid) this.session = sid;
    if (r.status === 404 && this.session && m.method !== 'initialize') { await r.body?.cancel().catch(() => {}); this.session = ''; throw new SessionExpired(); }
    if (!r.ok) { const t = (await r.text().catch(() => '')).replace(/\s+/g, ' ').slice(0, 240); throw new Error(r.status === 401 || r.status === 403 ? `The server refused the credentials (HTTP ${r.status}). Check the headers or the address.${t ? ' ' + t : ''}` : `The server answered HTTP ${r.status}${t ? ': ' + t : ''}`); }
    if (r.status === 202 || m.id === undefined || m.id === null) { await r.body?.cancel().catch(() => {}); return; }
    if ((r.headers.get('content-type') || '').includes('text/event-stream')) {
      // The answer may follow other messages on the stream; reading continues in the background until it arrives.
      void (async () => {
        let answered = false;
        try { await readSse(r.body!, ev => { if (!ev.data) return; try { each(JSON.parse(ev.data), x => { if (x.id === m.id && !x.method) answered = true; this.onMessage?.(x); }); } catch { /* not JSON */ } return answered; }); } catch { /* stream broke */ }
        if (!answered) this.onMessage?.({ jsonrpc: '2.0', id: m.id, error: { code: -32000, message: 'The server closed the answer stream before answering' } });
      })();
      return;
    }
    const text = await r.text(); if (text.trim()) each(JSON.parse(text), x => this.onMessage?.(x));
  }
  private endSession(sid: string) { if (this.s.url) void networkFetch(this.s.url, { method: 'DELETE', headers: { ...this.headers(), 'mcp-session-id': sid }, signal: AbortSignal.timeout(5000) }, routeOf(this.s)).then(r => r.body?.cancel()).catch(() => {}); }
  // Everything in flight is cancelled, and a named session is ended on the server. An initialization still on its way is left to finish (it is
  // short and has its own time limit) and `send` ends the session it starts, because a session that has not been named cannot be ended.
  close() { this.closed = true; const sid = this.session; this.session = ''; if (sid) this.endSession(sid); this.abort.abort(); }
}
// The older HTTP+SSE transport (MCP 2024-11-05): one long event stream for answers, messages POSTed to the address it announces.
class SseChannel implements Channel {
  endpoint = ''; protocolVersion?: string; onMessage?: (m: Msg) => void; onClose?: (why: string) => void; private abort = new AbortController();
  constructor(private s: McpServer) {}
  async open() {
    const r = await networkFetch(this.s.url!, { headers: { accept: 'text/event-stream', ...(this.s.headers || {}) }, signal: this.abort.signal }, routeOf(this.s));
    if (!r.ok) { await r.body?.cancel().catch(() => {}); throw new Error(r.status === 401 || r.status === 403 ? `The server refused the credentials (HTTP ${r.status})` : `The server answered HTTP ${r.status}`); }
    await new Promise<void>((resolve, reject) => {
      let ready = false;
      readSse(r.body!, ev => {
        if (ev.event === 'endpoint') {
          const target = new URL(ev.data.trim(), this.s.url);
          // The headers carry the server's credentials, so they are only sent back to the same origin.
          if (target.origin !== new URL(this.s.url!).origin) { reject(new Error('The server asked for messages on another site; refused')); return true; }
          this.endpoint = target.toString(); ready = true; resolve(); return;
        }
        if (ev.data) try { each(JSON.parse(ev.data), x => this.onMessage?.(x)); } catch { /* not JSON */ }
      }).then(() => { if (!ready) reject(new Error('The server closed the event stream before it was ready')); this.onClose?.('The server closed the event stream'); },
        e => { if (!ready) reject(e); if (!this.abort.signal.aborted) this.onClose?.(plain(e)); });
    });
  }
  async send(m: Msg, signal?: AbortSignal) {
    const r = await networkFetch(this.endpoint, { method: 'POST', headers: { 'content-type': 'application/json', ...(this.s.headers || {}) }, body: JSON.stringify(m), signal: AbortSignal.any([signal || AbortSignal.timeout(30000), this.abort.signal]) }, routeOf(this.s));
    await r.body?.cancel().catch(() => {}); if (!r.ok) throw new Error(`The server answered HTTP ${r.status}`);
  }
  close() { this.abort.abort(); }
}
// A local program speaking MCP on its standard input and output. Its own error output goes to the log (a few lines a minute at most).
class StdioChannel implements Channel {
  proc?: ChildProcess; protocolVersion?: string; onMessage?: (m: Msg) => void; onClose?: (why: string) => void; private buffer = ''; private outDecoder = new StringDecoder('utf8'); private errDecoder = new StringDecoder('utf8'); private errBuffer = ''; private noise = { at: 0, n: 0 };
  constructor(private s: McpServer) {}
  async open() {
    const win = process.platform === 'win32'; const args = this.s.args || [];
    // Polygate's own secrets (admin token, settings paths) are not passed on to the program.
    const env = { ...Object.fromEntries(Object.entries(process.env).filter(([k]) => !k.startsWith('POLYGATE_'))), ...(this.s.env || {}) } as Record<string, string>;
    // Spawn native Windows executables directly so cmd.exe never interprets quotes or %VAR%; use cmd quoting only for .cmd/.bat shims (npx, uvx).
    const resolved = win ? Bun.which(this.s.command!) : null;
    const directExe = win && !!resolved && /\.(exe|com)$/i.test(resolved);
    const quote = (a: string) => { const safe = a.replace(/%/g, '%%'); return /[\s"&|<>^%]/.test(safe) ? `"${safe.replace(/(\\*)"/g, '$1$1\\"').replace(/(\\+)$/, '$1$1')}"` : safe; };
    const proc = win && !directExe ? spawn([this.s.command!, ...args].map(quote).join(' '), [], { shell: true, cwd: this.s.cwd || undefined, env, stdio: ['pipe', 'pipe', 'pipe'], windowsHide: true })
      : spawn(directExe ? resolved! : this.s.command!, args, { cwd: this.s.cwd || undefined, env, stdio: ['pipe', 'pipe', 'pipe'], ...(win ? { windowsHide: true } : { detached: true }) });
    this.proc = proc;
    // Writing to a program that has just exited raises EPIPE on this stream; without a listener that would take the whole gateway down.
    proc.stdin!.on('error', e => this.onClose?.(`The program closed its input (${(e as NodeJS.ErrnoException).code || e.message})`));
    proc.stdout!.on('data', (chunk: Buffer) => {
      this.buffer += this.outDecoder.write(chunk); let i; // a multibyte character split between two chunks is held until its last byte arrives
      while ((i = this.buffer.indexOf('\n')) >= 0) {
        const line = this.buffer.slice(0, i).trim(); this.buffer = this.buffer.slice(i + 1); if (!line) continue;
        try { each(JSON.parse(line), x => this.onMessage?.(x)); } catch { this.noisy(line); }
      }
    });
    proc.stderr!.on('data', (chunk: Buffer) => { const lines = (this.errBuffer + this.errDecoder.write(chunk)).split(/\r?\n/); this.errBuffer = lines.pop() || ''; for (const line of lines) if (line.trim()) this.noisy(line.trim()); if (this.errBuffer.length > 8192) { this.noisy(this.errBuffer.trim()); this.errBuffer = ''; } });
    proc.on('exit', (code, signal) => this.onClose?.(`The program exited (${code ?? signal})`));
    await new Promise<void>((resolve, reject) => { proc.once('spawn', () => resolve()); proc.once('error', e => reject(new Error(`Could not start "${this.s.command}": ${e.message}`))); });
  }
  private noisy(line: string) { const now = Date.now(); if (now - this.noise.at > 60000) this.noise = { at: now, n: 0 }; if (++this.noise.n <= 20) logEvent('info', 'mcp', `${this.s.name}: ${line.slice(0, 500)}`, { server: this.s.name, stream: 'output' }); }
  async send(m: Msg) { if (!this.proc?.stdin?.writable) throw new Error('The program is not running'); await new Promise<void>((resolve, reject) => this.proc!.stdin!.write(JSON.stringify(m) + '\n', e => e ? reject(new Error(`The program is not running (${e.message})`)) : resolve())); }
  close() {
    const p = this.proc; this.proc = undefined; if (!p || p.exitCode !== null || !p.pid) return;
    if (process.platform === 'win32') { const r = spawnSync(path.join(process.env.SystemRoot || 'C:\\Windows', 'System32', 'taskkill.exe'), ['/pid', String(p.pid), '/T', '/F'], { windowsHide: true, stdio: 'ignore', timeout: 5000 }); if (r.error || r.status) p.kill(); }
    else { try { process.kill(-p.pid, 'SIGTERM'); } catch { p.kill(); } }
  }
}
const channelFor = (s: McpServer): Channel => s.transport === 'stdio' ? new StdioChannel(s) : s.transport === 'sse' ? new SseChannel(s) : new HttpChannel(s);

// ------------------------------------------------------------------------------------------------------------------- client
class McpClient {
  private pending = new Map<string | number, { resolve: (v: any) => void; reject: (e: Error) => void; timer: ReturnType<typeof setTimeout> }>();
  private next = 1; info: any; closed = false;
  constructor(public channel: Channel, onToolsChanged: () => void, onClosed: (why: string) => void) {
    channel.onMessage = m => {
      if (m.id !== undefined && m.id !== null && !m.method) {
        const p = this.pending.get(m.id); if (!p) return; this.pending.delete(m.id); clearTimeout(p.timer);
        if (m.error) p.reject(new RpcError(m.error.message || 'The server reported an error', m.error.code)); else p.resolve(m.result); return;
      }
      // Requests from the server: Polygate answers pings and has no folders (roots) to offer; sampling and questions are not supported.
      if (m.method && m.id !== undefined && m.id !== null) {
        const reply: Msg = m.method === 'ping' ? { jsonrpc: '2.0', id: m.id, result: {} } : m.method === 'roots/list' ? { jsonrpc: '2.0', id: m.id, result: { roots: [] } } : { jsonrpc: '2.0', id: m.id, error: { code: -32601, message: `Polygate does not support ${m.method}` } };
        channel.send(reply).catch(() => {}); return;
      }
      if (m.method === 'notifications/tools/list_changed') onToolsChanged();
    };
    channel.onClose = why => { const wasClosed = this.closed; this.closed = true; this.failAll(new Error(why)); if (!wasClosed) { channel.close(); onClosed(why); } };
  }
  private failAll(e: Error) { for (const [id, p] of this.pending) { clearTimeout(p.timer); p.reject(e); this.pending.delete(id); } }
  request(method: string, params: any, timeoutMs: number): Promise<any> {
    if (this.closed) return Promise.reject(new Error('Disconnected'));
    const id = this.next++;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        if (!this.pending.delete(id)) return; reject(new Error(`No answer within ${Math.round(timeoutMs / 1000)} s`));
        this.channel.send({ jsonrpc: '2.0', method: 'notifications/cancelled', params: { requestId: id, reason: 'Timed out in Polygate' } }).catch(() => {});
      }, timeoutMs);
      this.pending.set(id, { resolve, reject, timer });
      this.channel.send({ jsonrpc: '2.0', id, method, params }, cancellable(timeoutMs)).catch(e => { const p = this.pending.get(id); if (!p) return; this.pending.delete(id); clearTimeout(timer); reject(e); });
    });
  }
  async connect(timeoutMs: number) {
    const opened = this.channel.open(); let timer: ReturnType<typeof setTimeout> | undefined;
    await Promise.race([opened, new Promise((_, reject) => { timer = setTimeout(() => reject(new Error(`Not ready within ${Math.round(timeoutMs / 1000)} s`)), timeoutMs); })]).finally(() => clearTimeout(timer));
    if (this.closed) throw new Error('Disconnected');
    this.info = await this.request('initialize', { protocolVersion: PROTOCOLS[0], capabilities: { roots: { listChanged: false } }, clientInfo: { name: 'Polygate', title: 'Polygate MCP hub', version } }, timeoutMs);
    this.channel.protocolVersion = PROTOCOLS.includes(this.info?.protocolVersion) ? this.info.protocolVersion : PROTOCOLS[0];
    await this.channel.send({ jsonrpc: '2.0', method: 'notifications/initialized' }).catch(() => {});
  }
  async listTools(timeoutMs: number) {
    const tools: McpTool[] = []; let cursor: string | undefined;
    for (let page = 0; page < 20; page++) { const r = await this.request('tools/list', cursor ? { cursor } : {}, timeoutMs); for (const t of r?.tools || []) if (t && typeof t.name === 'string') tools.push(t); cursor = r?.nextCursor; if (!cursor) break; }
    return tools;
  }
  close() { this.closed = true; this.failAll(new Error('Disconnected')); this.channel.close(); }
}

// ------------------------------------------------------------------------------------------------------------------- the hub's servers
type Live = { state: 'off' | 'connecting' | 'ready' | 'error'; error: string; tools: McpTool[]; client?: McpClient; connecting?: Promise<void>; opening?: McpClient; gen?: number; signature: string; serverInfo?: { name?: string; version?: string }; protocol?: string; connectedAt?: number; retryAt: number; calls: number; failures: number; totalMs: number; lastCallAt?: number };
const live = new Map<string, Live>();
// Cancels a connection that is still being made: it is closed now (a local program stops), and whatever it reports when it ends is dropped.
function cancelConnecting(l: Live) { l.gen = (l.gen || 0) + 1; l.opening?.close(); l.opening = undefined; l.connecting = undefined; }
const signature = (s: McpServer) => JSON.stringify([s.transport, s.url, s.headers, s.command, s.args, s.env, s.cwd, routeOf(s)]);
const blank = (s: McpServer, state: Live['state'] = 'off'): Live => ({ state, error: '', tools: [], signature: signature(s), retryAt: 0, calls: 0, failures: 0, totalMs: 0 });
const timeoutOf = (s: McpServer) => Math.max(5, Math.min(600, s.timeoutSec || 60)) * 1000;
function connect(s: McpServer): Promise<void> {
  let l = live.get(s.id); if (!l) { l = blank(s); live.set(s.id, l); }
  const sig = signature(s);
  // A connection still being made for the same settings is shared. One made for older settings is replaced: it keeps running but its result is dropped.
  if (l.connecting && l.signature === sig) return l.connecting;
  const entry = l; const gen = entry.gen = (entry.gen || 0) + 1;
  entry.opening?.close(); entry.client?.close(); entry.client = undefined; entry.state = 'connecting'; entry.error = ''; entry.signature = sig;
  const started = Date.now();
  entry.connecting = detached(() => (async () => {
    const client = new McpClient(channelFor(s), () => { void refreshTools(s.id).catch(() => {}); }, why => {
      if (entry.client !== client) return; entry.client = undefined; entry.state = 'error'; entry.error = why; entry.retryAt = Date.now() + 15000;
      logEvent('warn', 'mcp', `${s.name} disconnected: ${why}`, { server: s.name });
    });
    entry.opening = client;
    try {
      // npx and uvx may download the server the first time, so local programs get longer to start.
      const wait = s.transport === 'stdio' ? 120000 : 30000;
      await client.connect(wait); const tools = await client.listTools(wait);
      if (live.get(s.id) !== entry || entry.gen !== gen) { client.close(); return entry.gen !== gen ? entry.connecting : undefined; }
      Object.assign(entry, { client, tools, state: 'ready', error: '', serverInfo: client.info?.serverInfo, protocol: client.info?.protocolVersion, connectedAt: Date.now(), retryAt: 0 });
      logEvent('info', 'mcp', `${s.name} connected: ${tools.length} tool(s) in ${Date.now() - started} ms`, { server: s.name, transport: s.transport, route: s.transport === 'stdio' ? undefined : routeOf(s), serverInfo: client.info?.serverInfo, protocol: client.info?.protocolVersion });
    } catch (e) {
      client.close();
      if (live.get(s.id) !== entry || entry.gen !== gen) return entry.connecting; // replaced or removed
      entry.state = 'error'; entry.error = plain(e); entry.retryAt = Date.now() + 30000;
      logEvent('warn', 'mcp', `${s.name} could not connect: ${entry.error}`, { server: s.name, transport: s.transport });
      throw e;
    } finally { if (entry.gen === gen) { entry.connecting = undefined; entry.opening = undefined; } }
  })());
  return entry.connecting;
}
async function refreshTools(id: string) {
  const s = mcpConfig().servers.find(x => x.id === id); const l = live.get(id); if (!s || !l?.client) return;
  l.tools = await l.client.listTools(timeoutOf(s)); logEvent('info', 'mcp', `${s.name} now offers ${l.tools.length} tool(s)`, { server: s.name });
}
// Ready to use, connecting first when needed. A server that just failed is not retried for 30 seconds, so a dead one does not slow every client.
async function ready(s: McpServer, waitMs: number) {
  if (!s.enabled || !mcpConfig().enabled) throw new Error(`${s.name} is switched off`);
  const l = live.get(s.id);
  if (l?.state === 'ready' && l.client && l.signature === signature(s)) return l; // a connection made for older settings is not reused
  if (l?.state === 'error' && l.retryAt > Date.now() && !l.connecting) throw new Error(l.error || `${s.name} is not connected`);
  let timer: ReturnType<typeof setTimeout> | undefined;
  await Promise.race([connect(s), new Promise((_, reject) => { timer = setTimeout(() => reject(new Error(`${s.name} is still connecting`)), waitMs); })]).finally(() => clearTimeout(timer));
  const current = live.get(s.id);
  if (!s.enabled || !mcpConfig().enabled || !mcpConfig().servers.includes(s) || current?.state !== 'ready' || !current.client || current.client.closed || current.signature !== signature(s)) throw new AccessChanged('The MCP connection changed before dispatch');
  return current;
}
// Brings the running connections in line with the settings: new and changed servers (re)connect, removed and switched-off ones close.
export function syncMcp() {
  const cfg = mcpConfig(); const ids = new Set(cfg.servers.map(s => s.id));
  for (const [id, l] of live) if (!ids.has(id)) { cancelConnecting(l); l.client?.close(); live.delete(id); }
  for (const s of cfg.servers) {
    const l = live.get(s.id);
    if (!s.enabled || !cfg.enabled) { if (l) { cancelConnecting(l); l.client?.close(); l.client = undefined; l.state = 'off'; l.error = ''; } else live.set(s.id, blank(s)); continue; }
    if (!l || l.state === 'off' || l.signature !== signature(s)) { if (!l) live.set(s.id, blank(s, 'connecting')); connect(s).catch(() => {}); }
  }
}
export function stopMcp() { for (const l of live.values()) { cancelConnecting(l); l.client?.close(); l.client = undefined; } live.clear(); }

// ------------------------------------------------------------------------------------------------------------------- tools
// Tool names may hold letters, digits, _ and - and at most 64 characters (what Claude, OpenAI and Cursor accept).
const hubName = (server: string, tool: string) => { const n = `${server}__${tool}`.replace(/[^A-Za-z0-9_-]/g, '_'); return n.length <= 64 ? n : n.slice(0, 57) + '_' + createHash('sha1').update(n).digest('hex').slice(0, 6); };
// Two tools can end up with the same name once odd characters are replaced or a long name is cut. The later one gets a short suffix from its own
// real name, so both stay callable; the map is built the same way for listing and calling, whatever key asks.
function hubMap() {
  const names = new Map<string, { server: McpServer; tool: string }>();
  for (const s of mcpConfig().servers) for (const t of live.get(s.id)?.tools || []) {
    let n = hubName(s.name, t.name);
    if (names.has(n)) n = n.slice(0, 57) + '_' + createHash('sha1').update(`${s.id}/${t.name}`).digest('hex').slice(0, 6);
    names.set(n, { server: s, tool: t.name });
  }
  return names;
}
const asResult = (data: unknown) => ({ content: [{ type: 'text', text: JSON.stringify(data, null, 2) }], structuredContent: data && typeof data === 'object' && !Array.isArray(data) ? data : { items: data } });
const since = (minutes: unknown, fallback: number) => Date.now() - Math.max(1, Math.min(10080, Number(minutes) || fallback)) * 60000;
const limitOf = (v: unknown, fallback: number, max: number) => Math.max(1, Math.min(max, Math.floor(Number(v) || fallback)));
async function logRows(levels: Level[] | undefined, a: any){
  const filter={ levels, sources: a.source ? [String(a.source).toLowerCase()] : undefined, q: a.search ? String(a.search).slice(0, 200) : undefined, from: Math.ceil(since(a.minutes, 60)), limit: limitOf(a.limit, 30, 100) };
  const rows=await recentLogs(filter,()=>queryEvents(filter).entries);
  return rows.map(e => ({ time: new Date(e.time).toISOString(), level: e.level, source: e.source, message: e.message, ...(e.detail ? { detail: e.detail } : {}) }));
}
const object = (properties: Record<string, unknown> = {}, required?: string[]) => ({ type: 'object', properties, ...(required ? { required } : {}) });
const BUILTIN: { def: McpTool; run: (a: any) => Promise<unknown> | unknown }[] = [
  { def: { name: 'gateway_status', title: 'Gateway status', description: 'Polygate at a glance: version, whether it can serve a request right now, the queue, and how many models, routes and MCP servers are usable.', inputSchema: object(), annotations: { readOnlyHint: true } },
    run: () => { const now = Date.now(); const ms = [...models.values()]; const count = (st: string) => ms.filter(m => m.state === st).length;
      const { models: usable, routes: open, ...state } = readiness();
      return { version, ...state, usableModels: usable, usableRoutes: open, uptimeSeconds: Math.round(process.uptime()), models: { available: count('available'), resting: ms.filter(m => m.cooldownUntil > now).length, unchecked: count('unchecked'), unavailable: count('unavailable') }, routes: { enabled: settings.routes.filter(r => r.enabled).length, paused: settings.routes.filter(r => r.enabled && (r.cooldownUntil || 0) > now).length, default: settings.routeId }, mcpServers: { ready: [...live.values()].filter(l => l.state === 'ready').length, total: mcpConfig().servers.length } }; } },
  { def: { name: 'list_models', title: 'List models', description: 'The models Polygate knows, best first, with their health. Filter by state or provider.', inputSchema: object({ state: { type: 'string', enum: ['available', 'cooldown', 'unchecked', 'unavailable'], description: 'Only models in this state' }, provider: { type: 'string', description: 'Only this provider, for example opencode or kilo' }, limit: { type: 'integer', minimum: 1, maximum: 500, description: 'At most this many (default 100)' } }), annotations: { readOnlyHint: true } },
    run: a => [...models.values()].filter(m => (!a.state || m.state === a.state) && (!a.provider || m.providerId === a.provider) && settings.providers.some(p => p.id === m.providerId && p.enabled)).sort((x, y) => x.priority - y.priority || y.score - x.score).slice(0, limitOf(a.limit, 100, 500))
      .map(m => ({ id: m.id, provider: m.providerId, state: m.state, latencyMs: m.latency || undefined, restingUntil: m.cooldownUntil > Date.now() ? new Date(m.cooldownUntil).toISOString() : undefined, context: m.context || undefined, tools: m.tools, reasoning: m.reasoning, error: m.error || undefined })) },
  { def: { name: 'list_routes', title: 'List network routes', description: 'The network routes requests can take (direct, proxies, proxy pool, WARP, relays) and their health.', inputSchema: object(), annotations: { readOnlyHint: true } },
    run: () => settings.routes.map(r => ({ id: r.id, name: r.name, kind: r.kind, enabled: r.enabled, default: r.id === settings.routeId, status: r.status || undefined, latencyMs: r.latency || undefined, pausedUntil: (r.cooldownUntil || 0) > Date.now() ? new Date(r.cooldownUntil!).toISOString() : undefined })) },
  { def: { name: 'test_route', title: 'Test a route', description: 'Sends a real test request through one network route and reports whether it reached the provider and how fast.', inputSchema: object({ route: { type: 'string', description: 'Route id or name, as list_routes shows' }, provider: { type: 'string', description: 'Provider to test against (default: the first that route serves)' } }, ['route']), annotations: { readOnlyHint: false, openWorldHint: true } },
    run: async a => { const r = settings.routes.find(x => x.id === a.route || x.name.toLowerCase() === String(a.route || '').toLowerCase()); if (!r) throw new Error('No route with that id or name. Call list_routes to see them.'); return { route: r.name, ...(await testRoute(r.id, a.provider ? String(a.provider) : undefined)) }; } },
  { def: { name: 'recent_errors', title: 'Recent errors', description: 'Warnings and errors from the Polygate log, newest first: refused requests, models resting, routes failing, MCP servers disconnecting.', inputSchema: object({ minutes: { type: 'integer', minimum: 1, maximum: 10080, description: 'How far back (default 60)' }, source: { type: 'string', description: 'Only this part, for example requests, models, routes, warp, mcp' }, limit: { type: 'integer', minimum: 1, maximum: 100 } }), annotations: { readOnlyHint: true } },
    run: a => logRows(['warn', 'error'], a) },
  { def: { name: 'read_logs', title: 'Read the log', description: 'Searches the Polygate log (the same entries as the Logs page).', inputSchema: object({ search: { type: 'string', description: 'Text to look for' }, level: { type: 'string', enum: ['info', 'warn', 'error'] }, source: { type: 'string' }, minutes: { type: 'integer', minimum: 1, maximum: 10080, description: 'How far back (default 60)' }, limit: { type: 'integer', minimum: 1, maximum: 100 } }), annotations: { readOnlyHint: true } },
    run: a => logRows(a.level ? [a.level] : undefined, a) },
  { def: { name: 'list_mcp_servers', title: 'List MCP servers', description: 'The MCP servers this hub connects to, whether each is connected, and its tools.', inputSchema: object(), annotations: { readOnlyHint: true } },
    run: () => mcpConfig().servers.map(s => { const l = live.get(s.id); return { name: s.name, transport: s.transport, enabled: s.enabled, state: l?.state || 'off', error: l?.error || undefined, tools: (l?.tools || []).filter(t => !s.disabledTools?.includes(t.name)).map(t => t.name) }; }) },
];
// Agent sharing is opt-in for exact server configurations and tool definitions. New/changed tools never inherit consent.
const agentFingerprint = (server: McpServer | undefined, tool: McpTool) => createHash('sha256').update(JSON.stringify([server ? signature(server) : 'polygate-builtin', tool])).digest('hex');
function agentToolAllowed(key: ApiKey | undefined, server: McpServer | undefined, tool: McpTool) {
  return !key?.agent || !!mcpConfig().agentTools?.some(x => x.server === (server?.id || 'polygate') && x.tool === tool.name && x.fingerprint === agentFingerprint(server, tool));
}
export function agentMcpCatalog() {
  const cfg = mcpConfig(), key = settings.keys.find(k => k.agent);
  const agentAllowed = (keys?: string[]) => !keys?.length || !!key && key.enabled && allowed(key, keys);
  const tools = (server: McpServer | undefined, defs: McpTool[]) => defs.map(t => {
    const fingerprint = agentFingerprint(server, t), selected = cfg.agentTools?.find(x => x.server === (server?.id || 'polygate') && x.tool === t.name);
    return { name: t.name, title: t.title || t.annotations?.title, description: t.description, fingerprint, selected: !!selected, changed: !!selected && selected.fingerprint !== fingerprint, disabled: !!server?.disabledTools?.includes(t.name) };
  });
  return { enabled: cfg.enabled, servers: [
    { id: 'polygate', name: 'Polygate tools', available: cfg.enabled && cfg.builtin && agentAllowed(cfg.builtinKeys), state: cfg.builtin ? 'ready' : 'off', tools: tools(undefined, BUILTIN.map(t => t.def)) },
    ...cfg.servers.map(s => ({ id: s.id, name: s.title || s.name, available: cfg.enabled && s.enabled && agentAllowed(s.keys), state: live.get(s.id)?.state || 'off', tools: tools(s, live.get(s.id)?.tools || []) })),
  ], selected: cfg.agentTools || [] };
}
export function saveAgentMcpSelection(input: unknown) {
  if (!Array.isArray(input) || input.length > 500) throw new GatewayError('Choose up to 500 MCP tools.', 400);
  const catalog = agentMcpCatalog(); const selections: AgentMcpSelection[] = []; const seen = new Set<string>();
  for (const item of input) {
    const server = catalog.servers.find(s => s.id === item?.server), tool = server?.tools.find(t => t.name === item?.tool);
    if (!server?.available || !tool || tool.disabled || item.fingerprint !== tool.fingerprint) throw new GatewayError('An MCP server or tool changed or is unavailable. Refresh the list and review your choices again.', 409, 'agent_mcp_changed');
    const id = JSON.stringify([server.id, tool.name]); if (seen.has(id)) continue; seen.add(id);
    selections.push({ server: server.id, tool: tool.name, fingerprint: tool.fingerprint });
  }
  mcpConfig().agentTools = selections; persist();
}
type AdmittedKey = { key: ApiKey; id: string; fingerprint: string };
const keyFingerprint = (key: ApiKey) => createHash('sha256').update(key.value).digest('hex');
const admitKey = (key: ApiKey | undefined): AdmittedKey | undefined => key ? { key, id: key.id, fingerprint: keyFingerprint(key) } : undefined;
// Revalidation never calls authenticate: no quota accounting, failure-gate changes or notifications.
function checkAccess(key: ApiKey | undefined, admitted: AdmittedKey | undefined, via: 'client' | 'dashboard') {
  if (!admitted) { if (via !== 'dashboard' || key) throw new AccessChanged('A client API key is required'); }
  else {
    const current = settings.keys.find(k => k.id === admitted.id);
    if (!current || current !== admitted.key || current !== key || keyFingerprint(current) !== admitted.fingerprint) throw new AccessChanged('The client API key changed or was removed');
    if (!current.enabled || (current.expiresAt && current.expiresAt < Date.now()) || (current.budget && (current.used || 0) >= current.budget)) throw new AccessChanged('The client API key is disabled, expired or has exhausted its budget');
  }
  if (!mcpConfig().enabled) throw new AccessChanged('The MCP hub is switched off');
}
async function hubTools(key: ApiKey, scope: string, admitted: AdmittedKey) {
  checkAccess(key, admitted, 'client');
  let cfg = mcpConfig(); const out: McpTool[] = [];
  const servers = cfg.servers.filter(s => s.enabled && (!scope || s.name === scope) && allowed(key, s.keys) && (!key?.agent || cfg.agentTools?.some(x => x.server === s.id)));
  await Promise.all(servers.map(s => ready(s, 15000).catch(() => {})));
  checkAccess(key, admitted, 'client'); cfg = mcpConfig();
  if ((!scope || scope === 'polygate') && cfg.builtin && allowed(key, cfg.builtinKeys)) for (const t of BUILTIN) if (agentToolAllowed(key, undefined, t.def)) out.push({ ...t.def, name: scope ? t.def.name : `polygate__${t.def.name}` });
  const named = scope ? undefined : hubMap(); const nameOf = (s: McpServer, t: McpTool) => [...named!].find(([, v]) => v.server.id === s.id && v.tool === t.name)?.[0] || hubName(s.name, t.name);
  for (const s of cfg.servers) {
    if (!servers.includes(s) || !s.enabled || (scope && s.name !== scope) || !allowed(key, s.keys)) continue;
    const l = live.get(s.id); if (l?.state !== 'ready' || !l.client || l.client.closed || l.signature !== signature(s)) continue;
    for (const t of l.tools) if (!s.disabledTools?.includes(t.name) && agentToolAllowed(key, s, t)) out.push({ ...t, name: scope ? t.name : nameOf(s, t) });
  }
  return out;
}
// Runs one tool. A failure inside the tool is reported to the model as a tool error (isError), so it can react; an unknown tool is a protocol error.
export async function callTool(name: string, args: any, key: ApiKey | undefined, scope: string, via: 'client' | 'dashboard', admitted = admitKey(key)) {
  checkAccess(key, admitted, via);
  const cfg = mcpConfig(); const started = Date.now(); args = args && typeof args === 'object' && !Array.isArray(args) ? args : {};
  const who = key ? key.name : 'dashboard';
  const builtinName = scope === 'polygate' ? name : !scope && name.startsWith('polygate__') ? name.slice(10) : '';
  if (builtinName) {
    const t = BUILTIN.find(b => b.def.name === builtinName);
    if (!t || !cfg.builtin || !allowed(key, cfg.builtinKeys) || !agentToolAllowed(key, undefined, t.def)) throw new RpcError(`Unknown tool: ${name}`, -32602);
    try { const result = asResult(await t.run(args)); logEvent('info', 'mcp', `polygate/${builtinName} · ${Date.now() - started} ms`, { server: 'polygate', tool: builtinName, key: who, via, durationMs: Date.now() - started, arguments: Object.keys(args) }); return result; }
    catch (e) { logEvent('warn', 'mcp', `polygate/${builtinName} failed: ${plain(e)}`, { server: 'polygate', tool: builtinName, key: who, via }); return { content: [{ type: 'text', text: plain(e) }], isError: true }; }
  }
  let server: McpServer | undefined, tool = name;
  if (scope) server = cfg.servers.find(s => s.name === scope);
  else { const hit = hubMap().get(name); if (hit) { server = hit.server; tool = hit.tool; } else for (const s of cfg.servers) if (name.startsWith(s.name + '__')) { server = s; tool = name.slice(s.name.length + 2); } }
  if (!server || !server.enabled || !allowed(key, server.keys) || server.disabledTools?.includes(tool)) throw new RpcError(`Unknown tool: ${name}`, -32602);
  if (key?.agent && !cfg.agentTools?.some(x => x.server === server!.id && x.tool === tool)) throw new RpcError(`This MCP tool is not shared with the agent: ${name}`, -32602);
  const s = server; const timeout = timeoutOf(s);
  const checkServer = (l?: Live) => {
    checkAccess(key, admitted, via);
    if (mcpConfig().servers.find(x => x.id === s.id) !== s || !s.enabled || !allowed(key, s.keys) || s.disabledTools?.includes(tool)) throw new AccessChanged('This MCP server or tool is no longer available to this caller');
    if (l) {
      if (live.get(s.id) !== l || l.state !== 'ready' || !l.client || l.client.closed || l.signature !== signature(s)) throw new AccessChanged('The MCP connection changed before dispatch');
      const definition = l.tools.find(t => t.name === tool);
      if (key?.agent && (!definition || !agentToolAllowed(key, s, definition))) throw new AccessChanged('This MCP tool is no longer shared with the agent. Review Agent settings.');
    }
  };
  const finish = (ok: boolean, result: any, error?: string) => {
    const l = live.get(s.id); const ms = Date.now() - started;
    if (l) { l.calls++; l.totalMs += ms; l.lastCallAt = Date.now(); if (!ok || result?.isError) l.failures++; }
    logEvent(ok && !result?.isError ? 'info' : 'warn', 'mcp', `${s.name}/${tool} · ${ms < 1000 ? ms + ' ms' : (ms / 1000).toFixed(1) + ' s'}${error ? ` · ${error}` : result?.isError ? ' · the tool reported an error' : ''}`, { server: s.name, tool, key: who, via, durationMs: ms, arguments: Object.keys(args), isError: !ok || !!result?.isError || undefined });
    return result;
  };
  for (let attempt = 0; ; attempt++) {
    try {
      checkServer();
      const l = await ready(s, Math.min(timeout, 60000));
      if (!l) throw new AccessChanged('The MCP connection was removed before dispatch');
      checkServer(l);
      return finish(true, await l.client!.request('tools/call', { name: tool, arguments: args }, timeout));
    }
    catch (e) {
      // An HTTP server that forgot the session gets one fresh connection.
      if (e instanceof AccessChanged) throw e;
      if (e instanceof SessionExpired && attempt === 0) {
        const current = live.get(s.id);
        if (!current) throw new AccessChanged('The MCP connection was removed before reconnecting');
        checkServer(current); await connect(s).catch(() => {}); continue;
      }
      const message = e instanceof RpcError ? `${s.name} answered: ${e.message}` : plain(e);
      return finish(false, { content: [{ type: 'text', text: message }], isError: true }, message);
    }
  }
}

// ------------------------------------------------------------------------------------------------------------------- the /mcp endpoint
const sessions = new Map<string, { keyId: string; client: string; last: number }>();
const rpcError = (id: Msg['id'], code: number, message: string): Msg => ({ jsonrpc: '2.0', id: id ?? null, error: { code, message } });
async function readBody(req: IncomingMessage) {
  let size = 0; const chunks: Buffer[] = [];
  for await (const c of req) { size += c.length; if (size > 4 * 1024 * 1024) throw new GatewayError('Request exceeds 4 MiB', 413, 'request_too_large'); chunks.push(Buffer.from(c)); }
  try { return JSON.parse(Buffer.concat(chunks).toString() || 'null'); } catch { return undefined; }
}
const decodePath = (text: string) => { try { return decodeURIComponent(text); } catch { throw new GatewayError('That MCP address is not valid', 400); } };
export async function handleMcp(req: IncomingMessage, res: ServerResponse, p: string) {
  res.setHeader('access-control-allow-origin', '*'); res.setHeader('access-control-allow-headers', 'authorization, content-type, x-api-key, mcp-session-id, mcp-protocol-version, last-event-id'); res.setHeader('access-control-allow-methods', 'GET, POST, DELETE, OPTIONS'); res.setHeader('access-control-expose-headers', 'mcp-session-id');
  if (req.method === 'OPTIONS') { res.writeHead(204); res.end(); return; }
  const cfg = mcpConfig();
  if (!cfg.enabled) throw new GatewayError('The MCP hub is turned off. Turn it on in Polygate, on the MCP page.', 404, 'mcp_disabled');
  const scope = p === '/mcp' || p === '/mcp/' ? '' : decodePath(p.slice(5)).replace(/\/$/, '');
  let key: ApiKey;
  let admitted: AdmittedKey;
  try {
    // Capture the original identity before yielding. Rotation can mutate the same object.
    key = authenticate(req, false);
    admitted = admitKey(key)!;
    if (nativeEnabled && (await authorizeClient(req)) !== key) {
      throw new GatewayError('Client API key changed', 403, 'permission_error');
    }
  }
  catch (e: any) { logEvent('warn', 'mcp', `MCP client refused from ${clientIp(req)}: ${e.message}`); throw e; }
  if (scope && scope !== 'polygate' && !cfg.servers.some(s => s.name === scope)) throw new GatewayError(`No MCP server named "${scope}" on this hub`, 404, 'not_found');
  // No server-initiated stream: tools changes are picked up when the client lists them again.
  if (req.method === 'GET') { res.writeHead(405, { allow: 'POST, DELETE' }); res.end(); return; }
  if (req.method === 'DELETE') { sessions.delete(String(req.headers['mcp-session-id'] || '')); res.writeHead(204); res.end(); return; }
  if (req.method !== 'POST') { res.writeHead(405, { allow: 'POST, DELETE' }); res.end(); return; }
  const body = await readBody(req);
  if (body === undefined || body === null || typeof body !== 'object') return json(res, 400, rpcError(null, -32700, 'The body is not JSON'));
  if (Array.isArray(body) && (!body.length || body.length > 100)) return json(res, 400, rpcError(null, -32600, 'A batch must contain 1–100 requests'));
  const out: Msg[] = []; let sessionId = '';
  for (const m of (Array.isArray(body) ? body : [body]) as Msg[]) {
    if (!m || m.jsonrpc !== '2.0' || typeof m.method !== 'string') { if (m && m.id !== undefined) out.push(rpcError(m.id, -32600, 'Invalid request')); continue; }
    if (m.id === undefined || m.id === null) continue;   // a notification needs no answer
    try {
      checkAccess(key, admitted, 'client');
      if (m.method === 'initialize') {
        const asked = String(m.params?.protocolVersion || ''); const client = [m.params?.clientInfo?.name, m.params?.clientInfo?.version].filter(Boolean).join(' ') || 'An MCP client';
        sessionId = randomUUID(); sessions.set(sessionId, { keyId: key.id, client, last: Date.now() });
        if (sessions.size > 2000) for (const [id, x] of sessions) if (Date.now() - x.last > 86400000 || sessions.size > 2000) sessions.delete(id);
        logEvent('info', 'mcp', `${client} connected to ${scope ? `/mcp/${scope}` : 'the hub'} with key "${key.name}"`, { client: m.params?.clientInfo, key: key.name, ip: clientIp(req), protocol: asked });
        out.push({ jsonrpc: '2.0', id: m.id, result: { protocolVersion: PROTOCOLS.includes(asked) ? asked : PROTOCOLS[0], capabilities: { tools: { listChanged: false } }, serverInfo: { name: scope ? `polygate-${scope}` : 'polygate', title: scope ? `${scope} via Polygate` : 'Polygate MCP hub', version },
          instructions: scope ? undefined : 'Tools from the MCP servers connected to Polygate. Each name starts with its server, as in server__tool; polygate__ tools report on the gateway itself.' } });
      }
      else if (m.method === 'ping') out.push({ jsonrpc: '2.0', id: m.id, result: {} });
      else if (m.method === 'tools/list') out.push({ jsonrpc: '2.0', id: m.id, result: { tools: await hubTools(key, scope, admitted) } });
      else if (m.method === 'tools/call') {
        const name = String(m.params?.name || ''); if (!name) { out.push(rpcError(m.id, -32602, 'Tool name missing')); continue; }
        const s = sessions.get(String(req.headers['mcp-session-id'] || '')); if (s) s.last = Date.now();
        out.push({ jsonrpc: '2.0', id: m.id, result: await callTool(name, m.params?.arguments, key, scope, 'client', admitted) });
      }
      else out.push(rpcError(m.id, -32601, `Polygate does not offer ${m.method}`));
    } catch (e: any) { out.push(rpcError(m.id, e instanceof RpcError ? e.code : -32603, plain(e))); }
  }
  if (!out.length) { res.writeHead(202); res.end(); return; }
  res.writeHead(200, { 'content-type': 'application/json', 'cache-control': 'no-store', ...(sessionId ? { 'mcp-session-id': sessionId } : {}) });
  res.end(JSON.stringify(Array.isArray(body) ? out : out[0]));
}

// ------------------------------------------------------------------------------------------------------------------- management
// Local programs can be added or changed only where whoever does it could run them anyway: the Windows app on this computer,
// or the server's manager (sudo polygate mcp …), which signs in with the root-only admin token instead of the dashboard password.
export const canManageLocal = (req: IncomingMessage) => serverConfig().desktop || (req as any).polygateManager === true;
const NAME = /^[a-z][a-z0-9-]{0,23}$/;
export function slug(raw: string, taken: string[] = []) {
  let base = String(raw || 'server').toLowerCase().replace(/[^a-z0-9-]+/g, '-').replace(/^[^a-z]+/, '').replace(/-+/g, '-').replace(/-$/, '').slice(0, 24) || 'server';
  if (base === 'polygate') base = 'polygate-tools';
  let name = base; for (let i = 2; taken.includes(name); i++) name = `${base.slice(0, 24 - String(i).length - 1)}-${i}`;
  return name;
}
const strings = (v: unknown, max: number) => Array.isArray(v) ? v.map(x => String(x)).filter(x => x.length <= 4000).slice(0, max) : [];
// Header and environment values shown masked in the dashboard keep their saved value when sent back unchanged.
function secrets(input: unknown, saved: Record<string, string> | undefined, kind: 'header' | 'env') {
  if (!input || typeof input !== 'object') return undefined; const out: Record<string, string> = {};
  for (const [k, v] of Object.entries(input as Record<string, unknown>).slice(0, 50)) {
    const name = k.trim(); if (!name) continue;
    if (kind === 'header' ? !/^[A-Za-z0-9!#$%&'*+.^_`|~-]+$/.test(name) : !/^[A-Za-z_][A-Za-z0-9_]*$/.test(name)) throw new GatewayError(`"${name}" is not a valid ${kind === 'header' ? 'header' : 'variable'} name`, 400);
    const value = String(v ?? '');
    // A masked value stands for the saved secret of that same name; a renamed one has nothing saved, so it must be typed again instead of silently becoming empty.
    if (value === MASK && saved?.[name] === undefined) throw new GatewayError(`Enter the value of "${name}" again: it has no saved value under this name`, 400);
    out[name] = value === MASK ? saved![name] : value;
  }
  return Object.keys(out).length ? out : undefined;
}
// The keys an editor chose. A key deleted since the editor opened is refused, not dropped: dropping the only one would leave an empty list,
// which means every key, and turn a restriction into open access.
export function knownKeys(list: unknown[]) {
  const ids = list.map(String), stale = ids.filter(id => !settings.keys.some(k => k.id === id));
  if (stale.length) throw new GatewayError('A client key chosen here was deleted since this editor opened. Reopen it and choose the keys again.', 409, 'stale_keys');
  return ids;
}
export function cleanServer(input: any, saved: McpServer | undefined, local: boolean): McpServer {
  if (!input || typeof input !== 'object') throw new GatewayError('Server details are missing', 400);
  const cfg = mcpConfig(); const transport = (input.transport === undefined ? saved?.transport : input.transport) as McpServer['transport'];
  if (!['http', 'sse', 'stdio'].includes(transport)) throw new GatewayError('Choose how to connect: remote (HTTP), remote (SSE) or a local program', 400);
  if (saved && (saved.transport === 'stdio') !== (transport === 'stdio')) throw new GatewayError('Create a new server to change between a remote server and a local program', 400);
  const name = String(input.name ?? saved?.name ?? '').trim().toLowerCase();
  if (!NAME.test(name)) throw new GatewayError('Name: 1–24 lowercase letters, digits or dashes, starting with a letter. Tool names start with it.', 400);
  if (name === 'polygate') throw new GatewayError('The name "polygate" is used by Polygate\'s own tools', 400);
  if (cfg.servers.some(s => s.name === name && s.id !== saved?.id)) throw new GatewayError(`Another server is already named "${name}"`, 400);
  const keys = Array.isArray(input.keys) ? knownKeys(input.keys) : saved?.keys;
  const disabledTools = Array.isArray(input.disabledTools) ? strings(input.disabledTools, 500) : saved?.disabledTools;
  const timeoutSec = input.timeoutSec === undefined ? saved?.timeoutSec : Math.max(5, Math.min(600, Math.floor(Number(input.timeoutSec) || 60)));
  const base: McpServer = { id: saved?.id || randomUUID(), name, title: String(input.title ?? saved?.title ?? '').trim().slice(0, 80) || undefined, enabled: input.enabled === undefined ? saved?.enabled ?? true : !!input.enabled, transport, keys: keys?.length ? keys : undefined, disabledTools: disabledTools?.length ? disabledTools : undefined, timeoutSec, created: saved?.created || Date.now() };
  if (transport === 'stdio') {
    const command = String(input.command ?? saved?.command ?? '').trim(); const args = input.args === undefined ? saved?.args || [] : strings(input.args, 100);
    const env = input.env === undefined ? saved?.env : secrets(input.env, saved?.env, 'env'); const cwd = String(input.cwd ?? saved?.cwd ?? '').trim() || undefined;
    if (!command) throw new GatewayError('Enter the program to start, for example npx', 400);
    const changed = !saved || saved.command !== command || JSON.stringify(saved.args || []) !== JSON.stringify(args) || JSON.stringify(saved.env || {}) !== JSON.stringify(env || {}) || (saved.cwd || undefined) !== cwd;
    if (changed && !local) throw new GatewayError('Local programs can only be added or changed in the Windows app, or on the server with: sudo polygate mcp add-local', 403, 'local_mcp_not_allowed');
    return { ...base, command, args, env, cwd };
  }
  let url = String(input.url ?? saved?.url ?? '').trim(); if (saved?.url && url === maskUrl(saved.url)) url = saved.url;
  // An edited address that still has masked parts keeps those secrets only on the same server; on another one they must be typed again.
  if (saved?.url) {
    let u: URL | undefined, old: URL | undefined; try { u = new URL(url); old = new URL(saved.url); } catch { /* reported below */ }
    if (u && old) { for (const [k, v] of [...u.searchParams]) if (v === MASK) { const had = old.searchParams.get(k); if (had === null || u.origin !== old.origin) throw new GatewayError(`Enter the value of "${k}" in the address again`, 400); u.searchParams.set(k, had); } url = u.toString(); }
  }
  const inheritsHeaders = input.headers === undefined
    ? Object.keys(saved?.headers || {}).length > 0
    : !!input.headers && typeof input.headers === 'object' && Object.values(input.headers).includes(MASK);
  if (saved?.url && inheritsHeaders) { try { if (new URL(url).origin !== new URL(saved.url).origin) throw new GatewayError('You changed the server address. Enter its header values again so the saved ones are not sent to the new server.', 400); } catch (e) { if (e instanceof GatewayError) throw e; } }
  try { const u = new URL(url); if (!['http:', 'https:'].includes(u.protocol)) throw new Error(); } catch { throw new GatewayError('Enter the server\'s full address, starting with https://', 400); }
  const routeId = String(input.routeId ?? saved?.routeId ?? mcpDefaultRoute());
  if (!settings.routes.some(r => r.id === routeId)) throw new GatewayError('That route does not exist', 400);
  if (settings.routes.find(r => r.id === routeId)?.kind === 'relay') throw new GatewayError('Relays only forward OpenCode and Kilo traffic. Choose Direct, a proxy, the proxy pool or WARP.', 400);
  return { ...base, url, headers: input.headers === undefined ? saved?.headers : secrets(input.headers, saved?.headers, 'header'), routeId };
}
// Reads the MCP settings other tools use: Claude Desktop, Claude Code and Cursor ({"mcpServers": …}), VS Code ({"servers": …}) and OpenCode ({"mcp": …}).
export function parseImport(raw: unknown) {
  let data: any = raw; if (typeof raw === 'string') { try { data = JSON.parse(raw); } catch { throw new GatewayError('That is not valid JSON', 400); } }
  const table = data?.mcpServers || data?.servers || data?.mcp || (data && typeof data === 'object' && !Array.isArray(data) ? data : undefined);
  if (!table || typeof table !== 'object') throw new GatewayError('No servers found. Paste a block with "mcpServers", "servers" or "mcp".', 400);
  return Object.entries(table as Record<string, any>).filter(([, v]) => v && typeof v === 'object').map(([name, v]) => {
    const command = Array.isArray(v.command) ? v.command : v.command ? [v.command, ...(v.args || [])] : undefined;
    const remote = v.url || v.serverUrl || v.httpUrl;
    if (remote) return { name, transport: v.type === 'sse' || v.transport === 'sse' || /\/sse\/?(\?|$)/.test(remote) ? 'sse' : 'http', url: remote, headers: v.headers, enabled: v.enabled !== false && v.disabled !== true };
    if (command?.length) return { name, transport: 'stdio', command: String(command[0]), args: command.slice(1).map(String), env: v.env || v.environment, cwd: v.cwd, enabled: v.enabled !== false && v.disabled !== true };
    return { name, invalid: 'It has neither an address nor a command' };
  });
}
export function serverStatus(s: McpServer) {
  const l = live.get(s.id);
  return { ...maskMcp(s), status: { state: !mcpConfig().enabled || !s.enabled ? 'off' : l?.state || 'connecting', error: l?.error || undefined, serverInfo: l?.serverInfo, protocol: l?.protocol, connectedAt: l?.connectedAt, calls: l?.calls || 0, failures: l?.failures || 0, avgMs: l?.calls ? Math.round(l.totalMs / l.calls) : 0, lastCallAt: l?.lastCallAt,
    tools: (l?.tools || []).map(t => ({ name: t.name, hubName: hubName(s.name, t.name), title: t.title || t.annotations?.title, description: t.description, inputSchema: t.inputSchema, readOnly: t.annotations?.readOnlyHint, disabled: !!s.disabledTools?.includes(t.name) })) } };
}
export function mcpState(req: IncomingMessage) {
  const cfg = mcpConfig();
  return { enabled: cfg.enabled, builtin: cfg.builtin, builtinKeys: cfg.builtinKeys || [], canAddLocal: canManageLocal(req), mode: serverConfig().desktop ? 'desktop' : 'server',
    builtinTools: BUILTIN.map(t => ({ name: t.def.name, hubName: `polygate__${t.def.name}`, title: t.def.title, description: t.def.description, inputSchema: t.def.inputSchema, readOnly: t.def.annotations?.readOnlyHint })),
    servers: cfg.servers.map(serverStatus) };
}
// Connects to a server that is not saved yet (or saved with changes) and lists its tools, then disconnects.
export async function testServer(s: McpServer) {
  const started = Date.now(); const client = new McpClient(channelFor(s), () => {}, () => {});
  try { const wait = s.transport === 'stdio' ? 120000 : 30000; await client.connect(wait); const tools = await client.listTools(wait); return { ok: true, ms: Date.now() - started, serverInfo: client.info?.serverInfo, protocol: client.info?.protocolVersion, tools: tools.map(t => ({ name: t.name, description: t.description })) }; }
  catch (e) { return { ok: false, ms: Date.now() - started, error: plain(e) }; }
  finally { client.close(); }
}
export function saveServers(servers: McpServer[]) { mcpConfig().servers = servers; persist(); syncMcp(); }
// After a save the page shows how connecting went; a slow first start (npx downloading) keeps going in the background.
export async function settle(id: string, waitMs = 20000) {
  const pending = live.get(id)?.connecting; if (!pending) return;
  let timer: ReturnType<typeof setTimeout> | undefined;
  await Promise.race([pending.catch(() => {}), new Promise(r => { timer = setTimeout(r, waitMs); })]).finally(() => clearTimeout(timer));
}
export async function reconnect(id: string) { const s = mcpConfig().servers.find(x => x.id === id); if (!s) throw new GatewayError('No such server', 404); if (!s.enabled || !mcpConfig().enabled) throw new GatewayError('Switch the server and MCP hub on first', 400); const l = live.get(s.id); if (l) l.retryAt = 0; await connect(s).catch(() => {}); return serverStatus(s); }
