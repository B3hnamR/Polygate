import {openStream} from './stream';
import {mcpRoute} from './route';
import {readEvents} from './events';
import {spawn,spawnSync,type ChildProcess} from 'node:child_process';
import path from 'node:path';
import {StringDecoder} from 'node:string_decoder';
import {settings,redactError,mcpBridge,mcpStream} from '../state';
import {networkFetch} from '../transport';
import {logEvent} from '../logbook';
import type {McpServer} from '../types';
import {SessionExpired,type Msg} from './types';

// The route for a remote server: its own, else Direct. Relays only forward OpenCode and Kilo, so they cannot carry MCP traffic.
// Direct unless the user switched it off; then the selected route, or the first other one that can carry MCP traffic.
export const mcpDefaultRoute = () => mcpRoute(settings.routes, settings.routeId, '', mcpBridge);
// A server sent through a route the user chose stays on it: switched off or removed, its requests are refused (the card says why) instead
// of leaving another way. Direct, the default, follows mcpDefaultRoute when it is switched off.
export const routeOf = (s: McpServer) => mcpRoute(settings.routes, settings.routeId, s.routeId || '', mcpBridge);
export const plain = (e: any) => redactError(String(e?.message || e)).replace(/^Error: /, '');


const readSse=(body:ReadableStream<Uint8Array>,onEvent:Parameters<typeof readEvents>[1])=>readEvents(body,onEvent,mcpBridge,mcpStream);
export interface Channel { open(): Promise<void>; send(m: Msg, signal?: AbortSignal): Promise<void>; close(): void; onMessage?: (m: Msg) => void; onClose?: (why: string) => void; protocolVersion?: string }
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
  private lines?:ReturnType<typeof openStream<'stdio'>>;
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
      if(this.proc!==proc)return;
      if(mcpStream){
        try{
          this.lines??=openStream('stdio',mcpStream);
          for(const line of this.lines.feed(chunk)){
            try{each(JSON.parse(line),x=>this.onMessage?.(x));}catch{this.noisy(line);}
          }
        }catch{this.onClose?.('Unable to decode MCP server output');}
        return;
      }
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
    this.lines?.close();this.lines=undefined;
    const p = this.proc; this.proc = undefined; if (!p || p.exitCode !== null || !p.pid) return;
    if (process.platform === 'win32') { const r = spawnSync(path.join(process.env.SystemRoot || 'C:\\Windows', 'System32', 'taskkill.exe'), ['/pid', String(p.pid), '/T', '/F'], { windowsHide: true, stdio: 'ignore', timeout: 5000 }); if (r.error || r.status) p.kill(); }
    else { try { process.kill(-p.pid, 'SIGTERM'); } catch { p.kill(); } }
  }
}
export const channelFor = (s: McpServer): Channel => s.transport === 'stdio' ? new StdioChannel(s) : s.transport === 'sse' ? new SseChannel(s) : new HttpChannel(s);
