import { transform, type ProviderBridge } from '../native-transform';

const MIN_ANSWER_TOKENS = 1024;
const THINKING_BUDGET = 4096;
const MAX_OUTPUT_TOKENS = 131_072;
const MIN_PLAIN_TOKENS = 512;

function isPlainObject(v: unknown): v is Record<string, any> {
  return !!v && typeof v === 'object' && !Array.isArray(v);
}

function callBridgePolicy(request: object, bridge?: ProviderBridge) {
  if (!bridge) return null;
  const invalid = () => Error('Invalid native OpenCode bridge policy result.');
  return { result: transform(request, bridge, invalid), invalid };
}

export type ParsedClientHello =
  | { ok: true; legacyVersion: string; ciphers: string[]; extensions: string[] }
  | { ok: false; error: string };

export function parseClientHelloPolicy(buf: Uint8Array, bridge?: ProviderBridge): ParsedClientHello {
  const hex = Buffer.from(buf).toString('hex');
  const native = callBridgePolicy({ op: 'parse_client_hello', hex }, bridge);
  if (native) {
    const r = native.result;
    if (!isPlainObject(r) || typeof r.ok !== 'boolean') throw native.invalid();
    if (!r.ok) {
      if (typeof r.error !== 'string') throw native.invalid();
      return { ok: false, error: r.error };
    }
    if (
      typeof r.legacyVersion !== 'string' ||
      !Array.isArray(r.ciphers) ||
      !Array.isArray(r.extensions)
    ) {
      throw native.invalid();
    }
    return {
      ok: true,
      legacyVersion: r.legacyVersion,
      ciphers: r.ciphers,
      extensions: r.extensions,
    };
  }
  const { parseClientHello } = require('../../../vendor/bridge/transport-fingerprint.js');
  try {
    return { ok: true, ...parseClientHello(Buffer.from(buf)) };
  } catch (e: any) {
    return { ok: false, error: String(e?.message || e) };
  }
}

export function checkClientHelloBaselinePolicy(
  buf: Uint8Array,
  bridge?: ProviderBridge,
):
  | { ok: true; matches: boolean; matchesCiphers: boolean; matchesExtensions: boolean }
  | { ok: false; error: string } {
  const hex = Buffer.from(buf).toString('hex');
  const native = callBridgePolicy({ op: 'check_baseline', hex }, bridge);
  if (native) {
    const r = native.result;
    if (!isPlainObject(r) || typeof r.ok !== 'boolean') throw native.invalid();
    if (!r.ok) {
      if (typeof r.error !== 'string') throw native.invalid();
      return { ok: false, error: r.error };
    }
    if (
      typeof r.matches !== 'boolean' ||
      typeof r.matches_ciphers !== 'boolean' ||
      typeof r.matches_extensions !== 'boolean'
    ) {
      throw native.invalid();
    }
    return {
      ok: true,
      matches: r.matches,
      matchesCiphers: r.matches_ciphers,
      matchesExtensions: r.matches_extensions,
    };
  }
  const base = require('../../../vendor/bridge/transport-baseline.json');
  const parsed = parseClientHelloPolicy(buf);
  if (!parsed.ok) return parsed;
  const matchesCiphers = JSON.stringify(parsed.ciphers) === JSON.stringify(base.ciphers);
  const matchesExtensions = JSON.stringify(parsed.extensions) === JSON.stringify(base.extensions);
  return { ok: true, matches: matchesCiphers && matchesExtensions, matchesCiphers, matchesExtensions };
}

export function effectiveMaxTokensPolicy(
  requested: unknown,
  isReasoning: boolean,
  reasoningEffort: string | undefined,
  modelMaxOutput: number | undefined,
  bridge?: ProviderBridge,
): number {
  const native = callBridgePolicy(
    {
      op: 'effective_max_tokens',
      requested: requested ?? null,
      is_reasoning: isReasoning,
      reasoning_effort: reasoningEffort ?? null,
      model_max_output: modelMaxOutput ?? null,
    },
    bridge,
  );
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.tokens !== 'number') {
      throw native.invalid();
    }
    return native.result.tokens;
  }
  let wanted = MAX_OUTPUT_TOKENS;
  if (requested !== undefined && requested !== null && typeof requested !== 'boolean') {
    if (!(typeof requested === 'string' && requested.trim() === '')) {
      const raw = Number(requested);
      if (Number.isFinite(raw) && raw >= 0) wanted = Math.floor(raw);
    }
  }
  const wantsReasoning = isReasoning || (Boolean(reasoningEffort) && reasoningEffort !== 'none');
  const effective = wantsReasoning
    ? Math.max(wanted, MIN_ANSWER_TOKENS) + THINKING_BUDGET
    : Math.max(wanted, MIN_PLAIN_TOKENS);
  const ceiling =
    modelMaxOutput && modelMaxOutput > 0
      ? Math.min(MAX_OUTPUT_TOKENS, modelMaxOutput)
      : MAX_OUTPUT_TOKENS;
  return Math.min(effective, ceiling);
}

export function parseBridgeProxyUrlPolicy(
  raw: string,
  bridge?: ProviderBridge,
): { ok: true; url: string } | { ok: false; error: string } {
  const native = callBridgePolicy({ op: 'parse_proxy_url', raw }, bridge);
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
  const { parseProxyUrl } = require('../../../vendor/bridge/proxy.js');
  return parseProxyUrl(raw);
}

export function displayBridgeProxyHostPolicy(url: string, bridge?: ProviderBridge): string | null {
  const native = callBridgePolicy({ op: 'display_proxy_host', url }, bridge);
  if (native) {
    if (
      !isPlainObject(native.result) ||
      (native.result.host !== null && typeof native.result.host !== 'string')
    ) {
      throw native.invalid();
    }
    return native.result.host;
  }
  const { displayHost } = require('../../../vendor/bridge/proxy.js');
  return displayHost(url);
}
