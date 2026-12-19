import {version} from '../version';
import {control} from './control';
import type {ProviderBridge} from '../providers/native-transform';
import {Requests} from './requests';
import type {Channel} from './channels';
import type {Msg,McpTool} from './types';

export class McpClient {
  private requests:Requests;
  info: any; closed = false;
  constructor(public channel: Channel, onToolsChanged: () => void, onClosed: (why: string) => void, private bridge?:ProviderBridge) {
    this.requests=new Requests(channel,bridge);
    channel.onMessage = m => {
      if(this.closed||(m.method!=null&&typeof m.method!=='string'))return;
      const decision=control({kind:'incoming',method:typeof m.method==='string'?m.method:'',
        identified:m.id!=null},bridge);
      if (decision.action==='settle' && m.id!=null) {
        this.requests.receive(m); return;
      }
      // Requests from the server: Polygate answers pings and has no folders (roots) to offer; sampling and questions are not supported.
      if (decision.action==='reply') {
        const reply:Msg={jsonrpc:'2.0',id:m.id,...(decision.error?{error:decision.error}:{result:decision.result})};
        channel.send(reply).catch(() => {}); return;
      }
      if (decision.action==='refresh') onToolsChanged();
    };
    channel.onClose = why => { const wasClosed = this.closed; this.closed = true; this.requests.close(new Error(why)); if (!wasClosed) { channel.close(); onClosed(why); } };
  }
  request(method:string,params:any,timeoutMs:number){
    return this.requests.send(method,params,timeoutMs);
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
  close() { this.closed = true; this.requests.close(new Error('Disconnected')); this.channel.close(); }
}
