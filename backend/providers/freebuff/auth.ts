/**
 * Freebuff Browser OAuth CLI Login, Background Polling, Loopback Proof Server, and Logout.
 * Ported from `cli/src/login/login-flow.ts`, `cli/src/login/loopback-server.ts`,
 * `common/src/util/cli-login-loopback.ts`, and `cli/src/utils/codebuff-api.ts`.
 */
import crypto from 'node:crypto';
import { GatewayError } from '../../queue';
import { FREEBUFF_ID, freebuffPolicy, persist, redactError, settings } from '../../state';
import {
  bindProofPolicy,
  confirmRedirectPolicy,
  isChallengePolicy,
  isOwnLoopbackHostPolicy,
  loopbackPortPolicy,
  verifyBindProofPolicy,
  withCliFlowAttributionPolicy,
} from './auth-policy';
import { networkFetch } from '../../transport';
import { freebuffControlSender } from '../native-transport';
import { addFreebuffAccount, freebuffRouteId, freebuffState } from './pool';
import { codebuffBaseOf, freebuffSessions, probeFreebuffAccount } from './clients';
import type { FreebuffAccount } from '../../types';

export const CLI_LOGIN_LOOPBACK_PORT_PARAM = 'loopback_port';
export const CLI_LOGIN_BIND_PARAM = 'cli_bind';
export const CLI_LOGIN_CHALLENGE_PARAM = 'challenge';
export const CLI_LOGIN_CONFIRM_PATH = '/auth/login/confirm';
const LAUNCH_PREFIX = '/auth/login/launch/';

const LOOPBACK_DOMAIN = 'freebuff-cli-login-bind:v1';
const CHALLENGE_TOKEN_RE = /^[A-Za-z0-9_-]{43}$/;
const PORT_RE = /^[1-9][0-9]{3,4}$/;
const DEFAULT_POLL_INTERVAL_MS = 3_000;
const DEFAULT_LOGIN_LIFETIME_MS = 10 * 60_000;

export function cliLoginLoopbackPort(value: unknown): number | null {
  return loopbackPortPolicy(value, freebuffPolicy);
}

export function isCliLoginChallenge(value: unknown): value is string {
  return isChallengePolicy(value, freebuffPolicy);
}

export function cliLoginBindProof(fingerprintHash: string, challenge: string): string {
  return bindProofPolicy(fingerprintHash, challenge, freebuffPolicy);
}

export function verifyCliLoginBindProof(params: {
  fingerprintHash: string;
  challenge: string | null | undefined;
  proof: unknown;
}): boolean {
  return verifyBindProofPolicy(params.fingerprintHash, params.challenge, params.proof, freebuffPolicy);
}

export function cliLoginConfirmRedirect(params: {
  hostedLoginUrl: string;
  fingerprintHash: string;
  challenge: string;
}): string {
  const res = confirmRedirectPolicy(
    params.hostedLoginUrl,
    params.fingerprintHash,
    params.challenge,
    freebuffPolicy,
  );
  if (!res.ok) throw new TypeError(res.error);
  return res.url;
}

export interface LoginLoopbackHandle {
  launchUrl: string;
  port: number;
  stop(): void;
}

function isOwnLoopbackHost(host: string | null, port: number): boolean {
  return isOwnLoopbackHostPolicy(host, port, freebuffPolicy);
}

export function startFreebuffLoopbackServer(params: {
  hostedLoginUrl: string;
  fingerprintHash: string;
  lifetimeMs?: number;
}): LoginLoopbackHandle | null {
  try {
    const launchToken = crypto.randomBytes(32).toString('base64url');
    let hostedWithPort = params.hostedLoginUrl;
    let port = 0;

    const server = Bun.serve({
      hostname: '127.0.0.1',
      port: 0,
      fetch(req) {
        if (req.method !== 'GET' || !isOwnLoopbackHost(req.headers.get('host'), port)) {
          return new Response('forbidden', {
            status: 403,
            headers: { 'content-type': 'text/plain; charset=utf-8' },
          });
        }
        const url = new URL(req.url);
        if (url.pathname.startsWith(LAUNCH_PREFIX)) {
          if (url.pathname.slice(LAUNCH_PREFIX.length) === launchToken) {
            return new Response(null, {
              status: 302,
              headers: {
                location: hostedWithPort,
                'referrer-policy': 'no-referrer',
                'cache-control': 'no-store',
              },
            });
          }
          return new Response('This sign-in link has expired. Start again from PolyGate.', {
            status: 410,
            headers: { 'content-type': 'text/plain; charset=utf-8' },
          });
        }
        if (url.pathname === CLI_LOGIN_CONFIRM_PATH) {
          const challenge = url.searchParams.get(CLI_LOGIN_CHALLENGE_PARAM);
          if (!isCliLoginChallenge(challenge)) {
            return new Response('Start again from PolyGate.', {
              status: 410,
              headers: { 'content-type': 'text/plain; charset=utf-8' },
            });
          }
          return new Response(null, {
            status: 302,
            headers: {
              location: cliLoginConfirmRedirect({
                hostedLoginUrl: hostedWithPort,
                fingerprintHash: params.fingerprintHash,
                challenge,
              }),
              'referrer-policy': 'no-referrer',
              'cache-control': 'no-store',
            },
          });
        }
        return new Response('not found', {
          status: 404,
          headers: { 'content-type': 'text/plain; charset=utf-8' },
        });
      },
    });

    const listening = cliLoginLoopbackPort(server.port);
    if (!listening) {
      server.stop(true);
      return null;
    }
    port = listening;
    const hosted = new URL(params.hostedLoginUrl);
    hosted.searchParams.set(CLI_LOGIN_LOOPBACK_PORT_PARAM, String(port));
    hostedWithPort = hosted.toString();

    const timer = setTimeout(() => stop(), params.lifetimeMs ?? DEFAULT_LOGIN_LIFETIME_MS);
    (timer as { unref?: () => void }).unref?.();

    const stop = () => {
      clearTimeout(timer);
      try {
        server.stop(true);
      } catch {}
    };

    return {
      launchUrl: `http://127.0.0.1:${port}${LAUNCH_PREFIX}${launchToken}`,
      port,
      stop,
    };
  } catch {
    return null;
  }
}

export type FreebuffLoginState =
  | 'idle'
  | 'starting'
  | 'awaiting_user'
  | 'done'
  | 'cancelled'
  | 'expired'
  | 'error';

export type PublicFreebuffLoginStatus = {
  state: FreebuffLoginState;
  launchUrl: string;
  hostedLoginUrl: string;
  loopbackActive: boolean;
  expiresAt: string;
  email: string;
  accountId: string;
  error: string;
};

type InternalLoginFlow = {
  id: string;
  state: FreebuffLoginState;
  launchUrl: string;
  hostedLoginUrl: string;
  loopback: LoginLoopbackHandle | null;
  expiresAt: string;
  email: string;
  accountId: string;
  error: string;
  abort: AbortController;
};

let activeFlow: InternalLoginFlow | null = null;

function toPublicStatus(flow: InternalLoginFlow | null): PublicFreebuffLoginStatus {
  if (!flow) {
    return {
      state: 'idle',
      launchUrl: '',
      hostedLoginUrl: '',
      loopbackActive: false,
      expiresAt: '',
      email: '',
      accountId: '',
      error: '',
    };
  }
  return {
    state: flow.state,
    launchUrl: flow.launchUrl,
    hostedLoginUrl: flow.hostedLoginUrl,
    loopbackActive: !!flow.loopback,
    expiresAt: flow.expiresAt,
    email: flow.email,
    accountId: flow.accountId,
    error: flow.error,
  };
}

function withCliFlowAttribution(loginUrl: string, cliFlowId: string): string {
  return withCliFlowAttributionPolicy(loginUrl, cliFlowId, freebuffPolicy);
}

function stopFlowHandle(flow: InternalLoginFlow | null) {
  if (!flow) return;
  try {
    flow.abort.abort();
  } catch {}
  if (flow.loopback) {
    flow.loopback.stop();
    flow.loopback = null;
  }
}

export function getFreebuffLoginStatus(): PublicFreebuffLoginStatus {
  return toPublicStatus(activeFlow);
}

export function cancelFreebuffLogin(): PublicFreebuffLoginStatus {
  if (activeFlow) {
    stopFlowHandle(activeFlow);
    if (activeFlow.state === 'starting' || activeFlow.state === 'awaiting_user') {
      activeFlow.state = 'cancelled';
    }
  }
  return getFreebuffLoginStatus();
}

export async function startFreebuffLogin(opts: {
  allowLoopback?: boolean;
  routeId?: string;
} = {}): Promise<PublicFreebuffLoginStatus> {
  if (activeFlow) {
    stopFlowHandle(activeFlow);
  }

  const flowId = crypto.randomUUID();
  const fingerprintId = crypto.randomUUID();
  const cliFlowId = crypto.randomUUID();
  const routeId = freebuffRouteId(opts.routeId);
  const baseUrl = codebuffBaseOf();

  const flow: InternalLoginFlow = {
    id: flowId,
    state: 'starting',
    launchUrl: '',
    hostedLoginUrl: '',
    loopback: null,
    expiresAt: '',
    email: '',
    accountId: '',
    error: '',
    abort: new AbortController(),
  };
  activeFlow = flow;

  try {
    const codeUrl = `${baseUrl}/api/auth/cli/code`;
    const codeHeaders = { 'content-type': 'application/json' };
    const codeBody = JSON.stringify({ fingerprintId });
    const resp = await networkFetch(
      codeUrl,
      {
        method: 'POST',
        headers: codeHeaders,
        body: codeBody,
        signal: AbortSignal.any([flow.abort.signal, AbortSignal.timeout(20_000)]),
      },
      routeId,
      freebuffControlSender(codeUrl, 'cliCode', codeHeaders, codeBody),
    );
    const raw = await resp.text().catch(() => '');
    let data: any = null;
    try {
      data = raw ? JSON.parse(raw) : null;
    } catch {}
    if (!resp.ok || !data?.loginUrl || !data?.fingerprintHash || !data?.expiresAt) {
      throw new GatewayError(
        `Freebuff login request HTTP ${resp.status}: ${redactError(raw, 200)}`,
        resp.status >= 400 ? resp.status : 502,
      );
    }

    if (activeFlow?.id !== flowId || flow.abort.signal.aborted) {
      return getFreebuffLoginStatus();
    }

    const hostedLoginUrl = withCliFlowAttribution(String(data.loginUrl), cliFlowId);
    const fingerprintHash = String(data.fingerprintHash);
    const expiresAt = String(data.expiresAt);
    const expiresMs = Date.parse(expiresAt);
    const lifetimeMs = Number.isFinite(expiresMs)
      ? Math.max(30_000, expiresMs - Date.now())
      : DEFAULT_LOGIN_LIFETIME_MS;

    const canLoopback =
      opts.allowLoopback !== false &&
      (process.platform === 'win32' || process.platform === 'darwin');
    const loopback = canLoopback
      ? startFreebuffLoopbackServer({
          hostedLoginUrl,
          fingerprintHash,
          lifetimeMs,
        })
      : null;

    flow.hostedLoginUrl = hostedLoginUrl;
    flow.launchUrl = loopback ? loopback.launchUrl : hostedLoginUrl;
    flow.loopback = loopback;
    flow.expiresAt = expiresAt;
    flow.state = 'awaiting_user';

    void pollFreebuffLogin({
      flow,
      baseUrl,
      routeId,
      fingerprintId,
      fingerprintHash,
      expiresAt,
      deadlineMs: Number.isFinite(expiresMs) ? expiresMs : Date.now() + DEFAULT_LOGIN_LIFETIME_MS,
    });

    return toPublicStatus(flow);
  } catch (e: any) {
    stopFlowHandle(flow);
    if (flow.state !== 'cancelled') {
      if (flow.abort.signal.aborted) {
        flow.state = 'cancelled';
        flow.error = 'Sign-in cancelled.';
      } else {
        flow.state = 'error';
        flow.error = redactError(e?.message || String(e), 300);
      }
    }
    throw e;
  }
}

async function pollFreebuffLogin(params: {
  flow: InternalLoginFlow;
  baseUrl: string;
  routeId: string;
  fingerprintId: string;
  fingerprintHash: string;
  expiresAt: string;
  deadlineMs: number;
}) {
  const { flow, baseUrl, routeId, fingerprintId, fingerprintHash, expiresAt, deadlineMs } = params;
  while (activeFlow?.id === flow.id && !flow.abort.signal.aborted) {
    if (Date.now() >= deadlineMs) {
      stopFlowHandle(flow);
      flow.state = 'expired';
      flow.error = 'Sign-in link expired before approval.';
      return;
    }

    await sleepAbortable(DEFAULT_POLL_INTERVAL_MS, flow.abort.signal);
    if (activeFlow?.id !== flow.id || flow.abort.signal.aborted) return;

    try {
      const url = new URL(`${baseUrl}/api/auth/cli/status`);
      url.searchParams.set('fingerprintId', fingerprintId);
      url.searchParams.set('fingerprintHash', fingerprintHash);
      url.searchParams.set('expiresAt', expiresAt);

      const statusUrl = url.toString();
      const resp = await networkFetch(
        statusUrl,
        {
          method: 'GET',
          signal: AbortSignal.any([flow.abort.signal, AbortSignal.timeout(15_000)]),
        },
        routeId,
        freebuffControlSender(statusUrl, 'cliStatus', {}),
      );
      if (resp.ok) {
        const data = (await resp.json().catch(() => null)) as { user?: Record<string, any> } | null;
        const user = data?.user;
        if (user && typeof user === 'object') {
          const authToken = String(user.authToken || user.token || user.access_token || '').trim();
          if (authToken.length >= 8) {
            const email = typeof user.email === 'string' ? user.email.trim() : '';
            const name =
              (typeof user.name === 'string' && user.name.trim()) ||
              email ||
              'Freebuff';
            const userId = typeof user.id === 'string' ? user.id.trim() : '';
            const { account } = addFreebuffAccount({
              token: authToken,
              name,
              kind: 'bearer',
              persistVault: false,
            });
            if (userId) account.userId = userId;
            if (email) account.email = email;
            account.fingerprintId = fingerprintId;
            account.fingerprintHash = fingerprintHash;
            persist();

            stopFlowHandle(flow);
            flow.email = email;
            flow.accountId = account.id;
            flow.state = 'done';
            void probeFreebuffAccount(account, freebuffRouteId())
              .then(() => {
                if (settings.providers?.some(p => p.id === FREEBUFF_ID && p.enabled)) {
                  return import('../../providers').then(m => m.discover(FREEBUFF_ID));
                }
              })
              .catch(() => {});
            return;
          }
        }
      } else {
        await resp.body?.cancel().catch(() => {});
      }
    } catch {
      // Transient poll failure; keep retrying until deadline or abort
    }
  }
}

export async function freebuffLogoutAccount(
  acct: FreebuffAccount,
  routeId: string = freebuffRouteId(),
): Promise<boolean> {
  if (acct.kind !== 'bearer') {
    throw new GatewayError('CLI logout applies only to Bearer PAT accounts', 400);
  }
  const baseUrl = codebuffBaseOf();
  const logoutUrl = `${baseUrl}/api/auth/cli/logout`;
  const logoutHeaders = {
    authorization: `Bearer ${acct.token}`,
    'content-type': 'application/json',
  };
  const logoutBody = JSON.stringify({
    ...(acct.userId ? { userId: acct.userId } : {}),
    ...(acct.fingerprintId ? { fingerprintId: acct.fingerprintId } : {}),
    ...(acct.fingerprintHash ? { fingerprintHash: acct.fingerprintHash } : {}),
  });
  const resp = await networkFetch(
    logoutUrl,
    {
      method: 'POST',
      headers: logoutHeaders,
      body: logoutBody,
      signal: AbortSignal.timeout(15_000),
    },
    routeId,
    freebuffControlSender(logoutUrl, 'cliLogout', logoutHeaders, logoutBody),
  );
  await resp.body?.cancel().catch(() => {});
  if (!resp.ok && resp.status !== 401 && resp.status !== 404) {
    throw new GatewayError(`Freebuff logout HTTP ${resp.status}`, resp.status >= 400 ? resp.status : 502);
  }
  freebuffSessions.clearActive(acct.id);
  acct.fingerprintId = undefined;
  acct.fingerprintHash = undefined;
  acct.sessionStatus = 'ended';
  acct.instanceId = undefined;
  acct.expiresAt = '';
  persist();
  return true;
}

function sleepAbortable(ms: number, signal: AbortSignal): Promise<void> {
  if (signal.aborted) return Promise.resolve();
  return new Promise(resolve => {
    const onAbort = () => {
      clearTimeout(t);
      resolve();
    };
    const t = setTimeout(() => {
      signal.removeEventListener('abort', onAbort);
      resolve();
    }, ms);
    (t as { unref?: () => void }).unref?.();
    signal.addEventListener('abort', onAbort, { once: true });
  });
}

// Unused helper retained for clean type checking of state reference
void freebuffState;
