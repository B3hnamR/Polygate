import { afterAll, afterEach, beforeAll, beforeEach, expect, test } from 'bun:test';
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, utimesSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { inspectKiloConfig, stripJsonComments, syncKiloReasoning } from '../backend/client-sync';
import { addVerified, storedProxies } from '../backend/proxy-engine';
import { settings } from '../backend/state';
import { AutoGenerateController, validateAutoGenConfig } from '../backend/providers/zai/autogen';
import { findGeneratorDir, findMailWorkerDir, playwrightBrowsersDir, runDoctor } from '../backend/providers/zai/doctor';
import { clearFinishedWorkers, getWorkerDetails, importGeneratedResultFiles, launchManualWorkers, listWorkers, publicGeneratorSettings, pruneGeneratorArtifacts, removeWorkerProfiles, resolveWorkerExit, spawnGeneratorWorker, updateGeneratorSettings } from '../backend/providers/zai/generator';
import { adoptGeneratedAccount, accountPassword, MAX_ZAI_ACCOUNTS, publicAccounts } from '../backend/providers/zai/auth';
import { domainDeliveryStatus, mailState, testWorkerInbox, updateMailSettings } from '../backend/providers/zai/mail';
import { zaiAccounts } from '../backend/providers/zai/pool';
import { preserveTestState } from './setup';
import { clearZaiProxyLists, lookupProxyCountries, markZaiProxyOutcome, pickZaiSignupProxy, zaiProxyStatus } from '../backend/providers/zai/proxies';

const realFetch = globalThis.fetch;
async function setupVerifiedFixtureMail() {
  updateMailSettings({
    cfApiToken: 'fixture-token',
    cfAccountId: '0123456789abcdef0123456789abcdef',
    inboxUrl: 'https://fixture.workers.dev/inbox',
    inboxSecret: 'fixture-secret',
    rotateDomains: true,
    domains: ['example.com'],
  });
  mailState().domains![0].routingStatus = 'routed';
  const prevFetch = globalThis.fetch;
  globalThis.fetch = (async (input: any) => {
    const url = new URL(String(input));
    if (url.hostname === 'fixture.workers.dev') return Response.json([]);
    if (url.pathname.endsWith('/zones')) {
      return Response.json({ success: true, result: [{ id: 'zone-fixture', name: 'example.com', status: 'active', account: { id: '0123456789abcdef0123456789abcdef' } }] });
    }
    if (url.pathname.endsWith('/catch_all')) {
      return Response.json({ success: true, result: { enabled: true, matchers: [{ type: 'all' }], actions: [{ type: 'worker', value: ['zai-mail'] }] } });
    }
    if (url.pathname.endsWith('/dns_records')) {
      return Response.json({
        success: true,
        result: ['route1.mx.cloudflare.net', 'route2.mx.cloudflare.net', 'route3.mx.cloudflare.net'].map(content => ({ name: 'example.com', content })),
      });
    }
    throw new Error(`Unexpected fixture URL: ${url}`);
  }) as typeof fetch;
  try {
    expect((await testWorkerInbox()).ok).toBe(true);
    expect((await domainDeliveryStatus('example.com')).ok).toBe(true);
  } finally {
    globalThis.fetch = prevFetch;
  }
}
let tempDir = '';
let restore: () => void;
beforeAll(() => { restore = preserveTestState(); });
afterAll(() => restore());

function generatedAccountApi(uid: string) {
  const codingToken = fakeJwt(uid);
  const seen: string[] = [];
  globalThis.fetch = (async (url: any) => {
    const path = new URL(String(url)).pathname;
    seen.push(path);
    if (path.endsWith('/oauth/cli/init')) return Response.json({ code: 0, data: { flow_id: 'fixture', poll_token: 'fixture-poll', authorize_url: 'https://chat.z.ai/oauth?state=fixture' } });
    if (path.endsWith('/api/oauth/authorize')) return Response.json({ redirect_url: 'https://zcode.z.ai/app/oauth/login?code=code-abc123&state=fixture' });
    if (path.endsWith('/oauth/cli/callback/zai')) return Response.json({ code: 0 });
    if (path.endsWith('/oauth/cli/poll/fixture')) return Response.json({ code: 0, data: { status: 'ready', token: codingToken } });
    if (path.endsWith('/zcode-plan/billing/balance')) return Response.json({ code: 0, data: { plans: [{ user_plan_id: 'up1', plan_id: 'zcode-v3-start-plan-0817', status: 'active' }], balances: [{ user_plan_id: 'up1', show_name: 'GLM-5.4', available_units: 100, total_units: 100 }] } });
    throw new Error('Unexpected fixture endpoint ' + path);
  }) as any;
  return { seen, codingToken };
}

function fakeJwt(id: string): string {
  const h = Buffer.from(JSON.stringify({ alg: 'HS256', typ: 'JWT' })).toString('base64url');
  const b = Buffer.from(JSON.stringify({ user_id: id, exp: Math.floor(Date.now() / 1000) + 7200 })).toString('base64url');
  return `${h}.${b}.sig`;
}

beforeEach(async () => {
  tempDir = mkdtempSync(join(tmpdir(), 'polygate-gen-'));
  zaiAccounts().length = 0;
  await clearZaiProxyLists('all');
  if (settings.zai) delete settings.zai.generator;
  clearFinishedWorkers();
});

afterEach(() => {
  globalThis.fetch = realFetch;
  try {
    rmSync(tempDir, { recursive: true, force: true });
  } catch {}
});

test('client-sync strips JSONC comments, inspects Kilo models, and patches reasoning + backup atomically', () => {
  const kiloPath = join(tempDir, 'kilo.jsonc');
  writeFileSync(
    kiloPath,
    `{
      // user comment
      "provider": {
        "polygate": {
          "options": { "baseURL": "http://127.0.0.1:8788/v1" },
          "models": {
            "glm-5.4": { "name": "GLM-5.4" },
            "text-embed-3": { "name": "Embed" },
          }
        }
      }
    }`,
    'utf8'
  );

  const inspected = inspectKiloConfig(kiloPath);
  expect(inspected.found).toBe(true);
  expect(inspected.gatewayProviders).toEqual(['polygate']);
  // client_sync.py flags reasoning models only: an embedding model under a
  // Polygate provider must never get a thinking selector.
  expect(inspected.modelsMissingFlag).toEqual(['glm-5.4']);
  expect(inspected.needsSync).toBe(true);

  const dry = syncKiloReasoning({ path: kiloPath, dryRun: true });
  expect(dry.models).toEqual(['glm-5.4']);

  const res = syncKiloReasoning({ path: kiloPath });
  expect(res.ok).toBe(true);
  expect(res.changed).toBe(1);
  expect(existsSync(res.backup)).toBe(true);

  const updated = JSON.parse(stripJsonComments(readFileSync(kiloPath, 'utf8')));
  expect(updated.provider.polygate.models['glm-5.4'].reasoning).toBe(true);
  expect(updated.provider.polygate.models['glm-5.4'].variants.high.reasoning_effort).toBe('high');
  expect(updated.provider.polygate.models['glm-5.4'].variants.max.reasoning_effort).toBe('max');
  expect(updated.provider.polygate.models['text-embed-3'].reasoning).toBeUndefined();
  expect(inspectKiloConfig(kiloPath).needsSync).toBe(false);
});

test('client-sync recognises a remote Polygate server, not just loopback', () => {
  const kiloPath = join(tempDir, 'kilo-remote.jsonc');
  writeFileSync(
    kiloPath,
    `{
      "provider": {
        "remote": {
          "options": { "baseURL": "https://polygate.example/v1" },
          "models": { "glm-5.4": { "name": "GLM-5.4" } }
        },
        "stranger": {
          "options": { "baseURL": "https://localhost.evil.test/v1" },
          "models": { "glm-5.4": { "name": "GLM-5.4" } }
        }
      }
    }`,
    'utf8'
  );

  expect(inspectKiloConfig(kiloPath).gatewayProviders).toEqual([]);

  const previous = settings.https;
  settings.https = { mode: 'domain', domain: 'polygate.example', httpPort: 80, redirect: true };
  try {
    // A remote install is still this gateway; a lookalike host is not.
    expect(inspectKiloConfig(kiloPath).gatewayProviders).toEqual(['remote']);
  } finally {
    settings.https = previous;
  }
});

test('zai-doctor locates bundled generator/mail-worker/captcha-mint resources cleanly', async () => {
  expect(findGeneratorDir()).toContain('generator');
  expect(findMailWorkerDir()).toContain('mail-worker');
  const prevBw = process.env.PLAYWRIGHT_BROWSERS_PATH;
  delete process.env.PLAYWRIGHT_BROWSERS_PATH;
  try {
    if (process.platform === 'linux') expect(playwrightBrowsersDir()).toEndWith('ms-playwright');
    else expect(playwrightBrowsersDir()).toBe('');
    process.env.PLAYWRIGHT_BROWSERS_PATH = join(tempDir, 'custom-browsers');
    expect(playwrightBrowsersDir()).toBe(join(tempDir, 'custom-browsers'));
  } finally {
    if (prevBw === undefined) delete process.env.PLAYWRIGHT_BROWSERS_PATH;
    else process.env.PLAYWRIGHT_BROWSERS_PATH = prevBw;
  }
  const report = await runDoctor(true);
  expect(report.checks.find(c => c.id === 'generator_scripts')?.ok).toBe(true);
  expect(report.checks.find(c => c.id === 'mail_worker')?.ok).toBe(true);
  expect(report.checks.find(c => c.id === 'captcha_mint')?.ok).toBe(true);
}, 30_000);

test('zai-proxies filters used/bad/dead/country lists cleanly and Lookup resolves country codes', async () => {
  const original = findGeneratorDir()!;
  writeFileSync(join(tempDir, 'main.py'), '');
  writeFileSync(join(tempDir, 'proxy_pool.py'), `import sys\nfrom pathlib import Path\nsys.path.insert(0,${JSON.stringify(original).replace(/\\\\/g, '/')})\nsource=Path(${JSON.stringify(join(original, 'proxy_pool.py')).replace(/\\\\/g, '/')})\nexec(compile(source.read_text(encoding='utf-8'),str(source),'exec'),globals())\nprobe_detailed=lambda url,timeout:(0.08,'')\ngeo.lookup_many=lambda hosts,**kw:{h:('US' if h=='5.6.7.8' else 'DE') for h in hosts}\n`);
  updateGeneratorSettings({ zcodeautoDir: tempDir });
  addVerified(
    [
      { url: 'http://1.2.3.4:8080', proxy: 'http://1.2.3.4:8080', proto: 'http', host: '1.2.3.4', port: 8080 },
      { url: 'socks5://5.6.7.8:1080', proxy: 'socks5://5.6.7.8:1080', proto: 'socks5', host: '5.6.7.8', port: 1080 },
    ],
    new Map([
      ['http://1.2.3.4:8080', { latency: 120, status: 200 }],
      ['socks5://5.6.7.8:1080', { latency: 80, status: 200 }],
    ])
  );
  expect(storedProxies().length).toBeGreaterThanOrEqual(2);

  await lookupProxyCountries(['1.2.3.4', '5.6.7.8']);
  const { verifyPoolForZaiSignup } = await import('../backend/providers/zai/proxies');
  expect((await verifyPoolForZaiSignup()).error).toBe('');
  expect(await pickZaiSignupProxy({ types: 'socks5', countryFilter: 'US' })).toBe('socks5://5.6.7.8:1080');
  await markZaiProxyOutcome('socks5://5.6.7.8:1080', 'used');
  expect(await pickZaiSignupProxy({ types: 'socks5', countryFilter: 'US' })).toBeNull();
  expect(zaiProxyStatus().usedCount).toBe(1);

  await clearZaiProxyLists('used');
  expect(zaiProxyStatus().usedCount).toBe(0);
}, 20_000);

test('zai-generator persists masked AI Judge settings, resolves direct exit, and imports result token files', async () => {
  const pub = updateGeneratorSettings({
    inviteCode: 'CODE123',
    options: { browsers: 2, captcha: 'mint', browserDisplay: 'headless' },
    aiJudge: { url: 'https://api.openai.com/v1', model: 'gpt-4o-mini', apiKey: 'sk-secret-judge' },
  });
  expect(pub.aiJudge.apiKey).toBe('••••••••');
  expect(pub.aiJudge.apiKeySet).toBe(true);
  expect(publicGeneratorSettings().options.captcha).toBe('mint');

  const direct = await resolveWorkerExit(['direct']);
  expect(direct?.ipSource).toBe('direct');

  const fakeOut = join(tempDir, 'out');
  mkdirSync(join(fakeOut, 'results'), { recursive: true });
  const uid = '33333333-3333-4333-8333-333333333333';
  const api = generatedAccountApi(uid);
  writeFileSync(join(fakeOut, 'results', 'startplan_gen.txt'), `gen@example.com:pw123:${fakeJwt(uid)}\n`, 'utf8');
  const imp = await importGeneratedResultFiles(fakeOut);
  expect(imp.imported).toBe(1);
  expect(zaiAccounts().some(a => a.id === uid && a.source === 'generator')).toBe(true);
  expect(zaiAccounts()[0].token).toBe(api.codingToken);
  expect(api.seen).toContain('/api/v1/oauth/cli/init');
});

test('worker completion reads only its own files and serves full private log and password after registration', async () => {
  const uid = '44444444-4444-4444-8444-444444444444';
  const chat = `eyJhbGciOiJIUzI1NiJ9.${Buffer.from(JSON.stringify({ id: uid, email: 'worker@example.com', region: 'overseas', cli: false })).toString('base64url')}.sig`;
  const script = `import os, json\nfrom pathlib import Path\np=Path(os.environ['ZAI_OUTPUT_DIR'])\ns=os.environ['ZAI_OUT_SUFFIX']\n(p/'results'/('accounts'+s+'.txt')).write_text('worker@example.com:secret-password:${chat}\\n')\n(p/'results'/('plans'+s+'.jsonl')).write_text(json.dumps({'email':'worker@example.com','starter':True,'start_plan':True})+'\\n')\nPath(os.environ['ZAI_LOG_FILE']).write_text('FULL PRIVATE LOG\\n'+'older line\\n'*100)\nprint('1 fully created (1 with Starter plan)',flush=True)\nprint('AUTO_GENERATE_RESULT '+json.dumps({'category':'generated','email':'worker@example.com'}),flush=True)\nif os.environ['ZAI_AUTO_GENERATE']=='1':\n assert os.environ['ZAI_ROUTE_POLICY']=='direct'\n assert os.environ['ZAI_PROXY_RETRIES']=='0'\n assert os.environ['ZAI_CLAIM_START']=='1'\n Path(os.environ['ZAI_AUTO_ROUTE_FILE']).write_text(json.dumps({'proxy':''}))\n`;
  writeFileSync(join(tempDir, 'main.py'), script);
  updateGeneratorSettings({ zcodeautoDir: tempDir, options: { ipSources: ['direct'], captcha: 'classic', claimStart: false } });
  await setupVerifiedFixtureMail();
  const api = generatedAccountApi(uid);
  const spawned = await spawnGeneratorWorker({ kind: 'autogen', attemptId: 'fixture-run-1', ipSources: ['direct'], captcha: 'classic' });
  await expect(getWorkerDetails(spawned.worker.id, spawned.worker.startedAt, 'password')).rejects.toMatchObject({ status: 409 });
  const worker = await spawned.done;
  expect(worker.category).toBe('qualified');
  expect(worker.imported).toBe(1);
  expect(worker.accountId).toBe(uid);
  const publicWorker = listWorkers().find(w => w.id === worker.id)!;
  expect(publicWorker.hasLog).toBe(true);
  expect(publicWorker.hasPassword).toBe(true);
  expect(publicWorker).not.toHaveProperty('password');
  expect(JSON.stringify(publicWorker)).not.toContain(chat);
  expect(await getWorkerDetails(worker.id, worker.startedAt, 'password')).toEqual({ password: 'secret-password' });
  expect((await getWorkerDetails(worker.id, worker.startedAt, 'log')).log).toStartWith('FULL PRIVATE LOG');
  await expect(getWorkerDetails(worker.id, worker.startedAt + 1, 'log')).rejects.toMatchObject({ status: 404 });
  expect(zaiAccounts()[0].token).toBe(api.codingToken);
});

test('AutoGenerateController runs to goal completion, handles duplicates, pauses on email_domain_blocked, and recovers interrupted runs', async () => {
  const cfg = validateAutoGenConfig({ mode: 'goal', target: 2, attemptLimit: 5, concurrency: 2, cooldownSeconds: 0 });
  const journal = join(tempDir, 'autogen.json');

  let seq = 0;
  const ctrl = new AutoGenerateController({
    journalPath: journal,
    hooks: {
      preflight: async () => ({ ok: true }),
      launchAttempt: async attemptId => ({
        stop: () => {},
        done: (async () => {
          seq++;
          if (seq === 1) return { attemptId, qualified: true, accountId: 'acc-a' };
          if (seq === 2) return { attemptId, qualified: true, accountId: 'acc-a' }; // duplicate
          return { attemptId, qualified: true, accountId: 'acc-b' };
        })(),
      }),
    },
  });

  await ctrl.start(cfg);
  for (let i = 0; i < 40 && ctrl.snapshot().status === 'running'; i++) {
    await new Promise(r => setTimeout(r, 20));
  }
  const snap = ctrl.snapshot();
  expect(snap.status).toBe('completed');
  expect(snap.counts.qualified).toBe(2);
  expect(snap.counts.duplicates).toBe(1);

  // EMAIL_DOMAIN_BLOCKED pauses run immediately
  const blockedCtrl = new AutoGenerateController({
    journalPath: join(tempDir, 'autogen-blocked.json'),
    hooks: {
      preflight: async () => ({ ok: true }),
      launchAttempt: async attemptId => ({
        stop: () => {},
        done: Promise.resolve({ attemptId, qualified: false, category: 'email_domain_blocked' }),
      }),
    },
  });
  await blockedCtrl.start({ mode: 'goal', target: 5, attemptLimit: 5, concurrency: 1, cooldownSeconds: 0 });
  for (let i = 0; i < 20 && blockedCtrl.snapshot().status === 'running'; i++) {
    await new Promise(r => setTimeout(r, 20));
  }
  expect(blockedCtrl.snapshot().status).toBe('paused');
  expect(blockedCtrl.snapshot().reason).toBe('email_domain_blocked');

  // Persisted 'running' journal recovers as 'interrupted' on reload
  writeFileSync(journal, JSON.stringify({ status: 'running', runId: 'r1', counts: { qualified: 1 } }), 'utf8');
  const recovered = new AutoGenerateController({ journalPath: journal });
  expect(recovered.snapshot().status).toBe('interrupted');
  expect(recovered.snapshot().reason).toBe('process_restart');
});

test('autogen validates the original limits and never starts surplus workers for a one-account goal', async () => {
  expect(() => validateAutoGenConfig({ target: 5, attemptLimit: 4 })).toThrow(/at least target/);
  expect(() => validateAutoGenConfig({ concurrency: 0 })).toThrow(/concurrency/);
  expect(validateAutoGenConfig({ mode: 'attempts', concurrency: 100, timeoutSeconds: 3600, attemptLimit: 10000 }).concurrency).toBe(100);
  let launched = 0;
  let finish!: (outcome: any) => void;
  const controller = new AutoGenerateController({ journalPath: join(tempDir, 'goal.json'), hooks: {
    preflight: async () => ({ ok: true }),
    launchAttempt: async () => { launched++; return { stop: () => {}, done: new Promise(resolve => { finish = resolve; }) }; },
  } });
  await controller.start({ target: 1, attemptLimit: 5, concurrency: 3, cooldownSeconds: 0 });
  await Bun.sleep(30);
  expect(launched).toBe(1);
  finish({ qualified: true, category: 'qualified', accountId: 'one-account' });
  await Bun.sleep(30);
  expect(controller.snapshot().status).toBe('completed');
  expect(controller.snapshot().counts.qualified).toBe(1);
});

test('stop during asynchronous launch keeps the slot owned until its worker finishes', async () => {
  let releaseLaunch!: () => void;
  let finish!: (outcome: any) => void;
  let stopped = false;
  const gate = new Promise<void>(resolve => { releaseLaunch = resolve; });
  const controller = new AutoGenerateController({ journalPath: join(tempDir, 'stop.json'), hooks: {
    preflight: async () => ({ ok: true }),
    launchAttempt: async () => { await gate; return { stop: () => { stopped = true; }, done: new Promise(resolve => { finish = resolve; }) }; },
  } });
  await controller.start({ target: 1, attemptLimit: 1, cooldownSeconds: 0 });
  await Bun.sleep(20);
  expect(controller.snapshot().active).toBe(1);
  controller.stop();
  expect(controller.snapshot().status).toBe('stopping');
  await expect(controller.start()).rejects.toMatchObject({ status: 409 });
  releaseLaunch();
  await Bun.sleep(20);
  expect(stopped).toBe(true);
  finish({ qualified: true, category: 'qualified', accountId: 'late-account' });
  await Bun.sleep(20);
  expect(controller.snapshot().status).toBe('stopped');
  expect(controller.snapshot().counts.qualified).toBe(0);
});

test('failure limit terminates a run and restart records each reserved attempt as interrupted', async () => {
  const journal = join(tempDir, 'limits.json');
  const controller = new AutoGenerateController({ journalPath: journal, hooks: {
    preflight: async () => ({ ok: true }),
    launchAttempt: async attemptId => ({ stop: () => {}, done: Promise.resolve({ attemptId, category: 'captcha_failed' }) }),
  } });
  await controller.start({ target: 1, attemptLimit: 2, concurrency: 1, failureLimit: 1, cooldownSeconds: 0 });
  await Bun.sleep(30);
  expect(controller.snapshot().status).toBe('failed');
  expect(controller.snapshot().reason).toBe('failure_limit');
  writeFileSync(journal, JSON.stringify({ status: 'paused', counts: { attempts: 2, completedAttempts: 0 }, activeAttempts: [{ id: 'a' }, { id: 'b' }] }));
  const recovered = new AutoGenerateController({ journalPath: journal }).snapshot();
  expect(recovered.status).toBe('interrupted');
  expect(recovered.counts.completedAttempts).toBe(2);
  expect(recovered.counts.interruptedAttempts).toBe(2);
});

test('a durable registration survives restart and late Stop without double-counting', async () => {
  const journal = join(tempDir, 'receipt.json');
  let attempt = '';
  let finish!: (outcome: any) => void;
  const controller = new AutoGenerateController({ journalPath: journal, hooks: {
    preflight: async () => ({ ok: true }),
    launchAttempt: async attemptId => { attempt = attemptId; return { stop: () => {}, done: new Promise(resolve => { finish = resolve; }) }; },
  } });
  await controller.start({ target: 1, attemptLimit: 1, cooldownSeconds: 0 });
  await Bun.sleep(20);
  controller.recordRegistration(attempt, 'durable-account');
  const recovered = new AutoGenerateController({ journalPath: journal }).snapshot();
  expect(recovered.counts.qualified).toBe(1);
  expect(recovered.counts.interruptedAttempts).toBe(0);
  expect(() => controller.recordRegistration(attempt, 'other-account')).toThrow(/identity/);
  expect(() => controller.recordRegistration('foreign-1', 'durable-account')).toThrow();
  controller.stop();
  finish({ attemptId: attempt, category: 'stopped' });
  await Bun.sleep(20);
  expect(controller.snapshot().counts.qualified).toBe(1);
  expect(new AutoGenerateController({ journalPath: journal }).snapshot().counts.qualified).toBe(1);
});

test('a full pool refuses new accounts and Auto Generate stops with pool_full instead of launching', async () => {
  const pool = zaiAccounts();
  for (let i = 0; i < MAX_ZAI_ACCOUNTS; i++) pool.push({ id: `full-${i}`, email: `full${i}@example.test`, name: '', token: 't', deviceMid: 'd', expiresAt: 0, enabled: true, addedAt: 1 });
  expect(() => adoptGeneratedAccount('new@example.test', fakeJwt('77777777-7777-4777-8777-777777777777'), 'mid')).toThrow(/at most 2000/);
  // An existing account can still be refreshed at the cap.
  expect(() => adoptGeneratedAccount('full0@example.test', fakeJwt('full-0'), 'mid')).not.toThrow();
  let launched = 0;
  const controller = new AutoGenerateController({ journalPath: join(tempDir, 'full.json'), hooks: {
    preflight: async () => ({ ok: true }),
    launchAttempt: async () => { launched++; return { stop: () => {}, done: new Promise(() => {}) }; },
  } });
  await controller.start({ target: 1, attemptLimit: 1, cooldownSeconds: 0 });
  await Bun.sleep(30);
  expect(launched).toBe(0);
  expect(controller.snapshot().status).toBe('failed');
  expect(controller.snapshot().reason).toBe('pool_full');
});

test('filling the account pool while a sibling is active prevents replacement workers', async () => {
  const pool = zaiAccounts();
  for (let i = 0; i < MAX_ZAI_ACCOUNTS - 1; i++) {
    pool.push({ id: `near-full-${i}`, email: '', name: '', token: 't', deviceMid: 'd', expiresAt: 0, enabled: true, addedAt: 1 });
  }
  const finish: Array<(result: { category: string }) => void> = [];
  const controller = new AutoGenerateController({ journalPath: join(tempDir, 'fills-during-run.json'), hooks: {
    preflight: async () => ({ ok: true }),
    launchAttempt: async attemptId => {
      const attempt = Promise.withResolvers<{ category: string }>();
      finish.push(attempt.resolve);
      return { stop: () => attempt.resolve({ category: 'stopped' }), done: attempt.promise.then(result => ({ ...result, attemptId })) };
    },
  } });
  await controller.start({ target: 3, attemptLimit: 5, concurrency: 2, cooldownSeconds: 0 });
  try {
    await Bun.sleep(30);
    expect(finish).toHaveLength(2);
    pool.push({ ...pool[0], id: 'last-slot' });
    finish[0]({ category: 'no_plan' });
    await Bun.sleep(100);
    expect(finish).toHaveLength(2);
    finish[1]({ category: 'no_plan' });
    await Bun.sleep(100);
    expect(controller.snapshot().reason).toBe('pool_full');
  } finally {
    controller.stop();
  }
});

test("worker cleanup removes only that worker's profiles and caps logs and screenshots, never recovery files", () => {
  const out = join(tempDir, 'artifacts');
  for (const d of ['profiles', 'results', 'screenshots', join('logs', 'workers')]) mkdirSync(join(out, d), { recursive: true });
  const mine = ['.pw-profileauto-run-1', '.pw-profile-auto-run-1-abc-user'];
  const other = ['.pw-profileauto-run-2', '.pw-profile-auto-run-2-def-user'];
  for (const p of [...mine, ...other]) mkdirSync(join(out, 'profiles', p, 'Default'), { recursive: true });
  const recovery = ['accountsauto-run-1.txt', 'plansauto-run-1.jsonl', 'startplan_claimed.txt', 'starterauto-run-1.txt'];
  for (const f of recovery) writeFileSync(join(out, 'results', f), 'keep');
  writeFileSync(join(out, 'registered.json'), '{"emails":[]}');
  removeWorkerProfiles(out, 'auto-run-1');
  expect(readdirSync(join(out, 'profiles')).sort()).toEqual(other.sort());

  const base = Date.now() / 1000;
  for (let i = 0; i < 5; i++) {
    const log = join(out, 'logs', 'workers', `w${i}.log`);
    const shot = join(out, 'screenshots', `s${i}.png`);
    writeFileSync(log, 'x'); writeFileSync(shot, 'x');
    utimesSync(log, base - 100 + i, base - 100 + i); utimesSync(shot, base - 100 + i, base - 100 + i);
  }
  pruneGeneratorArtifacts(out, 2, 3);
  expect(readdirSync(join(out, 'logs', 'workers')).sort()).toEqual(['w3.log', 'w4.log']);
  expect(readdirSync(join(out, 'screenshots')).sort()).toEqual(['s2.png', 's3.png', 's4.png']);
  expect(readdirSync(join(out, 'results')).sort()).toEqual(recovery.sort());
  expect(existsSync(join(out, 'registered.json'))).toBe(true);
});

test('a multi-worker start that fails part way reports the workers that started plus the error', async () => {
  let calls = 0;
  const kinds: (string | undefined)[] = [];
  const spawn = async (o: any) => {
    kinds.push(o.kind);
    if (++calls === 2) throw new Error('No proxy or exit route available');
    return { worker: { id: `w-${calls}` } };
  };
  expect(await launchManualWorkers(3, {}, spawn)).toEqual({ started: ['w-1'], error: 'No proxy or exit route available' });
  expect(calls).toBe(2);
  expect(kinds).toEqual(['manual', 'manual']);
  expect(await launchManualWorkers(2, {}, async () => ({ worker: { id: 'ok' } }))).toEqual({ started: ['ok', 'ok'], error: '' });
  await expect(launchManualWorkers(2, {}, async () => { throw new Error('mail not ready'); })).rejects.toMatchObject({ status: 400, message: 'mail not ready' });
});

test('an inbox that rejects the poll stops the worker at once and withdraws email readiness', async () => {
  writeFileSync(join(tempDir, 'main.py'), "import time\nprint('inbox poll got HTTP 401: {\"error\":\"unauthorized\"}', flush=True)\ntime.sleep(60)\n");
  updateGeneratorSettings({ zcodeautoDir: tempDir, options: { ipSources: ['direct'], captcha: 'classic', claimStart: false } });
  await setupVerifiedFixtureMail();
  const began = Date.now();
  const spawned = await spawnGeneratorWorker({ kind: 'manual', ipSources: ['direct'], captcha: 'classic' });
  const worker = await spawned.done;
  expect(Date.now() - began).toBeLessThan(20_000);
  expect(worker.category).toBe('mail_error');
  expect(settings.zai!.mail!.inboxOk).toBe(false);
  expect(worker.logs.some(l => l.includes('open Email setup'))).toBe(true);
}, 30_000);

test('four-field token_v2 records are adopted with private password and renewable session grant', async () => {
  const email = 'renewable@example.test';
  const token = `eyJhbGciOiJIUzI1NiJ9.${Buffer.from(JSON.stringify({ email, aud: 'web', exp: Math.floor(Date.now()/1000)+3600 })).toString('base64url')}.sig`;
  const password = 'Test-password-123';
  const grant = 'test-refresh-cookie';
  updateGeneratorSettings({ zcodeautoDir: tempDir });
  // generatorOutputDir is managed by the gateway, not the script directory.
  const { generatorOutputDir } = await import('../backend/providers/zai/generator');
  const file = join(generatorOutputDir(), 'results', 'starter-session-test.txt');
  writeFileSync(file, `${email}:${password}:${grant}:${token}\n`);
  const uid = '12345678-1234-4234-8234-123456789abc';
  generatedAccountApi(uid);
  try {
    const result = await importGeneratedResultFiles();
    expect(result.imported).toBe(1);
    const account = zaiAccounts().find(a => a.id === uid)!;
    expect(account.refreshCookie).toBe(grant);
    expect(account.chatToken).toBe(token);
    expect(accountPassword(uid)).toBe(password);
    expect(JSON.stringify(publicAccounts())).not.toContain(password);
    expect(JSON.stringify(publicAccounts())).not.toContain(grant);
    expect(JSON.stringify(publicAccounts())).not.toContain(token);
    expect(publicAccounts().accounts[0].hasPassword).toBe(true);
  } finally { rmSync(file, { force: true }); }
});

test('timed-out workers log reason with failed status and expose hasLog; solving captcha extends deadline by post-captcha grace', async () => {
  await setupVerifiedFixtureMail();
  updateGeneratorSettings({ zcodeautoDir: tempDir, options: { ipSources: ['direct'], captcha: 'classic', claimStart: false } });

  // 1. Timeout without captcha solved marks status=failed, category=timeout, hasLog=true, and logs the reason.
  writeFileSync(join(tempDir, 'main.py'), "import os, pathlib, time\np = pathlib.Path(os.environ['ZAI_LOG_FILE']); p.parent.mkdir(parents=True, exist_ok=True); p.write_text('starting attempt\\n', encoding='utf-8')\nprint('starting attempt', flush=True)\ntime.sleep(60)\n");
  const timedSpawn = await spawnGeneratorWorker({ kind: 'manual', ipSources: ['direct'], captcha: 'classic', timeoutSeconds: 1, postCaptchaGraceSeconds: 0 });
  const timed = await timedSpawn.done;
  expect(timed.category).toBe('timeout');
  expect(timed.status).toBe('failed');
  expect(timed.logs.some(l => l.includes('[timeout] Attempt timed out after 1s'))).toBe(true);
  const listedTimed = listWorkers().find(w => w.id === timed.id)!;
  expect(listedTimed.hasLog).toBe(true);

  // 2. Solving captcha extends a tight deadline via postCaptchaGraceSeconds so the attempt can complete.
  writeFileSync(join(tempDir, 'main.py'), "import time\ntime.sleep(0.2)\nprint('Captcha solved!', flush=True)\ntime.sleep(2.3)\nprint('done cleanly', flush=True)\n");
  const graceSpawn = await spawnGeneratorWorker({ kind: 'manual', ipSources: ['direct'], captcha: 'classic', timeoutSeconds: 2, postCaptchaGraceSeconds: 5 });
  const graced = await graceSpawn.done;
  expect(graced.exitCode).toBe(0);
  expect(graced.status).toBe('finished');
  expect(graced.logs.some(l => l.includes('extended attempt timeout by +'))).toBe(true);
}, 30_000);
