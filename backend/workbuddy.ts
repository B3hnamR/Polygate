import { randomUUID } from 'node:crypto';
import { settings, persist, models, saveModel, removeModel, WORKBUDDY_ID, WORKBUDDY_BASE, redactError } from './state';
import { networkFetch } from './transport';
import { GatewayError } from './queue';
import { logEvent } from './logbook';
import { classifyWorkbuddyCatalog, planWorkbuddyImport, readLocalWorkbuddySnapshot, snapshotIsFresh, stripProvider, FREE_SUFFIX, CREDIT_SUFFIX } from './workbuddy-catalog';
import type { WbProductConfig } from './workbuddy-catalog';
import type { GenerationAccounting } from './providers';
import { LIMIT_SCOPE, type Model, type Provider, type WorkbuddyAccount, type WorkbuddyCatalog, type WorkbuddyImported, type WorkbuddyRotation, type WorkbuddySettings } from './types';

// Same figure as providers.ts codingScore, kept here because providers imports this file.
function codingScore(id: string) {
  let score = 50;
  if (/coder|code|deepseek|qwen|glm/i.test(id)) score += 15;
  if (/reason|thinking/i.test(id)) score += 8;
  if (/flash|mini|light/i.test(id)) score -= 4;
  return score;
}
const ABSENT = 'Absent from latest provider catalog';

export const WORKBUDDY_ENDPOINT = 'https://www.workbuddy.ai';
export const WORKBUDDY_AUTH_STATE_URL = `${WORKBUDDY_ENDPOINT}/v2/plugin/auth/state?platform=workbuddy-ai`;
export const WORKBUDDY_AUTH_TOKEN_URL = `${WORKBUDDY_ENDPOINT}/v2/plugin/auth/token`;
export const WORKBUDDY_REFRESH_URL = `${WORKBUDDY_ENDPOINT}/v2/plugin/auth/token/refresh`;
export const WORKBUDDY_CHAT_URL = `${WORKBUDDY_ENDPOINT}/v2/chat/completions`;
export const WORKBUDDY_USAGE_URL = `${WORKBUDDY_ENDPOINT}/v2/billing/meter/get-user-resource`;

// The desktop client's User-Agent: /v3/config refuses other agents (code 12403).
export const WORKBUDDY_PRODUCT_CONFIG_URL = `${WORKBUDDY_ENDPOINT}/v3/config`;
export const WORKBUDDY_UA = 'WorkBuddyAI/5.12.3';
/** Where the catalog is read from: the provider's own base URL when it has one (tests), else WorkBuddy. */
const productConfigUrl = () => {
  const p = settings.providers.find((q) => q.id === WORKBUDDY_ID || q.kind === 'workbuddy');
  return p?.baseUrl ? `${p.baseUrl.replace(/\/$/, '')}/v3/config` : WORKBUDDY_PRODUCT_CONFIG_URL;
};
/** Where chats and probes go: the provider's own base URL when it has one (tests), else WorkBuddy. */
const chatUrl = () => workbuddyUrl('v2/chat/completions');
const usageUrl = () => workbuddyUrl('v2/billing/meter/get-user-resource');
function workbuddyUrl(path: string) {
  const p = settings.providers.find((q) => q.id === WORKBUDDY_ID || q.kind === 'workbuddy');
  return p?.baseUrl ? `${p.baseUrl.replace(/\/$/, '')}/${path}` : `${WORKBUDDY_ENDPOINT}/${path}`;
}

// WorkBuddy error codes, from the client bundle's error table. 6000-6004 are token limits (TPS/TPM/TPH/TPD):
// 6004 is the daily token limit, which for a free model is the complimentary allowance being used up.
// 14024 is the model pool's allowance. Neither says anything about the account's credits, so neither
// pauses the account: only the model is paused and the request moves on to the next one (its credit twin).
// 14018 (credits exhausted) and 14001 (usage limit) do belong to the account and pause it for a while.
export const WB_MODEL_LIMIT_CODES = new Set([6004, 14024]);
export const WB_ACCOUNT_LIMIT_CODES = new Set([14018, 14001, 14003]);
// "model [x] service info not found": a catalog entry WorkBuddy lists but does not serve (seen live for quick-answer).
export const WB_MODEL_GONE_CODE = 11102;

export function workbuddyBizCode(status: number, body: string): number | undefined {
  // The code sits in error.code, response.data.code or a top-level code, as a number or a numeric string.
  let parsed: any;
  try { parsed = JSON.parse(body); } catch { parsed = undefined; }
  const candidates: unknown[] = [];
  const walk = (v: any, depth: number) => {
    if (!v || typeof v !== 'object' || depth > 4) return;
    if ('code' in v) candidates.push(v.code);
    for (const k of ['error', 'response', 'data']) if (v[k] && typeof v[k] === 'object') walk(v[k], depth + 1);
  };
  walk(parsed, 0);
  for (const c of candidates) {
    if (typeof c === 'number' && Number.isFinite(c) && c !== 0) return c;
    if (typeof c === 'string' && /^\d{4,6}$/.test(c) && c !== '0') return Number(c);
  }
  // No code in the body: the status alone. 429 is a limit of some scope (not known which), treated as the model's.
  return status === 429 ? 6004 : undefined;
}

/** When WorkBuddy says a limit lifts, as epoch ms: `resetAt` sits at the top level and under `extra`. Seen live as
 *  unix seconds (the client normalises it that way too); a value that could only be milliseconds is read as such. */
export function workbuddyResetAt(body: string, now = Date.now()): number | undefined {
  let parsed: any;
  try { parsed = JSON.parse(body); } catch { return undefined; }
  const week = 7 * 86_400_000;
  for (const raw of [parsed?.resetAt, parsed?.extra?.resetAt]) {
    const v = typeof raw === 'string' && /^\d{10,13}$/.test(raw.trim()) ? Number(raw.trim()) : raw;
    if (typeof v !== 'number' || !Number.isFinite(v)) continue;
    const ms = v >= 1e12 ? v : v * 1000;
    if (ms > now && ms < now + week) return ms;
  }
  return undefined;
}

export function workbuddyCatalog() {
  const imported = settings.workbuddy?.catalog?.models;
  if (!Array.isArray(imported) || !imported.length) return [];
  // Image models are served by /v1/images/generations only; the chat catalog leaves them out.
  return imported.filter((m) => m.plan !== 'image').map((m) => ({
    id: stripProvider(m.id),
    name: m.name,
    context_length: m.context || 0,
    maxOutput: m.output || 0,
    reasoning: !!m.reasoning,
    tool_call: m.tools !== false,
    ...(m.images !== undefined ? { images: m.images } : {}),
  }));
}

/** The account a catalog read goes through: an enabled one first, then any other with a token. */
function catalogAccount(): WorkbuddyAccount | undefined {
  const accounts = workbuddyAccounts();
  return accounts.find((a) => a.enabled && a.accessToken) || accounts.find((a) => a.accessToken);
}

/**
 * Reads WorkBuddy's product configuration with an account token, classifies it and keeps the plan
 * (models to add, free→credit chains, what was left out). Falls back to the desktop client's local
 * snapshot when the account cannot be asked and the snapshot is recent; an older snapshot is not used,
 * because free promotions expire and the list would promise models that then cost credits.
 */
export async function syncWorkbuddyCatalog(): Promise<{ ok: true; source: 'remote' | 'snapshot'; catalog: WorkbuddyCatalog } | { ok: false; error: string }> {
  const state = workbuddyState();
  const acct = catalogAccount();
  let doc: WbProductConfig | null = null;
  let source: 'remote' | 'snapshot' = 'remote';
  let remoteError = '';
  if (acct) {
    try {
      const r = await networkFetch(productConfigUrl(), { headers: { authorization: `Bearer ${acct.accessToken}`, 'user-agent': WORKBUDDY_UA, accept: 'application/json' }, signal: AbortSignal.timeout(15000) });
      const text = await r.text();
      let j: any; try { j = JSON.parse(text); } catch { j = undefined; }
      const data = j?.data && typeof j.data === 'object' ? j.data : undefined;
      if (r.ok && Array.isArray(data?.models) && data.models.length) doc = data;
      else remoteError = `WorkBuddy answered HTTP ${r.status}${j?.code ? ` (code ${j.code})` : ''} without a model list`;
    } catch (e) { remoteError = redactError(String((e as Error)?.message || e), 160); }
  } else remoteError = 'No WorkBuddy account with a token';
  if (!doc) {
    const snap = readLocalWorkbuddySnapshot();
    if (snap && snapshotIsFresh(snap)) { doc = snap; source = 'snapshot'; }
  }
  if (!doc) return { ok: false, error: remoteError ? `${remoteError}; and no recent local WorkBuddy snapshot to fall back on` : 'No recent WorkBuddy catalog' };
  const plan = planWorkbuddyImport(classifyWorkbuddyCatalog(doc), WORKBUDDY_ID);
  const models: WorkbuddyImported[] = plan.rows.map((r) => ({
    id: r.id, upstreamId: r.upstreamId, name: r.name, plan: r.plan, credits: r.credits, reason: r.reason,
    context: r.context, output: r.output, reasoning: r.reasoning, tools: r.tools, images: r.images,
    ...(r.promotion ? { promotion: r.promotion } : {}), ...(r.twinId ? { twinId: r.twinId } : {}), ...(r.freeId ? { freeId: r.freeId } : {}),
  }));
  const catalog: WorkbuddyCatalog = { importedAt: Date.now(), configDate: doc.date, accountId: acct?.id, models, excluded: plan.excluded };
  state.catalog = catalog;
  return { ok: true, source, catalog };
}

/** Chains Polygate made for the WorkBuddy catalog: named after a free catalog model, managed here. */
export const workbuddyAutoChains = (catalog: WorkbuddyCatalog | undefined) => {
  const byFree: { name: string; free: WorkbuddyImported; twin: WorkbuddyImported }[] = [];
  for (const m of catalog?.models || []) if (m.plan === 'free' && m.twinId) { const twin = catalog!.models.find((t: WorkbuddyImported) => t.id === m.twinId); if (twin) byFree.push({ name: m.upstreamId, free: m, twin }); }
  return byFree;
};

/**
 * Applies a catalog plan to Polygate's state: model rows for each free variant, twin and credit model,
 * and a chain per free model so "<model>" goes free first and then credits. Rows that were already
 * there keep their health (state, latency, score); rows the catalog no longer has are removed.
 * Returns what changed, for the dashboard.
 */
export function applyWorkbuddyCatalog(catalog: WorkbuddyCatalog) {
  const seen = new Set<string>();
  let added = 0, updated = 0;
  for (const r of catalog.models) {
    seen.add(r.id);
    const prior = models.get(r.id);
    const info = { upstreamId: r.upstreamId, providerId: WORKBUDDY_ID, name: r.name, context: r.context, output: r.output, reasoning: r.reasoning, tools: r.tools !== false, images: !!r.images, imageGen: r.plan === 'image' };
    if (!prior) {
      saveModel({ id: r.id, ...info, state: 'unchecked', latency: 0, score: codingScore(r.id), priority: 100, failCount: 0, cooldownUntil: 0, checkedAt: 0, error: '' });
      added++;
      continue;
    }
    const returned = prior.state === 'unavailable' && prior.error === ABSENT;
    saveModel({ ...prior, ...info, context: info.context || prior.context, output: info.output || prior.output, ...(returned ? { state: 'unchecked' as const, error: '' } : {}) });
    updated++;
  }
  let removed = 0;
  for (const [id, m] of [...models]) if (m.providerId === WORKBUDDY_ID && !seen.has(id)) { removeModel(id); removed++; }
  // Chains: one per free model. Only chains Polygate made are touched; a chain of the user's with that
  // name is kept as is, and the pair then has no automatic chain (reported so the dashboard can say so).
  const wanted = new Map(workbuddyAutoChains(catalog).map((c) => [c.name, [c.free.id, c.twin.id] as string[]]));
  // Chains Polygate made earlier that this catalog no longer wants are dropped; the user's own are never touched.
  const kept = (settings.chains || []).filter((c) => !isWorkbuddyChain(c) || wanted.has(c.name));
  let chains = 0;
  const blocked: string[] = [];
  for (const [name, steps] of wanted) {
    const i = kept.findIndex((c) => c.name === name);
    if (i >= 0 && !isWorkbuddyChain(kept[i])) { blocked.push(name); continue; }
    if (i >= 0) { kept[i] = { ...kept[i], models: steps }; chains++; continue; }
    kept.push({ id: randomUUID(), name, description: CHAIN_NOTE, enabled: true, models: steps, created: Date.now() });
    chains++;
  }
  settings.chains = kept;
  persist();
  return { added, updated, removed, chains, blocked };
}

const CHAIN_NOTE = 'Managed by WorkBuddy import: free variant first, then the credit twin when the free allowance is used up.';
const isWorkbuddyChain = (c: { description?: string }) => c.description === CHAIN_NOTE;

/** Import Models: read the catalog, apply it, and report what happened. */
export async function importWorkbuddyModels() {
  const synced = await syncWorkbuddyCatalog();
  if (!synced.ok) throw new GatewayError(synced.error, 502, 'catalog_error');
  const applied = applyWorkbuddyCatalog(synced.catalog);
  logEvent('info', 'workbuddy', `Imported WorkBuddy models: ${synced.catalog.models.length} offered, ${synced.catalog.excluded.length} left out (${synced.source})`, { ...applied, source: synced.source });
  return { ...applied, source: synced.source, offered: synced.catalog.models.length, excluded: synced.catalog.excluded };
}

export function workbuddyState(): WorkbuddySettings {
  if (!settings.workbuddy) settings.workbuddy = { accounts: [] };
  if (!Array.isArray(settings.workbuddy.accounts)) settings.workbuddy.accounts = [];
  return settings.workbuddy;
}

export function workbuddyAccounts(): WorkbuddyAccount[] {
  return workbuddyState().accounts;
}

export function publicWorkbuddyAccount(a: WorkbuddyAccount) {
  return {
    id: a.id,
    name: a.name,
    uid: a.uid || '',
    uin: a.uin || '',
    enabled: a.enabled,
    addedAt: a.addedAt,
    lastUsed: a.lastUsed || 0,
    expiresAt: a.expiresAt || 0,
    hasRefresh: !!a.refreshToken,
    status: a.status || 'unknown',
    lastError: a.lastError || '',
    lastErrAt: a.lastErrAt || 0,
    failures: a.failures || 0,
    cooldownUntil: a.cooldownUntil || 0,
    source: a.source || 'oauth',
    quotaRemaining: a.quotaRemaining,
    quotaTotal: a.quotaTotal,
    quotaSummary: a.quotaSummary || '',
    quotaCheckedAt: a.quotaCheckedAt || 0,
    quotaResetAt: a.quotaResetAt || 0,
    keepAliveAt: a.keepAliveAt || 0,
    keepAliveStatus: a.keepAliveStatus || '',
    keepAliveNote: a.keepAliveNote || '',
    tokenPreview: a.accessToken ? `${a.accessToken.slice(0, 12)}…${a.accessToken.slice(-6)}` : '',
  };
}

export function publicWorkbuddySettings() {
  const wb = workbuddyState();
  return {
    accounts: wb.accounts.map(publicWorkbuddyAccount),
    maxRetries: wb.maxRetries ?? 2,
    requestTimeoutMs: wb.requestTimeoutMs ?? 120000,
    rotation: rotationOf(wb),
    singleActiveId: wb.singleActiveId || '',
    keepAlive: keepAliveOf(wb),
    // What the last "Import Models" read, as Polygate applied it. Absent until the first import.
    ...(wb.catalog ? { catalog: publicWorkbuddyCatalog(wb.catalog) } : {}),
  };
}

/** The catalog for the dashboard: the same facts, with each row's current state from the model table. */
export function publicWorkbuddyCatalog(catalog: WorkbuddyCatalog) {
  return {
    importedAt: catalog.importedAt,
    configDate: catalog.configDate,
    models: catalog.models.map((m) => {
      const row = models.get(m.id);
      return { ...m, state: row?.state || 'unchecked', cooldownUntil: row?.cooldownUntil || 0, error: row?.error || '' };
    }),
    excluded: catalog.excluded,
  };
}

export function workbuddyAvailability() {
  const wb = workbuddyState();
  const now = Date.now();
  const ready = wb.accounts.filter((a) => a.enabled && (!a.cooldownUntil || a.cooldownUntil <= now)).length;
  return { total: wb.accounts.length, ready };
}

function workbuddyBaseHeaders(): Record<string, string> {
  const requestId = randomUUID();
  return {
    'Content-Type': 'application/json',
    Accept: 'text/event-stream',
    'User-Agent': 'IDE/2.108.1 CodeBuddy/2.108.1',
    'X-Product': 'SaaS',
    'X-IDE-Type': 'IDE',
    'X-IDE-Name': 'IDE',
    'x-requested-with': 'XMLHttpRequest',
    'x-codebuddy-request': '1',
    'X-Request-ID': requestId,
    'X-Conversation-ID': randomUUID(),
    'X-Conversation-Request-ID': requestId,
    'X-Conversation-Message-ID': requestId,
  };
}

type LoginSession = {
  id: string;
  state: string;
  authUrl: string;
  status: 'pending' | 'ok' | 'error' | 'cancelled';
  error?: string;
  account?: ReturnType<typeof publicWorkbuddyAccount>;
  createdAt: number;
};

const loginSessions = new Map<string, LoginSession>();

function pruneLoginSessions() {
  const cutoff = Date.now() - 15 * 60_000;
  for (const [k, v] of loginSessions) {
    if (v.createdAt < cutoff) loginSessions.delete(k);
  }
}

function parseJwtSubject(token: string): { uid?: string; name?: string } {
  try {
    const parts = token.split('.');
    if (parts.length < 2) return {};
    const payload = JSON.parse(Buffer.from(parts[1], 'base64url').toString('utf8'));
    return {
      uid: payload.sub || payload.uid || payload.user_id,
      name: payload.preferred_username || payload.name || payload.email || payload.nickname,
    };
  } catch {
    return {};
  }
}

function upsertWorkbuddyAccount(input: {
  accessToken: string;
  refreshToken?: string;
  expiresIn?: number;
  expiresAt?: number;
  name?: string;
  uid?: string;
  uin?: string;
  source: 'oauth' | 'manual';
}): WorkbuddyAccount {
  const wb = workbuddyState();
  const parsed = parseJwtSubject(input.accessToken);
  const uid = input.uid || parsed.uid || '';
  const name = (input.name || parsed.name || (uid ? `WorkBuddy (${uid.slice(0, 8)})` : `WorkBuddy-${wb.accounts.length + 1}`)).trim();
  const now = Date.now();
  const expiresAt = input.expiresAt || (input.expiresIn ? now + Number(input.expiresIn) * 1000 : 0);

  const existing = wb.accounts.find((a) => (uid && a.uid === uid) || a.accessToken === input.accessToken);
  if (existing) {
    existing.accessToken = input.accessToken;
    if (input.refreshToken) existing.refreshToken = input.refreshToken;
    if (expiresAt) existing.expiresAt = expiresAt;
    if (name) existing.name = name;
    if (uid) existing.uid = uid;
    if (input.uin) existing.uin = input.uin;
    existing.enabled = true;
    existing.status = 'ok';
    existing.lastError = '';
    existing.failures = 0;
    existing.cooldownUntil = 0;
    persist();
    return existing;
  }

  const acct: WorkbuddyAccount = {
    id: 'wb_' + randomUUID().slice(0, 12),
    name,
    uid: uid || undefined,
    uin: input.uin || undefined,
    accessToken: input.accessToken,
    refreshToken: input.refreshToken || undefined,
    expiresAt: expiresAt || undefined,
    enabled: true,
    addedAt: now,
    status: 'ok',
    source: input.source,
  };
  wb.accounts.push(acct);

  const provider = settings.providers.find((p) => p.id === WORKBUDDY_ID || p.kind === 'workbuddy');
  if (provider && !provider.enabled) provider.enabled = true;

  persist();
  return acct;
}

export async function startWorkbuddyLogin(routeId = 'direct') {
  pruneLoginSessions();
  const res = await networkFetch(
    WORKBUDDY_AUTH_STATE_URL,
    {
      method: 'POST',
      headers: { 'Content-Type': 'application/json', Accept: 'application/json', 'User-Agent': 'WorkBuddyAI/5.11.4' },
      body: JSON.stringify({}),
      signal: AbortSignal.timeout(15000),
    },
    routeId
  );
  if (!res.ok) {
    const errText = await res.text().catch(() => '');
    throw new GatewayError(`WorkBuddy auth state failed (HTTP ${res.status}): ${redactError(errText, 200)}`, 502);
  }
  const raw: any = await res.json();
  const info = raw?.data || raw;
  if (!info?.authUrl || !info?.state) {
    throw new GatewayError('WorkBuddy returned an incomplete auth state', 502);
  }
  const session: LoginSession = {
    id: randomUUID(),
    state: String(info.state),
    authUrl: String(info.authUrl),
    status: 'pending',
    createdAt: Date.now(),
  };
  loginSessions.set(session.id, session);
  return { sessionId: session.id, authUrl: session.authUrl, state: session.state, status: session.status };
}

export async function pollWorkbuddyLogin(sessionId: string, routeId = 'direct') {
  const session = loginSessions.get(sessionId);
  if (!session) throw new GatewayError('WorkBuddy login session not found or expired', 404);
  if (session.status !== 'pending') {
    return { status: session.status, error: session.error, account: session.account };
  }
  try {
    const res = await networkFetch(
      `${WORKBUDDY_AUTH_TOKEN_URL}?state=${encodeURIComponent(session.state)}`,
      {
        method: 'GET',
        headers: { Accept: 'application/json', 'User-Agent': 'WorkBuddyAI/5.11.4' },
        signal: AbortSignal.timeout(10000),
      },
      routeId
    );
    if (!res.ok) return { status: 'pending' as const };
    const raw: any = await res.json().catch(() => null);
    const payload = raw?.data || raw;
    if (!payload?.accessToken) return { status: 'pending' as const };

    const acct = upsertWorkbuddyAccount({
      accessToken: String(payload.accessToken),
      refreshToken: payload.refreshToken ? String(payload.refreshToken) : undefined,
      expiresIn: typeof payload.expiresIn === 'number' ? payload.expiresIn : undefined,
      uid: payload.uid ? String(payload.uid) : undefined,
      uin: payload.uin ? String(payload.uin) : undefined,
      name: payload.nickname || payload.email || payload.username,
      source: 'oauth',
    });
    session.status = 'ok';
    session.account = publicWorkbuddyAccount(acct);
    logEvent('info', 'providers', `WorkBuddy account signed in: ${acct.name}`);
    return { status: 'ok' as const, account: session.account };
  } catch (e: any) {
    return { status: 'pending' as const, note: redactError(String(e?.message || e), 160) };
  }
}

export function cancelWorkbuddyLogin(sessionId: string) {
  const session = loginSessions.get(sessionId);
  if (session && session.status === 'pending') {
    session.status = 'cancelled';
  }
  return { ok: true };
}

export function addManualWorkbuddyAccount(input: { accessToken: string; refreshToken?: string; name?: string }) {
  const token = String(input.accessToken || '').trim().replace(/^Bearer\s+/i, '');
  if (!token || token.length < 16) throw new GatewayError('Valid WorkBuddy access token is required', 400);
  const acct = upsertWorkbuddyAccount({
    accessToken: token,
    refreshToken: input.refreshToken ? String(input.refreshToken).trim() : undefined,
    name: input.name ? String(input.name).trim() : undefined,
    source: 'manual',
  });
  return publicWorkbuddyAccount(acct);
}

// ---- Export / Import: the same share-bundle idea as Z.ai, so accounts move between Polygate installs. ----
const WB_ACCOUNT_FORMAT = 'polygate-workbuddy-account';
const WB_ACCOUNTS_FORMAT = 'polygate-workbuddy-accounts';

/** One account as a share bundle. Only what is needed to sign in again; the usage bookkeeping stays here. */
export function exportWorkbuddyAccount(id: string) {
  const a = workbuddyAccounts().find((x) => x.id === id);
  if (!a) return undefined;
  return {
    format: WB_ACCOUNT_FORMAT,
    version: 1,
    account_id: a.id,
    name: a.name,
    uid: a.uid || '',
    uin: a.uin || '',
    access_token: a.accessToken,
    ...(a.refreshToken ? { refresh_token: a.refreshToken } : {}),
    ...(a.expiresAt ? { expires_at_ms: a.expiresAt } : {}),
    source: a.source || 'oauth',
    enabled: a.enabled,
  };
}

/** Every account in one document, for "Export All". */
export function exportAllWorkbuddyAccounts() {
  return {
    format: WB_ACCOUNTS_FORMAT,
    version: 1,
    exported_at: new Date().toISOString(),
    accounts: workbuddyAccounts().map((a) => exportWorkbuddyAccount(a.id)).filter(Boolean),
  };
}

type WbBundle = Partial<ReturnType<typeof exportWorkbuddyAccount>> & { accounts?: unknown; format?: unknown };

function isBundle(v: unknown): v is WbBundle {
  return !!v && typeof v === 'object' && !Array.isArray(v);
}
function bundleToken(b: WbBundle): string {
  return String(b.access_token || '').trim().replace(/^Bearer\s+/i, '');
}

/** Adds or updates accounts from a bundle (one account, or the "Export All" document, or a bare array of them). */
export function importWorkbuddyBundle(input: unknown): { imported: number; updated: number; failed: { index: number; error: string }[]; accounts: ReturnType<typeof publicWorkbuddyAccount>[] } {
  const list: unknown[] = Array.isArray(input)
    ? input
    : isBundle(input) && Array.isArray(input.accounts)
      ? input.accounts
      : [input];
  const out = { imported: 0, updated: 0, failed: [] as { index: number; error: string }[], accounts: [] as ReturnType<typeof publicWorkbuddyAccount>[] };
  for (const [i, raw] of list.entries()) {
    try {
      if (!isBundle(raw)) throw new GatewayError(`Entry ${i + 1} is not an account`, 400);
      if (raw.format !== undefined && raw.format !== WB_ACCOUNT_FORMAT && raw.format !== WB_ACCOUNTS_FORMAT) throw new GatewayError(`Entry ${i + 1} is a "${String(raw.format)}" bundle, not a WorkBuddy account`, 400);
      const token = bundleToken(raw);
      if (!token || token.length < 16) throw new GatewayError(`Entry ${i + 1} has no WorkBuddy access token`, 400);
      const uid = typeof raw.uid === 'string' ? raw.uid : '';
      const known = workbuddyAccounts().find((a) => (uid && a.uid === uid) || a.accessToken === token);
      const acct = upsertWorkbuddyAccount({
        accessToken: token,
        refreshToken: typeof raw.refresh_token === 'string' && raw.refresh_token.trim() ? raw.refresh_token.trim() : undefined,
        expiresAt: typeof raw.expires_at_ms === 'number' && raw.expires_at_ms > Date.now() ? raw.expires_at_ms : undefined,
        name: typeof raw.name === 'string' && raw.name.trim() ? raw.name.trim() : undefined,
        uid,
        uin: typeof raw.uin === 'string' ? raw.uin : undefined,
        source: raw.source === 'manual' ? 'manual' : 'oauth',
      });
      // A shared account arrives switched off only if the sender had it off; it never silently changes the pool.
      if (typeof raw.enabled === 'boolean') acct.enabled = raw.enabled;
      persist();
      if (known) out.updated++; else out.imported++;
      out.accounts.push(publicWorkbuddyAccount(acct));
    } catch (e: any) {
      out.failed.push({ index: i, error: redactError(String(e?.message || e), 160) });
    }
  }
  if (out.imported || out.updated) logEvent('info', 'workbuddy', `Imported WorkBuddy accounts: ${out.imported} new, ${out.updated} updated${out.failed.length ? `, ${out.failed.length} failed` : ''}`);
  return out;
}

export function updateWorkbuddyAccount(id: string, patch: { enabled?: boolean; name?: string }) {
  const acct = workbuddyAccounts().find((a) => a.id === id);
  if (!acct) throw new GatewayError('WorkBuddy account not found', 404);
  if (typeof patch.enabled === 'boolean') acct.enabled = patch.enabled;
  if (typeof patch.name === 'string' && patch.name.trim()) acct.name = patch.name.trim().slice(0, 80);
  persist();
  return publicWorkbuddyAccount(acct);
}

export function removeWorkbuddyAccount(id: string) {
  const wb = workbuddyState();
  const idx = wb.accounts.findIndex((a) => a.id === id);
  if (idx < 0) throw new GatewayError('WorkBuddy account not found', 404);
  wb.accounts.splice(idx, 1);
  // A removed account cannot stay the single active one or the round-robin cursor.
  if (wb.singleActiveId === id) delete wb.singleActiveId;
  if (wb.rrCursor === id) delete wb.rrCursor;
  inFlight.delete(id);
  persist();
  return { ok: true };
}

export async function refreshWorkbuddyAccount(acct: WorkbuddyAccount, routeId = 'direct'): Promise<boolean> {
  if (!acct.refreshToken) return false;
  try {
    const res = await networkFetch(
      WORKBUDDY_REFRESH_URL,
      {
        method: 'POST',
        headers: {
          'Content-Type': 'application/json',
          Accept: 'application/json',
          'User-Agent': 'WorkBuddyAI/5.11.4',
          'X-Refresh-Token': acct.refreshToken,
          'X-Auth-Refresh-Source': 'plugin',
        },
        body: JSON.stringify({}),
        signal: AbortSignal.timeout(15000),
      },
      routeId
    );
    if (!res.ok) return false;
    const raw: any = await res.json().catch(() => null);
    const data = raw?.data || raw;
    if (!data?.accessToken) return false;
    acct.accessToken = String(data.accessToken);
    if (data.refreshToken) acct.refreshToken = String(data.refreshToken);
    if (typeof data.expiresIn === 'number') acct.expiresAt = Date.now() + data.expiresIn * 1000;
    acct.status = 'ok';
    acct.lastError = '';
    acct.failures = 0;
    acct.cooldownUntil = 0;
    persist();
    return true;
  } catch {
    return false;
  }
}

function parseBillingNum(precise: unknown, plain: unknown): number {
  const n = Number(precise ?? plain);
  return Number.isFinite(n) ? n : 0;
}

function parseBillingTimeMs(val: unknown): number {
  if (typeof val === 'number' && Number.isFinite(val)) {
    return val > 1e12 ? val : val * 1000;
  }
  if (typeof val === 'string' && val.trim()) {
    const asNum = Number(val);
    if (Number.isFinite(asNum)) return asNum > 1e12 ? asNum : asNum * 1000;
    const ms = Date.parse(val);
    if (Number.isFinite(ms)) return ms;
  }
  return 0;
}

async function fetchWorkbuddyQuota(acct: WorkbuddyAccount, routeId = 'direct'): Promise<
  | { ok: true; total: number; used: number; remaining: number; summary: string; earliestResetMs: number }
  | { ok: false; authError: boolean; message: string }
> {
  const send = () =>
    networkFetch(
      usageUrl(),
      {
        method: 'POST',
        headers: {
          ...workbuddyBaseHeaders(),
          Accept: 'application/json',
          Authorization: `Bearer ${acct.accessToken}`,
        },
        body: '{}',
        signal: AbortSignal.timeout(12000),
      },
      routeId
    );

  let res = await send();
  if (res.status === 401 && await refreshWorkbuddyAccount(acct, routeId)) {
    res = await send();
  }
  if (res.status === 401 || res.status === 403) {
    return { ok: false, authError: true, message: `Unauthorized (HTTP ${res.status})` };
  }
  if (!res.ok) {
    return { ok: false, authError: false, message: `Quota API HTTP ${res.status}` };
  }

  const json: any = await res.json().catch(() => null);
  if (!json || json.code !== 0) {
    return { ok: false, authError: false, message: String(json?.msg || 'Quota API returned an error') };
  }

  const accounts: any[] = Array.isArray(json?.data?.Response?.Data?.Accounts)
    ? json.data.Response.Data.Accounts
    : [];
  const REFILL_GAP_MS = 2 * 24 * 60 * 60 * 1000;

  let total = 0;
  let used = 0;
  let earliestResetMs = 0;

  for (const pkg of accounts) {
    const cycleEndMs = parseBillingTimeMs(pkg?.CycleEndTime);
    const deductionEndMs = parseBillingTimeMs(pkg?.DeductionEndTime);
    const isRefill = cycleEndMs > 0 && deductionEndMs > 0 && deductionEndMs - cycleEndMs > REFILL_GAP_MS;

    const pkgUsed = isRefill
      ? parseBillingNum(pkg?.CycleCapacityUsedPrecise, pkg?.CycleCapacityUsed)
      : parseBillingNum(pkg?.CapacityUsedPrecise, pkg?.CapacityUsed);
    const pkgTotal = isRefill
      ? parseBillingNum(pkg?.CycleCapacitySizePrecise, pkg?.CycleCapacitySize)
      : parseBillingNum(pkg?.CapacitySizePrecise, pkg?.CapacitySize);

    total += pkgTotal;
    used += pkgUsed;
    if (cycleEndMs > Date.now() && (!earliestResetMs || cycleEndMs < earliestResetMs)) {
      earliestResetMs = cycleEndMs;
    }
  }

  const remaining = Math.max(0, Number((total - used).toFixed(2)));
  const totalRounded = Number(total.toFixed(2));
  const summary = accounts.length === 0
    ? '0 / 0 (No package)'
    : `${remaining} / ${totalRounded} left`;

  return { ok: true, total: totalRounded, used: Number(used.toFixed(2)), remaining, summary, earliestResetMs };
}

export async function probeWorkbuddyAccount(id: string, routeId = 'direct') {
  const acct = workbuddyAccounts().find((a) => a.id === id);
  if (!acct) throw new GatewayError('WorkBuddy account not found', 404);

  const quota = await fetchWorkbuddyQuota(acct, routeId).catch((e: any) => ({
    ok: false as const,
    authError: false,
    message: redactError(String(e?.message || e), 120),
  }));

  if (quota.ok) {
    applyQuota(acct, quota);
    acct.status = 'ok';

    if (quota.remaining <= 0) {
      acct.status = 'blocked';
      acct.lastError = `No credits remaining (${quota.summary})`;
      acct.lastErrAt = Date.now();
      acct.cooldownUntil = quota.earliestResetMs || Date.now() + 300_000;
      persist();
      return publicWorkbuddyAccount(acct);
    }
  } else if (quota.authError) {
    acct.status = 'error';
    acct.lastError = redactError(quota.message, 180);
    acct.lastErrAt = Date.now();
    persist();
    return publicWorkbuddyAccount(acct);
  }

  const probeModels = ['glm-5.0', 'kimi-k2.5', 'minimax-m2.7', 'deepseek-v4.1-flash'];
  let lastStatus = 0;
  let lastMsg = '';
  let lastResetMs = 0;

  for (const modelId of probeModels) {
    const headers = { ...workbuddyBaseHeaders(), Authorization: `Bearer ${acct.accessToken}` };
    const body = {
      model: modelId,
      stream: true,
      max_tokens: 8,
      messages: [
        { role: 'system', content: 'You are CodeBuddy Code.' },
        { role: 'user', content: [{ type: 'text', text: 'hi' }] },
      ],
    };
    let res = await networkFetch(chatUrl(), { method: 'POST', headers, body: JSON.stringify(body), signal: AbortSignal.timeout(15000) }, routeId);
    if (res.status === 401 && await refreshWorkbuddyAccount(acct, routeId)) {
      headers.Authorization = `Bearer ${acct.accessToken}`;
      res = await networkFetch(chatUrl(), { method: 'POST', headers, body: JSON.stringify(body), signal: AbortSignal.timeout(15000) }, routeId);
    }
    if (res.ok) {
      await res.body?.cancel().catch(() => {});
      acct.status = 'ok';
      acct.lastError = '';
      acct.failures = 0;
      acct.cooldownUntil = 0;
      persist();
      return publicWorkbuddyAccount(acct);
    }
    lastStatus = res.status;
    const errText = await res.text().catch(() => '');
    lastMsg = `HTTP ${res.status}`;
    try {
      const parsed: any = JSON.parse(errText);
      if (parsed?.msg) lastMsg = String(parsed.msg);
      if (typeof parsed?.resetAt === 'number' && parsed.resetAt > 1e9) lastResetMs = parsed.resetAt * 1000;
    } catch {}
    if (res.status !== 429 && res.status !== 400 && res.status !== 404) break;
  }

  acct.status = lastStatus === 429 ? 'blocked' : 'error';
  acct.lastError = redactError(lastMsg || `HTTP ${lastStatus}`, 180);
  acct.lastErrAt = Date.now();
  if (lastStatus === 429) acct.cooldownUntil = lastResetMs || Date.now() + 120_000;
  persist();
  return publicWorkbuddyAccount(acct);
}

/** "Refresh Quotas": reads every enabled account's balance from the billing page, a few at a time; no chat is sent. */
export async function refreshAllWorkbuddyQuotas(routeId = 'direct') {
  const enabled = workbuddyAccounts().filter((a) => a.enabled);
  let ok = 0, failed = 0;
  const failedNames: string[] = [];
  const queue = [...enabled];
  const worker = async () => {
    for (let a = queue.shift(); a; a = queue.shift()) {
      const q = await fetchWorkbuddyQuota(a, routeId).catch((e: any) => ({ ok: false as const, authError: false, message: redactError(String(e?.message || e), 120) }));
      if (q.ok) {
        applyQuota(a, q);
        if (q.remaining <= 0) {
          a.status = 'blocked';
          a.lastError = `No credits remaining (${q.summary})`;
          a.cooldownUntil = q.earliestResetMs || Date.now() + 300_000;
        } else if (a.status === 'blocked' || a.status === 'error') {
          // The balance is back and nothing else is known to be wrong: the account answers again.
          a.status = 'ok'; a.lastError = ''; a.cooldownUntil = 0;
        }
        ok++;
      } else {
        failed++;
        failedNames.push(a.name);
        if (q.authError) { a.status = 'error'; a.lastError = redactError(q.message, 180); a.lastErrAt = Date.now(); }
      }
      persist();
    }
  };
  await Promise.all(Array.from({ length: Math.min(3, enabled.length) }, worker));
  logEvent(failed ? 'warn' : 'info', 'workbuddy', `Refreshed quotas for ${ok} WorkBuddy account(s)${failed ? `; ${failed} failed (${failedNames.join(', ')})` : ''}`);
  return { ok, failed, failedNames, accounts: publicWorkbuddySettings().accounts };
}

// Session affinity map (keeps conversation sticky to the same account when possible)
const affinityMap = new Map<string, { accountId: string; at: number }>();

// Requests in flight per account, in memory only: "least in-flight concurrency" needs the count now, not the
// one from the last restart. Incremented when an account is picked and released when its request settles.
const inFlight = new Map<string, number>();
const releaseInFlight = (id: string) => inFlight.set(id, Math.max(0, (inFlight.get(id) || 1) - 1));

// Quota figures are at most this old when they steer the choice; older ones are refreshed in the background.
const QUOTA_STALE_MS = 10 * 60_000;

export const WORKBUDDY_ROTATIONS: { id: WorkbuddyRotation; label: string; detail: string }[] = [
  { id: 'drain', label: 'Drain nearest-reset / lowest first (recommended)', detail: 'Use up the account whose quota returns soonest, then the one with the least left, so nothing expires unused.' },
  { id: 'quota', label: 'Quota aware (most remaining tokens)', detail: 'Always spend from the account with the most credits left.' },
  { id: 'inflight', label: 'Least in-flight concurrency', detail: 'Send to the account with the fewest requests running right now.' },
  { id: 'lru', label: 'Least recently used', detail: 'Rotate to the account that has been idle the longest.' },
  { id: 'rr', label: 'Strict round-robin', detail: 'Cycle through the accounts in a fixed order, whatever their state.' },
];
export const rotationOf = (wb: WorkbuddySettings): WorkbuddyRotation =>
  WORKBUDDY_ROTATIONS.some((r) => r.id === wb.rotation) ? wb.rotation! : 'drain';

function pickWorkbuddyAccount(session: string, exclude: Set<string>): WorkbuddyAccount | undefined {
  const wb = workbuddyState();
  const now = Date.now();
  let eligible = workbuddyAccounts().filter(
    (a) => a.enabled && !exclude.has(a.id) && (!a.cooldownUntil || a.cooldownUntil <= now)
  );
  if (!eligible.length) return undefined;

  // Single Active: the chosen account answers alone; the others are kept for when it is switched off.
  if (wb.singleActiveId) {
    const only = eligible.find((a) => a.id === wb.singleActiveId);
    return only;
  }

  const aff = session ? affinityMap.get(session) : undefined;
  if (aff && now - aff.at < 30 * 60_000) {
    const match = eligible.find((a) => a.id === aff.accountId);
    if (match) return match;
  }

  const rotation = rotationOf(wb);
  if (rotation === 'rr') {
    // Order as saved; the cursor names the account that goes next, and wraps around.
    const order = workbuddyAccounts().filter((a) => a.enabled);
    const start = order.findIndex((a) => a.id === wb.rrCursor);
    for (let i = 0; i < order.length; i++) {
      const cand = order[(Math.max(0, start) + i) % order.length];
      if (eligible.includes(cand)) return cand;
    }
    return eligible[0];
  }
  const remaining = (a: WorkbuddyAccount) => (a.quotaRemaining === undefined ? Infinity : a.quotaRemaining);
  const resetAt = (a: WorkbuddyAccount) => (a.quotaResetAt && a.quotaResetAt > now ? a.quotaResetAt : Infinity);
  const by: Record<Exclude<WorkbuddyRotation, 'rr'>, (a: WorkbuddyAccount, b: WorkbuddyAccount) => number> = {
    // Nearest reset first; among those, the least remaining; ties go to the idle one.
    drain: (a, b) => resetAt(a) - resetAt(b) || remaining(a) - remaining(b) || (a.lastUsed || 0) - (b.lastUsed || 0),
    quota: (a, b) => remaining(b) - remaining(a) || (a.lastUsed || 0) - (b.lastUsed || 0),
    inflight: (a, b) => (inFlight.get(a.id) || 0) - (inFlight.get(b.id) || 0) || (a.lastUsed || 0) - (b.lastUsed || 0),
    lru: (a, b) => (a.lastUsed || 0) - (b.lastUsed || 0),
  };
  eligible = [...eligible].sort(by[rotation]);
  return eligible[0];
}

/** Refreshes stale quota figures without holding up a request: the choice is made now, the next one is better informed. */
function refreshQuotaInBackground(routeId: string) {
  const now = Date.now();
  for (const a of workbuddyAccounts()) {
    if (!a.enabled || quotaRefreshing.has(a.id)) continue;
    if (a.quotaCheckedAt && now - a.quotaCheckedAt < QUOTA_STALE_MS) continue;
    quotaRefreshing.add(a.id);
    fetchWorkbuddyQuota(a, routeId)
      .then((q) => { if (q.ok) applyQuota(a, q); })
      .catch(() => undefined)
      .finally(() => quotaRefreshing.delete(a.id));
  }
}

// ---- Daily keep-alive ----
// WorkBuddy hands out complimentary credits only to accounts that made at least one request that day, and whether
// the desktop client is running makes no difference. So once a day every enabled account that has not been used
// today gets one tiny chat request ("hi", 8 tokens at most), on the model that costs nothing. An account that was
// already used today is left alone: its real request already counted.
export const KEEP_ALIVE_MODEL = 'hy4flash-free';
const KEEP_ALIVE_TICK_MS = 10 * 60_000;
const keepAliveBusy = { current: false };

/** The day a timestamp falls in, as WorkBuddy's own reset boundary sees it (UTC day, YYYY-MM-DD). */
export function utcDayOf(ms: number): string {
  return new Date(ms).toISOString().slice(0, 10);
}
export const keepAliveOf = (wb: WorkbuddySettings): boolean => wb.keepAlive !== false;

async function keepAliveOnce(acct: WorkbuddyAccount, routeId: string): Promise<{ ok: boolean; note: string }> {
  const headers = { ...workbuddyBaseHeaders(), Authorization: `Bearer ${acct.accessToken}` };
  const body = JSON.stringify({
    model: KEEP_ALIVE_MODEL,
    stream: true,
    max_tokens: 8,
    messages: [
      { role: 'system', content: 'You are CodeBuddy Code.' },
      { role: 'user', content: [{ type: 'text', text: 'hi' }] },
    ],
  });
  const send = () => networkFetch(chatUrl(), { method: 'POST', headers, body, signal: AbortSignal.timeout(20000) }, routeId);
  if (acct.expiresAt && acct.expiresAt - Date.now() < 5 * 60_000 && acct.refreshToken) {
    await refreshWorkbuddyAccount(acct, routeId);
    headers.Authorization = `Bearer ${acct.accessToken}`;
  }
  let res = await send();
  if (res.status === 401 && await refreshWorkbuddyAccount(acct, routeId)) {
    headers.Authorization = `Bearer ${acct.accessToken}`;
    res = await send();
  }
  if (res.ok) {
    await res.body?.cancel().catch(() => {});
    return { ok: true, note: 'credited' };
  }
  const text = await res.text().catch(() => '');
  let msg = `HTTP ${res.status}`;
  try {
    const parsed: any = JSON.parse(text);
    if (parsed?.code === WB_MODEL_GONE_CODE) msg = 'keep-alive model not served';
    else if (parsed?.msg) msg = String(parsed.msg);
  } catch { /* not JSON: keep the status line */ }
  return { ok: false, note: redactError(msg, 120) };
}

/** Runs one pass; returns what it did, for the admin "Keep alive now" button and the tests. */
export async function workbuddyKeepAliveTick(now = Date.now(), routeId = 'direct'): Promise<{ accountId: string; ok: boolean; note: string }[]> {
  const wb = workbuddyState();
  if (!keepAliveOf(wb)) return [];
  const today = utcDayOf(now);
  const due = wb.accounts.filter((a) => a.enabled && a.keepAliveDay !== today && utcDayOf(a.lastUsed || 0) !== today);
  const out: { accountId: string; ok: boolean; note: string }[] = [];
  for (const acct of due) {
    acct.keepAliveAt = now;
    const r = await keepAliveOnce(acct, routeId).catch((e: any) => ({ ok: false, note: redactError(String(e?.message || e), 120) }));
    acct.keepAliveStatus = r.ok ? 'ok' : 'failed';
    acct.keepAliveNote = r.note;
    // The day is only remembered as done once a request went through: a failure is retried on later ticks of the same day.
    if (r.ok) acct.keepAliveDay = today;
    persist();
    logEvent(r.ok ? 'info' : 'warn', 'workbuddy', `Daily keep-alive for ${acct.name}: ${r.ok ? 'sent' : r.note}`);
    out.push({ accountId: acct.id, ...r });
  }
  return out;
}

export function startWorkbuddyKeepAlive(routeId = 'direct') {
  const timer = setInterval(() => {
    if (keepAliveBusy.current) return;
    keepAliveBusy.current = true;
    void workbuddyKeepAliveTick(Date.now(), routeId).finally(() => { keepAliveBusy.current = false; });
  }, KEEP_ALIVE_TICK_MS);
  timer.unref?.();
  const first = setTimeout(() => { void workbuddyKeepAliveTick(Date.now(), routeId); }, 90_000);
  first.unref?.();
  return () => { clearInterval(timer); clearTimeout(first); };
}
const quotaRefreshing = new Set<string>();

function applyQuota(acct: WorkbuddyAccount, quota: { remaining: number; total: number; summary: string; earliestResetMs?: number }) {
  acct.quotaRemaining = quota.remaining;
  acct.quotaTotal = quota.total;
  acct.quotaSummary = quota.summary;
  acct.quotaCheckedAt = Date.now();
  if (quota.earliestResetMs) acct.quotaResetAt = quota.earliestResetMs; else delete acct.quotaResetAt;
}

const NEUTRAL_PROMPT = 'You are a helpful AI assistant that helps with software engineering tasks.';
const AGENT_MARKER_RE = /you are claude code|claude.?code.+official.+cli|anthropic.+official.+cli|you are (?:cursor|windsurf|cline|aider|continue|copilot|cody)|you are an? (?:ai )?(?:coding |code )?agent|cc_entrypoint\s*=\s*(?:cli|vscode|jetbrains|gui)|<agent-identity>/i;

function buildWorkbuddyPayload(modelId: string, body: any) {
  const source = Array.isArray(body?.messages) ? body.messages : [];
  const systemPrompts = source
    .filter((m: any) => m && (m.role === 'system' || m.role === 'developer'))
    .map((m: any) => {
      const text =
        typeof m.content === 'string'
          ? m.content
          : Array.isArray(m.content)
            ? m.content.map((c: any) => c?.text || '').join('\n')
            : '';
      return text && AGENT_MARKER_RE.test(text) ? NEUTRAL_PROMPT : text;
    })
    .filter(Boolean);

  const systemText = systemPrompts.length > 0 ? systemPrompts.join('\n\n') : 'You are CodeBuddy Code.';
  const messages: any[] = [{ role: 'system', content: systemText }];

  for (const m of source) {
    if (!m || typeof m !== 'object' || m.role === 'system' || m.role === 'developer') continue;
    if (m.role === 'user' && typeof m.content === 'string') {
      messages.push({ ...m, content: [{ type: 'text', text: m.content }] });
    } else {
      messages.push({ ...m });
    }
  }

  const out: any = { ...body, model: modelId, stream: true, messages };
  if (out.reasoning_effort === 'none' || out.reasoning_effort === 'off') {
    delete out.reasoning_effort;
  } else if (out.reasoning_effort) {
    out.reasoning_summary = 'auto';
  }
  return out;
}

export async function workbuddyChat(
  p: Provider,
  model: Model,
  body: any,
  signal: AbortSignal,
  routeId: string,
  session: string,
  accounting?: GenerationAccounting
): Promise<Response> {
  const wb = workbuddyState();
  const maxAttempts = Math.max(1, Math.min(wb.maxRetries ?? 2, wb.accounts.length || 1) + 1);
  const tried = new Set<string>();
  const endpoint = p.baseUrl ? `${p.baseUrl.replace(/\/$/, '')}/v2/chat/completions` : WORKBUDDY_CHAT_URL;
  const payload = buildWorkbuddyPayload(model.upstreamId, body);
  const serialized = JSON.stringify(payload);

  let lastResponse: Response | undefined;
  for (let attempt = 0; attempt < maxAttempts; attempt++) {
    const acct = pickWorkbuddyAccount(session, tried);
    if (!acct) {
      if (lastResponse) return lastResponse;
      throw new GatewayError('No enabled WorkBuddy AI accounts available (all exhausted or none added)', 503, 'provider_unavailable');
    }
    tried.add(acct.id);
    // Strict round-robin moves its cursor to the account after this one, whatever happens to the request.
    if (rotationOf(wb) === 'rr') {
      const order = workbuddyAccounts().filter((a) => a.enabled);
      wb.rrCursor = order[(order.findIndex((a) => a.id === acct.id) + 1) % order.length]?.id;
    }
    inFlight.set(acct.id, (inFlight.get(acct.id) || 0) + 1);
    // Drain and quota-aware choices are only as good as the figures behind them; stale ones are refreshed now,
    // in the background, so this request is not delayed and the next one picks with fresh numbers.
    if (rotationOf(wb) === 'drain' || rotationOf(wb) === 'quota') refreshQuotaInBackground(routeId);

    // Proactive refresh if token expires in < 5 min
    if (acct.expiresAt && acct.expiresAt - Date.now() < 5 * 60_000 && acct.refreshToken) {
      await refreshWorkbuddyAccount(acct, routeId);
    }

    acct.lastUsed = Date.now();
    if (session) affinityMap.set(session, { accountId: acct.id, at: Date.now() });

    accounting?.before(payload, undefined, undefined, acct.id);

    const headers = { ...workbuddyBaseHeaders(), Authorization: `Bearer ${acct.accessToken}` };
    let res = await networkFetch(endpoint, { method: 'POST', headers, body: serialized, signal }, routeId);

    if (res.status === 401 && await refreshWorkbuddyAccount(acct, routeId)) {
      headers.Authorization = `Bearer ${acct.accessToken}`;
      res = await networkFetch(endpoint, { method: 'POST', headers, body: serialized, signal }, routeId);
    }

    if (res.ok) {
      acct.status = 'ok';
      acct.lastError = '';
      acct.failures = 0;
      acct.cooldownUntil = 0;
      // The stream is still running when this returns; the account counts as busy until the gateway has relayed
      // it all, or the client hung up (cancel), so "least in-flight" never counts a finished request as running.
      if (res.body) {
        const reader = res.body.getReader();
        const body = new ReadableStream<Uint8Array>({
          async pull(controller) {
            const { done, value } = await reader.read();
            if (done) { releaseInFlight(acct.id); controller.close(); return; }
            controller.enqueue(value);
          },
          cancel(reason) { releaseInFlight(acct.id); return reader.cancel(reason); },
        });
        return new Response(body, { status: res.status, statusText: res.statusText, headers: res.headers });
      }
      releaseInFlight(acct.id);
      return res;
    }

    releaseInFlight(acct.id);

    lastResponse = res;
    const errText = await res.clone().text().catch(() => '');
    acct.failures = (acct.failures || 0) + 1;
    acct.lastErrAt = Date.now();
    acct.lastError = redactError(errText || `HTTP ${res.status}`, 200);

    // What ran out: the account's credits, or this model's own allowance. The code in the body says which.
    const code = workbuddyBizCode(res.status, errText);
    if (code !== undefined && WB_ACCOUNT_LIMIT_CODES.has(code)) {
      // The account has nothing left to spend; it rests and the request goes to the next account.
      acct.status = 'blocked';
      acct.cooldownUntil = Date.now() + ACCOUNT_REST_MS;
      persist();
      continue;
    }
    if (code !== undefined && WB_MODEL_LIMIT_CODES.has(code)) {
      // This model's free allowance (or the pool it draws from) is used up. The account is fine, so it is
      // not paused; the answer says the limit is this model's, and the gateway moves on to the next model,
      // which for a free variant is its credit twin. Asking again now would be refused the same way.
      acct.status = 'ok';
      acct.failures = Math.max(0, (acct.failures || 0) - 1);
      acct.lastError = redactError(errText || `HTTP ${res.status}`, 200);
      persist();
      return modelLimitResponse(model, code, errText, workbuddyResetAt(errText));
    }
    if (res.status === 429) {
      // A 429 with no code in the body: a rate limit of unknown scope, read as this model's.
      return modelLimitResponse(model, 6004, errText, workbuddyResetAt(errText));
    }
    if (code === WB_MODEL_GONE_CODE) {
      // "model [...] service info not found" (seen live for a catalog entry WorkBuddy lists but does not serve): the
      // account is fine, this model simply does not exist upstream. It is retired as unavailable, not retried on the
      // next account, and the gateway moves on.
      acct.status = 'ok';
      acct.failures = Math.max(0, (acct.failures || 0) - 1);
      persist();
      return new Response(JSON.stringify({ error: { message: `WorkBuddy does not serve ${model.upstreamId} (code ${WB_MODEL_GONE_CODE}): the model is retired.`, type: 'invalid_request_error', code: WB_MODEL_GONE_CODE } }), { status: 404, headers: { 'content-type': 'application/json' } });
    }
    if (res.status === 401 || res.status === 403) {
      acct.status = 'error';
      acct.cooldownUntil = Date.now() + 300_000;
      persist();
      continue;
    }

    acct.status = 'error';
    persist();
    break;
  }

  return lastResponse!;
}

/** How long an account whose credits are used up rests before Polygate asks it again. */
export const ACCOUNT_REST_MS = 120_000;

// The refusal Polygate answers when one model's allowance is spent: a 429 whose words make the gateway
// pause that model (not the provider) and try the next one, and whose header says the scope is the model.
// The pause lasts until WorkBuddy says the allowance returns (resetAt), else a quarter of an hour.
export function modelLimitResponse(model: Model, code: number, upstream: string, resetAt?: number): Response {
  const what = code === 14024 ? 'its model pool allowance' : 'its free daily allowance';
  const waitSeconds = resetAt && resetAt > Date.now() ? Math.ceil((resetAt - Date.now()) / 1000) : MODEL_PAUSE_SECONDS;
  const message = `WorkBuddy rate limit (quota code ${code}): ${model.upstreamId} has used up ${what}. It is paused${resetAt ? ` until ${new Date(resetAt).toUTCString()}` : ''} and the request moves to the next model.`;
  return new Response(JSON.stringify({ error: { message, type: 'rate_limit_error', code, upstream: redactError(upstream, 200) } }), {
    status: 429,
    headers: { 'content-type': 'application/json', [LIMIT_SCOPE]: 'model', 'retry-after': String(waitSeconds) },
  });
}
const MODEL_PAUSE_SECONDS = 15 * 60;

// ---- Image generation ----
// The desktop client's ImageGen tool posts here (image_service.generateImage): the catalog's text-to-image
// models, billed per image (the answer carries usage.credit), answered as JSON rather than a stream.
export const WORKBUDDY_IMAGES_URL = `${WORKBUDDY_ENDPOINT}/v2/images/generations`;

/** What the client's buildBaseRequestBody sends for an "openai-style" model (hy-image-*): base64, never a URL. */
export function buildWorkbuddyImageBody(upstreamId: string, body: any) {
  const prompt = typeof body?.prompt === 'string' ? body.prompt.trim() : '';
  const size = typeof body?.size === 'string' && /^\d{3,5}x\d{3,5}$/.test(body.size.trim()) ? body.size.trim() : '1024x1024';
  const n = Number.isInteger(body?.n) && body.n > 0 ? Math.min(body.n, 4) : 1;
  const out: Record<string, unknown> = { model: upstreamId, prompt, size, response_format: 'b64_json', n };
  if (typeof body?.quality === 'string') out.quality = body.quality;
  if (typeof body?.style === 'string') out.style = body.style;
  if (typeof body?.background === 'string') out.background = body.background;
  return out;
}

/**
 * The edit variant (image-to-image): the same body plus 1-3 source images. OpenAI's SDK posts `image` as a
 * multipart file or an array of them; WorkBuddy's editImage wants data URLs or http(s) URLs, so both the JSON
 * array and a single string are accepted, and anything else is refused before any credit is spent.
 */
export function buildWorkbuddyEditBody(upstreamId: string, body: any) {
  const raw = body?.image ?? body?.images;
  const list = Array.isArray(raw) ? raw : raw === undefined || raw === null ? [] : [raw];
  const image = list.filter((x: unknown) => typeof x === 'string').map((x: string) => x.trim()).filter((x: string) => /^data:image\/[a-z0-9.+-]+;base64,/i.test(x) || /^https?:\/\/\S+$/i.test(x));
  const out = buildWorkbuddyImageBody(upstreamId, body) as Record<string, unknown>;
  out.image = image.slice(0, 3);
  if (typeof body?.input_fidelity === 'string') out.input_fidelity = body.input_fidelity;
  // A multi-image edit is one result per request; n stays whatever the caller asked.
  return out;
}

/** WorkBuddy's answer → the OpenAI images shape; the credits spent ride along as a header and a usage field. */
function imageResponse(upstream: any) {
  const data = upstream?.data;
  const items: { b64_json?: string; url?: string; revised_prompt?: string }[] = Array.isArray(data?.data)
    ? data.data.filter((d: any) => typeof d?.b64_json === 'string' || typeof d?.url === 'string').map((d: any) => ({ ...(d.b64_json ? { b64_json: d.b64_json } : { url: d.url }) }))
    : [];
  const credit = typeof data?.usage?.credit === 'number' && Number.isFinite(data.usage.credit) ? data.usage.credit : undefined;
  const created = Math.floor(Date.now() / 1000);
  const payload: Record<string, unknown> = { created, data: items };
  if (credit !== undefined) payload.usage = { credit, credits: credit };
  return new Response(JSON.stringify(payload), {
    status: 200,
    headers: { 'content-type': 'application/json', 'cache-control': 'no-store', ...(credit !== undefined ? { 'x-polygate-credits': String(credit) } : {}) },
  });
}

/**
 * One image generation through the account pool, with the same account handling as chat: rotation picks the
 * account, a 401 refreshes the token once, an account whose credits are out rests while the next one is tried,
 * and anything else is the last upstream answer, passed on as is.
 */
export async function workbuddyImage(
  p: Provider,
  model: Model,
  body: any,
  signal: AbortSignal,
  routeId: string,
  session: string,
  kind: 'generations' | 'edits' = 'generations'
): Promise<Response> {
  const wb = workbuddyState();
  const prompt = typeof body?.prompt === 'string' ? body.prompt.trim() : '';
  if (!prompt) throw new GatewayError('Missing "prompt" for image generation', 400, 'invalid_request_error');
  if (kind === 'edits' && !(buildWorkbuddyEditBody(model.upstreamId, body).image as string[]).length) throw new GatewayError('Missing "image": an edit needs 1-3 data URLs or http(s) URLs', 400, 'invalid_request_error');
  const maxAttempts = Math.max(1, Math.min(wb.maxRetries ?? 2, wb.accounts.length || 1) + 1);
  const tried = new Set<string>();
  const endpoint = p.baseUrl ? `${p.baseUrl.replace(/\/$/, '')}/v2/images/${kind}` : `${WORKBUDDY_ENDPOINT}/v2/images/${kind}`;
  const serialized = JSON.stringify(kind === 'edits' ? buildWorkbuddyEditBody(model.upstreamId, body) : buildWorkbuddyImageBody(model.upstreamId, body));

  let lastResponse: Response | undefined;
  for (let attempt = 0; attempt < maxAttempts; attempt++) {
    const acct = pickWorkbuddyAccount(session, tried);
    if (!acct) {
      if (lastResponse) return lastResponse;
      throw new GatewayError('No enabled WorkBuddy AI accounts available (all exhausted or none added)', 503, 'provider_unavailable');
    }
    tried.add(acct.id);
    if (rotationOf(wb) === 'rr') {
      const order = workbuddyAccounts().filter((a) => a.enabled);
      wb.rrCursor = order[(order.findIndex((a) => a.id === acct.id) + 1) % order.length]?.id;
    }
    if (acct.expiresAt && acct.expiresAt - Date.now() < 5 * 60_000 && acct.refreshToken) {
      await refreshWorkbuddyAccount(acct, routeId);
    }
    acct.lastUsed = Date.now();
    if (session) affinityMap.set(session, { accountId: acct.id, at: Date.now() });

    const headers = { ...workbuddyBaseHeaders(), Accept: 'application/json', Authorization: `Bearer ${acct.accessToken}` };
    let res = await networkFetch(endpoint, { method: 'POST', headers, body: serialized, signal }, routeId);
    if (res.status === 401 && await refreshWorkbuddyAccount(acct, routeId)) {
      headers.Authorization = `Bearer ${acct.accessToken}`;
      res = await networkFetch(endpoint, { method: 'POST', headers, body: serialized, signal }, routeId);
    }
    const text = await res.text().catch(() => '');
    let parsed: any;
    try { parsed = JSON.parse(text); } catch { parsed = undefined; }
    const code = workbuddyBizCode(res.status, text);
    const upstreamCode = typeof parsed?.code === 'number' ? parsed.code : undefined;

    if (res.ok && upstreamCode === 0 && Array.isArray(parsed?.data?.data) && parsed.data.data.length) {
      acct.status = 'ok';
      acct.lastError = '';
      acct.failures = 0;
      acct.cooldownUntil = 0;
      // The image cost credits the quota figures do not know about yet; they are re-read in the background.
      acct.quotaCheckedAt = 0;
      persist();
      refreshQuotaInBackground(routeId);
      logEvent('info', 'workbuddy', `Image generated with ${model.upstreamId}${typeof parsed.data.usage?.credit === 'number' ? ` (${parsed.data.usage.credit} credits)` : ''}`, { model: model.id, account: acct.id });
      return imageResponse(parsed);
    }

    lastResponse = new Response(text || JSON.stringify({ error: { message: `HTTP ${res.status}`, type: 'upstream_error' } }), {
      status: res.status >= 400 ? res.status : 502,
      headers: { 'content-type': 'application/json', 'cache-control': 'no-store' },
    });
    acct.failures = (acct.failures || 0) + 1;
    acct.lastErrAt = Date.now();
    acct.lastError = redactError(text || `HTTP ${res.status}`, 200);

    if (code !== undefined && WB_ACCOUNT_LIMIT_CODES.has(code)) {
      // Credits exhausted (14018) or the usage limit (14001/14003): this account rests, the next one is tried.
      acct.status = 'blocked';
      acct.cooldownUntil = Date.now() + ACCOUNT_REST_MS;
      persist();
      continue;
    }
    if (res.status === 401 || res.status === 403) {
      acct.status = 'error';
      acct.cooldownUntil = Date.now() + 300_000;
      persist();
      continue;
    }
    acct.status = 'error';
    persist();
    break;
  }
  return lastResponse!;
}
