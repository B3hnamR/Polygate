import { strict as assert } from 'node:assert';
import {
  classifyGeneratorFailurePolicy,
  normalizeGeneratorOptionsPolicy,
  parseWorkerLinePolicy,
  redactJwtLinesPolicy,
  validateAutogenConfigPolicy,
} from '../backend/providers/zai/generator-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

export function verifyZaiGeneratorPolicy(bridge: ProviderBridge) {
  let count = 0;

  for (const line of [
    '',
    'Account token email=alice@example.com',
    'Using pool proxy: socks5://1.2.3.4:1080',
    'proxy=http://9.9.9.9:8080 email=bob@example.com',
    '2 fully created (1 with Starter plan)',
    '3 fully created (0 with Starter plan)',
    '100M Global Build active',
    '500M giveaway claimed',
    '500M giveaway unavailable',
    'Start Plan claimed',
    'inbox poll got HTTP 403',
    'Captcha solved! Waiting for the verification email',
  ]) {
    assert.deepEqual(parseWorkerLinePolicy(line, bridge), parseWorkerLinePolicy(line));
    count++;
  }

  for (const [logs, timedOut, stopped] of [
    [['any'], false, true],
    [['any'], true, false],
    [['EMAIL_DOMAIN_BLOCKED'], false, false],
    [['verification timeout'], false, false],
    [['slider fail code 3007'], false, false],
    [['CONNECT refused'], false, false],
    [['playwright executable missing'], false, false],
    [['signup failed hard'], false, false],
    [['mystery'], false, false],
  ] as const) {
    assert.equal(
      classifyGeneratorFailurePolicy([...logs], timedOut, stopped, bridge),
      classifyGeneratorFailurePolicy([...logs], timedOut, stopped),
    );
    count++;
  }

  const sample =
    'a@b.com:pw1:eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.sig1 and c@d.com:pw2:ck:eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIyIn0.sig2';
  for (const all of [false, true]) {
    assert.equal(redactJwtLinesPolicy(sample, all, bridge), redactJwtLinesPolicy(sample, all));
    count++;
  }

  const current = {
    browsers: 2,
    captcha: 'manual',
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
  for (const patch of [
    {},
    { browsers: 99, retries: -1, captcha: 'bogus', vpnMode: 'single', vpnPick: '  US  ', claimStart: true },
    { browsers: 0, retries: 0, ipSources: ['pool', 'invalid', 'psiphon'], proxyTypes: 'http', browserDisplay: 'headless' },
  ]) {
    assert.deepEqual(
      normalizeGeneratorOptionsPolicy(patch, current, bridge),
      normalizeGeneratorOptionsPolicy(patch, current),
    );
    count++;
  }

  const validAuto = {
    mode: 'goal',
    target: 10,
    attemptLimit: 20,
    concurrency: 1,
    cooldownSeconds: 60,
    ipSource: 'direct',
    ipSources: ['direct'],
    ipMode: 'spread',
    ipPick: '',
    captcha: 'ai',
    timeoutSeconds: 900,
    failureLimit: 5,
    browserDisplay: 'background',
  };
  for (const cfg of [
    null,
    validAuto,
    { ...validAuto, extra: 1 },
    { ...validAuto, target: 0 },
    { ...validAuto, attemptLimit: 5 },
    { ...validAuto, ipSources: ['direct', 'direct'] },
    { ...validAuto, captcha: 'bad' },
  ]) {
    assert.deepEqual(validateAutogenConfigPolicy(cfg, bridge), validateAutogenConfigPolicy(cfg));
    count++;
  }

  return count;
}
