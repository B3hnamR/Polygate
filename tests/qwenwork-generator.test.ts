import { test, expect } from 'bun:test';
import { createHash } from 'node:crypto';
import { preserveTestState } from './setup';
import { qFixture } from './qwenwork-fixture';
import { initialSettings, settings } from '../backend/state';
import { qPool } from '../backend/providers/qwenwork/auth';
import { findChromiumExecutable } from '../backend/browser';
import {
  cancelSignup, clearFinishedSignupWorkers, generateEmailLocal, generateHumanName, generatePassword, generateSignupCredentials,
  isTrustedVerificationLink, playwrightProxy, qwenPageLooksReal, removeSignupWorker, resetSignupForTests, resolveQwenExit,
  setSignupDriver, signupStatus, startSignup, startSignupBatch, stopSignupOnShutdown, updateQwenMailProvider,
  type SignupDriver,
} from '../backend/providers/qwenwork/generator';
import { setTempMailLolFetchForTests } from '../backend/tempmail-lol';
import { setTempTfFetchForTests } from '../backend/temptf';
import { QwenAutoGenController, validateQwenAutoGenConfig } from '../backend/providers/qwenwork/autogen';
import { isMailReady, mailState, publicMailSettings, updateMailSettings, withMailScope } from '../backend/providers/zai/mail';

function seedVerifiedMail(domains: string[]) {
  withMailScope('qwenwork', () => {
    updateMailSettings({
      domains,
      inboxUrl: 'https://qwen-mail.example.workers.dev/inbox',
      inboxSecret: 'qwen-secret-123',
      rotateDomains: true,
    });
    const m = mailState();
    m.inboxOk = true;
    for (const d of m.domains || []) {
      d.routingStatus = 'routed';
      d.delivery = { ok: true, domain: d.domain, zoneOk: true, catchAllOk: true, mx: { ok: true, hosts: [] }, checkedAt: Date.now() };
      d.deliveryFingerprint = createHash('sha256').update(JSON.stringify([
        d.domain, d.enabled, d.zoneId, d.catchAllTag, d.routingStatus, m.workerName, m.cfAccountId,
        m.cfAuthMode, m.cfEmail, m.cfApiToken, m.cfGlobalKey, m.inboxUrl, m.inboxSecret,
      ])).digest('hex');
    }
  });
}
import { backupChain, describeRoutes, failoverRoutes, spreadRoutes } from '../backend/transport';
import { createBackup } from '../backend/backup';
import { checklist } from '../backend/checklist';

const hasChromium = Boolean(findChromiumExecutable());
const signupTest = hasChromium ? test : test.skip;

const provider = () => {
  const p = initialSettings().providers.find(p => p.kind === 'qwenwork')!;
  settings.providers = [p];
  settings.routes = [{ id: 'direct', name: 'Direct', kind: 'direct', enabled: true, url: '', models: [] }];
  settings.routeId = 'direct';
  settings.qwenwork = undefined;
  return p;
};

const shell = '<!doctype html><html><body>' + 'qwenwork app shell '.repeat(120) + '</body></html>';

function fakeDriver(events: string[], opts: { failLaunch?: boolean; holdPages?: number } = {}): SignupDriver {
  return {
    geo: async () => Response.json({ countryCode: 'DE', timezone: 'Europe/Berlin' }),
    async launch(launchOpts) {
      events.push('launch');
      expect(launchOpts.args).toContain('--disable-blink-features=AutomationControlled');
      expect(launchOpts.initScripts).toHaveLength(2);
      expect(launchOpts.initScripts[0]).toContain('de-DE');
      expect(launchOpts.timezoneId).toBe('Europe/Berlin');
      expect(launchOpts.userAgent).toContain('Chrome/');
      if (opts.failLaunch) throw new Error('browser failed to start');
      let closed = false;
      return {
        async newPage() {
          return {
            async goto(url: string) { events.push('goto:' + new URL(url).pathname); },
            async evaluate(fn: any, arg: any) {
              events.push('autofill:' + (arg?.email || ''));
              expect(typeof fn).toBe('function');
              return true;
            },
          };
        },
        async close() { closed = true; events.push('close'); },
      };
    },
  };
}

async function waitFor(predicate: () => boolean, ms = 3500) {
  const deadline = Date.now() + ms;
  while (Date.now() < deadline) {
    if (predicate()) return;
    await new Promise(r => setTimeout(r, 25));
  }
  throw new Error('condition not reached in time: ' + JSON.stringify(signupStatus().job?.logs.slice(-5)));
}

function resetEnv(oldPoll: string | undefined) {
  if (oldPoll === undefined) delete process.env.POLYGATE_QWEN_SIGNUP_POLL_MS;
  else process.env.POLYGATE_QWEN_SIGNUP_POLL_MS = oldPoll;
}

test('signup helper validation', () => {
  expect(playwrightProxy('')).toBeUndefined();
  expect(playwrightProxy('http://127.0.0.1:8080')).toEqual({ server: 'http://127.0.0.1:8080' });
  expect(playwrightProxy('socks5://user:p%40ss@127.0.0.1:1080')).toEqual({ server: 'socks5://127.0.0.1:1080', username: 'user', password: 'p@ss' });
  expect(() => playwrightProxy('http://host-only')).toThrow();
  expect(qwenPageLooksReal(200, 'text/html', shell)).toBe(true);
  expect(qwenPageLooksReal(200, 'text/html', '<html>tiny</html>')).toBe(false);
  expect(qwenPageLooksReal(200, 'text/html', 'x'.repeat(2000))).toBe(false);
  expect(qwenPageLooksReal(200, 'application/json', shell)).toBe(false);
  expect(qwenPageLooksReal(403, 'text/html', shell)).toBe(false);
});

signupTest('supervised signup completes through the shared PKCE login and cleans up', async () => {
  const restore = preserveTestState();
  const oldPoll = process.env.POLYGATE_QWEN_SIGNUP_POLL_MS;
  process.env.POLYGATE_QWEN_SIGNUP_POLL_MS = '20';
  const p = provider();
  const events: string[] = [];
  setSignupDriver(fakeDriver(events));
  qFixture.id = 'generated';
  qFixture.holdPolls = 2;
  try {
    const { job } = await startSignup(p, { email: 'new@example.test', password: 'secret-pass', timeoutMinutes: 1 });
    expect(job.state).toBe('starting');
    expect(job.email).toBe('new@example.test');
    expect(settings.routes.some(r => r.ephemeral)).toBe(true);
    await waitFor(() => signupStatus().job?.state === 'complete');
    const done = signupStatus().job!;
    expect(done.uid).toBe('generated');
    expect(done.logs.join('\n')).toContain('Browser identity');
    expect(done.logs.join('\n')).toContain('Exit verified');
    expect(events.some(e => e.startsWith('goto:/users/sign-in'))).toBe(true);
    expect(events).toContain('autofill:new@example.test');
    expect(events).toContain('close');
    const account = qPool().accounts.find(a => a.uid === 'generated');
    expect(account?.token).toBe('device-generated');
    expect(account?.refresh).toBe('refresh-generated');
    expect(settings.routes.some(r => r.ephemeral)).toBe(false);
    expect(JSON.stringify(done)).not.toContain('secret-pass');
    expect(JSON.stringify(done)).not.toContain('device-generated');
    const again = await startSignup(p, {});
    expect(['starting', 'waiting']).toContain(again.job.state);
    cancelSignup();
    await waitFor(() => signupStatus().job?.state === 'cancelled');
  } finally {
    resetSignupForTests();
    qFixture.holdPolls = 0;
    resetEnv(oldPoll);
    restore();
  }
}, 20000);

signupTest('signup cancels, rejects bad input and fails closed without a ready exit', async () => {
  const restore = preserveTestState();
  const oldPoll = process.env.POLYGATE_QWEN_SIGNUP_POLL_MS;
  process.env.POLYGATE_QWEN_SIGNUP_POLL_MS = '20';
  const p = provider();
  setSignupDriver(fakeDriver([]));
  qFixture.id = 'cancelled';
  qFixture.holdPolls = 100000;
  try {
    await expect(startSignup(p, { source: 'psiphon' })).rejects.toThrow('no ready exit');
    await expect(startSignup(p, { source: 'nope' as any })).rejects.toThrow('Unknown signup IP source');
    await expect(startSignup(p, { email: 'not-an-email' })).rejects.toThrow('Invalid signup email');
    await expect(startSignup(p, { timeoutMinutes: 99 })).rejects.toThrow('1–30');
    await expect(startSignup(p, { source: 'pin', proxy: 'ftp://x' })).rejects.toThrow('http(s) or socks');
    expect(settings.routes.some(r => r.ephemeral)).toBe(false);

    await startSignup(p, { timeoutMinutes: 1 });
    await waitFor(() => signupStatus().job?.state === 'waiting');
    await expect(startSignup(p, {})).rejects.toThrow('already running');
    expect(cancelSignup()).toEqual({ ok: true });
    expect(signupStatus().job?.state).toBe('cancelled');
    expect(settings.routes.some(r => r.ephemeral)).toBe(false);
    expect(qPool().accounts.some(a => a.uid === 'cancelled')).toBe(false);
    expect(cancelSignup()).toEqual({ ok: false });
    await new Promise(r => setTimeout(r, 100));
    expect(signupStatus().job?.state).toBe('cancelled');
  } finally {
    resetSignupForTests();
    qFixture.holdPolls = 0;
    resetEnv(oldPoll);
    restore();
  }
}, 20000);

signupTest('a failed browser launch reports the failure and removes the reserved exit', async () => {
  const restore = preserveTestState();
  const p = provider();
  setSignupDriver(fakeDriver([], { failLaunch: true }));
  qFixture.id = 'broken';
  try {
    await startSignup(p, {});
    await waitFor(() => signupStatus().job?.state === 'failed');
    expect(signupStatus().job?.message).toContain('browser failed to start');
    expect(settings.routes.some(r => r.ephemeral)).toBe(false);
    expect(qPool().accounts.some(a => a.uid === 'broken')).toBe(false);
  } finally {
    resetSignupForTests();
    restore();
  }
}, 20000);

signupTest('shutdown stops a running signup without leaving an exit behind', async () => {
  const restore = preserveTestState();
  const p = provider();
  setSignupDriver(fakeDriver([]));
  qFixture.id = 'shutdown';
  qFixture.holdPolls = 100000;
  try {
    await startSignup(p, {});
    await waitFor(() => signupStatus().job?.state === 'waiting');
    stopSignupOnShutdown();
    expect(signupStatus().job?.state).toBe('cancelled');
    expect(settings.routes.some(r => r.ephemeral)).toBe(false);
  } finally {
    resetSignupForTests();
    qFixture.holdPolls = 0;
    restore();
  }
}, 20000);

test('ephemeral signup routes stay hidden from spread/failover/backup/checklist and untrusted verification links are rejected', () => {
  const restore = preserveTestState();
  try {
    provider();
    settings.routes.push({ id: 'qwen-signup:temp', name: 'QwenWork signup exit', kind: 'proxy', url: 'http://127.0.0.1:9999', enabled: true, models: [], managed: true, ephemeral: true, only: 'qwenwork' });
    expect(spreadRoutes().some(r => r.ephemeral)).toBe(false);
    expect(failoverRoutes(settings.routes[0]).some(r => r.ephemeral)).toBe(false);
    expect(backupChain().some(r => r.id === 'qwen-signup:temp')).toBe(false);
    expect(describeRoutes()['qwen-signup:temp']).toBeUndefined();
    expect(createBackup('passphrase123').routes).toBe(1);
    const tempRoute = settings.routes.find(r => r.id === 'qwen-signup:temp')!;
    tempRoute.cooldownUntil = Date.now() + 60_000;
    expect(checklist({ providers: settings.providers, known: [], usable: [], starting: false }).some(i => i.id.includes('qwen-signup:temp'))).toBe(false);

    expect(isTrustedVerificationLink('https://qwenwork.ai/verify?t=1')).toBe('https://qwenwork.ai/verify?t=1');
    expect(isTrustedVerificationLink('https://evil.example/verify?t=1')).toBe('');
    expect(isTrustedVerificationLink('http://qwenwork.ai/verify')).toBe('');
    expect(isTrustedVerificationLink('https://user:pass@qwenwork.ai/verify')).toBe('');
  } finally {
    restore();
  }
});

test('auto-generated credentials use Cloudflare mail domains and PolyGate proxy routes resolve & spread cleanly', async () => {
  const restore = preserveTestState();
  try {
    provider();
    expect(() => generateSignupCredentials()).toThrow(/mail inbox/i);
    // Z.ai mail setup must not satisfy QwenWork's inbox
    withMailScope('zai', () => {
      updateMailSettings({ domains: ['zai-only.example'], inboxUrl: 'https://zai.example.workers.dev/inbox', inboxSecret: 'zai-sec' });
      mailState().inboxOk = true;
    });
    expect(withMailScope('qwenwork', () => isMailReady())).toBe(false);
    expect(withMailScope('qwenwork', () => publicMailSettings().workerName)).toBe('qwen-mail');
    expect(() => generateSignupCredentials()).toThrow(/mail inbox/i);

    seedVerifiedMail(['alpha.example.test', 'beta.example.test']);
    expect(withMailScope('zai', () => publicMailSettings().domains.map(d => d.domain))).toEqual(['zai-only.example']);
    const creds = generateSignupCredentials('beta.example.test');
    expect(creds.name).toMatch(/^[A-Za-z]+ [A-Za-z]+$/);
    expect(creds.email).toMatch(/^[a-z0-9._]+@beta\.example\.test$/);
    expect(creds.password.length).toBeGreaterThanOrEqual(16);
    expect(generateEmailLocal('Gregory Simpson')).toMatch(/(?:gregory|simpson|gsimpson)/);
    expect(generatePassword()).toMatch(/[A-Z]/);

    settings.routes.push(
      { id: 'proxy-1', name: 'EU Proxy 1', kind: 'proxy', url: 'http://127.0.0.1:8001', enabled: true, models: [] },
      { id: 'proxy-2', name: 'US Proxy 2', kind: 'proxy', url: 'http://127.0.0.1:8002', enabled: true, models: [] },
    );
    const first = await resolveQwenExit(['routes'], { checkOnly: true });
    expect(first?.source).toBe('routes');
    expect(['proxy-1', 'proxy-2'].some(id => `route:${id}` === first?.key)).toBe(true);
    const second = await resolveQwenExit(['routes'], { excludeKeys: new Set([first!.key]), checkOnly: true });
    expect(second?.key).not.toBe(first?.key);
  } finally {
    restore();
  }
});

signupTest('batch signup runs concurrent auto-credential workers and supports remove/clear', async () => {
  const restore = preserveTestState();
  const oldPoll = process.env.POLYGATE_QWEN_SIGNUP_POLL_MS;
  process.env.POLYGATE_QWEN_SIGNUP_POLL_MS = '20';
  const p = provider();
  seedVerifiedMail(['qwen-test.example']);
  setSignupDriver(fakeDriver([]));
  qFixture.id = 'batch-1';
  qFixture.holdPolls = 1;
  try {
    const batch = await startSignupBatch(p, { sources: ['direct'], autoCredentials: true, count: 2, concurrency: 2, timeoutMinutes: 1 });
    expect(batch.workers).toHaveLength(1);
    await waitFor(() => signupStatus().workers.filter(w => w.state === 'complete').length === 2);
    const workers = signupStatus().workers;
    expect(workers.every(w => w.email.endsWith('@qwen-test.example') && w.name.length > 3)).toBe(true);
    expect(removeSignupWorker(workers[0].id)).toEqual({ removed: 1 });
    expect(clearFinishedSignupWorkers()).toEqual({ removed: 1 });
  } finally {
    resetSignupForTests();
    qFixture.holdPolls = 0;
    resetEnv(oldPoll);
    restore();
  }
}, 20000);

test('QwenAutoGenController validates config, tracks goal completion, and enforces failure limit', async () => {
  const restore = preserveTestState();
  try {
    const p = provider();
    expect(() => validateQwenAutoGenConfig({ mode: 'goal', target: 5, attemptLimit: 2 })).toThrow(/attemptLimit/);
    expect(() => validateQwenAutoGenConfig({ concurrency: 9 })).toThrow(/concurrency/);
    expect(validateQwenAutoGenConfig({ mailProvider: 'tempmail_lol' }).mailProvider).toBe('tempmail_lol');

    let seq = 0;
    let shouldFail = false;
    const ctrl = new QwenAutoGenController({
      preflight: async () => {},
      launchAttempt: async (_p, cfg, onDone) => {
        const id = `mock-${++seq}`;
        setTimeout(() => {
          onDone({
            id, kind: 'autogen', state: shouldFail ? 'failed' : 'complete', source: 'direct',
            exitLabel: 'Direct', name: 'Test User', email: 'test@example.test', autoCredentials: true,
            message: shouldFail ? 'mock failure' : 'Account added', logs: [], startedAt: Date.now(), finishedAt: Date.now(),
          });
        }, 15);
        return { id, stop: () => {} };
      },
    });
    await ctrl.start(p, { mode: 'goal', target: 2, attemptLimit: 5, concurrency: 2, cooldownSeconds: 0, sources: ['direct'] });
    await new Promise(r => setTimeout(r, 150));
    expect(ctrl.snapshot()).toMatchObject({ status: 'completed', reason: 'goal_reached', counts: { succeeded: 2 } });

    shouldFail = true;
    await ctrl.start(p, { mode: 'attempts', target: 5, attemptLimit: 5, concurrency: 1, cooldownSeconds: 0, failureLimit: 2, sources: ['direct'] });
    await new Promise(r => setTimeout(r, 200));
    expect(ctrl.snapshot()).toMatchObject({ status: 'failed', reason: 'failure_limit', counts: { failed: 2, consecutiveFailures: 2 } });
    ctrl.resetForTests();
  } finally {
    restore();
  }
});

signupTest('newly generated account with 0 credits is rejected and not imported into QwenWork pool', async () => {
  const restore = preserveTestState();
  const oldPoll = process.env.POLYGATE_QWEN_SIGNUP_POLL_MS;
  process.env.POLYGATE_QWEN_SIGNUP_POLL_MS = '20';
  const p = provider();
  const events: string[] = [];
  setSignupDriver(fakeDriver(events));
  qFixture.id = 'zero-credit-acct';
  qFixture.remaining = 0;
  qFixture.holdPolls = 1;
  try {
    await startSignup(p, { email: 'zero@example.test', password: 'secret-pass', timeoutMinutes: 1 });
    await waitFor(() => signupStatus().job?.state === 'failed');
    const done = signupStatus().job!;
    expect(done.state).toBe('failed');
    expect(done.message).toContain('0 credits');
    expect(qPool().accounts).toHaveLength(0);
  } finally {
    resetSignupForTests();
    qFixture.remaining = 120;
    qFixture.holdPolls = 0;
    resetEnv(oldPoll);
    restore();
  }
});

signupTest('temp.tf mailProvider generates email and enters 6-digit code without Cloudflare mail setup', async () => {
  const restore = preserveTestState();
  const oldPoll = process.env.POLYGATE_QWEN_SIGNUP_POLL_MS;
  process.env.POLYGATE_QWEN_SIGNUP_POLL_MS = '20';
  const p = provider();
  const filledCodes: string[] = [];
  let completed = false;
  setSignupDriver({
    geo: async () => Response.json({ countryCode: 'DE', timezone: 'Europe/Berlin' }),
    async launch() {
      return {
        async newPage() {
          return {
            async goto() {},
            async evaluate(fn: any, arg: any) {
              if (typeof arg === 'string' && /^\d{6}$/.test(arg)) {
                filledCodes.push(arg);
                completed = true;
                qFixture.holdPolls = 0;
                return true;
              }
              return fn.name === 'AUTOFILL' ? true : { action: 'idle' };
            },
          };
        },
        async close() {},
      };
    },
  });
  setTempTfFetchForTests((async (input: RequestInfo | URL) => {
    const url = String(input);
    if (url.includes('/account')) return Response.json({ email: 'fresh.temp123@outlook.com' });
    if (url.includes('/check')) {
      return Response.json({
        data: [{ id: 'tf-1', subject: 'QwenWork Verification Code', body: '<p>Your code: <b>849201</b></p>', bodyContentType: 'html', date: new Date().toISOString() }],
        totalReceived: 1,
      });
    }
    return new Response('not found', { status: 404 });
  }) as unknown as typeof fetch);

  qFixture.id = 'temptf-acct';
  qFixture.remaining = 700;
  qFixture.holdPolls = 999;
  try {
    const { job } = await startSignup(p, { source: 'direct', mailProvider: 'temptf', autoCredentials: true, timeoutMinutes: 1 });
    expect(job.mailProvider).toBe('temptf');
    expect(job.email).toBe('fresh.temp123@outlook.com');
    await waitFor(() => completed && signupStatus().job?.state === 'complete');
    expect(filledCodes).toContain('849201');
    expect(qPool().accounts.some(a => a.uid === 'temptf-acct' && a.credits === 700)).toBe(true);
  } finally {
    setTempTfFetchForTests(undefined);
    resetSignupForTests();
    qFixture.remaining = 120;
    qFixture.holdPolls = 0;
    resetEnv(oldPoll);
    restore();
  }
});

signupTest('tempmail_lol requires API key, caches consumed v3 OTP until input renders, imports account, and deletes inbox', async () => {
  const restore = preserveTestState();
  const oldPoll = process.env.POLYGATE_QWEN_SIGNUP_POLL_MS;
  process.env.POLYGATE_QWEN_SIGNUP_POLL_MS = '20';
  const p = provider();
  await expect(startSignup(p, { source: 'direct', mailProvider: 'tempmail_lol', autoCredentials: true }))
    .rejects.toThrow(/TempMail\.lol API key/i);

  updateQwenMailProvider({ mailProvider: 'tempmail_lol', temptf: undefined, tempmailLol: { apiKey: 'tempmail.test.key', domain: '', community: false } });
  let otpChecks = 0;
  let emailFetches = 0;
  let deletedToken = '';
  let completed = false;
  setSignupDriver({
    geo: async () => Response.json({ countryCode: 'DE', timezone: 'Europe/Berlin' }),
    async launch() {
      return {
        async newPage() {
          return {
            async goto() {},
            async evaluate(fn: any, arg: any) {
              if (typeof arg === 'string' && /^\d{6}$/.test(arg)) {
                otpChecks++;
                // First call simulates OTP input not mounted yet; cached code must retry on second call without re-fetching v3.
                if (otpChecks === 1) return false;
                completed = true;
                qFixture.holdPolls = 0;
                return true;
              }
              return fn.name === 'AUTOFILL' ? true : { action: 'idle' };
            },
          };
        },
        async close() {},
      };
    },
  });
  setTempMailLolFetchForTests((async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = String(input);
    if (url.endsWith('/inboxes') && init?.method === 'POST') {
      return Response.json({ address: 'john.doe@lol.example', token: 'v3-tok-1', expires_at: Date.now() + 3600_000 }, { status: 201 });
    }
    if (url.includes('/inboxes/v3-tok-1/emails')) {
      emailFetches++;
      if (emailFetches > 1) return Response.json({ emails: [], expired: false });
      return Response.json({
        emails: [{ id: 'm1', subject: 'Code', body: 'Verification code: 554433', date: Date.now() }],
        expired: false,
      });
    }
    if (url.endsWith('/inboxes/v3-tok-1') && init?.method === 'DELETE') {
      deletedToken = 'v3-tok-1';
      return new Response(null, { status: 204 });
    }
    return new Response('not found', { status: 404 });
  }) as unknown as typeof fetch);

  qFixture.id = 'lol-acct';
  qFixture.remaining = 700;
  qFixture.holdPolls = 999;
  try {
    const { job } = await startSignup(p, { source: 'direct', mailProvider: 'tempmail_lol', autoCredentials: true, timeoutMinutes: 1 });
    expect(job.mailProvider).toBe('tempmail_lol');
    expect(job.email).toBe('john.doe@lol.example');
    await waitFor(() => completed && signupStatus().job?.state === 'complete');
    await new Promise(r => setTimeout(r, 40));
    expect(otpChecks).toBe(2);
    expect(emailFetches).toBe(1);
    expect(deletedToken).toBe('v3-tok-1');
    expect(qPool().accounts.some(a => a.uid === 'lol-acct' && a.credits === 700)).toBe(true);
  } finally {
    setTempMailLolFetchForTests(undefined);
    resetSignupForTests();
    qFixture.remaining = 120;
    qFixture.holdPolls = 0;
    resetEnv(oldPoll);
    restore();
  }
});
