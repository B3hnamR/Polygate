import {projectBuiltin} from './builtin-policy';
import {models,settings,mcpBridge} from '../state';
import {testRoute} from '../transport';
import {queryEvents,type Level} from '../logbook';
import {readiness} from '../gateway';
import {version} from '../version';
import {recentLogs} from '../storage/usage-lookup';
import {live,mcpConfig} from './connections';
import type {McpTool} from './types';

export const asResult = (data: unknown) => ({ content: [{ type: 'text', text: JSON.stringify(data, null, 2) }], structuredContent: data && typeof data === 'object' && !Array.isArray(data) ? data : { items: data } });
const numeric=(v:unknown)=>Math.max(-Number.MAX_SAFE_INTEGER,Math.min(Number.MAX_SAFE_INTEGER,Number(v)||0));
function status(){
  const stats=projectBuiltin({kind:'status',now:Date.now(),
    models:[...models.values()].map(m=>[m.state,m.cooldownUntil||0]),
    routes:settings.routes.map(r=>[!!r.enabled,r.cooldownUntil||0]),
    servers:[...live.values()].map(l=>l.state)},mcpBridge);
  const {models:usable,routes:open,...state}=readiness();
  return {version,...state,usableModels:usable,usableRoutes:open,uptimeSeconds:Math.round(process.uptime()),
    models:stats.models,routes:{enabled:stats.enabled,paused:stats.paused,default:settings.routeId},
    mcpServers:{ready:stats.ready,total:mcpConfig().servers.length}};
}
function ranked(a:any){
  const all=[...models.values()];
  const indices:number[]=projectBuiltin({kind:'models',
    rows:all.map(m=>[m.providerId,m.state,m.priority||0,m.score||0]),
    enabled:settings.providers.filter(p=>p.enabled).map(p=>p.id),state:a.state?String(a.state):null,
    provider:a.provider?String(a.provider):null,limit:numeric(a.limit)},mcpBridge);
  return indices.map(i=>all[i]);
}
async function logRows(levels: Level[] | undefined, a: any){
  const filter={ levels, sources: a.source ? [String(a.source).toLowerCase()] : undefined, q: a.search ? String(a.search).slice(0, 200) : undefined, ...projectBuiltin({kind:'logs',now:Date.now(),minutes:numeric(a.minutes),limit:numeric(a.limit)},mcpBridge) };
  const rows=await recentLogs(filter,()=>queryEvents(filter).entries);
  return rows.map(e => ({ time: new Date(e.time).toISOString(), level: e.level, source: e.source, message: e.message, ...(e.detail ? { detail: e.detail } : {}) }));
}
const object = (properties: Record<string, unknown> = {}, required?: string[]) => ({ type: 'object', properties, ...(required ? { required } : {}) });
export const BUILTIN: { def: McpTool; run: (a: any) => Promise<unknown> | unknown }[] = [
  { def: { name: 'gateway_status', title: 'Gateway status', description: 'Polygate at a glance: version, whether it can serve a request right now, the queue, and how many models, routes and MCP servers are usable.', inputSchema: object(), annotations: { readOnlyHint: true } },
    run: status },
  { def: { name: 'list_models', title: 'List models', description: 'The models Polygate knows, best first, with their health. Filter by state or provider.', inputSchema: object({ state: { type: 'string', enum: ['available', 'cooldown', 'unchecked', 'unavailable'], description: 'Only models in this state' }, provider: { type: 'string', description: 'Only this provider, for example opencode or kilo' }, limit: { type: 'integer', minimum: 1, maximum: 500, description: 'At most this many (default 100)' } }), annotations: { readOnlyHint: true } },
    run: a => ranked(a)
      .map(m => ({ id: m.id, provider: m.providerId, state: m.state, latencyMs: m.latency || undefined, restingUntil: m.cooldownUntil > Date.now() ? new Date(m.cooldownUntil).toISOString() : undefined, context: m.context || undefined, tools: m.tools, reasoning: m.reasoning, error: m.error || undefined })) },
  { def: { name: 'list_routes', title: 'List network routes', description: 'The network routes requests can take (direct, proxies, proxy pool, WARP, relays) and their health.', inputSchema: object(), annotations: { readOnlyHint: true } },
    run: () => settings.routes.map(r => ({ id: r.id, name: r.name, kind: r.kind, enabled: r.enabled, default: r.id === settings.routeId, status: r.status || undefined, latencyMs: r.latency || undefined, pausedUntil: (r.cooldownUntil || 0) > Date.now() ? new Date(r.cooldownUntil!).toISOString() : undefined })) },
  { def: { name: 'test_route', title: 'Test a route', description: 'Sends a real test request through one network route and reports whether it reached the provider and how fast.', inputSchema: object({ route: { type: 'string', description: 'Route id or name, as list_routes shows' }, provider: { type: 'string', description: 'Provider to test against (default: the first that route serves)' } }, ['route']), annotations: { readOnlyHint: false, openWorldHint: true } },
    run: async a => { const i=projectBuiltin({kind:'route',rows:settings.routes.map(r=>[r.id,r.name]),selected:String(a.route||'')},mcpBridge); const r=i===null?undefined:settings.routes[i]; if (!r) throw new Error('No route with that id or name. Call list_routes to see them.'); return { route: r.name, ...(await testRoute(r.id, a.provider ? String(a.provider) : undefined)) }; } },
  { def: { name: 'recent_errors', title: 'Recent errors', description: 'Warnings and errors from the Polygate log, newest first: refused requests, models resting, routes failing, MCP servers disconnecting.', inputSchema: object({ minutes: { type: 'integer', minimum: 1, maximum: 10080, description: 'How far back (default 60)' }, source: { type: 'string', description: 'Only this part, for example requests, models, routes, warp, mcp' }, limit: { type: 'integer', minimum: 1, maximum: 100 } }), annotations: { readOnlyHint: true } },
    run: a => logRows(['warn', 'error'], a) },
  { def: { name: 'read_logs', title: 'Read the log', description: 'Searches the Polygate log (the same entries as the Logs page).', inputSchema: object({ search: { type: 'string', description: 'Text to look for' }, level: { type: 'string', enum: ['info', 'warn', 'error'] }, source: { type: 'string' }, minutes: { type: 'integer', minimum: 1, maximum: 10080, description: 'How far back (default 60)' }, limit: { type: 'integer', minimum: 1, maximum: 100 } }), annotations: { readOnlyHint: true } },
    run: a => logRows(a.level ? [a.level] : undefined, a) },
  { def: { name: 'list_mcp_servers', title: 'List MCP servers', description: 'The MCP servers this hub connects to, whether each is connected, and its tools.', inputSchema: object(), annotations: { readOnlyHint: true } },
    run: () => mcpConfig().servers.map(s => { const l = live.get(s.id); return { name: s.name, transport: s.transport, enabled: s.enabled, state: l?.state || 'off', error: l?.error || undefined, tools: (l?.tools || []).filter(t => !s.disabledTools?.includes(t.name)).map(t => t.name) }; }) },
];
