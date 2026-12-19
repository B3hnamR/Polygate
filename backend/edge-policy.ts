import { transform, type ProviderBridge } from './providers/native-transform';

export const DAY_SEC = 86_400;
export const MAX_CHAIN_STEPS = 8;
export const AUTO_CHAIN_STEPS = ['auto', 'auto:smart', 'auto:fast'];
export const CORE_TOOL_NAMES = new Set([
  'bash',
  'shell',
  'read',
  'edit',
  'write',
  'glob',
  'grep',
  'list',
  'patch',
  'apply_patch',
  'multiedit',
  'webfetch',
  'websearch',
  'codesearch',
  'task',
  'todowrite',
  'todoread',
  'skill',
  'question',
  'lsp',
  'batch',
  'invalid',
]);

const FREE_LIMIT = /FreeUsageLimit|Free usage limit/i;
const CHAIN_NAME = /^[a-z0-9][a-z0-9._-]{0,39}$/;

function isPlainObject(v: unknown): v is Record<string, any> {
  return !!v && typeof v === 'object' && !Array.isArray(v);
}

function callEdge(request: object, bridge?: ProviderBridge) {
  if (!bridge) return null;
  const invalid = () => Error('Invalid native edge policy result.');
  return { result: transform(request, bridge, invalid), invalid };
}

export function exhaustionDecisionPolicy(
  input: { status: number; seconds: number; text: string; now: number },
  bridge?: ProviderBridge,
): { exhausted: boolean; until: number | null; seconds: number | null } {
  const status = Number.isInteger(input.status) && input.status >= 0 && input.status <= 65535 ? input.status : 0;
  const seconds = Number.isFinite(input.seconds) ? Math.trunc(input.seconds) : 0;
  const native = callEdge({ op: 'exhaustion', status, seconds, text: input.text, now: input.now }, bridge);
  if (native) {
    const r = native.result;
    if (
      !isPlainObject(r) ||
      typeof r.exhausted !== 'boolean' ||
      (r.exhausted && (typeof r.until !== 'number' || typeof r.seconds !== 'number')) ||
      (!r.exhausted && (r.until !== null || r.seconds !== null))
    ) {
      throw native.invalid();
    }
    return r as { exhausted: boolean; until: number | null; seconds: number | null };
  }
  if (status !== 429 || !FREE_LIMIT.test(input.text) || seconds <= 0) {
    return { exhausted: false, until: null, seconds: null };
  }
  const capped = Math.min(seconds, DAY_SEC);
  return { exhausted: true, until: input.now + capped * 1000, seconds: capped };
}

export function toolTrimPolicy(
  toolNames: string[],
  required: string[],
  bridge?: ProviderBridge,
): { trim: boolean; keepIndices: number[]; dropped: string[] } {
  const native = callEdge({ op: 'tool_trim', toolNames, required }, bridge);
  if (native) {
    const r = native.result;
    if (
      !isPlainObject(r) ||
      typeof r.trim !== 'boolean' ||
      !Array.isArray(r.keepIndices) ||
      !Array.isArray(r.dropped) ||
      r.keepIndices.some((i: unknown) => !Number.isInteger(i) || (i as number) < 0 || (i as number) >= toolNames.length)
    ) {
      throw native.invalid();
    }
    return r as { trim: boolean; keepIndices: number[]; dropped: string[] };
  }
  const req = new Set(required);
  const keepIndices: number[] = [];
  const dropped: string[] = [];
  const keptNames = new Set<string>();
  for (let i = 0; i < toolNames.length; i++) {
    const name = toolNames[i];
    if (CORE_TOOL_NAMES.has(name) || req.has(name)) {
      keepIndices.push(i);
      keptNames.add(name);
    } else {
      dropped.push(name);
    }
  }
  for (const name of req) {
    if (!keptNames.has(name)) return { trim: false, keepIndices: [], dropped: [] };
  }
  if (!keepIndices.length || keepIndices.length === toolNames.length) {
    return { trim: false, keepIndices: [], dropped: [] };
  }
  return { trim: true, keepIndices, dropped };
}

export type ChainValidationResult =
  | { ok: true; code: null; step: null; name: string; steps: string[]; description: string | null }
  | {
      ok: false;
      code:
        | 'invalid_name'
        | 'reserved_auto'
        | 'collides_model'
        | 'collides_chain'
        | 'empty_steps'
        | 'too_many_steps'
        | 'unknown_step'
        | 'duplicate_step'
        | 'invalid_enabled';
      step: string | null;
      name: null;
      steps: string[];
      description: null;
    };

const CHAIN_CODES = new Set([
  'invalid_name',
  'reserved_auto',
  'collides_model',
  'collides_chain',
  'empty_steps',
  'too_many_steps',
  'unknown_step',
  'duplicate_step',
  'invalid_enabled',
]);

export function validateChainPolicy(
  input: {
    name: string;
    collidesModel: boolean;
    collidesChain: boolean;
    steps: string[];
    knownMask: boolean[];
    description: string;
    enabledValid: boolean;
  },
  bridge?: ProviderBridge,
): ChainValidationResult {
  const native = callEdge({ op: 'validate_chain', ...input }, bridge);
  if (native) {
    const r = native.result;
    if (
      !isPlainObject(r) ||
      typeof r.ok !== 'boolean' ||
      !Array.isArray(r.steps) ||
      (!r.ok && !CHAIN_CODES.has(r.code)) ||
      (r.ok && (typeof r.name !== 'string' || r.code !== null))
    ) {
      throw native.invalid();
    }
    return r as ChainValidationResult;
  }
  const fail = (
    code: Extract<ChainValidationResult, { ok: false }>['code'],
    step: string | null = null,
  ): ChainValidationResult => ({ ok: false, code, step, name: null, steps: [], description: null });

  if (!CHAIN_NAME.test(input.name)) return fail('invalid_name');
  if (input.name === 'auto') return fail('reserved_auto');
  if (input.collidesModel) return fail('collides_model');
  if (input.collidesChain) return fail('collides_chain');
  if (!input.steps.length) return fail('empty_steps');
  if (input.steps.length > MAX_CHAIN_STEPS) return fail('too_many_steps');
  if (input.knownMask.length !== input.steps.length) return fail('unknown_step', input.steps[0] ?? null);
  const steps: string[] = [];
  for (let i = 0; i < input.steps.length; i++) {
    const step = input.steps[i];
    if (!AUTO_CHAIN_STEPS.includes(step) && !input.knownMask[i]) return fail('unknown_step', step);
    if (steps.includes(step)) return fail('duplicate_step', step);
    steps.push(step);
  }
  if (!input.enabledValid) return fail('invalid_enabled');
  const desc = [...input.description].slice(0, 200).join('');
  return { ok: true, code: null, step: null, name: input.name, steps, description: desc || null };
}
