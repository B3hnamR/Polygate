import { spawn, type ChildProcess } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { storedProxies, type Candidate } from '../../proxy-engine';
import { persist, redactError, providerData } from '../../state';
import type { ZaiProxyFilterSettings } from '../../types';
import { zaiState } from './pool';
import { findGeneratorDir, resolvePythonExe } from './doctor';
import { GatewayError } from '../../queue';

export type ZaiProxyVerifyJob = {
  running: boolean; total: number; done: number; verified: number; failed: number;
  startedAt: number; finishedAt: number; error: string;
};

const dataDir = () => join(providerData('zai'), 'zai-generator');
let verifyProcess: ChildProcess | undefined;
let stopRequested = false;
let verifyJob: ZaiProxyVerifyJob = { running: false, total: 0, done: 0, verified: 0, failed: 0, startedAt: 0, finishedAt: 0, error: '' };

export function proxyFilterState(): ZaiProxyFilterSettings {
  const z = zaiState();
  z.proxyFilter ||= { zaiVerify: true, usedProxies: [], badProxies: [], deadCache: {}, countries: {}, sourceYield: {}, autoRecheckMinutes: 30, preset: 'balanced' };
  return z.proxyFilter;
}

// Use AutoZCoder's shipped probes, country cache, scoring, process locks, and
// single-use reservation instead of maintaining a second scanner in TypeScript.
async function poolScript<T>(code: string, args: unknown[] = [], opts: { input?: string; timeout?: number; verify?: boolean; signal?: AbortSignal } = {}): Promise<T> {
  opts.signal?.throwIfAborted();
  const dir = findGeneratorDir();
  const python = await resolvePythonExe();
  if (!dir || !python) throw new GatewayError('Prepare the generator Python environment before using Z.ai proxies', 400);
  mkdirSync(dataDir(), { recursive: true });
  return new Promise<T>((resolve, reject) => {
    const env = { ...process.env, PYTHONUNBUFFERED: '1', PYTHONIOENCODING: 'utf-8', ZAI_OUTPUT_DIR: dataDir() };
    const child = spawn(python, ['-B', '-u', '-c', `import json, sys, proxy_pool as p\n${code}\nprint('POLYGATE_RESULT '+json.dumps(result),flush=True)`, ...args.map(String)], { cwd: dir, env, windowsHide: true, stdio: ['pipe', 'pipe', 'pipe'] });
    const abort = () => { child.kill(); reject(opts.signal?.reason || new Error('Proxy selection stopped')); };
    opts.signal?.addEventListener('abort', abort, { once: true });
    if (opts.signal?.aborted) abort();
    if (opts.verify) { verifyProcess = child; if (stopRequested) child.kill(); }
    let stdout = '', stderr = '', buffer = '';
    child.stdout.on('data', chunk => {
      stdout = (stdout + chunk).slice(-2_000_000);
      buffer += chunk;
      const lines = buffer.split(/\r?\n/); buffer = lines.pop() || '';
      if (opts.verify) for (const line of lines) {
        if (!line.startsWith('@event ')) continue;
        try {
          const ev = JSON.parse(line.slice(7));
          if (typeof ev.total === 'number') verifyJob.total = ev.total;
          if (typeof ev.probed === 'number') verifyJob.done = ev.probed;
          if (typeof ev.alive === 'number') verifyJob.verified = ev.alive;
          verifyJob.failed = Math.max(0, verifyJob.done - verifyJob.verified);
        } catch { /* ignore malformed progress */ }
      }
    });
    child.stderr.on('data', chunk => { stderr = (stderr + chunk).slice(-4000); });
    child.stdin.on('error', () => {});
    child.stdin.end(opts.input || '');
    const timer = setTimeout(() => { child.kill(); reject(new GatewayError('Z.ai proxy operation timed out', 504)); }, opts.timeout || 120_000);
    child.once('error', err => { clearTimeout(timer); reject(err); });
    child.once('close', code => {
      clearTimeout(timer);
      opts.signal?.removeEventListener('abort', abort);
      if (opts.verify) verifyProcess = undefined;
      if (code !== 0) return reject(new GatewayError(redactError(stderr || 'Z.ai proxy operation stopped', 600), 502));
      const result = stdout.split(/\r?\n/).reverse().find(line => line.startsWith('POLYGATE_RESULT '));
      try { resolve(JSON.parse(result?.slice(16) || 'null')); } catch { reject(new Error('Invalid proxy result')); }
    });
  });
}

function readJson(name: string, fallback: any) {
  try { return JSON.parse(readFileSync(join(dataDir(), name), 'utf8')); } catch { return fallback; }
}
function ledger(name: string): string[] {
  try { return readFileSync(join(dataDir(), name), 'utf8').split(/\r?\n/).filter(Boolean).map(line => line.split('\t')[0]); } catch { return []; }
}

export async function checkZaiSignupProxy(candidate: Candidate, opts: { timeoutMs?: number; includeCaptchaHost?: boolean } = {}): Promise<{ ok: boolean; ms: number; status: number }> {
  const result = await poolScript<{ latency: number | null }>('latency,reason=p.probe_detailed(sys.argv[1],float(sys.argv[2]))\nresult={"latency":latency}', [candidate.proxy, (opts.timeoutMs || 8000) / 1000]);
  return { ok: result.latency !== null, ms: (result.latency || 0) * 1000, status: result.latency !== null ? 200 : 0 };
}

export async function lookupProxyCountries(hosts: string[]): Promise<Record<string, string>> {
  const countries = await poolScript<Record<string, string>>('cache=p.load_country_cache()\ncache.update(p.geo.lookup_many(json.loads(sys.argv[1]),budget_s=120))\np.save_country_cache(cache)\nresult=cache', [JSON.stringify(hosts)], { timeout: 150_000 });
  proxyFilterState().countries = countries;
  persist();
  return countries;
}

export async function verifyPoolForZaiSignup(opts: { concurrency?: number; timeoutMs?: number; limit?: number; includeCaptchaHost?: boolean; action?: 'all' | 'verify' | 'recheck' | 'countries' } = {}): Promise<ZaiProxyVerifyJob> {
  if (verifyJob.running) return { ...verifyJob };
  stopRequested = false;
  verifyJob = { running: true, total: 0, done: 0, verified: 0, failed: 0, startedAt: Date.now(), finishedAt: 0, error: '' };
  try {
    const action = opts.action || 'verify';
    await poolScript(`p.import_proxies(sys.stdin.read())\nif sys.argv[1]=='all': p.cmd_fetch()\nif sys.argv[1] in ('verify','all'): p.cmd_verify(preset=sys.argv[2],limit=int(sys.argv[3]) or None,timeout=float(sys.argv[4]) or None,concurrency=int(sys.argv[5]) or None)\nif sys.argv[1]=='recheck': p.cmd_recheck(preset=sys.argv[2])\nif sys.argv[1]=='countries': p.cmd_countries()\nresult=p.pool_stats()`,
      [action, proxyFilterState().preset || 'balanced', opts.limit || 0, opts.timeoutMs ? opts.timeoutMs / 1000 : 0, opts.concurrency || 0],
      { input: storedProxies().map(p => p.proxy).join('\n'), timeout: 3_600_000, verify: true });
    verifyJob.done = verifyJob.total;
    verifyJob.failed = Math.max(0, verifyJob.done - verifyJob.verified);
  } catch (e: any) { if (!stopRequested) verifyJob.error = redactError(String(e.message || e)); }
  finally { verifyJob.running = false; verifyJob.finishedAt = Date.now(); }
  return { ...verifyJob };
}

export function stopZaiProxyVerify(): void {
  stopRequested = true;
  verifyProcess?.kill();
}

export async function markZaiProxyOutcome(rawUrl: string, outcome: 'used' | 'bad' | 'dead'): Promise<void> {
  if (!rawUrl.trim()) return;
  await poolScript(`url=sys.argv[1]\nif sys.argv[2]=='used': p.mark_used(url)\nelif sys.argv[2]=='bad': p.mark_bad(url,'signup rejected')\nelse: p.record_failures([(url,'timeout')])\nresult=True`, [rawUrl, outcome]);
}

export async function clearZaiProxyLists(which: 'used' | 'bad' | 'dead' | 'all' = 'all'): Promise<void> {
  const pf = proxyFilterState();
  if (which === 'used' || which === 'all') pf.usedProxies = [];
  if (which === 'bad' || which === 'all') pf.badProxies = [];
  if (which === 'dead' || which === 'all') pf.deadCache = {};
  if (existsSync(dataDir())) await poolScript(`which=sys.argv[1]\nif which in ('used','all'): p.clear_used()\nif which in ('bad','all'): p.clear_bad()\nif which in ('dead','all'): p.clear_dead()\nresult=True`, [which]);
  persist();
}

export function recordSourceYield(sourceId: string, fetched: number, verified: number): void {
  const pf = proxyFilterState();
  (pf.sourceYield ||= {})[sourceId] = { fetched, verified, lastAt: Date.now() };
  persist();
}

export async function pickZaiSignupProxy(opts: { types?: string; countryFilter?: string; excludeUsed?: boolean; skip?: Set<string> } = {}): Promise<string | null> {
  const types = opts.types === 'socks' ? 'socks4,socks5' : opts.types || 'all';
  return poolScript<string | null>('result=p.pick_verified(types=[x for x in sys.argv[1].split(",") if x and x!="all"],country=sys.argv[2])', [types, opts.countryFilter || 'ALL']);
}

export async function pickZaiClaimProxy(pinned = '', signal?: AbortSignal): Promise<string> {
  signal?.throwIfAborted();
  if (pinned.trim()) return pinned.trim();
  // generator.py:_proxy_for_claim and _resolve_claim_route: two SOCKS waves,
  // then any protocol, a pool recheck, and one more selection before direct.
  return (await poolScript<string | null>(`result=None\nfor recheck in (False,True):\n if recheck: p.cmd_recheck()\n for socks,tries in ((True,25),(True,40),(False,40)):\n  result=p.pick_verified(tries=tries,socks=socks)\n  if result: break\n if result: break`, [], { signal, timeout: 600_000 })) || '';
}

export function listVerifiedZaiProxies(opts: { types?: string; country?: string } = {}): { url: string; proto: string; host: string; country: string }[] {
  const pf = proxyFilterState();
  const used = new Set([...ledger('proxies_used.txt'), ...(pf.usedProxies || [])]);
  const bad = new Set([...ledger('proxies_bad.txt'), ...(pf.badProxies || [])]);
  const pool = Object.values(readJson('pool.json', {})) as any[];
  const types = opts.types === 'socks' ? ['socks4', 'socks5'] : opts.types === 'http' ? ['http', 'https'] : opts.types && opts.types !== 'all' ? opts.types.split(',') : [];
  const countries = readJson('ip_country.json', {});
  const country = (opts.country || 'ALL').toUpperCase();
  const out: { url: string; proto: string; host: string; country: string }[] = [];
  for (const p of pool) {
    if (!(p?.last_ok > 0)) continue;
    const res = p.last_result || (p.last_check <= p.last_ok ? 'ok' : 'fail');
    if (res !== 'ok' || (p.fails || 0) > 3) continue;
    if (!p.url || used.has(p.url) || bad.has(p.url)) continue;
    if (types.length && !types.includes(p.proto)) continue;
    const c = String(countries[p.host] || p.country || '').toUpperCase();
    if (country !== 'ALL' && c !== country) continue;
    out.push({ url: String(p.url), proto: String(p.proto || ''), host: String(p.host || ''), country: c });
  }
  return out;
}

export function zaiProxyStatus(opts: { types?: string; country?: string } = {}) {
  const pf = proxyFilterState();
  const used = new Set([...ledger('proxies_used.txt'), ...(pf.usedProxies || [])]);
  const bad = new Set([...ledger('proxies_bad.txt'), ...(pf.badProxies || [])]);
  const dead = readJson('dead_cache.json', { ep: {}, px: {} });
  const verified = listVerifiedZaiProxies(opts);
  return { config: pf, verifyJob: { ...verifyJob }, verifiedCount: verified.length,
    usedCount: used.size, badCount: bad.size, deadCount: Object.keys(dead.ep || {}).length + Object.keys(dead.px || {}).length,
    countryCount: Object.keys(readJson('ip_country.json', pf.countries || {})).length };
}
