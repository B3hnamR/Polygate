import { GatewayError } from '../../queue';
import { redactError } from '../../state';
import { cancellable } from '../../cancel';
import { FALLBACK_DEEPAI_MODEL, buildDeepaiHeaders, deepaiAccounts, deepaiFetch, deepaiLane, deepaiModelUrl, deepaiRouteId, detectLane, parseDeepaiErrorResponse, pickDeepaiAccount, setDeepaiCatalogMeta, type DeepaiModelMeta } from './pool';
import { effectiveContextWindow } from './shape';
import type { Provider } from '../../types';

function catalogEntryFromMeta(m: DeepaiModelMeta) {
  return {
    id: m.id,
    name: m.name,
    context_length: m.effectiveContext,
    maxOutput: m.maxTokens,
    reasoning: m.reasoning,
    tool_call: true,
    modalities: { input: m.input },
  };
}

export async function deepaiCatalog(_provider: Provider, routeId?: string) {
  const enabledAccts = deepaiAccounts().filter(a => a.enabled);
  const picked = pickDeepaiAccount({}).account || enabledAccts[0];
  if (!picked) {
    setDeepaiCatalogMeta([FALLBACK_DEEPAI_MODEL]);
    return [catalogEntryFromMeta(FALLBACK_DEEPAI_MODEL)];
  }

  const effectiveRoute = deepaiRouteId(routeId);
  const fetchCatalog = () => deepaiFetch(deepaiModelUrl('/models'), {
    method: 'GET',
    headers: buildDeepaiHeaders(picked),
    signal: cancellable(15_000),
  }, effectiveRoute);

  const beforeLane = deepaiLane();
  let res: Response;
  try {
    res = await fetchCatalog();
  } catch (e: any) {
    setDeepaiCatalogMeta([FALLBACK_DEEPAI_MODEL]);
    throw new GatewayError(`Failed to reach DeepAI model catalog: ${redactError(e?.message || String(e), 200)}`, 502);
  }

  let rawText = await res.text().catch(() => '');
  if (!res.ok) {
    const err = parseDeepaiErrorResponse(res.status, rawText, res.headers.get('content-type') || '');
    if (res.status === 426 || err.code === 'lane_version_unsupported') {
      const detected = await detectLane(picked, effectiveRoute);
      if (detected.lane && detected.lane !== beforeLane) {
        try {
          res = await fetchCatalog();
          rawText = await res.text().catch(() => '');
        } catch (e: any) {
          setDeepaiCatalogMeta([FALLBACK_DEEPAI_MODEL]);
          throw new GatewayError(`Failed to reach DeepAI model catalog: ${redactError(e?.message || String(e), 200)}`, 502);
        }
      }
    }
  }
  if (!res.ok) {
    const err = parseDeepaiErrorResponse(res.status, rawText, res.headers.get('content-type') || '');
    throw new GatewayError(`DeepAI catalog HTTP ${res.status}: ${err.message}`, 502);
  }

  let parsed: any;
  try { parsed = JSON.parse(rawText); } catch {
    throw new GatewayError('DeepAI model catalog returned invalid JSON', 502);
  }
  const rawList: any[] = Array.isArray(parsed?.models) ? parsed.models : Array.isArray(parsed?.data) ? parsed.data : [];
  const seen = new Set<string>();
  const metas: DeepaiModelMeta[] = [];
  for (const item of rawList) {
    const id = String(item?.id || '').trim();
    if (!id || seen.has(id)) continue;
    if (item?.available === false) continue;
    seen.add(id);
    const rawContext = Number(item?.contextWindow ?? item?.context_length ?? 0) || 0;
    const inputs = Array.isArray(item?.input) ? item.input.map(String) : ['text'];
    metas.push({
      id,
      name: String(item?.name || id),
      api: String(item?.api || 'openai-completions'),
      reasoning: item?.reasoning !== false,
      input: inputs.length ? inputs : ['text'],
      contextWindow: rawContext,
      effectiveContext: effectiveContextWindow(id, rawContext),
      maxTokens: Number(item?.maxTokens ?? item?.max_output_tokens ?? 131072) || 131072,
      premier: !!item?.premier,
      theosPerRequest: item?.theosPerRequest !== undefined ? String(item.theosPerRequest) : '0',
      available: true,
    });
  }
  if (!metas.length) {
    setDeepaiCatalogMeta([FALLBACK_DEEPAI_MODEL]);
    return [catalogEntryFromMeta(FALLBACK_DEEPAI_MODEL)];
  }
  setDeepaiCatalogMeta(metas);
  return metas.map(catalogEntryFromMeta);
}
