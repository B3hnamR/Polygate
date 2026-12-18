import type net from 'node:net';
import tls from 'node:tls';
import { existsSync, mkdirSync, readFileSync, rmSync } from 'node:fs';
import path from 'node:path';
import {
  buildDeepaiHeaders,
  deepaiAccounts,
  deepaiOrigin,
  deepaiProvider,
  looksLikeHtmlBody,
} from './pool';
import { fetchList, openTunnel, storedProxies, type Candidate, type Proto } from '../../proxy-engine';
import { DEEPAI_PROXY_SOURCES } from '../../proxy-sources';
import { GatewayError } from '../../queue';
import { persist, redactError, settings, providerData, writeFileAtomic } from '../../state';
import type { DeepaiAccount, Route } from '../../types';

export const DEEPAI_CLEAN_ROUTE_ID = 'deepai-proxy-pool';
export const DEEPAI_CLEAN_PROXIES_FILE = path.join(providerData('deepai'), 'proxies', 'deepai_clean_proxies.json');

const DEEPAI_CHECKIN_PATH = '/deepai_code/theos';
const MAX_SAVED_CLEAN = 500;
const DEFAULT_TARGET_CLEAN = 25;
const DEFAULT_MAX_CANDIDATES = 10000;
const DEFAULT_CONCURRENCY = 300;
const DEFAULT_PROBE_TIMEOUT_MS = 3500;
const DEFAULT_CHAT_VERIFY_LIMIT = 10;
const DEFAULT_CHAT_TIMEOUT_MS = 25_000;
const DOWNLOAD_CONCURRENCY = 6;
const VALID_PROTOS = new Set<Proto>(['http', 'socks4', 'socks4a', 'socks5']);
const COOLDOWN_STEPS_MS = [2 * 60_000, 5 * 60_000, 15 * 60_000];

export type DeepaiCleanProxy = {
  url: string;
  proxy: string;
  proto: Proto;
  host: string;
  port: number;
  latencyMs: number;
  latency_ms: number;
  checkedAt: number;
  source?: string;
  chatOk?: boolean;
  chatLatencyMs?: number;
  chatModel?: string;
  chatCheckedAt?: number;
  chatError?: string;
};

export type DeepaiProxyOutcome = 'clean' | 'non_proxy_error' | 'dirty';

export type DeepaiRoutingJob = {
  running: boolean;
  phase: 'idle' | 'download' | 'check' | 'done' | 'stopped' | 'error';
  sourcesTotal: number;
  sourcesDone: number;
  candidatesTotal: number;
  tested: number;
  clean: number;
  chatVerified: number;
  nonProxyErrors: number;
  dirty: number;
  message: string;
  error?: string;
  startedAt: number;
  finishedAt: number;
  routeAttached: boolean;
  cleanCount: number;
  proxies: {
    url: string;
    proto: Proto;
    latencyMs: number;
    checkedAt: number;
    chatOk?: boolean;
    chatLatencyMs?: number;
    chatModel?: string;
    chatCheckedAt?: number;
    chatError?: string;
  }[];
};

const IDLE_JOB: Omit<DeepaiRoutingJob, 'routeAttached' | 'cleanCount' | 'proxies'> = {
  running: false,
  phase: 'idle',
  sourcesTotal: DEEPAI_PROXY_SOURCES.length,
  sourcesDone: 0,
  candidatesTotal: 0,
  tested: 0,
  clean: 0,
  chatVerified: 0,
  nonProxyErrors: 0,
  dirty: 0,
  message: '',
  startedAt: 0,
  finishedAt: 0,
};

const proxyHealth = new Map<string, { fails: number; cooldownUntil: number }>();
type RunToken = { stopped: boolean };
let activeRun: RunToken | undefined;
let clearGen = 0;
let activePromise: Promise<DeepaiRoutingJob> | undefined;
let jobState = { ...IDLE_JOB };

function isValidStoredCleanProxy(raw: any): raw is DeepaiCleanProxy {
  if (!raw || typeof raw !== 'object') return false;
  if (typeof raw.url !== 'string' || typeof raw.proxy !== 'string') return false;
  if (!VALID_PROTOS.has(raw.proto)) return false;
  if (typeof raw.host !== 'string' || !(Number(raw.port) > 0)) return false;
  const lat = Number(raw.latencyMs ?? raw.latency_ms);
  return Number.isFinite(lat) && lat >= 0;
}

function sortCleanProxies(list: DeepaiCleanProxy[]): DeepaiCleanProxy[] {
  return [...list]
    .sort((a, b) => {
      const aChat = a.chatOk === true ? 0 : 1;
      const bChat = b.chatOk === true ? 0 : 1;
      if (aChat !== bChat) return aChat - bChat;
      const aLat = a.chatOk && a.chatLatencyMs ? a.chatLatencyMs : a.latencyMs;
      const bLat = b.chatOk && b.chatLatencyMs ? b.chatLatencyMs : b.latencyMs;
      return aLat - bLat;
    })
    .slice(0, MAX_SAVED_CLEAN);
}

function normalizeStoredProxy(raw: any): DeepaiCleanProxy {
  const lat = Math.max(1, Math.round(Number(raw.latencyMs ?? raw.latency_ms ?? 1)));
  return {
    url: raw.url,
    proxy: raw.proxy,
    proto: raw.proto,
    host: raw.host,
    port: Number(raw.port),
    latencyMs: lat,
    latency_ms: lat,
    checkedAt: Number(raw.checkedAt) || Date.now(),
    ...(typeof raw.source === 'string' && raw.source ? { source: raw.source } : {}),
    ...(typeof raw.chatOk === 'boolean' ? { chatOk: raw.chatOk } : {}),
    ...(Number(raw.chatLatencyMs) > 0 ? { chatLatencyMs: Math.round(Number(raw.chatLatencyMs)) } : {}),
    ...(typeof raw.chatModel === 'string' && raw.chatModel ? { chatModel: raw.chatModel } : {}),
    ...(Number(raw.chatCheckedAt) > 0 ? { chatCheckedAt: Number(raw.chatCheckedAt) } : {}),
    ...(typeof raw.chatError === 'string' && raw.chatError ? { chatError: raw.chatError } : {}),
  };
}

function loadCleanProxies(): DeepaiCleanProxy[] {
  try {
    if (!existsSync(DEEPAI_CLEAN_PROXIES_FILE)) return [];
    const parsed = JSON.parse(readFileSync(DEEPAI_CLEAN_PROXIES_FILE, 'utf8'));
    if (!Array.isArray(parsed)) return [];
    return sortCleanProxies(parsed.filter(isValidStoredCleanProxy).map(normalizeStoredProxy));
  } catch {
    return [];
  }
}

let storedClean: DeepaiCleanProxy[] = loadCleanProxies();

function saveCleanProxies() {
  try {
    mkdirSync(path.dirname(DEEPAI_CLEAN_PROXIES_FILE), { recursive: true });
    writeFileAtomic(DEEPAI_CLEAN_PROXIES_FILE, JSON.stringify(storedClean, null, 2));
  } catch {
    /* file write failure should not crash routing scans */
  }
}

export function deepaiCleanProxies(): DeepaiCleanProxy[] {
  return storedClean;
}

export function isCleanRouteNonProxyError(status: number, body: string, contentType = ''): boolean {
  return (status === 400 || status === 404 || status === 429) && !looksLikeHtmlBody(body, contentType);
}

export function classifyDeepaiCleanRouteResponse(
  status: number,
  body: string,
  contentType = '',
): { outcome: DeepaiProxyOutcome; reason?: string; json?: any } {
  if (isCleanRouteNonProxyError(status, body, contentType)) {
    return { outcome: 'non_proxy_error', reason: `HTTP ${status}` };
  }
  if (status < 200 || status >= 300) {
    return {
      outcome: 'dirty',
      reason: looksLikeHtmlBody(body, contentType) ? `WAF/HTML HTTP ${status}` : `HTTP ${status}`,
    };
  }
  if (!body.trim() || looksLikeHtmlBody(body, contentType)) {
    return { outcome: 'dirty', reason: 'empty_or_html' };
  }
  let json: any;
  try {
    json = JSON.parse(body);
  } catch {
    return { outcome: 'dirty', reason: 'invalid_json' };
  }
  if (!json || typeof json !== 'object' || Array.isArray(json)) {
    return { outcome: 'dirty', reason: 'invalid_json' };
  }
  const code = String(json?.error?.code || json?.code || '').trim().toLowerCase();
  if (code === 'check_in_refused') {
    return { outcome: 'dirty', reason: 'check_in_refused' };
  }
  if (json.ok === true || json.enabled !== undefined || (json.check_in && typeof json.check_in === 'object')) {
    return { outcome: 'clean', json };
  }
  return { outcome: 'dirty', reason: 'unexpected_payload' };
}

function decodeChunkedBody(raw: Buffer): string {
  const out: Buffer[] = [];
  let offset = 0;
  while (offset < raw.length) {
    const crlf = raw.indexOf('\r\n', offset);
    if (crlf < 0) break;
    const sizeLine = raw.subarray(offset, crlf).toString('latin1').split(';')[0].trim();
    const size = parseInt(sizeLine, 16);
    if (!Number.isFinite(size) || size < 0) return raw.toString('utf8');
    offset = crlf + 2;
    if (size === 0) break;
    const end = Math.min(offset + size, raw.length);
    out.push(raw.subarray(offset, end));
    offset = end + 2;
  }
  return Buffer.concat(out).toString('utf8');
}

export function parseRawHttpResponse(raw: Buffer): { status: number; contentType: string; body: string } {
  const sep = raw.indexOf('\r\n\r\n');
  if (sep < 0) return { status: 0, contentType: '', body: '' };
  const headText = raw.subarray(0, sep).toString('latin1');
  const statusMatch = /^HTTP\/1\.[01]\s+(\d{3})/i.exec(headText);
  const status = statusMatch ? Number(statusMatch[1]) : 0;
  let contentType = '';
  let chunked = false;
  for (const line of headText.split('\r\n').slice(1)) {
    const colon = line.indexOf(':');
    if (colon <= 0) continue;
    const key = line.slice(0, colon).trim().toLowerCase();
    const val = line.slice(colon + 1).trim();
    if (key === 'content-type') contentType = val;
    else if (key === 'transfer-encoding' && val.toLowerCase().includes('chunked')) chunked = true;
  }
  const bodyBuf = raw.subarray(sep + 4);
  const body = chunked ? decodeChunkedBody(bodyBuf) : bodyBuf.toString('utf8');
  return { status, contentType, body };
}

export async function probeDeepaiProxy(
  candidate: Candidate,
  account: DeepaiAccount,
  opts: { targetUrl?: string; timeoutMs?: number } = {},
): Promise<{ outcome: DeepaiProxyOutcome; latencyMs: number; status?: number; reason?: string }> {
  const timeoutMs = opts.timeoutMs ?? DEFAULT_PROBE_TIMEOUT_MS;
  const targetUrl = opts.targetUrl || `${deepaiOrigin()}${DEEPAI_CHECKIN_PATH}`;
  const u = new URL(targetUrl);
  const secure = u.protocol === 'https:';
  const port = Number(u.port) || (secure ? 443 : 80);
  const t0 = Date.now();
  let socket: net.Socket | undefined;
  let aborted = false;
  const timer = setTimeout(() => {
    aborted = true;
    socket?.destroy();
  }, timeoutMs);

  try {
    const raw = await openTunnel(candidate, u.hostname, port, timeoutMs);
    socket = raw;
    raw.on('error', () => {});
    if (aborted) return { outcome: 'dirty', latencyMs: Date.now() - t0, reason: 'timeout' };

    const conn: net.Socket = secure ? tls.connect({ socket: raw, servername: u.hostname }) : raw;
    socket = conn;
    conn.on('error', () => {});
    if (secure) {
      await new Promise<void>((resolve, reject) => {
        conn.once('secureConnect', () => resolve());
        conn.once('error', reject);
        conn.once('close', () => reject(new Error('TLS closed before handshake')));
      });
    }
    if (aborted) return { outcome: 'dirty', latencyMs: Date.now() - t0, reason: 'timeout' };

    const headers = buildDeepaiHeaders(account, {
      includeCheckIn: true,
      extra: { accept: 'application/json' },
    });
    delete headers['content-type'];
    const headerLines = [
      `GET ${u.pathname}${u.search} HTTP/1.1`,
      `Host: ${u.host}`,
      ...Object.entries(headers).map(([k, v]) => `${k}: ${v}`),
      'Connection: close',
      '',
      '',
    ].join('\r\n');
    conn.write(headerLines);

    const responseBuf = await new Promise<Buffer>(resolve => {
      const chunks: Buffer[] = [];
      let total = 0;
      let finished = false;
      const done = () => {
        if (finished) return;
        finished = true;
        resolve(Buffer.concat(chunks));
      };
      conn.on('data', (chunk: Buffer) => {
        if (finished) return;
        chunks.push(chunk);
        total += chunk.length;
        if (total >= 65536) {
          conn.destroy();
          done();
        }
      });
      conn.once('end', done);
      conn.once('close', done);
      conn.once('error', done);
    });

    const latencyMs = Math.max(1, Date.now() - t0);
    if (aborted || !responseBuf.length) {
      return { outcome: 'dirty', latencyMs, reason: aborted ? 'timeout' : 'empty_response' };
    }
    const { status, contentType, body } = parseRawHttpResponse(responseBuf);
    if (!status) {
      return { outcome: 'dirty', latencyMs, reason: 'invalid_http' };
    }
    const verdict = classifyDeepaiCleanRouteResponse(status, body, contentType);
    return {
      outcome: verdict.outcome,
      latencyMs,
      status,
      ...(verdict.reason ? { reason: verdict.reason } : {}),
    };
  } catch (e: any) {
    return {
      outcome: 'dirty',
      latencyMs: Math.max(1, Date.now() - t0),
      reason: redactError(String(e?.message || e), 120),
    };
  } finally {
    clearTimeout(timer);
    socket?.destroy();
  }
}

export function isDeepaiRouteAttached(): boolean {
  const p = deepaiProvider();
  return !!p?.routes?.ids?.includes(DEEPAI_CLEAN_ROUTE_ID) && !(p.routes.paused || []).includes(DEEPAI_CLEAN_ROUTE_ID);
}

export function syncDeepaiCleanRoute(attachToProvider = false): boolean {
  let route = settings.routes.find(r => r.id === DEEPAI_CLEAN_ROUTE_ID);
  const count = storedClean.length;
  const poolUrls = storedClean.map(p => p.url);
  const nextStatus = count
    ? `${count} clean DeepAI ${count === 1 ? 'proxy' : 'proxies'}`
    : 'No clean DeepAI proxy yet';

  if (!route) {
    if (!count && !attachToProvider) return false;
    route = {
      id: DEEPAI_CLEAN_ROUTE_ID,
      name: 'DeepAI Clean Proxies',
      kind: 'proxy',
      url: '',
      enabled: count > 0,
      managed: true,
      only: 'deepai',
      models: [],
      poolUrls,
      poolCount: count,
      ...(storedClean[0] ? { latency: storedClean[0].latencyMs } : {}),
      status: nextStatus,
    };
    settings.routes.push(route);
  } else {
    route.name = 'DeepAI Clean Proxies';
    route.kind = 'proxy';
    route.managed = true;
    route.only = 'deepai';
    route.poolUrls = poolUrls;
    route.poolCount = count;
    route.enabled = count > 0;
    route.status = nextStatus;
    if (storedClean[0]) route.latency = storedClean[0].latencyMs;
    else delete route.latency;
    if (count > 0) route.cooldownUntil = 0;
  }

  if (attachToProvider && count > 0) {
    const p = deepaiProvider();
    if (p) {
      const existingIds = (p.routes?.ids || []).filter(id => id !== DEEPAI_CLEAN_ROUTE_ID);
      const paused = (p.routes?.paused || []).filter(id => id !== DEEPAI_CLEAN_ROUTE_ID);
      p.routes = {
        ...(p.routes || {}),
        ids: [DEEPAI_CLEAN_ROUTE_ID, ...existingIds],
        ...(paused.length ? { paused } : {}),
      };
      if (!paused.length && p.routes.paused) delete p.routes.paused;
    }
  }

  persist();
  return isDeepaiRouteAttached();
}

export function deepaiCleanSummary(now = Date.now()): { count: number; healthy: number; fastestMs?: number } {
  let healthy = 0;
  for (const p of storedClean) {
    const h = proxyHealth.get(p.url);
    if (!h || h.cooldownUntil <= now) healthy++;
  }
  return {
    count: storedClean.length,
    healthy,
    ...(storedClean[0] ? { fastestMs: storedClean[0].latencyMs } : {}),
  };
}

export function pickDeepaiCleanProxy(skip: ReadonlySet<string>, now = Date.now()): DeepaiCleanProxy | undefined {
  const candidates = storedClean.filter(p => !skip.has(p.url));
  if (!candidates.length) return undefined;
  const fresh = candidates.find(p => {
    const h = proxyHealth.get(p.url);
    return !h || h.cooldownUntil <= now;
  });
  if (fresh) return fresh;
  return [...candidates].sort(
    (a, b) => (proxyHealth.get(a.url)?.cooldownUntil || 0) - (proxyHealth.get(b.url)?.cooldownUntil || 0),
  )[0];
}

export function reportDeepaiCleanProxy(url: string, outcome: DeepaiProxyOutcome, latencyMs?: number, now = Date.now()) {
  if (outcome === 'non_proxy_error') {
    const h = proxyHealth.get(url);
    if (h) proxyHealth.set(url, { fails: 0, cooldownUntil: 0 });
    return;
  }
  if (outcome === 'clean') {
    proxyHealth.delete(url);
    if (typeof latencyMs === 'number' && Number.isFinite(latencyMs) && latencyMs > 0) {
      const entry = storedClean.find(p => p.url === url);
      if (entry) {
        const nextMs = Math.max(1, Math.round(latencyMs));
        entry.latencyMs = nextMs;
        entry.latency_ms = nextMs;
        entry.checkedAt = now;
      }
    }
    return;
  }
  const prev = proxyHealth.get(url);
  const fails = (prev?.fails || 0) + 1;
  const waitMs = COOLDOWN_STEPS_MS[Math.min(fails - 1, COOLDOWN_STEPS_MS.length - 1)];
  proxyHealth.set(url, { fails, cooldownUntil: now + waitMs });
}

export function deepaiFixRoutingStatus(): DeepaiRoutingJob {
  const chatVerified = storedClean.filter(p => p.chatOk === true).length;
  return {
    ...jobState,
    chatVerified: jobState.running ? jobState.chatVerified : chatVerified,
    routeAttached: isDeepaiRouteAttached(),
    cleanCount: storedClean.length,
    proxies: storedClean.slice(0, 50).map(p => ({
      url: p.url,
      proto: p.proto,
      latencyMs: p.latencyMs,
      checkedAt: p.checkedAt,
      ...(typeof p.chatOk === 'boolean' ? { chatOk: p.chatOk } : {}),
      ...(p.chatLatencyMs !== undefined ? { chatLatencyMs: p.chatLatencyMs } : {}),
      ...(p.chatModel ? { chatModel: p.chatModel } : {}),
      ...(p.chatCheckedAt ? { chatCheckedAt: p.chatCheckedAt } : {}),
      ...(p.chatError ? { chatError: p.chatError } : {}),
    })),
  };
}

function shuffle<T>(list: T[]): T[] {
  const copy = [...list];
  for (let i = copy.length - 1; i > 0; i--) {
    const j = Math.floor(Math.random() * (i + 1));
    [copy[i], copy[j]] = [copy[j], copy[i]];
  }
  return copy;
}

function pickScanAccounts(): DeepaiAccount[] {
  const enabled = deepaiAccounts().filter(a => a.enabled && !!a.apiKey.trim());
  const ok = enabled.filter(a => a.status === 'ok');
  const other = enabled.filter(a => a.status !== 'ok' && a.status !== 'blocked');
  const blocked = enabled.filter(a => a.status === 'blocked');
  return [...ok, ...other, ...blocked];
}

function pickScanAccount(): DeepaiAccount | undefined {
  return pickScanAccounts()[0];
}

export type DeepaiFixRoutingOptions = {
  targetClean?: number;
  maxCandidates?: number;
  concurrency?: number;
  timeoutMs?: number;
  candidates?: Candidate[];
  targetUrl?: string;
  sources?: ['http' | 'https' | 'socks5', string][];
  chatModel?: string;
  skipChatTest?: boolean;
  fromPool?: boolean;
};

export type DeepaiProxyChatResult = {
  ok: boolean;
  status: number;
  latencyMs: number;
  model: string;
  proxy: string;
  reply?: string;
  error?: string;
  isProxyFailure?: boolean;
};

export async function probeDeepaiProxyChat(
  proxyUrl: string,
  account: DeepaiAccount,
  opts: { model?: string; targetOrigin?: string; timeoutMs?: number } = {},
): Promise<DeepaiProxyChatResult> {
  const model = (opts.model || 'glm-5.3-flash').trim() || 'glm-5.3-flash';
  const origin = (opts.targetOrigin || deepaiOrigin()).replace(/\/+$/, '');
  const timeoutMs = Math.max(500, opts.timeoutMs ?? DEFAULT_CHAT_TIMEOUT_MS);
  const t0 = Date.now();
  try {
    const { usableProxy } = await import('../../transport');
    const headers = buildDeepaiHeaders(account, {
      extra: { accept: 'application/json' },
    });
    const res = await fetch(`${origin}/deepai_code/chat/completions`, {
      method: 'POST',
      headers,
      body: JSON.stringify({
        model,
        messages: [
          { role: 'system', content: 'Be brief.' },
          { role: 'user', content: 'Reply with OK.' },
        ],
        max_tokens: 24,
        stream: false,
      }),
      redirect: 'manual',
      signal: AbortSignal.timeout(timeoutMs),
      proxy: await usableProxy(proxyUrl),
    } as any);
    const latencyMs = Math.max(1, Date.now() - t0);
    const ct = res.headers.get('content-type') || '';
    const text = await res.text().catch(() => '');
    if (res.status >= 300 && res.status < 400) {
      return { ok: false, status: res.status, latencyMs, model, proxy: proxyUrl, error: `Redirected (HTTP ${res.status})` };
    }
    if (looksLikeHtmlBody(text, ct)) {
      return { ok: false, status: res.status, latencyMs, model, proxy: proxyUrl, error: `WAF / HTML response (HTTP ${res.status})`, isProxyFailure: true };
    }
    let parsed: any = null;
    try { parsed = JSON.parse(text); } catch { /* ignore */ }
    if (res.ok && parsed && Array.isArray(parsed.choices) && parsed.choices.length > 0) {
      const msg = parsed.choices[0]?.message || {};
      const reply = String(msg.content || msg.reasoning_content || '').trim();
      return { ok: true, status: res.status, latencyMs, model, proxy: proxyUrl, ...(reply ? { reply } : {}) };
    }
    const errMsg = String(parsed?.error?.message || parsed?.detail || parsed?.message || text || `HTTP ${res.status}`).replace(/\s+/g, ' ').trim().slice(0, 180);
    const proxyFail = res.status >= 502 && !parsed?.error?.message;
    return { ok: false, status: res.status, latencyMs, model, proxy: proxyUrl, error: errMsg, ...(proxyFail ? { isProxyFailure: true } : {}) };
  } catch (e: any) {
    return {
      ok: false,
      status: 0,
      latencyMs: Math.max(1, Date.now() - t0),
      model,
      proxy: proxyUrl,
      error: redactError(String(e?.message || e), 160),
      isProxyFailure: true,
    };
  }
}

export function startDeepaiFixRouting(opts: DeepaiFixRoutingOptions = {}): DeepaiRoutingJob {
  if (jobState.running || activePromise) return deepaiFixRoutingStatus();
  const account = pickScanAccount();
  if (!account) {
    throw new GatewayError('Add or enable at least one DeepAI account before running Fix Routing.', 400);
  }

  let poolCandidates: Candidate[] = [];
  if (opts.fromPool && !opts.candidates) {
    const seen = new Set<string>();
    const addCandidate = (p: { url: string; proxy: string; proto: Proto; host: string; port: number }) => {
      if (seen.has(p.url)) return;
      seen.add(p.url);
      poolCandidates.push({ url: p.url, proxy: p.proxy, proto: p.proto, host: p.host, port: p.port });
    };
    for (const p of storedClean) addCandidate(p);
    for (const p of storedProxies()) addCandidate(p);
    if (!poolCandidates.length) {
      throw new GatewayError('No alive proxies in the shared pool yet. Run "Find alive proxies" first.', 400);
    }
  }

  const sources = opts.sources || DEEPAI_PROXY_SOURCES;
  const targetClean = Math.max(1, opts.targetClean ?? DEFAULT_TARGET_CLEAN);
  const maxCandidates = Math.max(1, opts.maxCandidates ?? DEFAULT_MAX_CANDIDATES);
  const concurrency = Math.max(1, opts.concurrency ?? DEFAULT_CONCURRENCY);
  const timeoutMs = Math.max(200, opts.timeoutMs ?? DEFAULT_PROBE_TIMEOUT_MS);

  const token: RunToken = { stopped: false };
  activeRun = token;
  const scanGen = clearGen;
  const initialCandidates = opts.candidates ? opts.candidates.length : opts.fromPool ? poolCandidates.length : 0;
  jobState = {
    running: true,
    phase: opts.candidates || opts.fromPool ? 'check' : 'download',
    sourcesTotal: opts.candidates || opts.fromPool ? 0 : sources.length,
    sourcesDone: 0,
    candidatesTotal: initialCandidates,
    tested: 0,
    clean: 0,
    chatVerified: 0,
    nonProxyErrors: 0,
    dirty: 0,
    message: opts.candidates
      ? `Testing ${opts.candidates.length} candidate proxies against DeepAI…`
      : opts.fromPool
        ? `Checking ${poolCandidates.length.toLocaleString()} alive pool ${poolCandidates.length === 1 ? 'proxy' : 'proxies'} against DeepAI…`
        : `Downloading ${sources.length} curated DeepAI proxy lists…`,
    startedAt: Date.now(),
    finishedAt: 0,
  };

  let settled = false;
  let runPromise: Promise<DeepaiRoutingJob> | undefined;
  runPromise = (async () => {
    const isCurrent = () => scanGen === clearGen && activeRun === token;
    try {
      let candidates: Candidate[];
      if (opts.candidates) {
        candidates = opts.candidates.slice(0, maxCandidates);
      } else if (opts.fromPool) {
        candidates = poolCandidates;
      } else {
        const downloaded = new Map<string, Candidate>();
        let nextSrc = 0;
        await Promise.all(
          Array.from({ length: Math.min(DOWNLOAD_CONCURRENCY, sources.length) }, async () => {
            while (nextSrc < sources.length && !token.stopped && isCurrent()) {
              const [hint, url] = sources[nextSrc++];
              const res = await fetchList(url, hint).catch(() => ({ found: [] as Candidate[] }));
              for (const c of res.found) {
                if (!downloaded.has(c.url)) downloaded.set(c.url, c);
              }
              if (isCurrent()) {
                jobState.sourcesDone++;
                jobState.message = `Downloaded ${jobState.sourcesDone} of ${sources.length} sources (${downloaded.size.toLocaleString()} unique proxies)…`;
              }
            }
          }),
        );

        const priorClean: Candidate[] = [];
        const seenPrior = new Set<string>();
        const pushPrior = (p: { url: string; proxy: string; proto: Proto; host: string; port: number }) => {
          if (seenPrior.has(p.url)) return;
          seenPrior.add(p.url);
          if (downloaded.has(p.url)) {
            priorClean.push(downloaded.get(p.url)!);
            downloaded.delete(p.url);
          } else {
            priorClean.push({
              url: p.url,
              proxy: p.proxy,
              proto: p.proto,
              host: p.host,
              port: p.port,
            });
          }
        };
        for (const p of storedClean) pushPrior(p);
        for (const p of storedProxies()) pushPrior(p);
        const remaining = shuffle([...downloaded.values()]);
        candidates = [...priorClean, ...remaining].slice(0, maxCandidates);
      }

      if (!isCurrent()) {
        return deepaiFixRoutingStatus();
      }

      if (token.stopped) {
        jobState.running = false;
        jobState.phase = 'stopped';
        jobState.finishedAt = Date.now();
        jobState.message = 'Stopped before proxy verification started.';
        return deepaiFixRoutingStatus();
      }

      if (!candidates.length) {
        jobState.running = false;
        jobState.phase = 'error';
        jobState.finishedAt = Date.now();
        jobState.error = 'No proxy addresses could be downloaded from the configured sources.';
        jobState.message = jobState.error;
        return deepaiFixRoutingStatus();
      }

      jobState.phase = 'check';
      jobState.candidatesTotal = candidates.length;
      jobState.message = `Checking ${candidates.length.toLocaleString()} proxies for clean DeepAI check-in (target ${targetClean})…`;

      const found: DeepaiCleanProxy[] = [];
      const foundUrls = new Set<string>();
      let cursor = 0;

      const persistCurrentFound = (attach: boolean) => {
        if (!found.length || !isCurrent()) return;
        const merged = new Map<string, DeepaiCleanProxy>();
        for (const p of storedClean) merged.set(p.url, p);
        for (const p of found) merged.set(p.url, p);
        storedClean = sortCleanProxies([...merged.values()]);
        saveCleanProxies();
        syncDeepaiCleanRoute(attach);
      };

      await Promise.all(
        Array.from({ length: Math.min(concurrency, candidates.length) }, async () => {
          while (cursor < candidates.length && !token.stopped && isCurrent() && found.length < targetClean) {
            const c = candidates[cursor++];
            const result = await probeDeepaiProxy(c, account, {
              targetUrl: opts.targetUrl,
              timeoutMs,
            });
            if (!isCurrent()) return;
            jobState.tested++;
            if (result.outcome === 'clean') {
              if (!foundUrls.has(c.url)) {
                foundUrls.add(c.url);
                const now = Date.now();
                found.push({
                  url: c.url,
                  proxy: c.proxy,
                  proto: c.proto,
                  host: c.host,
                  port: c.port,
                  latencyMs: result.latencyMs,
                  latency_ms: result.latencyMs,
                  checkedAt: now,
                });
                proxyHealth.delete(c.url);
                jobState.clean = found.length;
                if (found.length === 1 || found.length % 5 === 0) {
                  persistCurrentFound(true);
                }
              }
            } else if (result.outcome === 'non_proxy_error') {
              jobState.nonProxyErrors++;
            } else {
              jobState.dirty++;
            }
            if (found.length < targetClean && !token.stopped) {
              jobState.message = `Checked ${jobState.tested.toLocaleString()} / ${candidates.length.toLocaleString()} · ${found.length} clean (${jobState.nonProxyErrors} non-proxy)…`;
            }
          }
        }),
      );

      if (!isCurrent()) {
        return deepaiFixRoutingStatus();
      }

      const proxyFailedUrls = new Set<string>();
      let chatPassed = 0;
      if (found.length > 0 && !opts.skipChatTest && !token.stopped && isCurrent()) {
        const toTest = sortCleanProxies(found).slice(0, DEFAULT_CHAT_VERIFY_LIMIT);
        const chatOrigin = opts.targetUrl ? new URL(opts.targetUrl).origin : undefined;
        const stage2Accounts = pickScanAccounts();
        jobState.message = `Verifying real chat completion through ${toTest.length} clean DeepAI ${toTest.length === 1 ? 'proxy' : 'proxies'}…`;
        let chatCursor = 0;
        await Promise.all(
          Array.from({ length: Math.min(Math.max(1, stage2Accounts.length), 3, toTest.length) }, async (_v, workerIdx) => {
            const workerAcct = stage2Accounts[workerIdx] || account;
            while (chatCursor < toTest.length && !token.stopped && isCurrent()) {
              const entry = toTest[chatCursor++];
              const r = await probeDeepaiProxyChat(entry.proxy, workerAcct, {
                model: opts.chatModel || 'glm-5.3-flash',
                targetOrigin: chatOrigin,
              });
              if (!isCurrent()) return;
              entry.chatOk = r.ok;
              entry.chatLatencyMs = r.latencyMs;
              entry.chatModel = r.model;
              entry.chatCheckedAt = Date.now();
              if (r.ok) {
                delete entry.chatError;
                proxyHealth.delete(entry.url);
                chatPassed++;
              } else {
                entry.chatError = r.error || `HTTP ${r.status || 0}`;
                if (r.isProxyFailure) {
                  proxyFailedUrls.add(entry.url);
                  reportDeepaiCleanProxy(entry.url, 'dirty');
                }
              }
              jobState.chatVerified = chatPassed;
            }
          }),
        );
      }

      const savedList = chatPassed > 0 && proxyFailedUrls.size > 0
        ? found.filter(p => !proxyFailedUrls.has(p.url))
        : found;
      if (!isCurrent()) {
        return deepaiFixRoutingStatus();
      }
      if (savedList.length > 0) {
        if (token.stopped || opts.candidates) {
          const merged = new Map<string, DeepaiCleanProxy>();
          for (const p of storedClean) merged.set(p.url, p);
          for (const p of savedList) merged.set(p.url, p);
          storedClean = sortCleanProxies([...merged.values()]);
        } else {
          storedClean = sortCleanProxies(savedList);
        }
        saveCleanProxies();
        syncDeepaiCleanRoute(true);
      }

      jobState.running = false;
      jobState.phase = token.stopped ? 'stopped' : 'done';
      jobState.clean = storedClean.length;
      jobState.finishedAt = Date.now();
      const verifiedCount = storedClean.filter(p => p.chatOk === true).length;
      if (savedList.length > 0) {
        jobState.message = `${token.stopped ? 'Stopped. ' : ''}Found ${savedList.length} clean DeepAI ${savedList.length === 1 ? 'proxy' : 'proxies'}${verifiedCount > 0 ? ` (${verifiedCount} chat-verified)` : ''} (${jobState.tested.toLocaleString()} checked) and attached DeepAI Clean Proxies.`;
      } else {
        jobState.message = `${token.stopped ? 'Stopped. ' : ''}No clean DeepAI proxy responded from ${jobState.tested.toLocaleString()} checked candidates.`;
      }
      return deepaiFixRoutingStatus();
    } catch (e: any) {
      if (isCurrent()) {
        jobState.running = false;
        jobState.phase = 'error';
        jobState.finishedAt = Date.now();
        jobState.error = redactError(String(e?.message || e), 240);
        jobState.message = jobState.error;
      }
      return deepaiFixRoutingStatus();
    } finally {
      settled = true;
      if (activeRun === token) activeRun = undefined;
      if (activePromise === runPromise) activePromise = undefined;
    }
  })();
  if (!settled) activePromise = runPromise;

  return deepaiFixRoutingStatus();
}

export function stopDeepaiFixRouting(): void {
  if (activeRun) activeRun.stopped = true;
}

export function waitForDeepaiFixRouting(): Promise<DeepaiRoutingJob> {
  return activePromise || Promise.resolve(deepaiFixRoutingStatus());
}

export async function retestDeepaiCleanProxies(opts: { model?: string; pruneDead?: boolean; targetOrigin?: string } = {}): Promise<DeepaiRoutingJob> {
  if (jobState.running || activePromise) {
    throw new GatewayError('A DeepAI proxy scan is currently running. Wait for it to finish or stop it first.', 409);
  }
  const accounts = pickScanAccounts();
  const account = accounts[0];
  if (!account) {
    throw new GatewayError('Add or enable at least one DeepAI account before re-testing DeepAI proxies.', 400);
  }
  if (!storedClean.length) {
    throw new GatewayError('No saved DeepAI proxies to re-test. Run Fix Routing first.', 400);
  }
  const token: RunToken = { stopped: false };
  activeRun = token;
  const scanGen = clearGen;
  jobState = { ...jobState, running: true, phase: 'check', error: undefined, message: `Re-testing ${storedClean.length} DeepAI proxies…` };
  let settled = false;
  let runPromise: Promise<DeepaiRoutingJob> | undefined;
  runPromise = (async () => {
    const isCurrent = () => scanGen === clearGen && activeRun === token;
    try {
      const snapshot = [...storedClean];
      const pruneDead = opts.pruneDead !== false;
      const outcomes: (DeepaiCleanProxy | null | undefined)[] = new Array(snapshot.length);
      let cursor = 0;
      let passed = 0;
      await Promise.all(
        Array.from({ length: Math.min(Math.max(1, accounts.length), 3, snapshot.length) }, async (_v, workerIdx) => {
          const workerAcct = accounts[workerIdx] || account;
          while (cursor < snapshot.length && !token.stopped && isCurrent()) {
            const idx = cursor++;
            const entry = snapshot[idx];
            const r = await probeDeepaiProxyChat(entry.proxy, workerAcct, {
              model: opts.model || 'glm-5.3-flash',
              targetOrigin: opts.targetOrigin,
            });
            if (!isCurrent()) return;
            entry.chatOk = r.ok;
            entry.chatLatencyMs = r.latencyMs;
            entry.chatModel = r.model;
            entry.chatCheckedAt = Date.now();
            if (r.ok) {
              delete entry.chatError;
              proxyHealth.delete(entry.url);
              passed++;
              outcomes[idx] = entry;
            } else {
              entry.chatError = r.error || `HTTP ${r.status || 0}`;
              if (r.isProxyFailure) reportDeepaiCleanProxy(entry.url, 'dirty');
              outcomes[idx] = !pruneDead || !r.isProxyFailure ? entry : null;
            }
          }
        }),
      );
      if (!isCurrent()) {
        return deepaiFixRoutingStatus();
      }
      const keep: DeepaiCleanProxy[] = [];
      let testedCount = 0;
      let prunedCount = 0;
      for (let i = 0; i < snapshot.length; i++) {
        const out = outcomes[i];
        if (out === undefined) {
          keep.push(snapshot[i]);
        } else {
          testedCount++;
          if (out === null) prunedCount++;
          else keep.push(out);
        }
      }
      storedClean = sortCleanProxies(keep);
      saveCleanProxies();
      syncDeepaiCleanRoute(storedClean.length > 0);
      const stopped = token.stopped;
      jobState = {
        ...jobState,
        running: false,
        phase: stopped ? 'stopped' : 'done',
        clean: storedClean.length,
        chatVerified: storedClean.filter(p => p.chatOk === true).length,
        finishedAt: Date.now(),
        message: stopped
          ? `Stopped re-test after ${testedCount} of ${snapshot.length} DeepAI ${snapshot.length === 1 ? 'proxy' : 'proxies'} (${passed} answered ${opts.model || 'glm-5.3-flash'}${prunedCount ? `, ${prunedCount} dead removed` : ''}).`
          : `Re-tested ${snapshot.length} DeepAI ${snapshot.length === 1 ? 'proxy' : 'proxies'}: ${passed} answered ${opts.model || 'glm-5.3-flash'}${snapshot.length > storedClean.length ? ` (${snapshot.length - storedClean.length} dead removed)` : ''}.`,
      };
      return deepaiFixRoutingStatus();
    } catch (e: any) {
      if (isCurrent()) {
        jobState = {
          ...jobState,
          running: false,
          phase: 'error',
          finishedAt: Date.now(),
          error: redactError(String(e?.message || e), 240),
          message: redactError(String(e?.message || e), 240),
        };
      }
      throw e;
    } finally {
      settled = true;
      if (activeRun === token) activeRun = undefined;
      if (activePromise === runPromise) activePromise = undefined;
    }
  })();
  if (!settled) activePromise = runPromise;
  return runPromise;
}

export async function testDeepaiProxyModel(opts: { model?: string; proxyUrl?: string; targetOrigin?: string } = {}): Promise<DeepaiProxyChatResult> {
  const account = pickScanAccount();
  if (!account) {
    throw new GatewayError('Add or enable at least one DeepAI account before testing a model through DeepAI proxies.', 400);
  }
  const explicit = (opts.proxyUrl || '').trim();
  const candidates: string[] = [];
  if (explicit) {
    candidates.push(explicit);
  } else {
    const tried = new Set<string>();
    for (let i = 0; i < 3; i++) {
      const p = pickDeepaiCleanProxy(tried);
      if (!p) break;
      tried.add(p.url);
      candidates.push(p.proxy);
    }
  }
  if (!candidates.length) {
    throw new GatewayError('No saved DeepAI clean proxies found. Run Fix Routing first.', 400);
  }

  let last!: DeepaiProxyChatResult;
  for (const proxyUrl of candidates) {
    const res = await probeDeepaiProxyChat(proxyUrl, account, {
      model: opts.model || 'deepseek-v4.1-flash',
      targetOrigin: opts.targetOrigin,
    });
    const entry = storedClean.find(p => p.url === proxyUrl || p.proxy === proxyUrl);
    if (entry) {
      entry.chatOk = res.ok;
      entry.chatLatencyMs = res.latencyMs;
      entry.chatModel = res.model;
      entry.chatCheckedAt = Date.now();
      if (res.ok) delete entry.chatError;
      else entry.chatError = res.error || `HTTP ${res.status || 0}`;
    }
    if (res.ok) {
      reportDeepaiCleanProxy(entry?.url || proxyUrl, 'clean', res.latencyMs);
      storedClean = sortCleanProxies(storedClean);
      saveCleanProxies();
      syncDeepaiCleanRoute(false);
      return res;
    }
    if (res.isProxyFailure) reportDeepaiCleanProxy(entry?.url || proxyUrl, 'dirty');
    last = res;
  }
  storedClean = sortCleanProxies(storedClean);
  saveCleanProxies();
  return last;
}

export function removeDeepaiCleanProxy(rawUrl: string): DeepaiRoutingJob {
  const target = rawUrl.trim();
  storedClean = storedClean.filter(p => p.url !== target && p.proxy !== target);
  proxyHealth.delete(target);
  saveCleanProxies();
  syncDeepaiCleanRoute(false);
  if (!storedClean.length) {
    return clearDeepaiCleanProxies();
  }
  jobState = {
    ...jobState,
    clean: storedClean.length,
    chatVerified: storedClean.filter(p => p.chatOk === true).length,
    message: `Removed ${target}. ${storedClean.length} clean DeepAI ${storedClean.length === 1 ? 'proxy' : 'proxies'} remaining.`,
  };
  return deepaiFixRoutingStatus();
}

export function clearDeepaiCleanProxies(): DeepaiRoutingJob {
  if (activeRun) activeRun.stopped = true;
  activeRun = undefined;
  activePromise = undefined;
  clearGen++;
  storedClean = [];
  proxyHealth.clear();
  try {
    if (existsSync(DEEPAI_CLEAN_PROXIES_FILE)) rmSync(DEEPAI_CLEAN_PROXIES_FILE, { force: true });
  } catch { /* ignore */ }
  const route = settings.routes.find(r => r.id === DEEPAI_CLEAN_ROUTE_ID);
  if (route) {
    route.enabled = false;
    route.poolUrls = [];
    route.poolCount = 0;
    delete route.latency;
    route.status = 'No clean DeepAI proxy yet';
  }
  const p = deepaiProvider();
  if (p?.routes?.ids?.includes(DEEPAI_CLEAN_ROUTE_ID)) {
    const nextIds = p.routes.ids.filter(id => id !== DEEPAI_CLEAN_ROUTE_ID);
    const nextPaused = (p.routes.paused || []).filter(id => id !== DEEPAI_CLEAN_ROUTE_ID);
    if (nextIds.length) {
      p.routes = { ...p.routes, ids: nextIds, ...(nextPaused.length ? { paused: nextPaused } : {}) };
      if (!nextPaused.length && p.routes.paused) delete p.routes.paused;
    } else {
      delete p.routes;
    }
  }
  jobState = {
    ...IDLE_JOB,
    message: 'Cleared DeepAI clean proxy routing and restored default routing.',
  };
  persist();
  return deepaiFixRoutingStatus();
}

export function __resetDeepaiProxiesForTest(opts: { clearFile?: boolean } = {}) {
  if (activeRun) activeRun.stopped = true;
  activeRun = undefined;
  storedClean = [];
  proxyHealth.clear();
  jobState = { ...IDLE_JOB };
  activePromise = undefined;
  if (opts.clearFile) {
    try {
      if (existsSync(DEEPAI_CLEAN_PROXIES_FILE)) rmSync(DEEPAI_CLEAN_PROXIES_FILE, { force: true });
    } catch { /* ignore */ }
  }
}
