import {McpClient} from './mcp/client';
import {channelFor,routeOf,plain,mcpDefaultRoute} from './mcp/channels';
import {RpcError,SessionExpired,type Msg,type McpTool} from './mcp/types';
export {mcpDefaultRoute,routeOf as __mcpRouteOf,type McpTool};
import {planBatch} from './mcp/batch';
import {initialize,sessionRegistry} from './mcp/protocol';
import {indexTools} from './mcp/names';
import {recentLogs} from './storage/usage-lookup';
import { randomUUID, createHash } from 'node:crypto';
import type { IncomingMessage, ServerResponse } from 'node:http';
import { mcpBridge, settings, persist, models, maskMcp, maskUrl } from './state';
import { testRoute } from './transport';
import { GatewayError } from './queue';
import { logEvent, queryEvents, type Level } from './logbook';
import { readiness, json } from './gateway';
import { authenticate, authorizeClient } from './keys';
import { nativeEnabled } from './native-pipe';
import { serverConfig, clientIp } from './auth';
import { version } from './version';
import type { AgentMcpSelection, ApiKey, McpServer, McpSettings } from './types';
import { detached } from './cancel';
// The MCP hub. Clients connect once to /mcp with a Polygate client API key and get the tools of every MCP server added on the MCP page,
// named "<server>__<tool>", plus Polygate's own tools (polygate__…). /mcp/<server> offers one server with its tools' own names.
// Remote servers are reached through a Polygate route (direct, a proxy, the proxy pool or WARP); local servers are programs started here.
// Local programs can only be added or changed from the Windows app or the server's own manager (sudo polygate mcp), never from a web
// dashboard: the dashboard password must not be enough to run commands on the server.


const MASK = '••••••••';
class AccessChanged extends RpcError { constructor(message: string) { super(message, -32602); } }
export const mcpConfig = (): McpSettings => (settings.mcp ||= { enabled: true, builtin: true, servers: [] });
const allowed = (key: ApiKey | undefined, keys?: string[]) => !key || !keys?.length || keys.includes(key.id);
// ------------------------------------------------------------------------------------------------------------------- the hub's servers
type Live = { state: 'off' | 'connecting' | 'ready' | 'error'; error: string; tools: McpTool[]; client?: McpClient; connecting?: Promise<void>; opening?: McpClient; gen?: number; refresh?: number; signature: string; serverInfo?: { name?: string; version?: string }; protocol?: string; connectedAt?: number; retryAt: number; calls: number; failures: number; totalMs: number; lastCallAt?: number };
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
function hubMap() {
  return indexTools(mcpConfig().servers,s=>live.get(s.id)?.tools||[],mcpBridge);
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
  const named = scope ? undefined : hubMap();
  for (const s of cfg.servers) {
    if (!servers.includes(s) || !s.enabled || (scope && s.name !== scope) || !allowed(key, s.keys)) continue;
    const l = live.get(s.id); if (l?.state !== 'ready' || !l.client || l.client.closed || l.signature !== signature(s)) continue;
    for (const t of l.tools) if (!s.disabledTools?.includes(t.name) && agentToolAllowed(key, s, t)) out.push({ ...t, name: scope ? t.name : named!.nameOf(s, t) });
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
  else { const hit = hubMap().byName.get(name); if (hit) { server = hit.server; tool = hit.tool; } else for (const s of cfg.servers) if (name.startsWith(s.name + '__')) { server = s; tool = name.slice(s.name.length + 2); } }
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
const session = sessionRegistry(mcpBridge);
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
  if (req.method === 'DELETE') { session('close',key.id,String(req.headers['mcp-session-id'] || '')); res.writeHead(204); res.end(); return; }
  if (req.method !== 'POST') { res.writeHead(405, { allow: 'POST, DELETE' }); res.end(); return; }
  const body = await readBody(req);
  const plan=planBatch(body,mcpBridge);
  if('error' in plan)return json(res,400,rpcError(null,plan.error,
    plan.error===-32700?'The body is not JSON':'A batch must contain 1–100 requests'));
  const out: Msg[] = []; let sessionId = '';
  const items=(Array.isArray(body)?body:[body]) as Msg[];
  for(const [index,action] of plan.actions.entries()){
    if(action==='skip')continue;
    const m=items[index];
    if(action==='invalid'){out.push(rpcError(m.id,-32600,'Invalid request'));continue;}
    try {
      checkAccess(key, admitted, 'client');
      if (action === 'initialize') {
        const asked = String(m.params?.protocolVersion || ''); const client = [m.params?.clientInfo?.name, m.params?.clientInfo?.version].filter(Boolean).join(' ') || 'An MCP client';
        const result=initialize(asked,scope,version,mcpBridge);
        sessionId=session('open',key.id)!;
        logEvent('info', 'mcp', `${client} connected to ${scope ? `/mcp/${scope}` : 'the hub'} with key "${key.name}"`, { client: m.params?.clientInfo, key: key.name, ip: clientIp(req), protocol: asked });
        out.push({jsonrpc:'2.0',id:m.id,result});
      }
      else if (action === 'ping') out.push({ jsonrpc: '2.0', id: m.id, result: {} });
      else if (action === 'tools/list') out.push({ jsonrpc: '2.0', id: m.id, result: { tools: await hubTools(key, scope, admitted) } });
      else if (action === 'tools/call') {
        const name = String(m.params?.name || ''); if (!name) { out.push(rpcError(m.id, -32602, 'Tool name missing')); continue; }
        if(req.headers['mcp-session-id'])session('touch',key.id,String(req.headers['mcp-session-id']));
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
export function serverStatus(s: McpServer, names = hubMap()) {
  const l = live.get(s.id);
  return { ...maskMcp(s), status: { state: !mcpConfig().enabled || !s.enabled ? 'off' : l?.state || 'connecting', error: l?.error || undefined, serverInfo: l?.serverInfo, protocol: l?.protocol, connectedAt: l?.connectedAt, calls: l?.calls || 0, failures: l?.failures || 0, avgMs: l?.calls ? Math.round(l.totalMs / l.calls) : 0, lastCallAt: l?.lastCallAt,
    tools: (l?.tools || []).map(t => ({ name: t.name, hubName: names.nameOf(s, t), title: t.title || t.annotations?.title, description: t.description, inputSchema: t.inputSchema, readOnly: t.annotations?.readOnlyHint, disabled: !!s.disabledTools?.includes(t.name) })) } };
}
export function mcpState(req: IncomingMessage) {
  const cfg = mcpConfig();
  const names = hubMap();
  return { enabled: cfg.enabled, builtin: cfg.builtin, builtinKeys: cfg.builtinKeys || [], canAddLocal: canManageLocal(req), mode: serverConfig().desktop ? 'desktop' : 'server',
    builtinTools: BUILTIN.map(t => ({ name: t.def.name, hubName: `polygate__${t.def.name}`, title: t.def.title, description: t.def.description, inputSchema: t.def.inputSchema, readOnly: t.def.annotations?.readOnlyHint })),
    servers: cfg.servers.map(s=>serverStatus(s,names)) };
}
// Connects to a server that is not saved yet (or saved with changes) and lists its tools, then disconnects.
export async function testServer(s: McpServer) {
  const started = Date.now(); const client = new McpClient(channelFor(s), () => {}, () => {},mcpBridge);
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
