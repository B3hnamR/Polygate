/**
 * Server-Driven Dynamic Freebuff Model Catalog (`GET /api/v1/freebuff/models`)
 * with rotating handles (`fbm1.*`), stale-handle cooldown retry, and Ed25519 signing.
 * Ported from `common/src/types/freebuff-model-catalog.ts` and
 * `cli/src/utils/freebuff-model-catalog.ts`.
 */
import {
  freebuffAccounts,
  freebuffRouteId,
  freebuffState,
  maskSecret,
  registerFreebuffAccountRemovedHook,
} from './pool';
import {freebuffPolicy} from '../../state';
import {CatalogSlot} from './catalog-slot';
import {listableFreebuffCatalogRows,type FreebuffModelCatalog,type FreebuffCatalogRow} from './catalog-format';
export * from './catalog-format';
import {
  freebuffDeviceSigner,
  isFreebuffDeviceKeyUnknownError,
} from './signing';
import { freebuffSender } from '../native-transport';
import { networkFetch } from '../../transport';
import type { FreebuffAccount } from '../../types';

export const FREEBUFF_CATALOG_PROTOCOL_HEADER = 'x-freebuff-catalog-protocol';
export const FREEBUFF_CATALOG_PROTOCOL_VERSION = '1';
export const FREEBUFF_CATALOG_FETCH_HEADER = 'x-freebuff-catalog-fetch';
export const FREEBUFF_CLIENT_HEADER = 'x-freebuff-client';
export const FREEBUFF_CATALOG_CLIENT_CLI = 'cli';
export const FREEBUFF_MODEL_CATALOG_PATH = '/api/v1/freebuff/models';
export const FREEBUFF_CATALOG_STALE_ERROR = 'freebuff_catalog_stale';
export const FREEBUFF_MODEL_HANDLE_PREFIX = 'fbm1.';

const CATALOG_FETCH_TIMEOUT_MS = 10_000;

export function isFreebuffModelHandle(value: string | null | undefined): boolean {
  return !!value && value.startsWith(FREEBUFF_MODEL_HANDLE_PREFIX);
}

export function isCatalogStaleError(error: unknown): boolean {
  const seen = new Set<unknown>();
  const visit = (value: unknown, depth: number): boolean => {
    if (typeof value === 'string') return value.includes(FREEBUFF_CATALOG_STALE_ERROR);
    if (!value || typeof value !== 'object' || depth > 3 || seen.has(value)) return false;
    seen.add(value);
    const rec = value as Record<string, unknown>;
    return ['error', 'errorCode', 'code', 'message', 'responseBody', 'body', 'data', 'cause'].some(
      field => visit(rec[field], depth + 1),
    );
  };
  return visit(error, 0);
}

export type CatalogFetchOutcome =
  | { kind: 'ok'; catalog: FreebuffModelCatalog }
  | { kind: 'unsupported'; status?: number }
  | { kind: 'error'; status?: number; message?: string };

export type ResolvedCatalogTarget = {
  wireModel: string;
  catalogKey?: string;
  fetchId?: string;
  catalogMode: boolean;
  row?: FreebuffCatalogRow;
};

type AccountCatalogEntry = {
  slot: CatalogSlot;
  inFlight: Promise<CatalogFetchOutcome> | null;
};

function catalogBaseUrl(): string {
  const raw = (freebuffState().baseUrl || 'https://www.codebuff.com').trim().replace(/\/+$/, '');
  return raw === 'https://codebuff.com' ? 'https://www.codebuff.com' : raw;
}

export class FreebuffCatalogManager {
  private readonly store = new Map<string, AccountCatalogEntry>();

  constructor(
    private readonly options: {
      fetch?: (url: string, init: RequestInit) => Promise<Response>;
      now?: () => number;
    } = {},
  ) {}

  private now(): number {
    return this.options.now?.() ?? Date.now();
  }

  private entry(accountId: string): AccountCatalogEntry {
    let e = this.store.get(accountId);
    if (!e) {
      e = { slot: new CatalogSlot(freebuffPolicy), inFlight: null };
      this.store.set(accountId, e);
    }
    return e;
  }

  removeAccount(accountId: string): void {
    this.store.get(accountId)?.slot.remove();
    this.store.delete(accountId);
  }

  get(accountId: string): FreebuffModelCatalog | null {
    return this.store.get(accountId)?.slot.read() ?? null;
  }

  setForTests(accountId: string, catalog: FreebuffModelCatalog | null): void {
    const e = this.entry(accountId);
    if (catalog) e.slot.publish(JSON.stringify(catalog),this.now());
    else e.slot.clear();
  }

  async fetchForAccount(
    acct: FreebuffAccount,
    routeId: string = freebuffRouteId(),
    signal?: AbortSignal,
  ): Promise<CatalogFetchOutcome> {
    if (acct.kind !== 'bearer') return { kind: 'unsupported' };
    const e = this.entry(acct.id);
    if (e.inFlight) return e.inFlight;

    const task = this.doFetch(acct, e, routeId, signal).finally(() => {
      if (e.inFlight === task) e.inFlight = null;
    });
    e.inFlight = task;
    return task;
  }

  private async doFetch(
    acct: FreebuffAccount,
    e: AccountCatalogEntry,
    routeId: string,
    signal?: AbortSignal,
  ): Promise<CatalogFetchOutcome> {
    const base = catalogBaseUrl();
    const url = `${base}${FREEBUFF_MODEL_CATALOG_PATH}`;
    const signingEnabled = freebuffState().deviceSigningEnabled !== false;
    const sigHeaders = signingEnabled
      ? await freebuffDeviceSigner.headers(
          { token: acct.token, accountId: acct.userId, apiHost: base },
          { method: 'GET', url },
          { register: e.slot.status(this.now()) !== 'empty', routeId },
        )
      : {};

    if (this.store.get(acct.id) !== e) return { kind: 'unsupported' };
    const timeout = AbortSignal.timeout(CATALOG_FETCH_TIMEOUT_MS);
    const reqSignal = signal ? AbortSignal.any([signal, timeout]) : timeout;
    const init = {
      method: 'GET',
      headers: {
        authorization: `Bearer ${acct.token}`,
        [FREEBUFF_CATALOG_PROTOCOL_HEADER]: FREEBUFF_CATALOG_PROTOCOL_VERSION,
        [FREEBUFF_CLIENT_HEADER]: FREEBUFF_CATALOG_CLIENT_CLI,
        ...sigHeaders,
      },
      signal: reqSignal,
    };

    let resp: Response;
    try {
      resp = this.options.fetch ? await this.options.fetch(url, init)
        : await networkFetch(url, init, routeId, freebuffSender(url, 'catalog', init.headers));
    } catch (err: any) {
      return { kind: 'error', message: err?.message || String(err) };
    }

    if (resp.status === 408 || resp.status === 429 || resp.status >= 500) {
      await resp.body?.cancel().catch(() => {});
      return { kind: 'error', status: resp.status };
    }
    if (!resp.ok) {
      const failure = (await resp.json().catch(() => null)) as { error?: unknown } | null;
      if (this.store.get(acct.id) !== e) return { kind: 'unsupported' };
      if (typeof failure?.error === 'string' && isFreebuffDeviceKeyUnknownError(failure.error)) {
        freebuffDeviceSigner.forgetRegistration({ token: acct.token, accountId: acct.userId, apiHost: base });
      }
      e.slot.clear();
      return { kind: 'unsupported', status: resp.status };
    }

    const body = await resp.text().catch(() => '');
    const parsed = e.slot.publish(body,this.now());
    if (!parsed) return { kind: 'unsupported', status: resp.status };
    return { kind: 'ok', catalog: parsed };
  }

  has(accountId: string): boolean {
    const entry = this.store.get(accountId);
    return !!entry && entry.slot.status(this.now()) !== 'empty';
  }

  async ensureFresh(acct: FreebuffAccount, routeId = freebuffRouteId(), signal?: AbortSignal) {
    const slot = await this.currentSlot(acct, routeId, signal);
    return slot?.read() ?? null;
  }

  async refreshIfDue(acct: FreebuffAccount, routeId: string, signal?: AbortSignal): Promise<void> {
    await this.currentSlot(acct, routeId, signal);
  }

  private async currentSlot(
    acct: FreebuffAccount,
    routeId: string = freebuffRouteId(),
    signal?: AbortSignal,
  ): Promise<CatalogSlot | null> {
    if (freebuffState().catalogEnabled === false || acct.kind !== 'bearer') return null;
    const e = this.entry(acct.id);
    if (e.slot.status(this.now()) !== 'fresh') {
      await this.fetchForAccount(acct, routeId, signal);
    }
    return e.slot;
  }

  async refreshAfterStale(
    acct: FreebuffAccount,
    routeId: string = freebuffRouteId(),
    signal?: AbortSignal,
  ): Promise<boolean> {
    const e = this.entry(acct.id);
    if (!e.slot.reserve(this.now())) return false;
    const res = await this.fetchForAccount(acct, routeId, signal);
    return res.kind === 'ok';
  }

  resolveTarget(acct: FreebuffAccount, requestedModel: string): ResolvedCatalogTarget {
    if (freebuffState().catalogEnabled === false || acct.kind !== 'bearer') {
      return { wireModel: requestedModel, catalogMode: false };
    }
    return this.store.get(acct.id)?.slot.select(requestedModel,this.now())
      ?? { wireModel: requestedModel, catalogMode: false };
  }

  liveRows(nowMs: number = this.now()): FreebuffCatalogRow[] {
    for (const a of freebuffAccounts()) {
      const cat = this.get(a.id);
      if (cat) return listableFreebuffCatalogRows(cat, nowMs);
    }
    for (const e of this.store.values()) {
      const cat = e.slot.read();
      if (cat) return listableFreebuffCatalogRows(cat, nowMs);
    }
    return [];
  }

  summary() {
    const now = this.now();
    let activeCatalog: FreebuffModelCatalog | null = null;
    let accountCount = 0;
    for (const e of this.store.values()) {
      if (e.slot.status(now) !== 'empty') {
        accountCount++;
        if (!activeCatalog) activeCatalog = e.slot.read();
      }
    }
    return {
      enabled: freebuffState().catalogEnabled !== false,
      active: !!activeCatalog,
      accountCount,
      version: activeCatalog?.version || '',
      issuedAt: activeCatalog?.issuedAt || 0,
      refreshAt: activeCatalog?.refreshAt || 0,
      fetchIdHint: activeCatalog?.fetchId ? maskSecret(activeCatalog.fetchId) : '',
      plansUrl: activeCatalog?.plansUrl || 'https://freebuff.com/plans',
      rowCount: activeCatalog ? listableFreebuffCatalogRows(activeCatalog, now).length : 0,
      rows: activeCatalog ? listableFreebuffCatalogRows(activeCatalog, now) : [],
      sections: activeCatalog?.sections || [],
      costLadder: activeCatalog?.costLadder || null,
    };
  }

  __resetForTests(): void {
    for (const e of this.store.values()) e.slot.remove();
    this.store.clear();
  }
}

export const freebuffCatalogManager = new FreebuffCatalogManager();
registerFreebuffAccountRemovedHook(id => freebuffCatalogManager.removeAccount(id));
