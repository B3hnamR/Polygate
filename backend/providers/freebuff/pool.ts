/**
 * Freebuff credential pool, 3-state circuit breaker, FNV-1a fingerprinting,
 * and vault persistence. Ported from Freebuff-2API (`pool.rs`, `web_pool.rs`, `import.rs`).
 */
import crypto from 'node:crypto';
import { GatewayError } from '../../queue';
import { FREEBUFF_BASE, FREEBUFF_ID, freebuffPolicy, persist, redactError, settings } from '../../state';
import { routeForProvider } from '../../transport';
import { DEFAULT_FALLBACK_CHAIN } from './models';
import {
  BASE_COOLDOWN_MS,
  FAILURE_THRESHOLD,
  HALF_OPEN_SUCCESS_TO_CLOSE,
  MAX_COOLDOWN_MS,
  breakerAllow,
  breakerCanAllow,
  breakerCooldown,
  breakerFailure,
  breakerReset,
  breakerSnapshot,
  breakerSuccess,
  breakerTrip,
  computePoolAvailability,
  pickPoolCandidateIndex,
  type BreakerCore,
  type PoolCircuitState,
} from './pool-policy';
import type {
  FreebuffAccount,
  FreebuffCredentialKind,
  FreebuffSettings,
  Provider,
} from '../../types';

export { FAILURE_THRESHOLD, HALF_OPEN_SUCCESS_TO_CLOSE, BASE_COOLDOWN_MS, MAX_COOLDOWN_MS };

export type CircuitState = PoolCircuitState;

export type BreakerSnapshot = {
  state: CircuitState;
  consecutiveFailures: number;
  halfOpenSuccesses: number;
  openUntil: number | null;
  cooldownSeconds: number | null;
  probing: boolean;
  trips: number;
  lastReason: string | null;
};

/** 3-state circuit breaker matching Freebuff-2API (`Closed` -> `Open` -> `HalfOpen`). */
export class CircuitBreaker {
  state: CircuitState = 'closed';
  consecutiveFailures = 0;
  halfOpenSuccesses = 0;
  openUntil: number | null = null;
  probing = false;
  trips = 0;
  lastReason: string | null = null;

  private core(): BreakerCore {
    return {
      state: this.state,
      consecutiveFailures: this.consecutiveFailures,
      halfOpenSuccesses: this.halfOpenSuccesses,
      openUntil: this.openUntil,
      probing: this.probing,
      trips: this.trips,
    };
  }

  private apply(next: BreakerCore): void {
    this.state = next.state;
    this.consecutiveFailures = next.consecutiveFailures;
    this.halfOpenSuccesses = next.halfOpenSuccesses;
    this.openUntil = next.openUntil;
    this.probing = next.probing;
    this.trips = next.trips;
  }

  /** Side-effect-free admission check for candidate scoring and availability reporting. */
  canAllow(now: number = Date.now()): boolean {
    return breakerCanAllow(this.core(), now, freebuffPolicy);
  }

  allow(now: number = Date.now()): boolean {
    const out = breakerAllow(this.core(), now, freebuffPolicy);
    this.apply(out.breaker);
    return out.allowed;
  }

  recordSuccess(): void {
    this.apply(breakerSuccess(this.core(), freebuffPolicy));
  }

  /** Releases an in-flight half-open probe lock when a request aborts locally before touching upstream. */
  releaseProbe(): void {
    this.probing = false;
  }

  recordFailure(reason: string, now: number = Date.now()): void {
    this.lastReason = reason;
    this.apply(breakerFailure(this.core(), now, freebuffPolicy));
  }

  trip(reason: string, now: number = Date.now()): void {
    this.lastReason = reason;
    this.apply(breakerTrip(this.core(), now, freebuffPolicy));
  }

  forceCooldown(seconds: number, reason: string, now: number = Date.now()): void {
    this.lastReason = reason;
    this.apply(breakerCooldown(this.core(), seconds, now, freebuffPolicy));
  }

  reset(): void {
    this.lastReason = null;
    this.apply(breakerReset(this.core(), freebuffPolicy));
  }

  snapshot(now: number = Date.now()): BreakerSnapshot {
    const snap = breakerSnapshot(this.core(), now, freebuffPolicy);
    return {
      state: snap.state,
      consecutiveFailures: this.consecutiveFailures,
      halfOpenSuccesses: this.halfOpenSuccesses,
      openUntil: this.openUntil,
      cooldownSeconds: snap.cooldownSeconds,
      probing: this.probing,
      trips: this.trips,
      lastReason: this.lastReason,
    };
  }
}

const FNV_OFFSET = 0xcbf29ce484222325n;
const FNV_PRIME = 0x00000100000001b3n;
const MASK_64 = 0xffffffffffffffffn;

/** 64-bit FNV-1a hash matching Freebuff-2API (`import::fnv1a64` / `web_protocol::fnv1a64`). */
export function fnv1a64(input: string): bigint {
  const bytes = Buffer.from(input, 'utf8');
  let h = FNV_OFFSET;
  for (const b of bytes) {
    h ^= BigInt(b);
    h = (h * FNV_PRIME) & MASK_64;
  }
  return h;
}

function hex64(n: bigint): string {
  return (n & MASK_64).toString(16).padStart(16, '0');
}

function rotl64(n: bigint, k: number): bigint {
  const r = BigInt(k % 64);
  return ((n << r) | (n >> (64n - r))) & MASK_64;
}

function rotr64(n: bigint, k: number): bigint {
  const r = BigInt(k % 64);
  return ((n >> r) | (n << (64n - r))) & MASK_64;
}

/** Stable 16-char FNV-1a ID for a credential string. */
export function credId(token: string): string {
  return hex64(fnv1a64(token.trim()));
}

/** Redacts a cookie/PAT for UI or log display. */
export function maskSecret(token: string): string {
  const s = token.trim();
  if (s.length <= 10) return '***';
  return `${s.slice(0, 6)}...${s.slice(-4)}`;
}

/** Matches `web_pool::looks_like_cookie`. */
export function looksLikeFreebuffCookie(raw: string): boolean {
  const s = raw.trim();
  return s.includes('session-token') || s.includes('.next-auth') || s.includes('callback-url');
}

/** Infers whether a credential string is a web Cookie or a Bearer PAT. */
export function detectCredentialKind(raw: string): FreebuffCredentialKind {
  return looksLikeFreebuffCookie(raw) ? 'cookie' : 'bearer';
}

function sessionSeed(cookie: string): string {
  for (const part of cookie.split(';')) {
    const t = part.trim();
    if (t.startsWith('__Secure-next-auth.session-token=')) {
      return t.slice('__Secure-next-auth.session-token='.length);
    }
  }
  return cookie;
}

/** Deterministic UUID-shaped `x-freebuff-instance-id` derived from a cookie's session-token. */
export function instanceIdForCookie(cookie: string): string {
  const seed = sessionSeed(cookie);
  const a = hex64(fnv1a64(seed));
  const b = hex64(fnv1a64(`${seed}#instance`));
  const hex = `${a}${b}`;
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-4${hex.slice(13, 16)}-${hex.slice(16, 20)}-${hex.slice(20, 32)}`;
}

/** Deterministic browser/gravity telemetry fingerprint matching `GravityContext::for_cookie`. */
export function gravityContextForCookie(cookie: string) {
  const seed = sessionSeed(cookie);
  const v = fnv1a64(seed);
  const v2 = fnv1a64(`${seed}#client-ctx`);
  const pick = (salt: number, lo: bigint, hi: bigint): number => {
    const span = hi - lo + 1n;
    return Number(lo + (fnv1a64(`${seed}#${salt}`) % span));
  };
  const dprChoices = [1.0, 1.25, 1.5, 2.0];
  const memChoices = [8, 16, 16, 32, 32];
  const hwChoices = [4, 8, 12, 16, 24];

  const vLeft = hex64(rotl64(v, 21)).slice(0, 8);
  const vRight = hex64(rotr64(v, 13));
  const vXor = hex64(v ^ 0x9e3779b97f4a7c15n).slice(0, 8);

  return {
    user_data: {
      visitor_id: `gruid_${hex64(v)}${vLeft}`,
      session_id: `gr_sess_${vRight}${vXor}`,
      client_user_agent:
        'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/151.0.0.0 Safari/537.36',
    },
    event_source_url: 'https://freebuff.com/chat',
    client_context: {
      timezone: 'Asia/Shanghai',
      screen: {
        width: pick(1, 1366n, 2560n),
        height: pick(2, 768n, 1440n),
        color_depth: 24,
        pixel_depth: 24,
      },
      viewport: {
        width: pick(3, 1024n, 1600n),
        height: pick(4, 720n, 1000n),
      },
      device_pixel_ratio: dprChoices[Number(v2 % 4n)],
      platform: 'Windows',
      device_memory: memChoices[Number(v % 5n)],
      hardware_concurrency: hwChoices[Number(v2 % 5n)],
      max_touch_points: null,
      connection: { effective_type: '4g', downlink: 8.3, rtt: 250, save_data: false },
      font: 'Arial',
      webgl: null,
      fonts: ['Arial', 'Segoe UI', 'Consolas'],
      audio_fingerprint: '0',
      navigator_ext: {
        languages: ['zh-CN', 'zh'],
        webdriver: false,
        pdf_viewer: true,
        cookies_enabled: true,
      },
      math_fingerprint: '0',
    },
  };
}

type RuntimeEntry = {
  breaker: CircuitBreaker;
  score: number;
  lastOkAt?: number;
};

const runtimeEntries = new Map<string, RuntimeEntry>();
let deviceWorkerRunningProbe: (() => boolean) | null = null;
const accountRemovedHooks = new Set<(id: string) => void>();

export function registerFreebuffDeviceWorkerProbe(fn: (() => boolean) | null) {
  deviceWorkerRunningProbe = fn;
}

export function registerFreebuffAccountRemovedHook(fn: ((id: string) => void) | null) {
  if (!fn) {
    accountRemovedHooks.clear();
    return;
  }
  accountRemovedHooks.add(fn);
}

function runtimeFor(id: string): RuntimeEntry {
  let e = runtimeEntries.get(id);
  if (!e) {
    e = { breaker: new CircuitBreaker(), score: 0 };
    runtimeEntries.set(id, e);
  }
  return e;
}

export function __resetFreebuffRuntimePool() {
  runtimeEntries.clear();
}

export function freebuffProvider(): Provider | undefined {
  return settings.providers.find(p => p.kind === 'freebuff' || p.id === FREEBUFF_ID);
}

export function freebuffRouteId(explicitRouteId?: string): string {
  if (explicitRouteId) return explicitRouteId;
  const p = freebuffProvider();
  if (p) {
    try {
      return routeForProvider(p, '', true).id;
    } catch {
      /* fall back */
    }
  }
  return settings.routeId || 'direct';
}

export function freebuffState(): FreebuffSettings {
  if (!settings.freebuff) {
    settings.freebuff = {
      accounts: [],
      transportMode: 'auto',
      baseUrl: 'https://www.codebuff.com',
      webHost: FREEBUFF_BASE,
      fallbackChain: [...DEFAULT_FALLBACK_CHAIN],
      keepalive: false,
      threadCleanupIntervalSec: 0,
      requestTimeoutMs: 120_000,
      catalogEnabled: true,
      deviceSigningEnabled: true,
      compressRequests: true,
      multiSession: true,
      cliVersion: '0.2.39',
      installId: crypto.randomUUID(),
    };
  }
  if (!Array.isArray(settings.freebuff.accounts)) {
    settings.freebuff.accounts = [];
  }
  if (!settings.freebuff.installId) {
    settings.freebuff.installId = crypto.randomUUID();
  }
  return settings.freebuff;
}

export function freebuffInstallId(): string {
  return freebuffState().installId!;
}

export function freebuffAccounts(): FreebuffAccount[] {
  return freebuffState().accounts;
}

export function publicFreebuffAccount(a: FreebuffAccount, now: number = Date.now()) {
  const rt = runtimeFor(a.id);
  const snap = rt.breaker.snapshot(now);
  return {
    id: a.id,
    name: a.name,
    kind: a.kind,
    tokenHint: maskSecret(a.token),
    enabled: a.enabled,
    addedAt: a.addedAt,
    lastUsed: a.lastUsed || 0,
    status: a.status || 'unknown',
    lastError: a.lastError || '',
    lastErrAt: a.lastErrAt || 0,
    userId: a.userId || '',
    email: a.email || '',
    accessTier: a.accessTier || '',
    countryCode: a.countryCode || '',
    freebucksBalance: a.freebucksBalance ?? null,
    dailyRemaining: a.dailyRemaining ?? null,
    dailyLimit: a.dailyLimit ?? null,
    dailyResetAt: a.dailyResetAt || '',
    freebucks: a.freebucks || null,
    subscription: a.subscription || null,
    streak: a.streak || null,
    cloudTurns: a.cloudTurns || null,
    sessionStatus: a.sessionStatus || '',
    instanceId: a.instanceId || '',
    expiresAt: a.expiresAt || '',
    checkedAt: a.checkedAt || 0,
    rateLimitsByModel: a.rateLimitsByModel || null,
    hasOauthSession: Boolean(a.fingerprintId || a.fingerprintHash),
    healthScore: rt.score,
    circuitState: snap.state,
    cooldownUntil: snap.openUntil,
    cooldownSeconds: snap.cooldownSeconds,
    trips: snap.trips,
    breakerReason: snap.lastReason || '',
    lastOkAt: rt.lastOkAt || 0,
  };
}

export function publicFreebuffSettings() {
  const f = freebuffState();
  const ws = f.workspace;
  const dw = f.deviceWorker;
  return {
    transportMode: f.transportMode || 'auto',
    baseUrl: f.baseUrl || 'https://www.codebuff.com',
    webHost: f.webHost || FREEBUFF_BASE,
    fallbackChain: f.fallbackChain?.length ? f.fallbackChain : [...DEFAULT_FALLBACK_CHAIN],
    keepalive: !!f.keepalive,
    threadCleanupIntervalSec: f.threadCleanupIntervalSec ?? 0,
    requestTimeoutMs: f.requestTimeoutMs ?? 120_000,
    catalogEnabled: f.catalogEnabled !== false,
    deviceSigningEnabled: f.deviceSigningEnabled !== false,
    compressRequests: f.compressRequests !== false,
    multiSession: f.multiSession !== false,
    cliVersion: f.cliVersion || '0.2.39',
    installId: f.installId || '',
    workspace: ws
      ? {
          enabled: !!ws.enabled,
          workspaceId: ws.workspaceId || '',
          projectId: ws.projectId || '',
          deviceSessionId: ws.deviceSessionId || '',
          bindingId: ws.bindingId || '',
          instanceId: ws.instanceId || '',
          model: ws.model || 'deepseek/deepseek-v4-flash',
          effort: ws.effort || 'high',
          cookieAccountId: ws.cookieAccountId || '',
          hasCookie: !!ws.cookie?.trim(),
          cookieHint: ws.cookie?.trim() ? maskSecret(ws.cookie) : '',
          pendingPath: ws.pendingPath || '',
        }
      : {
          enabled: false,
          workspaceId: '',
          projectId: '',
          deviceSessionId: '',
          bindingId: '',
          instanceId: '',
          model: 'deepseek/deepseek-v4-flash',
          effort: 'high' as const,
          cookieAccountId: '',
          hasCookie: false,
          cookieHint: '',
          pendingPath: '',
        },
    deviceWorker: dw
      ? {
          enabled: !!dw.enabled,
          cwd: dw.cwd || '',
          deviceId: dw.deviceId || '',
          bindingId: dw.bindingId || '',
          projectId: dw.projectId || '',
          projectName: dw.projectName || 'Freebuff',
          bearerAccountId: dw.bearerAccountId || '',
          hasBearerToken: !!dw.bearerToken?.trim(),
          bearerHint: dw.bearerToken?.trim() ? maskSecret(dw.bearerToken) : '',
          apiBase: dw.apiBase || 'https://www.codebuff.com',
          safetyMode: dw.safetyMode === 'full_tools' ? 'full_tools' : 'read_only',
          installId: dw.installId || '',
        }
      : {
          enabled: false,
          cwd: '',
          deviceId: '',
          bindingId: '',
          projectId: '',
          projectName: 'Freebuff',
          bearerAccountId: '',
          hasBearerToken: false,
          bearerHint: '',
          apiBase: 'https://www.codebuff.com',
          safetyMode: 'read_only' as const,
          installId: '',
        },
  };
}

export function freebuffAvailability(now: number = Date.now()) {
  const f = freebuffState();
  const accts = f.accounts;
  return computePoolAvailability(
    accts.map(a => ({
      kind: a.kind,
      enabled: a.enabled,
      allowed: a.enabled ? runtimeFor(a.id).breaker.canAllow(now) : false,
      freebucksBalance:
        typeof a.freebucksBalance === 'number' && Number.isFinite(a.freebucksBalance)
          ? a.freebucksBalance
          : null,
      dailyRemaining:
        typeof a.dailyRemaining === 'number' && Number.isFinite(a.dailyRemaining)
          ? a.dailyRemaining
          : null,
      hasStreak: Boolean(a.streak && a.streak.streak > 0),
    })),
    !!f.workspace?.enabled,
    !!deviceWorkerRunningProbe?.(),
    freebuffPolicy,
  );
}

/** Side-effect-free lookup for read-only inspection (e.g. model listing) without claiming half-open probes or advancing LRU. */
export function peekFreebuffAccount(
  kind: FreebuffCredentialKind,
  excludedIds?: Set<string>,
  now: number = Date.now(),
): FreebuffAccount | null {
  const candidates = freebuffAccounts().filter(
    a => a.enabled && a.kind === kind && !excludedIds?.has(a.id),
  );
  if (!candidates.length) return null;
  const idx = pickPoolCandidateIndex(
    candidates.map(a => {
      const rt = runtimeFor(a.id);
      return {
        eligible: true,
        allowed: rt.breaker.canAllow(now),
        score: rt.score,
        lastUsed: a.lastUsed || 0,
      };
    }),
    freebuffPolicy,
  );
  return idx === null ? null : candidates[idx];
}

/** Picks the healthiest allowed credential of the given kind, breaking ties by LRU. */
export function pickFreebuffAccount(
  kind: FreebuffCredentialKind,
  excludedIds?: Set<string>,
  now: number = Date.now(),
): FreebuffAccount | null {
  const chosen = peekFreebuffAccount(kind, excludedIds, now);
  if (chosen) {
    runtimeFor(chosen.id).breaker.allow(now);
    chosen.lastUsed = now;
  }
  return chosen;
}

export function releaseFreebuffProbe(id: string): void {
  runtimeFor(id).breaker.releaseProbe();
}

export function markFreebuffOk(id: string, now: number = Date.now()): void {
  const rt = runtimeFor(id);
  rt.breaker.recordSuccess();
  rt.score = Math.min(rt.score + 5, 0);
  rt.lastOkAt = now;
  const a = freebuffAccounts().find(x => x.id === id);
  if (a) {
    a.status = 'ok';
    a.lastError = '';
  }
}

export function markFreebuffFailure(id: string, reason: string, now: number = Date.now()): void {
  const clean = redactError(reason, 300);
  const rt = runtimeFor(id);
  rt.breaker.recordFailure(clean, now);
  rt.score = Math.max(rt.score - 25, -200);
  const a = freebuffAccounts().find(x => x.id === id);
  if (a) {
    a.status = rt.breaker.state === 'open' ? 'cooldown' : 'error';
    a.lastError = clean;
    a.lastErrAt = now;
  }
}

export function markFreebuffCooldown(
  id: string,
  seconds: number,
  reason: string,
  now: number = Date.now(),
): void {
  const clean = redactError(reason, 300);
  const rt = runtimeFor(id);
  rt.breaker.forceCooldown(seconds, clean, now);
  rt.score = Math.max(rt.score - 30, -200);
  const a = freebuffAccounts().find(x => x.id === id);
  if (a) {
    a.status = 'cooldown';
    a.lastError = clean;
    a.lastErrAt = now;
  }
}

export function resetFreebuffBreaker(id: string): void {
  const rt = runtimeFor(id);
  rt.breaker.reset();
  rt.score = Math.max(rt.score, 0);
  const a = freebuffAccounts().find(x => x.id === id);
  if (a) {
    a.status = 'unknown';
    a.lastError = '';
  }
}

function normalizeTokenInput(raw: string): string {
  let s = raw.trim();
  if (/^bearer\s+/i.test(s)) s = s.replace(/^bearer\s+/i, '').trim();
  if (/^cookie:\s*/i.test(s)) s = s.replace(/^cookie:\s*/i, '').trim();
  return s;
}

export function addFreebuffAccount(input: {
  token: string;
  name?: string;
  kind?: FreebuffCredentialKind;
  persistVault?: boolean;
}): { account: FreebuffAccount; created: boolean } {
  const token = normalizeTokenInput(String(input.token || ''));
  if (token.length < 8) {
    throw new GatewayError('Credential token or cookie is too short', 400);
  }
  const kind: FreebuffCredentialKind =
    input.kind === 'cookie' || input.kind === 'bearer'
      ? input.kind
      : detectCredentialKind(token);
  const f = freebuffState();
  const id = credId(token);
  const existing = f.accounts.find(a => a.id === id || a.token === token);
  if (existing) {
    if (input.name?.trim()) existing.name = input.name.trim().slice(0, 80);
    existing.kind = kind;
    existing.enabled = true;
    if (input.persistVault !== false) persist();
    return { account: existing, created: false };
  }
  const idx = f.accounts.length + 1;
  const account: FreebuffAccount = {
    id,
    name: input.name?.trim().slice(0, 80) || `${kind === 'cookie' ? 'web' : 'pat'}-${idx}`,
    kind,
    token,
    enabled: true,
    addedAt: Date.now(),
    status: 'unknown',
  };
  f.accounts.push(account);
  runtimeFor(id);
  if (input.persistVault !== false) persist();
  return { account, created: true };
}

/**
 * Imports one or more Freebuff credentials from:
 * - raw cookie / PAT text or newline-separated lines
 * - JSON array of strings or `{ token, name?, kind? }` objects
 * - `Freebuff-2API` `tokens.json` (`{ tokens: [{ token, kind?, ... }] }`)
 */
export function importFreebuffAccounts(raw: unknown): {
  added: number;
  updated: number;
  skipped: number;
} {
  const items: Array<{ token: string; name?: string; kind?: FreebuffCredentialKind }> = [];
  let rejected = 0;
  const pushEntry = (entry: any) => {
    if (typeof entry === 'string') {
      const t = normalizeTokenInput(entry);
      if (t.length >= 8) items.push({ token: t });
      else rejected++;
      return;
    }
    if (entry && typeof entry === 'object' && typeof entry.token === 'string') {
      const t = normalizeTokenInput(entry.token);
      if (t.length >= 8) {
        const k = entry.kind === 'web-cookie' || entry.kind === 'cookie'
          ? 'cookie'
          : entry.kind === 'bearer' || entry.kind === 'pat'
            ? 'bearer'
            : undefined;
        items.push({
          token: t,
          name: typeof entry.name === 'string' ? entry.name : undefined,
          kind: k,
        });
      } else {
        rejected++;
      }
      return;
    }
    if (entry !== null && entry !== undefined) rejected++;
  };

  if (Array.isArray(raw)) {
    for (const row of raw) pushEntry(row);
  } else if (raw && typeof raw === 'object') {
    const obj = raw as any;
    if (Array.isArray(obj.tokens)) {
      for (const row of obj.tokens) pushEntry(row);
    } else if (Array.isArray(obj.accounts)) {
      for (const row of obj.accounts) pushEntry(row);
    } else {
      pushEntry(obj);
    }
  } else if (typeof raw === 'string') {
    const trimmed = raw.trim();
    if (!trimmed) throw new GatewayError('Paste at least one Freebuff cookie, PAT, or JSON export', 400);
    if (trimmed.startsWith('{') || trimmed.startsWith('[')) {
      let parsed: any;
      try {
        parsed = JSON.parse(trimmed);
      } catch {
        throw new GatewayError('Invalid JSON format in Freebuff import', 400);
      }
      return importFreebuffAccounts(parsed);
    }
    for (const line of trimmed.split(/\r?\n/)) {
      const clean = line.trim();
      if (!clean || clean.startsWith('#')) continue;
      pushEntry(clean);
    }
  }

  let added = 0;
  let updated = 0;
  let skipped = rejected;
  for (const item of items) {
    try {
      const res = addFreebuffAccount({ ...item, persistVault: false });
      if (res.created) added++;
      else updated++;
    } catch {
      skipped++;
    }
  }
  if (!added && !updated) {
    throw new GatewayError('No valid Freebuff cookies or PAT tokens found in input', 400);
  }
  persist();
  return { added, updated, skipped };
}

export function updateFreebuffAccount(
  id: string,
  patch: { name?: string; enabled?: boolean; kind?: FreebuffCredentialKind },
): FreebuffAccount {
  const acct = freebuffAccounts().find(a => a.id === id);
  if (!acct) throw new GatewayError('Freebuff account not found', 404);
  if (typeof patch.name === 'string' && patch.name.trim()) acct.name = patch.name.trim().slice(0, 80);
  if (typeof patch.enabled === 'boolean') acct.enabled = patch.enabled;
  if (patch.kind === 'cookie' || patch.kind === 'bearer') acct.kind = patch.kind;
  persist();
  return acct;
}

export function removeFreebuffAccount(id: string): void {
  const f = freebuffState();
  const before = f.accounts.length;
  f.accounts = f.accounts.filter(a => a.id !== id);
  if (f.accounts.length === before) throw new GatewayError('Freebuff account not found', 404);
  runtimeEntries.delete(id);
  for (const hook of accountRemovedHooks) hook(id);
  persist();
}

export function exportFreebuffAccounts() {
  const accts = freebuffAccounts();
  return {
    format: 'polygate-freebuff-accounts',
    version: 1,
    exportedAt: new Date().toISOString(),
    tokens: accts.map(a => ({
      id: a.id,
      name: a.name,
      kind: a.kind === 'cookie' ? 'web-cookie' : 'bearer',
      token: a.token,
      enabled: a.enabled,
      addedAt: new Date(a.addedAt).toISOString(),
    })),
  };
}
