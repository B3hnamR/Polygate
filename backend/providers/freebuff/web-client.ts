import {freebuffPolicy} from '../../state';
import { cancellable } from '../../cancel';
import { GatewayError } from '../../queue';
import { networkFetch } from '../../transport';
import { gravityContextForCookie } from './pool';
import { webHostOf, webHeaders } from './session-protocol';
import { WebStreamEncoder, findDoubleNewline } from './web-stream';

export async function fetchJson(
  url: string,
  init: RequestInit,
  routeId: string,
): Promise<{ status: number; data: any; raw: string; headers: Headers }> {
  const resp = await networkFetch(url, init, routeId);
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

export async function webFreebuffSession(cookie: string, routeId: string, signal?: AbortSignal) {
  const { status, data, raw } = await fetchJson(
    `${webHostOf()}/api/web/freebuff-session`,
    { method: 'GET', headers: webHeaders(cookie, false), signal: signal ?? cancellable(20_000) },
    routeId,
  );
  if (status < 200 || status >= 300 || !data) {
    throw new GatewayError(`Web freebuff-session HTTP ${status}: ${raw.slice(0, 240)}`, status >= 400 ? status : 502);
  }
  return data;
}

export async function webAuthSession(cookie: string, routeId: string, signal?: AbortSignal) {
  const { status, data, raw } = await fetchJson(
    `${webHostOf()}/api/auth/session`,
    { method: 'GET', headers: webHeaders(cookie, false), signal: signal ?? cancellable(15_000) },
    routeId,
  );
  if (status < 200 || status >= 300 || !data) {
    throw new GatewayError(`Web auth/session HTTP ${status}: ${raw.slice(0, 240)}`, status >= 400 ? status : 502);
  }
  return data;
}

export async function webUsageSummary(cookie: string, routeId: string, signal?: AbortSignal) {
  const { status, data, raw } = await fetchJson(
    `${webHostOf()}/api/web/usage-summary`,
    { method: 'GET', headers: webHeaders(cookie, false), signal: signal ?? cancellable(15_000) },
    routeId,
  );
  if (status < 200 || status >= 300) {
    throw new GatewayError(`Web usage-summary HTTP ${status}: ${raw.slice(0, 240)}`, status >= 400 ? status : 502);
  }
  return data;
}

export async function webListThreads(cookie: string, routeId: string, signal?: AbortSignal) {
  const { status, data, raw } = await fetchJson(
    `${webHostOf()}/api/chat/threads`,
    { method: 'GET', headers: webHeaders(cookie, false), signal: signal ?? cancellable(15_000) },
    routeId,
  );
  if (status < 200 || status >= 300) {
    throw new GatewayError(`Web threads HTTP ${status}: ${raw.slice(0, 240)}`, status >= 400 ? status : 502);
  }
  return data;
}

export async function webDeleteThread(cookie: string, threadId: string, routeId: string, signal?: AbortSignal): Promise<boolean> {
  const resp = await networkFetch(
    `${webHostOf()}/api/chat/threads/${encodeURIComponent(threadId)}`,
    { method: 'DELETE', headers: webHeaders(cookie, false), signal: signal ?? cancellable(15_000) },
    routeId,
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
export async function webChatStream(opts: {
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
}): Promise<{ response: Response; encoder: WebStreamEncoder }> {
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
  const resp = await networkFetch(
    `${base}/api/chat/stream`,
    {
      method: 'POST',
      headers: webHeaders(opts.cookie, true),
      body: JSON.stringify(payload),
      signal: opts.signal,
    },
    opts.routeId,
  );
  if (!resp.ok) {
    const text = await resp.text().catch(() => '');
    throw new GatewayError(`Freebuff web chat HTTP ${resp.status}: ${text.slice(0, 400)}`, resp.status);
  }
  const encoder = new WebStreamEncoder(freebuffPolicy);
  const reader = resp.body?.getReader();
  if (!reader) {
    return {
      encoder,
      response: new Response(`${encoder.finishChunk()}data: [DONE]\n\n`, {
        headers: { 'content-type': 'text/event-stream' },
      }),
    };
  }
  let buf = Buffer.alloc(0);
  let finished = false;
  const stream = new ReadableStream<Uint8Array>({
    async pull(controller) {
      if (finished) {
        controller.close();
        return;
      }
      while (true) {
        const { done, value } = await reader.read();
        if (done) {
          finished = true;
          let tailOut = '';
          let tailDone = false;
          if (buf.length > 0) {
            const tailEnc = encoder.encodeBlock(buf.toString('utf8'));
            tailOut += tailEnc.output;
            tailDone = tailEnc.done;
            buf = Buffer.alloc(0);
          }
          if (!tailDone && !encoder.upstreamError) {
            tailOut += `${encoder.finishChunk()}data: [DONE]\n\n`;
          }
          if (tailOut) controller.enqueue(Buffer.from(tailOut));
          controller.close();
          return;
        }
        buf = Buffer.concat([buf, Buffer.from(value)]);
        let out = '';
        let pos: number;
        while ((pos = findDoubleNewline(buf)) !== -1) {
          const block = buf.subarray(0, pos).toString('utf8');
          buf = buf.subarray(pos);
          const enc = encoder.encodeBlock(block);
          out += enc.output;
          if (enc.done) {
            finished = true;
            await reader.cancel().catch(() => {});
            break;
          }
        }
        if (out) {
          controller.enqueue(Buffer.from(out));
          if (finished) controller.close();
          return;
        }
        if (finished) {
          controller.close();
          return;
        }
      }
    },
    cancel(reason) {
      return reader.cancel(reason);
    },
  });

  return {
    encoder,
    response: new Response(stream, { headers: { 'content-type': 'text/event-stream' } }),
  };
}
