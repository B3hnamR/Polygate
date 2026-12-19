import { transform, type ProviderBridge } from './providers/native-transform';

export type RequestHeaderKind = 'secret' | 'plain' | 'identity' | 'other';

const PLAIN_REQ = /^(user-agent|x-opencode-client|content-type|accept|accept-encoding|connection)$/i;
const IDENTITY = /session|project|request|affinity|trace|b3|device|machine|install|user-id/i;
const SECRET = /^(authorization|cookie|x-api-key|api-key|proxy-authorization|x-relay-key)$/i;
const PLAIN_RESP = /^(retry-after|x-ratelimit-.*|ratelimit-.*|cf-ray|cf-cache-status|server|date|content-type|x-request-id|via|x-opencode-.*|x-usage-.*|x-billing-.*)$/i;
const HEADER_KINDS = new Set<RequestHeaderKind>(['secret', 'plain', 'identity', 'other']);
const TRACE_KEYS = new Set(['ip', 'colo', 'loc', 'warp', 'gateway', 'http', 'tls']);

function isPlainObject(v: unknown): v is Record<string, any> {
  return !!v && typeof v === 'object' && !Array.isArray(v);
}

function callDiag(request: object, bridge?: ProviderBridge) {
  if (!bridge) return null;
  const invalid = () => Error('Invalid native diagnostics policy result.');
  return { result: transform(request, bridge, invalid), invalid };
}

export function requestHeaderKindPolicy(name: string, bridge?: ProviderBridge): RequestHeaderKind {
  const native = callDiag({ op: 'request_header_kind', name }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || !HEADER_KINDS.has(native.result.kind)) throw native.invalid();
    return native.result.kind;
  }
  if (SECRET.test(name)) return 'secret';
  if (PLAIN_REQ.test(name)) return 'plain';
  if (IDENTITY.test(name)) return 'identity';
  return 'other';
}

export function responseHeaderPlainPolicy(name: string, bridge?: ProviderBridge): boolean {
  const native = callDiag({ op: 'response_header_plain', name }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.plain !== 'boolean') throw native.invalid();
    return native.result.plain;
  }
  return PLAIN_RESP.test(name);
}

export function parseTracePolicy(text: string, bridge?: ProviderBridge): Record<string, string> {
  const native = callDiag({ op: 'parse_trace', text }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || !isPlainObject(native.result.info)) throw native.invalid();
    const out: Record<string, string> = {};
    for (const [k, v] of Object.entries(native.result.info)) {
      if (TRACE_KEYS.has(k) && typeof v === 'string') out[k] = v;
    }
    return out;
  }
  const info: Record<string, string> = {};
  for (const line of text.split('\n')) {
    const [k, v] = line.split('=');
    if (TRACE_KEYS.has(k) && v !== undefined) info[k] = v;
  }
  return info;
}
