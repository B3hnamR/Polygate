import { strict as assert } from 'node:assert';
import { nativeAccess } from '../../backend/native-access';
import type { ApiKey } from '../../backend/types';

// Synthetic credentials exist only in this smoke process.
export async function verifyAccess() {
  const key: ApiKey = {
    id: 'auth-smoke', name: 'Synthetic', value: crypto.randomUUID(),
    enabled: true, limit: 0, rpm: 1,
  };
  const keys = [{...key, id: 'unrelated', value: crypto.randomUUID()}, key];
  const check = (count = true) => nativeAccess(keys, key.value, count);
  assert.equal(await nativeAccess(keys, '', false), undefined);
  assert.equal(await nativeAccess(keys, 'unknown', true), undefined);
  key.enabled = false;
  assert.equal((await check())?.status, 'disabled');
  key.enabled = true;
  key.expiresAt = Date.now() - 1000;
  assert.equal((await check())?.status, 'expired');
  delete key.expiresAt;
  key.used = key.budget = 20;
  assert.equal((await check())?.status, 'budget');
  key.used = 0;
  assert.equal((await check(false))?.entry.id, key.id);
  assert.equal((await check())?.status, 'ok');
  assert.equal((await check())?.status, 'rpm');
  assert.equal((await check(false))?.status, 'ok');
}
