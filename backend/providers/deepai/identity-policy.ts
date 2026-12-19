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
