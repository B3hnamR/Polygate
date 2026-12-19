import {randomUUID} from 'node:crypto';
import type {McpServer} from '../types';
import {settings,maskUrl} from '../state';
import {GatewayError} from '../queue';
import {mcpConfig} from './connections';
import {mcpDefaultRoute} from './channels';

const MASK='••••••••';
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
