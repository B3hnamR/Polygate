import { describe, expect, test } from 'bun:test';
import { verifyBackupPolicy } from '../scripts/backup-policy-contract';
import {
  checkPassphraseLenPolicy,
  validateBackupEnvelopePolicy,
  validateBackupSettingsShapePolicy,
} from '../backend/backup-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

function referenceBridge(): ProviderBridge {
  return (input, out) => {
    const req = JSON.parse(input.toString());
    for (const key of ['passphrase', 'salt', 'iv', 'tag', 'data', 'value', 'headers', 'env']) {
      expect(req).not.toHaveProperty(key);
    }
    let result: any;
    switch (req.op) {
      case 'passphrase_len':
        result = { ok: checkPassphraseLenPolicy(req.len) };
        break;
      case 'envelope':
        result = validateBackupEnvelopePolicy(req);
        break;
      case 'settings_shape':
        result = validateBackupSettingsShapePolicy({
          ...req,
          maxConcurrent: req.maxConcurrent.present ? req.maxConcurrent.value : undefined,
          maxQueue: req.maxQueue.present ? req.maxQueue.value : undefined,
          timeoutMs: req.timeoutMs.present ? req.timeoutMs.value : undefined,
          retries: req.retries.present ? req.retries.value : undefined,
        });
        break;
      default:
        throw new Error(`Unknown op: ${req.op}`);
    }
    return out.write(JSON.stringify(result));
  };
}

describe('Backup native policy', () => {
  test('matches TS reference across passphrase, envelope, KDF, and settings shape checks', () => {
    expect(verifyBackupPolicy(referenceBridge())).toBe(49);
  });

  test('rejects malformed native backup policy replies', () => {
    expect(() =>
      validateBackupEnvelopePolicy(
        { format: 'polygate-backup', version: 1, hasKdf: true, hasData: true, kdfN: 32768, kdfR: 8, kdfP: 1 },
        (_, out) => out.write(JSON.stringify({ ok: false, error: 'bogus' })),
      ),
    ).toThrow('Invalid native backup policy result.');
  });
});
