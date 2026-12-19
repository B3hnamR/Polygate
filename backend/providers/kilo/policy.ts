import { transform, type ProviderBridge } from '../native-transform';

export const KILO_CLAMPED_TOKENS = 4096;
const NOT_CHAT = /content-safety|guard|moderation/i;
const PAID_REQUIRED = /paid_model_auth_required/i;
const ADDRESS_LIMIT = /PROMOTION_MODEL_LIMIT_REACHED/;

export type KiloCatalogInputRow = {
  id: string;
  name: string | null;
  isFree: boolean;
  contextLength: number;
  maxOutput: number;
  params: string[];
};

export type KiloCatalogModel = {
  id: string;
  name: string;
  context_length: number;
  maxOutput: number;
  reasoning: boolean;
  tool_call: boolean;
};

function isPlainObject(v: unknown): v is Record<string, any> {
  return !!v && typeof v === 'object' && !Array.isArray(v);
}

function callKilo(request: object, bridge?: ProviderBridge) {
  if (!bridge) return null;
  const invalid = () => Error('Invalid native Kilo policy result.');
  return { result: transform(request, bridge, invalid), invalid };
}

export function filterKiloCatalogPolicy(
  rows: KiloCatalogInputRow[],
  bridge?: ProviderBridge,
): KiloCatalogModel[] {
  const native = callKilo({ op: 'filter_catalog', rows }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || !Array.isArray(native.result.models)) throw native.invalid();
    return native.result.models as KiloCatalogModel[];
  }
  return rows
    .filter(x => x.isFree && !NOT_CHAT.test(x.id))
    .map(x => ({
      id: x.id,
      name: x.name || x.id,
      context_length: Number.isFinite(x.contextLength) ? x.contextLength : 0,
      maxOutput: Number.isFinite(x.maxOutput) ? x.maxOutput : 0,
      reasoning: x.params.includes('reasoning'),
      tool_call: x.params.length ? x.params.includes('tools') : true,
    }));
}

export function isKiloAddressLimitPolicy(
  status: number,
  message: string,
  bridge?: ProviderBridge,
): boolean {
  const safeStatus = Number.isInteger(status) && status >= 0 && status <= 65535 ? status : 0;
  const native = callKilo({ op: 'is_address_limit', status: safeStatus, message }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.limited !== 'boolean') throw native.invalid();
    return native.result.limited;
  }
  return safeStatus === 429 && ADDRESS_LIMIT.test(message);
}

export function normalizeKiloStatusPolicy(
  status: number,
  text: string,
  bridge?: ProviderBridge,
): number {
  const safeStatus = Number.isInteger(status) && status >= 0 && status <= 65535 ? status : 0;
  const native = callKilo({ op: 'normalize_status', status: safeStatus, text }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || !Number.isInteger(native.result.status)) throw native.invalid();
    return native.result.status;
  }
  return safeStatus === 401 && PAID_REQUIRED.test(text) ? 404 : safeStatus;
}

export function kiloClampKeysPolicy(
  input: {
    status: number;
    maxTokens: number | null;
    maxCompletionTokens: number | null;
    maxOutputTokens: number | null;
  },
  bridge?: ProviderBridge,
): { keys: string[]; limit: number } {
  const status = Number.isInteger(input.status) && input.status >= 0 && input.status <= 65535 ? input.status : 0;
  const native = callKilo({ op: 'clamp_keys', ...input, status }, bridge);
  if (native) {
    if (
      !isPlainObject(native.result) ||
      !Array.isArray(native.result.keys) ||
      native.result.keys.some((k: unknown) => typeof k !== 'string') ||
      native.result.limit !== KILO_CLAMPED_TOKENS
    ) {
      throw native.invalid();
    }
    return native.result as { keys: string[]; limit: number };
  }
  const keys: string[] = [];
  if (status === 400) {
    if (input.maxTokens !== null && input.maxTokens > KILO_CLAMPED_TOKENS) keys.push('max_tokens');
    if (input.maxCompletionTokens !== null && input.maxCompletionTokens > KILO_CLAMPED_TOKENS) {
      keys.push('max_completion_tokens');
    }
    if (input.maxOutputTokens !== null && input.maxOutputTokens > KILO_CLAMPED_TOKENS) {
      keys.push('max_output_tokens');
    }
  }
  return { keys, limit: KILO_CLAMPED_TOKENS };
}
