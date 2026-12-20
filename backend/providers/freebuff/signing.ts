/**
 * Ed25519 Device-Bound Request Signing for Freebuff (`v0.2.39` catalog protocol).
 * Ported from `common/src/types/freebuff-model-catalog.ts`,
 * `common/src/util/freebuff-device-signing.ts`, and `cli/src/utils/freebuff-device-key.ts`.
 */
import crypto from 'node:crypto';
import { existsSync, mkdirSync, readFileSync, renameSync, rmSync, writeFileSync, chmodSync } from 'node:fs';
import path from 'node:path';
import { freebuffRouteId } from './pool';
import { freebuffPolicy, redactError, providerData } from '../../state';
import {
  recordShapePolicy,
  registerRetryMsPolicy,
  signaturePayloadPolicy,
  unknownKeyErrorPolicy,
} from './signing-policy';
import { networkFetch } from '../../transport';
import { freebuffSender } from '../native-transport';

export const FREEBUFF_DEVICE_KEYS_PATH = '/api/v1/freebuff/device-keys';
export const FREEBUFF_DEVICE_KEY_HEADER = 'x-freebuff-device-key';
export const FREEBUFF_DEVICE_TIMESTAMP_HEADER = 'x-freebuff-device-ts';
export const FREEBUFF_DEVICE_SIGNATURE_HEADER = 'x-freebuff-device-sig';

const ED25519 = { name: 'Ed25519' } as const;
const REGISTER_TIMEOUT_MS = 10_000;
const DEFAULT_WAIT_MS = 3_000;
const REGISTER_RETRY_MS = 5 * 60_000;
const REGISTER_UNSUPPORTED_RETRY_MS = 60 * 60_000;

export interface FreebuffDeviceKeyRecord {
  version: 1;
  publicKey: string;
  privateKey: string;
  registrations: Record<string, string>;
}

export interface FreebuffDeviceKeyStore {
  load(): Promise<FreebuffDeviceKeyRecord | null>;
  save(record: FreebuffDeviceKeyRecord): Promise<void>;
}

export interface FreebuffDeviceAccount {
  token: string;
  accountId?: string | null;
  apiHost: string;
}

export interface FreebuffDeviceRequest {
  method: string;
  url: string;
  body?: string | Uint8Array | null;
  fetchId?: string | null;
}

export function base64UrlEncode(bytes: Uint8Array): string {
  return Buffer.from(bytes).toString('base64url');
}

export function base64UrlDecode(value: string): Uint8Array {
  return new Uint8Array(Buffer.from(value, 'base64url'));
}

function bodyBytes(body: string | Uint8Array | null | undefined): Uint8Array {
  if (body === null || body === undefined) return new Uint8Array(0);
  return typeof body === 'string' ? new TextEncoder().encode(body) : body;
}

export async function freebuffBodySha256(
  body: string | Uint8Array | null | undefined,
  subtle: SubtleCrypto = globalThis.crypto.subtle,
): Promise<string> {
  const digest = new Uint8Array(await subtle.digest('SHA-256', bodyBytes(body) as BufferSource));
  return Buffer.from(digest).toString('hex');
}

export function freebuffDeviceSignaturePayload(params: {
  method: string;
  path: string;
  timestampMs: number;
  bodySha256: string;
  fetchId: string | null | undefined;
}): string {
  return signaturePayloadPolicy(params, freebuffPolicy);
}

export async function generateFreebuffDeviceKey(
  subtle: SubtleCrypto | null = globalThis.crypto?.subtle ?? null,
): Promise<FreebuffDeviceKeyRecord | null> {
  if (!subtle) return null;
  try {
    const pair = (await subtle.generateKey(ED25519, true, ['sign', 'verify'])) as CryptoKeyPair;
    const publicKey = new Uint8Array(await subtle.exportKey('raw', pair.publicKey));
    const privateKey = new Uint8Array(await subtle.exportKey('pkcs8', pair.privateKey));
    return {
      version: 1,
      publicKey: base64UrlEncode(publicKey),
      privateKey: base64UrlEncode(privateKey),
      registrations: {},
    };
  } catch {
    return null;
  }
}

export function parseFreebuffDeviceKeyRecord(value: unknown): FreebuffDeviceKeyRecord | null {
  if (!value || typeof value !== 'object') return null;
  const r = value as Record<string, unknown>;
  const shape = recordShapePolicy({
    versionOk: r.version === 1,
    hasPublicKey: typeof r.publicKey === 'string',
    hasPrivateKey: typeof r.privateKey === 'string',
    registrations: r.registrations,
  }, freebuffPolicy);
  if (!shape.valid) return null;
  return {
    version: 1,
    publicKey: r.publicKey as string,
    privateKey: r.privateKey as string,
    registrations: shape.registrations,
  };
}

export async function importFreebuffDeviceSigningKey(
  record: FreebuffDeviceKeyRecord,
  subtle: SubtleCrypto | null = globalThis.crypto?.subtle ?? null,
): Promise<CryptoKey | null> {
  if (!subtle) return null;
  try {
    return await subtle.importKey(
      'pkcs8',
      base64UrlDecode(record.privateKey) as BufferSource,
      ED25519,
      false,
      ['sign'],
    );
  } catch {
    return null;
  }
}

export async function signFreebuffDeviceRequest(params: {
  privateKey: CryptoKey;
  keyId: string;
  request: FreebuffDeviceRequest;
  timestampMs: number;
  subtle?: SubtleCrypto;
}): Promise<Record<string, string>> {
  const subtle = params.subtle ?? globalThis.crypto.subtle;
  const payload = freebuffDeviceSignaturePayload({
    method: params.request.method,
    path: new URL(params.request.url).pathname,
    timestampMs: params.timestampMs,
    bodySha256: await freebuffBodySha256(params.request.body, subtle),
    fetchId: params.request.fetchId,
  });
  const signature = new Uint8Array(
    await subtle.sign(ED25519, params.privateKey, new TextEncoder().encode(payload) as BufferSource),
  );
  return {
    [FREEBUFF_DEVICE_KEY_HEADER]: params.keyId,
    [FREEBUFF_DEVICE_TIMESTAMP_HEADER]: String(params.timestampMs),
    [FREEBUFF_DEVICE_SIGNATURE_HEADER]: base64UrlEncode(signature),
  };
}

export function isFreebuffDeviceKeyUnknownError(code: string | null | undefined): boolean {
  return unknownKeyErrorPolicy(code, freebuffPolicy);
}

export function freebuffDeviceKeyPath(): string {
  return path.join(providerData('freebuff'), 'freebuff-device-key.json');
}

export function createFreebuffDeviceKeyFileStore(filePath: string = freebuffDeviceKeyPath()): FreebuffDeviceKeyStore {
  return {
    async load() {
      if (!existsSync(filePath)) return null;
      try {
        const raw = readFileSync(filePath, 'utf8');
        return parseFreebuffDeviceKeyRecord(JSON.parse(raw));
      } catch {
        return null;
      }
    },
    async save(record: FreebuffDeviceKeyRecord) {
      mkdirSync(path.dirname(filePath), { recursive: true, mode: 0o700 });
      const tmp = `${filePath}.${process.pid}.${crypto.randomUUID().slice(0, 8)}.tmp`;
      try {
        writeFileSync(tmp, JSON.stringify(record), { mode: 0o600 });
        if (process.platform !== 'win32') chmodSync(tmp, 0o600);
        renameSync(tmp, filePath);
      } catch (err) {
        try {
          rmSync(tmp, { force: true });
        } catch {}
        throw err;
      }
    },
  };
}

interface LoadedKey {
  record: FreebuffDeviceKeyRecord;
  privateKey: CryptoKey;
}

export class FreebuffDeviceSigner {
  private stored: Promise<LoadedKey | null> | null = null;
  private loading: Promise<LoadedKey | null> | null = null;
  private cachedRecord: FreebuffDeviceKeyRecord | null = null;
  private unavailable = false;
  private readonly registering = new Map<string, Promise<string | null>>();
  private readonly retryAfter = new Map<string, number>();
  private saving: Promise<void> = Promise.resolve();

  constructor(
    private readonly options: {
      store: FreebuffDeviceKeyStore;
      client?: 'cli' | 'desktop';
      fetch?: typeof fetch;
      routeId?: () => string;
      now?: () => number;
      waitMs?: number;
      subtle?: SubtleCrypto | null;
      filePath?: string;
    },
  ) {}

  async headers(
    account: FreebuffDeviceAccount,
    request: FreebuffDeviceRequest,
    options: { register?: boolean; routeId?: string } = {},
  ): Promise<Record<string, string>> {
    try {
      const ready = await withTimeout(
        this.prepare(account, options.register ?? true, options.routeId),
        this.options.waitMs ?? DEFAULT_WAIT_MS,
      );
      if (!ready) return {};
      return await signFreebuffDeviceRequest({
        privateKey: ready.key.privateKey,
        keyId: ready.keyId,
        request,
        timestampMs: this.now(),
        subtle: this.subtle() ?? undefined,
      });
    } catch {
      return {};
    }
  }

  forgetRegistration(account: FreebuffDeviceAccount): void {
    void (async () => {
      const loaded = await (this.loading ?? this.stored);
      const scope = await this.scopeFor(account);
      this.retryAfter.delete(scope);
      if (!loaded || !(scope in loaded.record.registrations)) return;
      delete loaded.record.registrations[scope];
      this.cachedRecord = { ...loaded.record, registrations: { ...loaded.record.registrations } };
      await this.persist(loaded.record);
    })().catch(() => {});
  }

  async rotateKey(): Promise<{ publicKeyHint: string; registrationsCount: number }> {
    await this.saving.catch(() => {});
    const subtle = this.subtle();
    const record = await generateFreebuffDeviceKey(subtle);
    if (!record) {
      throw new Error('Ed25519 key generation unavailable in this runtime');
    }
    const privateKey = await importFreebuffDeviceSigningKey(record, subtle);
    if (!privateKey) {
      throw new Error('Failed to import newly generated Ed25519 key');
    }
    this.retryAfter.clear();
    this.registering.clear();
    this.unavailable = false;
    this.cachedRecord = { ...record, registrations: {} };
    const loaded: LoadedKey = { record, privateKey };
    this.stored = Promise.resolve(loaded);
    this.loading = this.stored;
    await this.persist(record);
    return {
      publicKeyHint: `${record.publicKey.slice(0, 8)}...${record.publicKey.slice(-6)}`,
      registrationsCount: 0,
    };
  }

  status() {
    let rec = this.cachedRecord;
    if (!rec && this.options.filePath && existsSync(this.options.filePath)) {
      try {
        rec = parseFreebuffDeviceKeyRecord(JSON.parse(readFileSync(this.options.filePath, 'utf8')));
        if (rec) this.cachedRecord = rec;
      } catch {}
    }
    return {
      available: !!this.subtle() && !this.unavailable,
      hasKey: !!rec,
      publicKeyHint: rec ? `${rec.publicKey.slice(0, 8)}...${rec.publicKey.slice(-6)}` : '',
      registrationsCount: rec ? Object.keys(rec.registrations).length : 0,
    };
  }

  settled(): Promise<void> {
    return this.saving;
  }

  private async prepare(
    account: FreebuffDeviceAccount,
    register: boolean,
    routeId?: string,
  ): Promise<{ key: LoadedKey; keyId: string } | null> {
    const key = register ? await this.ensureKey() : await (this.loading ?? this.loadStoredKey());
    if (!key) return null;
    const keyId = register
      ? await this.keyIdFor(account, key, routeId)
      : (key.record.registrations[await this.scopeFor(account)] ?? null);
    return keyId ? { key, keyId } : null;
  }

  private loadStoredKey(): Promise<LoadedKey | null> {
    this.stored ??= (async () => {
      const subtle = this.subtle();
      if (!subtle) return null;
      const stored = await this.options.store.load();
      if (!stored) return null;
      const privateKey = await importFreebuffDeviceSigningKey(stored, subtle);
      if (privateKey) {
        this.cachedRecord = { ...stored, registrations: { ...stored.registrations } };
        return { record: stored, privateKey };
      }
      return null;
    })().catch(() => {
      this.unavailable = true;
      return null;
    });
    return this.stored;
  }

  private ensureKey(): Promise<LoadedKey | null> {
    this.loading ??= (async () => {
      const stored = await this.loadStoredKey();
      if (stored || this.unavailable) return stored;
      const subtle = this.subtle();
      const record = await generateFreebuffDeviceKey(subtle);
      if (!record) return null;
      const privateKey = await importFreebuffDeviceSigningKey(record, subtle);
      if (!privateKey) return null;
      this.cachedRecord = { ...record, registrations: { ...record.registrations } };
      await this.persist(record);
      return { record, privateKey };
    })().catch(() => null);
    return this.loading;
  }

  private async keyIdFor(
    account: FreebuffDeviceAccount,
    key: LoadedKey,
    routeId?: string,
  ): Promise<string | null> {
    const scope = await this.scopeFor(account);
    const known = key.record.registrations[scope];
    if (known) return known;
    if ((this.retryAfter.get(scope) ?? 0) > this.now()) return null;
    let pending = this.registering.get(scope);
    if (!pending) {
      pending = this.register(account, scope, key, routeId).finally(() => {
        this.registering.delete(scope);
      });
      this.registering.set(scope, pending);
    }
    return pending;
  }

  private async register(
    account: FreebuffDeviceAccount,
    scope: string,
    key: LoadedKey,
    routeId?: string,
  ): Promise<string | null> {
    const fail = (retryMs: number) => {
      this.retryAfter.set(scope, this.now() + retryMs);
      return null;
    };
    const url = `${account.apiHost.replace(/\/+$/, '')}${FREEBUFF_DEVICE_KEYS_PATH}`;
    const init: RequestInit = {
      method: 'POST',
      headers: {
        authorization: `Bearer ${account.token}`,
        'content-type': 'application/json',
      },
      body: JSON.stringify({
        publicKey: key.record.publicKey,
        client: this.options.client ?? 'cli',
      }),
      signal: AbortSignal.timeout(REGISTER_TIMEOUT_MS),
    };
    let res: Response;
    try {
      res = this.options.fetch
        ? await this.options.fetch(url, init)
        : await networkFetch(
          url,
          init,
          routeId ?? this.options.routeId?.() ?? freebuffRouteId(),
          freebuffSender(
            url,
            'deviceKeyRegister',
            init.headers as Record<string, string>,
            init.body as string,
          ),
        );
    } catch {
      return fail(REGISTER_RETRY_MS);
    }
    if (!res.ok) {
      await res.body?.cancel().catch(() => {});
      return fail(registerRetryMsPolicy(res.status, freebuffPolicy));
    }
    const body = (await res.json().catch(() => null)) as { keyId?: unknown } | null;
    const keyId = typeof body?.keyId === 'string' ? body.keyId : '';
    if (!keyId) return fail(REGISTER_RETRY_MS);
    key.record.registrations[scope] = keyId;
    this.cachedRecord = { ...key.record, registrations: { ...key.record.registrations } };
    await this.persist(key.record);
    return keyId;
  }

  private persist(record: FreebuffDeviceKeyRecord): Promise<void> {
    const snapshot: FreebuffDeviceKeyRecord = {
      ...record,
      registrations: { ...record.registrations },
    };
    this.cachedRecord = snapshot;
    this.saving = this.saving
      .then(() => this.options.store.save(snapshot))
      .catch(e => {
        redactError(String(e));
      });
    return this.saving;
  }

  private async scopeFor(account: FreebuffDeviceAccount): Promise<string> {
    const host = account.apiHost.replace(/\/+$/, '');
    if (account.accountId) return `${host} user:${account.accountId}`;
    const subtle = this.subtle() ?? globalThis.crypto.subtle;
    const digest = (await freebuffBodySha256(account.token, subtle)).slice(0, 32);
    return `${host} token:${digest}`;
  }

  private subtle(): SubtleCrypto | null {
    return this.options.subtle === undefined ? (globalThis.crypto?.subtle ?? null) : this.options.subtle;
  }

  private now(): number {
    return this.options.now?.() ?? Date.now();
  }
}

function withTimeout<T>(promise: Promise<T>, ms: number): Promise<T | null> {
  return new Promise<T | null>(resolve => {
    const timer = setTimeout(() => resolve(null), ms);
    (timer as { unref?: () => void }).unref?.();
    promise.then(
      v => {
        clearTimeout(timer);
        resolve(v);
      },
      () => {
        clearTimeout(timer);
        resolve(null);
      },
    );
  });
}

export const freebuffDeviceSigner = new FreebuffDeviceSigner({
  store: createFreebuffDeviceKeyFileStore(),
  filePath: freebuffDeviceKeyPath(),
  client: 'cli',
  routeId: () => freebuffRouteId(),
});
