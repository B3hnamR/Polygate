import { randomUUID } from 'node:crypto';
import { mkdirSync, rmSync } from 'node:fs';
import { join } from 'node:path';
import type { Provider, Route } from './types';
import { BROWSER_ARGS, baseScript, identityLogLine, makeIdentity, noiseScript } from './browser-identity';
import { loadChromium, requireChromium } from './browser';
import { logEvent } from './logbook';
import { notify } from './notifications';
import { GatewayError } from './queue';
import { cancelLogin, pollLogin, qPool, startLogin } from './qwenwork-auth';
import { isMailReady, pollVerificationCode, pollVerificationLink } from './zai-mail';
import { persist, redactError, settings, stateDir } from './state';
import { networkFetch, usableProxy } from './transport';
import { resolveWorkerExit, type GeneratorIpSource } from './zai-generator';
import { markZaiProxyOutcome, pickZaiSignupProxy } from './zai-proxies';

export const QWEN_SITE = 'https://qwenwork.ai/';
const MAX_LOGS = 200;
const POLL_MS = 3000;
function pollInterval(): number {
  const configured = Number(process.env.POLYGATE_QWEN_SIGNUP_POLL_MS);
  return configured > 0 ? configured : POLL_MS;
}

export type SignupState = 'starting' | 'waiting' | 'complete' | 'failed' | 'cancelled';

export type SignupJob = {
  id: string;
  state: SignupState;
  source: GeneratorIpSource;
  exitLabel: string;
  email: string;
  message: string;
  logs: string[];
  startedAt: number;
  finishedAt: number;
  uid?: string;
};

export type SignupOptions = {
  source?: GeneratorIpSource;
  vpnPick?: string;
  proxy?: string;
  email?: string;
  password?: string;
  timeoutMinutes?: number;
  headless?: boolean;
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

async function chromiumDriver(): Promise<SignupDriver> {
  const chromium = await loadChromium();
  return {
    async launch(opts) {
      const context = await chromium.launchPersistentContext(opts.profileDir, {
        executablePath: opts.executablePath,
        headless: opts.headless,
        args: opts.args,
        ...(opts.proxy ? { proxy: opts.proxy } : {}),
        viewport: opts.viewport,
        userAgent: opts.userAgent,
        locale: opts.locale,
        timezoneId: opts.timezoneId,
      });
      for (const script of opts.initScripts) await context.addInitScript(script);
      return context;
    },
    geo: (url, init) => networkFetch(url, init, 'direct'),
  };
}

type ActiveSignup = {
  id: string;
  abort: AbortController;
  context?: SignupContext;
  routeId: string;
  loginState: string;
  profileDir: string;
  poolProxy: string;
  timer: ReturnType<typeof setTimeout>;
};

let job: SignupJob | undefined;
let active: ActiveSignup | undefined;

export function signupStatus() {
  return { job: job ? { ...job, logs: job.logs.slice(-60) } : null };
}

function say(message: string): void {
  if (!job) return;
  job.message = message;
  job.logs.push(`${new Date().toISOString()} ${message}`);
  if (job.logs.length > MAX_LOGS) job.logs.splice(0, job.logs.length - MAX_LOGS);
}

function finish(state: SignupState, message: string, uid?: string): void {
  if (!job) return;
  job.state = state;
  job.message = message;
  job.finishedAt = Date.now();
  if (uid) job.uid = uid;
  say(message);
  logEvent(state === 'failed' ? 'warn' : 'info', 'qwenwork-signup', message, { job: job.id });
  if (state === 'complete') notify('QwenWork account generated', message, 'success');
  if (state === 'failed') notify('QwenWork signup failed', message, 'warning');
}

function cleanup(poolOutcome?: 'used' | 'bad'): void {
  const a = active;
  active = undefined;
  if (!a) return;
  clearTimeout(a.timer);
  cancelLogin(a.loginState);
  settings.routes = settings.routes.filter(r => r.id !== a.routeId);
  persist();
  void a.context?.close().catch(() => {}).finally(() => {
    try { rmSync(a.profileDir, { recursive: true, force: true }); } catch { /* a dying browser may still hold files */ }
  });
  if (a.poolProxy && poolOutcome) void markZaiProxyOutcome(a.poolProxy, poolOutcome).catch(() => {});
}

export function cancelSignup(): { ok: boolean } {
  if (!job || !active || ['complete', 'failed', 'cancelled'].includes(job.state)) return { ok: false };
  const a = active;
  finish('cancelled', 'Signup cancelled.');
  cleanup();
  a.abort.abort();
  return { ok: true };
}

export function stopSignupOnShutdown(): void {
  if (!active) return;
  const a = active;
  finish('cancelled', 'Signup stopped because PolyGate is closing.');
  cleanup();
  a.abort.abort();
}

export function resetSignupForTests(): void {
  if (active) {
    const a = active;
    cleanup();
    a.abort.abort();
  }
  job = undefined;
  driver = undefined;
}

async function probeExit(routeId: string, signal: AbortSignal): Promise<void> {
  const started = Date.now();
  const r = await networkFetch(QWEN_SITE, {
    signal, redirect: 'manual', polygateQuiet: true,
    headers: { 'user-agent': 'Mozilla/5.0', accept: 'text/html' },
  }, routeId);
  const type = r.headers.get('content-type') || '';
  const body = await r.text().catch(() => '');
  if (!qwenPageLooksReal(r.status, type, body)) {
    throw new GatewayError('The exit cannot load the QwenWork signup page (blocked, hijacked or wrong content).', 502);
  }
  say(`Exit verified · ${QWEN_SITE} · ${Date.now() - started} ms`);
}

export function qwenPageLooksReal(status: number, contentType: string, body: string): boolean {
  return status >= 200 && status < 300 && contentType.includes('html') && body.length >= 1500 && body.toLowerCase().includes('qwenwork');
}

export function playwrightProxy(raw: string): { server: string; username?: string; password?: string } | undefined {
  if (!raw) return undefined;
  const u = URL.parse(raw);
  if (!u || !u.hostname || !u.port) throw new GatewayError('Invalid proxy URL for the signup browser.', 400);
  return {
    server: `${u.protocol}//${u.hostname}:${u.port}`,
    ...(u.username ? { username: decodeURIComponent(u.username) } : {}),
    ...(u.password ? { password: decodeURIComponent(u.password) } : {}),
  };
}

export async function startSignup(p: Provider, opts: SignupOptions = {}): Promise<{ job: SignupJob }> {
  if (job && active && !['complete', 'failed', 'cancelled'].includes(job.state)) {
    throw new GatewayError('A QwenWork signup is already running. Finish or cancel it first.', 409);
  }
  const source = opts.source || 'direct';
  if (!['direct', 'pool', 'pin', 'psiphon', 'surfshark'].includes(source)) throw new GatewayError('Unknown signup IP source.', 400);
  const email = String(opts.email || '').trim();
  if (email && (!/^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(email) || email.length > 254)) throw new GatewayError('Invalid signup email.', 400);
  const password = String(opts.password || '');
  if (password.length > 200) throw new GatewayError('Invalid signup password.', 400);
  const minutes = opts.timeoutMinutes ?? 15;
  if (!Number.isInteger(minutes) || minutes < 1 || minutes > 30) throw new GatewayError('Signup timeout must be 1–30 minutes.', 400);
  const pinned = String(opts.proxy || '').trim();
  if (source === 'pin' && !/^https?:\/\/|^socks[45][ah]?:\/\//.test(pinned)) throw new GatewayError('Pinned proxy must be an http(s) or socks URL.', 400);

  const executable = requireChromium();
  const exit = await resolveWorkerExit([source], {
    pinnedProxy: pinned,
    vpnMode: opts.vpnPick ? 'single' : 'spread',
    vpnPick: opts.vpnPick || '',
    checkOnly: source !== 'pool',
  });
  if (!exit) throw new GatewayError('The chosen IP source has no ready exit. Connect or rotate it first.', 409);

  let rawProxy = exit.rawProxy;
  if (source === 'pool') {
    const picked = await pickZaiSignupProxy({ excludeUsed: true });
    if (!picked) throw new GatewayError('No verified unused proxy is available. Verify the pool on the Z.ai proxies page first.', 409);
    rawProxy = picked;
  }
  const bridged = rawProxy && rawProxy !== 'pool' ? await usableProxy(rawProxy) : '';

  const id = randomUUID();
  const routeId = `qwen-signup:${id.slice(0, 8)}`;
  const route: Route = {
    id: routeId, name: 'QwenWork signup exit', kind: rawProxy ? 'proxy' : 'direct',
    url: rawProxy && rawProxy !== 'pool' ? rawProxy : '', enabled: true, models: [],
    managed: true, ephemeral: true, only: 'qwenwork',
  };
  settings.routes.push(route);
  persist();

  const profileDir = join(stateDir, 'qwenwork-signup', id);
  mkdirSync(profileDir, { recursive: true });
  let login: ReturnType<typeof startLogin>;
  try {
    login = startLogin(p, undefined, routeId);
  } catch (e) {
    settings.routes = settings.routes.filter(r => r.id !== routeId);
    persist();
    try { rmSync(profileDir, { recursive: true, force: true }); } catch { /* nothing created yet */ }
    throw e;
  }

  job = {
    id, state: 'starting', source, exitLabel: exit.exitLabel || source, email,
    message: 'Starting signup browser…', logs: [], startedAt: Date.now(), finishedAt: 0,
  };
  const abort = new AbortController();
  const timer = setTimeout(() => {
    if (active?.id !== id) return;
    finish('failed', 'Signup timed out. Start again.');
    cleanup(source === 'pool' ? 'bad' : undefined);
    abort.abort();
  }, minutes * 60000);
  timer.unref();
  active = { id, abort, routeId, loginState: login.state, profileDir, poolProxy: source === 'pool' ? rawProxy : '', timer };
  say(`Reserved exit · ${job.exitLabel}${rawProxy && rawProxy !== 'pool' ? ' · ' + redactError(rawProxy, 120) : rawProxy === 'pool' ? ' · pool proxy' : ' · direct'}`);

  void runSignup({ executable, profileDir, bridged, loginUrl: login.url, email, password, headless: opts.headless === true, abort, deadline: Date.now() + minutes * 60000, pool: source === 'pool' })
    .catch(e => {
      if (job?.id !== id || !active || active.id !== id) return;
      finish('failed', redactError(String(e?.message || e), 400));
      cleanup(source === 'pool' ? 'bad' : undefined);
      abort.abort();
    });
  return { job: { ...job, logs: job.logs.slice(-60) } };
}

async function runSignup(o: {
  executable: string; profileDir: string; bridged: string; loginUrl: string;
  email: string; password: string; headless: boolean; abort: AbortController; deadline: number; pool: boolean;
}): Promise<void> {
  const { abort } = o;
  const loginState = active!.loginState;
  const routeId = active!.routeId;
  await probeExit(routeId, abort.signal);
  abort.signal.throwIfAborted();

  const impl = driver || await chromiumDriver();
  const identity = await makeIdentity({ proxyUrl: o.bridged || null, fetchImpl: impl.geo });
  say(`Browser identity · ${identityLogLine(identity)}`);
  const context = await impl.launch({
    executablePath: o.executable,
    profileDir: o.profileDir,
    headless: o.headless,
    args: BROWSER_ARGS,
    proxy: playwrightProxy(o.bridged),
    viewport: identity.viewport,
    userAgent: identity.userAgent,
    locale: identity.locale,
    timezoneId: identity.timezoneId,
    initScripts: [baseScript(identity), noiseScript(identity)],
  });
  if (active?.abort === abort) active.context = context;
  abort.signal.throwIfAborted();
  const page = await context.newPage();
  await page.goto(o.loginUrl, { waitUntil: 'domcontentloaded', timeout: 30000 }).catch(() => say('Page load issue; continuing.'));
  if (o.email) await autofill(page, o.email, o.password);
  if (job && active?.abort === abort) {
    job.state = 'waiting';
    say('Complete the sign-up and any captcha in the browser window. PolyGate captures the account automatically.');
  }

  const mailSince = Date.now();
  let verificationDone = false;
  let mailAttemptAt = 0;
  while (Date.now() < o.deadline) {
    abort.signal.throwIfAborted();
    const result = await pollLogin(loginState);
    if (result.done) {
      const account = qPool().accounts[qPool().accounts.length - 1];
      finish('complete', `Account added · ${account?.name || account?.uid || 'QwenWork'}`, account?.uid);
      cleanup(o.pool ? 'used' : undefined);
      return;
    }
    if (o.email && !verificationDone && isMailReady() && Date.now() - mailAttemptAt >= 5000) {
      mailAttemptAt = Date.now();
      verificationDone = await enterVerification(page, o.email, mailSince);
    }
    await new Promise(resolve => setTimeout(resolve, pollInterval()));
  }
  throw new GatewayError('Signup timed out. Start again.', 408);
}

async function enterVerification(page: SignupPage, email: string, sinceMs: number): Promise<boolean> {
  try {
    const codeMail = await pollVerificationCode(email, { timeoutMs: 1500, intervalMs: 750, sinceMs });
    if (codeMail?.code) {
      const filled = await page.evaluate(FILL_CODE, codeMail.code);
      if (filled) { say('Verification code entered.'); return true; }
    }
    const linkMail = await pollVerificationLink(email, { timeoutMs: 1500, intervalMs: 750, sinceMs });
    if (linkMail?.link) {
      say('Opening the verification link.');
      await page.goto(linkMail.link, { waitUntil: 'domcontentloaded', timeout: 30000 }).catch(() => {});
      return true;
    }
  } catch { /* the inbox or page may be briefly unavailable; keep waiting */ }
  return false;
}

const FILL_CODE = (code: string) => {
  const visible = (el: Element) => !!(el as HTMLElement).offsetParent;
  const inputs = [...document.querySelectorAll<HTMLInputElement>('input')].filter(visible);
  const single = inputs.filter(el => (el.getAttribute('maxlength') || '').trim() === '1');
  const type = (el: HTMLInputElement, value: string) => {
    el.focus();
    el.value = value;
    el.dispatchEvent(new Event('input', { bubbles: true }));
    el.dispatchEvent(new Event('change', { bubbles: true }));
  };
  if (single.length >= code.length) {
    for (let i = 0; i < code.length; i++) type(single[i], code[i]);
    return true;
  }
  const selectors = [
    'input[autocomplete="one-time-code"]',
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

const AUTOFILL = (creds: { email: string; password: string }) => {
  const set = (el: HTMLInputElement, value: string) => {
    el.focus();
    el.value = value;
    el.dispatchEvent(new Event('input', { bubbles: true }));
    el.dispatchEvent(new Event('change', { bubbles: true }));
  };
  const visible = (el: Element) => !!(el as HTMLElement).offsetParent;
  const emailInput = document.querySelector<HTMLInputElement>('input[type="email"], input[name*="email" i], input[placeholder*="email" i]');
  if (!emailInput || !visible(emailInput)) return false;
  set(emailInput, creds.email);
  const passwordInput = document.querySelector<HTMLInputElement>('input[type="password"]');
  if (passwordInput && visible(passwordInput) && creds.password) set(passwordInput, creds.password);
  return true;
};

async function autofill(page: SignupPage, email: string, password: string): Promise<void> {
  try {
    const filled = await page.evaluate(AUTOFILL, { email, password });
    say(filled ? 'Email entered in the signup form.' : 'Signup form not shown yet; enter the email in the window.');
  } catch {
    say('Could not prefill the form; enter the email in the window.');
  }
}
