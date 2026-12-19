import { transform, type ProviderBridge } from './providers/native-transform';

export type ExitScopeKind = 'opencode' | 'kilo' | 'zai' | 'other';
const SCOPES = new Set<ExitScopeKind>(['opencode', 'kilo', 'zai', 'other']);

function isPlainObject(v: unknown): v is Record<string, any> {
  return !!v && typeof v === 'object' && !Array.isArray(v);
}

function callExit(request: object, bridge?: ProviderBridge) {
  if (!bridge) return null;
  const invalid = () => Error('Invalid native exit policy result.');
  return { result: transform(request, bridge, invalid), invalid };
}

export function scopeOfUrlPolicy(url: string, bridge?: ProviderBridge): ExitScopeKind {
  const native = callExit({ op: 'scope_of_url', url }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || !SCOPES.has(native.result.scope)) throw native.invalid();
    return native.result.scope;
  }
  try {
    const h = new URL(url).hostname;
    return h === 'opencode.ai' || h.endsWith('.opencode.ai')
      ? 'opencode'
      : h === 'kilo.ai' || h.endsWith('.kilo.ai')
        ? 'kilo'
        : h === 'zcode.z.ai' || h.endsWith('.z.ai')
          ? 'zai'
          : 'other';
  } catch {
    return 'other';
  }
}

export function scopeOfKindPolicy(kind?: string, bridge?: ProviderBridge): ExitScopeKind {
  const native = callExit({ op: 'scope_of_kind', kind: kind ?? null }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || !SCOPES.has(native.result.scope)) throw native.invalid();
    return native.result.scope;
  }
  return kind === 'free' ? 'opencode' : kind === 'kilo' ? 'kilo' : kind === 'zai' ? 'zai' : 'other';
}

export function splitVirtualExitPolicy(
  id: string,
  bridge?: ProviderBridge,
): { group: string; region: string } | undefined {
  const native = callExit({ op: 'split_virtual', id }, bridge);
  if (native) {
    if (!isPlainObject(native.result)) throw native.invalid();
    const { group, region } = native.result;
    if (group === null && region === null) return undefined;
    if (typeof group !== 'string' || typeof region !== 'string' || group.length < 1) {
      throw native.invalid();
    }
    return { group, region };
  }
  const i = id.indexOf(':');
  if (i < 1) return undefined;
  return { group: id.slice(0, i), region: id.slice(i + 1) };
}
