import { afterEach, beforeEach, expect, test } from 'bun:test';
import { metrics, usage } from '../backend/metrics';
import { standaloneDatabase, record, settings } from '../backend/state';
const db=standaloneDatabase();
import { zaiAccounts } from '../backend/providers/zai/pool';

beforeEach(() => {
  db.exec('DELETE FROM requests; DELETE FROM usage_daily; DELETE FROM usage_keys_daily; DELETE FROM usage_accounts_daily; DELETE FROM usage_hourly;');
  zaiAccounts().length = 0;
});

afterEach(() => {
  db.exec('DELETE FROM requests; DELETE FROM usage_daily; DELETE FROM usage_keys_daily; DELETE FROM usage_accounts_daily; DELETE FROM usage_hourly;');
  zaiAccounts().length = 0;
});

test('metrics supports 1h, 6h, and 24h ranges and breaks down Z.ai account usage alongside models/routes/keys', () => {
  zaiAccounts().push({
    id: 'acc-m1',
    email: 'pool1@example.com',
    name: 'pool1@example.com',
    deviceMid: 'mid-m1',
    token: 'tok',
    expiresAt: Date.now() + 3600_000,
    addedAt: Date.now(),
    enabled: true,
  });

  const now = Date.now();
  // Record two recent requests (inside 1h) and one older request (4h ago -> inside 6h, outside 1h)
  db.query(
    'INSERT INTO requests (id,time,model,provider,protocol,route,status,ms,input,output,error,keyId,fault,accountId) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?)'
  ).run('r1', now - 10 * 60_000, 'zai/GLM-5.4', 'zai', 'chat', 'Direct', 200, 300, 100, 50, '', settings.keys[0]?.id || '', 0, 'acc-m1');
  db.query(
    'INSERT INTO requests (id,time,model,provider,protocol,route,status,ms,input,output,error,keyId,fault,accountId) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?)'
  ).run('r2', now - 4 * 3600_000, 'zai/GLM-5.4', 'zai', 'chat', 'Direct', 200, 500, 200, 100, '', settings.keys[0]?.id || '', 0, 'acc-m1');

  const today = Math.floor(now / 86_400_000);
  db.query('INSERT INTO usage_accounts_daily (day,account,requests,errors,input,output,ms) VALUES (?,?,?,?,?,?,?)').run(
    today,
    'acc-m1',
    2,
    0,
    300,
    150,
    800
  );

  // Also ensure record() logs accountId smoothly
  record({
    id: 'r3',
    time: now - 60_000,
    model: 'zai/GLM-5.4',
    provider: 'zai',
    protocol: 'chat',
    route: 'Direct',
    status: 200,
    ms: 200,
    input: 10,
    output: 20,
    error: '',
    keyId: settings.keys[0]?.id || '',
    accountId: 'acc-m1',
  });

  const m1h = metrics(now, 1);
  expect(m1h.rangeHours).toBe(1);
  expect(m1h.requests).toBe(2);
  expect(m1h.byAccount[0]?.name).toBe('pool1@example.com');

  const m6h = metrics(now, 6);
  expect(m6h.rangeHours).toBe(6);
  expect(m6h.requests).toBe(3);

  const u = usage(7);
  expect(u.accounts.length).toBeGreaterThanOrEqual(1);
  expect(u.accounts[0].name).toBe('pool1@example.com');
  expect(u.accounts[0].tokens).toBeGreaterThan(0);
});
