import { changeModels, kiloPolicy, redactError, KILO_ID, KILO_BASE } from '../../state';
import {
  KILO_CLAMPED_TOKENS,
  filterKiloCatalogPolicy,
  isKiloAddressLimitPolicy,
  kiloClampKeysPolicy,
  normalizeKiloStatusPolicy,
} from './policy';
import { networkFetch } from '../../transport';
import { nativeSender } from '../native-transport';
import { cancellable } from '../../cancel';
import type { Provider, Model } from '../../types';
import type { GenerationAccounting } from '../../providers';
// Kilo Gateway's free tier: OpenAI-compatible, no account. Behaviour below was measured against the live service and cross-checked with other
// open clients: the catalog marks free models with a boolean `isFree`; any Authorization header is validated (even a placeholder is a 401), so none
// is sent unless the user saved a real key; an unknown or paid model answers 401 PAID_MODEL_AUTH_REQUIRED, not 404; and anonymous use has a limit per
// network address that answers every free model with 429 PROMOTION_MODEL_LIMIT_REACHED, while ordinary per-model 429s name one model.
export { KILO_ID, KILO_BASE };
// The address-wide limit has no Retry-After and no published window; one request after this pause finds out whether it has lifted.
export const KILO_LIMIT_PAUSE_MS = 30 * 60000;
// A per-model 429 usually clears within minutes (the shared free pool moves), so the first pause is short.
export const KILO_MODEL_PAUSE_MS = 2 * 60000;
const CLAMPED_TOKENS = KILO_CLAMPED_TOKENS;
const base = (p: Provider) => (p.baseUrl || KILO_BASE).replace(/\/$/, '');
const headers = (p: Provider): Record<string, string> => ({ 'content-type': 'application/json', accept: 'text/event-stream', ...(p.apiKey ? { authorization: `Bearer ${p.apiKey}` } : {}) });
// Catalog entries Polygate lists: free chat models, in the shape discover() reads.
export function freeCatalog(list: any[]) {
  return filterKiloCatalogPolicy(
    list
      .filter(x => x && typeof x.id === 'string')
      .map(x => ({
        id: x.id,
        name: typeof x.name === 'string' && x.name ? x.name : null,
        isFree: x.isFree === true,
        contextLength: Number(x.context_length) || 0,
        maxOutput: Number(x.top_provider?.max_completion_tokens) || 0,
        params: Array.isArray(x.supported_parameters)
          ? x.supported_parameters.filter((v: unknown): v is string => typeof v === 'string')
          : [],
      })),
    kiloPolicy,
  );
}
export async function kiloCatalog(p: Provider, routeId: string) {
  const url = base(p) + '/models';
  const r = await networkFetch(
    url,
    { headers: p.apiKey ? { authorization: `Bearer ${p.apiKey}` } : {}, signal: cancellable(30000) },
    routeId,
    nativeSender(url, p.apiKey || undefined),
  );
  if (!r.ok) throw new Error(`Catalog HTTP ${r.status}`);
  const data: any = await r.json(); const list = data.data || data.models;
  if (!Array.isArray(list)) throw new Error('Catalog response has no model list');
  if(list.some(x=>!x||typeof x!=='object'||typeof x.id!=='string'||!x.id.trim()||typeof x.isFree!=='boolean'))throw new Error('Catalog response contains invalid model entries');
  return freeCatalog(list);
}
// Kilo answers a model it does not serve with 401, which the gateway would read as a blocked network exit. It means "this model is not available
// to you", so it is passed on as 404 and the model is retired like any other model the provider no longer has.
async function asUnavailable(r: Response): Promise<Response> {
  if (r.status !== 401) return r;
  const text = await r.text().catch(() => '');
  const status = normalizeKiloStatusPolicy(r.status, text, kiloPolicy);
  if (status === r.status) return new Response(text, { status: r.status, headers: r.headers });
  return new Response(text, { status, headers: { 'content-type': r.headers.get('content-type') || 'application/json' } });
}
export async function kiloChat(p: Provider, m: Model, body: any, signal: AbortSignal, routeId: string, accounting?: GenerationAccounting): Promise<Response> {
  const send = async (b: any) => {
    await accounting?.before(b);
    const url = base(p) + '/chat/completions';
    const payload = JSON.stringify({ ...b, model: m.upstreamId, stream: true });
    return networkFetch(
      url,
      { method: 'POST', headers: headers(p), body: payload, signal },
      routeId,
      nativeSender(url, p.apiKey || undefined, payload),
    );
  };
  let r = await send(body);
  if (r.status === 400) {
    // A request asking for more output than the model allows is refused with 400; the same request with a smaller ceiling usually passes.
    const { keys, limit } = kiloClampKeysPolicy(
      {
        status: r.status,
        maxTokens: typeof body.max_tokens === 'number' ? body.max_tokens : null,
        maxCompletionTokens: typeof body.max_completion_tokens === 'number' ? body.max_completion_tokens : null,
        maxOutputTokens: typeof body.max_output_tokens === 'number' ? body.max_output_tokens : null,
      },
      kiloPolicy,
    );
    if (keys.length) {
      if (accounting) { const text = await r.text().catch(() => ''); let usage; try { usage = JSON.parse(text)?.usage; } catch {} accounting.failed(usage); }
      const retry = await send({ ...body, ...Object.fromEntries(keys.map(k => [k, limit])) });
      if (retry.ok || accounting) { r.body?.cancel().catch(() => {}); r = retry; } else retry.body?.cancel().catch(() => {});
    }
  }
  return asUnavailable(r);
}
// The address-wide anonymous limit, as opposed to one model being busy.
export const isAddressLimit = (status: number, message: string) => isKiloAddressLimitPolicy(status, message, kiloPolicy);
// Every Kilo model shares the limit, so all of them rest together; one request after the pause tells whether it has lifted.
export async function pauseKilo(providerId: string, message: string, ms = KILO_LIMIT_PAUSE_MS) {
  const until = Date.now() + ms; const note = redactError(message).slice(0, 300);
  await changeModels(m=>m.providerId===providerId && m.state!=='unavailable'
    ? {state:'cooldown',cooldownUntil:until,error:note} : undefined);
  return until;
}
