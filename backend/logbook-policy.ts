import { transform, type ProviderBridge } from './providers/native-transform';
import type { Level, LogQuery } from './logbook';

const LEVELS: Level[] = ['info', 'warn', 'error'];
const ATTEMPT_SUFFIX =
  / (saved|removed|started|changed|created|deleted|requested|tested|checked|imported|attached|refreshed|cleared|sent|deployed|disconnected|stopped|turned off|switched on or off)$/;
const CONSOLE_TAG = /^\[([a-z][\w -]{0,30})\]\s*/i;
const CONSOLE_ALIASES: Record<string, string> = {
  'opencode-free-bridge': 'providers',
  catalog: 'models',
  state: 'gateway',
};
const ACTIONS: Record<string, [string, string]> = {
  '/admin/settings': ['settings', 'Gateway settings saved'],
  '/admin/chains/save': ['chains', 'Model chain saved'],
  '/admin/chains/delete': ['chains', 'Model chain deleted'],
  '/admin/password': ['auth', 'Dashboard password changed'],
  '/admin/signout-all': ['auth', 'Sign-out on every device'],
  '/admin/shutdown': ['gateway', 'Shutdown requested'],
  '/admin/identity/refresh': ['providers', 'OpenCode identity refreshed'],
  '/admin/discover': ['models', 'Model catalog refreshed'],
  '/admin/probe': ['models', 'Model availability checked'],
  '/admin/probe/provider': ['models', 'Provider model check started or stopped'],
  '/admin/model': ['models', 'Model settings changed'],
  '/admin/providers': ['providers', 'Provider saved'],
  '/admin/providers/delete': ['providers', 'Provider removed'],
  '/admin/routes': ['routes', 'Route saved'],
  '/admin/routes/delete': ['routes', 'Route removed'],
  '/admin/routes/toggle': ['routes', 'Route switched on or off'],
  '/admin/relays/deploy': ['relays', 'Relay deployed'],
  '/admin/relays/inspect': ['relays', 'Relay checked'],
  '/admin/agent/engine/install': ['agent', 'Agent engine install started'],
  '/admin/agent/engine/start': ['agent', 'Agent engine start requested'],
  '/admin/agent/engine/stop': ['agent', 'Agent engine stop requested'],
  '/admin/agent/session/create': ['agent', 'Agent session started'],
  '/admin/agent/session/prompt': ['agent', 'Message sent to the agent'],
  '/admin/agent/session/approve': ['agent', 'Agent request answered'],
  '/admin/agent/session/cancel': ['agent', 'Agent turn cancelled'],
  '/admin/agent/session/mode': ['agent', 'Agent mode changed'],
  '/admin/keys': ['keys', 'Client API key created'],
  '/admin/keys/update': ['keys', 'Client API key changed'],
  '/admin/keys/delete': ['keys', 'Client API key deleted'],
  '/admin/pool/settings': ['proxies', 'Proxy pool settings saved'],
  '/admin/pool/test': ['proxies', 'Proxy pool test started'],
  '/admin/pool/stop': ['proxies', 'Proxy pool test stopped'],
  '/admin/pool/find': ['proxies', 'Proxy search started'],
  '/admin/pool/role': ['proxies', 'Proxy role changed'],
  '/admin/proxies/scan': ['proxies', 'Proxy scan started'],
  '/admin/proxies/import': ['proxies', 'Proxies imported'],
  '/admin/proxies/remove': ['proxies', 'Proxies removed'],
  '/admin/proxies/stop': ['proxies', 'Proxy scan stopped'],
  '/admin/proxies/sources': ['proxies', 'Proxy list links saved'],
  '/admin/proxy/attach': ['proxies', 'Proxy attached to a route'],
  '/admin/warp/connect': ['warp', 'WARP connection requested'],
  '/admin/warp/disconnect': ['warp', 'WARP disconnected'],
  '/admin/warp/install': ['warp', 'WARP install started'],
  '/admin/warp/rotate': ['warp', 'New WARP identity requested'],
  '/admin/warp/settings': ['warp', 'WARP settings saved'],
  '/admin/https/apply': ['https', 'HTTPS setup started'],
  '/admin/https/disable': ['https', 'HTTPS turned off'],
  '/admin/https/renew': ['https', 'HTTPS certificate renewal requested'],
  '/admin/notify/settings': ['notify', 'Notification settings saved'],
  '/admin/notify/test': ['notify', 'Test notification sent'],
  '/admin/notifications/clear': ['notify', 'Notifications cleared'],
  '/admin/mcp/settings': ['mcp', 'MCP hub settings saved'],
  '/admin/mcp/servers': ['mcp', 'MCP server saved'],
  '/admin/mcp/servers/delete': ['mcp', 'MCP server removed'],
  '/admin/mcp/servers/toggle': ['mcp', 'MCP server switched on or off'],
  '/admin/mcp/servers/tools': ['mcp', 'MCP tool choice saved'],
  '/admin/mcp/servers/reconnect': ['mcp', 'MCP server reconnected'],
  '/admin/mcp/import': ['mcp', 'MCP servers imported'],
  '/admin/deepai/settings': ['providers', 'DeepAI settings saved'],
  '/admin/deepai/login/start': ['providers', 'DeepAI sign-in started'],
  '/admin/deepai/login/cancel': ['providers', 'DeepAI sign-in cancelled'],
  '/admin/deepai/login/callback': ['providers', 'DeepAI sign-in completed'],
  '/admin/deepai/import-app': ['providers', 'DeepAI desktop credentials imported'],
  '/admin/deepai/add': ['providers', 'DeepAI account added'],
  '/admin/deepai/remove': ['providers', 'DeepAI account removed'],
  '/admin/deepai/account': ['providers', 'DeepAI account updated'],
  '/admin/deepai/probe': ['providers', 'DeepAI account quota checked'],
  '/admin/deepai/probe-all': ['providers', 'DeepAI accounts checked'],
  '/admin/deepai/detect-lane': ['providers', 'DeepAI lane checked'],
  '/admin/logs/clear': ['requests', 'Request activity cleared'],
  '/admin/events/clear': ['logs', 'Logs cleared'],
  '/admin/updates/check': ['updates', 'Update check'],
};

function isPlainObject(v: unknown): v is Record<string, any> {
  return !!v && typeof v === 'object' && !Array.isArray(v);
}

function callLogbook(request: object, bridge?: ProviderBridge) {
  if (!bridge) return null;
  const invalid = () => Error('Invalid native logbook policy result.');
  return { result: transform(request, bridge, invalid), invalid };
}

export function adminActionPolicy(
  path: string,
  bridge?: ProviderBridge,
): [string, string, string] | undefined {
  const native = callLogbook({ op: 'admin_action', path }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.found !== 'boolean') {
      throw native.invalid();
    }
    if (!native.result.found) return undefined;
    if (
      typeof native.result.source !== 'string' ||
      typeof native.result.action !== 'string' ||
      typeof native.result.attempted !== 'string'
    ) {
      throw native.invalid();
    }
    return [native.result.source, native.result.action, native.result.attempted];
  }
  const a = ACTIONS[path];
  if (!a) return undefined;
  const attempted = a[1].replace(ATTEMPT_SUFFIX, '');
  return [a[0], a[1], attempted === a[1] ? a[1] : attempted];
}

export function parseConsoleLinePolicy(
  line: string,
  bridge?: ProviderBridge,
): { skip: boolean; source: string; message: string } {
  const native = callLogbook({ op: 'parse_console_line', line }, bridge);
  if (native) {
    if (
      !isPlainObject(native.result) ||
      typeof native.result.skip !== 'boolean' ||
      typeof native.result.source !== 'string' ||
      typeof native.result.message !== 'string'
    ) {
      throw native.invalid();
    }
    return {
      skip: native.result.skip,
      source: native.result.source,
      message: native.result.message,
    };
  }
  if (line.startsWith('{')) return { skip: true, source: '', message: '' };
  const tag = CONSOLE_TAG.exec(line);
  if (!tag) return { skip: false, source: 'gateway', message: line };
  return {
    skip: false,
    source: CONSOLE_ALIASES[tag[1].toLowerCase()] || tag[1],
    message: line.slice(tag[0].length),
  };
}

export function parseLogQueryPolicy(
  raw: {
    level: string | null;
    source: string | null;
    q: string | null;
    from: string | null;
    to: string | null;
    before: string | null;
    after: string | null;
    limit: string | null;
  },
  bridge?: ProviderBridge,
): LogQuery {
  const native = callLogbook({ op: 'parse_log_query', ...raw }, bridge);
  if (native) {
    const r = native.result;
    if (
      !isPlainObject(r) ||
      !Array.isArray(r.levels) ||
      !Array.isArray(r.sources) ||
      (r.q !== null && typeof r.q !== 'string')
    ) {
      throw native.invalid();
    }
    const optNum = (v: unknown) => {
      if (v === null) return undefined;
      if (typeof v !== 'number') throw native.invalid();
      return v;
    };
    return {
      levels: r.levels.filter((l: unknown): l is Level => LEVELS.includes(l as Level)),
      sources: r.sources.filter((s: unknown): s is string => typeof s === 'string'),
      q: r.q ?? undefined,
      from: optNum(r.from),
      to: optNum(r.to),
      before: optNum(r.before),
      after: optNum(r.after),
      limit: optNum(r.limit),
    };
  }
  const list = (s: string | null) =>
    (s || '')
      .split(',')
      .map(x => x.trim().toLowerCase())
      .filter(Boolean);
  const num = (s: string | null) => {
    const n = Number(s);
    return Number.isFinite(n) && n > 0 ? Math.floor(n) : undefined;
  };
  return {
    levels: list(raw.level).filter((l): l is Level => (LEVELS as string[]).includes(l)),
    sources: list(raw.source).map(s => s.slice(0, 40)),
    q: (raw.q || '').trim().slice(0, 200) || undefined,
    from: num(raw.from),
    to: num(raw.to),
    before: num(raw.before),
    after: num(raw.after),
    limit: num(raw.limit),
  };
}
