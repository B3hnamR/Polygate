import { transform, type ProviderBridge } from './providers/native-transform';

export type BackupEnvelopeError = 'not_backup' | 'unsupported_kdf' | null;
export type BackupShapeError =
  | 'unusable_settings'
  | 'duplicate_ids'
  | 'invalid_queue'
  | 'invalid_mcp'
  | 'duplicate_mcp'
  | null;

const ENVELOPE_ERRORS = new Set(['not_backup', 'unsupported_kdf']);
const SHAPE_ERRORS = new Set([
  'unusable_settings',
  'duplicate_ids',
  'invalid_queue',
  'invalid_mcp',
  'duplicate_mcp',
]);
const ALLOWED_KDF_N = new Set([1 << 14, 1 << 15, 1 << 16]);

function isPlainObject(v: unknown): v is Record<string, any> {
  return !!v && typeof v === 'object' && !Array.isArray(v);
}

function callBackup(request: object, bridge?: ProviderBridge) {
  if (!bridge) return null;
  const invalid = () => Error('Invalid native backup policy result.');
  return { result: transform(request, bridge, invalid), invalid };
}

export function checkPassphraseLenPolicy(len: number, bridge?: ProviderBridge): boolean {
  const safeLen = Number.isInteger(len) && len >= 0 ? len : 0;
  const native = callBackup({ op: 'passphrase_len', len: safeLen }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.ok !== 'boolean') throw native.invalid();
    return native.result.ok;
  }
  return safeLen >= 8;
}

export function validateBackupEnvelopePolicy(
  input: {
    format: string;
    version: number;
    hasKdf: boolean;
    hasData: boolean;
    kdfN: number;
    kdfR: number;
    kdfP: number;
  },
  bridge?: ProviderBridge,
): { ok: boolean; error: BackupEnvelopeError } {
  const safe = {
    op: 'envelope',
    format: input.format,
    version: Number.isSafeInteger(input.version) ? input.version : -1,
    hasKdf: input.hasKdf,
    hasData: input.hasData,
    kdfN: Number.isSafeInteger(input.kdfN) ? input.kdfN : -1,
    kdfR: Number.isSafeInteger(input.kdfR) ? input.kdfR : -1,
    kdfP: Number.isSafeInteger(input.kdfP) ? input.kdfP : -1,
  };
  const native = callBackup(safe, bridge);
  if (native) {
    const r = native.result;
    if (
      !isPlainObject(r) ||
      typeof r.ok !== 'boolean' ||
      (r.error !== null && !ENVELOPE_ERRORS.has(r.error))
    ) {
      throw native.invalid();
    }
    return r as { ok: boolean; error: BackupEnvelopeError };
  }
  if (safe.format !== 'polygate-backup' || safe.version !== 1 || !safe.hasKdf || !safe.hasData) {
    return { ok: false, error: 'not_backup' };
  }
  if (!ALLOWED_KDF_N.has(safe.kdfN) || safe.kdfR !== 8 || safe.kdfP !== 1) {
    return { ok: false, error: 'unsupported_kdf' };
  }
  return { ok: true, error: null };
}

export type BackupSettingsShapeInput = {
  isPlainObject: boolean;
  hasProto: boolean;
  providersValid: boolean;
  providerIds: string[];
  routesValid: boolean;
  routeIds: string[];
  keysValid: boolean;
  keyIds: string[];
  maxConcurrent?: unknown;
  maxQueue?: unknown;
  timeoutMs?: unknown;
  retries?: unknown;
  mcpPresent: boolean;
  mcpValid: boolean;
  mcpIds: string[];
  mcpNames: string[];
};

function validQueueInt(v: unknown, min: number, max: number): boolean {
  return v === undefined || (typeof v === 'number' && Number.isInteger(v) && v >= min && v <= max);
}

export function validateBackupSettingsShapePolicy(
  input: BackupSettingsShapeInput,
  bridge?: ProviderBridge,
): { ok: boolean; error: BackupShapeError } {
  const queueField = (v: unknown) =>
    v === undefined ? { present: false, value: null } : { present: true, value: v };
  const payload = {
    op: 'settings_shape',
    ...input,
    maxConcurrent: queueField(input.maxConcurrent),
    maxQueue: queueField(input.maxQueue),
    timeoutMs: queueField(input.timeoutMs),
    retries: queueField(input.retries),
  };
  const native = callBackup(payload, bridge);
  if (native) {
    const r = native.result;
    if (
      !isPlainObject(r) ||
      typeof r.ok !== 'boolean' ||
      (r.error !== null && !SHAPE_ERRORS.has(r.error))
    ) {
      throw native.invalid();
    }
    return r as { ok: boolean; error: BackupShapeError };
  }
  if (
    !input.isPlainObject ||
    input.hasProto ||
    !input.providersValid ||
    !input.routesValid ||
    !input.keysValid ||
    !input.keyIds.length
  ) {
    return { ok: false, error: 'unusable_settings' };
  }
  if (
    new Set(input.providerIds).size !== input.providerIds.length ||
    new Set(input.routeIds).size !== input.routeIds.length ||
    new Set(input.keyIds).size !== input.keyIds.length
  ) {
    return { ok: false, error: 'duplicate_ids' };
  }
  if (
    !validQueueInt(input.maxConcurrent, 0, 64) ||
    !validQueueInt(input.maxQueue, 0, 512) ||
    !validQueueInt(input.timeoutMs, 1000, 600_000) ||
    !validQueueInt(input.retries, 0, 2)
  ) {
    return { ok: false, error: 'invalid_queue' };
  }
  if (input.mcpPresent && !input.mcpValid) return { ok: false, error: 'invalid_mcp' };
  if (
    input.mcpPresent &&
    (new Set(input.mcpIds).size !== input.mcpIds.length ||
      new Set(input.mcpNames).size !== input.mcpNames.length)
  ) {
    return { ok: false, error: 'duplicate_mcp' };
  }
  return { ok: true, error: null };
}
