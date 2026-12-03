import { afterAll, afterEach, beforeAll, beforeEach, expect, test } from 'bun:test';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { inspectKiloConfig, stripJsonComments, syncKiloReasoning } from '../backend/client-sync';
import { addVerified, storedProxies } from '../backend/proxy-engine';
import { settings } from '../backend/state';
import { AutoGenerateController, validateAutoGenConfig } from '../backend/zai-autogen';
import { findGeneratorDir, findMailWorkerDir, runDoctor } from '../backend/zai-doctor';
import { clearFinishedWorkers, getWorkerDetails, importGeneratedResultFiles, listWorkers, publicGeneratorSettings, resolveWorkerExit, spawnGeneratorWorker, updateGeneratorSettings } from '../backend/zai-generator';
import { zaiAccounts } from '../backend/zai-pool';
import { preserveTestState } from './setup';
import { clearZaiProxyLists, lookupProxyCountries, markZaiProxyOutcome, pickZaiSignupProxy, zaiProxyStatus } from '../backend/zai-proxies';

const realFetch = globalThis.fetch;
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
  expect(inspected.modelsMissingFlag).toEqual(['glm-5.4', 'text-embed-3']);
  expect(inspected.needsSync).toBe(true);

  const dry = syncKiloReasoning({ path: kiloPath, dryRun: true });
  expect(dry.models).toEqual(['glm-5.4', 'text-embed-3']);

  const res = syncKiloReasoning({ path: kiloPath });
  expect(res.ok).toBe(true);
  expect(res.changed).toBe(2);
  expect(existsSync(res.backup)).toBe(true);

  const updated = JSON.parse(stripJsonComments(readFileSync(kiloPath, 'utf8')));
  expect(updated.provider.polygate.models['glm-5.4'].reasoning).toBe(true);
  expect(updated.provider.polygate.models['glm-5.4'].variants.high.reasoning_effort).toBe('high');
  expect(updated.provider.polygate.models['glm-5.4'].variants.max.reasoning_effort).toBe('max');
  expect(updated.provider.polygate.models['text-embed-3'].reasoning).toBe(true);
  expect(inspectKiloConfig(kiloPath).needsSync).toBe(false);
});

test('zai-doctor locates bundled generator/mail-worker/captcha-mint resources cleanly', async () => {
  expect(findGeneratorDir()).toContain('generator');
  expect(findMailWorkerDir()).toContain('mail-worker');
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
  const { verifyPoolForZaiSignup } = await import('../backend/zai-proxies');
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
  const api = generatedAccountApi(uid);
  const script = `import os, json\nfrom pathlib import Path\np=Path(os.environ['ZAI_OUTPUT_DIR'])\ns=os.environ['ZAI_OUT_SUFFIX']\n(p/'results'/('accounts'+s+'.txt')).write_text('worker@example.com:secret-password:${chat}\\n')\n(p/'results'/('plans'+s+'.jsonl')).write_text(json.dumps({'email':'worker@example.com','starter':True,'start_plan':True})+'\\n')\nPath(os.environ['ZAI_LOG_FILE']).write_text('FULL PRIVATE LOG\\n'+'older line\\n'*100)\nprint('1 fully created (1 with Starter plan)',flush=True)\nprint('AUTO_GENERATE_RESULT '+json.dumps({'category':'generated','email':'worker@example.com'}),flush=True)\nif os.environ['ZAI_AUTO_GENERATE']=='1':\n assert os.environ['ZAI_ROUTE_POLICY']=='direct'\n assert os.environ['ZAI_PROXY_RETRIES']=='0'\n assert os.environ['ZAI_CLAIM_START']=='1'\n Path(os.environ['ZAI_AUTO_ROUTE_FILE']).write_text(json.dumps({'proxy':''}))\n`;
  writeFileSync(join(tempDir, 'main.py'), script);
  updateGeneratorSettings({ zcodeautoDir: tempDir, options: { ipSources: ['direct'], captcha: 'classic', claimStart: false } });
  settings.zai!.mail = { inboxUrl: 'https://fixture.workers.dev/inbox', inboxSecret: 'fixture-secret', inboxOk: true, rotateDomains: true, domains: [{ domain: 'example.com', enabled: true, routingStatus: 'routed' }] };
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
