import { GatewayError } from '../../queue';
import { persist, redactError } from '../../state';
import { deepaiAccounts, isDailyQuotaText, isTransientDeepaiError, type ParsedDeepaiError } from './pool';
import { isDesktopShape400 } from './shape';
import type { DeepaiAccount } from '../../types';

export function sleepAbortable(ms: number, signal?: AbortSignal): Promise<void> {
  if (ms <= 0) return Promise.resolve();
  return new Promise((resolve, reject) => {
    if (signal?.aborted) { reject(signal.reason || new GatewayError('Client disconnected', 499, 'client_closed_request')); return; }
    const timer = setTimeout(() => {
      signal?.removeEventListener('abort', onAbort);
      resolve();
    }, ms);
    timer.unref?.();
    const onAbort = () => {
      clearTimeout(timer);
      reject(signal?.reason || new GatewayError('Client disconnected', 499, 'client_closed_request'));
    };
    signal?.addEventListener('abort', onAbort, { once: true });
  });
}

export function parseRetryAfterMs(headers: Headers, fallbackMs = 2000): number {
  const raw = (headers.get('retry-after') || '').trim();
  if (!raw) return fallbackMs;
  const sec = Number.parseInt(raw, 10);
  if (!Number.isFinite(sec)) return fallbackMs;
  return Math.max(1000, Math.min(30_000, sec * 1000));
}

type UpstreamAction =
  | 'block_and_retry'
  | 'block_and_return'
  | 'return'
  | 'probe_lane'
  | 'quota_exhausted'
  | 'wait_capacity'
  | 'shape_fallback'
  | 'retry_other';

export function classifyUpstreamError(err: ParsedDeepaiError, bodyText: string, endpointPath: string): UpstreamAction {
  if (err.code === 'email_unverified') return 'block_and_retry';
  if (err.code === 'social_login_required') return 'block_and_return';
  if (err.code === 'machine_required') return 'return';
  if (err.status === 426 || err.code === 'lane_version_unsupported') return 'probe_lane';
  if (err.code === 'theos_exhausted' || isDailyQuotaText(bodyText)) return 'quota_exhausted';
  if (err.status === 409 && err.code === 'session_busy') return 'wait_capacity';
  if (endpointPath === '/chat/completions' && isDesktopShape400(err.status, bodyText, err.code)) return 'shape_fallback';
  if (err.status === 401 || err.status === 403 || err.status === 429 || err.status >= 500) return 'retry_other';
  return 'return';
}

export function sameAccountRetryable(status: number): boolean {
  return status === 500 || status === 502 || status === 503 || status === 504;
}

export function recordAccountFailure(account: DeepaiAccount, status: number, bodyText: string, err: ParsedDeepaiError) {
  if (isTransientDeepaiError(status, bodyText, err.code)) {
    account.failures = (account.failures || 0) + 1;
    persist();
    return;
  }
  account.status = 'error';
  account.lastError = redactError(err.message, 240);
  account.lastErrAt = Date.now();
  account.failures = (account.failures || 0) + 1;
  persist();
}

export function recordAccountSuccess(account: DeepaiAccount) {
  const dirty = account.status !== 'ok' || (account.failures || 0) > 0 || !!account.lastError;
  account.lastUsed = Date.now();
  account.status = 'ok';
  account.failures = 0;
  account.lastError = '';
  if (dirty) persist();
}

export function noAccountError(group: string, requireQuota: boolean): GatewayError {
  const accts = deepaiAccounts();
  if (!accts.length) {
    return new GatewayError('No DeepAI account configured. Sign in, import desktop credentials, or add an API key in DeepAI.', 503, 'models_unavailable');
  }
  const now = Date.now();
  const inGroup = group ? accts.filter(a => (a.group || 'default').toLowerCase() === group.toLowerCase()) : accts;
  if (!inGroup.length) {
    return new GatewayError(`No DeepAI account exists in group "${group}".`, 503, 'models_unavailable');
  }
  if (inGroup.every(a => !a.enabled)) {
    return new GatewayError('All DeepAI accounts are disabled.', 503, 'models_unavailable');
  }
  if (inGroup.every(a => !a.enabled || a.status === 'blocked')) {
    return new GatewayError('All eligible DeepAI accounts are blocked by upstream policy (social_login_required / email_unverified).', 403, 'account_blocked');
  }
  if (inGroup.every(a => !a.enabled || a.status === 'blocked' || (a.quotaUntil && a.quotaUntil > now))) {
    return new GatewayError('All DeepAI accounts have exhausted their daily Theos quota.', 429, 'insufficient_quota');
  }
  if (requireQuota) {
    return new GatewayError('No DeepAI account has positive Theos balance remaining for this paid model.', 429, 'insufficient_quota');
  }
  return new GatewayError('No eligible DeepAI account is available right now.', 503, 'models_unavailable');
}

export function jsonErrorResponse(status: number, type: string, message: string, retryAfterSec?: number): Response {
  const headers: Record<string, string> = { 'content-type': 'application/json; charset=utf-8' };
  if (retryAfterSec && retryAfterSec > 0) headers['retry-after'] = String(retryAfterSec);
  return new Response(JSON.stringify({ error: { type, code: type, message } }), { status, headers });
}
