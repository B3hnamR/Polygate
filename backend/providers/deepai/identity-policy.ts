import { createHash } from 'node:crypto';
import { transform, type ProviderBridge } from '../native-transform';

const PLACEHOLDER_UUIDS = new Set([
  '00000000-0000-0000-0000-000000000000',
  'ffffffff-ffff-ffff-ffff-ffffffffffff',
  '03000200-0400-0500-0006-000700080009',
  '00000000000000000000000000000000',
]);
const PROOF_HEX_RE = /^[0-9a-f]{24,64}$/;
const CALL_NONCE_RE = /^[0-9a-f]{32}$/;

function isPlainObject(v: unknown): v is Record<string, any> {
  return !!v && typeof v === 'object' && !Array.isArray(v);
}

function callIdentity(request: object, bridge?: ProviderBridge) {
  if (!bridge) return null;
  const invalid = () => Error('Invalid native DeepAI identity result.');
  return { result: transform(request, bridge, invalid), invalid };
}

export function fingerprintPolicy(rawId: string, bridge?: ProviderBridge): string {
  const native = callIdentity({ op: 'fingerprint', raw_id: rawId }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.fingerprint !== 'string') {
      throw native.invalid();
    }
    return native.result.fingerprint;
  }
  const clean = rawId.trim().toLowerCase();
  if (!clean) return '';
  return createHash('sha256').update(clean).digest('hex');
}

export function validHostIdPolicy(raw: string, bridge?: ProviderBridge): string {
  const native = callIdentity({ op: 'valid_host_id', raw }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.id !== 'string') {
      throw native.invalid();
    }
    return native.result.id;
  }
  const clean = raw.trim().toLowerCase();
  if (!clean || PLACEHOLDER_UUIDS.has(clean)) return '';
  return clean;
}

export function normalizeProofPolicy(raw: string, bridge?: ProviderBridge): string {
  const native = callIdentity({ op: 'normalize_proof', raw }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.value !== 'string') {
      throw native.invalid();
    }
    return native.result.value;
  }
  const v = raw.trim().toLowerCase();
  return PROOF_HEX_RE.test(v) ? v : '';
}

export function validCallNoncePolicy(nonce: string, bridge?: ProviderBridge): boolean {
  const native = callIdentity({ op: 'valid_call_nonce', nonce }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.valid !== 'boolean') {
      throw native.invalid();
    }
    return native.result.valid;
  }
  return CALL_NONCE_RE.test(nonce);
}

const DEFAULT_DESKTOP_SYSTEM = "You are a helpful AI assistant. Answer the user's request directly.";
const DESKTOP_CHAT_KEYS = new Set([
  'model',
  'messages',
  'tools',
  'tool_choice',
  'parallel_tool_calls',
  'max_tokens',
  'max_completion_tokens',
  'temperature',
  'top_p',
  'stop',
  'stream',
  'stream_options',
  'store',
  'seed',
  'service_tier',
  'reasoning_effort',
  'prompt_cache_key',
]);

export function effectiveContextPolicy(
  modelId: string,
  rawContext: number,
  bridge?: ProviderBridge,
): number {
  const safeRaw = Number.isFinite(rawContext) ? rawContext : 0;
  const native = callIdentity({ op: 'effective_context', model_id: modelId, raw_context: safeRaw }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.context !== 'number') {
      throw native.invalid();
    }
    return native.result.context;
  }
  const lower = modelId.trim().toLowerCase();
  let cap = 320000;
  if (lower === 'mimo-2.6-flash' || lower.endsWith('/mimo-2.6-flash')) cap = 140000;
  else if (lower === 'glyph-cluster' || lower.endsWith('/glyph-cluster')) cap = 256000;
  if (safeRaw > 0) return Math.min(safeRaw, cap);
  return cap;
}

export function isDesktopShape400Policy(
  input: { status: number; bodyText: string; parsedCode?: string },
  bridge?: ProviderBridge,
): boolean {
  const status = Number.isInteger(input.status) && input.status >= 0 && input.status <= 65535 ? input.status : 0;
  const native = callIdentity(
    {
      op: 'is_desktop_shape400',
      status,
      body_text: input.bodyText,
      parsed_code: input.parsedCode ?? null,
    },
    bridge,
  );
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.matched !== 'boolean') {
      throw native.invalid();
    }
    return native.result.matched;
  }
  if (status !== 400) return false;
  if (input.parsedCode === 'invalid_request_error') return true;
  const lower = input.bodyText.toLowerCase();
  return lower.includes('not one deepai code sends') || lower.includes('this request cannot be accepted');
}

export function chatBodyFallbackPolicy(
  payload: Record<string, any>,
  prompt = DEFAULT_DESKTOP_SYSTEM,
  bridge?: ProviderBridge,
): Record<string, any> | null {
  const native = callIdentity({ op: 'chat_body_fallback', payload, prompt }, bridge);
  if (native) {
    if (!isPlainObject(native.result)) throw native.invalid();
    if (native.result.payload === null) return null;
    if (!isPlainObject(native.result.payload)) throw native.invalid();
    return native.result.payload;
  }
  if (!Array.isArray(payload.messages) || payload.messages.length === 0) return null;
  const strict: Record<string, any> = {};
  for (const [k, v] of Object.entries(payload)) {
    if (DESKTOP_CHAT_KEYS.has(k)) strict[k] = v;
  }
  strict.stream = payload.stream !== false;
  const hasSys = payload.messages.some(
    (m: any) => !!m && typeof m === 'object' && (m.role === 'system' || m.role === 'developer'),
  );
  if (!hasSys) {
    strict.messages = [
      { role: 'system', content: prompt || DEFAULT_DESKTOP_SYSTEM },
      ...payload.messages,
    ];
  }
  return strict;
}
