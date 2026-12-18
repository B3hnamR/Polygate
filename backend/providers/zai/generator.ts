import { spawn, spawnSync, type ChildProcess } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { existsSync, mkdirSync, readdirSync, readFileSync, rmSync, statSync, unlinkSync } from 'node:fs';
import { dirname, extname, join, resolve } from 'node:path';
import { logEvent } from '../../logbook';
import { notify } from '../../notifications';
import { psiphonRegionsReady, psiphonVirtualRoute } from '../../psiphon';
import { GatewayError } from '../../queue';
import { parseSocksUrl, socksBridge } from '../../socks-bridge';
import { persist, redactError, settings, providerData, writeFileAtomic } from '../../state';
import { surfsharkRegionsReady, surfsharkVirtualRoute } from '../../surfshark';
import type { ZaiAccount, ZaiGeneratorOptions, ZaiGeneratorSettings } from '../../types';
import { adoptGeneratedAccount, jwtClaims } from './auth';
import { abortableSleep, exchangeChatForZcodeJwt, isStartPlanId } from './claims';
import { findBunExecutable, findMintScript } from './captcha';
import { findGeneratorDir, playwrightBrowsersDir, resolvePythonExe } from './doctor';
import { invalidateInbox, isMailReady, mailState, markDomainBlocked, usableMailDomains } from './mail';
import { clientHeaders, parseBalance, zaiAccounts, zaiBaseUrl, zaiClientVersion, zaiState } from './pool';
import { zaiProxyStatus } from './proxies';
import { clearWorkerCaptchaCards, registerCaptchaWorker } from './captcha-cards';

const MASK = '••••••••';
const MAX_LOGS = 500;
// main.py:1639-1640 logs this for every non-200 inbox answer.
const INBOX_REJECTED_RE = /inbox poll got HTTP (401|403|404|503)\b/;
export const POST_CAPTCHA_GRACE_SECONDS = 120;
const POST_CAPTCHA_LINE_RE = /\bCaptcha solved!|\bWaiting for the verification email/i;
const JWT_LINE_RE = /([^\s:]+@[^\s:]+):([^:\s]*):(?:([^:\s]+):)?(eyJ[A-Za-z0-9_.-]+\.[A-Za-z0-9_.-]+\.[A-Za-z0-9_.-]+)/;

export function stopProcessTree(proc: ChildProcess): void {
  if (!proc.pid || proc.exitCode !== null || proc.signalCode !== null) return;
  if (process.platform === 'win32') {
    const killed = spawnSync(join(process.env.SystemRoot || 'C:\\Windows', 'System32', 'taskkill.exe'), ['/pid', String(proc.pid), '/T', '/F'], { windowsHide: true, stdio: 'ignore', timeout: 5000 });
    if (!killed.error && killed.status === 0) return;
  } else {
    try { process.kill(-proc.pid, 'SIGKILL'); return; } catch { /* the group may already have exited */ }
  }
  try { proc.kill('SIGKILL'); } catch { /* already exited */ }
}

export type GeneratorIpSource = 'pool' | 'direct' | 'pin' | 'psiphon' | 'surfshark';

export type WorkerInfo = {
  id: string;
  kind: 'manual' | 'autogen' | 'claim';
  status: 'running' | 'stopped' | 'finished' | 'failed';
  startedAt: number;
  finishedAt: number;
  exitCode: number | null;
  ipSource: GeneratorIpSource;
  exitLabel?: string;
  proxyUsed: string;
  imported: number;
  category?: string;
  accountId?: string;
  logs: string[];
  // Per-worker outcome, read from the child's own output exactly as
  // generator.py:1138-1161 does, and surfaced as badges (planBadges()).
  email?: string;
  password?: string;
  starter?: boolean | null;
  startPlan?: boolean;
  globalBuild?: boolean;
  giveaway500?: boolean;
  giveaway500Unavailable?: boolean;
};

/** What the board is allowed to see: everything but the signup password. */
export type PublicWorkerInfo = Omit<WorkerInfo, 'password'> & { hasPassword: boolean; hasLog: boolean };

/**
 * Mirror of generator.py:1138-1161. The child reports what it achieved in
 * prose, so these are the exact markers the original keys on.
 */
function readWorkerLine(info: WorkerInfo, line: string): void {
  if (line.includes('Account token email=')) {
    info.email = line.split('Account token email=').pop()?.trim() || info.email;
  } else if (line.includes('Using pool proxy:')) {
    info.proxyUsed = line.split('Using pool proxy:').pop()?.trim() || info.proxyUsed;
  } else if (line.includes('proxy=') && line.includes('email=')) {
    const m = /proxy=([^\s]+)/.exec(line);
    if (m) info.proxyUsed = m[1];
  }
  const created = /(\d+) fully created.*?\((\d+) with Starter plan\)/.exec(line);
  if (created) {
    const madeCount = Number(created[1]);
    const starters = Number(created[2]);
    if (starters) info.starter = true;
    else if (madeCount && (info.starter === undefined || info.starter === null)) info.starter = false;
  }
  if (line.includes('100M Global Build active') || line.includes('issued=1')
    || line.includes('progress=3/3') || line.includes('tasks 3/3 complete')) info.globalBuild = true;
  if (line.includes('500M giveaway claimed')) info.giveaway500 = true;
  if (line.includes('500M giveaway unavailable')) info.giveaway500Unavailable = true;
  if (line.includes('Start Plan claimed')) info.startPlan = true;
}

const DEFAULT_OPTIONS: Required<ZaiGeneratorOptions> = {
  browsers: 1,
  // Manual signup is supervised by definition: the operator drags the slider
  // in a real window. Auto Generate overrides both for unattended runs.
  captcha: process.platform === 'linux' ? 'ai' : 'manual',
  aiJudge: 'auto',
  ipSources: ['direct'],
  vpnMode: 'spread',
  vpnPick: '',
  proxyTypes: 'socks',
  countryFilter: '',
  pinnedProxy: '',
  browserDisplay: 'auto',
  retries: 5,
  claimStart: false,
};

let gatewayLoopbackUrl = '';
let gatewayInternalKey = '';
let gatewayAdminToken = '';

export function setGeneratorGateway(url: string, key = '', adminToken = ''): void {
  gatewayLoopbackUrl = url.replace(/\/$/, '');
  if (key) gatewayInternalKey = key;
  if (adminToken) gatewayAdminToken = adminToken;
}

export function generatorState(): ZaiGeneratorSettings {
  const z = zaiState();
  if (!z.generator) {
    z.generator = {
      options: { ...DEFAULT_OPTIONS },
      aiJudge: { url: '', model: 'GLM-5.3-Flash', apiKey: '' },
    };
  }
  z.generator.options = { ...DEFAULT_OPTIONS, ...(z.generator.options || {}) };
  // These persisted flags belonged to withdrawn campaigns and cannot re-enable
  // them through a stale settings snapshot.
  delete (z.generator as any).inviteCode;
  delete (z.generator.options as any).claim100;
  delete (z.generator.options as any).claim500;
  z.generator.aiJudge ??= { url: '', model: 'GLM-5.3-Flash', apiKey: '' };
  return z.generator;
}

export function generatorOutputDir(): string {
  const dir = join(providerData('zai'), 'zai-generator');
  mkdirSync(join(dir, 'results'), { recursive: true });
  return dir;
}

/**
 * Disposable per-worker artifacts. The child makes a chromium profile per
 * worker and per account (main.py:252 and :361-371) and never removes the
 * worker-scoped one. Results, plan records, the registered ledger and the
 * claimed ledger are recovery data and are deliberately left alone.
 */
export function removeWorkerProfiles(outDir: string, workerId: string): void {
  const profiles = join(outDir, 'profiles');
  let names: string[];
  try { names = readdirSync(profiles); } catch { return; }
  const prefix = workerId.replace(/[^a-zA-Z0-9_-]/g, '_').slice(0, 40);
  for (const name of names) {
    if (name !== `.pw-profile${workerId}` && !name.startsWith(`.pw-profile-${prefix}-`)) continue;
    try { rmSync(join(profiles, name), { recursive: true, force: true }); } catch { /* still locked by a dying child */ }
  }
}

/**
 * Cap the debug artifacts that otherwise grow for the life of the install.
 * The board keeps at most 25 workers (trimWorkerHistory), so these ceilings
 * never remove a log that a visible card can still ask for.
 */
export function pruneGeneratorArtifacts(outDir: string, keepLogs = 200, keepShots = 200): void {
  for (const [dir, keep] of [[join(outDir, 'logs', 'workers'), keepLogs], [join(outDir, 'screenshots'), keepShots]] as const) {
    let entries: { path: string; mtimeMs: number }[];
    try {
      entries = readdirSync(dir).map(name => {
        const p = join(dir, name);
        return { path: p, mtimeMs: statSync(p).mtimeMs };
      });
    } catch { continue; }
    if (entries.length <= keep) continue;
    entries.sort((a, b) => b.mtimeMs - a.mtimeMs);
    for (const old of entries.slice(keep)) {
      try { rmSync(old.path, { recursive: true, force: true }); } catch { /* in use */ }
    }
  }
}

/** HHMMSS, matching the per-worker log name in generator.py:4229. */
function stamp(): string {
  const d = new Date();
  const p = (n: number) => String(n).padStart(2, '0');
  return `${p(d.getHours())}${p(d.getMinutes())}${p(d.getSeconds())}`;
}

export function publicGeneratorSettings() {
  const g = generatorState();
  return {
    zcodeautoDir: g.zcodeautoDir || '',
    pythonExe: g.pythonExe || '',
    options: { ...DEFAULT_OPTIONS, ...(g.options || {}) },
    aiJudge: {
      url: g.aiJudge?.url || '',
      model: g.aiJudge?.model || 'GLM-5.3-Flash',
      apiKey: g.aiJudge?.apiKey ? MASK : '',
      apiKeySet: Boolean(g.aiJudge?.apiKey),
    },
  };
}

export function updateGeneratorSettings(patch: Record<string, any>) {
  const g = generatorState();
  if (typeof patch.zcodeautoDir === 'string') g.zcodeautoDir = patch.zcodeautoDir.trim();
  if (typeof patch.pythonExe === 'string') g.pythonExe = patch.pythonExe.trim();

  if (patch.options && typeof patch.options === 'object') {
    const o = patch.options;
    const cur = g.options || { ...DEFAULT_OPTIONS };
    g.options = {
      browsers: o.browsers !== undefined ? Math.max(1, Math.min(8, Math.trunc(Number(o.browsers) || 1))) : cur.browsers,
      captcha: ['auto', 'ai', 'classic', 'mint', 'manual', 'cards'].includes(o.captcha) ? o.captcha : cur.captcha,
      aiJudge: ['auto', 'ai', 'classic'].includes(o.aiJudge) ? o.aiJudge : cur.aiJudge,
      ipSources: Array.isArray(o.ipSources) && o.ipSources.length
        ? o.ipSources.filter((x: string) => ['pool', 'direct', 'pin', 'psiphon', 'surfshark'].includes(x))
        : cur.ipSources,
      vpnMode: o.vpnMode === 'single' || o.vpnMode === 'spread' ? o.vpnMode : cur.vpnMode,
      vpnPick: typeof o.vpnPick === 'string' ? o.vpnPick.trim().slice(0, 32) : cur.vpnPick,
      proxyTypes: ['all', 'socks', 'socks5', 'socks4', 'http'].includes(o.proxyTypes) ? o.proxyTypes : cur.proxyTypes,
      countryFilter: typeof o.countryFilter === 'string' ? o.countryFilter.trim().slice(0, 120) : cur.countryFilter,
      pinnedProxy: typeof o.pinnedProxy === 'string' ? o.pinnedProxy.trim().slice(0, 256) : cur.pinnedProxy,
      browserDisplay: ['auto', 'desktop', 'virtual', 'headless'].includes(o.browserDisplay) ? o.browserDisplay : cur.browserDisplay,
      retries: o.retries !== undefined ? Math.max(0, Math.min(10, Math.trunc(Number(o.retries) || 0))) : cur.retries,
      claimStart: o.claimStart !== undefined ? !!o.claimStart : cur.claimStart,
    };
  }

  if (patch.aiJudge && typeof patch.aiJudge === 'object') {
    g.aiJudge ??= {};
    if (typeof patch.aiJudge.url === 'string') g.aiJudge.url = patch.aiJudge.url.trim().slice(0, 256);
    if (typeof patch.aiJudge.model === 'string') g.aiJudge.model = patch.aiJudge.model.trim().slice(0, 120);
    if (typeof patch.aiJudge.apiKey === 'string' && patch.aiJudge.apiKey !== MASK) {
      g.aiJudge.apiKey = patch.aiJudge.apiKey.trim();
    }
  }

  persist();
  return publicGeneratorSettings();
}

const workers = new Map<string, { info: WorkerInfo; logFile: string; proc?: ChildProcess; timer?: ReturnType<typeof setTimeout>; stopRequested: boolean; timedOut: boolean; abort: AbortController }>();
let workerSeq = 0;

function trimWorkerHistory(): void {
  const entries = [...workers.entries()];
  if (entries.length <= 25) return;
  for (const [id, w] of entries.slice(0, entries.length - 25)) {
    if (w.info.status !== 'running') workers.delete(id);
  }
}

/**
 * The board snapshot. The signup password never travels with it: to_public()
 * (generator.py:1206-1226) publishes a has_password flag only, and hands the
 * secret out from a separate endpoint. Mirror that here.
 */
export function listWorkers(): PublicWorkerInfo[] {
  return [...workers.values()]
    .map(w => {
      const { password, ...rest } = w.info;
      return {
        ...rest,
        logs: w.info.logs.slice(-80),
        hasPassword: w.info.status === 'finished' && !!password,
        hasLog: w.info.status !== 'running' && w.info.status !== 'stopped' && existsSync(w.logFile),
      };
    })
    .sort((a, b) => b.startedAt - a.startedAt);
}

export function getWorkerLogs(id: string): string[] {
  return workers.get(id)?.info.logs.slice() || [];
}

export async function getWorkerDetails(id: string, startedAt: unknown, action: 'password' | 'log' | 'open-log') {
  const entry = workers.get(id);
  if (!entry || entry.info.startedAt !== startedAt) throw new GatewayError('Worker is no longer available', 404);
  if (entry.info.status === 'running' || entry.info.status === 'stopped') throw new GatewayError('Wait for the worker to finish', 409);
  if (action === 'password') {
    if (!entry.info.password) throw new GatewayError('No signup password was saved for this worker', 404);
    return { password: entry.info.password };
  }
  const path = resolve(entry.logFile);
  const logDir = resolve(generatorOutputDir(), 'logs', 'workers');
  if (dirname(path) !== logDir || extname(path).toLowerCase() !== '.log'
    || !existsSync(path) || !statSync(path).isFile()) {
    throw new GatewayError('Worker log file is unavailable', 404);
  }
  if (action === 'open-log' && process.platform !== 'win32') {
    throw new GatewayError('Opening the file directly requires Windows. Use Copy log instead.', 400);
  }
  try {
    if (action === 'open-log') {
      const python = await resolvePythonExe();
      if (!python) throw new Error('Python runtime unavailable');
      await new Promise<void>((resolveOpen, reject) => {
        const child = spawn(python, ['-c', 'import os, sys; os.startfile(sys.argv[1])', path], { windowsHide: true, stdio: 'ignore' });
        child.once('error', reject);
        child.once('close', code => code === 0 ? resolveOpen() : reject(new Error('Could not open log')));
      });
      return { opened: true };
    }
    return { log: readFileSync(path, 'utf8').replace(new RegExp(JWT_LINE_RE.source, 'g'), '$1:[redacted]:[redacted]') };
  } catch {
    throw new GatewayError('Could not access the worker log file', 409);
  }
}

export async function resolveWorkerExit(
  sources: GeneratorIpSource[],
  opts: { pinnedProxy?: string; proxyTypes?: string; countryFilter?: string; vpnMode?: 'spread' | 'single'; vpnPick?: string; history?: { last: string }; checkOnly?: boolean } = {}
): Promise<{ ipSource: GeneratorIpSource; exitLabel?: string; rawProxy: string; bridgedProxy: string } | null> {
  const vpns = sources.filter(s => s === 'psiphon' || s === 'surfshark');
  const choices: { source: GeneratorIpSource; region?: string; key: string; proxy: string }[] = [];
  for (const source of vpns.length ? vpns : sources) {
    if (source === 'psiphon' || source === 'surfshark') {
      const rows = source === 'psiphon' ? psiphonRegionsReady() : surfsharkRegionsReady();
      for (const row of rows) {
        const route = source === 'psiphon' ? psiphonVirtualRoute(row.region) : surfsharkVirtualRoute(row.region);
        if (route?.url) choices.push({ source, region: row.region, key: `${source}:${row.region}`, proxy: route.url });
      }
    } else if (source === 'pool') {
      if (zaiProxyStatus({ types: opts.proxyTypes, country: opts.countryFilter }).verifiedCount) choices.push({ source, key: source, proxy: '' });
    } else if (source === 'direct') choices.push({ source, key: source, proxy: '' });
    else if (source === 'pin' && opts.pinnedProxy) choices.push({ source, key: source, proxy: opts.pinnedProxy.trim() });
  }
  if (!choices.length) return null;
  const history = opts.history || manualExitHistory;
  let chosen: (typeof choices)[number];
  if (vpns.length && opts.vpnMode === 'single') chosen = choices.find(e => e.key === opts.vpnPick || e.key.split(':')[1] === opts.vpnPick) || choices[0];
  else {
    const fresh = choices.filter(e => e.key !== history.last);
    const available = fresh.length ? fresh : choices;
    const providers = [...new Set(available.map(e => e.source))];
    const source = providers[Math.floor(Math.random() * providers.length)];
    const exits = available.filter(e => e.source === source);
    chosen = exits[Math.floor(Math.random() * exits.length)];
  }
  history.last = chosen.key;
  const exitLabel = chosen.region ? `${chosen.source} · ${chosen.region}` : undefined;
  if (opts.checkOnly) return { ipSource: chosen.source, exitLabel, rawProxy: chosen.proxy, bridgedProxy: chosen.proxy };
  // AutoZCoder leaves pool selection to main.py, which verifies and atomically
  // reserves the exit immediately before signup and can rotate it on retry.
  if (chosen.source === 'pool') return { ipSource: 'pool', rawProxy: 'pool', bridgedProxy: '' };
  const parsed = parseSocksUrl(chosen.proxy);
  return { ipSource: chosen.source, exitLabel, rawProxy: chosen.proxy, bridgedProxy: parsed ? await socksBridge(parsed) : chosen.proxy };
}

const manualExitHistory = { last: '' };

type GeneratedRow = { email: string; password: string; token: string; refreshCookie?: string };

function accountRows(path: string): GeneratedRow[] {
  try {
    return readFileSync(path, 'utf8').split(/\r?\n/).flatMap(line => {
      const m = JWT_LINE_RE.exec(line.trim());
      return m && m[0] === line.trim() ? [{ email: m[1].toLowerCase(), password: m[2], refreshCookie: m[3], token: m[4] }] : [];
    });
  } catch { return []; }
}

export function unclaimedGeneratedAccounts(): ZaiAccount[] {
  const dir = generatorOutputDir();
  const granted = new Set<string>();
  const accounts = new Map<string, GeneratedRow>();
  for (const base of [join(dir, 'results'), dir]) {
    let files: string[];
    try { files = readdirSync(base).sort(); } catch { continue; }
    for (const file of files) {
      if (/^(?:startplan|starter|accounts500m).*\.txt$/i.test(file)) for (const row of accountRows(join(base, file))) granted.add(row.email);
      if (/^plans.*\.jsonl$/i.test(file)) {
        try {
          for (const line of readFileSync(join(base, file), 'utf8').split(/\r?\n/)) {
            try {
              const r = JSON.parse(line);
              if (r.starter || r.start_plan || r.giveaway500 || r.global_build || r.plans?.length) granted.add(String(r.email || '').trim().toLowerCase());
            } catch { /* malformed row */ }
          }
        } catch { /* unreadable ledger */ }
      }
      if (/^accounts.*\.txt$/i.test(file)) for (const row of accountRows(join(base, file))) {
        try {
          const claims = jwtClaims(row.token);
          if (!row.password || !row.email.includes('@') || claims.email?.toLowerCase() !== row.email
            || row.email.endsWith('@guest.com') || row.email.startsWith('guest-')) continue;
          if (!accounts.has(row.email)) accounts.set(row.email, row);
        } catch { /* locally produced records can still be malformed */ }
      }
    }
  }
  return [...accounts.values()].filter(row => !granted.has(row.email)).map(row => ({
    id: row.email, email: row.email, name: row.email, token: row.token, refreshCookie: row.refreshCookie, deviceMid: randomUUID(), expiresAt: 0, enabled: true, addedAt: Date.now(),
  }));
}

export function persistRotatedGeneratedRow(
  email: string,
  before: { token: string; refreshCookie?: string },
  after: { token: string; refreshCookie?: string }
): void {
  const targetEmail = email.toLowerCase();
  const beforeGrant = before.refreshCookie || '';
  const afterGrant = after.refreshCookie || '';
  if (after.token === before.token && afterGrant === beforeGrant) return;
  const activeFiles = new Set<string>();
  for (const [id, entry] of workers) {
    if (entry.info.status === 'running') {
      activeFiles.add(`accounts${id}.txt`);
      activeFiles.add(`starter${id}.txt`);
      activeFiles.add(`startplan${id}.txt`);
    }
  }
  const dir = generatorOutputDir();
  for (const base of [join(dir, 'results'), dir]) {
    let names: string[];
    try { names = readdirSync(base); } catch { continue; }
    for (const name of names.filter(n => /^(?:accounts|startplan|starter).*\.txt$/i.test(n) && !activeFiles.has(n))) {
      const target = join(base, name);
      let contents: string;
      try { contents = readFileSync(target, 'utf8'); } catch { continue; }
      const eol = contents.includes('\r\n') ? '\r\n' : '\n';
      let changed = false;
      const lines = contents.split(/\r?\n/).map(line => {
        const trimmed = line.trim();
        const m = JWT_LINE_RE.exec(trimmed);
        if (m && m[0] === trimmed && m[1].toLowerCase() === targetEmail && m[4] === before.token && (m[3] || '') === beforeGrant) {
          changed = true;
          return `${m[1]}:${m[2]}:${afterGrant ? afterGrant + ':' : ''}${after.token}`;
        }
        return line;
      });
      if (changed) writeFileAtomic(target, lines.join(eol));
    }
  }
}

export async function settleGeneratedClaim(
  email: string,
  signal?: AbortSignal,
  updated?: { token?: string; refreshCookie?: string }
): Promise<{ category: string; accountId?: string }> {
  const dir = generatorOutputDir();
  for (const base of [join(dir, 'results'), dir]) {
    let names: string[];
    try { names = readdirSync(base).sort(); } catch { continue; }
    for (const name of names.filter(n => /^accounts.*\.txt$/i.test(n))) {
      const row = accountRows(join(base, name)).find(r => r.email === email.toLowerCase());
      if (!row) continue;
      if (updated?.token) row.token = updated.token;
      if (updated?.refreshCookie !== undefined) row.refreshCookie = updated.refreshCookie || undefined;
      // generator.py _claim_done writes the ledger first so startup recovery
      // can retry registration after a crash or transient failure.
      const target = join(dir, 'results', 'startplan_claimed.txt');
      let old = '';
      try { old = readFileSync(target, 'utf8'); } catch { /* first claimed account */ }
      writeFileAtomic(target, `${old}${row.email}:${row.password}:${row.refreshCookie ? row.refreshCookie + ':' : ''}${row.token}\n`);
      return await registerGeneratedAccount(row, { hinted: true, signal });
    }
  }
  return { category: 'not_found' };
}

function registeredEmails(): Set<string> {
  try { return new Set<string>(JSON.parse(readFileSync(join(generatorOutputDir(), 'registered.json'), 'utf8')).emails || []); }
  catch { return new Set(); }
}

let registrationQueue: Promise<unknown> = Promise.resolve();

type RegistrationOptions = { auto?: boolean; hinted?: boolean; proxy?: string; cancelled?: () => boolean;
  signal?: AbortSignal; attemptId?: string; onRegistered?: (accountId: string) => void };

function registerGeneratedAccount(row: GeneratedRow, opts: RegistrationOptions = {}) {
  const pending = registrationQueue.catch(() => {}).then(() => registerGeneratedAccountImpl(row, opts));
  registrationQueue = pending;
  return pending;
}

function qualifiesStart(raw: any, nowMs = Date.now()): boolean {
  const now = nowMs / 1000;
  for (const plan of Array.isArray(raw?.plans) ? raw.plans : []) {
    if (plan?.status !== 'active' || !isStartPlanId(plan.plan_id) || (plan.starts_at || 0) > now
      || (plan.ends_at && plan.ends_at <= now)) continue;
    const balances = (Array.isArray(raw.balances) ? raw.balances : [])
      .filter((b: any) => plan.user_plan_id && b?.user_plan_id === plan.user_plan_id);
    if (!balances.length) return true;
    const parsed = parseBalance({ plans: [{ ...plan, entitlements: [] }], balances }, nowMs);
    if (Object.values(parsed.quotas).some(q => q.remaining > 0 && (q.startsAt || 0) <= nowMs
      && (!q.resetsAt || q.resetsAt > nowMs))) return true;
  }
  return false;
}

async function registerGeneratedAccountImpl(row: GeneratedRow, opts: RegistrationOptions = {}) {
  const signal = opts.signal;
  const cancelled = () => !!signal?.aborted || !!opts.cancelled?.();
  // generator.py passes cancelled= into registration; the worker signal also
  // interrupts retry waits and active network requests.
  const pause = (ms: number) => abortableSleep(ms, signal).catch(() => {});
  const draft: ZaiAccount = { id: row.email, email: row.email, name: row.email, token: row.token, refreshCookie: row.refreshCookie,
    deviceMid: randomUUID(), expiresAt: 0, enabled: true, addedAt: Date.now() };
  let token = '';
  for (let attempt = 0; attempt < 3 && !cancelled(); attempt++) {
    try { token = await exchangeChatForZcodeJwt(draft, 'direct', opts.proxy ?? '', signal); } catch { /* retry a transient mint failure */ }
    if (draft.token !== row.token || draft.refreshCookie !== row.refreshCookie) {
      persistRotatedGeneratedRow(row.email, { token: row.token, refreshCookie: row.refreshCookie }, { token: draft.token, refreshCookie: draft.refreshCookie });
      row.token = draft.token;
      row.refreshCookie = draft.refreshCookie;
    }
    if (token) break;
    if (attempt < 2) await pause(3000);
  }
  if (cancelled()) return { category: 'stopped' };
  if (!token) return { category: 'registration_error' };
  let raw: any;
  let plans: string[] = [];
  for (let attempt = 0; attempt < 3 && !cancelled(); attempt++) {
    try {
      const response = await fetch(`${zaiBaseUrl()}/zcode-plan/billing/balance?app_version=${encodeURIComponent(zaiClientVersion())}`, {
        headers: clientHeaders(token, draft.deviceMid, true), proxy: opts.proxy || undefined,
        signal: signal ? AbortSignal.any([signal, AbortSignal.timeout(30000)]) : AbortSignal.timeout(30000),
      });
      const body: any = await response.json();
      if (response.ok && body?.code === 0 && body.data && Array.isArray(body.data.plans)) {
        raw = body.data;
        plans = raw.plans.filter((p: any) => p?.status === 'active' && typeof p.plan_id === 'string').map((p: any) => p.plan_id);
      }
    } catch { /* the worker's verified plan survives an unavailable balance read */ }
    if (plans.length) break;
    if (attempt < 2) await pause(3000);
  }
  if (cancelled()) return { category: 'stopped' };
  const claims = jwtClaims(token);
  const id = String(claims.user_id || claims.sub || row.email).toLowerCase();
  if (opts.auto) {
    if (plans.length && !plans.some(p => isStartPlanId(p))) return { category: 'no_plan' };
    if (!claims.user_id && !claims.sub) return { category: 'registration_error' };
    if (zaiAccounts().some(a => a.id === id)) return { category: 'duplicate', accountId: id };
    if (!opts.hinted && (!plans.some(p => isStartPlanId(p)) || !qualifiesStart(raw))) return { category: 'no_plan' };
  }
  const saved = await adoptGeneratedAccount(row.email, token, draft.deviceMid, raw ? parseBalance(raw) : undefined);
  const account = zaiAccounts().find(a => a.id === saved.account.id)!;
  account.password = row.password;
  account.refreshCookie = row.refreshCookie;
  account.chatToken = row.token;
  account.hasPlan = !!opts.hinted || qualifiesStart(raw);
  account.planCheckedAt = Date.now();
  if (cancelled()) return { category: 'stopped' };
  if (opts.auto && opts.attemptId) {
    account.generatorRunId = opts.attemptId.slice(0, opts.attemptId.lastIndexOf('-'));
    account.generatorAttemptId = opts.attemptId;
    account.generatorRegisteredAt = Date.now();
  }
  persist();
  opts.onRegistered?.(account.id);
  const registered = registeredEmails();
  registered.add(row.email);
  writeFileAtomic(join(generatorOutputDir(), 'registered.json'), JSON.stringify({ emails: [...registered].sort() }));
  return { category: 'qualified', accountId: account.id, updated: saved.updated };
}

export type PlanRecord = {
  email: string;
  starter?: boolean;
  start_plan?: boolean;
  global_build?: boolean;
  giveaway500?: boolean;
  plans?: string[];
  ts?: number;
};

/**
 * The child writes its own verdict per account to plans<suffix>.jsonl
 * (main.py:237). Each worker gets its own suffixed file, so scan the whole
 * plans*.jsonl set exactly as generator.py:2559-2566 does.
 */
export function readPlanRecords(dir = generatorOutputDir(), suffix?: string): Map<string, PlanRecord> {
  const out = new Map<string, PlanRecord>();
  const resultsDir = join(dir, 'results');
  let names: string[] = [];
  try {
    names = readdirSync(resultsDir).filter(n => suffix === undefined ? /^plans.*\.jsonl$/i.test(n) : n === `plans${suffix}.jsonl`);
  } catch { return out; }
  for (const name of names.sort()) {
    try {
      for (const raw of readFileSync(join(resultsDir, name), 'utf8').split(/\r?\n/)) {
        const line = raw.trim();
        if (!line) continue;
        try {
          const rec = JSON.parse(line) as PlanRecord;
          const email = String(rec?.email || '').trim().toLowerCase();
          if (email && (!out.has(email) || Number(rec.ts || 0) >= Number(out.get(email)?.ts || 0))) out.set(email, { ...rec, email });
        } catch { /* skip malformed row */ }
      }
    } catch { /* unreadable file */ }
  }
  return out;
}

export async function importGeneratedResultFiles(
  dir = generatorOutputDir(),
  sinceMs = 0
): Promise<{ imported: number; updated: number; emails: string[] }> {
  const resultsDir = join(dir, 'results');
  const items = new Map<string, GeneratedRow>();
  const registered = registeredEmails();
  const emails: string[] = [];
  for (const base of [resultsDir, dir]) {
    let names: string[];
    try { names = readdirSync(base).sort(); } catch { continue; }
    for (const name of names) {
      if (!/^(?:startplan|starter|accounts500m).*\.txt$/i.test(name)) continue;
      const p = join(base, name);
      try {
        const st = statSync(p);
        if (sinceMs && st.mtimeMs < sinceMs - 5_000) continue;
        for (const row of accountRows(p)) {
          if (registered.has(row.email)) continue;
          items.set(row.email, row);
        }
      } catch {
        // Ignore unreadable result file.
      }
    }
  }
  let imported = 0;
  let updated = 0;
  for (const item of items.values()) {
    const outcome = await registerGeneratedAccount(item);
    if (outcome.category === 'qualified') {
      if (outcome.updated) updated++; else imported++;
      emails.push(item.email);
    }
  }
  return { imported, updated, emails: [...new Set(emails)] };
}

function classifyFailure(logs: string[], timedOut: boolean, stopped: boolean): string {
  if (stopped) return 'stopped';
  if (timedOut) return 'timeout';
  const joined = logs.join('\n');
  if (joined.includes('EMAIL_DOMAIN_BLOCKED')) return 'email_domain_blocked';
  if (/mail.*timeout|verification.*timeout/i.test(joined)) return 'mail_timeout';
  if (/captcha.*fail|slider.*fail|3007/i.test(joined)) return 'captcha_failed';
  if (/proxy_unavailable|no working proxy|CONNECT refused/i.test(joined)) return 'proxy_unavailable';
  if (/browser|playwright|chromium|EXECUTABLE/i.test(joined)) return 'browser_failed';
  if (/finish.*signup|signup.*failed/i.test(joined)) return 'finish_signup_failed';
  return 'failed';
}

export type LaunchWorkerOptions = {
  kind?: 'manual' | 'autogen';
  attemptId?: string;
  ipSources?: GeneratorIpSource[];
  proxyTypes?: string;
  countryFilter?: string;
  pinnedProxy?: string;
  vpnMode?: 'spread' | 'single';
  vpnPick?: string;
  captcha?: string;
  browserDisplay?: 'auto' | 'desktop' | 'virtual' | 'headless';
  timeoutSeconds?: number;
  postCaptchaGraceSeconds?: number;
  onTimeoutExtended?: (newDeadlineAt: number) => void;
  claimStart?: boolean;
  settings?: ZaiGeneratorSettings;
  exitHistory?: { last: string };
  onRegistered?: (accountId: string) => void;
};

/**
 * Start up to `count` manual workers. Workers that already launched keep
 * running when a later one fails, so the caller learns what started plus the
 * error instead of a bare failure for the whole batch.
 */
export async function launchManualWorkers(
  count: number,
  opts: LaunchWorkerOptions,
  spawn: (o: LaunchWorkerOptions) => Promise<{ worker: { id: string } }> = spawnGeneratorWorker,
): Promise<{ started: string[]; error: string }> {
  const started: string[] = [];
  for (let i = 0; i < count; i++) {
    try { started.push((await spawn({ ...opts, kind: 'manual' })).worker.id); }
    catch (e: any) {
      const error = e?.message || String(e);
      if (!started.length) throw e instanceof GatewayError ? e : new GatewayError(error || 'Could not start a signup worker', 400);
      return { started, error };
    }
  }
  return { started, error: '' };
}

export async function spawnGeneratorWorker(opts: LaunchWorkerOptions = {}): Promise<{ worker: WorkerInfo; done: Promise<WorkerInfo> }> {
  if (!isMailReady()) {
    throw new GatewayError('Finish Email setup (deploy Mail Worker, configure domain routing, and check domain delivery) before generating accounts.', 400);
  }
  const domains = usableMailDomains();
  if (!domains.length) {
    throw new GatewayError('No usable email domains remain (all configured domains were blocked by Z.ai). Add another domain or clear blocked domains.', 400);
  }
  const genDir = findGeneratorDir();
  if (!genDir) {
    throw new GatewayError('Z.ai generator scripts (resources/generator/main.py) were not found.', 500);
  }
  const pythonExe = await resolvePythonExe();
  if (!pythonExe) {
    throw new GatewayError('Python runtime not found. Open Doctor -> Prepare Python environment first.', 400);
  }

  const g = opts.settings || generatorState();
  const mail = mailState();
  const gOpts = g.options || DEFAULT_OPTIONS;
  const exit = await resolveWorkerExit(opts.ipSources || gOpts.ipSources || ['direct'], {
    pinnedProxy: opts.pinnedProxy ?? gOpts.pinnedProxy,
    proxyTypes: opts.proxyTypes ?? gOpts.proxyTypes,
    countryFilter: opts.countryFilter ?? gOpts.countryFilter,
    vpnMode: opts.vpnMode ?? gOpts.vpnMode,
    vpnPick: opts.vpnPick ?? gOpts.vpnPick,
    history: opts.exitHistory,
  });
  if (!exit) {
    throw Object.assign(new GatewayError('No proxy or exit route available for the selected IP sources.', 400), { category: 'proxy_unavailable' });
  }

  const workerId = opts.attemptId || `w-${++workerSeq}-${Date.now().toString(36)}`;
  if (!/^[A-Za-z0-9_-]{1,80}$/.test(workerId) || workers.has(workerId)) throw new GatewayError('Invalid or duplicate worker ID', 400);
  const outDir = generatorOutputDir();
  const mintScript = findMintScript();
  const bunExe = findBunExecutable();
  const env: Record<string, string> = {};
  for (const [k, v] of Object.entries(process.env)) {
    if (v !== undefined && !k.startsWith('ZAI_') && !/^(?:https?|all|no)_proxy$/i.test(k)) env[k] = v;
  }

  env.PYTHONUNBUFFERED = '1';
  env.ZAI_OUTPUT_DIR = outDir;
  env.ZAI_WORKER_ID = workerId;
  // Per-process output suffix (generator.py:4314). Without it, parallel
  // workers append to one accounts.txt/plans.jsonl and clobber each other.
  env.ZAI_OUT_SUFFIX = workerId;
  // Sorted per-worker logs under <data>/logs/workers (generator.py:4225-4229),
  // so the open-log action has one directory it can safely confine itself to.
  const logDir = join(outDir, 'logs', 'workers');
  mkdirSync(logDir, { recursive: true });
  env.ZAI_LOG_FILE = join(logDir, `${workerId}_${stamp()}.log`);
  env.ZAI_INBOX_URL = mail.inboxUrl || '';
  env.ZAI_INBOX_SECRET = mail.inboxSecret || '';
  env.ZAI_MAIL_DOMAINS = domains.join(',');
  env.ZAI_MAIL_DOMAIN = domains[0];
  // Captcha contract from generator.py:4152-4153 and 4328-4333. "manual" is a
  // mode, not a strategy: the child reads ZAI_MANUAL and must NOT receive a
  // strategy, or it solves automatically and the slider is never handed over.
  // "mint" maps to strategy "auto" plus the mint flag.
  const captchaMode = opts.captcha || gOpts.captcha || 'auto';
  const manualCaptcha = captchaMode === 'manual';
  env.ZAI_MANUAL = manualCaptcha ? '1' : '0';
  if (manualCaptcha) delete env.ZAI_CAPTCHA_STRATEGY;
  else if (captchaMode === 'cards') {
    env.ZAI_CAPTCHA_STRATEGY = 'cards';
    env.ZAI_CAPTCHA_HUB_URL = gatewayLoopbackUrl;
    env.ZAI_CAPTCHA_HUB_TOKEN = gatewayAdminToken;
  } else env.ZAI_CAPTCHA_STRATEGY = captchaMode === 'mint' ? 'auto' : captchaMode;
  if (captchaMode === 'mint') env.ZAI_CAPTCHA_MINT = '1';
  else delete env.ZAI_CAPTCHA_MINT;
  // The 100M invite campaign is retired: main.py treats an empty code as off,
  // and no referral is ever attached to a signup (generator.py:4340-4343).
  env.ZAI_INVITE_CODE = '';
  env.ZAI_APP_VERSION = zaiClientVersion();
  if (mintScript) env.ZAI_CAPTCHA_CMD = `"${bunExe}" run "${mintScript}"`;
  // Start Plan (billing preview -> billing/claim) is the default path now.
  env.ZAI_CLAIM_START = opts.kind === 'autogen' || (opts.claimStart ?? gOpts.claimStart) !== false ? '1' : '0';
  env.ZAI_CLAIM500 = '0';
  env.ZAI_PROXY_RETRIES = opts.kind === 'autogen' ? '0' : String(gOpts.retries ?? DEFAULT_OPTIONS.retries);
  env.ZAI_AUTO_GENERATE = opts.kind === 'autogen' ? '1' : '0';
  env.ZAI_USE_POOL = exit.ipSource === 'pool' ? '1' : '0';
  env.ZAI_PROXY_TYPES = (opts.proxyTypes || gOpts.proxyTypes) === 'socks' ? 'socks4,socks5' : opts.proxyTypes || gOpts.proxyTypes || 'all';
  env.ZAI_SOCKS_ONLY = '0';
  env.ZAI_REQUIRE_PROXY = exit.bridgedProxy ? '1' : '0';
  env.ZAI_PROXY_COUNTRY = opts.countryFilter || gOpts.countryFilter || 'ALL';
  env.ZAI_PROXY = exit.bridgedProxy || '0';
  let routeFile = '';
  if (opts.kind === 'autogen') {
    env.ZAI_ROUTE_POLICY = exit.ipSource === 'pool' || exit.bridgedProxy ? 'proxy' : 'direct';
    env.ZAI_AUTO_RUN_ID = workerId.slice(0, workerId.lastIndexOf('-'));
    env.ZAI_AUTO_ATTEMPT_ID = workerId;
    const privateDir = join(outDir, 'auto-private');
    mkdirSync(privateDir, { recursive: true, mode: 0o700 });
    routeFile = join(privateDir, `${workerId}.json`);
    env.ZAI_AUTO_ROUTE_FILE = routeFile;
  }

  // Wire PolyGate's AI Judge (custom endpoint or local gateway OpenAI endpoint).
  const liveKeys = (settings.keys || []).filter(k => k.enabled !== false && (!k.expiresAt || k.expiresAt > Date.now()));
  const dynamicInternalKey = liveKeys.find(k => k.value === gatewayInternalKey)?.value || liveKeys[0]?.value || (settings.keys?.length ? '' : gatewayInternalKey);
  const aiUrl = g.aiJudge?.url || gatewayLoopbackUrl;
  const aiKey = g.aiJudge?.url ? g.aiJudge.apiKey || '' : dynamicInternalKey || '';
  env.ZAI_CUSTOM_AI = g.aiJudge?.url ? '1' : '0';
  if (aiUrl) {
    if (g.aiJudge?.url) {
      env.ZAI_CUSTOM_AI = '1';
      env.ZAI_AI_URL = g.aiJudge.url;
      env.ZAI_AI_KEY = aiKey;
      env.ZAI_AI_MODEL = g.aiJudge.model || 'gpt-4o-mini';
    } else {
      env.ZAI_GATEWAY_URL = gatewayLoopbackUrl;
      env.ZAI_GATEWAY_KEY = aiKey;
      env.ZAI_GATEWAY_AI_MODEL = g.aiJudge?.model || 'GLM-5.3-Flash';
    }
  }

  const pwDir = playwrightBrowsersDir();
  if (pwDir) env.PLAYWRIGHT_BROWSERS_PATH = pwDir;

  const display = opts.browserDisplay || gOpts.browserDisplay || 'auto';
  const linuxHasDisplay = Boolean(process.env.DISPLAY || process.env.WAYLAND_DISPLAY);
  const linuxNoDisplay = process.platform === 'linux' && !linuxHasDisplay;
  // Manual captcha needs a window to drag the slider in, so it never runs
  // headless no matter what the display setting says (generator.py:4322).
  if (!manualCaptcha && display === 'headless') {
    env.ZAI_HEADLESS = '1';
  } else {
    env.ZAI_HEADLESS = '0';
  }

  let cmd = pythonExe;
  let args = ['-u', join(genDir, 'main.py'), '1'];
  if (process.platform === 'linux' && !manualCaptcha && env.ZAI_HEADLESS !== '1' && (display === 'virtual' || linuxNoDisplay)) {
    if (!Bun.which('xvfb-run')) {
      throw new GatewayError('xvfb-run is not installed on this Linux system. Install xvfb (e.g. sudo apt-get install -y xvfb) or switch Browser display to Headless.', 400);
    }
    cmd = 'xvfb-run';
    args = ['-a', pythonExe, ...args];
  } else if (manualCaptcha && linuxNoDisplay) {
    throw new GatewayError('Manual captcha needs a desktop display. Choose an automatic solver for a Linux server.', 400);
  }

  if (captchaMode === 'cards') {
    registerCaptchaWorker(workerId, {
      kind: opts.kind === 'autogen' ? 'autogen' : 'manual',
      ipSource: exit.exitLabel || exit.ipSource,
      proxyUsed: redactError(exit.rawProxy || 'direct'),
    });
  }

  const info: WorkerInfo = {
    id: workerId,
    kind: opts.kind || 'manual',
    status: 'running',
    startedAt: Date.now(),
    finishedAt: 0,
    exitCode: null,
    ipSource: exit.ipSource,
    ...(exit.exitLabel ? { exitLabel: exit.exitLabel } : {}),
    proxyUsed: redactError(exit.rawProxy || 'direct'),
    imported: 0,
    starter: null,
    logs: [],
  };

  const entry = { info, logFile: env.ZAI_LOG_FILE, proc: undefined as ChildProcess | undefined, timer: undefined as ReturnType<typeof setTimeout> | undefined, stopRequested: false, timedOut: false, abort: new AbortController() };
  workers.set(workerId, entry);
  trimWorkerHistory();

  let effectiveTimeoutSeconds = opts.timeoutSeconds && opts.timeoutSeconds > 0 ? opts.timeoutSeconds : 0;
  const graceSeconds = opts.postCaptchaGraceSeconds ?? POST_CAPTCHA_GRACE_SECONDS;
  let graceGranted = false;
  let deadlineAt = effectiveTimeoutSeconds > 0 ? Date.now() + effectiveTimeoutSeconds * 1000 : 0;
  const proc = spawn(cmd, args, { cwd: genDir, env, windowsHide: true, detached: process.platform !== 'win32' });
  entry.proc = proc;
  const armTimer = (ms: number) => {
    if (entry.timer) clearTimeout(entry.timer);
    entry.timer = setTimeout(() => {
      if (entry.timedOut || entry.stopRequested) return;
      entry.timedOut = true;
      info.logs.push(`[timeout] Attempt timed out after ${effectiveTimeoutSeconds}s (increase Attempt Timeout in Auto Generate settings if needed).`);
      if (info.logs.length > MAX_LOGS) info.logs.shift();
      entry.abort.abort(new Error('Generator worker timed out'));
      stopProcessTree(proc);
    }, Math.max(1, ms));
    entry.timer.unref?.();
  };
  let scriptResult: { category?: string; email?: string } = {};
  let inboxRejected = false;
  const pushLine = (raw: string) => {
    const line = raw.replace(/\u001b\[[0-9;?]*[ -/]*[@-~]/g, '').trimEnd();
    if (line.startsWith('AUTO_GENERATE_RESULT ')) {
      try {
        const parsed = JSON.parse(line.slice('AUTO_GENERATE_RESULT '.length));
        if (parsed && typeof parsed === 'object') {
          scriptResult = { category: typeof parsed.category === 'string' ? parsed.category : undefined, email: typeof parsed.email === 'string' ? parsed.email : undefined };
          if (scriptResult.email) info.email = scriptResult.email;
        }
      } catch { /* ignore malformed diagnostic output */ }
    }
    const clean = redactError(line.replace(JWT_LINE_RE, '$1:[redacted]:[redacted]'), 800);
    if (!clean) return;
    info.logs.push(clean);
    if (info.logs.length > MAX_LOGS) info.logs.shift();
    if (!graceGranted && effectiveTimeoutSeconds > 0 && graceSeconds > 0 && !entry.timedOut && !entry.stopRequested && POST_CAPTCHA_LINE_RE.test(clean)) {
      graceGranted = true;
      const remainingMs = Math.max(0, deadlineAt - Date.now());
      const graceMs = graceSeconds * 1000;
      if (remainingMs < graceMs) {
        const extraSec = Math.ceil((graceMs - remainingMs) / 1000);
        effectiveTimeoutSeconds += extraSec;
        deadlineAt = Date.now() + graceMs;
        armTimer(graceMs);
        info.logs.push(`[timeout] Captcha solved — extended attempt timeout by +${extraSec}s so signup and email verification can finish.`);
        if (info.logs.length > MAX_LOGS) info.logs.shift();
        opts.onTimeoutExtended?.(deadlineAt);
      }
    }
    if (clean.includes('EMAIL_DOMAIN_BLOCKED')) {
      info.category = 'email_domain_blocked';
      const domain = /@([A-Za-z0-9.-]+)/.exec(line)?.[1] || info.email?.split('@')[1];
      if (domain) markDomainBlocked(domain);
    }
    // The inbox answered 401/403/404/503: the secret is wrong or the Mail
    // Worker was removed from Cloudflare. The child would poll for 90 s and
    // then give up; stop it now and send the user back to Email setup.
    const inbox = INBOX_REJECTED_RE.exec(clean);
    if (inbox && !inboxRejected) {
      inboxRejected = true;
      invalidateInbox(`worker ${workerId} got HTTP ${inbox[1]} from the inbox`);
      info.logs.push(`Inbox rejected the request (HTTP ${inbox[1]}). Your Mail Worker was removed or its secret changed. Stopped this worker; open Email setup, redeploy or re-test the inbox, then start again.`);
      notify('Email setup needs attention', `The signup inbox answered HTTP ${inbox[1]}. Redeploy or re-test the Mail Worker in Email setup before generating again.`, 'error');
      entry.abort.abort(new Error('Signup inbox rejected the request'));
      if (entry.timer) clearTimeout(entry.timer);
      stopProcessTree(proc);
    }
    readWorkerLine(info, clean);
  };

  let outBuf = '';
  let errBuf = '';
  proc.stdout?.on('data', (chunk: Buffer) => {
    outBuf += chunk.toString('utf8');
    const lines = outBuf.split(/\r?\n/);
    outBuf = lines.pop() || '';
    for (const l of lines) pushLine(l);
  });
  proc.stderr?.on('data', (chunk: Buffer) => {
    errBuf += chunk.toString('utf8');
    const lines = errBuf.split(/\r?\n/);
    errBuf = lines.pop() || '';
    for (const l of lines) pushLine('[stderr] ' + l);
  });

  if (effectiveTimeoutSeconds > 0) armTimer(effectiveTimeoutSeconds * 1000);

  const done = new Promise<WorkerInfo>(resolveDone => {
    let launchError = false;
    let settled = false;
    const finish = async (code: number | null) => {
      if (settled) return;
      settled = true;
      clearWorkerCaptchaCards(workerId);
      try {
      if (outBuf) pushLine(outBuf);
      if (errBuf) pushLine('[stderr] ' + errBuf);
      info.exitCode = code;
      const row = accountRows(join(outDir, 'results', `accounts${workerId}.txt`)).at(-1);
      if (row) { info.email = row.email; info.password = row.password; }
      const rec = row ? readPlanRecords(outDir, workerId).get(row.email) : undefined;
      if (rec) {
        if (typeof rec.starter === 'boolean') info.starter = rec.starter;
        if (rec.start_plan) info.startPlan = true;
        if (rec.global_build) info.globalBuild = true;
        if (rec.giveaway500) info.giveaway500 = true;
      }
      const cancelled = () => entry.stopRequested || entry.timedOut;
      if (inboxRejected) info.category = 'mail_error';
      else if (cancelled()) info.category = entry.timedOut ? 'timeout' : 'stopped';
      else if (launchError) info.category = 'launch_failed';
      else if (info.category === 'email_domain_blocked') { /* preserve */ }
      else if (code !== 0) info.category = 'failed';
      else if (opts.kind === 'autogen' && scriptResult.category !== 'generated') info.category = scriptResult.category || 'failed';
      else if (row && (info.starter !== false || info.startPlan || info.giveaway500)) {
        let proxy = '';
        if (opts.kind === 'autogen') {
          const metadata = JSON.parse(readFileSync(routeFile, 'utf8'));
          if (typeof metadata?.proxy !== 'string' || (env.ZAI_ROUTE_POLICY === 'proxy' && !metadata.proxy)
            || (env.ZAI_ROUTE_POLICY === 'direct' && metadata.proxy)) throw new Error('Worker route verification missing');
          proxy = metadata.proxy;
        }
        const result = await registerGeneratedAccount(row, { auto: opts.kind === 'autogen', hinted: !!(info.starter || info.startPlan), proxy, cancelled,
          signal: entry.abort.signal, attemptId: workerId, onRegistered: opts.onRegistered });
        info.category = result.category;
        if (result.category === 'qualified') { info.imported = 1; info.accountId = result.accountId; }
      } else info.category = opts.kind === 'autogen' ? 'no_plan' : classifyFailure(info.logs, false, false);

      if (info.imported > 0 && opts.kind !== 'autogen') {
        logEvent('info', 'zai-generator', `Generator worker ${workerId} imported ${info.imported} account(s)`);
        notify('Z.ai account generated', `Imported ${info.imported} account(s) into the Z.ai Pool.`, 'success');
      }
      } catch {
        info.category = 'registration_error';
      } finally {
        if (entry.timer) clearTimeout(entry.timer);
        if (routeFile) try { unlinkSync(routeFile); } catch { /* already absent */ }
        // main.py removes per-account profiles on normal exits. Clean the
        // process profile and any worker-scoped profiles left by a killed run.
        removeWorkerProfiles(outDir, workerId);
        // Keep debug screenshots and full worker logs bounded across long runs.
        pruneGeneratorArtifacts(outDir);
        try {
          for (const line of readFileSync(join(outDir, 'blocked_domains.txt'), 'utf8').split(/\r?\n/)) {
            if (line.trim()) markDomainBlocked(line.split('\t')[0]);
          }
        } catch { /* no rejected domains */ }
        if (entry.stopRequested || entry.timedOut) info.category = entry.timedOut ? 'timeout' : 'stopped';
        info.status = entry.stopRequested ? 'stopped' : (entry.timedOut || launchError || code !== 0) ? 'failed' : 'finished';
        info.finishedAt = Date.now();
        resolveDone({ ...info, logs: info.logs.slice(-80) });
      }
    };
    proc.once('error', err => {
      launchError = true;
      pushLine('[spawn-error] ' + String(err?.message || err));
      void finish(-1);
    });
    proc.once('close', code => { void finish(code); });
  });

  return { worker: { ...info, logs: info.logs.slice(-100) }, done };
}

export function stopGeneratorWorker(workerId?: string, opts?: { timedOut?: boolean; timeoutSeconds?: number }): { stopped: number } {
  let stopped = 0;
  for (const [id, entry] of workers) {
    if (workerId && id !== workerId) continue;
    if (entry.info.status === 'running' && entry.proc) {
      if (opts?.timedOut) {
        entry.timedOut = true;
        if (!entry.info.logs.some(l => l.startsWith('[timeout] Attempt timed out'))) {
          entry.info.logs.push(`[timeout] Attempt timed out after ${opts.timeoutSeconds || '?'}s (increase Attempt Timeout in Auto Generate settings if needed).`);
          if (entry.info.logs.length > MAX_LOGS) entry.info.logs.shift();
        }
      } else {
        entry.stopRequested = true;
      }
      entry.abort.abort(new Error(opts?.timedOut ? 'Generator worker timed out' : 'Generator worker stopped'));
      if (entry.timer) clearTimeout(entry.timer);
      clearWorkerCaptchaCards(id);
      stopProcessTree(entry.proc);
      stopped++;
    }
  }
  return { stopped };
}

/** Drop one finished worker from the board. Running workers must be killed first. */
export function removeGeneratorWorker(workerId: string): { removed: number } {
  const entry = workers.get(workerId);
  if (!entry || entry.info.status === 'running') return { removed: 0 };
  workers.delete(workerId);
  return { removed: 1 };
}

/** Clear every finished worker, leaving running ones in place. */
export function clearFinishedWorkers(kind?: 'manual' | 'autogen'): { removed: number } {
  let removed = 0;
  for (const [id, entry] of workers) {
    if (entry.info.status !== 'running' && (!kind || entry.info.kind === kind)) { workers.delete(id); removed++; }
  }
  return { removed };
}
