import { GatewayError } from '../../queue';
import { deepaiPolicy, persist, redactError } from '../../state';
import { deepaiAccounts, isDailyQuotaText, isTransientDeepaiError, type ParsedDeepaiError } from './pool';
import { isDesktopShape400 } from './shape';
import {
  classifyUpstreamPolicy,
  noAccountPolicy,
  retryAfterMsPolicy,
  sameAccountRetryablePolicy,
  type UpstreamAction,
} from './policy';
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
  const parsed = raw ? Number.parseInt(raw, 10) : NaN;
  const seconds = Number.isFinite(parsed) ? parsed : null;
  return retryAfterMsPolicy(seconds, fallbackMs, deepaiPolicy);
}

export function classifyUpstreamError(err: ParsedDeepaiError, bodyText: string, endpointPath: string): UpstreamAction {
  return classifyUpstreamPolicy(
    {
      status: err.status,
      code: err.code,
      dailyQuota: isDailyQuotaText(bodyText),
      desktopShape400: isDesktopShape400(err.status, bodyText, err.code),
      isChatCompletions: endpointPath === '/chat/completions',
    },
    deepaiPolicy,
  );
}

export function sameAccountRetryable(status: number): boolean {
  return sameAccountRetryablePolicy(status, deepaiPolicy);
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
  const now = Date.now();
  const inGroup = group ? accts.filter(a => (a.group || 'default').toLowerCase() === group.toLowerCase()) : accts;
  const decision = noAccountPolicy(
    {
      totalAccounts: accts.length,
      inGroup: inGroup.map(a => ({
        enabled: a.enabled,
        blocked: a.status === 'blocked',
        quotaUntil: a.quotaUntil ?? null,
      })),
      requireQuota,
      now,
    },
    deepaiPolicy,
  );
  const messages: Record<typeof decision.reason, string> = {
    empty: 'No DeepAI account configured. Sign in, import desktop credentials, or add an API key in DeepAI.',
    group_empty: `No DeepAI account exists in group "${group}".`,
    all_disabled: 'All DeepAI accounts are disabled.',
    all_blocked: 'All eligible DeepAI accounts are blocked by upstream policy (social_login_required / email_unverified).',
    all_quota_exhausted: 'All DeepAI accounts have exhausted their daily Theos quota.',
    no_paid_quota: 'No DeepAI account has positive Theos balance remaining for this paid model.',
    none_eligible: 'No eligible DeepAI account is available right now.',
  };
  return new GatewayError(messages[decision.reason], decision.status, decision.type);
}

export function jsonErrorResponse(status: number, type: string, message: string, retryAfterSec?: number): Response {
  const headers: Record<string, string> = { 'content-type': 'application/json; charset=utf-8' };
  if (retryAfterSec && retryAfterSec > 0) headers['retry-after'] = String(retryAfterSec);
  return new Response(JSON.stringify({ error: { type, code: type, message } }), { status, headers });
}
