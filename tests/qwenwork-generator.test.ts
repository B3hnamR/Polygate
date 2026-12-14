import { test, expect } from 'bun:test';
import { preserveTestState } from './setup';
import { qFixture } from './qwenwork-fixture';
import { initialSettings, settings } from '../backend/state';
import { qPool } from '../backend/qwenwork-auth';
import { findChromiumExecutable } from '../backend/browser';
import {
  cancelSignup, playwrightProxy, qwenPageLooksReal, resetSignupForTests, setSignupDriver, signupStatus, startSignup, stopSignupOnShutdown,
  type SignupDriver,
} from '../backend/qwenwork-generator';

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
