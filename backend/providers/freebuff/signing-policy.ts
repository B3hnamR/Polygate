import { createHash } from 'node:crypto';
import { transform, type ProviderBridge } from '../native-transform';

const REGISTER_RETRY_MS = 5 * 60_000;
const REGISTER_UNSUPPORTED_RETRY_MS = 60 * 60_000;
const DEVICE_KEY_RE = /device[_-]?key/i;
const UNKNOWN_KEY_RE = /unknown|not[_-]?found|invalid|unregistered/i;

function isPlainObject(v: unknown): v is Record<string, any> {
  return !!v && typeof v === 'object' && !Array.isArray(v);
}

function callSigning(command: object, bridge?: ProviderBridge) {
  if (!bridge) return null;
  const invalid = () => Error('Invalid native Freebuff signing policy result.');
  return { result: transform({ op: 'signing', command }, bridge, invalid), invalid };
}

export function signaturePayloadPolicy(
  params: {
    method: string;
    path: string;
    timestampMs: number;
    bodySha256: string;
    fetchId: string | null | undefined;
  },
  bridge?: ProviderBridge,
): string {
  const native = callSigning(
    {
      op: 'signature_payload',
      method: params.method,
      path: params.path,
      timestamp_ms: Math.trunc(params.timestampMs),
      body_sha256: params.bodySha256,
      fetch_id: params.fetchId ?? null,
    },
    bridge,
  );
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.payload !== 'string') {
      throw native.invalid();
    }
    return native.result.payload;
  }
  return [
    'freebuff-device-v1',
    params.method.toUpperCase(),
    params.path,
    String(Math.trunc(params.timestampMs)),
    params.bodySha256,
    params.fetchId ?? '',
  ].join('\n');
}

export function unknownKeyErrorPolicy(
  code: string | null | undefined,
  bridge?: ProviderBridge,
): boolean {
  const native = callSigning({ op: 'unknown_key_error', code: code ?? null }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.unknown !== 'boolean') {
      throw native.invalid();
    }
    return native.result.unknown;
  }
  return !!code && DEVICE_KEY_RE.test(code) && UNKNOWN_KEY_RE.test(code);
}

export function registerRetryMsPolicy(status: number, bridge?: ProviderBridge): number {
  const safeStatus = Number.isInteger(status) && status >= 0 && status <= 65535 ? status : 0;
  const native = callSigning({ op: 'register_retry_ms', status: safeStatus }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || !Number.isInteger(native.result.retry_ms)) {
      throw native.invalid();
    }
    return native.result.retry_ms;
  }
  return safeStatus === 404 || safeStatus === 405
    ? REGISTER_UNSUPPORTED_RETRY_MS
    : REGISTER_RETRY_MS;
}

export function recordShapePolicy(
  input: {
    versionOk: boolean;
    hasPublicKey: boolean;
    hasPrivateKey: boolean;
    registrations: unknown;
  },
  bridge?: ProviderBridge,
): { valid: boolean; registrations: Record<string, string> } {
  const registrations =
    input.registrations && typeof input.registrations === 'object' && !Array.isArray(input.registrations)
      ? input.registrations
      : null;
  const native = callSigning(
    {
      op: 'record_shape',
      version_ok: input.versionOk,
      has_public_key: input.hasPublicKey,
      has_private_key: input.hasPrivateKey,
      registrations,
    },
    bridge,
  );
  if (native) {
    if (
      !isPlainObject(native.result) ||
      typeof native.result.valid !== 'boolean' ||
      !isPlainObject(native.result.registrations)
    ) {
      throw native.invalid();
    }
    const clean: Record<string, string> = {};
    for (const [k, v] of Object.entries(native.result.registrations)) {
      if (typeof v !== 'string') throw native.invalid();
      clean[k] = v;
    }
    return { valid: native.result.valid, registrations: clean };
  }
  if (!input.versionOk || !input.hasPublicKey || !input.hasPrivateKey) {
    return { valid: false, registrations: {} };
  }
  const clean: Record<string, string> = {};
  if (registrations) {
    for (const [scope, keyId] of Object.entries(registrations)) {
      if (typeof keyId === 'string' && keyId) clean[scope] = keyId;
    }
  }
  return { valid: true, registrations: clean };
}

export function bodySha256HexPolicy(text: string, bridge?: ProviderBridge): string {
  const native = callSigning({ op: 'body_sha256_hex', text }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.sha256 !== 'string') {
      throw native.invalid();
    }
    return native.result.sha256;
  }
  return createHash('sha256').update(text, 'utf8').digest('hex');
}
