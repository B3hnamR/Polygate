import {lifecycle,type Snapshot} from './lifecycle';
import {McpClient} from './client';
import {channelFor,routeOf,plain} from './channels';
import {RpcError,type McpTool} from './types';
import {mcpBridge,settings} from '../state';
import {logEvent} from '../logbook';
import {detached} from '../cancel';
import type {McpServer,McpSettings} from '../types';

export class AccessChanged extends RpcError { constructor(message: string) { super(message, -32602); } }
export const mcpConfig = (): McpSettings => (settings.mcp ||= { enabled: true, builtin: true, servers: [] });

export type Live = {
  state: 'off' | 'connecting' | 'ready' | 'error'; error: string; tools: McpTool[]; client?: McpClient; connecting?: Promise<void>; opening?: McpClient; gen?: number; refresh?: number; signature: string; serverInfo?: { name?: string; version?: string }; protocol?: string; connectedAt?: number; retryAt: number; calls: number; failures: number; totalMs: number; lastCallAt?: number };
export const live = new Map<string, Live>();
// Cancels a connection that is still being made: it is closed now (a local program stops), and whatever it reports when it ends is dropped.
function cancelConnecting(l: Live) { l.gen = (l.gen || 0) + 1; l.opening?.close(); l.opening = undefined; l.connecting = undefined; }
export const signature = (s: McpServer) => JSON.stringify([s.transport, s.url, s.headers, s.command, s.args, s.env, s.cwd, routeOf(s)]);
const blank = (s: McpServer, state: Live['state'] = 'off'): Live => ({ state, error: '', tools: [], signature: signature(s), retryAt: 0, calls: 0, failures: 0, totalMs: 0 });
export const timeoutOf = (s: McpServer) => Math.max(5, Math.min(600, s.timeoutSec || 60)) * 1000;
function decide(s:McpServer,entry:Live|undefined,intent:Snapshot['intent']){
  const enabled=s.enabled&&mcpConfig().enabled;
  return lifecycle({intent,state:entry?.state??'off',enabled,
    same:!!entry&&enabled&&entry.signature===signature(s),
    opening:!!entry?.connecting,connected:!!entry?.client&&!entry.client.closed,
    cooling:!!entry&&entry.retryAt>Date.now()},mcpBridge);
}

export function connect(s: McpServer): Promise<void> {
  let l = live.get(s.id); if (!l) { l = blank(s); live.set(s.id, l); }
  const sig = signature(s);
  // A connection still being made for the same settings is shared. One made for older settings is replaced: it keeps running but its result is dropped.
  const decision=decide(s,l,'reconnect');
  if(decision==='disable')return Promise.reject(new Error(s.name+' is switched off'));
  if(decision==='join'&&l.connecting)return l.connecting;
  const entry = l; const gen = entry.gen = (entry.gen || 0) + 1;
  entry.opening?.close(); entry.client?.close(); entry.client = undefined; entry.state = 'connecting'; entry.error = ''; entry.signature = sig;
  const started = Date.now();
  entry.connecting = detached(() => (async () => {
    const client = new McpClient(channelFor(s), () => { void refreshTools(s.id,client).catch(() => {}); }, why => {
      if (entry.client !== client) return; entry.client = undefined; entry.state = 'error'; entry.error = why; entry.retryAt = Date.now() + 15000;
      logEvent('warn', 'mcp', `${s.name} disconnected: ${why}`, { server: s.name });
    },mcpBridge);
    entry.opening = client;
    try {
      // npx and uvx may download the server the first time, so local programs get longer to start.
      const wait = s.transport === 'stdio' ? 120000 : 30000;
      await client.connect(wait); const tools = await client.listTools(wait);
      if (live.get(s.id) !== entry || entry.gen !== gen) { client.close(); return entry.gen !== gen ? entry.connecting : undefined; }
      if(client.closed)throw Error('Disconnected');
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
async function refreshTools(id: string, client: McpClient) {
  const server=mcpConfig().servers.find(s=>s.id===id);
  const entry=live.get(id);
  if(!server?.enabled||!mcpConfig().enabled||entry?.client!==client||client.closed)return;
  const revision=entry.refresh=(entry.refresh??0)+1;
  const tools=await client.listTools(timeoutOf(server));
  const current=mcpConfig().servers.find(s=>s.id===id);
  if(live.get(id)!==entry||entry.client!==client||client.closed||entry.refresh!==revision
      ||!current?.enabled||!mcpConfig().enabled||entry.signature!==signature(current))return;
  entry.tools=tools;
  logEvent('info','mcp',current.name+' now offers '+tools.length+' tool(s)',{server:current.name});
}
// Ready to use, connecting first when needed. A server that just failed is not retried for 30 seconds, so a dead one does not slow every client.
export async function ready(s: McpServer, waitMs: number) {
  const l=live.get(s.id);
  const action=decide(s,l,'acquire');
  if(action==='disable')throw Error(s.name+' is switched off');
  if(action==='reuse'&&l)return l;
  if(action==='defer')throw Error(l?.error||s.name+' is not connected');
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
    const action=decide(s,l,'sync');
    if (action==='disable') { if (l) { cancelConnecting(l); l.client?.close(); l.client = undefined; l.state = 'off'; l.error = ''; } else live.set(s.id, blank(s)); continue; }
    if (action==='connect') { if (!l) live.set(s.id, blank(s, 'connecting')); connect(s).catch(() => {}); }
  }
}
export function stopMcp() { for (const l of live.values()) { cancelConnecting(l); l.client?.close(); l.client = undefined; } live.clear(); }
