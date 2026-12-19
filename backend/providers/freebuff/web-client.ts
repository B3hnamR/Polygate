import {freebuffSender} from '../native-transport';
import type {CompatibleSender} from '../../routing/selected-fetch';
import {webReader} from './web-reader';
import {freebuffPolicy} from '../../state';
import { cancellable } from '../../cancel';
import { GatewayError } from '../../queue';
import { networkFetch } from '../../transport';
import { gravityContextForCookie } from './pool';
import { webHostOf, webHeaders } from './session-protocol';
import { WebStreamEncoder } from './web-stream';

export async function fetchJson(
  url: string,
  init: RequestInit,
  routeId: string,
  sender?: CompatibleSender,
): Promise<{ status: number; data: any; raw: string; headers: Headers }> {
  const resp = await networkFetch(url, init, routeId, sender);
  const raw = await resp.text().catch(() => '');
  let data: any = null;
  try {
    data = raw ? JSON.parse(raw) : null;
  } catch {
    data = null;
  }
  return { status: resp.status, data, raw, headers: resp.headers };
}

// ===========================================================================
// Web Cookie Protocol Endpoints
// ===========================================================================

function webRead(url: string, cookie: string, routeId: string, signal: AbortSignal) {
  const headers = webHeaders(cookie, false);
  return fetchJson(url, { method: 'GET', headers, signal }, routeId, freebuffSender(url, 'webRead', headers));
}

export async function webFreebuffSession(cookie: string, routeId: string, signal?: AbortSignal) {
  const { status, data, raw } = await webRead(`${webHostOf()}/api/web/freebuff-session`, cookie, routeId, signal ?? cancellable(20_000));
  if (status < 200 || status >= 300 || !data) {
    throw new GatewayError(`Web freebuff-session HTTP ${status}: ${raw.slice(0, 240)}`, status >= 400 ? status : 502);
  }
  return data;
}

export async function webAuthSession(cookie: string, routeId: string, signal?: AbortSignal) {
  const { status, data, raw } = await webRead(`${webHostOf()}/api/auth/session`, cookie, routeId, signal ?? cancellable(15_000));
  if (status < 200 || status >= 300 || !data) {
    throw new GatewayError(`Web auth/session HTTP ${status}: ${raw.slice(0, 240)}`, status >= 400 ? status : 502);
  }
  return data;
}

export async function webUsageSummary(cookie: string, routeId: string, signal?: AbortSignal) {
  const { status, data, raw } = await webRead(`${webHostOf()}/api/web/usage-summary`, cookie, routeId, signal ?? cancellable(15_000));
  if (status < 200 || status >= 300) {
    throw new GatewayError(`Web usage-summary HTTP ${status}: ${raw.slice(0, 240)}`, status >= 400 ? status : 502);
  }
  return data;
}

export async function webListThreads(cookie: string, routeId: string, signal?: AbortSignal) {
  const { status, data, raw } = await webRead(`${webHostOf()}/api/chat/threads`, cookie, routeId, signal ?? cancellable(15_000));
  if (status < 200 || status >= 300) {
    throw new GatewayError(`Web threads HTTP ${status}: ${raw.slice(0, 240)}`, status >= 400 ? status : 502);
  }
  return data;
}

export async function webDeleteThread(cookie: string, threadId: string, routeId: string, signal?: AbortSignal): Promise<boolean> {
  const url = `${webHostOf()}/api/chat/threads/${encodeURIComponent(threadId)}`;
  const headers = webHeaders(cookie, false);
  const resp = await networkFetch(
    url, { method: 'DELETE', headers, signal: signal ?? cancellable(15_000) },
    routeId, freebuffSender(url, 'deleteThread', headers),
  );
  await resp.body?.cancel().catch(() => {});
  if (resp.status >= 200 && resp.status < 300) return true;
  if (resp.status === 404) return false;
  throw new GatewayError(`Failed to delete Freebuff thread ${threadId}: HTTP ${resp.status}`, resp.status >= 400 ? resp.status : 502);
}

/**
 * Streams `POST /api/chat/stream` with web Cookie + GravityContext, translating SSE to OpenAI chunks.
 * Upstream currently returns `409 chat_moved`; this reports the upstream response directly without bypass.
 */
type WebChatOptions = {
  cookie: string;
  model: string;
  content: string;
  threadId?: string | null;
  reasoningEffort?: string | null;
  images?: any[];
  attachments?: any[];
  webHost?: string;
  routeId: string;
  signal: AbortSignal;
};

async function requestChat(opts: WebChatOptions, project: boolean) {
  const base = (opts.webHost || webHostOf()).replace(/\/+$/, '');
  const payload = {
    threadId: opts.threadId ?? null,
    content: opts.content,
    model: opts.model,
    reasoningEffort: opts.reasoningEffort ?? null,
    gravity: gravityContextForCookie(opts.cookie),
    images: opts.images ?? [],
    attachments: opts.attachments ?? [],
  };
  const url = `${base}/api/chat/stream`;
  const headers = webHeaders(opts.cookie, true);
  const body = JSON.stringify(payload);
  const sender = freebuffSender(url, project ? 'webStream' : 'webChat', headers, body);
  const resp = await networkFetch(
    url, { method: 'POST', headers, body, signal: opts.signal },
    opts.routeId, sender,
  );
  if (!resp.ok) {
    const text = await resp.text().catch(() => '');
    throw new GatewayError(`Freebuff web chat HTTP ${resp.status}: ${text.slice(0, 400)}`, resp.status);
  }
  if (!resp.body) throw new GatewayError('Freebuff returned an empty chat response.', 502);
  const projected = project && !!sender;
  if (projected && resp.headers.get('x-pg-freebuff-stream') !== '1') {
    await resp.body.cancel().catch(() => {});
    throw new GatewayError('Missing native Freebuff stream conversion.', 502);
  }
  return { body: resp.body, projected };
}

function eventResponse(body: ReadableStream<Uint8Array>) {
  return new Response(body, { headers: { 'content-type': 'text/event-stream' } });
}

// Normal desktop generation passes the already converted stream through unchanged.
export async function webChatResponse(opts: WebChatOptions): Promise<Response> {
  const { body, projected } = await requestChat(opts, true);
  return eventResponse(projected ? body : webReader(body, new WebStreamEncoder(freebuffPolicy)));
}

// Explicit raw access for callers that track thread or tool metadata.
export async function webChatStream(opts: WebChatOptions) {
  const { body } = await requestChat(opts, false);
  const encoder = new WebStreamEncoder(freebuffPolicy);
  return { encoder, response: eventResponse(webReader(body, encoder)) };
}
