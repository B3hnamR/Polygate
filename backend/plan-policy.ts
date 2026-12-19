import { transform, type ProviderBridge } from './providers/native-transform';

export type LacksCode = 'no_tools' | 'text_only' | 'context_small' | null;
export type KeyProblemCode = 'disabled' | 'expired' | 'budget_exhausted' | null;

const LACKS_CODES = new Set(['no_tools', 'text_only', 'context_small']);
const KEY_CODES = new Set(['disabled', 'expired', 'budget_exhausted']);
const IMAGE_MIME = /\bimage\/[\w.+-]+|\b(?:file|image|mime) (?:type|format)s?\b/i;
const IMAGE_UNSUP =
  /no endpoints? found that supports? image input\b|does not support (?:images\b|image input\b|vision\b)|images? (?:input )?(?:is |are )?not supported\b|image_url (?:is )?not supported\b|not a multimodal model\b|model does not accept images\b/i;

function isPlainObject(v: unknown): v is Record<string, any> {
  return !!v && typeof v === 'object' && !Array.isArray(v);
}

function callPlan(request: object, bridge?: ProviderBridge) {
  if (!bridge) return null;
  const invalid = () => Error('Invalid native plan policy result.');
  return { result: transform(request, bridge, invalid), invalid };
}

export function refusesImagesPolicy(
  status: number,
  message: string,
  bridge?: ProviderBridge,
): boolean {
  const safeStatus = Number.isInteger(status) && status >= 0 && status <= 65535 ? status : 0;
  const native = callPlan({ op: 'refuses_images', status: safeStatus, message }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.refused !== 'boolean') throw native.invalid();
    return native.result.refused;
  }
  if (safeStatus < 400 || safeStatus >= 500) return false;
  if (IMAGE_MIME.test(message)) return false;
  return IMAGE_UNSUP.test(message);
}

export function lacksPolicy(
  input: {
    needsTools: boolean;
    needsImages: boolean;
    needsTokens: number;
    modelTools: boolean | null;
    modelImages: boolean | null;
    modelContext: number;
  },
  bridge?: ProviderBridge,
): LacksCode {
  const native = callPlan({ op: 'lacks', ...input }, bridge);
  if (native) {
    if (
      !isPlainObject(native.result) ||
      (native.result.code !== null && !LACKS_CODES.has(native.result.code))
    ) {
      throw native.invalid();
    }
    return native.result.code;
  }
  if (input.needsTools && input.modelTools === false) return 'no_tools';
  if (input.needsImages && input.modelImages === false) return 'text_only';
  if (input.needsTokens > 0 && input.modelContext > 0 && input.needsTokens > input.modelContext) {
    return 'context_small';
  }
  return null;
}

export function keyProblemPolicy(
  input: {
    enabled: boolean;
    expiresAt: number | null;
    budget: number | null;
    used: number;
    now: number;
  },
  bridge?: ProviderBridge,
): KeyProblemCode {
  const native = callPlan({ op: 'key_problem', ...input }, bridge);
  if (native) {
    if (
      !isPlainObject(native.result) ||
      (native.result.code !== null && !KEY_CODES.has(native.result.code))
    ) {
      throw native.invalid();
    }
    return native.result.code;
  }
  if (!input.enabled) return 'disabled';
  if (input.expiresAt && input.expiresAt <= input.now) return 'expired';
  if (input.budget && input.used >= input.budget) return 'budget_exhausted';
  return null;
}

export function autoOrderIndicesPolicy(
  requested: string,
  candidates: Array<{ reasoning: boolean; score: number; latency: number }>,
  bridge?: ProviderBridge,
): number[] {
  const native = callPlan({ op: 'auto_order', requested, candidates }, bridge);
  if (native) {
    const idx = native.result?.indices;
    if (
      !isPlainObject(native.result) ||
      !Array.isArray(idx) ||
      idx.some((i: unknown) => !Number.isInteger(i) || (i as number) < 0 || (i as number) >= candidates.length)
    ) {
      throw native.invalid();
    }
    return idx as number[];
  }
  const indices = candidates.map((_, i) => i);
  if (requested === 'auto:smart') {
    return indices.filter(i => candidates[i].reasoning || candidates[i].score >= 65);
  }
  if (requested === 'auto:fast') {
    return indices.sort((a, b) => (candidates[a].latency || 1e9) - (candidates[b].latency || 1e9));
  }
  return indices;
}
