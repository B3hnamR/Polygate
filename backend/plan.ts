import { planPolicy, settings } from './state';
import {
  autoOrderIndicesPolicy,
  keyProblemPolicy,
  lacksPolicy,
  refusesImagesPolicy,
} from './plan-policy';
import { routeForProvider } from './transport';
import { modelAllowed } from './keys';
import { logEvent } from './logbook';
import type { Model, ApiKey } from './types';

// What a request asks of a model, read from the request itself. A model is skipped only when its listing says it cannot do one of these:
// an unknown ability (no information from the provider) never excludes a model, because provider metadata is not always complete or right.
export type Needs = { tools: boolean; images: boolean; tokens: number };
export const noNeeds: Needs = { tools: false, images: false, tokens: 0 };
const IMAGE_PART = new Set(['image_url', 'image', 'input_image']);
export function needsOf(chat: any): Needs {
  const messages: any[] = Array.isArray(chat?.messages) ? chat.messages : [];
  let tools = Array.isArray(chat?.tools) && chat.tools.length > 0; let images = false; let chars = tools ? JSON.stringify(chat.tools).length : 0;
  for (const m of messages) {
    if (m?.role === 'tool' || (Array.isArray(m?.tool_calls) && m.tool_calls.length)) { tools = true; if (m.tool_calls) chars += JSON.stringify(m.tool_calls).length; }
    if (typeof m?.content === 'string') chars += m.content.length;
    else if (Array.isArray(m?.content)) for (const part of m.content) { if (IMAGE_PART.has(part?.type)) images = true; else if (typeof part?.text === 'string') chars += part.text.length; }
  }
  // About four characters to a token; images are left out of the count, so a large picture does not look like a huge prompt.
  return { tools, images, tokens: Math.ceil(chars / 4) };
}
// A model that cannot see images still gets the conversation: each image becomes a short note in its place, so a picture sent earlier (or to the
// wrong model) does not make every later message of the conversation fail. `count` is how many were replaced.
export const IMAGE_NOTE = '[An image was attached here, but the model answering cannot see images.]';
export function withoutImages(chat: any): { chat: any; count: number } {
  let count = 0;
  const messages = (Array.isArray(chat?.messages) ? chat.messages : []).map((m: any) => {
    if (!Array.isArray(m?.content) || !m.content.some((p: any) => IMAGE_PART.has(p?.type))) return m;
    return { ...m, content: m.content.map((p: any) => IMAGE_PART.has(p?.type) ? (count++, { type: 'text', text: IMAGE_NOTE }) : p) };
  });
  return { chat: count ? { ...chat, messages } : chat, count };
}
// A provider's way of saying the model takes no images (OpenRouter-style routing, OpenAI-compatible servers, and plain wording).
export function refusesImages(status: number, message: string) {
  return refusesImagesPolicy(status, message, planPolicy);
}
const k = (n: number) => n >= 10000 ? Math.round(n / 1000).toLocaleString() + 'k' : n.toLocaleString();
export function lacks(m: Model, n: Needs): { short: string; long: string } | undefined {
  const code = lacksPolicy(
    {
      needsTools: n.tools,
      needsImages: n.images,
      needsTokens: n.tokens,
      modelTools: m.tools ?? null,
      modelImages: m.images ?? null,
      modelContext: m.context || 0,
    },
    planPolicy,
  );
  if (code === 'no_tools') return { short: 'no tool support', long: 'the request needs tool support and this model is listed without it' };
  if (code === 'text_only') return { short: 'text only', long: 'the request has an image and this model is listed as text only' };
  if (code === 'context_small') return { short: 'context too small', long: `the request is about ${k(n.tokens)} tokens and this model's context is ${k(m.context)}` };
  return undefined;
}
export const autoOrder = (requested: string, ranked: Model[]) =>
  autoOrderIndicesPolicy(
    requested,
    ranked.map(m => ({ reasoning: Boolean(m.reasoning), score: m.score || 0, latency: m.latency || 0 })),
    planPolicy,
  ).map(i => ranked[i]);
export const keyProblem = (key: ApiKey, now = Date.now()) => {
  const code = keyProblemPolicy(
    {
      enabled: Boolean(key.enabled),
      expiresAt: key.expiresAt ?? null,
      budget: key.budget ?? null,
      used: key.used || 0,
      now,
    },
    planPolicy,
  );
  if (code === 'disabled') return 'it is switched off';
  if (code === 'expired') return 'it has expired';
  if (code === 'budget_exhausted') return 'its token budget is used up';
  return '';
};
const clock = (t: number) => new Date(t).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });

// ---- one decision for a model, used by real requests and by the preview alike
export type Verdict = { ok: boolean; reason: string; short: string; via?: string };
// `capability` says whether a model that is listed as unable to do what the request needs is excluded (true for automatic choices, false for a
// model the user named, which is tried anyway and only noted).
export function judge(m: Model, key: ApiKey | undefined, needs: Needs, capability: boolean): Verdict {
  const p = settings.providers.find(x => x.id === m.providerId);
  if (!p || !p.enabled) return { ok: false, short: 'provider off', reason: 'its provider is switched off or removed' };
  if (m.state === 'unavailable') return { ok: false, short: 'unavailable', reason: m.error ? `it is marked unavailable (${m.error.slice(0, 90)})` : 'it is marked unavailable' };
  if (m.cooldownUntil > Date.now()) return { ok: false, short: 'resting', reason: `it is resting until ${clock(m.cooldownUntil)}` };
  if (key && !modelAllowed(key, m.id)) return { ok: false, short: 'key not allowed', reason: 'this client key does not allow that model' };
  const why = lacks(m, needs);
  if (why && capability) return { ok: false, short: why.short, reason: why.long };
  try { const route = routeForProvider(p, m.id, true); return { ok: true, short: '', reason: why ? `eligible, but ${why.long}; it is tried anyway because it was named` : 'eligible', via: route.name }; }
  catch (e: any) { return { ok: false, short: 'route unavailable', reason: `its configured route is unavailable: ${String(e?.message || e).replace(/\s*Change them on the Providers page\.?$/, '').slice(0, 220)}` }; }
}
export type Selection = { picked: Model[]; rows: { m: Model; v: Verdict }[]; fallback?: 'capability' };
// The first `limit` models of an automatic list that can take the request, in order: not resting, allowed for the key, able to do what the request
// needs, and with a route that would really be used. The whole list is searched, however long, so the choice never depends on how much is displayed:
// a capable model at position 200 is found. The models passed over on the way are in `rows` with their reason; `extra` more are judged after the
// limit is reached so a preview can show what comes next.
// When none passes only because of capability, the best ones are tried as they are: the listing may be wrong, and a refusal then costs one attempt.
// With `lastResort` (real requests) the first models are tried even when none passes at all, so the request fails with the real reason, not silently.
export function select(list: Model[], limit: number, key: ApiKey | undefined, needs: Needs, opts: { extra?: number; lastResort?: boolean } = {}): Selection {
  const { extra = 0, lastResort = false } = opts;
  const rows: Selection['rows'] = []; const picked: Model[] = []; let after = 0;
  for (const m of list) {
    if (picked.length >= limit) { if (after >= extra) break; after++; }
    const v = judge(m, key, needs, true); rows.push({ m, v });
    if (v.ok && picked.length < limit) picked.push(m);
  }
  if (picked.length) return { picked, rows };
  if (rows.some(r => !r.v.ok && lacks(r.m, needs))) {
    const alt: Model[] = [];
    for (const m of list) { if (alt.length >= limit) break; if (judge(m, key, needs, false).ok) alt.push(m); }
    if (alt.length) return { picked: alt, rows, fallback: 'capability' };
  }
  return { picked: lastResort ? list.slice(0, limit) : [], rows };
}
// The real-request form: the chosen models, and the models passed over before the last of them, named in `skipped` as `model (why)`. A long list is
// cut after the first few so the answer's header stays small.
const NAMED_SKIPS = 10;
export function pickFrom(list: Model[], limit: number, key: ApiKey | undefined, needs: Needs, skipped: string[]): Model[] {
  const s = select(list, limit, key, needs, { lastResort: true });
  if (s.fallback === 'capability') { logEvent('warn', 'requests', `No model is listed as able to handle this request (${s.rows.filter(r => !r.v.ok).slice(0, 3).map(r => `${r.m.id}: ${r.v.short}`).join(', ')}); trying the best ones anyway`); return s.picked; }
  const last = s.picked.length ? Math.max(...s.picked.map(m => list.indexOf(m))) : -1;
  const passed = s.rows.filter(r => !r.v.ok && list.indexOf(r.m) < last).map(r => `${r.m.id} (${r.v.short})`);
  skipped.push(...passed.slice(0, NAMED_SKIPS)); if (passed.length > NAMED_SKIPS) skipped.push(`+${passed.length - NAMED_SKIPS} more`);
  return s.picked;
}
