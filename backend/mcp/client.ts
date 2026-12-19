import {version} from '../version';
import {PROTOCOLS} from './protocol';
import {cancellable} from '../cancel';
import type {Channel} from './channels';
import {RpcError,type Msg,type McpTool} from './types';

export class McpClient {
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
