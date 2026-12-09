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
} from './deepai-pool';
import { fetchList, openTunnel, type Candidate, type Proto } from './proxy-engine';
import { DEEPAI_PROXY_SOURCES } from './proxy-sources';
import { GatewayError } from './queue';
import { persist, redactError, settings, stateDir, writeFileAtomic } from './state';
import type { DeepaiAccount, Route } from './types';

export const DEEPAI_CLEAN_ROUTE_ID = 'deepai-proxy-pool';
export const DEEPAI_CLEAN_PROXIES_FILE = path.join(stateDir, 'proxies', 'deepai_clean_proxies.json');

const DEEPAI_CHECKIN_PATH = '/deepai_code/theos';
const MAX_SAVED_CLEAN = 500;
const DEFAULT_TARGET_CLEAN = 25;
const DEFAULT_MAX_CANDIDATES = 3500;
const DEFAULT_CONCURRENCY = 180;
const DEFAULT_PROBE_TIMEOUT_MS = 6000;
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
  nonProxyErrors: number;
  dirty: number;
  message: string;
  error?: string;
  startedAt: number;
  finishedAt: number;
  routeAttached: boolean;
  cleanCount: number;
  proxies: { url: string; proto: Proto; latencyMs: number; checkedAt: number }[];
};

const IDLE_JOB: Omit<DeepaiRoutingJob, 'routeAttached' | 'cleanCount' | 'proxies'> = {
  running: false,
  phase: 'idle',
  sourcesTotal: DEEPAI_PROXY_SOURCES.length,
  sourcesDone: 0,
  candidatesTotal: 0,
  tested: 0,
  clean: 0,
  nonProxyErrors: 0,
  dirty: 0,
  message: '',
  startedAt: 0,
  finishedAt: 0,
};

const proxyHealth = new Map<string, { fails: number; cooldownUntil: number }>();
let stopFlag = false;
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
  };
}

function loadCleanProxies(): DeepaiCleanProxy[] {
  try {
    if (!existsSync(DEEPAI_CLEAN_PROXIES_FILE)) return [];
    const parsed = JSON.parse(readFileSync(DEEPAI_CLEAN_PROXIES_FILE, 'utf8'));
    if (!Array.isArray(parsed)) return [];
    return parsed
      .filter(isValidStoredCleanProxy)
      .map(normalizeStoredProxy)
      .sort((a, b) => a.latencyMs - b.latencyMs)
      .slice(0, MAX_SAVED_CLEAN);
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
  return {
    ...jobState,
    routeAttached: isDeepaiRouteAttached(),
    cleanCount: storedClean.length,
    proxies: storedClean.slice(0, 50).map(p => ({
      url: p.url,
      proto: p.proto,
      latencyMs: p.latencyMs,
      checkedAt: p.checkedAt,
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

function pickScanAccount(): DeepaiAccount | undefined {
  const enabled = deepaiAccounts().filter(a => a.enabled && !!a.apiKey.trim());
  if (!enabled.length) return undefined;
  return enabled.find(a => a.status === 'ok')
    || enabled.find(a => a.status !== 'blocked')
    || enabled[0];
}

export type DeepaiFixRoutingOptions = {
  targetClean?: number;
  maxCandidates?: number;
  concurrency?: number;
  timeoutMs?: number;
  candidates?: Candidate[];
  targetUrl?: string;
  sources?: ['http' | 'https' | 'socks5', string][];
};

export function startDeepaiFixRouting(opts: DeepaiFixRoutingOptions = {}): DeepaiRoutingJob {
  if (jobState.running) return deepaiFixRoutingStatus();
  const account = pickScanAccount();
  if (!account) {
    throw new GatewayError('Add or enable at least one DeepAI account before running Fix Routing.', 400);
  }

  const sources = opts.sources || DEEPAI_PROXY_SOURCES;
  const targetClean = Math.max(1, opts.targetClean ?? DEFAULT_TARGET_CLEAN);
  const maxCandidates = Math.max(1, opts.maxCandidates ?? DEFAULT_MAX_CANDIDATES);
  const concurrency = Math.max(1, opts.concurrency ?? DEFAULT_CONCURRENCY);
  const timeoutMs = Math.max(200, opts.timeoutMs ?? DEFAULT_PROBE_TIMEOUT_MS);

  stopFlag = false;
  jobState = {
    running: true,
    phase: opts.candidates ? 'check' : 'download',
    sourcesTotal: opts.candidates ? 0 : sources.length,
    sourcesDone: 0,
    candidatesTotal: opts.candidates ? opts.candidates.length : 0,
    tested: 0,
    clean: 0,
    nonProxyErrors: 0,
    dirty: 0,
    message: opts.candidates
      ? `Testing ${opts.candidates.length} candidate proxies against DeepAI…`
      : `Downloading ${sources.length} curated DeepAI proxy lists…`,
    startedAt: Date.now(),
    finishedAt: 0,
  };

  activePromise = (async () => {
    try {
      let candidates: Candidate[];
      if (opts.candidates) {
        candidates = opts.candidates.slice(0, maxCandidates);
      } else {
        const downloaded = new Map<string, Candidate>();
        let nextSrc = 0;
        await Promise.all(
          Array.from({ length: Math.min(DOWNLOAD_CONCURRENCY, sources.length) }, async () => {
            while (nextSrc < sources.length && !stopFlag) {
              const [hint, url] = sources[nextSrc++];
              const res = await fetchList(url, hint).catch(() => ({ found: [] as Candidate[] }));
              for (const c of res.found) {
                if (!downloaded.has(c.url)) downloaded.set(c.url, c);
              }
              jobState.sourcesDone++;
              jobState.message = `Downloaded ${jobState.sourcesDone} of ${sources.length} sources (${downloaded.size.toLocaleString()} unique proxies)…`;
            }
          }),
        );

        const priorClean: Candidate[] = [];
        for (const p of storedClean) {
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
        }
        const remaining = shuffle([...downloaded.values()]);
        candidates = [...priorClean, ...remaining].slice(0, maxCandidates);
      }

      if (stopFlag) {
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
        if (!found.length) return;
        const merged = new Map<string, DeepaiCleanProxy>();
        for (const p of storedClean) merged.set(p.url, p);
        for (const p of found) merged.set(p.url, p);
        storedClean = [...merged.values()]
          .sort((a, b) => a.latencyMs - b.latencyMs)
          .slice(0, MAX_SAVED_CLEAN);
        saveCleanProxies();
        syncDeepaiCleanRoute(attach);
      };

      await Promise.all(
        Array.from({ length: Math.min(concurrency, candidates.length) }, async () => {
          while (cursor < candidates.length && !stopFlag && found.length < targetClean) {
            const c = candidates[cursor++];
            const result = await probeDeepaiProxy(c, account, {
              targetUrl: opts.targetUrl,
              timeoutMs,
            });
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
            if (found.length < targetClean && !stopFlag) {
              jobState.message = `Checked ${jobState.tested.toLocaleString()} / ${candidates.length.toLocaleString()} · ${found.length} clean (${jobState.nonProxyErrors} non-proxy)…`;
            }
          }
        }),
      );

      if (found.length > 0) {
        // Replace stale entries if we gathered fresh results, keeping verified order by latency.
        storedClean = [...found].sort((a, b) => a.latencyMs - b.latencyMs).slice(0, MAX_SAVED_CLEAN);
        saveCleanProxies();
        syncDeepaiCleanRoute(true);
      }

      jobState.running = false;
      jobState.phase = stopFlag ? 'stopped' : 'done';
      jobState.finishedAt = Date.now();
      if (found.length > 0) {
        jobState.message = `${stopFlag ? 'Stopped. ' : ''}Found ${found.length} clean DeepAI ${found.length === 1 ? 'proxy' : 'proxies'} (${jobState.tested.toLocaleString()} checked) and attached DeepAI Clean Proxies.`;
      } else {
        jobState.message = `${stopFlag ? 'Stopped. ' : ''}No clean DeepAI proxy responded from ${jobState.tested.toLocaleString()} checked candidates.`;
      }
      return deepaiFixRoutingStatus();
    } catch (e: any) {
      jobState.running = false;
      jobState.phase = 'error';
      jobState.finishedAt = Date.now();
      jobState.error = redactError(String(e?.message || e), 240);
      jobState.message = jobState.error;
      return deepaiFixRoutingStatus();
    } finally {
      activePromise = undefined;
    }
  })();

  return deepaiFixRoutingStatus();
}

export function stopDeepaiFixRouting(): void {
  stopFlag = true;
}

export function waitForDeepaiFixRouting(): Promise<DeepaiRoutingJob> {
  return activePromise || Promise.resolve(deepaiFixRoutingStatus());
}

export function clearDeepaiCleanProxies(): DeepaiRoutingJob {
  stopFlag = true;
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
  stopFlag = true;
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
