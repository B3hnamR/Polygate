import { describe, expect, test } from 'bun:test';
import { createCipheriv, createDecipheriv, randomBytes, scryptSync } from 'node:crypto';
import { existsSync } from 'node:fs';
import { join } from 'node:path';
import { desktopLibrary } from '../backend/native-library';
import {
  hashPasswordNative,
  openBackupNative,
  sealBackupNative,
  verifyPasswordNative,
} from '../backend/kdf-crypto';

const dllPath = join(import.meta.dir, '..', 'native', 'target', 'debug', 'examples', 'polygate_vault.dll');
const hasDll = existsSync(dllPath);

describe('native scrypt KDF and AES-256-GCM backup crypto', () => {
  test.skipIf(!hasDll)('matches Node/Bun scryptSync password hashing byte-for-byte', () => {
    const lib = desktopLibrary(dllPath);
    const salt = '0123456789abcdef0123456789abcdef';
    const password = 'synthetic-password-42';
    const expected = scryptSync(password, salt, 32).toString('hex');
    const actual = hashPasswordNative(lib.kdfCrypto, password, salt);
    expect(actual.salt).toBe(salt);
    expect(actual.hash).toBe(expected);
    expect(verifyPasswordNative(lib.kdfCrypto, password, salt, expected)).toBe(true);
    expect(verifyPasswordNative(lib.kdfCrypto, 'wrong-password', salt, expected)).toBe(false);
  }, 30_000);

  test.skipIf(!hasDll)('interoperates cross-runtime with Node/Bun .pgbackup AES-256-GCM envelopes', () => {
    const lib = desktopLibrary(dllPath);
    const passphrase = 'synthetic-backup-passphrase';
    const plaintext = JSON.stringify({ providers: [{ id: 'p1' }], routes: [{ id: 'direct' }], keys: [] });

    // Rust seals -> Node/Bun opens
    const sealed = sealBackupNative(lib.kdfCrypto, passphrase, plaintext);
    const nodeKey = scryptSync(passphrase, Buffer.from(sealed.kdf.salt, 'base64'), 32, {
      N: sealed.kdf.N,
      r: sealed.kdf.r,
      p: sealed.kdf.p,
      maxmem: 128 * 1024 * 1024,
    });
    const d = createDecipheriv('aes-256-gcm', nodeKey, Buffer.from(sealed.iv, 'base64'));
    d.setAuthTag(Buffer.from(sealed.tag, 'base64'));
    const nodePlain = Buffer.concat([d.update(Buffer.from(sealed.data, 'base64')), d.final()]).toString('utf8');
    expect(nodePlain).toBe(plaintext);

    // Node/Bun seals -> Rust opens
    const salt = randomBytes(16);
    const iv = randomBytes(12);
    const key = scryptSync(passphrase, salt, 32, { N: 1 << 15, r: 8, p: 1, maxmem: 128 * 1024 * 1024 });
    const c = createCipheriv('aes-256-gcm', key, iv);
    const body = Buffer.concat([c.update(plaintext), c.final()]);
    const rustOpened = openBackupNative(
      lib.kdfCrypto,
      passphrase,
      { N: 1 << 15, r: 8, p: 1 },
      {
        salt: salt.toString('base64'),
        iv: iv.toString('base64'),
        tag: c.getAuthTag().toString('base64'),
        data: body.toString('base64'),
      },
    );
    expect(rustOpened).toEqual({ ok: true, plaintext });

    // Wrong passphrase rejected by Rust
    const wrong = openBackupNative(
      lib.kdfCrypto,
      'wrong-passphrase',
      { N: 1 << 15, r: 8, p: 1 },
      {
        salt: salt.toString('base64'),
        iv: iv.toString('base64'),
        tag: c.getAuthTag().toString('base64'),
        data: body.toString('base64'),
      },
    );
    expect(wrong).toEqual({ ok: false, error: 'bad_passphrase' });
  }, 30_000);
});
