import { spawn, spawnSync, type ChildProcess } from 'node:child_process';
import { randomInt, randomUUID } from 'node:crypto';
import { mkdirSync, rmSync } from 'node:fs';
import { join } from 'node:path';
import type { Provider, QwenExitSource, QwenMailProvider, Route, TempMailLolSettings, TempTfSettings } from '../../types';
import { baseScript, browserArgs, identityLogLine, makeIdentity, noiseScript, proxyHost } from '../../browser-identity';
import { requireChromium } from '../../browser';
import { DEEPAI_CLEAN_ROUTE_ID } from '../deepai/proxies';
import { logEvent } from '../../logbook';
import { notify } from '../../notifications';
import { pickPoolProxy, poolSummary } from '../../pool';
import { psiphonRegionsReady, psiphonVirtualRoute } from '../../psiphon';
import { GatewayError } from '../../queue';
import { cancelLogin, pollLogin, startLogin } from './auth';
import { auxHttpSender } from '../native-transport';
import {
  normalizeTempMailLolSettings, pollTempMailLolVerification, publicTempMailLolSettings,
  sanitizeTempMailLolPrefix, tempMailLolCreateInbox, tempMailLolDeleteInbox,
} from '../../tempmail-lol';
import { normalizeTempTfSettings, pollTempTfVerification, tempTfNewEmail } from '../../temptf';
import { isMailReady, pollVerificationCode, pollVerificationLink, usableMailDomains, withMailScope } from '../zai/mail';

const qwenMailReady = () => withMailScope('qwenwork', () => isMailReady());
const qwenUsableDomains = () => withMailScope('qwenwork', () => usableMailDomains());
const qwenPollCode = (email: string, opts: Parameters<typeof pollVerificationCode>[1]) => withMailScope('qwenwork', () => pollVerificationCode(email, opts));
const qwenPollLink = (email: string, opts: Parameters<typeof pollVerificationLink>[1]) => withMailScope('qwenwork', () => pollVerificationLink(email, opts));
import { persist, redactError, settings, providerData, qwenGeneratorPolicy } from '../../state';
import {
  normalizeQwenSourcesPolicy,
  parsePlaywrightProxyPolicy,
  qwenPageLooksRealPolicy,
  trustedVerificationLinkPolicy,
} from './generator-policy';
import { surfsharkRegionsReady, surfsharkVirtualRoute } from '../../surfshark';
import { networkFetch, usableProxy } from '../../transport';
import { warpTarget } from '../../warp';
import { markZaiProxyOutcome, pickZaiSignupProxy, zaiProxyStatus } from '../zai/proxies';

export const QWEN_SITE = 'https://qwenwork.ai/';
const MAX_LOGS = 200;
const MAX_HISTORY = 50;
const POLL_MS = 3000;
const STEP_COOLDOWN_MS = 3500;
const BATCH_STAGGER_MS = 1200;

function pollInterval(): number {
  const configured = Number(process.env.POLYGATE_QWEN_SIGNUP_POLL_MS);
  return configured > 0 ? configured : POLL_MS;
}

const FIRST_NAMES = [
  'James', 'Mary', 'Robert', 'Patricia', 'John', 'Jennifer', 'Michael', 'Linda',
  'David', 'Elizabeth', 'William', 'Barbara', 'Richard', 'Susan', 'Joseph', 'Jessica',
  'Thomas', 'Sarah', 'Charles', 'Karen', 'Christopher', 'Nancy', 'Daniel', 'Margaret',
  'Matthew', 'Lisa', 'Anthony', 'Betty', 'Mark', 'Sandra', 'Donald', 'Ashley',
  'Steven', 'Kimberly', 'Paul', 'Emily', 'Andrew', 'Donna', 'Joshua', 'Michelle',
  'Kenneth', 'Carol', 'Kevin', 'Amanda', 'Brian', 'Dorothy', 'George', 'Melissa',
  'Edward', 'Deborah', 'Ronald', 'Stephanie', 'Timothy', 'Rebecca', 'Jason', 'Sharon',
  'Jeffrey', 'Laura', 'Ryan', 'Cynthia', 'Jacob', 'Kathleen', 'Gary', 'Amy',
  'Nicholas', 'Shirley', 'Eric', 'Angela', 'Jonathan', 'Helen', 'Stephen', 'Anna',
  'Larry', 'Brenda', 'Justin', 'Pamela', 'Scott', 'Nicole', 'Brandon', 'Emma',
  'Benjamin', 'Samantha', 'Samuel', 'Katherine', 'Gregory', 'Christine', 'Frank', 'Debra',
  'Alexander', 'Rachel', 'Raymond', 'Catherine', 'Patrick', 'Carolyn', 'Jack', 'Janet',
  'Dennis', 'Ruth', 'Jerry', 'Maria', 'Tyler', 'Heather', 'Aaron', 'Diane',
  'Henry', 'Virginia', 'Douglas', 'Julie', 'Jose', 'Joyce', 'Peter', 'Victoria',
  'Adam', 'Olivia', 'Nathan', 'Kelly', 'Zachary', 'Christina', 'Walter', 'Lauren',
  'Kyle', 'Joan', 'Harold', 'Evelyn', 'Carl', 'Judith', 'Arthur', 'Andrea',
  'Gerald', 'Hannah', 'Roger', 'Megan', 'Keith', 'Cheryl', 'Jeremy', 'Jacqueline',
  'Terry', 'Martha', 'Lawrence', 'Gloria', 'Sean', 'Teresa', 'Christian', 'Ann',
  'Ethan', 'Sara', 'Austin', 'Madison', 'Joe', 'Frances', 'Albert', 'Kathryn',
  'Jesse', 'Janice', 'Willie', 'Jean', 'Billy', 'Abigail', 'Bryan', 'Alice',
  'Bruce', 'Judy', 'Jordan', 'Sophia', 'Dylan', 'Grace', 'Noah', 'Denise',
  'Alan', 'Amber', 'Ralph', 'Doris', 'Gabriel', 'Marilyn', 'Logan', 'Danielle',
  'Wayne', 'Beverly', 'Vincent', 'Isabella', 'Eugene', 'Theresa', 'Randy', 'Diana',
  'Harry', 'Natalie', 'Philip', 'Brittany', 'Louis', 'Charlotte', 'Bobby', 'Marie',
  'Johnny', 'Kayla', 'Mason', 'Alexis', 'Eduardo', 'Lori',
];

const LAST_NAMES = [
  'Smith', 'Johnson', 'Williams', 'Brown', 'Jones', 'Garcia', 'Miller', 'Davis',
  'Rodriguez', 'Martinez', 'Hernandez', 'Lopez', 'Gonzalez', 'Wilson', 'Anderson',
  'Thomas', 'Taylor', 'Moore', 'Jackson', 'Martin', 'Lee', 'Perez', 'Thompson',
  'White', 'Harris', 'Sanchez', 'Clark', 'Ramirez', 'Lewis', 'Robinson', 'Walker',
  'Young', 'Allen', 'King', 'Wright', 'Scott', 'Torres', 'Nguyen', 'Hill',
  'Flores', 'Green', 'Adams', 'Nelson', 'Baker', 'Hall', 'Rivera', 'Campbell',
  'Mitchell', 'Carter', 'Roberts', 'Gomez', 'Phillips', 'Evans', 'Turner', 'Diaz',
  'Parker', 'Cruz', 'Edwards', 'Collins', 'Reyes', 'Stewart', 'Morris', 'Morales',
  'Murphy', 'Cook', 'Rogers', 'Gutierrez', 'Ortiz', 'Morgan', 'Cooper', 'Peterson',
  'Bailey', 'Reed', 'Kelly', 'Howard', 'Ramos', 'Kim', 'Cox', 'Ward',
  'Richardson', 'Watson', 'Brooks', 'Chavez', 'Wood', 'James', 'Bennett', 'Gray',
  'Mendoza', 'Ruiz', 'Hughes', 'Price', 'Alvarez', 'Castillo', 'Sanders', 'Patel',
  'Myers', 'Long', 'Ross', 'Foster', 'Jimenez', 'Powell', 'Jenkins', 'Perry',
  'Russell', 'Sullivan', 'Bell', 'Coleman', 'Butler', 'Henderson', 'Barnes', 'Gonzales',
  'Fisher', 'Vasquez', 'Simmons', 'Romero', 'Jordan', 'Patterson', 'Alexander', 'Hamilton',
  'Graham', 'Reynolds', 'Griffin', 'Wallace', 'Moreno', 'West', 'Cole', 'Hayes',
  'Bryant', 'Herrera', 'Gibson', 'Ellis', 'Tran', 'Medina', 'Aguilar', 'Stevens',
  'Murray', 'Ford', 'Castro', 'Marshall', 'Owens', 'Harrison', 'Fernandez', 'Mcdonald',
  'Woods', 'Washington', 'Kennedy', 'Wells', 'Vargas', 'Henry', 'Chen', 'Freeman',
  'Webb', 'Tucker', 'Guzman', 'Burns', 'Crawford', 'Olson', 'Simpson', 'Porter',
  'Hunter', 'Gordon', 'Mendez', 'Silva', 'Shaw', 'Snyder', 'Mills', 'Pearson',
];

export function generateHumanName(): string {
  return `${FIRST_NAMES[randomInt(FIRST_NAMES.length)]} ${LAST_NAMES[randomInt(LAST_NAMES.length)]}`;
}

export function generateEmailLocal(name: string): string {
  let parts = String(name || '').split(/\s+/).map(p => p.toLowerCase().replace(/[^a-z0-9]/g, '')).filter(Boolean);
  if (parts.length < 2) {
    parts = generateHumanName().split(/\s+/).map(p => p.toLowerCase().replace(/[^a-z0-9]/g, '')).filter(Boolean);
  }
  const first = parts[0], last = parts[parts.length - 1];
  const bands = [[10, 100], [100, 1000], [1000, 10000]] as const;
  const [lo, hi] = bands[randomInt(bands.length)];
  const num = randomInt(lo, hi);
  const formats = [
    `${first}.${last}${num}`,
    `${first}${last}${num}`,
    `${first}_${last}${num}`,
    `${first[0]}${last}${num}`,
    `${first}.${last[0]}${num}`,
    `${last}.${first}${num}`,
  ];
  const local = formats[randomInt(formats.length)].replace(/[^a-z0-9._]/g, '').slice(0, 40).replace(/^[._]+|[._]+$/g, '');
  return local || `${first}${num}`;
}

export function generatePassword(length = 16): string {
  const upper = 'ABCDEFGHJKLMNPQRSTUVWXYZ';
  const lower = 'abcdefghijkmnopqrstuvwxyz';
  const digits = '23456789';
  const symbols = '!@#$%&*';
  const all = upper + lower + digits + symbols;
  const chars = [
    upper[randomInt(upper.length)],
    lower[randomInt(lower.length)],
    digits[randomInt(digits.length)],
    symbols[randomInt(symbols.length)],
  ];
  while (chars.length < length) chars.push(all[randomInt(all.length)]);
  for (let i = chars.length - 1; i > 0; i--) {
    const j = randomInt(i + 1);
    [chars[i], chars[j]] = [chars[j], chars[i]];
  }
  return chars.join('');
}

export function generateSignupCredentials(preferredDomain?: string): { name: string; email: string; password: string; domain: string } {
  const domains = qwenUsableDomains();
  if (!qwenMailReady() || !domains.length) {
    throw new GatewayError('Configure and verify your Cloudflare mail inbox (QwenWork → Email setup) before auto-generating QwenWork emails.', 409);
  }
  const cleanPref = String(preferredDomain || '').trim().toLowerCase();
  const domain = cleanPref && domains.includes(cleanPref) ? cleanPref : domains[randomInt(domains.length)];
  const name = generateHumanName();
  return { name, email: `${generateEmailLocal(name)}@${domain}`, password: generatePassword(), domain };
}

export type SignupState = 'starting' | 'waiting' | 'captcha' | 'complete' | 'failed' | 'cancelled';

export type SignupJob = {
  id: string;
  kind: 'manual' | 'autogen';
  mailProvider?: QwenMailProvider;
  state: SignupState;
  source: QwenExitSource;
  exitLabel: string;
  name: string;
  email: string;
  autoCredentials: boolean;
  message: string;
  logs: string[];
  startedAt: number;
  finishedAt: number;
  uid?: string;
};

export type SignupOptions = {
  source?: QwenExitSource;
  sources?: QwenExitSource[];
  vpnMode?: 'spread' | 'single';
  vpnPick?: string;
  proxy?: string;
  mailProvider?: QwenMailProvider;
  domain?: string;
  name?: string;
  email?: string;
  password?: string;
  autoCredentials?: boolean;
  timeoutMinutes?: number;
  headless?: boolean;
  kind?: 'manual' | 'autogen';
  allowConcurrent?: boolean;
  onDone?: (job: SignupJob) => void;
};

export type SignupDriver = {
  launch(opts: {
    executablePath: string;
    profileDir: string;
    headless: boolean;
    args: string[];
    proxy?: { server: string; username?: string; password?: string };
    viewport: { width: number; height: number };
    userAgent: string;
    locale: string;
    timezoneId: string;
    initScripts: string[];
    signal?: AbortSignal;
  }): Promise<SignupContext>;
  geo?: (url: string, init?: RequestInit) => Promise<Response>;
};

export type SignupContext = {
  newPage(): Promise<SignupPage>;
  close(): Promise<void>;
};

export type SignupPage = {
  goto(url: string, opts?: { waitUntil?: string; timeout?: number }): Promise<unknown>;
  evaluate(fn: (...args: any[]) => any, arg?: unknown): Promise<any>;
};

let driver: SignupDriver | undefined;
export function setSignupDriver(d?: SignupDriver): void { driver = d; }

/** Kill the spawned Chromium process and all child renderer/GPU processes immediately. */
function killProcessTree(proc: ChildProcess | undefined): void {
  if (!proc?.pid) return;
  if (process.platform === 'win32') {
    const taskkill = join(process.env.SystemRoot || 'C:\\Windows', 'System32', 'taskkill.exe');
    const killed = spawnSync(taskkill, ['/pid', String(proc.pid), '/T', '/F'], { windowsHide: true, stdio: 'ignore', timeout: 5000 });
    if (!killed.error && killed.status === 0) return;
  } else {
    try { process.kill(-proc.pid, 'SIGKILL'); return; } catch { /* fall through */ }
  }
  try { proc.kill('SIGKILL'); } catch { /* already exited */ }
}

async function waitForCdpPort(proc: ChildProcess, signal?: AbortSignal): Promise<number> {
  return await new Promise<number>((resolve, reject) => {
    let settled = false;
    let buf = '';
    const fail = (err: Error) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      signal?.removeEventListener('abort', onAbort);
      proc.stderr?.off('data', onData);
      proc.off('exit', onExit);
      proc.off('error', onError);
      reject(err);
    };
    const onAbort = () => fail(new DOMException('Aborted', 'AbortError') as unknown as Error);
    const onError = (e: Error) => fail(e);
    const onExit = (code: number | null) => fail(new Error(`Chromium exited before CDP was ready (code ${code ?? '?'}).`));
    const onData = (chunk: Buffer) => {
      buf = (buf + chunk.toString('utf8')).slice(-8192);
      const match = /DevTools listening on ws:\/\/127\.0\.0\.1:(\d+)\//.exec(buf);
      if (match && !settled) {
        settled = true;
        clearTimeout(timer);
        signal?.removeEventListener('abort', onAbort);
        proc.stderr?.off('data', onData);
        proc.off('exit', onExit);
        proc.off('error', onError);
        resolve(Number(match[1]));
      }
    };
    const timer = setTimeout(() => fail(new Error('Chromium CDP startup timed out after 25s.')), 25_000);
    signal?.addEventListener('abort', onAbort, { once: true });
    proc.stderr?.on('data', onData);
    proc.once('exit', onExit);
    proc.once('error', onError);
  });
}

async function findPageTargetUrl(port: number, signal?: AbortSignal): Promise<string> {
  const deadline = Date.now() + 5000;
  while (Date.now() < deadline) {
    if (signal?.aborted) throw new DOMException('Aborted', 'AbortError');
    try {
      const list = await fetch(`http://127.0.0.1:${port}/json/list`, { signal: AbortSignal.timeout(1500) }).then(r => r.json()) as any[];
      const page = Array.isArray(list) ? list.find(t => t?.type === 'page' && t?.webSocketDebuggerUrl) : undefined;
      if (page?.webSocketDebuggerUrl) return String(page.webSocketDebuggerUrl);
    } catch { /* retry until ready */ }
    await new Promise(r => setTimeout(r, 100));
  }
  const created = await fetch(`http://127.0.0.1:${port}/json/new?about:blank`, { method: 'PUT', signal: AbortSignal.timeout(2000) }).then(r => r.json()) as any;
  if (!created?.webSocketDebuggerUrl) throw new Error('Chromium did not expose a debuggable page target.');
  return String(created.webSocketDebuggerUrl);
}

/**
 * Native CDP WebSocket driver: avoids Playwright's `--remote-debugging-pipe` stdio hang on Windows under Bun
 * while applying full browser fingerprinting and guaranteeing process-tree cleanup on Stop/Cancel.
 */
async function chromiumDriver(routeId: string): Promise<SignupDriver> {
  return {
    async launch(opts) {
      if (opts.signal?.aborted) throw new DOMException('Aborted', 'AbortError');
      const baseArgs = process.platform === 'win32'
        ? opts.args.filter(a => a !== '--disable-setuid-sandbox')
        : opts.args;
      const args = [
        ...baseArgs,
        '--no-default-browser-check',
        '--disable-infobars',
        '--noerrdialogs',
        '--test-type=',
        `--user-data-dir=${opts.profileDir}`,
        '--remote-debugging-port=0',
        `--user-agent=${opts.userAgent}`,
        `--lang=${opts.locale}`,
        `--window-size=${opts.viewport.width},${opts.viewport.height}`,
        ...(opts.proxy?.server ? [`--proxy-server=${opts.proxy.server}`] : []),
        'about:blank',
      ];
      const proc = spawn(opts.executablePath, args, {
        stdio: ['ignore', 'ignore', 'pipe'],
        windowsHide: opts.headless,
        detached: process.platform !== 'win32',
      });

      let ws: WebSocket | undefined;
      let closed = false;
      const pendingCalls = new Map<number, { resolve: (v: any) => void; reject: (e: any) => void; timer: ReturnType<typeof setTimeout> }>();
      const eventListeners = new Map<string, Set<(params: any) => void>>();
      const closeAll = async () => {
        if (closed) return;
        closed = true;
        opts.signal?.removeEventListener('abort', abortKill);
        for (const [id, entry] of pendingCalls.entries()) {
          clearTimeout(entry.timer);
          pendingCalls.delete(id);
          entry.reject(new Error('Browser closed.'));
        }
        eventListeners.clear();
        try { ws?.close(); } catch {}
        killProcessTree(proc);
        await new Promise(r => setTimeout(r, 100));
      };
      const abortKill = () => { void closeAll(); };
      opts.signal?.addEventListener('abort', abortKill, { once: true });

      try {
        const port = await waitForCdpPort(proc, opts.signal);
        const wsUrl = await findPageTargetUrl(port, opts.signal);
        ws = new WebSocket(wsUrl);
        await new Promise<void>((resolve, reject) => {
          const timer = setTimeout(() => reject(new Error('CDP WebSocket connection timed out.')), 10_000);
          ws!.onopen = () => { clearTimeout(timer); resolve(); };
          ws!.onerror = () => { clearTimeout(timer); reject(new Error('CDP WebSocket connection failed.')); };
          ws!.onclose = () => { clearTimeout(timer); reject(new Error('CDP WebSocket closed during connect.')); };
        });

        let nextId = 1;
        ws.onmessage = ev => {
          let msg: any;
          try { msg = JSON.parse(String(ev.data)); } catch { return; }
          if (msg.id) {
            const entry = pendingCalls.get(msg.id);
            if (!entry) return;
            clearTimeout(entry.timer);
            pendingCalls.delete(msg.id);
            if (msg.error) entry.reject(new Error(msg.error.message || 'CDP command failed'));
            else entry.resolve(msg.result);
            return;
          }
          if (msg.method) {
            const handlers = eventListeners.get(msg.method);
            if (handlers) for (const fn of [...handlers]) fn(msg.params);
          }
        };
        ws.onclose = () => {
          for (const [id, entry] of pendingCalls.entries()) {
            clearTimeout(entry.timer);
            pendingCalls.delete(id);
            entry.reject(new Error('Browser connection closed.'));
          }
        };

        const send = (method: string, params: Record<string, unknown> = {}, timeoutMs = 15_000) =>
          new Promise<any>((resolve, reject) => {
            if (!ws || ws.readyState !== WebSocket.OPEN) return reject(new Error('Browser connection is not open.'));
            const id = nextId++;
            const timer = setTimeout(() => {
              pendingCalls.delete(id);
              reject(new Error(`CDP timeout waiting for ${method}`));
            }, timeoutMs);
            pendingCalls.set(id, { resolve, reject, timer });
            ws.send(JSON.stringify({ id, method, params }));
          });

        const onceEvent = (method: string, timeoutMs: number) =>
          new Promise<void>(resolve => {
            let set = eventListeners.get(method);
            if (!set) { set = new Set(); eventListeners.set(method, set); }
            const done = () => { clearTimeout(timer); set!.delete(handler); resolve(); };
            const handler = () => done();
            const timer = setTimeout(done, timeoutMs);
            set.add(handler);
          });

        await send('Page.enable');
        for (const script of opts.initScripts) {
          await send('Page.addScriptToEvaluateOnNewDocument', { source: script });
        }
        await send('Emulation.setDeviceMetricsOverride', {
          width: opts.viewport.width, height: opts.viewport.height, deviceScaleFactor: 1, mobile: false,
        }).catch(() => {});
        await send('Emulation.setUserAgentOverride', {
          userAgent: opts.userAgent, acceptLanguage: opts.locale, platform: 'Win32',
        }).catch(() => {});
        await send('Emulation.setTimezoneOverride', { timezoneId: opts.timezoneId }).catch(() => {});
        await send('Emulation.setLocaleOverride', { locale: opts.locale }).catch(() => {});

        if (opts.proxy?.username) {
          let authSet = eventListeners.get('Fetch.authRequired');
          if (!authSet) { authSet = new Set(); eventListeners.set('Fetch.authRequired', authSet); }
          authSet.add(params => {
            if (!params?.requestId) return;
            void send('Fetch.continueWithAuth', {
              requestId: params.requestId,
              authChallengeResponse: {
                response: 'ProvideCredentials',
                username: opts.proxy!.username!,
                password: opts.proxy!.password || '',
              },
            }).catch(() => {});
          });
          let pausedSet = eventListeners.get('Fetch.requestPaused');
          if (!pausedSet) { pausedSet = new Set(); eventListeners.set('Fetch.requestPaused', pausedSet); }
          pausedSet.add(params => {
            if (!params?.requestId) return;
            void send('Fetch.continueRequest', { requestId: params.requestId }).catch(() => {});
          });
          await send('Fetch.enable', { handleAuthRequests: true }).catch(() => {});
        }

        const page: SignupPage = {
          async goto(url, gotoOpts) {
            const timeout = gotoOpts?.timeout ?? 30_000;
            const domLoaded = onceEvent('Page.domContentEventFired', timeout);
            const nav = await send('Page.navigate', { url }, timeout);
            if (nav?.errorText) throw new Error(nav.errorText);
            await domLoaded;
            return nav;
          },
          async evaluate(fn, arg) {
            const expr = `(${fn.toString()})(${arg === undefined ? '' : JSON.stringify(arg)})`;
            const res = await send('Runtime.evaluate', { expression: expr, returnByValue: true, awaitPromise: true }, 15_000);
            if (res?.exceptionDetails) {
              throw new Error(res.exceptionDetails.exception?.description || res.exceptionDetails.text || 'Page evaluation failed');
            }
            return res?.result?.value;
          },
        };

        return {
          newPage: async () => page,
          close: closeAll,
        };
      } catch (err) {
        await closeAll();
        throw err;
      }
    },
    geo: (url, init) => {
      const geoUrl = String(url);
      const geoHeaders = init?.headers ? Object.fromEntries(new Headers(init.headers)) : {};
      return networkFetch(
        url,
        { ...(init as any), polygateQuiet: true },
        routeId,
        auxHttpSender(geoUrl, 'geoLookup', { headers: geoHeaders }),
      );
    },
  };
}

export type ResolvedQwenExit = {
  source: QwenExitSource;
  key: string;
  exitLabel: string;
  rawProxy: string;
  poolSource?: 'polygate' | 'zai';
};

export function qwenExitSummary() {
  const psiphon = psiphonRegionsReady().map(r => r.region);
  const surfshark = surfsharkRegionsReady().map(r => r.region);
  const routes = settings.routes.filter(r => !r.ephemeral && r.enabled && r.kind === 'proxy' && r.id !== 'proxy-pool' && r.id !== DEEPAI_CLEAN_ROUTE_ID && r.url).map(r => ({ id: r.id, name: r.name }));
  const polyPool = settings.routes.find(r => r.id === 'proxy-pool' && r.enabled) ? poolSummary() : undefined;
  const poolCount = Math.max(polyPool?.ready || 0, zaiProxyStatus({}).verifiedCount);
  const warpReady = Boolean(warpTarget(undefined, true));
  return { psiphon, surfshark, routes, poolCount, warpReady };
}

const VALID_SOURCES = new Set<QwenExitSource>(['psiphon', 'surfshark', 'routes', 'pool', 'warp', 'direct', 'pin']);
const exitHistory = { last: '' };

function normalizeSources(opts: Pick<SignupOptions, 'source' | 'sources'>): QwenExitSource[] {
  const res = normalizeQwenSourcesPolicy(opts.source, opts.sources, qwenGeneratorPolicy);
  if (!res.ok) throw new GatewayError(res.error, 400);
  return res.sources as QwenExitSource[];
}

export async function resolveQwenExit(
  sources: QwenExitSource[],
  opts: { pinnedProxy?: string; vpnMode?: 'spread' | 'single'; vpnPick?: string; excludeKeys?: Set<string>; checkOnly?: boolean } = {}
): Promise<ResolvedQwenExit | null> {
  const choices: ResolvedQwenExit[] = [];
  for (const source of sources) {
    if (source === 'psiphon' || source === 'surfshark') {
      const rows = source === 'psiphon' ? psiphonRegionsReady() : surfsharkRegionsReady();
      for (const row of rows) {
        const route = source === 'psiphon' ? psiphonVirtualRoute(row.region) : surfsharkVirtualRoute(row.region);
        if (route?.url) {
          choices.push({ source, key: `${source}:${row.region}`, exitLabel: `${source === 'psiphon' ? 'Psiphon' : 'Surfshark'} · ${row.region}`, rawProxy: route.url });
        }
      }
    } else if (source === 'routes') {
      for (const r of settings.routes) {
        if (!r.ephemeral && r.enabled && r.kind === 'proxy' && r.id !== 'proxy-pool' && r.id !== DEEPAI_CLEAN_ROUTE_ID && r.url) {
          choices.push({ source: 'routes', key: `route:${r.id}`, exitLabel: r.name, rawProxy: r.url });
        }
      }
    } else if (source === 'warp') {
      const target = warpTarget(undefined, true);
      if (target) choices.push({ source: 'warp', key: `warp:${target.port}`, exitLabel: 'WARP', rawProxy: `socks5://${target.host}:${target.port}` });
    } else if (source === 'pool') {
      const polyPoolRoute = settings.routes.find(r => r.id === 'proxy-pool' && r.enabled);
      if (polyPoolRoute && (poolSummary().ready > 0 || poolSummary().clean > 0)) {
        if (opts.checkOnly) {
          choices.push({ source: 'pool', key: 'pool:polygate', exitLabel: 'Proxy pool', rawProxy: '', poolSource: 'polygate' });
        } else {
          const picked = await pickPoolProxy(polyPoolRoute);
          if (picked) {
            choices.push({ source: 'pool', key: `pool:${picked.url}`, exitLabel: `Proxy pool · ${proxyHost(picked.url) || 'proxy'}`, rawProxy: picked.url, poolSource: 'polygate' });
            continue;
          }
        }
      }
      if (zaiProxyStatus({}).verifiedCount > 0) {
        choices.push({ source: 'pool', key: 'pool:zai', exitLabel: 'Proxy pool', rawProxy: 'pool', poolSource: 'zai' });
      }
    } else if (source === 'direct') {
      choices.push({ source: 'direct', key: 'direct', exitLabel: 'Direct', rawProxy: '' });
    } else if (source === 'pin' && opts.pinnedProxy) {
      choices.push({ source: 'pin', key: `pin:${opts.pinnedProxy}`, exitLabel: 'Pinned proxy', rawProxy: opts.pinnedProxy.trim() });
    }
  }
  if (!choices.length) return null;

  let chosen: ResolvedQwenExit | undefined;
  if (opts.vpnMode === 'single' && opts.vpnPick) {
    chosen = choices.find(c => c.key === opts.vpnPick || c.key.split(':')[1] === opts.vpnPick);
  }
  if (!chosen) {
    const unusedByActive = opts.excludeKeys?.size ? choices.filter(c => !opts.excludeKeys!.has(c.key)) : choices;
    const pool = unusedByActive.length ? unusedByActive : choices;
    const nonLast = pool.filter(c => c.key !== exitHistory.last);
    const candidates = nonLast.length ? nonLast : pool;
    const bySource = [...new Set(candidates.map(c => c.source))];
    const pickedSource = bySource[randomInt(bySource.length)];
    const sourceChoices = candidates.filter(c => c.source === pickedSource);
    chosen = sourceChoices[randomInt(sourceChoices.length)];
  }
  exitHistory.last = chosen.key;

  if (!opts.checkOnly && chosen.source === 'pool' && chosen.poolSource === 'zai') {
    const picked = await pickZaiSignupProxy({ excludeUsed: true });
    if (!picked) return null;
    return { ...chosen, key: `pool:${picked}`, exitLabel: `Proxy pool · ${proxyHost(picked) || 'proxy'}`, rawProxy: picked };
  }
  return chosen;
}

type WorkerRecord = {
  job: SignupJob;
  abort: AbortController;
  context?: SignupContext;
  mailProvider: QwenMailProvider;
  inboxToken?: string;
  pendingVerification?: { code?: string; link?: string };
  routeId: string;
  exitKey: string;
  loginState: string;
  profileDir: string;
  poolProxy: string;
  poolSource?: 'polygate' | 'zai';
  timer: ReturnType<typeof setTimeout>;
  onDone?: (job: SignupJob) => void;
};

const workers = new Map<string, WorkerRecord>();
let batchCancelled = false;
let batchTasks = new Set<Promise<void>>();

const isTerminal = (state: SignupState) => state === 'complete' || state === 'failed' || state === 'cancelled';

function publicJob(j: SignupJob): SignupJob {
  return { ...j, logs: j.logs.slice(-60) };
}

export function listSignupWorkers(): SignupJob[] {
  return [...workers.values()].sort((a, b) => b.job.startedAt - a.job.startedAt).map(w => publicJob(w.job));
}

export function hasRunningWorker(): boolean {
  for (const w of workers.values()) {
    if (!isTerminal(w.job.state)) return true;
  }
  return false;
}

function activeExitKeys(): Set<string> {
  const keys = new Set<string>();
  for (const w of workers.values()) {
    if (!isTerminal(w.job.state) && w.exitKey) keys.add(w.exitKey);
  }
  return keys;
}

function pruneFinishedWorkers(): void {
  const finished = [...workers.values()].filter(w => isTerminal(w.job.state)).sort((a, b) => a.job.finishedAt - b.job.finishedAt);
  while (finished.length > MAX_HISTORY) {
    const oldest = finished.shift();
    if (oldest) workers.delete(oldest.job.id);
  }
}

export function qwenMailProvider(): QwenMailProvider {
  const m = settings.qwenwork?.mailProvider;
  return m === 'temptf' || m === 'tempmail_lol' ? m : 'cloudflare';
}

export function qwenTempTfSettings(): TempTfSettings {
  return normalizeTempTfSettings(settings.qwenwork?.temptf);
}

export function qwenTempMailLolSettings(): TempMailLolSettings {
  return normalizeTempMailLolSettings(settings.qwenwork?.tempmailLol);
}

export function publicQwenTempMailLolSettings() {
  return publicTempMailLolSettings(settings.qwenwork?.tempmailLol);
}

export function qwenTempMailLolReady(): boolean {
  return Boolean(qwenTempMailLolSettings().apiKey);
}

export function updateQwenMailProvider(patch: {
  mailProvider?: QwenMailProvider;
  temptf?: Partial<TempTfSettings>;
  tempmailLol?: Partial<TempMailLolSettings> & { clearApiKey?: boolean };
}) {
  const q = settings.qwenwork ??= { accounts: [], strategy: 'failover' };
  if (patch.mailProvider !== undefined) {
    if (patch.mailProvider !== 'cloudflare' && patch.mailProvider !== 'temptf' && patch.mailProvider !== 'tempmail_lol') {
      throw new GatewayError('Invalid QwenWork email provider.', 400);
    }
    q.mailProvider = patch.mailProvider;
  }
  if (patch.temptf !== undefined) {
    if (!patch.temptf || typeof patch.temptf !== 'object' || Array.isArray(patch.temptf)) {
      throw new GatewayError('Invalid temp.tf settings.', 400);
    }
    q.temptf = normalizeTempTfSettings({ ...qwenTempTfSettings(), ...patch.temptf });
  }
  if (patch.tempmailLol !== undefined) {
    if (!patch.tempmailLol || typeof patch.tempmailLol !== 'object' || Array.isArray(patch.tempmailLol)) {
      throw new GatewayError('Invalid TempMail.lol settings.', 400);
    }
    const base = patch.tempmailLol.clearApiKey === true ? { ...qwenTempMailLolSettings(), apiKey: '' } : qwenTempMailLolSettings();
    q.tempmailLol = normalizeTempMailLolSettings(patch.tempmailLol, base);
  }
  persist();
  return { mailProvider: qwenMailProvider(), temptf: qwenTempTfSettings(), tempmailLol: publicQwenTempMailLolSettings() };
}

export function signupStatus() {
  const list = listSignupWorkers();
  const provider = qwenMailProvider();
  const cfReady = qwenMailReady();
  const lolReady = qwenTempMailLolReady();
  return {
    job: list[0] ?? null,
    workers: list,
    mailProvider: provider,
    cloudflareReady: cfReady,
    temptf: qwenTempTfSettings(),
    tempmailLolReady: lolReady,
    tempmailLol: publicQwenTempMailLolSettings(),
    mailReady: provider === 'temptf' ? true : provider === 'tempmail_lol' ? lolReady : cfReady,
    usableDomains: qwenUsableDomains(),
    exitSummary: qwenExitSummary(),
  };
}

function say(rec: WorkerRecord, message: string): void {
  rec.job.message = message;
  rec.job.logs.push(`${new Date().toISOString()} ${message}`);
  if (rec.job.logs.length > MAX_LOGS) rec.job.logs.splice(0, rec.job.logs.length - MAX_LOGS);
}

function finishWorker(rec: WorkerRecord, state: 'complete' | 'failed' | 'cancelled', message: string, uid?: string): void {
  if (isTerminal(rec.job.state)) return;
  rec.job.state = state;
  rec.job.message = message;
  rec.job.finishedAt = Date.now();
  if (uid) rec.job.uid = uid;
  say(rec, message);
  logEvent(state === 'failed' ? 'warn' : 'info', 'qwenwork-signup', message, { job: rec.job.id });
  if (state === 'complete') notify('QwenWork account generated', message, 'success');
  if (state === 'failed') notify('QwenWork signup failed', message, 'warning');
  cleanupWorker(rec, state === 'complete' && rec.poolSource === 'zai' ? 'used' : state === 'failed' && rec.poolSource === 'zai' ? 'bad' : undefined);
  pruneFinishedWorkers();
  rec.onDone?.(publicJob(rec.job));
}

function cleanupWorker(rec: WorkerRecord, poolOutcome?: 'used' | 'bad'): void {
  clearTimeout(rec.timer);
  cancelLogin(rec.loginState);
  const inboxToken = rec.inboxToken;
  rec.inboxToken = undefined;
  if (rec.mailProvider === 'tempmail_lol' && inboxToken) {
    void tempMailLolDeleteInbox(inboxToken, { apiKey: qwenTempMailLolSettings().apiKey, routeId: rec.routeId }).catch(() => {});
  }
  settings.routes = settings.routes.filter(r => r.id !== rec.routeId);
  persist();
  const ctx = rec.context;
  rec.context = undefined;
  const removeProfile = () => {
    try { rmSync(rec.profileDir, { recursive: true, force: true }); } catch { /* a dying browser may still hold files */ }
  };
  if (ctx) void ctx.close().catch(() => {}).finally(removeProfile);
  else removeProfile();
  if (rec.poolProxy && poolOutcome && rec.poolSource === 'zai') void markZaiProxyOutcome(rec.poolProxy, poolOutcome).catch(() => {});
}

export function cancelSignup(id?: string): { ok: boolean } {
  if (id) {
    const rec = workers.get(id);
    if (!rec || isTerminal(rec.job.state)) return { ok: false };
    finishWorker(rec, 'cancelled', 'Signup cancelled.');
    rec.abort.abort();
    return { ok: true };
  }
  batchCancelled = true;
  let stopped = false;
  for (const rec of workers.values()) {
    if (!isTerminal(rec.job.state)) {
      stopped = true;
      finishWorker(rec, 'cancelled', 'Signup cancelled.');
      rec.abort.abort();
    }
  }
  return { ok: stopped };
}

export function removeSignupWorker(id: string): { removed: number } {
  const rec = workers.get(id);
  if (!rec) return { removed: 0 };
  if (!isTerminal(rec.job.state)) throw new GatewayError('Stop the running worker before removing it.', 409);
  workers.delete(id);
  return { removed: 1 };
}

export function clearFinishedSignupWorkers(): { removed: number } {
  let removed = 0;
  for (const [id, rec] of workers.entries()) {
    if (isTerminal(rec.job.state)) {
      workers.delete(id);
      removed++;
    }
  }
  return { removed };
}

export function stopSignupOnShutdown(): void {
  batchCancelled = true;
  for (const rec of workers.values()) {
    if (!isTerminal(rec.job.state)) {
      finishWorker(rec, 'cancelled', 'Signup stopped because PolyGate is closing.');
      rec.abort.abort();
    }
  }
}

export function resetSignupForTests(): void {
  batchCancelled = true;
  for (const rec of workers.values()) {
    if (!isTerminal(rec.job.state)) {
      clearTimeout(rec.timer);
      cancelLogin(rec.loginState);
      settings.routes = settings.routes.filter(r => r.id !== rec.routeId);
      rec.abort.abort();
      const ctx = rec.context;
      rec.context = undefined;
      if (ctx) void ctx.close().catch(() => {});
      try { rmSync(rec.profileDir, { recursive: true, force: true }); } catch {}
    }
  }
  persist();
  workers.clear();
  batchTasks.clear();
  driver = undefined;
}

async function probeExit(rec: WorkerRecord, signal: AbortSignal): Promise<void> {
  const started = Date.now();
  const probeHeaders = { 'user-agent': 'Mozilla/5.0', accept: 'text/html' };
  const r = await networkFetch(
    QWEN_SITE,
    {
      signal, redirect: 'manual', polygateQuiet: true,
      headers: probeHeaders,
    },
    rec.routeId,
    auxHttpSender(QWEN_SITE, 'htmlProbe', { headers: probeHeaders }),
  );
  const type = r.headers.get('content-type') || '';
  const body = await r.text().catch(() => '');
  if (!qwenPageLooksReal(r.status, type, body)) {
    throw new GatewayError('The exit cannot load the QwenWork signup page (blocked, hijacked or wrong content).', 502);
  }
  say(rec, `Exit verified · ${QWEN_SITE} · ${Date.now() - started} ms`);
}

export function qwenPageLooksReal(status: number, contentType: string, body: string): boolean {
  return qwenPageLooksRealPolicy(status, contentType, body, qwenGeneratorPolicy);
}

export function playwrightProxy(raw: string): { server: string; username?: string; password?: string } | undefined {
  const res = parsePlaywrightProxyPolicy(raw, qwenGeneratorPolicy);
  if (!res.ok) throw new GatewayError(res.error, 400);
  return res.proxy;
}

export async function startSignup(p: Provider, opts: SignupOptions = {}): Promise<{ job: SignupJob }> {
  if (!opts.allowConcurrent && hasRunningWorker()) {
    throw new GatewayError('A QwenWork signup is already running. Finish or cancel it first.', 409);
  }
  const sources = normalizeSources(opts);
  const minutes = opts.timeoutMinutes ?? 15;
  if (!Number.isInteger(minutes) || minutes < 1 || minutes > 30) throw new GatewayError('Signup timeout must be 1–30 minutes.', 400);
  const pinned = String(opts.proxy || '').trim();
  if (sources.includes('pin') && !/^https?:\/\/|^socks[45][ah]?:\/\//.test(pinned)) throw new GatewayError('Pinned proxy must be an http(s) or socks URL.', 400);

  const mailProvider: QwenMailProvider = opts.mailProvider === 'temptf' || opts.mailProvider === 'tempmail_lol' || opts.mailProvider === 'cloudflare'
    ? opts.mailProvider
    : qwenMailProvider();

  let email = String(opts.email || '').trim();
  let password = String(opts.password || '');
  let name = String(opts.name || '').trim();
  const autoCredentials = opts.autoCredentials === true;
  if (autoCredentials) {
    if (mailProvider === 'cloudflare') {
      const generated = generateSignupCredentials(opts.domain);
      name = name || generated.name;
      email = generated.email;
      password = generated.password;
    } else {
      if (mailProvider === 'tempmail_lol' && !qwenTempMailLolReady()) {
        throw new GatewayError('Save your TempMail.lol API key in QwenWork → Email setup before starting signup.', 409);
      }
      name = name || generateHumanName();
      password = generatePassword();
    }
  } else {
    if (email && (!/^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(email) || email.length > 254)) throw new GatewayError('Invalid signup email.', 400);
    if (password.length > 200) throw new GatewayError('Invalid signup password.', 400);
    if (email && !name) name = generateHumanName();
  }

  const executable = requireChromium();
  const exit = await resolveQwenExit(sources, {
    pinnedProxy: pinned,
    vpnMode: opts.vpnMode || (opts.vpnPick ? 'single' : 'spread'),
    vpnPick: opts.vpnPick || '',
    excludeKeys: activeExitKeys(),
  });
  if (!exit) throw new GatewayError('The chosen IP source has no ready exit. Connect or rotate it first.', 409);

  const rawProxy = exit.rawProxy;
  const bridged = rawProxy ? await usableProxy(rawProxy) : '';

  const id = randomUUID();
  const routeId = `qwen-signup:${id.slice(0, 8)}`;
  const route: Route = {
    id: routeId, name: `QwenWork signup · ${exit.exitLabel}`, kind: rawProxy ? 'proxy' : 'direct',
    url: rawProxy, enabled: true, models: [], managed: true, ephemeral: true, only: 'qwenwork',
  };
  settings.routes.push(route);
  persist();

  const profileDir = join(providerData('qwenwork'), 'qwenwork-signup', id);
  mkdirSync(profileDir, { recursive: true });
  let inboxToken = '';
  let login: ReturnType<typeof startLogin>;
  try {
    if (autoCredentials && mailProvider === 'temptf') {
      email = await tempTfNewEmail(qwenTempTfSettings(), undefined, routeId);
    } else if (autoCredentials && mailProvider === 'tempmail_lol') {
      const created = await tempMailLolCreateInbox(qwenTempMailLolSettings(), {
        prefix: sanitizeTempMailLolPrefix(generateEmailLocal(name)),
        routeId,
      });
      email = created.address;
      inboxToken = created.token;
    }
    login = startLogin(p, undefined, routeId, minutes * 60000, { requireCredits: true });
  } catch (e) {
    if (inboxToken) void tempMailLolDeleteInbox(inboxToken, { apiKey: qwenTempMailLolSettings().apiKey, routeId }).catch(() => {});
    settings.routes = settings.routes.filter(r => r.id !== routeId);
    persist();
    try { rmSync(profileDir, { recursive: true, force: true }); } catch {}
    throw e;
  }

  const job: SignupJob = {
    id,
    kind: opts.kind || 'manual',
    mailProvider,
    state: 'starting',
    source: exit.source,
    exitLabel: exit.exitLabel,
    name,
    email,
    autoCredentials,
    message: 'Starting signup browser…',
    logs: [],
    startedAt: Date.now(),
    finishedAt: 0,
  };
  const abort = new AbortController();
  const timer = setTimeout(() => {
    const current = workers.get(id);
    if (!current || isTerminal(current.job.state)) return;
    finishWorker(current, 'failed', 'Signup timed out. Start again.');
    current.abort.abort();
  }, minutes * 60000);
  timer.unref();

  const rec: WorkerRecord = {
    job, abort, mailProvider, inboxToken: inboxToken || undefined, routeId, exitKey: exit.key, loginState: login.state, profileDir,
    poolProxy: exit.source === 'pool' ? rawProxy : '', poolSource: exit.poolSource, timer, onDone: opts.onDone,
  };
  workers.set(id, rec);
  say(rec, `Reserved exit · ${job.exitLabel}${rawProxy ? ' · ' + redactError(rawProxy, 120) : ' · direct'}`);
  if (autoCredentials) {
    const credLabel = mailProvider === 'temptf' ? 'Temp.tf email' : mailProvider === 'tempmail_lol' ? 'TempMail.lol inbox' : 'Generated identity';
    say(rec, `${credLabel} · ${name} <${email}>`);
  }

  const fallbackHost = rawProxy ? proxyHost(rawProxy) : '';
  void runSignup(rec, {
    executable, profileDir, bridged, fallbackHost, loginUrl: login.url,
    name, email, password, headless: opts.headless === true, deadline: Date.now() + minutes * 60000,
  }).catch(e => {
    if (!workers.has(id) || isTerminal(rec.job.state)) return;
    finishWorker(rec, 'failed', redactError(String(e?.message || e), 400));
    rec.abort.abort();
  });

  return { job: publicJob(job) };
}

export async function startSignupBatch(
  p: Provider,
  opts: SignupOptions & { count?: number; concurrency?: number } = {}
): Promise<{ workers: SignupJob[]; job: SignupJob }> {
  const count = opts.count ?? 1;
  const concurrency = Math.min(count, opts.concurrency ?? 2);
  if (!Number.isInteger(count) || count < 1 || count > 20) throw new GatewayError('Batch count must be between 1 and 20.', 400);
  if (!Number.isInteger(concurrency) || concurrency < 1 || concurrency > 5) throw new GatewayError('Parallel browsers must be between 1 and 5.', 400);

  batchCancelled = false;
  const first = (await startSignup(p, { ...opts, allowConcurrent: true })).job;
  const started: SignupJob[] = [first];
  if (count === 1) return { workers: started, job: first };

  const stagger = Number(process.env.POLYGATE_QWEN_SIGNUP_POLL_MS) > 0 ? 15 : BATCH_STAGGER_MS;
  const pendingPromises = new Set<Promise<void>>();
  const track = (id: string) => {
    const rec = workers.get(id);
    if (!rec || isTerminal(rec.job.state)) return;
    let doneP!: Promise<void>;
    doneP = new Promise<void>(resolve => {
      const prevDone = rec.onDone;
      rec.onDone = doneJob => {
        prevDone?.(doneJob);
        resolve();
      };
    }).finally(() => pendingPromises.delete(doneP));
    pendingPromises.add(doneP);
  };
  track(first.id);

  const runner = (async () => {
    let remaining = count - 1;
    while (remaining > 0 && !batchCancelled) {
      while (pendingPromises.size >= concurrency && !batchCancelled) {
        await Promise.race(pendingPromises);
      }
      if (batchCancelled || remaining <= 0) break;
      remaining--;
      await new Promise(r => setTimeout(r, stagger));
      if (batchCancelled) break;
      try {
        const next = await startSignup(p, { ...opts, allowConcurrent: true });
        started.push(next.job);
        track(next.job.id);
      } catch (e: any) {
        logEvent('warn', 'qwenwork-signup', `Batch worker failed to launch: ${e?.message || e}`);
      }
    }
    await Promise.allSettled(pendingPromises);
  })().finally(() => batchTasks.delete(runner));
  batchTasks.add(runner);
  return { workers: started, job: first };
}

async function runSignup(rec: WorkerRecord, o: {
  executable: string; profileDir: string; bridged: string; fallbackHost: string; loginUrl: string;
  name: string; email: string; password: string; headless: boolean; deadline: number;
}): Promise<void> {
  const { abort } = rec;
  await probeExit(rec, abort.signal);
  abort.signal.throwIfAborted();

  const impl = driver || await chromiumDriver(rec.routeId);
  const identity = await makeIdentity({ proxyUrl: o.bridged || null, fallbackHost: o.fallbackHost || undefined, fetchImpl: impl.geo });
  abort.signal.throwIfAborted();
  say(rec, `Browser identity · ${identityLogLine(identity)}`);
  const context = await impl.launch({
    executablePath: o.executable,
    profileDir: o.profileDir,
    headless: o.headless,
    args: browserArgs(o.headless),
    proxy: playwrightProxy(o.bridged),
    viewport: identity.viewport,
    userAgent: identity.userAgent,
    locale: identity.locale,
    timezoneId: identity.timezoneId,
    initScripts: [baseScript(identity), noiseScript(identity)],
    signal: abort.signal,
  });
  if (abort.signal.aborted || isTerminal(rec.job.state)) {
    await context.close().catch(() => {});
    abort.signal.throwIfAborted();
    return;
  }
  rec.context = context;
  say(rec, 'Browser launched; opening QwenWork signup page…');
  const page = await context.newPage();
  await page.goto(o.loginUrl, { waitUntil: 'domcontentloaded', timeout: 30000 }).catch(() => say(rec, 'Page load issue; continuing.'));
  if (o.email) await autofill(rec, page, o.email, o.password);
  if (!isTerminal(rec.job.state)) {
    rec.job.state = 'waiting';
    say(rec, 'Automating signup in the browser window. Click to solve if a captcha appears.');
  }

  const mailSince = Date.now();
  let verificationDone = false;
  let mailAttemptAt = 0;
  let stepAt = 0;
  let switchedToSignup = false;
  let submittedForm = false;
  let acceptedTerms = false;
  let onboardingSteps = 0;
  let requestedCode = false;
  let clickedConsent = false;
  let captchaLogged = false;

  while (Date.now() < o.deadline) {
    abort.signal.throwIfAborted();
    const result = await pollLogin(rec.loginState);
    if (result.done) {
      if (result.rejected) {
        finishWorker(rec, 'failed', result.reason || 'Skipped · 0 credits');
        return;
      }
      const creditNote = typeof result.credits === 'number' ? ` · ${result.credits} credits` : '';
      finishWorker(rec, 'complete', `Account added · ${result.name || result.uid || o.email || 'QwenWork'}${creditNote}`, result.uid);
      return;
    }

    const cap = await page.evaluate(DETECT_CAPTCHA).catch(() => null);
    if (cap && typeof cap === 'object' && cap.captcha === true) {
      if (rec.job.state !== 'captcha') {
        rec.job.state = 'captcha';
        if (!captchaLogged) {
          say(rec, 'Captcha shown — click to solve in the browser window.');
          captchaLogged = true;
        }
      }
      await new Promise(resolve => setTimeout(resolve, pollInterval()));
      continue;
    } else if (rec.job.state === 'captcha') {
      rec.job.state = 'waiting';
      captchaLogged = false;
      say(rec, 'Captcha cleared; continuing signup automation.');
    }

    if (Date.now() - stepAt >= STEP_COOLDOWN_MS) {
      stepAt = Date.now();
      const step = await page.evaluate(DRIVE_SIGNUP_STEP, {
        email: o.email,
        name: o.name,
        password: o.password,
        switchedToSignup,
        submittedForm,
        acceptedTerms,
        onboardingSteps,
        requestedCode,
        clickedConsent,
      }).catch(() => null);
      if (step && typeof step === 'object') {
        if (step.action === 'switch_signup') { switchedToSignup = true; say(rec, 'Switched to Sign Up form.'); }
        else if (step.action === 'switch_email') { say(rec, 'Selected Email login/signup method.'); }
        else if (step.action === 'accept_terms') { acceptedTerms = true; say(rec, 'Accepted Terms of Service & Privacy Policy.'); }
        else if (step.action === 'onboarding') { onboardingSteps++; say(rec, 'Completed onboarding step (For personal use → Continue).'); }
        else if (step.action === 'filled') { say(rec, 'Signup form filled automatically.'); }
        else if (step.action === 'request_code') { requestedCode = true; say(rec, 'Requested email verification code.'); }
        else if (step.action === 'submit_form') { submittedForm = true; say(rec, 'Submitted signup form.'); }
        else if (step.action === 'consent') { clickedConsent = true; say(rec, 'Approved OAuth account authorization.'); }
      }
    }

    const mailReadyNow = rec.mailProvider === 'temptf'
      || (rec.mailProvider === 'tempmail_lol' && Boolean(rec.inboxToken))
      || qwenMailReady();
    const fastTest = Number(process.env.POLYGATE_QWEN_SIGNUP_POLL_MS) > 0;
    const mailPollGap = rec.pendingVerification
      ? (fastTest ? 20 : 1000)
      : fastTest
        ? 50
        : rec.mailProvider === 'temptf'
          ? 5500
          : 4000;
    if (o.email && !verificationDone && mailReadyNow && Date.now() - mailAttemptAt >= mailPollGap) {
      mailAttemptAt = Date.now();
      verificationDone = await enterVerification(rec, page, o.email, mailSince);
      if (verificationDone) {
        await new Promise(resolve => setTimeout(resolve, 400));
        await page.evaluate(CLICK_VERIFY_SUBMIT).catch(() => false);
      }
    }
    await new Promise(resolve => setTimeout(resolve, pollInterval()));
  }
  throw new GatewayError('Signup timed out. Start again.', 408);
}

export function isTrustedVerificationLink(raw: string): string {
  return trustedVerificationLinkPolicy(raw, qwenGeneratorPolicy);
}

async function applyVerificationHit(
  rec: WorkerRecord,
  page: SignupPage,
  hit: { code?: string; link?: string },
  sourceTag: string
): Promise<boolean> {
  if (hit.code) {
    const filled = await page.evaluate(FILL_CODE, hit.code);
    if (filled) {
      rec.pendingVerification = undefined;
      say(rec, `Verification code entered${sourceTag}.`);
      return true;
    }
  }
  if (hit.link) {
    const safeLink = isTrustedVerificationLink(hit.link);
    rec.pendingVerification = undefined;
    if (!safeLink) {
      say(rec, 'Skipped untrusted verification link host.');
      return false;
    }
    say(rec, `Opening the verification link${sourceTag}.`);
    await page.goto(safeLink, { waitUntil: 'domcontentloaded', timeout: 30000 }).catch(() => {});
    return true;
  }
  return false;
}

async function enterVerification(rec: WorkerRecord, page: SignupPage, email: string, sinceMs: number): Promise<boolean> {
  try {
    const tag = rec.mailProvider === 'temptf' ? ' (temp.tf)' : rec.mailProvider === 'tempmail_lol' ? ' (TempMail.lol)' : '';
    if (rec.pendingVerification) {
      return await applyVerificationHit(rec, page, rec.pendingVerification, tag);
    }
    if (rec.mailProvider === 'tempmail_lol') {
      if (!rec.inboxToken) return false;
      const hit = await pollTempMailLolVerification(rec.inboxToken, {
        sinceMs,
        apiKey: qwenTempMailLolSettings().apiKey,
        routeId: rec.routeId,
      });
      if (!hit) return false;
      // Cache immediately because GET /v3/inboxes/:token/emails consumes returned messages on read.
      rec.pendingVerification = { code: hit.code, link: hit.link };
      return await applyVerificationHit(rec, page, rec.pendingVerification, tag);
    }
    if (rec.mailProvider === 'temptf') {
      const hit = await pollTempTfVerification(email, { sinceMs, routeId: rec.routeId });
      if (!hit) return false;
      rec.pendingVerification = { code: hit.code, link: hit.link };
      return await applyVerificationHit(rec, page, rec.pendingVerification, tag);
    }
    const codeMail = await qwenPollCode(email, { timeoutMs: 1500, intervalMs: 750, sinceMs });
    if (codeMail?.code) {
      rec.pendingVerification = { code: codeMail.code };
      return await applyVerificationHit(rec, page, rec.pendingVerification, '');
    }
    const linkMail = await qwenPollLink(email, { timeoutMs: 1500, intervalMs: 750, sinceMs });
    if (linkMail?.link) {
      rec.pendingVerification = { link: linkMail.link };
      return await applyVerificationHit(rec, page, rec.pendingVerification, '');
    }
  } catch (e) {
    if (e instanceof GatewayError && e.status === 410) throw e;
    /* the inbox or page may be briefly unavailable; keep waiting */
  }
  return false;
}

export const DETECT_CAPTCHA = () => {
  const visible = (el: Element) => {
    const s = window.getComputedStyle(el);
    if (s.display === 'none' || s.visibility === 'hidden' || s.opacity === '0') return false;
    const rect = el.getBoundingClientRect();
    return rect.width > 40 && rect.height > 40;
  };
  const title = (document.title || '').toLowerCase();
  const bodyText = (document.body?.innerText || '').slice(0, 1200).toLowerCase();
  if (title === 'verification' || /real person|verify you are human|complete the captcha|slide to verify|人机验证/i.test(bodyText)) {
    return { captcha: true };
  }
  const aliyunPopup = [...document.querySelectorAll('#aliyunCaptcha-window-popup, [id*="aliyunCaptcha"], .aliyunCaptcha-window')].some(visible);
  if (aliyunPopup) return { captcha: true };
  const iframes = [...document.querySelectorAll('iframe')];
  const hasVisibleChallenge = iframes.some(el => {
    const src = (el.getAttribute('src') || '').toLowerCase();
    if (!/captcha|turnstile|hcaptcha|recaptcha|aliyun|waf|challenge/.test(src)) return false;
    return visible(el);
  });
  return { captcha: hasVisibleChallenge };
};

export const DRIVE_SIGNUP_STEP = (ctx: {
  email: string; name: string; password: string;
  switchedToSignup: boolean; submittedForm: boolean; acceptedTerms?: boolean; onboardingSteps?: number; requestedCode: boolean; clickedConsent: boolean;
}) => {
  const visible = (el: Element | null | undefined): el is HTMLElement => {
    if (!el) return false;
    const s = window.getComputedStyle(el);
    if (s.display === 'none' || s.visibility === 'hidden' || s.opacity === '0') return false;
    const r = el.getBoundingClientRect();
    return r.width > 0 && r.height > 0;
  };
  const labelOf = (el: Element) => ((el.textContent || (el as HTMLInputElement).value || el.getAttribute('aria-label') || '') + '').trim();
  const isDisabled = (el: Element) => (el as HTMLButtonElement).disabled || el.getAttribute('aria-disabled') === 'true';
  const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value')?.set;
  const setVal = (el: HTMLInputElement, val: string) => {
    if (!val || el.value === val) return false;
    el.focus();
    if (setter) setter.call(el, val); else el.value = val;
    el.dispatchEvent(new Event('input', { bubbles: true }));
    el.dispatchEvent(new Event('change', { bubbles: true }));
    return true;
  };

  const inputs = [...document.querySelectorAll<HTMLInputElement>('input')].filter(visible);
  const buttons = [...document.querySelectorAll<HTMLElement>('button, [role="button"], a, [role="tab"]')].filter(visible);
  const otpVisible = inputs.some(i =>
    i.getAttribute('maxlength') === '1'
    || i.getAttribute('maxlength') === '6'
    || i.matches('input[autocomplete="one-time-code"], input[inputmode="numeric"], input[placeholder*="verification" i], input[placeholder*="code" i], input[name*="code" i]')
  );

  // 1. OAuth / selectAccounts / consent screen
  if (location.pathname.includes('selectAccounts') || (!location.pathname.includes('sign') && !location.pathname.includes('register') && !inputs.length && !ctx.clickedConsent)) {
    const authBtn = buttons.find(b => !isDisabled(b) && /^(authorize|allow|confirm|grant|accept|approve|continue|授权|确认|同意)$/i.test(labelOf(b)));
    if (authBtn) { authBtn.click(); return { action: 'consent' }; }
    if (ctx.email) {
      const accountCard = buttons.find(b => !isDisabled(b) && labelOf(b).toLowerCase().includes(ctx.email.toLowerCase()));
      if (accountCard) { accountCard.click(); return { action: 'consent' }; }
    }
  }

  if (otpVisible) return { action: 'await_code' };

  if (!ctx.acceptedTerms) {
    const agreeBtn = buttons.find(b => !isDisabled(b) && /^(agree and continue|agree & continue|accept and continue|i agree|同意并继续)$/i.test(labelOf(b)));
    if (agreeBtn) { agreeBtn.click(); return { action: 'accept_terms' }; }
  }

  const pageText = (document.body?.innerText || '').slice(0, 1500);
  if ((ctx.onboardingSteps || 0) < 5 && (location.search.includes('onboarding') || /how will you use qwenwork|choose how you'd like to get started/i.test(pageText))) {
    const personalOpt = [...document.querySelectorAll<HTMLElement>('label, [role="radio"], button, div')].find(el => {
      if (!visible(el)) return false;
      const txt = (el.textContent || '').trim();
      return /^for personal use/i.test(txt) && txt.length < 120;
    });
    if (personalOpt) {
      const radio = personalOpt.querySelector<HTMLInputElement>('input[type="radio"]');
      if (radio ? !radio.checked : personalOpt.getAttribute('aria-checked') !== 'true') personalOpt.click();
    }
    const nextBtn = buttons.find(b => !isDisabled(b) && (
      b.matches('button[type="submit"]') || /^(continue|get started|finish|next|done|skip|继续|完成)$/i.test(labelOf(b))
    ));
    if (nextBtn) { nextBtn.click(); return { action: 'onboarding' }; }
  }

  const passwords = inputs.filter(i => i.type === 'password');
  const emailInput = inputs.find(i => i.matches('input[type="email"], input[name*="email" i], input[placeholder*="email" i], input[autocomplete="email"]'));
  const nameInput = inputs.find(i => i !== emailInput && i.type !== 'password' && i.type !== 'checkbox' && /name|nick/i.test(`${i.name} ${i.placeholder} ${i.getAttribute('aria-label') || ''}`));

  // 1b. Landing method picker before email input (e.g. "Continue with Email" / "Email")
  if (!inputs.length && !emailInput) {
    const emailMethodBtn = buttons.find(b => !isDisabled(b) && /^(continue with email|sign in with email|sign up with email|use email|email|邮箱登录|邮箱注册)$/i.test(labelOf(b)));
    if (emailMethodBtn) { emailMethodBtn.click(); return { action: 'switch_email' }; }
  }

  // 2. Switch from Sign-In to Sign-Up when on sign-in
  if (!ctx.switchedToSignup && passwords.length <= 1 && !nameInput) {
    const switchBtn = buttons.find(b => !isDisabled(b) && /^(sign up|create account|create an account|register|no account.*sign up|注册|立即注册)$/i.test(labelOf(b)));
    if (switchBtn && !switchBtn.matches('button[type="submit"]')) {
      switchBtn.click();
      return { action: 'switch_signup' };
    }
  }

  // 3. Fill visible form fields and terms checkboxes
  let changed = false;
  if (emailInput && ctx.email && setVal(emailInput, ctx.email)) changed = true;
  if (nameInput && ctx.name && setVal(nameInput, ctx.name)) changed = true;
  if (ctx.password) {
    for (const pw of passwords) {
      if (setVal(pw, ctx.password)) changed = true;
    }
  }
  const checkboxes = inputs.filter(i => i.type === 'checkbox');
  for (const cb of checkboxes) {
    if (!cb.checked) {
      const contextText = (cb.closest('label, form, div')?.textContent || '').toLowerCase();
      if (/agree|terms|privacy|policy|consent|条款|协议/.test(contextText) || checkboxes.length === 1) {
        cb.click();
        changed = true;
      }
    }
  }
  if (changed) return { action: 'filled' };

  // 4. Send verification code or submit signup form
  if (!ctx.requestedCode) {
    const codeBtn = buttons.find(b => !isDisabled(b) && /(send code|get code|send verification|verify email|发送验证码|获取验证码)/i.test(labelOf(b)));
    if (codeBtn) { codeBtn.click(); return { action: 'request_code' }; }
  }
  if (!ctx.submittedForm && (!emailInput || Boolean(emailInput.value.trim()))) {
    const submitBtn = buttons.find(b => !isDisabled(b) && (
      b.matches('button[type="submit"]') || /^(continue with email|sign in with email|sign up with email|sign up|create account|register|continue|next|submit|finish|注册|下一步|继续)$/i.test(labelOf(b))
    ));
    if (submitBtn) { submitBtn.click(); return { action: 'submit_form' }; }
  }
  return { action: 'idle' };
};

export const CLICK_VERIFY_SUBMIT = () => {
  const buttons = [...document.querySelectorAll<HTMLElement>('button, [role="button"]')].filter(el => {
    const s = window.getComputedStyle(el);
    const r = el.getBoundingClientRect();
    return s.display !== 'none' && s.visibility !== 'hidden' && r.width > 0 && r.height > 0 && !(el as HTMLButtonElement).disabled;
  });
  const btn = buttons.find(b => b.matches('button[type="submit"]') || /^(verify|confirm|continue|submit|sign in|log in|verify & continue|verify and continue|sign up|create account|next|complete|确认|提交|验证)$/i.test((b.textContent || '').trim()));
  if (btn) { btn.click(); return true; }
  return false;
};

export const FILL_CODE = (code: string) => {
  const visible = (el: Element) => {
    const s = window.getComputedStyle(el);
    const r = el.getBoundingClientRect();
    return s.display !== 'none' && s.visibility !== 'hidden' && r.width > 0 && r.height > 0;
  };
  const inputs = [...document.querySelectorAll<HTMLInputElement>('input')].filter(visible);
  const single = inputs.filter(el => (el.getAttribute('maxlength') || '').trim() === '1');
  const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value')?.set;
  const type = (el: HTMLInputElement, value: string) => {
    el.focus();
    if (setter) setter.call(el, value); else el.value = value;
    el.dispatchEvent(new Event('input', { bubbles: true }));
    el.dispatchEvent(new Event('change', { bubbles: true }));
  };
  if (single.length >= code.length) {
    for (let i = 0; i < code.length; i++) type(single[i], code[i]);
    return true;
  }
  const selectors = [
    'input[autocomplete="one-time-code"]',
    'input[maxlength="6"]',
    'input[inputmode="numeric"]',
    'input[placeholder*="verification" i]',
    'input[placeholder*="code" i]',
    'input[name*="code" i]',
    'input[type="tel"]',
    'input[type="number"]',
  ];
  for (const selector of selectors) {
    const el = inputs.find(input => input.matches(selector));
    if (el) { type(el, code); return true; }
  }
  return false;
};

export const AUTOFILL = (creds: { email: string; password: string }) => {
  const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value')?.set;
  const set = (el: HTMLInputElement, value: string) => {
    el.focus();
    if (setter) setter.call(el, value); else el.value = value;
    el.dispatchEvent(new Event('input', { bubbles: true }));
    el.dispatchEvent(new Event('change', { bubbles: true }));
  };
  const visible = (el: Element) => {
    const s = window.getComputedStyle(el);
    const r = el.getBoundingClientRect();
    return s.display !== 'none' && s.visibility !== 'hidden' && r.width > 0 && r.height > 0;
  };
  const emailInput = document.querySelector<HTMLInputElement>('input[type="email"], input[name*="email" i], input[placeholder*="email" i]');
  if (!emailInput || !visible(emailInput)) return false;
  set(emailInput, creds.email);
  const passwordInput = document.querySelector<HTMLInputElement>('input[type="password"]');
  if (passwordInput && visible(passwordInput) && creds.password) set(passwordInput, creds.password);
  return true;
};

async function autofill(rec: WorkerRecord, page: SignupPage, email: string, password: string): Promise<void> {
  try {
    const filled = await page.evaluate(AUTOFILL, { email, password });
    say(rec, filled ? 'Email entered in the signup form.' : 'Signup form not shown yet; navigating signup flow.');
  } catch {
    say(rec, 'Could not prefill the form yet; continuing automation.');
  }
}
