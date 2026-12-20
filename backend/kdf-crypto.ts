export type KdfCryptoFn = (input: Buffer, out: Buffer) => number;

function callKdfCrypto<T>(fn: KdfCryptoFn, payload: Record<string, unknown>, initialSize = 4096): T {
  const input = Buffer.from(JSON.stringify(payload));
  let capacity = Math.max(initialSize, input.length * 2 + 1024);
  for (let attempt = 0; attempt < 4; attempt++) {
    const out = Buffer.allocUnsafe(capacity);
    const len = fn(input, out);
    if (len > 0) return JSON.parse(out.subarray(0, len).toString('utf8')) as T;
    if (len < 0 && -len <= 64 * 1024 * 1024) {
      capacity = -len;
      continue;
    }
    throw new Error(`Native KDF crypto call failed (code ${len})`);
  }
  throw new Error('Native KDF crypto reply exceeded buffer growth attempts');
}

export function hashPasswordNative(fn: KdfCryptoFn, password: string, salt?: string): { salt: string; hash: string } {
  const res = callKdfCrypto<{ salt: string; hash: string }>(
    fn,
    salt ? { op: 'hash_password', password, salt } : { op: 'hash_password', password },
    512,
  );
  if (!res || typeof res.salt !== 'string' || typeof res.hash !== 'string' || res.hash.length !== 64) {
    throw new Error('Invalid native password hash reply');
  }
  return res;
}

export function verifyPasswordNative(fn: KdfCryptoFn, password: string, salt: string, hash: string): boolean {
  const res = callKdfCrypto<{ ok: boolean }>(fn, { op: 'verify_password', password, salt, hash }, 256);
  if (!res || typeof res.ok !== 'boolean') throw new Error('Invalid native password verify reply');
  return res.ok;
}

export function sealBackupNative(fn: KdfCryptoFn, passphrase: string, plaintext: string): {
  kdf: { name: 'scrypt'; N: number; r: number; p: number; salt: string };
  iv: string;
  tag: string;
  data: string;
} {
  const res = callKdfCrypto<any>(fn, { op: 'seal_backup', passphrase, plaintext }, Math.max(4096, plaintext.length * 2 + 1024));
  if (!res || res.kdf?.name !== 'scrypt' || typeof res.iv !== 'string' || typeof res.tag !== 'string' || typeof res.data !== 'string') {
    throw new Error('Invalid native backup seal reply');
  }
  return res;
}

export function openBackupNative(
  fn: KdfCryptoFn,
  passphrase: string,
  params: { N: number; r: number; p: number },
  envelope: { salt: string; iv: string; tag: string; data: string },
): { ok: true; plaintext: string } | { ok: false; error: string } {
  const res = callKdfCrypto<any>(
    fn,
    {
      op: 'open_backup',
      passphrase,
      kdfN: params.N,
      kdfR: params.r,
      kdfP: params.p,
      salt: envelope.salt,
      iv: envelope.iv,
      tag: envelope.tag,
      data: envelope.data,
    },
    Math.max(4096, envelope.data.length + 1024),
  );
  if (!res || typeof res.ok !== 'boolean') throw new Error('Invalid native backup open reply');
  return res;
}
