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
import {
  freebuffLegacyModelDigest,
  type LiveCatalogRowInput,
} from './models';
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
const STALE_REFRESH_COOLDOWN_MS = 5_000;

export interface FreebuffCatalogSection {
  id: string;
  label: string;
  tooltip: string;
}

export interface FreebuffCostLadderStop {
  stop: string;
  label: string;
  tooltip: string;
  rowKey?: string;
  effort?: string;
  state: 'open' | 'closed' | 'paid';
}

export interface FreebuffCostLadder {
  stops: FreebuffCostLadderStop[];
  top: string;
  newTab: string;
  resetsAt: string;
}

export interface FreebuffCatalogRow extends LiveCatalogRowInput {
  sortOrder: number;
  opensAt?: number;
  replacesKeys?: string[];
  compaction?: {
    cacheExpiryMs: number;
    cacheExpiryMinTokens: number;
    maxContextLength?: number;
    lean?: boolean;
  };
  placement?: {
    section: string;
    order: number;
    more?: boolean;
    recommended?: boolean;
  };
}

export interface FreebuffModelCatalog {
  protocol: 1;
  version: string;
  issuedAt: number;
  refreshAt: number;
  rows: FreebuffCatalogRow[];
  recommendedKey?: string;
  fallbackKey?: string;
  plansUrl: string;
  sections?: FreebuffCatalogSection[];
  fetchId?: string;
  costLadder?: FreebuffCostLadder;
}

export function isFreebuffModelHandle(value: string | null | undefined): boolean {
  return !!value && value.startsWith(FREEBUFF_MODEL_HANDLE_PREFIX);
}

export function listableFreebuffCatalogRows(
  catalog: FreebuffModelCatalog,
  nowMs: number = Date.now(),
): FreebuffCatalogRow[] {
  return catalog.rows.filter(r => r.opensAt === undefined || r.opensAt <= nowMs);
}

export function parseFreebuffModelCatalog(raw: unknown): FreebuffModelCatalog | null {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return null;
  const r = raw as Record<string, unknown>;
  if (r.protocol !== 1 || typeof r.version !== 'string' || !Array.isArray(r.rows)) return null;
  if (typeof r.issuedAt !== 'number' || typeof r.refreshAt !== 'number') return null;

  const rows: FreebuffCatalogRow[] = [];
  for (const item of r.rows) {
    if (!item || typeof item !== 'object') continue;
    const row = item as Record<string, unknown>;
    if (
      typeof row.key !== 'string' ||
      !row.key ||
      typeof row.handle !== 'string' ||
      !row.handle ||
      typeof row.displayName !== 'string' ||
      !row.displayName
    ) {
      continue;
    }
    const badges = Array.isArray(row.badges)
      ? row.badges
          .filter((b: any) => b && typeof b.kind === 'string' && typeof b.label === 'string')
          .map((b: any) => ({
            kind: b.kind,
            label: b.label,
            ...(typeof b.tooltip === 'string' ? { tooltip: b.tooltip } : {}),
            ...(typeof b.tone === 'string' ? { tone: b.tone } : {}),
            ...(typeof b.besideName === 'boolean' ? { besideName: b.besideName } : {}),
          }))
      : [];
    rows.push({
      key: row.key,
      handle: row.handle,
      displayName: row.displayName,
      tagline: typeof row.tagline === 'string' ? row.tagline : '',
      ...(typeof row.warning === 'string' ? { warning: row.warning } : {}),
      badges,
      multimodal: !!row.multimodal,
      premium: !!row.premium,
      dataUse: row.dataUse === 'training' ? 'training' : 'service',
      access: row.access === 'locked' ? 'locked' : 'open',
      ...(typeof row.lockedLabel === 'string' ? { lockedLabel: row.lockedLabel } : {}),
      ...(Array.isArray(row.efforts)
        ? { efforts: row.efforts.filter((e: any) => typeof e === 'string') }
        : {}),
      ...(typeof row.defaultEffort === 'string' ? { defaultEffort: row.defaultEffort } : {}),
      ...(typeof row.reasoningEffort === 'string' ? { reasoningEffort: row.reasoningEffort } : {}),
      ...(typeof row.contextWindow === 'number' && row.contextWindow > 0
        ? { contextWindow: row.contextWindow }
        : {}),
      sortOrder: typeof row.sortOrder === 'number' ? row.sortOrder : rows.length,
      ...(typeof row.opensAt === 'number' ? { opensAt: row.opensAt } : {}),
      ...(Array.isArray(row.legacyDigests)
        ? { legacyDigests: row.legacyDigests.filter((d: any) => typeof d === 'string') }
        : {}),
      ...(Array.isArray(row.replacesKeys)
        ? { replacesKeys: row.replacesKeys.filter((k: any) => typeof k === 'string') }
        : {}),
      ...(row.compaction && typeof row.compaction === 'object'
        ? { compaction: row.compaction as FreebuffCatalogRow['compaction'] }
        : {}),
      ...(row.placement && typeof row.placement === 'object'
        ? { placement: row.placement as FreebuffCatalogRow['placement'] }
        : {}),
    });
  }

  let costLadder: FreebuffCostLadder | undefined;
  if (r.costLadder && typeof r.costLadder === 'object') {
    const cl = r.costLadder as any;
    if (Array.isArray(cl.stops)) {
      costLadder = {
        stops: cl.stops
          .filter((s: any) => s && typeof s.stop === 'string' && typeof s.label === 'string')
          .map((s: any) => ({
            stop: s.stop,
            label: s.label,
            tooltip: typeof s.tooltip === 'string' ? s.tooltip : '',
            ...(typeof s.rowKey === 'string' ? { rowKey: s.rowKey } : {}),
            ...(typeof s.effort === 'string' ? { effort: s.effort } : {}),
            state: s.state === 'closed' || s.state === 'paid' ? s.state : 'open',
          })),
        top: typeof cl.top === 'string' ? cl.top : '',
        newTab: typeof cl.newTab === 'string' ? cl.newTab : '',
        resetsAt: typeof cl.resetsAt === 'string' ? cl.resetsAt : '',
      };
    }
  }

  return {
    protocol: 1,
    version: r.version,
    issuedAt: r.issuedAt,
    refreshAt: r.refreshAt,
    rows,
    ...(typeof r.recommendedKey === 'string' ? { recommendedKey: r.recommendedKey } : {}),
    ...(typeof r.fallbackKey === 'string' ? { fallbackKey: r.fallbackKey } : {}),
    plansUrl: typeof r.plansUrl === 'string' ? r.plansUrl : 'https://freebuff.com/plans',
    ...(Array.isArray(r.sections) ? { sections: r.sections as FreebuffCatalogSection[] } : {}),
    ...(typeof r.fetchId === 'string' ? { fetchId: r.fetchId } : {}),
    ...(costLadder ? { costLadder } : {}),
  };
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
  catalog: FreebuffModelCatalog | null;
  fetchedAt: number;
  lastStaleRefreshAt: number;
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
      fetch?: typeof fetch;
      now?: () => number;
    } = {},
  ) {}

  private now(): number {
    return this.options.now?.() ?? Date.now();
  }

  private entry(accountId: string): AccountCatalogEntry {
    let e = this.store.get(accountId);
    if (!e) {
      e = { catalog: null, fetchedAt: 0, lastStaleRefreshAt: -Infinity, inFlight: null };
      this.store.set(accountId, e);
    }
    return e;
  }

  removeAccount(accountId: string): void {
    this.store.delete(accountId);
  }

  get(accountId: string): FreebuffModelCatalog | null {
    return this.store.get(accountId)?.catalog ?? null;
  }

  setForTests(accountId: string, catalog: FreebuffModelCatalog | null): void {
    const e = this.entry(accountId);
    e.catalog = catalog;
    e.fetchedAt = this.now();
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
          { register: e.catalog !== null, routeId },
        )
      : {};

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
      if (typeof failure?.error === 'string' && isFreebuffDeviceKeyUnknownError(failure.error)) {
        freebuffDeviceSigner.forgetRegistration({ token: acct.token, accountId: acct.userId, apiHost: base });
      }
      e.catalog = null;
      return { kind: 'unsupported', status: resp.status };
    }

    const body = await resp.json().catch(() => null);
    const parsed = parseFreebuffModelCatalog(body);
    if (!parsed || listableFreebuffCatalogRows(parsed, this.now()).length === 0) {
      e.catalog = null;
      return { kind: 'unsupported', status: resp.status };
    }

    e.catalog = parsed;
    e.fetchedAt = this.now();
    return { kind: 'ok', catalog: parsed };
  }

  async ensureFresh(
    acct: FreebuffAccount,
    routeId: string = freebuffRouteId(),
    signal?: AbortSignal,
  ): Promise<FreebuffModelCatalog | null> {
    if (freebuffState().catalogEnabled === false || acct.kind !== 'bearer') return null;
    const e = this.entry(acct.id);
    if (!e.catalog || this.now() >= e.catalog.refreshAt) {
      await this.fetchForAccount(acct, routeId, signal);
    }
    return e.catalog;
  }

  async refreshAfterStale(
    acct: FreebuffAccount,
    routeId: string = freebuffRouteId(),
    signal?: AbortSignal,
  ): Promise<boolean> {
    const e = this.entry(acct.id);
    const t = this.now();
    if (t - e.lastStaleRefreshAt < STALE_REFRESH_COOLDOWN_MS) return false;
    e.lastStaleRefreshAt = t;
    const res = await this.fetchForAccount(acct, routeId, signal);
    return res.kind === 'ok';
  }

  resolveTarget(acct: FreebuffAccount, requestedModel: string): ResolvedCatalogTarget {
    if (freebuffState().catalogEnabled === false || acct.kind !== 'bearer') {
      return { wireModel: requestedModel, catalogMode: false };
    }
    const cat = this.get(acct.id);
    if (!cat) {
      return { wireModel: requestedModel, catalogMode: false };
    }

    const rows = listableFreebuffCatalogRows(cat, this.now());
    const clean = requestedModel.trim();
    const low = clean.toLowerCase();
    const reqDigest = clean ? freebuffLegacyModelDigest(clean) : '';

    let match: FreebuffCatalogRow | undefined;
    if (clean) {
      match =
        rows.find(r => r.key === clean || r.handle === clean) ??
        rows.find(r => r.replacesKeys?.includes(clean)) ??
        rows.find(r => r.legacyDigests?.some(d => d.toLowerCase() === reqDigest)) ??
        rows.find(r => r.displayName.toLowerCase() === low);
    }
    if (!match && cat.recommendedKey) {
      match = rows.find(r => r.key === cat.recommendedKey);
    }
    if (!match && cat.fallbackKey) {
      match = rows.find(r => r.key === cat.fallbackKey);
    }
    match ??= rows.find(r => r.access === 'open') ?? rows[0];

    if (!match) {
      return { wireModel: requestedModel, catalogMode: false };
    }
    return {
      wireModel: match.handle,
      catalogKey: match.key,
      fetchId: cat.fetchId,
      catalogMode: true,
      row: match,
    };
  }

  liveRows(nowMs: number = this.now()): FreebuffCatalogRow[] {
    for (const a of freebuffAccounts()) {
      const cat = this.store.get(a.id)?.catalog;
      if (cat) return listableFreebuffCatalogRows(cat, nowMs);
    }
    for (const e of this.store.values()) {
      if (e.catalog) return listableFreebuffCatalogRows(e.catalog, nowMs);
    }
    return [];
  }

  summary() {
    const now = this.now();
    let activeCatalog: FreebuffModelCatalog | null = null;
    let accountCount = 0;
    for (const e of this.store.values()) {
      if (e.catalog) {
        accountCount++;
        if (!activeCatalog) activeCatalog = e.catalog;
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
    this.store.clear();
  }
}

export const freebuffCatalogManager = new FreebuffCatalogManager();
registerFreebuffAccountRemovedHook(id => freebuffCatalogManager.removeAccount(id));
