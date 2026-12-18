import { createDecipheriv, createHash, randomBytes, randomUUID } from 'node:crypto';
import { execFile } from 'node:child_process';
import { existsSync, readFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { zcodeDataDir } from './paths';
import { promisify } from 'node:util';
import { GatewayError } from '../../queue';
import { logEvent } from '../../logbook';
import { notify } from '../../notifications';
import { persist, redactError, settings, ZAI_BASE, ZAI_ID } from '../../state';
import { networkFetch, routeForProvider } from '../../transport';
import type { ZaiAccount } from '../../types';
import {
  accountPoolState,
  APP_VERSION,
  bumpCredentialGeneration,
  capModel,
  clearQuotaCap,
  clientHeaders,
  credentialKey,
  DEFAULT_POOL_SETTINGS,
  freshZaiModels,
  getCredentialGeneration,
  getInFlight,
  isPlanActive,
  isAccountSuspended,
  label,
  parseBalance,
  usableAccountPassword,
  WINDOW_GRACE_MS,
  zaiAccounts,
  zaiBaseUrl,
  zaiClientVersion,
  zaiState,
} from './pool';

const execFileAsync = promisify(execFile);
const DEFAULT_WORKOS_ISSUER = 'https://api.workos.com/user_management';
const SAFE = (v: unknown, max = 254) => typeof v === 'string' && v.length <= max && !/[\x00-\x1f\x7f]/.test(v);
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

export function zaiFetch(url: string, init: RequestInit, before?: (routeName: string) => void) {
  const p = settings.providers.find(x => x.id === ZAI_ID);
  if (!p) throw new GatewayError('Z.ai provider is missing', 503, 'route_unavailable');
  const route = routeForProvider(p, '');
  before?.(route.name);
  return networkFetch(url, { ...init, polygateQuiet: true }, route.id);
}

export function jwtClaims(token: string): Record<string, any> {
  const clean = token.replace(/^workos:/i, '');
  const part = clean.split('.')[1];
  if (!part) throw new Error('That is not a Z.ai account copy or a JWT token.');
  let c: any;
  try {
    c = JSON.parse(Buffer.from(part, 'base64url').toString('utf8'));
  } catch {
    throw new Error("The token's payload is not readable.");
  }
  if (!c || typeof c !== 'object') throw new Error("The token's payload is not readable.");
  return c;
}

const SNAPSHOT_LINE_RE = /^([a-z][a-z0-9_]*)\s*:\s*(.*)$/i;
const SNAPSHOT_MARKER_RE = /^(?:access_token|account_id|zcode_user_id|refresh_token|device_mid)\s*:\s*\S/im;
const SNAPSHOT_HEADER_RE = /^#\s*zcode account snapshot\b/i;

function looksLikeSnapshot(text: string): boolean {
  return SNAPSHOT_MARKER_RE.test(text) || SNAPSHOT_HEADER_RE.test(text);
}

function parseSnapshotText(text: string): Record<string, string> {
  if (text.length > 24576) throw new Error('That account copy is too large.');
  const fields: Record<string, string> = {};
  for (const rawLine of text.split(/\r?\n/)) {
    const line = rawLine.trim();
    if (!line || line.startsWith('#')) continue;
    const m = SNAPSHOT_LINE_RE.exec(line);
    if (m) fields[m[1].toLowerCase()] = m[2].trim();
  }
  const accessToken = fields.access_token || fields.token || '';
  if (!accessToken) throw new Error('That account snapshot has no access_token.');
  const accountId = fields.account_id || fields.zcode_user_id || '';
  return {
    access_token: accessToken,
    ...(accountId ? { account_id: accountId } : {}),
    ...(fields.email ? { email: fields.email } : {}),
    ...(fields.name ? { name: fields.name } : {}),
    ...(fields.device_mid ? { device_mid: fields.device_mid } : {}),
    ...(fields.refresh_token ? { refresh_token: fields.refresh_token } : {}),
    ...(fields.refresh_cookie ? { refresh_cookie: fields.refresh_cookie } : {}),
    ...(fields.password ? { password: fields.password } : {}),
    ...(fields.client_id ? { client_id: fields.client_id } : {}),
    ...(fields.issuer ? { issuer: fields.issuer } : {}),
  };
}

export function splitSnapshotBlocks(text: string): string[] {
  const blocks: string[] = [];
  let cur: string[] = [];
  let seenKeys = new Set<string>();
  let hasToken = false;
  let tokenLine = -1;
  let possibleStart = -1;
  const flush = () => {
    if (cur.some(l => l.trim() && !l.trim().startsWith('#'))) {
      blocks.push(cur.join('\n').trim());
    }
    cur = [];
    seenKeys = new Set<string>();
    hasToken = false;
    possibleStart = tokenLine = -1;
  };
  for (const rawLine of text.split(/\r?\n/)) {
    const trimmed = rawLine.trim();
    if (/^[-=]{3,}\s*$/.test(trimmed)) {
      flush();
      continue;
    }
    if (SNAPSHOT_HEADER_RE.test(trimmed)) {
      if (cur.some(l => l.trim() && !l.trim().startsWith('#'))) flush();
      cur.push(rawLine);
      continue;
    }
    const m = SNAPSHOT_LINE_RE.exec(trimmed);
    if (m) {
      const k = m[1].toLowerCase();
      // Defer a possible boundary until another token confirms a new record.
      // An optional leading field may be absent from the previous snapshot.
      const token = k === 'access_token' || k === 'token';
      if (k === 'captured_at' && seenKeys.size) flush();
      if (hasToken) {
        if (possibleStart < 0 && (seenKeys.has(k) || ['account_id','zcode_user_id','email','name','device_mid'].includes(k))) {
          possibleStart = cur.length;
        }
        if (token) {
          const start = possibleStart > tokenLine ? possibleStart : cur.length;
          const leading = cur.splice(start);
          flush();
          cur = leading;
          for (const line of leading) {
            const field = SNAPSHOT_LINE_RE.exec(line.trim());
            if (field) seenKeys.add(field[1].toLowerCase());
          }
        }
      }
      cur.push(rawLine);
      seenKeys.add(k);
      if (token) { hasToken = true; tokenLine = cur.length - 1; }
      continue;
    }
    cur.push(rawLine);
  }
  flush();
  return blocks;
}

export function parseImport(raw: unknown) {
  if (typeof raw !== 'string') throw new Error('Paste an account copy or a JWT token.');
  let text = raw.trim();
  let bundle: any;
  if (text.startsWith('{')) {
    if (text.length > 24576) throw new Error('That account copy is too large.');
    try {
      bundle = JSON.parse(text);
    } catch {
      throw new Error('That account copy is not valid JSON.');
    }
    if (bundle?.format !== 'autozcoder-account' || bundle.version !== 1) {
      throw new Error('That is not an AutoZCoder account copy (format autozcoder-account, version 1).');
    }
    if (typeof bundle.access_token !== 'string') throw new Error('That account copy has no token.');
    text = bundle.access_token.trim();
  } else if (looksLikeSnapshot(text)) {
    bundle = parseSnapshotText(text);
    text = bundle.access_token.trim();
  }
  if (/^bearer /i.test(text)) text = text.slice(7).trim();
  if (!text || text.length > 16384 || /\s/.test(text)) throw new Error('Paste one JWT token (not the whole snapshot).');
  const c = jwtClaims(text);
  if (c.user_id && c.sub && c.user_id !== c.sub) throw new Error('The token names two different accounts.');
  // ZCode chat tokens name the account in "id"; device/billing tokens use
  // "user_id" or "sub" (accounts_dir_bridge.py:55 accepts any of them).
  const id = String(c.user_id || c.sub || c.id || '');
  if (!UUID.test(id)) throw new Error('The token has no Z.ai account ID.');
  const exp = c.exp ?? 0;
  if (typeof exp !== 'number' || !Number.isFinite(exp) || exp < 0 || exp > 253402300799) {
    throw new Error("The token's expiry is not valid.");
  }
  if (exp && exp * 1000 <= Date.now()) {
    throw new Error('This token has expired. Copy the account again from where it is signed in.');
  }
  if (bundle && bundle.account_id !== undefined && String(bundle.account_id).toLowerCase() !== id.toLowerCase()) {
    throw new Error("The account copy's ID does not match its token.");
  }
  const email = bundle?.email ?? '';
  const name = bundle?.name ?? '';
  const deviceMid = bundle?.device_mid ?? '';
  const refreshToken = typeof bundle?.refresh_token === 'string' ? bundle.refresh_token.trim() : '';
  const rawCookie = bundle?.refresh_cookie ?? bundle?.refreshCookie;
  const refreshCookie = typeof rawCookie === 'string' ? rawCookie.trim() : '';
  if (refreshCookie && (refreshCookie.length > 4096 || /[\r\n\x00-\x1f\x7f]/.test(refreshCookie))) {
    throw new Error('The account copy has an invalid refresh cookie.');
  }
  const rawPass = typeof bundle?.password === 'string' ? bundle.password.trim() : '';
  const password = rawPass && rawPass.length <= 256 && usableAccountPassword(rawPass) ? rawPass : '';
  const clientId = typeof bundle?.client_id === 'string' ? bundle.client_id.trim() : (typeof c.client_id === 'string' ? c.client_id : '');
  const issuer = typeof bundle?.issuer === 'string' ? bundle.issuer.trim() : (typeof c.iss === 'string' ? c.iss : '');
  if (![email, name, deviceMid].every(v => SAFE(v))) throw new Error('The account copy has invalid details.');
  if (email && (email.split('@').length !== 2 || /\s/.test(email))) throw new Error('The account copy has an invalid email.');
  return {
    id: id.toLowerCase(),
    token: text,
    expiresAt: exp * 1000,
    email: email.trim(),
    name: name.trim(),
    deviceMid: deviceMid.trim(),
    ...(refreshToken ? { refreshToken } : {}),
    ...(refreshCookie ? { refreshCookie } : {}),
    ...(password ? { password } : {}),
    ...(clientId && !bundle ? {} : clientId ? { clientId } : {}),
    ...(issuer && !bundle ? {} : issuer ? { issuer } : {}),
  };
}

export async function balance(token: string, deviceMid: string, base = ZAI_BASE) {
  const ver = zaiClientVersion();
  let r: Response;
  try {
    r = await zaiFetch(
      base.replace(/\/$/, '') + `/zcode-plan/billing/balance?app_version=${encodeURIComponent(ver || APP_VERSION)}`,
      { headers: clientHeaders(token, deviceMid, true), signal: AbortSignal.timeout(20000), redirect: 'manual' }
    );
  } catch {
    throw Object.assign(new Error('Could not reach Z.ai to check this account. Try again later.'), { status: 502 });
  }
  if (r.status === 401 || r.status === 403) throw Object.assign(new Error('Z.ai rejected this token.'), { status: 401 });
  if (!r.ok) throw Object.assign(new Error(`Z.ai's billing service answered ${r.status}. Try again later.`), { status: 502 });
  const envelope: any = await r.json().catch(() => undefined);
  if (envelope?.code !== 0 || !envelope.data || typeof envelope.data !== 'object') {
    throw Object.assign(new Error('Z.ai did not accept this token as a coding-plan account.'), { status: 400 });
  }
  return parseBalance(envelope.data);
}

function commitBalance(a: ZaiAccount, b: ReturnType<typeof parseBalance>) {
  const now = Date.now();
  a.plans = b.plans;
  a.quotas = b.quotas;
  a.checkedAt = now;
  a.authStrikes = 0;
  a.quotaStrikes = 0;
  a.quotaCheckError = undefined;
  a.hasPlan = !!a.plans?.length && isPlanActive(a, now);
  a.planCheckedAt = now;

  if (!b.plans.length && !Object.keys(b.quotas).length) {
    if (!isAccountSuspended(a) && (!a.problem || /^Exhausted:|Plan lost|No active plan/i.test(a.problem))) {
      a.problem = 'Plan lost — no active plan or quota buckets';
      a.deathReason = 'plan_lost';
    }
    return;
  }

  if (!isAccountSuspended(a)) {
    if (a.problem && (/Z\.ai rejected/i.test(a.problem) || /^Exhausted:/i.test(a.problem) || /No active plan|Plan lost/i.test(a.problem))) {
      a.problem = undefined;
    }
    if (a.deathReason === 'plan_lost' || a.deathReason === 'authentication_error') {
      a.deathReason = undefined;
    }
  }

  for (const [model, q] of Object.entries(b.quotas)) {
    const starts = q.startsAt || 0;
    if (starts > now + WINDOW_GRACE_MS) {
      capModel(a, model, starts - now, 'WINDOW_CLOSED', 'Grant window not open yet', true);
      continue;
    }
    if (q.remaining <= 0) {
      const releases = [q.resetsAt || 0, q.pendingStartsAt || 0].filter(t => t > now);
      if (releases.length) {
        capModel(a, model, Math.min(...releases) - now, 'MODEL_CAPPED', 'Daily ZCode token quota exhausted', true);
        continue;
      }
    } else {
      clearQuotaCap(a, model);
    }
  }

  const quotaValues = Object.values(b.quotas);
  if (
    !isAccountSuspended(a)
    && quotaValues.length > 0
    && quotaValues.every(q => (q.remaining || 0) <= 0)
    && !quotaValues.some(q => (q.startsAt || 0) > now || (q.pendingStartsAt || 0) > now || (q.resetsAt || 0) > now)
  ) {
    a.problem = 'Exhausted: no tokens remaining on any model';
  }
}

const quotaChecks = new WeakMap<ZaiAccount, number>();

export async function refreshQuota(a: ZaiAccount) {
  const revision = (quotaChecks.get(a) || 0) + 1;
  quotaChecks.set(a, revision);
  let key = credentialKey(a);
  const currentCheck = () => quotaChecks.get(a) === revision && zaiAccounts().includes(a);
  const currentCredentials = () => currentCheck() && credentialKey(a) === key;
  try {
    const b = await balance(a.token, a.deviceMid, zaiBaseUrl());
    if (!currentCredentials()) return a;
    commitBalance(a, b);
  } catch (e: any) {
    if (!currentCredentials()) return a;
    if (e.status === 401) {
      const generation = getCredentialGeneration(a.id);
      a.quotaCheckError = 'Quota check rejected (HTTP 401); refreshing credentials';
      const refreshed = await refreshAccountToken(a, true, key).catch(() => false);
      if (!currentCheck()) return a;
      if (refreshed) {
        key = credentialKey(a);
        const b2 = await balance(a.token, a.deviceMid, zaiBaseUrl());
        if (!currentCredentials()) return a;
        commitBalance(a, b2);
        persist();
        return a;
      }
      if (getCredentialGeneration(a.id) !== generation) return a;
      if (!isAccountSuspended(a)) {
        a.problem = 'Z.ai rejected its token.';
        a.deathReason = 'authentication_error';
      }
      a.quotaCheckError = redactError(e?.message || 'Z.ai rejected its token.', 200);
    } else {
      a.quotaCheckError = redactError(e?.message || String(e), 200);
    }
    persist();
    throw e;
  }
  persist();
  return a;
}

export async function refreshAllQuotas() {
  const list = [...zaiAccounts()].filter(a => a.enabled);
  const results = { ok: 0, failed: 0 };
  const concurrency = 4;
  let idx = 0;
  await Promise.all(
    Array.from({ length: Math.min(concurrency, list.length) }, async () => {
      while (idx < list.length) {
        const a = list[idx++];
        try {
          await refreshQuota(a);
          results.ok++;
        } catch {
          results.failed++;
        }
      }
    })
  );
  return { ...results, ...publicAccounts() };
}

export const publicAccount = (a: ZaiAccount) => {
  const now = Date.now();
  return {
    id: a.id,
    email: a.email,
    name: a.name,
    enabled: a.enabled,
    addedAt: a.addedAt,
    checkedAt: a.checkedAt || 0,
    expiresAt: a.expiresAt,
    source: a.source || 'import',
    hasRefresh: !!a.refreshToken,
    hasPassword: usableAccountPassword(a.password),
    lastUsed: a.lastUsed || 0,
    errorCount: a.errorCount || 0,
    inFlight: getInFlight(a.id),
    state: !a.enabled ? 'paused' : accountPoolState(a, now),
    suspended: isAccountSuspended(a),
    deathReason: a.deathReason || '',
    hasPlan: a.plans?.length ? isPlanActive(a, now) : (a.checkedAt ? false : undefined),
    quotaCheckError: a.quotaCheckError || '',
    cooldownUntil: a.cooldownUntil && a.cooldownUntil > now ? a.cooldownUntil : 0,
    suspendedUntil: a.suspendedUntil && a.suspendedUntil > now ? a.suspendedUntil : 0,
    errorHistory: (a.errorHistory || []).slice(-10),
    plans: a.plans || [],
    quotas: a.quotas || {},
    problem: a.problem || '',
    exhausted: Object.fromEntries(Object.entries(a.exhausted || {}).filter(([, t]) => t > now)),
    blocked: a.blocked || {},
    modelCaps: Object.fromEntries(Object.entries(a.modelCaps || {}).filter(([, c]) => c.releaseAt > now)),
    active: a.id === zaiState().active,
  };
};


export function accountPassword(id: string): string {
  const account = zaiAccounts().find(a => a.id === id);
  if (!account || !usableAccountPassword(account.password)) throw new GatewayError('No signup password was saved for this account', 404);
  return account.password;
}

export const publicAccounts = () => {
  const z = zaiState();
  return {
    active: z.active,
    poolMode: z.poolMode || 'pool',
    strategy: z.strategy || 'round_robin',
    accounts: z.accounts.map(publicAccount),
  };
};

export async function importAccount(raw: unknown, source: ZaiAccount['source'] = 'import') {
  const x = parseImport(raw);
  const old = zaiAccounts().find(a => a.id === x.id);
  const deviceMid = x.deviceMid || old?.deviceMid || randomUUID();
  const b = await balance(x.token, deviceMid, zaiBaseUrl());
  return saveImportedAccount({ ...x, deviceMid }, source, b);
}

// Generated chat tokens must first complete the CLI exchange. Only the minted
// coding token reaches this bridge (accounts_dir_bridge.py:43-97).
export function adoptGeneratedAccount(email: string, token: string, deviceMid: string, checked?: ReturnType<typeof parseBalance>) {
  const c = jwtClaims(token);
  const id = String(c.user_id || c.sub || email).toLowerCase();
  if (!id || /[\r\n]/.test(id + email + token)) throw new Error('Invalid generated account identity');
  return saveImportedAccount({ id, token, email, name: email, deviceMid, expiresAt: Number(c.exp || 0) * 1000 }, 'generator', checked);
}

// AutoZCoder keeps accounts in SQLite; PolyGate rewrites them with every
// persist(), so the pool needs a ceiling sized for Auto Generate runs.
export const MAX_ZAI_ACCOUNTS = 2000;

function saveImportedAccount(x: ReturnType<typeof parseImport>, source: ZaiAccount['source'], b?: ReturnType<typeof parseBalance>) {
  const z = zaiState();
  const old = z.accounts.find(a => a.id === x.id);
  if (!old && z.accounts.length >= MAX_ZAI_ACCOUNTS) throw new GatewayError(`Keep at most ${MAX_ZAI_ACCOUNTS} Z.ai accounts. Purge drained accounts first.`, 409);
  const claims = jwtClaims(x.token);
  const a: ZaiAccount = {
    ...(old || { enabled: true, addedAt: Date.now() }),
    id: x.id,
    token: x.token,
    expiresAt: x.expiresAt,
    email: x.email || old?.email || '',
    name: x.name || old?.name || '',
    deviceMid: x.deviceMid,
    refreshToken: (x as any).refreshToken || old?.refreshToken,
    refreshCookie: (x as any).refreshCookie || old?.refreshCookie,
    password: (x as any).password || old?.password,
    clientId: (x as any).clientId || old?.clientId || (typeof claims.client_id === 'string' ? claims.client_id : undefined),
    issuer: (x as any).issuer || old?.issuer || (typeof claims.iss === 'string' ? claims.iss : undefined),
    source: old?.source || source,
    plans: b?.plans || old?.plans || [],
    quotas: b?.quotas || old?.quotas || {},
    checkedAt: b ? Date.now() : 0,
    quotaCheckError: b ? undefined : old?.quotaCheckError,
    problem: old && isAccountSuspended(old) ? old.problem : undefined,
    deathReason: old && isAccountSuspended(old) ? old.deathReason : undefined,
    authStrikes: 0,
    quotaStrikes: 0,
    cooldownUntil: 0,
    suspendedUntil: 0,
  } as ZaiAccount;
  if (b) commitBalance(a, b);
  if (old) {
    Object.assign(old, a);
    bumpCredentialGeneration(old.id);
  } else {
    z.accounts.push(a);
    bumpCredentialGeneration(a.id);
  }
  if (!z.accounts.some(acc => acc.id === z.active && acc.enabled)) z.active = a.id;
  persist();
  const result={ account: publicAccount(old || a), updated: !!old };
  const reset=freshZaiModels();
  return reset ? reset.then(()=>result) : result;
}

export async function importBulkAccounts(raw: unknown) {
  let items: string[] = [];
  if (typeof raw === 'string') {
    const trimmed = raw.trim();
    if (trimmed.startsWith('{')) {
      try {
        const parsed = JSON.parse(trimmed);
        if (parsed?.format === 'autozcoder-accounts' && Array.isArray(parsed.accounts)) {
          items = parsed.accounts.map((x: any) => JSON.stringify(x));
        } else {
          items = [trimmed];
        }
      } catch {
        items = [trimmed];
      }
    } else if (trimmed.startsWith('[')) {
      const arr = JSON.parse(trimmed);
      if (!Array.isArray(arr)) throw new Error('Expected a JSON array of accounts.');
      items = arr.map(x => (typeof x === 'string' ? x : JSON.stringify(x)));
    } else {
      items = looksLikeSnapshot(trimmed)
        ? splitSnapshotBlocks(trimmed)
        : trimmed.split(/\r?\n/).map(s => s.trim()).filter(Boolean);
    }
  } else if (Array.isArray(raw)) {
    items = raw.map(x => (typeof x === 'string' ? x : JSON.stringify(x)));
  } else {
    throw new Error('Provide an autozcoder-accounts bundle, JSON array, or lines of tokens.');
  }

  let imported = 0;
  let updated = 0;
  const failed: { index: number; error: string }[] = [];
  for (let i = 0; i < items.length; i++) {
    try {
      const res = await importAccount(items[i], 'import');
      if (res.updated) updated++;
      else imported++;
    } catch (e: any) {
      failed.push({ index: i, error: e?.message || String(e) });
    }
  }
  return { imported, updated, failed, ...publicAccounts() };
}

export function exportAccount(id: string, opts: { includePassword?: boolean } = {}) {
  const a = zaiAccounts().find(x => x.id === id);
  if (!a) return undefined;
  return {
    format: 'autozcoder-account',
    version: 1,
    account_id: a.id,
    email: a.email,
    name: a.name,
    device_mid: a.deviceMid,
    access_token: a.token,
    expires_at_ms: a.expiresAt,
    ...(a.refreshToken ? { refresh_token: a.refreshToken } : {}),
    ...(a.refreshCookie ? { refresh_cookie: a.refreshCookie } : {}),
    ...(opts.includePassword !== false && usableAccountPassword(a.password) ? { password: a.password } : {}),
    ...(a.clientId ? { client_id: a.clientId } : {}),
    ...(a.issuer ? { issuer: a.issuer } : {}),
  };
}

export async function updateAccount(id: string, change: { enabled?: unknown; active?: unknown; name?: unknown; clearBlock?: unknown; clearProblem?: unknown }) {
  const z = zaiState();
  const a = z.accounts.find(x => x.id === id);
  if (!a) return undefined;
  if (change.name !== undefined) {
    if (!SAFE(change.name, 80)) throw new Error('Names are up to 80 characters.');
    a.name = String(change.name).trim();
  }
  if (change.enabled !== undefined) {
    a.enabled = change.enabled === true;
    if (!a.enabled && z.active === a.id) z.active = '';
  }
  if (change.active === true) {
    if (!a.enabled) throw new Error('Switch the account on before making it active.');
    z.active = a.id;
    await freshZaiModels();
  }
  if (change.clearBlock !== undefined) {
    if (typeof change.clearBlock === 'string') {
      delete a.blocked?.[change.clearBlock];
      delete a.modelCaps?.[change.clearBlock];
    } else {
      a.blocked = {};
      a.modelCaps = {};
    }
    await freshZaiModels();
  }
  if (change.clearProblem === true) {
    delete a.problem;
    delete a.deathReason;
    delete a.quotaCheckError;
    a.cooldownUntil = 0;
    a.suspendedUntil = 0;
    a.authStrikes = 0;
    a.quotaStrikes = 0;
    await freshZaiModels();
  }
  persist();
  return publicAccount(a);
}

export function removeAccount(id: string) {
  const z = zaiState();
  const before = z.accounts.length;
  z.accounts = z.accounts.filter(a => a.id !== id);
  if (z.active === id) z.active = '';
  persist();
  return z.accounts.length < before;
}

// --- Local ZCode Desktop App Decryption & Detection (zcode_accounts.py, zcode_detect.py, zcode_device.py) ---
export function decryptZcodeCredential(value: unknown, secretOverride?: string): any {
  if (typeof value !== 'string' || !value.startsWith('enc:v1:')) return value;
  const parts = value.slice('enc:v1:'.length).split('.');
  if (parts.length !== 3) throw new Error('Invalid ZCode credential format.');
  try {
    const [iv, tag, ciphertext] = parts.map(p => Buffer.from(p, 'base64url'));
    const plat = process.platform === 'win32' ? 'win32' : process.platform;
    const rawSecret = (secretOverride ?? process.env.ZCODE_CREDENTIAL_SECRET ?? '').trim()
      || `zcode-credential-fallback:${plat}:${os.homedir()}:${os.userInfo().username}`;
    const key = createHash('sha256').update(rawSecret).digest();
    const d = createDecipheriv('aes-256-gcm', key, iv);
    d.setAuthTag(tag);
    return Buffer.concat([d.update(ciphertext), d.final()]).toString('utf8');
  } catch {
    throw new Error('Cannot decrypt ZCode credentials; use Login with ZCode or set ZCODE_CREDENTIAL_SECRET.');
  }
}

export function readZcodeDeviceMid(telemetryPath = path.join(zcodeDataDir(), 'v2', 'telemetry-state.json')): string | undefined {
  try {
    const raw = readFileSync(telemetryPath, 'utf8').replace(/^\ufeff/, '');
    const val = JSON.parse(raw)?.deviceMid;
    if (typeof val === 'string' && val.trim() && /^[\x20-\x7e]+$/.test(val)) return val;
  } catch { /* absent */ }
  return undefined;
}

export function readLocalZcodeCredentials(
  credPath = path.join(zcodeDataDir(), 'v2', 'credentials.json'),
  secretOverride?: string
) {
  const rawText = readFileSync(credPath, 'utf8').replace(/^\ufeff/, '');
  const data = JSON.parse(rawText);
  const deviceMid = readZcodeDeviceMid(path.join(path.dirname(credPath), 'telemetry-state.json')) || randomUUID();
  const mainToken = decryptZcodeCredential(data.zcodejwttoken || data.zcodeJWT, secretOverride);
  let user: any = decryptZcodeCredential(data['oauth:zai:user_info'], secretOverride) || data.user || {};
  if (typeof user === 'string') {
    try { user = JSON.parse(user); } catch { user = {}; }
  }
  let currentId = '';
  if (typeof mainToken === 'string' && mainToken.split('.').length === 3) {
    try {
      const c = jwtClaims(mainToken);
      currentId = String(c.user_id || c.sub || '').toLowerCase();
    } catch { /* ignore */ }
  }
  const candidates: string[] = [];
  if (typeof mainToken === 'string' && mainToken) candidates.push(mainToken);
  for (const [k, v] of Object.entries(data)) {
    if (k.startsWith('account-provider:coding-plan:account:') && k.endsWith(':api-key')) {
      const dec = decryptZcodeCredential(v, secretOverride);
      if (typeof dec === 'string' && dec) candidates.push(dec);
    }
  }
  const byId = new Map<string, {
    id: string; email: string; name: string; token: string; expiresAt: number;
    deviceMid: string; refreshToken?: string; clientId?: string; issuer?: string; iat: number;
  }>();
  for (const cand of candidates) {
    if (cand.split('.').length !== 3) continue;
    let claims: Record<string, any>;
    try { claims = jwtClaims(cand); } catch { continue; }
    const id = String(claims.user_id || claims.sub || '').toLowerCase();
    if (!UUID.test(id)) continue;
    const isCurrent = id === currentId;
    let refreshToken: string | undefined;
    if (isCurrent) {
      for (const rk of ['refreshToken', 'refresh_token', 'oauth:zai:refresh_token']) {
        if (data[rk]) {
          const dec = decryptZcodeCredential(data[rk], secretOverride);
          if (typeof dec === 'string' && dec.trim()) { refreshToken = dec.trim(); break; }
        }
      }
    }
    const iat = Number(claims.iat) || 0;
    const prev = byId.get(id);
    if (!prev || iat > prev.iat) {
      byId.set(id, {
        id,
        email: isCurrent ? String(user?.email || '') : '',
        name: isCurrent ? String(user?.name || '') : '',
        token: cand,
        expiresAt: Number(claims.exp || 0) * 1000,
        deviceMid,
        ...(refreshToken ? { refreshToken } : {}),
        ...(typeof claims.client_id === 'string' && claims.client_id ? { clientId: claims.client_id } : {}),
        ...(typeof claims.iss === 'string' && claims.iss ? { issuer: claims.iss } : {}),
        iat,
      });
    }
  }
  return [...byId.values()];
}

export async function importLocalZcodeCredentials(credPath?: string, secretOverride?: string) {
  const target = credPath || path.join(zcodeDataDir(), 'v2', 'credentials.json');
  if (!existsSync(target)) throw new GatewayError('ZCode desktop credentials were not found on this machine. Open ZCode and sign in, or use Login with ZCode.', 404);
  const found = readLocalZcodeCredentials(target, secretOverride);
  if (!found.length) throw new GatewayError('No ZCode coding-plan accounts were found in the local credentials file.', 404);
  const z = zaiState();
  let imported = 0;
  let updated = 0;
  const errors: string[] = [];
  for (const item of found) {
    try {
      const bundle = JSON.stringify({
        format: 'autozcoder-account',
        version: 1,
        account_id: item.id,
        email: item.email,
        name: item.name,
        device_mid: item.deviceMid,
        access_token: item.token,
        expires_at_ms: item.expiresAt,
        ...(item.refreshToken ? { refresh_token: item.refreshToken } : {}),
        ...(item.clientId ? { client_id: item.clientId } : {}),
        ...(item.issuer ? { issuer: item.issuer } : {}),
      });
      const r = await importAccount(bundle, 'app');
      if (r.updated) updated++;
      else imported++;
    } catch (e: any) {
      errors.push(`${item.email || item.id}: ${e?.message || e}`);
    }
  }
  if (!imported && !updated && errors.length) {
    throw new GatewayError(`Could not import local ZCode accounts: ${errors[0]}`, 400);
  }
  return { imported, updated, errors, total: z.accounts.length, ...publicAccounts() };
}

export async function detectLocalZcode() {
  const home = zcodeDataDir();
  const credPath = path.join(home, 'v2', 'credentials.json');
  const globalPath = path.join(home, 'data', 'globalState.json');
  const hasCreds = existsSync(credPath);
  const installed = hasCreds || existsSync(globalPath) || existsSync(home);
  let running = false;
  try {
    if (process.platform === 'win32') {
      const { stdout } = await execFileAsync('tasklist', ['/FI', 'IMAGENAME eq ZCode.exe', '/NH'], { timeout: 2500, windowsHide: true });
      running = /zcode\.exe/i.test(stdout);
    } else {
      const { stdout } = await execFileAsync('pgrep', ['-f', 'ZCode|zcode'], { timeout: 2500 });
      running = !!stdout.trim();
    }
  } catch { /* ignore */ }
  let loggedIn = false;
  let email = '';
  let accountId = '';
  let expiresAt = 0;
  let count = 0;
  let error = '';
  if (hasCreds) {
    try {
      const list = readLocalZcodeCredentials(credPath);
      count = list.length;
      if (list.length) {
        loggedIn = true;
        email = list[0].email;
        accountId = list[0].id;
        expiresAt = list[0].expiresAt;
      }
    } catch (e: any) {
      error = e?.message || String(e);
    }
  }
  return {
    installed,
    running,
    loggedIn,
    detected: loggedIn,
    path: credPath,
    count,
    email,
    accountId,
    expiresAt,
    error,
    chipKind: running ? 'running' : loggedIn ? 'logged_in' : installed ? 'installed' : 'off',
    detail: running ? 'ZCode app running' : loggedIn ? `Signed in${email ? ` (${email})` : ''}` : installed ? 'ZCode installed' : 'ZCode not found',
  };
}

// --- Browser OAuth CLI Flow (device_auth.py) ---
type DeviceLoginSession = {
  id: string;
  state: 'starting' | 'awaiting_user' | 'registering' | 'done' | 'cancelled' | 'expired' | 'error';
  verificationUrl?: string;
  email?: string;
  error?: string;
  expiresAt: number;
  intervalSec: number;
  pollToken: string;
  flowId?: string;
  deviceMid: string;
  cancelled: boolean;
};

let activeLogin: DeviceLoginSession | null = null;

export function getDeviceLoginStatus() {
  if (!activeLogin) return { state: 'idle' };
  return {
    state: activeLogin.state,
    verificationUrl: activeLogin.verificationUrl,
    email: activeLogin.email,
    error: activeLogin.error,
    expiresAt: activeLogin.expiresAt,
  };
}

export function cancelDeviceLogin() {
  if (activeLogin && ['starting', 'awaiting_user'].includes(activeLogin.state)) {
    activeLogin.cancelled = true;
    activeLogin.state = 'cancelled';
  }
  return getDeviceLoginStatus();
}

export async function startDeviceLogin() {
  if (activeLogin && ['starting', 'awaiting_user', 'registering'].includes(activeLogin.state)) {
    return getDeviceLoginStatus();
  }
  const base = zaiBaseUrl();
  const pollToken = randomBytes(32).toString('hex');
  const deviceMid = readZcodeDeviceMid() || randomUUID();
  const session: DeviceLoginSession = {
    id: randomUUID(),
    state: 'starting',
    expiresAt: Date.now() + 300_000,
    intervalSec: 2,
    pollToken,
    deviceMid,
    cancelled: false,
  };
  activeLogin = session;

  try {
    const headers = clientHeaders(pollToken, deviceMid, true);
    delete headers['x-api-key'];
    const r = await zaiFetch(base + '/oauth/cli/init', {
      method: 'POST',
      headers,
      body: JSON.stringify({ provider: 'zai' }),
      signal: AbortSignal.timeout(20000),
    });
    if (!r.ok) throw new Error(`ZCode OAuth init answered HTTP ${r.status}`);
    const env: any = await r.json();
    const data = env?.data || {};
    if (env?.code !== 0 || !data.flow_id || !data.authorize_url) {
      throw new Error('ZCode did not return a valid login flow.');
    }
    const parsed = new URL(data.authorize_url);
    const allowedHosts = new Set(['chat.z.ai', 'zcode.z.ai', new URL(base).hostname]);
    if (!['https:', 'http:'].includes(parsed.protocol) || !allowedHosts.has(parsed.hostname)) {
      throw new Error('ZCode returned an unexpected login URL.');
    }
    session.flowId = String(data.flow_id);
    if (typeof data.poll_token === 'string' && data.poll_token) session.pollToken = data.poll_token;
    session.verificationUrl = String(data.authorize_url);
    const expRaw = Number(data.expires_at);
    session.expiresAt = expRaw ? (expRaw < 1e12 ? expRaw * 1000 : expRaw) : Date.now() + 300_000;
    session.intervalSec = Math.max(1, Math.min(30, Number(data.poll_interval_sec) || 2));
    session.state = 'awaiting_user';
  } catch (e: any) {
    session.state = 'error';
    session.error = redactError(e?.message || String(e));
    return getDeviceLoginStatus();
  }

  void runDevicePoll(session, base);
  return getDeviceLoginStatus();
}

async function runDevicePoll(session: DeviceLoginSession, base: string) {
  try {
    while (Date.now() < session.expiresAt && !session.cancelled) {
      await new Promise(r => setTimeout(r, session.intervalSec * 1000));
      if (session.cancelled) {
        session.state = 'cancelled';
        return;
      }
      try {
        const headers = clientHeaders(session.pollToken, session.deviceMid, true);
        delete headers['x-api-key'];
        const r = await zaiFetch(base + '/oauth/cli/poll/' + encodeURIComponent(session.flowId!), {
          headers,
          signal: AbortSignal.timeout(15000),
        });
        if (!r.ok) continue;
        const env: any = await r.json().catch(() => null);
        const data = env?.data || {};
        if (env?.code !== 0) {
          session.state = 'error';
          session.error = 'ZCode rejected the login poll.';
          return;
        }
        if (data.status === 'ready' && data.token) {
          session.state = 'registering';
          const user = data.user || {};
          const claims = jwtClaims(data.token);
          const id = String(user.user_id || claims.user_id || claims.sub || '').toLowerCase();
          if (!UUID.test(id)) throw new Error('ZCode login returned no valid account ID.');
          const bundle = JSON.stringify({
            format: 'autozcoder-account',
            version: 1,
            account_id: id,
            email: user.email || '',
            name: user.name || '',
            device_mid: session.deviceMid,
            access_token: data.token,
            expires_at_ms: Number(claims.exp || 0) * 1000,
            ...(typeof data.refresh_token === 'string' && data.refresh_token ? { refresh_token: data.refresh_token } : {}),
            ...(typeof claims.client_id === 'string' && claims.client_id ? { client_id: claims.client_id } : {}),
            ...(typeof claims.iss === 'string' && claims.iss ? { issuer: claims.iss } : {}),
          });
          await importAccount(bundle, 'oauth');
          session.email = user.email || '';
          session.state = 'done';
          logEvent('info', 'zai', `Signed in Z.ai account ${session.email || id} via ZCode OAuth`);
          return;
        }
        if (['expired', 'cancelled', 'denied', 'error', 'failed'].includes(data.status)) {
          session.state = data.status === 'expired' ? 'expired' : 'error';
          session.error = data.status === 'expired' ? 'Login expired.' : 'Login was not approved.';
          return;
        }
      } catch (e: any) {
        if (session.state === 'registering') throw e;
      }
    }
    if (!session.cancelled && session.state === 'awaiting_user') {
      session.state = 'expired';
      session.error = 'Login expired; start again.';
    }
  } catch (e: any) {
    session.state = 'error';
    session.error = redactError(e?.message || String(e));
  } finally {
    session.pollToken = '';
  }
}

// --- WorkOS Refresh Token Redemption (tokens.py) ---
const refreshLocks = new Map<string, Promise<boolean>>();

export async function refreshAccountToken(
  a: ZaiAccount,
  force = false,
  expectedCredentials?: string,
): Promise<boolean> {
  // Serialize per account id like tokens.py's per-ID lock: a forced refresh
  // must still do real work after queueing behind an in-flight background
  // refresh, otherwise a 401 retry reuses the very token that was rejected.
  const existing = refreshLocks.get(a.id);
  const run = async (): Promise<boolean> => {
    if (!zaiAccounts().includes(a)) return false;
    if (expectedCredentials !== undefined && credentialKey(a) !== expectedCredentials) {
      return !!a.token;
    }
    return doRefreshAccountToken(a, force);
  };
  const p = (existing ? existing.catch(() => false).then(run) : run())
    .finally(() => { if (refreshLocks.get(a.id) === p) refreshLocks.delete(a.id); });
  refreshLocks.set(a.id, p);
  return p;
}

async function doRefreshAccountToken(a: ZaiAccount, force: boolean): Promise<boolean> {
  const z = zaiState();
  if (z.allowTokenRefresh === false) return false;
  const leadMs = Math.max(0, (z.refreshLeadSec ?? DEFAULT_POOL_SETTINGS.refreshLeadSec) * 1000);
  const valid = !!a.token && (!a.expiresAt || a.expiresAt > Date.now());
  if (!force && valid && (!a.expiresAt || a.expiresAt - Date.now() > leadMs)) return true;

  const refresh = (a.refreshToken || '').trim().replace(/^workos:/i, '');
  const credentials = credentialKey(a);
  const current = () => zaiAccounts().includes(a) && credentialKey(a) === credentials;
  let claims: Record<string, any> = {};
  try { claims = jwtClaims(a.token); } catch { /* ignore */ }
  const clientId = (a.clientId || (typeof claims.client_id === 'string' ? claims.client_id : '')).trim();
  if (!refresh || !clientId) return false;

  const issuer = (a.issuer || (typeof claims.iss === 'string' ? claims.iss : '')).replace(/\/$/, '');
  const roots: string[] = [];
  if (issuer) {
    const stripped = issuer.replace(/\/client_[^/]+$/, '');
    roots.push(stripped);
    if (stripped !== issuer) roots.push(issuer);
  }
  if (!roots.includes(DEFAULT_WORKOS_ISSUER)) roots.push(DEFAULT_WORKOS_ISSUER);

  let resp: Response | undefined;
  for (const root of roots) {
    try {
      resp = await zaiFetch(root + '/authenticate', {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ client_id: clientId, grant_type: 'refresh_token', refresh_token: refresh }),
        signal: AbortSignal.timeout(20000),
      });
      if (!current()) { void resp.body?.cancel().catch(() => {}); return false; }
      if (resp.status !== 404) break;
      void resp.body?.cancel().catch(() => {});
    } catch {
      return false;
    }
  }
  if (!resp) return false;
  if ([400, 401, 403].includes(resp.status)) {
    // Spent or revoked grant: drop it so we stop retrying endlessly.
    a.refreshToken = undefined;
    persist();
    void resp.body?.cancel().catch(() => {});
    return false;
  }
  if (!resp.ok) { void resp.body?.cancel().catch(() => {}); return false; }
  const data: any = await resp.json().catch(() => null);
  if (!current()) return false;
  const newToken = data?.access_token;
  if (typeof newToken !== 'string' || newToken.split('.').length !== 3) return false;
  let freshClaims: Record<string, any> = {};
  try { freshClaims = jwtClaims(newToken); } catch { return false; }
  const ident = String(freshClaims.user_id || freshClaims.sub || '').toLowerCase();
  if (ident && ident !== a.id) return false;

  a.token = newToken.startsWith('workos:') ? newToken : `workos:${newToken}`;
  a.refreshToken = typeof data.refresh_token === 'string' && data.refresh_token ? data.refresh_token : refresh;
  a.expiresAt = Number(freshClaims.exp || 0) * 1000;
  a.clientId = clientId;
  a.problem = undefined;
  a.authStrikes = 0;
  a.quotaStrikes = 0;
  a.cooldownUntil = 0;
  bumpCredentialGeneration(a.id);
  persist();
  logEvent('info', 'zai', `Refreshed Z.ai access token for ${label(a)} via WorkOS grant`);
  return true;
}

// --- Background Maintenance Loops (Token Refresh + Balance Poll) ---
export function startZaiMaintenance() {
  let lastRefresh = 0;
  let lastBalance = 0;
  let runningRefresh = false;
  let runningBalance = false;
  const warnedExpiry = new Set<string>();

  const tick = () => {
    const p = settings.providers.find(x => x.id === ZAI_ID);
    if (!p?.enabled || !zaiAccounts().length) return;
    const now = Date.now();
    const z = zaiState();

    if (!runningRefresh && now - lastRefresh >= 30_000) {
      lastRefresh = now;
      runningRefresh = true;
      void (async () => {
        try {
          const leadMs = Math.max(0, (z.refreshLeadSec ?? DEFAULT_POOL_SETTINGS.refreshLeadSec) * 1000);
          for (const a of [...zaiAccounts()]) {
            if (!a.enabled || !a.expiresAt) continue;
            const remMs = a.expiresAt - Date.now();
            if (remMs <= leadMs) await refreshAccountToken(a).catch(() => false);
            if (remMs > 0 && remMs < 24 * 3600_000 && (!a.refreshToken || z.allowTokenRefresh === false) && !warnedExpiry.has(a.id)) {
              warnedExpiry.add(a.id);
              notify('Z.ai token expiring soon', `Account ${label(a)} token expires in ${(remMs / 3600_000).toFixed(1)}h.`, 'warning', `zai-expiring-${a.id}`, 86400_000);
            }
          }
        } finally {
          runningRefresh = false;
        }
      })();
    }

    const pollMs = Math.max(10_000, (z.balancePollSec ?? DEFAULT_POOL_SETTINGS.balancePollSec) * 1000);
    if (!runningBalance && now - lastBalance >= pollMs) {
      lastBalance = now;
      runningBalance = true;
      void refreshAllQuotas().catch(() => {}).finally(() => { runningBalance = false; });
    }
  };

  const timer = setInterval(tick, 10_000);
  timer.unref?.();
  return () => clearInterval(timer);
}
