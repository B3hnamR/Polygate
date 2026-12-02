import { afterAll, beforeAll, expect, test } from 'bun:test';
import { preserveTestState } from './setup';
import { startGateway } from '../backend/main';
import { settings } from '../backend/state';

let restore: () => void;
let gateway: Awaited<ReturnType<typeof startGateway>>;
beforeAll(async () => {
  restore = preserveTestState();
  process.env.POLYGATE_ADMIN_TOKEN = 'origin-fixture-secret';
  delete process.env.POLYGATE_DASHBOARD_PATH;
  settings.warp = { engine: 'disabled', autoStart: false, pool: 1, rotateMinutes: 0, helperPath: '', endpoint: '' };
  gateway = await startGateway(0, '127.0.0.1');
});
afterAll(async () => { await gateway?.close(); restore?.(); });

test('dashboard origin checks normalize hostname casing and require the actual scheme', async () => {
  const url = `http://127.0.0.1:${gateway.port}/admin/whoami`;
  const headers = { host: `LOCALHOST:${gateway.port}`, origin: `http://localhost:${gateway.port}` };
  const accepted = await fetch(url, { headers });
  expect(accepted.status).toBe(200); await accepted.text();
  const refused = await fetch(url, { headers: { ...headers, origin: `https://localhost:${gateway.port}` } });
  expect(refused.status).toBe(403); await refused.text();
});

test('gateway close is safe to call concurrently', async () => {
  await Promise.all([gateway.close(), gateway.close()]);
});
