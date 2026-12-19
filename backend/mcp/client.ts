import {version} from '../version';
import {control} from './control';
import type {ProviderBridge} from '../providers/native-transform';
import {cancellable} from '../cancel';
import type {Channel} from './channels';
import {RpcError,type Msg,type McpTool} from './types';

export class McpClient {
  private pending = new Map<string | number, { resolve: (v: any) => void; reject: (e: Error) => void; timer: ReturnType<typeof setTimeout> }>();
  private next = 1; info: any; closed = false;
  constructor(public channel: Channel, onToolsChanged: () => void, onClosed: (why: string) => void, private bridge?:ProviderBridge) {
    channel.onMessage = m => {
      if(this.closed||(m.method!=null&&typeof m.method!=='string'))return;
      const decision=control({kind:'incoming',method:typeof m.method==='string'?m.method:'',
        identified:m.id!=null},bridge);
      if (decision.action==='settle' && m.id!=null) {
        const p = this.pending.get(m.id); if (!p) return; this.pending.delete(m.id); clearTimeout(p.timer);
        if (m.error) p.reject(new RpcError(m.error.message || 'The server reported an error', m.error.code)); else p.resolve(m.result); return;
      }
      // Requests from the server: Polygate answers pings and has no folders (roots) to offer; sampling and questions are not supported.
      if (decision.action==='reply') {
        const reply:Msg={jsonrpc:'2.0',id:m.id,...(decision.error?{error:decision.error}:{result:decision.result})};
        channel.send(reply).catch(() => {}); return;
      }
      if (decision.action==='refresh') onToolsChanged();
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
        void Promise.resolve().then(()=>this.channel.send(control({kind:'cancel',id},this.bridge))).catch(()=>{});
      }, timeoutMs);
      this.pending.set(id, { resolve, reject, timer });
      this.channel.send({ jsonrpc: '2.0', id, method, params }, cancellable(timeoutMs)).catch(e => { const p = this.pending.get(id); if (!p) return; this.pending.delete(id); clearTimeout(timer); reject(e); });
    });
  }
  async connect(timeoutMs: number) {
    const opened = this.channel.open(); let timer: ReturnType<typeof setTimeout> | undefined;
    await Promise.race([opened, new Promise((_, reject) => { timer = setTimeout(() => reject(new Error(`Not ready within ${Math.round(timeoutMs / 1000)} s`)), timeoutMs); })]).finally(() => clearTimeout(timer));
    if (this.closed) throw new Error('Disconnected');
    this.info=await this.request('initialize',control({kind:'start',version},this.bridge),timeoutMs);
    if(this.closed)throw Error('Disconnected');
    const protocol=this.info?.protocolVersion;
    const ready=control({kind:'ready',protocol:typeof protocol==='string'?protocol:''},this.bridge);
    this.channel.protocolVersion=ready.protocol;
    await this.channel.send(ready.message).catch(()=>{});
    if(this.closed)throw Error('Disconnected');
  }
  async listTools(timeoutMs: number) {
    const tools: McpTool[] = []; let cursor: string | undefined;
    const seen=new Set<string>();
    for(let page=1;page<=20;page++){
      const r=await this.request('tools/list',cursor?{cursor}:{},timeoutMs);
      if(this.closed)throw Error('Disconnected');
      for(const tool of r?.tools||[])if(tool&&typeof tool.name==='string')tools.push(tool);
      cursor=r?.nextCursor;
      if(cursor!=null&&typeof cursor!=='string')throw Error('Invalid MCP tools cursor');
      const action=control({kind:'page',page,more:!!cursor,repeated:!!cursor&&seen.has(cursor)},this.bridge);
      if(action==='cycle')throw Error('The MCP server repeated a tools cursor');
      if(action!=='next'||!cursor)break;
      seen.add(cursor);
    }
    return tools;
  }
  close() { this.closed = true; this.failAll(new Error('Disconnected')); this.channel.close(); }
}
