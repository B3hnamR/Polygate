import { strict as assert } from 'node:assert';
import {
  checkPassphraseLenPolicy,
  validateBackupEnvelopePolicy,
  validateBackupSettingsShapePolicy,
  type BackupSettingsShapeInput,
} from '../backend/backup-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

export function verifyBackupPolicy(bridge: ProviderBridge) {
  let count = 0;
  for (const len of [0, 1, 7, 8, 20]) {
    assert.equal(checkPassphraseLenPolicy(len, bridge), checkPassphraseLenPolicy(len));
    count++;
  }
  for (const format of ['polygate-backup', 'other']) {
    for (const version of [0, 1, 2]) {
      for (const kdfN of [1 << 13, 1 << 14, 1 << 15, 1 << 16, 1 << 17]) {
        const input = { format, version, hasKdf: true, hasData: true, kdfN, kdfR: 8, kdfP: 1 };
        assert.deepEqual(
          validateBackupEnvelopePolicy(input, bridge),
          validateBackupEnvelopePolicy(input),
        );
        count++;
      }
    }
  }
  const base: BackupSettingsShapeInput = {
    isPlainObject: true,
    hasProto: false,
    providersValid: true,
    providerIds: ['p1'],
    routesValid: true,
    routeIds: ['direct'],
    keysValid: true,
    keyIds: ['k1'],
    mcpPresent: false,
    mcpValid: true,
    mcpIds: [],
    mcpNames: [],
  };
  const cases: BackupSettingsShapeInput[] = [
    base,
    { ...base, hasProto: true },
    { ...base, keyIds: [] },
    { ...base, providerIds: ['p1', 'p1'] },
    { ...base, routeIds: ['r1', 'r1'] },
    { ...base, keyIds: ['k1', 'k1'] },
    { ...base, maxConcurrent: null },
    { ...base, maxConcurrent: 65 },
    { ...base, maxConcurrent: 8, maxQueue: 32, timeoutMs: 30_000, retries: 2 },
    { ...base, timeoutMs: 500 },
    { ...base, mcpPresent: true, mcpValid: false },
    { ...base, mcpPresent: true, mcpValid: true, mcpIds: ['m1', 'm1'], mcpNames: ['a', 'b'] },
    { ...base, mcpPresent: true, mcpValid: true, mcpIds: ['m1', 'm2'], mcpNames: ['a', 'a'] },
    { ...base, mcpPresent: true, mcpValid: true, mcpIds: ['m1', 'm2'], mcpNames: ['a', 'b'] },
  ];
  for (const c of cases) {
    assert.deepEqual(
      validateBackupSettingsShapePolicy(c, bridge),
      validateBackupSettingsShapePolicy(c),
    );
    count++;
  }
  return count;
}
