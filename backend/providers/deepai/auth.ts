import { createHash, randomBytes, timingSafeEqual } from 'node:crypto';
import { existsSync, readFileSync, statSync } from 'node:fs';
import { createServer, type Server } from 'node:http';
import os from 'node:os';
import path from 'node:path';
import { GatewayError } from '../../queue';
import { settings, persist, redactError } from '../../state';
import { cancellable } from '../../cancel';
import {
  buildDeepaiHeaders,
  deepaiAccounts,
  deepaiFetch,
  deepaiModelUrl,
  deepaiOAuthOrigin,
  deepaiRootUrl,
  deepaiRouteId,
  deepaiState,
  maskApiKeyHint,
  needsQuotaRefresh,
  probeAccountTheos,
  publicDeepaiAccount,
  sortByDue,
  DEEPAI_PATH_PREFIX,
} from './pool';
import { newMachineUuid } from './machine';
import type { DeepaiAccount } from '../../types';

const LOGIN_TTL_MS = 10 * 60_000;
const CREDENTIAL_FILE = 'deepai-account.bin';
let exchangeBackoffBaseMs = 500;

export function __setExchangeBackoffForTest(ms: number) {
  exchangeBackoffBaseMs = Math.max(0, ms);
}

function base64Url(buf: Buffer): string {
  return buf.toString('base64').replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/g, '');
}

export function generatePkce(): { verifier: string; challenge: string; method: 'S256' } {
  const verifier = base64Url(randomBytes(32));
  const challenge = base64Url(createHash('sha256').update(verifier, 'ascii').digest());
  return { verifier, challenge, method: 'S256' };
}

function safeEqual(a: string, b: string): boolean {
  const ba = Buffer.from(a);
  const bb = Buffer.from(b);
  return ba.length === bb.length && timingSafeEqual(ba, bb);
}

function randomFallbackPort(): number {
  return 45000 + (randomBytes(2).readUInt16BE(0) % 10000);
}

export type DeepaiLoginStatus = {
  id: string;
  running: boolean;
  status: 'idle' | 'pending' | 'succeeded' | 'failed' | 'cancelled' | 'expired';
  authUrl?: string;
  redirectUri?: string;
  port?: number;
  callbackListening?: boolean;
  expiresAt?: number;
  account?: ReturnType<typeof publicDeepaiAccount>;
  error?: string;
};

type LoginSession = {
  id: string;
  state: string;
  port: number;
  verifier: string;
  challenge: string;
  authUrl: string;
  redirectUri: string;
  callbackListening: boolean;
  createdAt: number;
  expiresAt: number;
  server?: Server;
  status: 'pending' | 'succeeded' | 'failed' | 'cancelled' | 'expired';
  exchanging: boolean;
  consumed: boolean;
  account?: ReturnType<typeof publicDeepaiAccount>;
  error?: string;
};

let activeLogin: LoginSession | null = null;
let loginGen = 0;

function stopSessionServer(s: LoginSession | null) {
  if (!s?.server) return;
  const srv = s.server;
  s.server = undefined;
  try { srv.closeAllConnections?.(); } catch { /* ignore */ }
  try { srv.close(); } catch { /* ignore */ }
}

function checkLoginExpiry(s: LoginSession | null) {
  if (!s) return;
  if (s.status === 'pending' && Date.now() > s.expiresAt) {
    s.status = 'expired';
    s.error = 'DeepAI sign-in session expired (10 minutes). Start a new sign-in.';
    stopSessionServer(s);
  }
}

export function buildDeepaiSignInUrl(state: string, port: number, challenge: string): string {
  const u = new URL(`${deepaiOAuthOrigin()}${DEEPAI_PATH_PREFIX}/desktop_auth/`);
  if (challenge) {
    u.searchParams.set('code_challenge', challenge);
    u.searchParams.set('code_challenge_method', 'S256');
  }
  u.searchParams.set('port', String(port));
  u.searchParams.set('state', state);
  return u.toString();
}

function retryableExchangeStatus(status: number): boolean {
  return status === 409 || status === 500 || status === 502 || status === 503 || status === 504;
}

function sleepAbortable(ms: number, signal?: AbortSignal): Promise<void> {
  if (ms <= 0) return Promise.resolve();
  return new Promise((resolve, reject) => {
    if (signal?.aborted) { reject(signal.reason || new Error('Aborted')); return; }
    const timer = setTimeout(() => {
      signal?.removeEventListener('abort', onAbort);
      resolve();
    }, ms);
    timer.unref?.();
    const onAbort = () => {
      clearTimeout(timer);
      reject(signal?.reason || new Error('Aborted'));
    };
    signal?.addEventListener('abort', onAbort, { once: true });
  });
}

export async function exchangeDeepaiCode(
  code: string,
  verifier: string,
  routeId?: string,
  signal?: AbortSignal,
): Promise<{ apiKey: string; username: string; isPro: boolean }> {
  const cleanCode = code.trim();
  if (!cleanCode) throw new GatewayError('Authorization code is required', 400, 'invalid_request_error');
  const payload = verifier ? { code: cleanCode, code_verifier: verifier } : { code: cleanCode };
  const bodyStr = JSON.stringify(payload);

  let recoverable = !!verifier;
  let status = 500;
  let respBody = '';

  for (let attempt = 0; ; attempt++) {
    if (signal?.aborted) throw new GatewayError('Sign-in cancelled', 499, 'cancelled');
    const pathUrl = deepaiModelUrl(recoverable ? '/desktop_auth/exchange/v2/' : '/desktop_auth/exchange/');
    let res: Response;
    try {
      res = await deepaiFetch(pathUrl, {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: bodyStr,
        signal: signal ? AbortSignal.any([cancellable(25_000), signal]) : cancellable(25_000),
      }, routeId);
    } catch (e: any) {
      if (recoverable && attempt < 2 && !signal?.aborted) {
        const waitMs = Math.min(2000, exchangeBackoffBaseMs * (attempt + 1));
        await sleepAbortable(waitMs, signal);
        continue;
      }
      throw new GatewayError(`DeepAI login exchange failed: ${redactError(e?.message || String(e), 200)}`, 502, 'upstream_error');
    }

    if (recoverable && attempt === 0 && res.status === 404) {
      await res.body?.cancel().catch(() => {});
      recoverable = false;
      continue;
    }
    if (recoverable && attempt < 2 && retryableExchangeStatus(res.status)) {
      await res.body?.cancel().catch(() => {});
      const waitMs = Math.min(2000, exchangeBackoffBaseMs * (attempt + 1));
      await sleepAbortable(waitMs, signal);
      continue;
    }

    status = res.status;
    respBody = await res.text().catch(() => '');
    break;
  }

  if (status < 200 || status >= 300) {
    throw new GatewayError(
      `DeepAI login exchange failed (HTTP ${status}): ${redactError(respBody.replace(/\s+/g, ' ').trim(), 200)}`,
      status >= 400 && status < 500 ? status : 502,
      'oauth_exchange_failed',
    );
  }

  let parsed: any;
  try { parsed = JSON.parse(respBody); } catch {
    throw new GatewayError('Failed to parse DeepAI login exchange response', 502, 'oauth_exchange_failed');
  }
  const apiKey = String(parsed?.api_key || parsed?.apiKey || '').trim();
  if (!apiKey || /[\r\n\s]/.test(apiKey)) {
    throw new GatewayError('DeepAI login exchange response did not contain a valid API key', 502, 'oauth_exchange_failed');
  }
  return {
    apiKey,
    username: String(parsed?.username || '').trim(),
    isPro: !!(parsed?.is_pro ?? parsed?.isPro),
  };
}

export function enrollDeepaiAccount(input: {
  apiKey: string;
  name?: string;
  group?: string;
  isPro?: boolean;
  source: 'oauth' | 'app' | 'manual';
}): { account: DeepaiAccount; imported: boolean; updated: boolean } {
  const key = input.apiKey.trim();
  if (!key || key.length > 512 || /[\s\r\n]/.test(key)) {
    throw new GatewayError('Enter a valid DeepAI API key without whitespace', 400, 'invalid_request_error');
  }
  const accts = deepaiAccounts();
  const cleanName = (input.name || '').trim() || `DeepAI ${maskApiKeyHint(key)}`;
  const cleanGroup = (input.group || '').trim() || 'default';
  const existing = accts.find(a => a.apiKey === key);
  if (existing) {
    if (input.name?.trim()) existing.name = input.name.trim();
    if (input.group?.trim()) existing.group = cleanGroup;
    if (input.isPro !== undefined) existing.isPro = !!input.isPro;
    existing.enabled = true;
    existing.status = existing.status === 'blocked' ? 'unknown' : existing.status || 'unknown';
    existing.lastError = '';
    if (!existing.machineId) existing.machineId = newMachineUuid();
    persist();
    return { account: existing, imported: false, updated: true };
  }

  const acct: DeepaiAccount = {
    id: randomBytes(8).toString('hex'),
    name: cleanName,
    apiKey: key,
    isPro: !!input.isPro,
    enabled: true,
    group: cleanGroup,
    addedAt: Date.now(),
    status: 'unknown',
    machineId: newMachineUuid(),
    source: input.source,
  };
  accts.push(acct);
  persist();
  return { account: acct, imported: true, updated: false };
}

async function redeemCodeForSession(session: LoginSession, code: string): Promise<boolean> {
  try {
    const creds = await exchangeDeepaiCode(code, session.verifier);
    if (session.status === 'cancelled') return false;
    const enrolled = enrollDeepaiAccount({
      apiKey: creds.apiKey,
      name: creds.username || undefined,
      isPro: creds.isPro,
      source: 'oauth',
    });
    session.account = publicDeepaiAccount(enrolled.account);
    session.status = 'succeeded';
    session.consumed = true;
    return true;
  } catch (e: any) {
    if (session.status !== 'cancelled') {
      session.status = 'failed';
      session.error = redactError(e?.message || String(e), 300);
    }
    throw e;
  } finally {
    session.exchanging = false;
  }
}

export async function startDeepaiLogin(): Promise<DeepaiLoginStatus> {
  const myGen = ++loginGen;
  if (activeLogin) {
    activeLogin.status = 'cancelled';
    stopSessionServer(activeLogin);
    activeLogin = null;
  }

  const id = randomBytes(12).toString('hex');
  const state = randomBytes(32).toString('hex');
  const pkce = generatePkce();
  const createdAt = Date.now();
  const session: LoginSession = {
    id,
    state,
    port: 0,
    verifier: pkce.verifier,
    challenge: pkce.challenge,
    authUrl: '',
    redirectUri: '',
    callbackListening: false,
    createdAt,
    expiresAt: createdAt + LOGIN_TTL_MS,
    status: 'pending',
    exchanging: false,
    consumed: false,
  };

  const server = createServer((req, res) => {
    const u = new URL(req.url || '/', 'http://127.0.0.1');
    if (req.method !== 'GET' || u.pathname !== '/auth-callback') {
      res.writeHead(404, { 'content-type': 'text/plain; charset=utf-8' });
      res.end('Not found');
      return;
    }
    const code = u.searchParams.get('code') || '';
    const cbState = u.searchParams.get('state') || '';
    if (!code || code.length > 4096 || !cbState || !safeEqual(cbState, session.state)) {
      res.writeHead(400, { 'content-type': 'text/plain; charset=utf-8' });
      res.end('Invalid DeepAI sign-in callback.');
      return;
    }
    checkLoginExpiry(session);
    if (session.status !== 'pending' || session.consumed || session.exchanging) {
      res.writeHead(409, { 'content-type': 'text/plain; charset=utf-8' });
      res.end('This sign-in link was already used or cancelled.');
      return;
    }
    session.exchanging = true;
    void redeemCodeForSession(session, code).then(
      ok => {
        if (!ok) {
          res.writeHead(409, { 'content-type': 'text/plain; charset=utf-8', 'cache-control': 'no-store' });
          res.end('DeepAI sign-in was cancelled.', () => {
            stopSessionServer(session);
          });
          return;
        }
        res.writeHead(200, { 'content-type': 'text/html; charset=utf-8', 'cache-control': 'no-store' });
        res.end('<!doctype html><html><body><h2>Signed in to DeepAI Code</h2><p>You can close this tab and return to Polygate.</p></body></html>', () => {
          stopSessionServer(session);
        });
      },
      () => {
        res.writeHead(502, { 'content-type': 'text/plain; charset=utf-8', 'cache-control': 'no-store' });
        res.end('DeepAI sign-in exchange failed. Return to Polygate and try again.', () => {
          stopSessionServer(session);
        });
      },
    );
  });

  try {
    await new Promise<void>((resolve, reject) => {
      server.once('error', reject);
      server.listen(0, '127.0.0.1', () => {
        server.removeListener('error', reject);
        resolve();
      });
    });
    if (myGen !== loginGen) {
      try { server.close(); } catch { /* ignore */ }
      return getDeepaiLoginStatus();
    }
    const addr = server.address();
    session.port = typeof addr === 'object' && addr ? addr.port : randomFallbackPort();
    session.server = server;
    session.callbackListening = true;
    server.unref?.();
  } catch {
    try { server.close(); } catch { /* ignore */ }
    session.port = randomFallbackPort();
    session.callbackListening = false;
  }

  session.redirectUri = `http://127.0.0.1:${session.port}/auth-callback`;
  session.authUrl = buildDeepaiSignInUrl(session.state, session.port, session.challenge);
  activeLogin = session;
  return getDeepaiLoginStatus();
}

export function getDeepaiLoginStatus(): DeepaiLoginStatus {
  if (!activeLogin) return { id: '', running: false, status: 'idle' };
  checkLoginExpiry(activeLogin);
  return {
    id: activeLogin.id,
    running: activeLogin.status === 'pending',
    status: activeLogin.status,
    authUrl: activeLogin.authUrl,
    redirectUri: activeLogin.redirectUri,
    port: activeLogin.port,
    callbackListening: activeLogin.callbackListening,
    expiresAt: activeLogin.expiresAt,
    ...(activeLogin.account ? { account: activeLogin.account } : {}),
    ...(activeLogin.error ? { error: activeLogin.error } : {}),
  };
}

export function cancelDeepaiLogin(): DeepaiLoginStatus {
  if (activeLogin) {
    activeLogin.status = 'cancelled';
    stopSessionServer(activeLogin);
  }
  return getDeepaiLoginStatus();
}

export function closeDeepaiLogins() {
  if (activeLogin) {
    stopSessionServer(activeLogin);
    activeLogin = null;
  }
}

export async function submitDeepaiLoginCallback(input: { url?: string; code?: string; state?: string }): Promise<DeepaiLoginStatus> {
  const session = activeLogin;
  if (!session) throw new GatewayError('No active DeepAI sign-in session. Start sign-in first.', 400, 'invalid_request_error');
  checkLoginExpiry(session);
  if (session.status !== 'pending') {
    throw new GatewayError(session.error || `DeepAI sign-in session is already ${session.status}`, 409, 'conflict');
  }
  if (session.consumed || session.exchanging) {
    throw new GatewayError('This sign-in link was already used or is currently completing', 409, 'conflict');
  }

  let code = (input.code || '').trim();
  let cbState = (input.state || '').trim();
  if (input.url && input.url.trim()) {
    let parsed: URL;
    try { parsed = new URL(input.url.trim()); } catch {
      throw new GatewayError('Enter the full callback URL returned by the browser', 400, 'invalid_request_error');
    }
    code = parsed.searchParams.get('code') || code;
    cbState = parsed.searchParams.get('state') || cbState;
  }
  if (!code || code.length > 4096) {
    throw new GatewayError('Callback is missing the authorization code', 400, 'invalid_request_error');
  }
  if (cbState && !safeEqual(cbState, session.state)) {
    throw new GatewayError('Callback state mismatch — start a fresh sign-in session', 400, 'invalid_request_error');
  }
  if (!cbState && input.url) {
    throw new GatewayError('Callback URL is missing state parameter', 400, 'invalid_request_error');
  }

  session.exchanging = true;
  try {
    await redeemCodeForSession(session, code);
  } finally {
    stopSessionServer(session);
  }
  return getDeepaiLoginStatus();
}

function desktopBaseDirs(explicitPath?: string): string[] {
  const dirs: string[] = [];
  if (explicitPath?.trim()) dirs.push(explicitPath.trim());
  for (const envName of ['T3CODE_HOME', 'DEEPAI_CODE_HOME']) {
    const val = process.env[envName]?.trim();
    if (val) dirs.push(val);
  }
  dirs.push(path.join(os.homedir(), '.deepai-code'));
  return [...new Set(dirs)];
}

export function candidateDeepaiCredPaths(explicitPath?: string): string[] {
  const out: string[] = [];
  const trimmed = explicitPath?.trim();
  if (trimmed) {
    try {
      if (existsSync(trimmed) && statSync(trimmed).isFile()) out.push(trimmed);
    } catch { /* ignore */ }
  }
  for (const base of desktopBaseDirs(trimmed)) {
    out.push(
      path.join(base, CREDENTIAL_FILE),
      path.join(base, 'userdata', 'secrets', CREDENTIAL_FILE),
      path.join(base, 'secrets', CREDENTIAL_FILE),
      path.join(base, 'dev', 'secrets', CREDENTIAL_FILE),
    );
  }
  return [...new Set(out)];
}

function parseDesktopCredFile(filePath: string): { apiKey: string; username: string; isPro: boolean } {
  let raw: string;
  try { raw = readFileSync(filePath, 'utf8'); } catch (e: any) {
    throw new GatewayError(`Could not read DeepAI credentials at ${filePath}: ${e?.message || e}`, 400);
  }
  let parsed: any;
  try { parsed = JSON.parse(raw); } catch {
    throw new GatewayError(`Credentials file ${filePath} is not valid JSON`, 400);
  }
  const apiKey = String(parsed?.apiKey || parsed?.api_key || '').trim();
  if (!apiKey || /[\r\n\s]/.test(apiKey)) {
    throw new GatewayError(`Credentials file ${filePath} does not contain an API key`, 400);
  }
  return {
    apiKey,
    username: String(parsed?.username || '').trim(),
    isPro: !!(parsed?.isPro ?? parsed?.is_pro),
  };
}

export function detectLocalDeepai(explicitPath?: string): {
  found: boolean;
  path?: string;
  username?: string;
  isPro?: boolean;
  error?: string;
} {
  let lastPath: string | undefined;
  let lastError: string | undefined;
  for (const file of candidateDeepaiCredPaths(explicitPath)) {
    try {
      if (!existsSync(file) || !statSync(file).isFile()) continue;
      const creds = parseDesktopCredFile(file);
      return { found: true, path: file, username: creds.username || undefined, isPro: creds.isPro };
    } catch (e: any) {
      lastPath = file;
      lastError = e?.message || String(e);
    }
  }
  return lastError ? { found: false, path: lastPath, error: lastError } : { found: false };
}

export async function importLocalDeepaiCredentials(explicitPath?: string) {
  const candidates = candidateDeepaiCredPaths(explicitPath);
  let lastErr: Error | undefined;
  for (const file of candidates) {
    try {
      if (!existsSync(file) || !statSync(file).isFile()) continue;
      const creds = parseDesktopCredFile(file);
      const enrolled = enrollDeepaiAccount({
        apiKey: creds.apiKey,
        name: creds.username || undefined,
        isPro: creds.isPro,
        source: 'app',
      });
      return {
        ...enrolled,
        path: file,
        account: publicDeepaiAccount(enrolled.account),
      };
    } catch (e: any) {
      lastErr = e;
    }
  }
  if (lastErr) throw lastErr;
  throw new GatewayError(`No DeepAI Code desktop credentials (${CREDENTIAL_FILE}) found on this computer`, 404);
}

export function addManualDeepaiAccount(input: { apiKey: unknown; name?: unknown; group?: unknown; isPro?: unknown }) {
  const res = enrollDeepaiAccount({
    apiKey: String(input.apiKey || ''),
    name: typeof input.name === 'string' ? input.name : undefined,
    group: typeof input.group === 'string' ? input.group : undefined,
    isPro: typeof input.isPro === 'boolean' ? input.isPro : undefined,
    source: 'manual',
  });
  return {
    imported: res.imported,
    updated: res.updated,
    account: publicDeepaiAccount(res.account),
  };
}

export function updateDeepaiAccount(
  id: string,
  patch: { name?: unknown; enabled?: unknown; group?: unknown; clearErrors?: unknown; assignMachine?: unknown },
) {
  const acct = deepaiAccounts().find(a => a.id === id);
  if (!acct) throw new GatewayError('DeepAI account not found', 404);
  if (typeof patch.name === 'string' && patch.name.trim()) acct.name = patch.name.trim().slice(0, 80);
  if (typeof patch.enabled === 'boolean') acct.enabled = patch.enabled;
  if (typeof patch.group === 'string') acct.group = patch.group.trim().slice(0, 40) || 'default';
  if (patch.clearErrors === true) {
    acct.status = 'unknown';
    acct.lastError = '';
    acct.lastErrAt = 0;
    acct.failures = 0;
    acct.quotaUntil = 0;
    acct.probeAfter = 0;
    acct.probeFailures = 0;
    acct.checkInLockedUntil = 0;
  }
  if (patch.assignMachine === true) {
    acct.machineId = newMachineUuid();
  }
  persist();
  return publicDeepaiAccount(acct);
}

export function removeDeepaiAccount(id: string) {
  const s = deepaiState();
  const before = s.accounts.length;
  s.accounts = s.accounts.filter(a => a.id !== id);
  if (s.accounts.length === before) throw new GatewayError('DeepAI account not found', 404);
  persist();
}

export async function probeAllDeepaiAccounts(opts: { staleOnly?: boolean; group?: string; limit?: number } = {}) {
  const now = Date.now();
  const g = (opts.group || '').trim().toLowerCase();
  let list = deepaiAccounts().filter(a => a.enabled && (!g || (a.group || 'default').toLowerCase() === g));
  if (opts.staleOnly) {
    list = sortByDue(list.filter(a => needsQuotaRefresh(a, now, 0)), now);
  }
  const limit = opts.limit && opts.limit > 0 ? opts.limit : 200;
  const remaining = Math.max(0, list.length - limit);
  const batch = list.slice(0, limit);
  const results: { id: string; name: string; ok: boolean; error?: string }[] = [];

  let cursor = 0;
  await Promise.all(Array.from({ length: Math.min(4, Math.max(1, batch.length)) }, async () => {
    while (cursor < batch.length) {
      const a = batch[cursor++];
      const r = await probeAccountTheos(a, { strict: true, timeoutMs: 20_000 });
      results.push({ id: a.id, name: a.name, ok: r.ok, ...(r.error ? { error: r.error } : {}) });
    }
  }));

  return {
    probed: results.length,
    succeeded: results.filter(x => x.ok).length,
    failed: results.filter(x => !x.ok).length,
    remaining,
    results,
  };
}

export async function fetchDeepaiUsageSummary(account: DeepaiAccount, routeId?: string, signal?: AbortSignal) {
  const res = await deepaiFetch(deepaiRootUrl('/get_usage_summary'), {
    method: 'GET',
    headers: buildDeepaiHeaders(account),
    signal: signal ? AbortSignal.any([cancellable(20_000), signal]) : cancellable(20_000),
  }, deepaiRouteId(routeId));
  const raw = await res.text().catch(() => '');
  if (!res.ok) {
    throw new GatewayError(
      `DeepAI usage query failed (HTTP ${res.status}): ${redactError(raw.replace(/\s+/g, ' ').trim(), 200)}`,
      res.status >= 400 && res.status < 500 ? res.status : 502,
      'upstream_error',
    );
  }
  try {
    return JSON.parse(raw);
  } catch {
    throw new GatewayError('DeepAI usage summary response was not valid JSON', 502, 'upstream_error');
  }
}
