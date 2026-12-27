import type {ProviderBridge} from '../native-transform';
import {nativeList,nativeString} from './policy';
import defaults from '../../../shared/providers/freebuff/catalog-defaults.json';
/**
 * Freebuff model catalog, availability windows, fallback chain routing,
 * and v0.2.39 catalog metadata.
 */
import crypto from 'node:crypto';

export const ROOT_AGENT_ID = 'base2-free';
export const CATALOG_ROOT_AGENT_ID = defaults.agent;
export const DEFAULT_FREEBUFF_MODEL = defaults.defaultModel;
export const DEFAULT_CLI_VERSION = '0.2.39';

export const SUB_AGENTS: ReadonlyArray<readonly [string, string]> = [
  ['file-picker', 'google/gemini-3.1-flash-lite'],
  ['researcher-web', 'google/gemini-3.8-flash'],
  ['basher', 'google/gemini-3.8-flash'],
  ['browser-use', 'google/gemini-3.8-flash'],
];

export const DEFAULT_FALLBACK_CHAIN: readonly string[] = defaults.fallback;

export const DEEPSEEK_EXPENSIVE_WINDOW_UTC: readonly [number, number] = [0, 10];

const EFFORTS_GLM = ['low', 'high', 'max'] as const;
const EFFORTS_FULL = ['low', 'medium', 'high', 'xhigh', 'max'] as const;
const EFFORTS_MUSE = ['minimal', 'low', 'medium', 'high', 'xhigh'] as const;

export type FreebuffAvailability = 'always' | 'off_peak_only' | 'deployment_hours' | string;

export type FreebuffModelStatic = {
  id: string;
  displayName?: string;
  agent: string;
  premium: boolean;
  multimodal: boolean;
  available: boolean;
  availability: FreebuffAvailability;
  contextWindow?: number;
  efforts: string[] | null;
  defaultEffort?: string;
  fallback: string | null;
};

export type FreebuffModelMeta = FreebuffModelStatic & {
  displayName: string;
  contextWindow: number;
  availableNow: boolean;
  availableAt: string | null;
  source?: 'compiled' | 'live';
  catalogKey?: string;
  access?: 'open' | 'locked';
  priceFreebucks?: number | null;
  badges?: Array<{ kind: string; label: string; tooltip?: string; tone?: string }>;
};

export interface LiveCatalogRowInput {
  key: string;
  handle: string;
  displayName: string;
  tagline: string;
  warning?: string;
  badges: Array<{ kind: string; label: string; tooltip?: string; tone?: string; besideName?: boolean }>;
  multimodal: boolean;
  premium: boolean;
  dataUse: 'service' | 'training';
  access: 'open' | 'locked';
  lockedLabel?: string;
  efforts?: string[];
  defaultEffort?: string;
  reasoningEffort?: string;
  contextWindow?: number;
  legacyDigests?: string[];
}

/** Static 20-model baseline catalog from Freebuff-2API (preserving test & fallback invariants). */
export const FREEBUFF_MODELS: readonly FreebuffModelStatic[] = defaults.models;

/** Newer CLI v0.2.39 models available when using the modern catalog or direct bearer admission. */
export const FREEBUFF_CLI_COMPILED_EXTRAS: readonly FreebuffModelStatic[] = defaults.extras;

const MODEL_MAP = new Map<string, FreebuffModelStatic>(
  [...FREEBUFF_MODELS, ...FREEBUFF_CLI_COMPILED_EXTRAS].map(m => [m.id, m]),
);

/** Deterministic SHA-256 hex digest matching `freebuffLegacyModelDigest` lookup conventions. */
export function freebuffLegacyModelDigest(modelId: string): string {
  return crypto.createHash('sha256').update(modelId).digest('hex');
}

export function findCompiledIdForLegacyDigests(digests?: readonly string[]): string | undefined {
  if (!digests?.length) return undefined;
  const set = new Set(digests.map(d => d.trim().toLowerCase()));
  for (const m of MODEL_MAP.values()) {
    if (set.has(freebuffLegacyModelDigest(m.id))) return m.id;
  }
  return undefined;
}

/** Beijing (UTC+8) Saturday or Sunday exempts DeepSeek expensive-window checks. */
export function isBeijingWeekend(now: Date = new Date()): boolean {
  const bj = new Date(now.getTime() + 8 * 3600_000);
  const day = bj.getUTCDay();
  return day === 0 || day === 6;
}

/** True during 00:00–10:00 UTC on Beijing weekdays. */
export function isDeepseekExpensiveWindow(now: Date = new Date()): boolean {
  if (isBeijingWeekend(now)) return false;
  const h = now.getUTCHours();
  return h >= DEEPSEEK_EXPENSIVE_WINDOW_UTC[0] && h < DEEPSEEK_EXPENSIVE_WINDOW_UTC[1];
}

/** UTC ISO timestamp for 10:00:00Z on the same UTC date. */
export function deepseekExpensiveWindowEndsAt(now: Date = new Date()): string {
  const d = new Date(Date.UTC(now.getUTCFullYear(), now.getUTCMonth(), now.getUTCDate(), 10, 0, 0, 0));
  return d.toISOString();
}

/** Evaluates an upstream availability policy at the given instant. */
export function availabilityNow(availability: FreebuffAvailability, now: Date = new Date()): boolean {
  if (availability === 'off_peak_only') return !isDeepseekExpensiveWindow(now);
  return true;
}

function toMeta(row: FreebuffModelStatic, now: Date): FreebuffModelMeta {
  const windowOk = availabilityNow(row.availability, now);
  const availableNow = row.available && windowOk;
  const availableAt =
    row.available && !windowOk && row.availability === 'off_peak_only'
      ? deepseekExpensiveWindowEndsAt(now)
      : null;
  return {
    ...row,
    displayName: row.displayName || row.id,
    contextWindow: row.contextWindow || 128000,
    efforts: row.efforts ? [...row.efforts] : null,
    availableNow,
    availableAt,
    source: 'compiled',
  };
}

/** Returns live metadata for a compiled model, or null if unknown. */
export function modelMetaFor(id: string, now: Date = new Date()): FreebuffModelMeta | null {
  const row = MODEL_MAP.get(id);
  return row ? toMeta(row, now) : null;
}

/** Lists compiled models + merged live catalog rows evaluated at `now`. */
export function listFreebuffModels(
  now: Date = new Date(),
  liveRows?: readonly LiveCatalogRowInput[],
  prices?: Record<string, number>,
  bridge?: ProviderBridge,
): FreebuffModelMeta[] {
  if (bridge) return nativeList(bridge, now, liveRows, prices);
  const seen = new Set<string>();
  const out: FreebuffModelMeta[] = [];

  if (liveRows?.length) {
    for (const row of liveRows) {
      const legacyId = findCompiledIdForLegacyDigests(row.legacyDigests);
      const id = legacyId || row.key;
      if (seen.has(id)) continue;
      seen.add(id);
      const efforts = row.efforts?.length
        ? [...row.efforts]
        : row.reasoningEffort
          ? [row.reasoningEffort]
          : null;
      out.push({
        id,
        displayName: row.displayName,
        agent: CATALOG_ROOT_AGENT_ID,
        premium: row.premium,
        multimodal: row.multimodal,
        available: row.access !== 'locked',
        availability: 'always',
        contextWindow: row.contextWindow || 128000,
        efforts,
        defaultEffort: row.defaultEffort || row.reasoningEffort,
        fallback: null,
        availableNow: row.access !== 'locked',
        availableAt: null,
        source: 'live',
        catalogKey: row.key,
        access: row.access,
        priceFreebucks: prices?.[row.key] ?? prices?.[id] ?? null,
        badges: row.badges,
      });
    }
  }

  for (const m of [...FREEBUFF_MODELS, ...FREEBUFF_CLI_COMPILED_EXTRAS]) {
    if (seen.has(m.id)) continue;
    seen.add(m.id);
    const meta = toMeta(m, now);
    if (prices && typeof prices[m.id] === 'number') {
      meta.priceFreebucks = prices[m.id];
    }
    out.push(meta);
  }
  return out;
}

/** Resolves a requested Freebuff model against availability, time windows, and fallback chain. */
export function resolveFreebuffModel(
  requested: string,
  fallbackChain: readonly string[] = DEFAULT_FALLBACK_CHAIN,
  now: Date = new Date(),
  bridge?: ProviderBridge,
): string {
  if (bridge) return nativeString(bridge, { op: "resolve", requested, chain: fallbackChain, now: now.getTime() });
  const clean = requested.trim();
  const reqMeta = clean ? modelMetaFor(clean, now) : null;
  if (reqMeta?.availableNow) return reqMeta.id;
  if (reqMeta?.fallback) {
    const fb = modelMetaFor(reqMeta.fallback, now);
    if (fb?.availableNow) return fb.id;
  }
  const chain = fallbackChain.length ? fallbackChain : DEFAULT_FALLBACK_CHAIN;
  for (const candidate of chain) {
    const meta = modelMetaFor(candidate, now);
    if (meta?.availableNow) return meta.id;
  }
  const def = modelMetaFor(DEFAULT_FREEBUFF_MODEL, now);
  if (def?.availableNow) return def.id;
  return clean || DEFAULT_FREEBUFF_MODEL;
}

/** Allowed reasoning_effort values for a model, or null if unsupported. */
export function allowedFreebuffEfforts(model: string): string[] | null {
  const meta = MODEL_MAP.get(model);
  if (meta) return meta.efforts ? [...meta.efforts] : null;
  if (model.startsWith('deepseek/') || model.startsWith('z-ai/glm') || model.startsWith('stealth/ox-alpha')) {
    return [...EFFORTS_GLM];
  }
  if (
    model.startsWith('openai/gpt-5.6') ||
    model.startsWith('openai/gpt-6') ||
    model.startsWith('google/gemini-3.8') ||
    model.startsWith('google/gemini-4') ||
    model.startsWith('anthropic/claude-') ||
    model.startsWith('fbc/claude-')
  ) {
    return [...EFFORTS_FULL];
  }
  if (model.startsWith('meta/muse-spark')) {
    return [...EFFORTS_MUSE];
  }
  return null;
}

/** Returns true if the model supports reasoning_effort. */
export function supportsFreebuffReasoning(model: string): boolean {
  return (allowedFreebuffEfforts(model)?.length ?? 0) > 0;
}

/** Returns catalog entries formatted for PolyGate's `discover()`. */
export function freebuffCatalogEntries(
  workspaceOnlyModel?: string,
  liveRows?: readonly LiveCatalogRowInput[],
  now: Date = new Date(),
  bridge?: ProviderBridge,
) {
  const wsModel = workspaceOnlyModel?.trim();
  if (wsModel) {
    return [
      {
        id: wsModel,
        name: wsModel,
        context_length: 128000,
        maxOutput: 16384,
        reasoning: supportsFreebuffReasoning(wsModel),
        tool_call: false,
        modalities: { input: ['text'] },
      },
    ];
  }
  return listFreebuffModels(now, liveRows, undefined, bridge).map(m => ({
    id: m.id,
    name: m.displayName || m.id,
    context_length: m.contextWindow || 128000,
    maxOutput: 16384,
    reasoning: (m.efforts?.length ?? 0) > 0,
    tool_call: true,
    modalities: { input: m.multimodal ? ['text', 'image'] : ['text'] },
  }));
}
