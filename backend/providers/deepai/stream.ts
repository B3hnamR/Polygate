import { persist, deepaiReply } from '../../state';
import { bindStickyAccount, dropStickyAccount, releaseAccountSlot } from './pool';
import { responsesToChatSse } from './shape';
import type { DeepaiAccount } from '../../types';
import { recordAccountSuccess } from './errors';

function sseLineHasError(line: string): boolean {
  if (!line.startsWith('data:')) return false;
  const raw = line.slice(5).replace(/^ /, '').trim();
  if (!raw || raw === '[DONE]') return false;
  try {
    const obj = JSON.parse(raw);
    const t = String(obj?.type || '');
    return t === 'response.failed' || t === 'error' || !!obj?.error;
  } catch {
    return false;
  }
}

async function inspectDeepaiSseStart(res: Response): Promise<{ ok: true; response: Response } | { ok: false; rawText: string }> {
  if (!res.body) return { ok: true, response: res };
  const reader = res.body.getReader();
  const decoder = new TextDecoder();
  const buffered: Uint8Array[] = [];
  let bufferedBytes = 0;
  let scan = '';

  const rebuild = () => {
    let idx = 0;
    const body = new ReadableStream<Uint8Array>({
      async pull(controller) {
        if (idx < buffered.length) {
          controller.enqueue(buffered[idx++]);
          return;
        }
        const { done, value } = await reader.read();
        if (done) {
          controller.close();
          return;
        }
        controller.enqueue(value);
      },
      cancel(reason) {
        return reader.cancel(reason);
      },
    });
    return new Response(body, { status: res.status, statusText: res.statusText, headers: res.headers });
  };

  const inspectBlock = (block: string): { decided: boolean; errorRaw?: string } => {
    const raw = block
      .split('\n')
      .filter(l => l.startsWith('data:'))
      .map(l => l.slice(5).replace(/^ /, ''))
      .join('\n')
      .trim();
    if (!raw) return { decided: false };
    if (raw === '[DONE]') return { decided: true };
    let obj: any;
    try { obj = JSON.parse(raw); } catch { return { decided: true }; }
    const type = String(obj?.type || '');
    if (type === 'response.failed' || type === 'error' || obj?.error) {
      const errObj = obj?.response?.error
        ? { error: obj.response.error }
        : obj?.error
          ? { error: obj.error }
          : { error: { message: obj?.message || 'Upstream stream error' } };
      return { decided: true, errorRaw: JSON.stringify(errObj) };
    }
    if (type === 'response.created' || type === 'response.in_progress') {
      return { decided: false };
    }
    return { decided: true };
  };

  try {
    while (bufferedBytes < 8192) {
      const { done, value } = await reader.read();
      if (value) {
        buffered.push(value);
        bufferedBytes += value.byteLength;
        // CR and LF may arrive in different reads.
        scan = (scan + decoder.decode(value, { stream: true })).replace(/\r\n/g, '\n');
      }
      if (done) {
        scan += decoder.decode().replace(/\r\n/g, '\n');
      }
      let pos: number;
      while ((pos = scan.indexOf('\n\n')) >= 0) {
        const block = scan.slice(0, pos);
        scan = scan.slice(pos + 2);
        const verdict = inspectBlock(block);
        if (verdict.errorRaw) {
          void reader.cancel().catch(() => {});
          return { ok: false, rawText: verdict.errorRaw };
        }
        if (verdict.decided) {
          return { ok: true, response: rebuild() };
        }
      }
      if (done) {
        if (scan.trim()) {
          const verdict = inspectBlock(scan);
          if (verdict.errorRaw) {
            return { ok: false, rawText: verdict.errorRaw };
          }
        }
        return { ok: true, response: rebuild() };
      }
    }
    return { ok: true, response: rebuild() };
  } catch (e) {
    void reader.cancel(e).catch(() => {});
    throw e;
  }
}

function wrapResponseBodySlot(res: Response, acct: DeepaiAccount, affinity: string, trackSseOutcome = false): Response {
  let released = false;
  const release = () => {
    if (!released) {
      released = true;
      releaseAccountSlot(acct.id);
    }
  };
  if (!trackSseOutcome) {
    recordAccountSuccess(acct);
    bindStickyAccount(affinity, acct.id);
  }
  if (!res.body) {
    release();
    return res;
  }
  const reader = res.body.getReader();
  const decoder = trackSseOutcome ? new TextDecoder() : null;
  let sseTail = '';
  let sawStreamError = false;
  const body = new ReadableStream<Uint8Array>({
    async pull(controller) {
      try {
        const { done, value } = await reader.read();
        if (done) {
          if (trackSseOutcome) {
            if (decoder) sseTail += decoder.decode();
            if (sseTail && sseLineHasError(sseTail.trim())) sawStreamError = true;
            if (sawStreamError) {
              acct.failures = (acct.failures || 0) + 1;
              dropStickyAccount(affinity, acct.id);
              persist();
            } else {
              recordAccountSuccess(acct);
              bindStickyAccount(affinity, acct.id);
            }
          }
          release();
          controller.close();
          return;
        }
        if (trackSseOutcome && decoder && !sawStreamError) {
          sseTail = (sseTail + decoder.decode(value, { stream: true })).replace(/\r\n/g, '\n');
          let nl: number;
          while ((nl = sseTail.indexOf('\n')) >= 0) {
            const line = sseTail.slice(0, nl);
            sseTail = sseTail.slice(nl + 1);
            if (sseLineHasError(line)) {
              sawStreamError = true;
              break;
            }
          }
        }
        controller.enqueue(value);
      } catch (e) {
        if (trackSseOutcome) {
          acct.failures = (acct.failures || 0) + 1;
          dropStickyAccount(affinity, acct.id);
          persist();
        }
        release();
        controller.error(e);
      }
    },
    cancel(reason) {
      release();
      return reader.cancel(reason);
    },
  });
  return new Response(body, { status: res.status, statusText: res.statusText, headers: res.headers });
}

export async function finalizeOkResponse(
  res: Response,
  acct: DeepaiAccount,
  affinity: string,
  isResponses: boolean,
  upstreamModelId: string,
): Promise<{ ok: true; response: Response } | { ok: false; rawText: string; status: number; headers: Headers }> {
  const isSse = /text\/event-stream/i.test(res.headers.get('content-type') || '');
  if (!isSse) {
    const guarded = wrapResponseBodySlot(res, acct, affinity, false);
    return { ok: true, response: isResponses ? await responsesToChatSse(guarded, upstreamModelId,deepaiReply) : guarded };
  }
  const inspected = await inspectDeepaiSseStart(res);
  if (!inspected.ok) {
    const headers = new Headers({'content-type':'application/json; charset=utf-8'});
    const retry = res.headers.get('retry-after');
    if (retry) headers.set('retry-after', retry);
    return { ok: false, rawText: inspected.rawText, status: 502, headers };
  }
  const converted = isResponses ? await responsesToChatSse(inspected.response, upstreamModelId,deepaiReply) : inspected.response;
  return { ok: true, response: wrapResponseBodySlot(converted, acct, affinity, true) };
}
