import net from 'node:net';
import tls from 'node:tls';
import { openTunnel, storedProxies, type Candidate } from './proxy-engine';
import { persist } from './state';
import type { ZaiProxyFilterSettings } from './types';
import { zaiState } from './zai-pool';

const DEAD_TTL_MS = 30 * 60_000;
const ZAI_SIGNUP_HOST = 'chat.z.ai';
const ALIYUN_CAPTCHA_HOST = 'cf.aliyun.com';

export type ZaiProxyVerifyJob = {
  running: boolean;
  total: number;
  done: number;
  verified: number;
  failed: number;
  startedAt: number;
  finishedAt: number;
  error: string;
};

const verifiedZaiUrls = new Set<string>();
const zaiLatencies = new Map<string, number>();
let verifyJob: ZaiProxyVerifyJob = {
  running: false,
  total: 0,
  done: 0,
  verified: 0,
  failed: 0,
  startedAt: 0,
  finishedAt: 0,
  error: '',
};
let stopRequested = false;

export function proxyFilterState(): ZaiProxyFilterSettings {
  const z = zaiState();
  if (!z.proxyFilter) {
    z.proxyFilter = {
      zaiVerify: true,
      usedProxies: [],
      badProxies: [],
      deadCache: {},
      countries: {},
      sourceYield: {},
      autoRecheckMinutes: 30,
      preset: 'balanced',
    };
  }
  z.proxyFilter.usedProxies ??= [];
  z.proxyFilter.badProxies ??= [];
  z.proxyFilter.deadCache ??= {};
  z.proxyFilter.countries ??= {};
  z.proxyFilter.sourceYield ??= {};
  return z.proxyFilter;
}

function tlsProbeHost(candidate: Candidate, host: string, path: string, timeoutMs: number): Promise<{ ok: boolean; status: number; ms: number }> {
  const t0 = Date.now();
  return new Promise(resolve => {
    let settled = false;
    let sock: net.Socket | undefined;
    const finish = (ok: boolean, status = 0) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      sock?.destroy();
      resolve({ ok, status, ms: Date.now() - t0 });
    };
    const timer = setTimeout(() => finish(false, 0), timeoutMs);
    openTunnel(candidate, host, 443, timeoutMs)
      .then(raw => {
        sock = raw;
        const conn = tls.connect({ socket: raw, servername: host });
        sock = conn;
        conn.on('error', () => finish(false, 0));
        conn.once('secureConnect', () => {
          conn.write(`GET ${path} HTTP/1.1\r\nHost: ${host}\r\nUser-Agent: Mozilla/5.0\r\nAccept: */*\r\nConnection: close\r\n\r\n`);
        });
        let head = '';
        conn.setEncoding('utf8');
        conn.on('data', (chunk: string) => {
          head += chunk;
          const nl = head.indexOf('\r\n');
          if (nl > 0) {
            const code = Number(/^HTTP\/1\.[01]\s+(\d{3})/.exec(head.slice(0, nl))?.[1] || 0);
            finish(code > 0 && code < 500 && code !== 403 && code !== 405, code);
          } else if (head.length > 2048) {
            finish(true, 200);
          }
        });
        conn.once('close', () => finish(false, 0));
      })
      .catch(() => finish(false, 0));
  });
}

export async function checkZaiSignupProxy(
  candidate: Candidate,
  opts: { timeoutMs?: number; includeCaptchaHost?: boolean } = {}
): Promise<{ ok: boolean; ms: number; status: number }> {
  const timeoutMs = Math.max(2_000, opts.timeoutMs ?? 8_000);
  const zai = await tlsProbeHost(candidate, ZAI_SIGNUP_HOST, '/api/v1/auths/', timeoutMs);
  if (!zai.ok) return zai;
  if (opts.includeCaptchaHost) {
    const ali = await tlsProbeHost(candidate, ALIYUN_CAPTCHA_HOST, '/nvc/nvcPrepare.jsonp', timeoutMs);
    if (!ali.ok) return { ok: false, ms: zai.ms + ali.ms, status: ali.status };
  }
  return zai;
}

export async function lookupProxyCountries(hosts: string[]): Promise<Record<string, string>> {
  const pf = proxyFilterState();
  const countries = pf.countries!;
  const missing = [...new Set(hosts.map(h => h.trim()).filter(h => h && !countries[h]))];
  for (let i = 0; i < missing.length; i += 100) {
    const batch = missing.slice(i, i + 100);
    try {
      const r = await fetch('http://ip-api.com/batch?fields=query,countryCode,status', {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify(batch),
        signal: AbortSignal.timeout(8_000),
      });
      if (r.ok) {
        const rows: any = await r.json().catch(() => []);
        if (Array.isArray(rows)) {
          for (const row of rows) {
            if (row?.status === 'success' && row.query && row.countryCode) {
              countries[String(row.query)] = String(row.countryCode).toUpperCase();
            }
          }
        }
      } else {
        await r.body?.cancel().catch(() => {});
      }
    } catch {
      break;
    }
  }
  persist();
  return countries;
}

export async function verifyPoolForZaiSignup(
  opts: { concurrency?: number; timeoutMs?: number; limit?: number; includeCaptchaHost?: boolean } = {}
): Promise<ZaiProxyVerifyJob> {
  if (verifyJob.running) return { ...verifyJob };
  stopRequested = false;
  const pf = proxyFilterState();
  const now = Date.now();
  const badSet = new Set(pf.badProxies || []);
  const deadCache = pf.deadCache || {};
  const list = storedProxies()
    .filter(p => !badSet.has(p.url) && (!deadCache[p.url] || deadCache[p.url] <= now))
    .slice(0, Math.max(1, opts.limit ?? 300));

  verifyJob = {
    running: true,
    total: list.length,
    done: 0,
    verified: 0,
    failed: 0,
    startedAt: now,
    finishedAt: 0,
    error: '',
  };

  let idx = 0;
  const concurrency = Math.max(1, Math.min(opts.concurrency ?? 16, Math.max(1, list.length)));
  try {
    await Promise.all(
      Array.from({ length: concurrency }, async () => {
        while (idx < list.length && !stopRequested) {
          const item = list[idx++];
          const r = await checkZaiSignupProxy(item, {
            timeoutMs: opts.timeoutMs ?? 8_000,
            includeCaptchaHost: opts.includeCaptchaHost ?? pf.preset === 'thorough',
          });
          verifyJob.done++;
          if (r.ok) {
            verifiedZaiUrls.add(item.url);
            zaiLatencies.set(item.url, r.ms);
            verifyJob.verified++;
          } else {
            verifiedZaiUrls.delete(item.url);
            deadCache[item.url] = Date.now() + DEAD_TTL_MS;
            verifyJob.failed++;
          }
        }
      })
    );
    if (verifyJob.verified > 0) {
      const okHosts = list.filter(p => verifiedZaiUrls.has(p.url)).map(p => p.host);
      await lookupProxyCountries(okHosts).catch(() => {});
    }
    persist();
  } catch (e: any) {
    verifyJob.error = String(e?.message || e);
  } finally {
    verifyJob.running = false;
    verifyJob.finishedAt = Date.now();
  }
  return { ...verifyJob };
}

export function stopZaiProxyVerify(): void {
  stopRequested = true;
}

export function markZaiProxyOutcome(rawUrl: string, outcome: 'used' | 'bad' | 'dead'): void {
  const url = String(rawUrl || '').trim();
  if (!url) return;
  const pf = proxyFilterState();
  if (outcome === 'used') {
    pf.usedProxies ??= [];
    if (!pf.usedProxies.includes(url)) pf.usedProxies.push(url);
  } else if (outcome === 'bad') {
    pf.badProxies ??= [];
    if (!pf.badProxies.includes(url)) pf.badProxies.push(url);
    verifiedZaiUrls.delete(url);
  } else if (outcome === 'dead') {
    pf.deadCache ??= {};
    pf.deadCache[url] = Date.now() + DEAD_TTL_MS;
    verifiedZaiUrls.delete(url);
  }
  if (pf.usedProxies && pf.usedProxies.length > 5000) pf.usedProxies = pf.usedProxies.slice(-5000);
  if (pf.badProxies && pf.badProxies.length > 5000) pf.badProxies = pf.badProxies.slice(-5000);
  persist();
}

export function clearZaiProxyLists(which: 'used' | 'bad' | 'dead' | 'all' = 'all'): void {
  const pf = proxyFilterState();
  if (which === 'used' || which === 'all') pf.usedProxies = [];
  if (which === 'bad' || which === 'all') pf.badProxies = [];
  if (which === 'dead' || which === 'all') pf.deadCache = {};
  persist();
}

export function recordSourceYield(sourceId: string, fetched: number, verified: number): void {
  const pf = proxyFilterState();
  pf.sourceYield ??= {};
  pf.sourceYield[sourceId] = { fetched, verified, lastAt: Date.now() };
  persist();
}

let signupCursor = 0;

export function pickZaiSignupProxy(opts: { types?: string; countryFilter?: string; excludeUsed?: boolean; skip?: Set<string> } = {}): string | null {
  const pf = proxyFilterState();
  const now = Date.now();
  const used = new Set(opts.excludeUsed === false ? [] : pf.usedProxies || []);
  const bad = new Set(pf.badProxies || []);
  const dead = pf.deadCache || {};
  const countries = pf.countries || {};
  const countryAllow = String(opts.countryFilter || '')
    .split(/[\s,;]+/)
    .map(s => s.trim().toUpperCase())
    .filter(Boolean);
  const type = (opts.types || 'all').toLowerCase();

  const candidates = storedProxies().filter(p => {
    if (bad.has(p.url) || used.has(p.url) || (dead[p.url] || 0) > now) return false;
    if (opts.skip?.has(p.url) || opts.skip?.has(p.proxy)) return false;
    if (type !== 'all') {
      if (type === 'socks' && !p.proto.startsWith('socks')) return false;
      else if (type !== 'socks' && p.proto !== type) return false;
    }
    if (countryAllow.length > 0) {
      const cc = countries[p.host];
      if (!cc || !countryAllow.includes(cc)) return false;
    }
    return true;
  });

  if (!candidates.length) return null;
  const preferred = candidates.filter(c => verifiedZaiUrls.has(c.url));
  const pool = preferred.length ? preferred : candidates;
  pool.sort((a, b) => (zaiLatencies.get(a.url) ?? a.latencyMs ?? 1e9) - (zaiLatencies.get(b.url) ?? b.latencyMs ?? 1e9));
  const picked = pool[signupCursor++ % pool.length];
  return picked.proxy;
}

export function zaiProxyStatus() {
  const pf = proxyFilterState();
  const now = Date.now();
  const activeDead = Object.values(pf.deadCache || {}).filter(ts => ts > now).length;
  return {
    config: pf,
    verifyJob: { ...verifyJob },
    verifiedCount: verifiedZaiUrls.size,
    usedCount: (pf.usedProxies || []).length,
    badCount: (pf.badProxies || []).length,
    deadCount: activeDead,
    countryCount: Object.keys(pf.countries || {}).length,
  };
}
