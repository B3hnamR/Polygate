import { afterEach, beforeEach, expect, test } from 'bun:test';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { inspectKiloConfig, stripJsonComments, syncKiloReasoning } from '../backend/client-sync';
import { addVerified, storedProxies } from '../backend/proxy-engine';
import { settings } from '../backend/state';
import { AutoGenerateController, validateAutoGenConfig } from '../backend/zai-autogen';
import { findGeneratorDir, findMailWorkerDir, runDoctor } from '../backend/zai-doctor';
import { importGeneratedResultFiles, publicGeneratorSettings, resolveWorkerExit, updateGeneratorSettings } from '../backend/zai-generator';
import { zaiAccounts } from '../backend/zai-pool';
import { clearZaiProxyLists, lookupProxyCountries, markZaiProxyOutcome, pickZaiSignupProxy, zaiProxyStatus } from '../backend/zai-proxies';

const realFetch = globalThis.fetch;
let tempDir = '';

function fakeJwt(id: string): string {
  const h = Buffer.from(JSON.stringify({ alg: 'HS256', typ: 'JWT' })).toString('base64url');
  const b = Buffer.from(JSON.stringify({ user_id: id, exp: Math.floor(Date.now() / 1000) + 7200 })).toString('base64url');
  return `${h}.${b}.sig`;
}

beforeEach(() => {
  tempDir = mkdtempSync(join(tmpdir(), 'polygate-gen-'));
  zaiAccounts().length = 0;
  clearZaiProxyLists('all');
  if (settings.zai) delete settings.zai.generator;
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
  expect(updated.provider.polygate.models['glm-5.4'].variants.high.reasoning.effort).toBe('high');
  expect(updated.provider.polygate.models['text-embed-3'].reasoning).toBeUndefined();
  expect(inspectKiloConfig(kiloPath).needsSync).toBe(false);
});

test('zai-doctor locates bundled generator/mail-worker/captcha-mint resources cleanly', async () => {
  expect(findGeneratorDir()).toContain('generator');
  expect(findMailWorkerDir()).toContain('mail-worker');
  const report = await runDoctor(true);
  expect(report.checks.find(c => c.id === 'generator_scripts')?.ok).toBe(true);
  expect(report.checks.find(c => c.id === 'mail_worker')?.ok).toBe(true);
  expect(report.checks.find(c => c.id === 'captcha_mint')?.ok).toBe(true);
  if (report.checks.find(c => c.id === 'python')?.ok) {
    const deps = report.checks.find(c => c.id === 'python_deps');
    expect(deps?.detail).not.toContain('check failed');
    if (deps?.ok) {
      expect(deps.detail).toContain('playwright');
    } else {
      const missing = (deps?.detail || '').replace(/^Missing:\s*/, '').split(/,\s*/).filter(Boolean);
      expect(missing.length).toBeGreaterThan(0);
      for (const mod of missing) {
        expect(['playwright', 'ddddocr', 'cv2', 'PIL', 'numpy', 'requests', 'urllib3', 'certifi', 'socks']).toContain(mod);
      }
    }
  }
});

test('zai-proxies filters used/bad/dead/country lists cleanly and Lookup resolves country codes', async () => {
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

  globalThis.fetch = (async () =>
    Response.json([
      { status: 'success', query: '1.2.3.4', countryCode: 'DE' },
      { status: 'success', query: '5.6.7.8', countryCode: 'US' },
    ])) as any;
  await lookupProxyCountries(['1.2.3.4', '5.6.7.8']);

  expect(pickZaiSignupProxy({ types: 'socks5', countryFilter: 'US' })).toBe('socks5://5.6.7.8:1080');
  markZaiProxyOutcome('socks5://5.6.7.8:1080', 'used');
  expect(pickZaiSignupProxy({ types: 'socks5', countryFilter: 'US' })).toBeNull();
  expect(zaiProxyStatus().usedCount).toBe(1);

  clearZaiProxyLists('used');
  expect(zaiProxyStatus().usedCount).toBe(0);
});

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
  writeFileSync(join(fakeOut, 'results', 'startplan_gen.txt'), `gen@example.com:pw123:${fakeJwt(uid)}\n`, 'utf8');
  const imp = await importGeneratedResultFiles(fakeOut);
  expect(imp.imported).toBe(1);
  expect(zaiAccounts().some(a => a.id === uid && a.source === 'generator')).toBe(true);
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
  expect(recovered.snapshot().reason).toBe('gateway_restart');
});
