import {randomUUID} from 'node:crypto';
import type {McpServer} from '../types';
import {editor} from './editor';
import {settings,maskUrl,mcpBridge} from '../state';
import {GatewayError} from '../queue';
import {mcpConfig} from './connections';
import {mcpDefaultRoute} from './channels';

const MASK='••••••••';
export function slug(raw:string,taken:string[]=[]):string{
  return editor({kind:'slug',raw:String(raw||'server'),taken},mcpBridge);
}
const strings = (v: unknown, max: number) => Array.isArray(v) ? v.map(x => String(x)).filter(x => x.length <= 4000).slice(0, max) : [];
// Header and environment values shown masked in the dashboard keep their saved value when sent back unchanged.
function secrets(input: unknown, saved: Record<string, string> | undefined, kind: 'header' | 'env') {
  if(!input||typeof input!=='object')return undefined;
  const entries=Object.entries(input).slice(0,50).map(([k,v])=>[k.trim(),String(v??'')] as const).filter(([k])=>k);
  if(!entries.length)return undefined;
  const issue=editor({kind:'fields',header:kind==='header',rows:entries.map(([key,value])=>
    [key,value===MASK,!!saved&&Object.hasOwn(saved,key)&&typeof saved[key]==='string'])},mcpBridge);
  if(issue){
    const name=entries[issue[0]][0];
    if(issue[1]==='invalid')throw new GatewayError('"'+name+'" is not a valid '+(kind==='header'?'header':'variable')+' name',400);
    throw new GatewayError('Enter the value of "'+name+'" again: it has no saved value under this name',400);
  }
  return Object.fromEntries(entries.map(([name,value])=>[name,value===MASK?saved![name]:value]));
}
// The keys an editor chose. A key deleted since the editor opened is refused, not dropped: dropping the only one would leave an empty list,
// which means every key, and turn a restriction into open access.
export function knownKeys(list: unknown[]) {
  const ids=list.map(String);
  if(!editor({kind:'keys',selected:ids,known:settings.keys.map(k=>k.id)},mcpBridge)) throw new GatewayError('A client key chosen here was deleted since this editor opened. Reopen it and choose the keys again.', 409, 'stale_keys');
  return ids;
}
export function cleanServer(input: any, saved: McpServer | undefined, local: boolean): McpServer {
  if (!input || typeof input !== 'object') throw new GatewayError('Server details are missing', 400);
  const cfg = mcpConfig(); const transport = (input.transport === undefined ? saved?.transport : input.transport) as McpServer['transport'];
  const name=String(input.name??saved?.name??'').trim().toLowerCase();
  const issue=editor({kind:'server',name,transport:typeof transport==='string'?transport:'',
    previous:saved?.transport,taken:cfg.servers.filter(s=>s.id!==saved?.id).map(s=>s.name)},mcpBridge);
  if(issue==='transport') throw new GatewayError('Choose how to connect: remote (HTTP), remote (SSE) or a local program', 400);
  if(issue==='change') throw new GatewayError('Create a new server to change between a remote server and a local program', 400);
  if(issue==='name') throw new GatewayError('Name: 1–24 lowercase letters, digits or dashes, starting with a letter. Tool names start with it.', 400);
  if(issue==='reserved') throw new GatewayError('The name "polygate" is used by Polygate\'s own tools', 400);
  if(issue==='duplicate') throw new GatewayError(`Another server is already named "${name}"`, 400);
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
  const entries=Object.entries(table as Record<string,any>).filter(([,v])=>v&&typeof v==='object').map(([name,v])=>{
    const command=Array.isArray(v.command)?v.command:v.command?[v.command,...(Array.isArray(v.args)?v.args:[])]:[];
    const remote=v.url||v.serverUrl||v.httpUrl;
    return {name,v,remote,command};
  });
  const plan=editor({kind:'import',rows:entries.map(({v,remote,command})=>({
    remote:!!remote,command:!!command.length,enabled:v.enabled!==false,disabled:v.disabled===true,
    event:v.type==='sse'||v.transport==='sse'||/\/sse\/?(\?|$)/.test(remote),
  }))},mcpBridge);
  return entries.map(({name,v,remote,command},i)=>{
    const [transport,enabled]=plan[i];
    if(transport==='stdio'&&!Array.isArray(v.command)&&v.args!=null&&!Array.isArray(v.args))
      return {name,invalid:'Local program arguments must be an array'};
    if(transport==='http'||transport==='sse')return {name,transport,url:remote,headers:v.headers,enabled};
    if(transport==='stdio')return {name,transport,command:String(command[0]),args:command.slice(1).map(String),env:v.env||v.environment,cwd:v.cwd,enabled};
    return {name,invalid:'It has neither an address nor a command'};
  });
}
