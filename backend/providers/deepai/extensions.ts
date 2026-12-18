import type { IncomingMessage, ServerResponse } from 'node:http';
import { GatewayError } from '../../queue';
import { settings, persist, redactError, DEEPAI_ID } from '../../state';
import { cancellable } from '../../cancel';
import { buildDeepaiHeaders, deepaiAccounts, deepaiFetch, deepaiModelUrl, deepaiOrigin, deepaiProvider, deepaiRouteId, deepaiState, parseDeepaiErrorResponse, pickDeepaiAccount, probeAccountTheos, publicDeepaiAccount } from './pool';
import { fetchDeepaiUsageSummary } from './auth';
import type { Provider } from '../../types';
import { THEOS_CACHE_TTL_MS, theosCache } from './context';
import { recordAccountFailure, recordAccountSuccess, noAccountError } from './errors';

// ---- Extension endpoints (/v1/audio/transcriptions, /v1/deepai/*) ----

async function readRawBody(req: IncomingMessage, limitBytes: number): Promise<Buffer> {
  let size = 0;
  const chunks: Buffer[] = [];
  for await (const c of req) {
    size += c.length;
    if (size > limitBytes) {
      throw new GatewayError(`Request exceeds ${Math.round(limitBytes / (1024 * 1024))} MiB`, 413, 'request_too_large');
    }
    chunks.push(Buffer.from(c));
  }
  return Buffer.concat(chunks);
}

function sendJson(res: ServerResponse, status: number, data: unknown) {
  res.writeHead(status, { 'content-type': 'application/json; charset=utf-8', 'cache-control': 'no-store' });
  res.end(JSON.stringify(data));
}

function requireEnabledDeepai(group = ''): Provider {
  if (!settings.enabled) throw new GatewayError('Gateway is paused. Resume it in Polygate.', 503, 'gateway_paused');
  const p = deepaiProvider();
  if (!p || !p.enabled) throw new GatewayError('DeepAI Code provider is disabled. Enable it in Providers.', 503, 'provider_unavailable');
  if (!deepaiAccounts().some(a => a.enabled)) throw noAccountError(group, false);
  return p;
}

function extractPartContentType(raw: Buffer, boundaryHeader: string): string {
  const m = /boundary=(?:"([^"]+)"|([^;\s]+))/i.exec(boundaryHeader);
  if (!m) return '';
  const boundary = `--${m[1] || m[2]}`;
  const text = raw.toString('latin1');
  for (const part of text.split(boundary)) {
    const hdrEnd = part.indexOf('\r\n\r\n');
    const hdr = hdrEnd >= 0 ? part.slice(0, hdrEnd) : part;
    if (/name="file"/i.test(hdr)) {
      const ct = /^content-type:\s*([^\r\n]+)/im.exec(hdr);
      if (ct) return ct[1].trim();
    }
  }
  return '';
}

function buildVoiceRecordingMultipart(filename: string, mime: string, bytes: Uint8Array): { body: ArrayBuffer; contentType: string } {
  const boundary = `----PolygateDeepAI${Date.now().toString(36)}${Math.random().toString(36).slice(2, 10)}`;
  const safeName = filename.replace(/[\\"\r\n]/g, '_');
  const safeMime = mime.replace(/[\r\n]/g, '');
  const head = Buffer.from(
    `--${boundary}\r\nContent-Disposition: form-data; name="voiceRecording"; filename="${safeName}"\r\nContent-Type: ${safeMime}\r\n\r\n`,
    'utf8',
  );
  const tail = Buffer.from(`\r\n--${boundary}--\r\n`, 'utf8');
  const joined = Buffer.concat([head, Buffer.from(bytes), tail]);
  return {
    body: joined.buffer.slice(joined.byteOffset, joined.byteOffset + joined.byteLength),
    contentType: `multipart/form-data; boundary=${boundary}`,
  };
}

export async function handleDeepaiTranscribe(req: IncomingMessage, res: ServerResponse) {
  const p = requireEnabledDeepai();
  const ctype = String(req.headers['content-type'] || '');
  if (!ctype.toLowerCase().includes('multipart/form-data')) {
    throw new GatewayError('multipart/form-data request required', 400, 'invalid_request_error');
  }
  const raw = await readRawBody(req, 10 * 1024 * 1024);
  let form: FormData;
  try {
    form = await new Response(new Uint8Array(raw), { headers: { 'content-type': ctype } }).formData();
  } catch {
    throw new GatewayError('Invalid multipart form data', 400, 'invalid_request_error');
  }
  const fileEntry = form.get('file');
  if (!(fileEntry instanceof Blob)) {
    throw new GatewayError('Missing audio "file" field in multipart body', 400, 'invalid_request_error');
  }
  if (fileEntry.size === 0) {
    throw new GatewayError('Audio file is empty', 400, 'invalid_request_error');
  }
  if (fileEntry.size > 8 * 1024 * 1024) {
    throw new GatewayError('Audio file exceeds 8 MB maximum', 413, 'request_too_large');
  }

  const headerMime = extractPartContentType(raw, ctype);
  const plainMime = (headerMime || fileEntry.type || 'audio/webm').split(';')[0].trim() || 'audio/webm';
  const filename = (fileEntry as File).name || 'rec.webm';
  const bytes = new Uint8Array(await fileEntry.arrayBuffer());
  const responseFormat = String(form.get('response_format') || 'json').trim().toLowerCase();

  const exclude = new Set<string>();
  const route = deepaiRouteId();
  let lastErr: Error | undefined;

  for (let i = 0; i < Math.max(1, Math.min(3, deepaiAccounts().length)); i++) {
    const pick = pickDeepaiAccount({ exclude });
    const acct = pick.account;
    if (!acct) break;
    exclude.add(acct.id);

    const packed = buildVoiceRecordingMultipart(filename, plainMime, bytes);

    let upRes: Response;
    try {
      upRes = await deepaiFetch(`${deepaiOrigin()}/speech_to_text`, {
        method: 'POST',
        headers: { 'api-key': acct.apiKey, 'content-type': packed.contentType },
        body: packed.body,
        signal: cancellable(deepaiState().requestTimeoutMs || 60_000),
      }, route);
    } catch (e: any) {
      lastErr = e;
      acct.failures = (acct.failures || 0) + 1;
      persist();
      continue;
    }

    const upText = await upRes.text().catch(() => '');
    if (!upRes.ok) {
      const parsedErr = parseDeepaiErrorResponse(upRes.status, upText, upRes.headers.get('content-type') || '');
      lastErr = new GatewayError(`Speech-to-text failed (HTTP ${upRes.status}): ${parsedErr.message}`, upRes.status >= 400 && upRes.status < 500 ? upRes.status : 502);
      if (upRes.status >= 500 || upRes.status === 429 || upRes.status === 401 || upRes.status === 403) continue;
      throw lastErr;
    }

    let parsed: any;
    try { parsed = JSON.parse(upText); } catch {
      throw new GatewayError('DeepAI transcription response was not valid JSON', 502, 'upstream_error');
    }
    const text = String(parsed?.text || '').trim();
    if (!text) throw new GatewayError('Upstream returned no transcription text', 502, 'upstream_error');
    recordAccountSuccess(acct);
    if (responseFormat === 'text') {
      res.writeHead(200, { 'content-type': 'text/plain; charset=utf-8', 'cache-control': 'no-store' });
      res.end(text);
      return;
    }
    return sendJson(res, 200, { text });
  }

  throw lastErr || noAccountError('', false);
}

async function handleDeepaiJsonExtension(req: IncomingMessage, res: ServerResponse, subPath: string) {
  const group = String(req.headers['x-deepai-group'] || '');
  const p = requireEnabledDeepai(group);
  const raw = await readRawBody(req, 8 * 1024 * 1024);
  try {
    const parsed = JSON.parse(raw.toString('utf8'));
    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) throw new Error();
  } catch {
    throw new GatewayError('Request body must be a JSON object', 400, 'invalid_request_error');
  }

  const route = deepaiRouteId();
  const exclude = new Set<string>();
  let lastStatus = 502;
  let lastBody = '';

  for (let i = 0; i < Math.max(1, Math.min(3, deepaiAccounts().length)); i++) {
    const pick = pickDeepaiAccount({ exclude, group });
    const acct = pick.account;
    if (!acct) break;
    exclude.add(acct.id);

    const headers = buildDeepaiHeaders(acct);
    let upRes: Response;
    try {
      upRes = await deepaiFetch(deepaiModelUrl(subPath), {
        method: 'POST',
        headers,
        body: new Uint8Array(raw),
        signal: cancellable(deepaiState().requestTimeoutMs || 60_000),
      }, route);
    } catch (e: any) {
      lastStatus = 502;
      lastBody = JSON.stringify({ error: { type: 'upstream_error', message: redactError(e?.message || String(e), 200) } });
      continue;
    }

    const bodyText = await upRes.text().catch(() => '');
    if (upRes.ok) {
      recordAccountSuccess(acct);
      res.writeHead(upRes.status, {
        'content-type': upRes.headers.get('content-type') || 'application/json; charset=utf-8',
        'cache-control': 'no-store',
      });
      res.end(bodyText);
      return;
    }

    lastStatus = upRes.status;
    lastBody = bodyText;
    const err = parseDeepaiErrorResponse(upRes.status, bodyText, upRes.headers.get('content-type') || '');
    recordAccountFailure(acct, upRes.status, bodyText, err);
    if (upRes.status >= 500 || upRes.status === 429 || upRes.status === 401 || upRes.status === 403) continue;
    break;
  }

  res.writeHead(lastStatus, { 'content-type': 'application/json; charset=utf-8', 'cache-control': 'no-store' });
  let errJson = '';
  if (lastBody) {
    try {
      JSON.parse(lastBody);
      errJson = redactError(lastBody, 4096);
      JSON.parse(errJson);
    } catch {
      const parsed = parseDeepaiErrorResponse(lastStatus, lastBody, 'text/plain');
      errJson = JSON.stringify({ error: { type: 'upstream_error', message: redactError(parsed.message || 'DeepAI extension request failed', 500) } });
    }
  }
  res.end(errJson || JSON.stringify({ error: { type: 'upstream_error', message: 'DeepAI extension request failed' } }));
}

export const handleDeepaiWebSearch = (req: IncomingMessage, res: ServerResponse) =>
  handleDeepaiJsonExtension(req, res, '/web_search');

export const handleDeepaiFindService = (req: IncomingMessage, res: ServerResponse) =>
  handleDeepaiJsonExtension(req, res, '/find_service');

export async function handleDeepaiTheosExtension(req: IncomingMessage, res: ServerResponse, url: URL) {
  const group = (url.searchParams.get('group') || String(req.headers['x-deepai-group'] || '')).trim();
  const force = url.searchParams.get('force') === '1';
  const p = requireEnabledDeepai(group);
  const cacheKey = group || '*';
  const now = Date.now();
  const cached = theosCache.get(cacheKey);
  if (!force && cached && (now - cached.checkedAt) < THEOS_CACHE_TTL_MS) {
    return sendJson(res, 200, { ...cached.payload, cached: true });
  }

  const pick = pickDeepaiAccount({ group });
  const target = pick.account || deepaiAccounts().find(a => a.enabled && (!group || (a.group || 'default').toLowerCase() === group.toLowerCase()));
  if (!target) throw noAccountError(group, false);

  const route = deepaiRouteId();
  if (force || !target.theos || !target.theos.checkedAt || (now - target.theos.checkedAt) >= THEOS_CACHE_TTL_MS) {
    const probe = await probeAccountTheos(target, { routeId: route, strict: false, timeoutMs: 30_000 });
    if (!probe.ok && !target.theos) {
      throw new GatewayError(probe.error || 'Failed to query DeepAI Theos balance', probe.status || 502, 'upstream_error');
    }
  }

  const groupAccts = deepaiAccounts().filter(a => a.enabled && (!group || (a.group || 'default').toLowerCase() === group.toLowerCase()));
  const totalRemaining = groupAccts.reduce((sum, a) => sum + Math.max(0, Number(a.theos?.remaining ?? a.theos?.balance ?? 0) || 0), 0);
  const payload = {
    account: target.id,
    username: target.name,
    theos: target.theos,
    totalRemaining: Math.round(totalRemaining * 100) / 100,
    accounts: groupAccts.map(a => publicDeepaiAccount(a)),
    cached: false,
    checkedAt: Date.now(),
  };
  theosCache.set(cacheKey, { checkedAt: now, payload });
  return sendJson(res, 200, payload);
}

export async function handleDeepaiUsageExtension(req: IncomingMessage, res: ServerResponse, url: URL) {
  const group = (url.searchParams.get('group') || String(req.headers['x-deepai-group'] || '')).trim();
  const requestedAccount = (url.searchParams.get('account') || '').trim();
  const p = requireEnabledDeepai(group);
  const route = deepaiRouteId();

  const acct = requestedAccount
    ? deepaiAccounts().find(a => a.id === requestedAccount && a.enabled && (!group || (a.group || 'default').toLowerCase() === group.toLowerCase()))
    : pickDeepaiAccount({ group }).account || deepaiAccounts().find(a => a.enabled && (!group || (a.group || 'default').toLowerCase() === group.toLowerCase()));
  if (!acct) {
    throw requestedAccount
      ? new GatewayError(`DeepAI account "${requestedAccount}" not found or disabled`, 404, 'invalid_request_error')
      : noAccountError(group, false);
  }

  const usage = await fetchDeepaiUsageSummary(acct, route);
  recordAccountSuccess(acct);
  return sendJson(res, 200, {
    account: acct.id,
    username: acct.name,
    usage,
  });
}

export { DEEPAI_ID };
