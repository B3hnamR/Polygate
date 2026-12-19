import { transform, type ProviderBridge } from './providers/native-transform';
import type { ModelGrantKind } from './types';

const AUTO_RE = /^auto(:|$)/;

function isPlainObject(v: unknown): v is Record<string, any> {
  return !!v && typeof v === 'object' && !Array.isArray(v);
}

function callKeys(request: object, bridge?: ProviderBridge) {
  if (!bridge) return null;
  const invalid = () => Error('Invalid native keys policy result.');
  return { result: transform(request, bridge, invalid), invalid };
}

export function grantKindPolicy(
  input: { hasExplicit: boolean; explicitKind?: string; grant: string },
  bridge?: ProviderBridge,
): ModelGrantKind {
  const native = callKeys(
    {
      op: 'grant_kind',
      has_explicit: input.hasExplicit,
      explicit_kind: input.explicitKind ?? null,
      grant: input.grant,
    },
    bridge,
  );
  if (native) {
    if (
      !isPlainObject(native.result) ||
      (native.result.kind !== 'qualified' && native.result.kind !== 'upstream')
    ) {
      throw native.invalid();
    }
    return native.result.kind;
  }
  if (input.hasExplicit) return input.explicitKind === 'upstream' ? 'upstream' : 'qualified';
  return input.grant.includes('/') ? 'qualified' : 'upstream';
}

export function modelAllowedPolicy(
  input: {
    model: string;
    grants: { grant: string; kind: ModelGrantKind }[];
    upstreamId?: string;
  },
  bridge?: ProviderBridge,
): boolean {
  const native = callKeys(
    {
      op: 'model_allowed',
      model: input.model,
      grants: input.grants,
      upstream_id: input.upstreamId ?? null,
    },
    bridge,
  );
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.allowed !== 'boolean') {
      throw native.invalid();
    }
    return native.result.allowed;
  }
  return (
    !input.grants.length ||
    AUTO_RE.test(input.model) ||
    input.grants.some(g =>
      g.kind === 'qualified' ? g.grant === input.model : g.grant === input.upstreamId,
    )
  );
}

export function validateWholePolicy(
  input: { raw: unknown; lo: number; hi: number; label: string },
  bridge?: ProviderBridge,
): { ok: true; value: number | undefined } | { ok: false; error: string } {
  const blank =
    input.raw === undefined || input.raw === null || input.raw === '' || input.raw === 0;
  const n = blank ? NaN : Number(input.raw);
  const num = Number.isFinite(n) ? n : null;
  const native = callKeys(
    {
      op: 'validate_whole',
      blank,
      num,
      lo: input.lo,
      hi: input.hi,
      label: input.label,
    },
    bridge,
  );
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.ok !== 'boolean') {
      throw native.invalid();
    }
    if (!native.result.ok) {
      if (typeof native.result.error !== 'string') throw native.invalid();
      return { ok: false, error: native.result.error };
    }
    if (native.result.value === null) return { ok: true, value: undefined };
    if (typeof native.result.value !== 'number') throw native.invalid();
    return { ok: true, value: native.result.value };
  }
  if (blank) return { ok: true, value: undefined };
  if (num === null || num < input.lo || num > input.hi) {
    return { ok: false, error: `${input.label} must be between ${input.lo} and ${input.hi}` };
  }
  return { ok: true, value: Math.floor(num) };
}

export function deriveGrantKindsPolicy(
  input: {
    grants: string[];
    savedGrants: string[];
    savedKinds: Record<string, string>;
    modelIds: string[];
    upstreamIds: string[];
  },
  bridge?: ProviderBridge,
): Record<string, ModelGrantKind> {
  const native = callKeys(
    {
      op: 'derive_grant_kinds',
      grants: input.grants,
      saved_grants: input.savedGrants,
      saved_kinds: input.savedKinds,
      model_ids: input.modelIds,
      upstream_ids: input.upstreamIds,
    },
    bridge,
  );
  if (native) {
    if (!isPlainObject(native.result) || !isPlainObject(native.result.kinds)) {
      throw native.invalid();
    }
    const out: Record<string, ModelGrantKind> = {};
    for (const [k, v] of Object.entries(native.result.kinds)) {
      if (v !== 'qualified' && v !== 'upstream') throw native.invalid();
      out[k] = v;
    }
    return out;
  }
  const savedSet = new Set(input.savedGrants);
  const modelSet = new Set(input.modelIds);
  const upstreamSet = new Set(input.upstreamIds);
  return Object.fromEntries(
    input.grants.map(grant => {
      const kind: ModelGrantKind = savedSet.has(grant)
        ? grantKindPolicy({
            hasExplicit: Object.hasOwn(input.savedKinds, grant),
            explicitKind: input.savedKinds[grant],
            grant,
          })
        : modelSet.has(grant)
          ? 'qualified'
          : upstreamSet.has(grant)
            ? 'upstream'
            : grant.includes('/')
              ? 'qualified'
              : 'upstream';
      return [grant, kind];
    }),
  );
}
