import crypto from 'node:crypto';
import { freebuffState, instanceIdForCookie } from './pool';
import { clientEnvironmentHeader, FREEBUFF_CLIENT_ENV_HEADER, freebucksTimeZoneHeaders } from './extras';
import { DEFAULT_CLI_VERSION } from './models';

export const WEB_HOST = 'https://freebuff.com';
export const CODEBUFF_API_BASE = 'https://www.codebuff.com';
export const DESKTOP_UA =
  'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/151.0.0.0 Safari/537.36';
export const CODEBUFF_HEADER_UA =
  'ai-sdk/openai-compatible/0.0.0-test/codebuff ai-sdk/provider-utils/3.0.25 runtime/browser';
export const DESKTOP_BELOW_CHAT = 'Desktop-Below-Chat';

export const FREEBUFF_SESSION_PATH = '/api/v1/freebuff/session';
export const FREEBUFF_SESSION_ADMISSION_PATH = '/api/v1/freebuff/session/admission';
export const FREEBUFF_SESSION_REUSE_PATH = '/api/v1/freebuff/session/reuse';
export const FREEBUFF_SESSION_ATTEMPT_PATH = '/api/v1/freebuff/session/attempt';

export const FREEBUFF_INSTANCE_HEADER = 'x-freebuff-instance-id';
export const FREEBUFF_REUSE_INSTANCE_HEADER = 'x-freebuff-reuse-instance-id';
export const FREEBUFF_MODEL_HEADER = 'x-freebuff-model';
export const FREEBUFF_WALLET_SPEND_LIMIT_HEADER = 'x-freebuff-wallet-spend-limit';
export const FREEBUFF_INCLUDE_UNUSED_RATE_LIMITS_HEADER = 'x-freebuff-include-unused-rate-limits';
export const FREEBUFF_COMPACT_SESSION_HEADER = 'x-freebuff-compact-session';
export const FREEBUFF_MULTI_SESSION_HEADER = 'x-freebuff-multi-session';
export const FREEBUFF_HEARTBEAT_HEADER = 'x-freebuff-heartbeat';
export const FREEBUFF_TAKEOVER_INSTANCE_HEADER = 'x-freebuff-takeover-instance-id';
export const FREEBUFF_SESSION_RENEWAL_HEADER = 'x-freebuff-session-renewal-id';
export const FREEBUFF_PURCHASE_CONTINUITY_HEADER = 'x-freebuff-purchase-continuity';
export const FREEBUFF_CLIENT_VERSION_HEADER = 'x-freebuff-client-version';
export const FREEBUFF_ACTING_USER_HEADER = 'x-freebuff-acting-user-id';
export const FREEBUFF_DESKTOP_ATTEMPT_HEADER = 'x-freebuff-desktop-attempt-id';
export const FREEBUFF_SSE_GZIP_RECOVERY_HEADER = 'x-freebuff-sse-gzip-recovery';

export const FREEBUFF_CLI_CLAIM_PREFIX = 'cli:';
export const SESSION_POLL_INTERVAL_SEC = 5;
export const SESSION_HEARTBEAT_INTERVAL_SEC = 45;

export function newFreebuffCliInstanceId(): string {
  return `${FREEBUFF_CLI_CLAIM_PREFIX}${crypto.randomUUID()}`;
}

export function freebuffCliAttemptId(instanceId?: string): string | undefined {
  return instanceId?.startsWith(FREEBUFF_CLI_CLAIM_PREFIX)
    ? instanceId.slice(FREEBUFF_CLI_CLAIM_PREFIX.length)
    : undefined;
}

export type FreeSessionGateCode =
  | 'session_expired'
  | 'waiting_room_required'
  | 'session_superseded'
  | null;

export function classifyFreeSessionGate(statusCode?: number, errorCode?: string | null): FreeSessionGateCode {
  if (errorCode === 'session_expired' && (statusCode === undefined || statusCode === 410)) {
    return 'session_expired';
  }
  if (errorCode === 'waiting_room_required' && (statusCode === undefined || statusCode === 428)) {
    return 'waiting_room_required';
  }
  if (errorCode === 'session_superseded' && (statusCode === undefined || statusCode === 409)) {
    return 'session_superseded';
  }
  return null;
}

export function mergeCompactActiveSession<T extends Record<string, any>>(
  current: T | null | undefined,
  next: T,
): T | null {
  if (!current || current.status !== 'active' || next.status !== 'active') return null;
  const curId = current.instanceId ?? current.instance_id;
  const nextId = next.instanceId ?? next.instance_id;
  if (curId !== nextId || current.model !== next.model) return null;
  return {
    ...next,
    rateLimit: next.rateLimit ?? current.rateLimit,
    rateLimitsByModel: next.rateLimitsByModel ?? next.rate_limits_by_model ?? current.rateLimitsByModel ?? current.rate_limits_by_model,
    subscription: next.subscription ?? current.subscription,
    freebucks: next.freebucks !== undefined ? next.freebucks : current.freebucks,
  };
}

export function webHostOf(): string {
  return (freebuffState().webHost || WEB_HOST).trim().replace(/\/+$/, '');
}

export function codebuffBaseOf(): string {
  const raw = (freebuffState().baseUrl || CODEBUFF_API_BASE).trim().replace(/\/+$/, '');
  return raw === 'https://codebuff.com' ? 'https://www.codebuff.com' : raw;
}

export function cliVersionOf(): string {
  return (freebuffState().cliVersion || DEFAULT_CLI_VERSION).trim() || DEFAULT_CLI_VERSION;
}

export function webHeaders(cookie: string, json: boolean): Record<string, string> {
  const h: Record<string, string> = {
    cookie,
    origin: WEB_HOST,
    referer: `${WEB_HOST}/chat`,
    accept: '*/*',
    'user-agent': DESKTOP_UA,
    'x-freebuff-instance-id': instanceIdForCookie(cookie),
  };
  if (json) h['content-type'] = 'application/json';
  return h;
}

export function bearerHeaders(token: string, extra?: Record<string, string>): Record<string, string> {
  return {
    authorization: `Bearer ${token}`,
    'content-type': 'application/json',
    'user-agent': CODEBUFF_HEADER_UA,
    [FREEBUFF_CLIENT_VERSION_HEADER]: cliVersionOf(),
    ...freebucksTimeZoneHeaders(),
    [FREEBUFF_CLIENT_ENV_HEADER]: clientEnvironmentHeader(),
    ...extra,
  };
}
