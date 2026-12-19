import { transform, type ProviderBridge } from './providers/native-transform';

const PREFIX_RESERVED = new Set([
  'opencode',
  'kilo',
  'zai',
  'deepai',
  'nexamodel',
  'workbuddy',
  'qwenwork',
  'freebuff',
  'free',
  'auto',
  'chain',
]);

function isPlainObject(v: unknown): v is Record<string, any> {
  return !!v && typeof v === 'object' && !Array.isArray(v);
}

function callAdmin(request: object, bridge?: ProviderBridge) {
  if (!bridge) return null;
  const invalid = () => Error('Invalid native admin policy result.');
  return { result: transform(request, bridge, invalid), invalid };
}

export function boundedAdminPolicy(
  value: any,
  lo: number,
  hi: number,
  bridge?: ProviderBridge,
): { ok: true; value: number } | { ok: false; error: string } {
  const native = callAdmin({ op: 'bounded', value: value ?? null, lo, hi }, bridge);
  if (native) {
    const r = native.result;
    if (!isPlainObject(r) || typeof r.ok !== 'boolean') throw native.invalid();
    if (!r.ok) {
      if (typeof r.error !== 'string') throw native.invalid();
      return { ok: false, error: r.error };
    }
    if (typeof r.value !== 'number') throw native.invalid();
    return { ok: true, value: r.value };
  }
  const n =
    typeof value === 'number' || (typeof value === 'string' && value.trim() !== '')
      ? Number(value)
      : NaN;
  if (!Number.isFinite(n) || n < lo || n > hi) {
    return { ok: false, error: `Expected a number between ${lo} and ${hi}` };
  }
  return { ok: true, value: Math.floor(n) };
}

export function sameServerAdminPolicy(a: string, b: string, bridge?: ProviderBridge): boolean {
  const native = callAdmin({ op: 'same_server', a, b }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.same !== 'boolean') {
      throw native.invalid();
    }
    return native.result.same;
  }
  try {
    return new URL(a).origin === new URL(b).origin;
  } catch {
    return a === b;
  }
}

export function validateAdminUrlPolicy(
  raw: string,
  schemes: string[],
  bridge?: ProviderBridge,
): { ok: true; url: string } | { ok: false; error: string } {
  const native = callAdmin({ op: 'validate_url', raw, schemes }, bridge);
  if (native) {
    const r = native.result;
    if (!isPlainObject(r) || typeof r.ok !== 'boolean') throw native.invalid();
    if (!r.ok) {
      if (typeof r.error !== 'string') throw native.invalid();
      return { ok: false, error: r.error };
    }
    if (typeof r.url !== 'string') throw native.invalid();
    return { ok: true, url: r.url };
  }
  let u: URL;
  try {
    u = new URL(raw);
  } catch {
    return { ok: false, error: 'Enter a complete URL including its protocol' };
  }
  if (!schemes.includes(u.protocol)) {
    return { ok: false, error: 'Unsupported URL protocol' };
  }
  return { ok: true, url: u.toString().replace(/\/$/, '') };
}

export function checkProviderPrefixPolicy(
  typed: string,
  name: string,
  existingIds: string[],
  bridge?: ProviderBridge,
): { ok: true; prefix: string; needsSuffix: boolean } | { ok: false; error: string } {
  const native = callAdmin({ op: 'check_prefix', typed, name, existing_ids: existingIds }, bridge);
  if (native) {
    const r = native.result;
    if (!isPlainObject(r) || typeof r.ok !== 'boolean') throw native.invalid();
    if (!r.ok) {
      if (typeof r.error !== 'string') throw native.invalid();
      return { ok: false, error: r.error };
    }
    if (typeof r.prefix !== 'string' || typeof r.needs_suffix !== 'boolean') throw native.invalid();
    return { ok: true, prefix: r.prefix, needsSuffix: r.needs_suffix };
  }
  const clean = typed.trim().toLowerCase();
  if (clean) {
    if (!/^[a-z0-9][a-z0-9-]{0,29}$/.test(clean)) {
      return {
        ok: false,
        error: 'The model prefix can use lowercase letters, numbers and dashes, up to 30 characters.',
      };
    }
    if (PREFIX_RESERVED.has(clean) || existingIds.includes(clean)) {
      return { ok: false, error: `The prefix "${clean}" is already used. Choose another.` };
    }
    return { ok: true, prefix: clean, needsSuffix: false };
  }
  const base = name.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-+|-+$/g, '').slice(0, 24);
  if (base && !PREFIX_RESERVED.has(base) && !existingIds.includes(base)) {
    return { ok: true, prefix: base, needsSuffix: false };
  }
  return { ok: true, prefix: base || 'p', needsSuffix: true };
}

export type AdminRouteMeta = { id: string; ephemeral: boolean; only: string | null; steady: boolean };
export type AdminChosenRoutes = { ids: string[]; spread: boolean; backups: boolean; paused?: string[] };

export function validateChosenRoutesPolicy(
  input: {
    kind: string;
    ids: string[];
    spread: boolean;
    backups: boolean;
    paused: string[];
    zaiSteadyOnly: boolean;
    knownRoutes: AdminRouteMeta[];
  },
  bridge?: ProviderBridge,
): { ok: true; routes: AdminChosenRoutes | null } | { ok: false; error: string } {
  const native = callAdmin(
    {
      op: 'validate_chosen_routes',
      kind: input.kind,
      ids: input.ids,
      spread: input.spread,
      backups: input.backups,
      paused: input.paused,
      zai_steady_only: input.zaiSteadyOnly,
      known_routes: input.knownRoutes,
    },
    bridge,
  );
  if (native) {
    const r = native.result;
    if (!isPlainObject(r) || typeof r.ok !== 'boolean') throw native.invalid();
    if (!r.ok) {
      if (typeof r.error !== 'string') throw native.invalid();
      return { ok: false, error: r.error };
    }
    if (r.routes === null) return { ok: true, routes: null };
    if (!isPlainObject(r.routes) || !Array.isArray(r.routes.ids)) throw native.invalid();
    return { ok: true, routes: r.routes as AdminChosenRoutes };
  }
  const uniqueIds = [...new Set(input.ids)];
  if (!uniqueIds.length) return { ok: true, routes: null };
  if (uniqueIds.length > 50) return { ok: false, error: 'At most 50 routes' };
  if (input.kind === 'zai' && input.zaiSteadyOnly) {
    if (uniqueIds.length > 1) {
      return {
        ok: false,
        error: 'Z.ai uses one route at a time while single-account steady mode is active.',
      };
    }
    const route = input.knownRoutes.find(r => r.id === uniqueIds[0]);
    if (route && !route.steady) {
      return {
        ok: false,
        error: 'Z.ai keeps one steady address while single-account steady mode is active, so it can use Direct or a proxy of your own.',
      };
    }
    if (uniqueIds[0] === 'direct') return { ok: true, routes: null };
  }
  for (const id of uniqueIds) {
    const route = input.knownRoutes.find(r => r.id === id && !r.ephemeral);
    if (!route) return { ok: false, error: 'Provider route does not exist' };
    if (
      route.only &&
      route.only !== input.kind &&
      !(
        route.only === 'kilo' &&
        ['openai', 'workbuddy', 'qwenwork', 'zai', 'deepai', 'freebuff'].includes(input.kind)
      )
    ) {
      return {
        ok: false,
        error: 'This relay cannot carry that provider: OpenCode refuses a Cloudflare Worker. Choose a Vercel or Netlify relay, Direct, a proxy or WARP.',
      };
    }
  }
  const cleanPaused = [...new Set(input.paused)].filter(id => uniqueIds.includes(id));
  return {
    ok: true,
    routes: {
      ids: uniqueIds,
      spread: input.spread,
      backups: (input.kind === 'free' || input.kind === 'kilo') && input.backups,
      ...(cleanPaused.length ? { paused: cleanPaused } : {}),
    },
  };
}
