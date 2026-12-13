// WorkBuddy AI's live catalog, and how Polygate turns it into models.
//
// The desktop client reads GET /v3/config (an account token and its User-Agent) for the product
// configuration: every model with its credit multiplier, the "Pro Only" paywall tier, and the
// time-boxed "Free now" promotions. Polygate reads the same document, so what it lists is what the
// account can really use right now, and nothing here needs editing by hand when WorkBuddy changes it.
//
// Classification of one catalog model:
//   premium  in an enabled paywall tier (accessMode "paywall"): not usable even with credits. Not added at all.
//   free     an active promotion with factor 0 covers it, or its own multiplier is x0.00. Free while the
//            daily complimentary allowance lasts; after that WorkBuddy answers code 6004.
//   credit   a positive multiplier and no paywall: costs credits.
//   skipped  not a chat model (video/audio generation, a model the user added to the client, no credit figure).
//   image    a text-to-image model (tag "text-to-image") that the image endpoint routes: offered for
//            /v1/images/generations only, billed per image (usage.credit), never picked for chat.
//
// Each free model gets a twin that costs credits. A chain named after the model tries the free variant
// first and moves to the twin when the free allowance is used up; "<model>-free" is the free variant alone
// and never spends credits; "<model>-credit" is the twin alone.

import { readFileSync, readdirSync, existsSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { homedir } from 'node:os';

export const FREE_SUFFIX = '-free';
export const CREDIT_SUFFIX = '-credit';
const NON_CHAT_TAGS = /image|video|audio|speech|embed|rerank/i;
/** The catalog tag of a text-to-image model: served by /v2/images/generations (WorkBuddy's ImageGen tool), not chat. */
export const IMAGE_TAG = 'text-to-image';
/** Catalog ids the image endpoint is known to route (the server says "route config not found" for the rest). */
const IMAGE_MODEL_IDS = /^(hy-image-[\d.]+)$/;

/** The parts of GET /v3/config Polygate reads. */
export type WbProductConfig = { models?: any[]; modelTiers?: any[]; modelPromotions?: any[]; date?: string };

export type WbPlan = 'premium' | 'free' | 'credit' | 'image' | 'skipped';

/** One catalog model after classification, before Polygate ids are assigned. */
export type WbClassified = {
  id: string;
  name: string;
  plan: WbPlan;
  /** Credit multiplier as a number; 0 for free, NaN when the catalog has no usable figure. */
  credits: number;
  reason: string;
  context: number;
  output: number;
  reasoning: boolean;
  tools: boolean;
  images: boolean;
  promotion?: { id: string; until: number };
};

/** A model Polygate will add, with the Polygate ids it and its twin get. */
export type WbImportRow = {
  /** Polygate model id, "workbuddy/<upstream>[-free|-credit]". */
  id: string;
  /** What is sent upstream. */
  upstreamId: string;
  name: string;
  plan: 'free' | 'credit' | 'image';
  credits: number;
  reason: string;
  context: number;
  output: number;
  reasoning: boolean;
  tools: boolean;
  images: boolean;
  promotion?: { id: string; until: number };
  /** Set on the free variant: the id of the credit twin. */
  twinId?: string;
  /** Set on a twin: the id of the free variant it backs up. */
  freeId?: string;
  /** The catalog model this row came from (its own id, which may differ from upstreamId). */
  catalogId: string;
};

/** A chain Polygate manages for a free/credit pair. */
export type WbAutoChain = { name: string; models: string[]; freeUpstreamId: string };

export type WbImportPlan = {
  rows: WbImportRow[];
  chains: WbAutoChain[];
  excluded: { id: string; name: string; plan: 'premium' | 'skipped'; reason: string }[];
};

export function parseCredits(raw: unknown): number {
  if (typeof raw === 'number') return Number.isFinite(raw) ? raw : NaN;
  if (typeof raw !== 'string') return NaN;
  const m = /^x?\s*(\d+(?:\.\d+)?)\s*(?:credits)?$/i.exec(raw.trim());
  return m ? Number(m[1]) : NaN;
}

// "2026-12-15T00:00:00+08:00" → ms. The catalog gives an offset, so Date.parse is exact; a bare date
// is read as that day's start in the catalog's zone (Asia/Shanghai, UTC+8, no DST) when the document says so.
export function parseScheduleTime(val: unknown, timezone?: string): number {
  if (typeof val !== 'string' || !val.trim()) return 0;
  if (/[zZ]|[+-]\d{2}:?\d{2}$/.test(val)) { const ms = Date.parse(val); return Number.isFinite(ms) ? ms : 0; }
  const m = /^(\d{4})-(\d{2})-(\d{2})(?:[T ](\d{2}):(\d{2})(?::(\d{2}))?)?/.exec(val);
  if (!m) { const ms = Date.parse(val); return Number.isFinite(ms) ? ms : 0; }
  const offsetMin = /shanghai|\+08:?00/i.test(timezone || '') ? 8 * 60 : 0;
  return Date.UTC(+m[1], +m[2] - 1, +m[3], +(m[4] || 0), +(m[5] || 0), +(m[6] || 0)) - offsetMin * 60_000;
}

function activePromotion(modelId: string, promotions: any[], now: number) {
  for (const p of promotions) {
    if (!p || p.enabled === false || !Array.isArray(p.modelIds) || !p.modelIds.includes(modelId)) continue;
    const factor = p.discount?.factor;
    const discounted = p.discount?.discountedCredits;
    const free = factor === 0 || discounted === 0 || /^x?0(?:\.0+)?$/i.test(String(discounted ?? ''));
    if (!free) continue;
    const from = parseScheduleTime(p.schedule?.validFrom, p.schedule?.timezone);
    const until = parseScheduleTime(p.schedule?.validUntil, p.schedule?.timezone);
    if (from && now < from) continue;
    // No end date means the promotion runs until the catalog drops it.
    if (until && now >= until) continue;
    return { id: String(p.id || ''), until };
  }
  return undefined;
}

function paywallIds(tiers: any[]): Set<string> {
  const ids = new Set<string>();
  for (const t of tiers) {
    if (!t || t.enabled === false) continue;
    if (String(t.accessMode || '').toLowerCase() !== 'paywall') continue;
    for (const id of Array.isArray(t.modelIds) ? t.modelIds : []) if (typeof id === 'string') ids.add(id);
  }
  return ids;
}

/** Why a catalog entry is not a chat model Polygate can bill per token, or undefined when it is one. */
function notChatBecause(m: any): string | undefined {
  if (typeof m?.id !== 'string' || !m.id.trim()) return 'No model id';
  if (m.id.startsWith('custom')) return 'A model added in the WorkBuddy client';
  if (m.videoGeneration) return 'Video generation';
  const tags = Array.isArray(m.tags) ? m.tags.map((t: unknown) => String(t)) : [];
  if (tags.some((t: string) => NON_CHAT_TAGS.test(t))) {
    // A text-to-image model is offered as an image model when the image endpoint routes it; anything else
    // (video, audio, embedding, or an image model the endpoint does not know) is left out.
    if (tags.includes(IMAGE_TAG)) return IMAGE_MODEL_IDS.test(m.id) ? undefined : `Image model ${m.id} is not routed by the image endpoint`;
    return `Not a chat model (${tags.find((t: string) => NON_CHAT_TAGS.test(t))})`;
  }
  // Without a credit multiplier a model is not billed per token (an alias, or a media model).
  if (m.credits === undefined || m.credits === null) return 'No credit multiplier';
  return undefined;
}

const label = (m: any) => String(m.name || m.id);
const tagsOf = (m: any) => (Array.isArray(m?.tags) ? m.tags.map((t: unknown) => String(t)) : []);

/** Classifies every catalog model. Pure: the same document and clock give the same answer. */
export function classifyWorkbuddyCatalog(doc: WbProductConfig | null | undefined, now = Date.now()): WbClassified[] {
  const models = Array.isArray(doc?.models) ? doc!.models : [];
  const promotions = Array.isArray(doc?.modelPromotions) ? doc!.modelPromotions : [];
  const paywall = paywallIds(Array.isArray(doc?.modelTiers) ? doc!.modelTiers : []);
  const out: WbClassified[] = [];
  const seen = new Set<string>();
  for (const m of models) {
    if (!m || typeof m !== 'object' || typeof m.id !== 'string' || !m.id.trim() || seen.has(m.id)) continue;
    seen.add(m.id);
    const credits = parseCredits(m.credits);
    const base = {
      id: m.id,
      name: label(m),
      credits,
      context: Number(m.maxInputTokens) > 0 ? Number(m.maxInputTokens) : 0,
      output: Number(m.maxOutputTokens) > 0 ? Number(m.maxOutputTokens) : 0,
      reasoning: !!m.supportsReasoning,
      tools: m.supportsToolCall !== false,
      images: !!m.supportsImages,
    };
    const notChat = notChatBecause(m);
    if (notChat) { out.push({ ...base, plan: 'skipped', reason: notChat }); continue; }
    // A text-to-image model is billed per image (the endpoint reports usage.credit), never per token, and is
    // never free or "Pro Only" in the catalog; it is offered as is.
    if (tagsOf(m).includes(IMAGE_TAG)) {
      if (paywall.has(m.id)) { out.push({ ...base, plan: 'premium', reason: 'Pro Only: not usable even with credits' }); continue; }
      out.push({ ...base, plan: 'image', credits: NaN, reason: 'Image generation (billed per image by WorkBuddy)' });
      continue;
    }
    if (paywall.has(m.id)) {
      out.push({ ...base, plan: 'premium', reason: 'Pro Only: not usable even with credits' });
      continue;
    }
    const promo = activePromotion(m.id, promotions, now);
    if (credits === 0) {
      out.push({ ...base, plan: 'free', reason: 'Free (x0.00 in the catalog)', ...(promo ? { promotion: promo } : {}) });
      continue;
    }
    if (promo) {
      const until = promo.until ? ` until ${new Date(promo.until).toDateString()}` : '';
      out.push({ ...base, plan: 'free', credits: 0, reason: `Free now${until} (normally x${credits})`, promotion: promo });
      continue;
    }
    if (!(credits > 0)) {
      out.push({ ...base, plan: 'skipped', reason: 'No credit multiplier' });
      continue;
    }
    out.push({ ...base, plan: 'credit', reason: `Credits x${credits}` });
  }
  return out;
}

/**
 * The credit twin of a free model: the same display name on a credit model first ("Deepseek-V4.1-Flash"
 * → deepseek-v4.1-flash-sg), then the id without its "-free" marker when that is a credit model
 * (hy4flash-free → hy4flash), and otherwise the free model's own id — the free variant is the same
 * endpoint billed at x0.00, so once the allowance is gone the very same request costs credits.
 */
export function twinFor(free: WbClassified, all: WbClassified[]): { upstreamId: string; model: WbClassified } {
  const sameName = all.find((m) => m.plan === 'credit' && m.id !== free.id && m.name.toLowerCase() === free.name.toLowerCase());
  if (sameName) return { upstreamId: sameName.id, model: sameName };
  if (/-free$/.test(free.id)) {
    const base = all.find((m) => m.id === free.id.replace(/-free$/, ''));
    if (base && base.plan === 'credit') return { upstreamId: base.id, model: base };
  }
  return { upstreamId: free.id, model: free };
}

const PROTOCOL_PREFIX = /^workbuddy\//;

/** Everything Polygate will add for one catalog: model rows, the free→credit chains, and what was left out. */
export function planWorkbuddyImport(classified: WbClassified[], providerId: string): WbImportPlan {
  const rows: WbImportRow[] = [];
  const chains: WbAutoChain[] = [];
  const excluded: WbImportPlan['excluded'] = [];
  const free = classified.filter((m) => m.plan === 'free');
  const twinUpstream = new Map<string, WbClassified>();
  for (const f of free) twinUpstream.set(f.id, twinFor(f, classified).model);

  for (const m of classified) {
    if (m.plan === 'premium' || m.plan === 'skipped') { excluded.push({ id: m.id, name: m.name, plan: m.plan, reason: m.reason }); continue; }
    const common = { credits: m.credits, reason: m.reason, context: m.context, output: m.output, reasoning: m.reasoning, tools: m.tools, images: m.images, catalogId: m.id, ...(m.promotion ? { promotion: m.promotion } : {}) };
    if (m.plan === 'image') {
      // One image model under its catalog id: no free variant, no twin, no chain (it is billed per image).
      rows.push({ ...common, id: providerId + '/' + m.id, upstreamId: m.id, name: m.name, credits: 0, plan: 'image' });
      continue;
    }
    if (m.plan === 'free') {
      const twin = twinUpstream.get(m.id)!;
      const freeId = freeVariantId(providerId, m.id);
      const creditId = creditVariantId(providerId, m.id);
      rows.push({ ...common, id: freeId, upstreamId: m.id, name: m.name + ' (Free)', plan: 'free', twinId: creditId });
      // The twin is named for what it is: the same model once the free allowance is spent, on credits.
      rows.push({ ...common, id: creditId, upstreamId: twin.id, name: m.name + ' (Credits after free)', credits: twin.credits, reason: twin.reason, context: twin.context || m.context, output: twin.output || m.output, reasoning: twin.reasoning, tools: twin.tools, images: twin.images, catalogId: twin.id, promotion: undefined, plan: 'credit', freeId });
      // The chain is named after the catalog model so the client asks for "<model>" and gets free first, credits second.
      chains.push({ name: m.id, models: [freeId, creditId], freeUpstreamId: m.id });
      continue;
    }
    // A credit model that is some free model's twin is already there as that free model's "<id>-credit" row.
    if ([...twinUpstream.values()].some((t: WbClassified) => t.id === m.id)) continue;
    rows.push({ ...common, id: providerId + '/' + m.id, upstreamId: m.id, name: m.name, plan: 'credit' });
  }
  return { rows, chains, excluded };
}

/** Polygate model ids for the free variant, the credit twin, and the chain of one free catalog model.
 *  A catalog id that already ends in "-free" (hy4flash-free) does not get a second "-free". */
export const freeVariantId = (providerId: string, upstreamId: string) => providerId + '/' + upstreamId + (upstreamId.endsWith(FREE_SUFFIX) ? '' : FREE_SUFFIX);
export const creditVariantId = (providerId: string, upstreamId: string) => providerId + '/' + upstreamId + CREDIT_SUFFIX;
export const stripProvider = (id: string) => id.replace(PROTOCOL_PREFIX, '');

/** Reads the newest product configuration the WorkBuddy desktop client cached on this machine, if any. */
export function readLocalWorkbuddySnapshot(): WbProductConfig | null {
  const dir = join(homedir(), '.workbuddy-ai', 'product-snapshots');
  try {
    if (!existsSync(dir)) return null;
    const files = readdirSync(dir).filter((f) => /^acc-product-config-v3-.*\.json$/.test(f));
    if (!files.length) return null;
    files.sort((a, b) => statSync(join(dir, b)).mtimeMs - statSync(join(dir, a)).mtimeMs);
    const doc = JSON.parse(readFileSync(join(dir, files[0]), 'utf8'));
    const data = doc?.data && typeof doc.data === 'object' ? doc.data : doc;
    return Array.isArray(data?.models) ? data : null;
  } catch {
    return null;
  }
}

/** The local snapshot is only a fallback when WorkBuddy cannot be asked; it is at most a day old. */
export const SNAPSHOT_MAX_AGE_MS = 36 * 3600_000;
export function snapshotIsFresh(doc: WbProductConfig | null, now = Date.now()): boolean {
  if (!doc?.date) return false;
  const at = Date.parse(doc.date);
  return Number.isFinite(at) && now - at < SNAPSHOT_MAX_AGE_MS;
}
