import crypto from 'node:crypto';
import { GatewayError } from '../../queue';
import { persist } from '../../state';
import { freebuffAccounts, freebuffRouteId, freebuffState, registerFreebuffAccountRemovedHook } from './pool';
import type { FreebuffAccount } from '../../types';
import { SESSION_POLL_INTERVAL_SEC, newFreebuffCliInstanceId } from './session-protocol';
import { bearerAdmitSession, bearerReuseSession, bearerHeartbeat, bearerDeleteSession } from './session-client';
import { freebuffAds } from './ads';
import { parseFreebuffEconomyIntoAccount } from './balance';

type ManagedSession = {
  status: 'none' | 'queued' | 'active' | 'disabled' | 'ended' | 'superseded' | string;
  instanceId?: string;
  model?: string;
  expiresAtMs?: number;
  position?: number;
  queueDepth?: number;
  pollAfterMs?: number;
  lastError?: string;
  heartbeatCount: number;
};

export class FreebuffSessionManager {
  private sessions = new Map<string, ManagedSession>();
  private inflight = new Map<string, Promise<string>>();

  constructor() {
    registerFreebuffAccountRemovedHook(id => this.delete(id));
  }

  private keyFor(accountId: string, model?: string): string {
    const multiSession = freebuffState().multiSession !== false;
    return multiSession && model ? `${accountId}:${model}` : accountId;
  }

  private keysForAccount(accountId: string): string[] {
    const prefix = `${accountId}:`;
    const keys: string[] = [];
    for (const k of this.sessions.keys()) {
      if (k === accountId || k.startsWith(prefix)) keys.push(k);
    }
    return keys;
  }

  delete(accountId: string) {
    const prefix = `${accountId}:`;
    for (const k of [...this.sessions.keys()]) {
      if (k === accountId || k.startsWith(prefix)) this.sessions.delete(k);
    }
    for (const k of [...this.inflight.keys()]) {
      if (k === accountId || k.startsWith(prefix)) this.inflight.delete(k);
    }
  }

  clearActive(accountId: string) {
    for (const k of this.keysForAccount(accountId)) {
      const s = this.sessions.get(k);
      if (s) {
        s.status = 'ended';
        s.instanceId = undefined;
      }
    }
  }

  hasActive(accountId: string, model?: string): boolean {
    if (model) {
      const s = this.sessions.get(this.keyFor(accountId, model));
      return !!s && s.status === 'active' && !!s.instanceId && (!s.expiresAtMs || Date.now() + 5000 < s.expiresAtMs);
    }
    for (const k of this.keysForAccount(accountId)) {
      const s = this.sessions.get(k);
      if (s && s.status === 'active' && !!s.instanceId && (!s.expiresAtMs || Date.now() + 5000 < s.expiresAtMs)) {
        return true;
      }
    }
    return false;
  }

  private entryFor(key: string): ManagedSession {
    let s = this.sessions.get(key);
    if (!s) {
      s = { status: 'none', heartbeatCount: 0 };
      this.sessions.set(key, s);
    }
    return s;
  }

  async ensureSession(
    acct: FreebuffAccount,
    model: string,
    routeId: string,
    signal?: AbortSignal,
    opts?: { takeoverInstanceId?: string; renewalId?: string },
  ): Promise<string> {
    const key = this.keyFor(acct.id, model);
    if (!opts?.takeoverInstanceId && !opts?.renewalId) {
      const existing = this.inflight.get(key);
      if (existing) return existing;
    }
    const promise = this.ensureSessionInner(acct, model, key, routeId, signal, opts).finally(() => {
      if (this.inflight.get(key) === promise) {
        this.inflight.delete(key);
      }
    });
    if (!opts?.takeoverInstanceId && !opts?.renewalId) {
      this.inflight.set(key, promise);
    }
    return promise;
  }

  private async ensureSessionInner(
    acct: FreebuffAccount,
    model: string,
    key: string,
    routeId: string,
    signal?: AbortSignal,
    opts?: { takeoverInstanceId?: string; renewalId?: string },
  ): Promise<string> {
    const entry = this.entryFor(key);
    const now = Date.now();
    if (!opts?.renewalId && !opts?.takeoverInstanceId && entry.status === 'active') {
      const modelMismatch =
        freebuffState().multiSession === false &&
        entry.model &&
        model &&
        entry.model !== model;
      if (!modelMismatch && entry.instanceId && (!entry.expiresAtMs || now + 5000 < entry.expiresAtMs)) {
        return entry.instanceId;
      }
      entry.status = 'none';
      entry.instanceId = undefined;
    }
    if (!opts?.takeoverInstanceId && entry.status === 'queued' && entry.pollAfterMs && now < entry.pollAfterMs) {
      const waitSec = Math.max(0, Math.ceil((entry.pollAfterMs - now) / 1000));
      throw new GatewayError(
        `waiting_room_queued: position ${entry.position ?? 0}/${entry.queueDepth ?? 0} (retry in ${waitSec}s)`,
        429,
      );
    }
    const claimId = entry.instanceId || newFreebuffCliInstanceId();
    const sess = await bearerAdmitSession(acct, model, claimId, routeId, {
      signal,
      takeoverInstanceId: opts?.takeoverInstanceId,
      renewalId: opts?.renewalId,
    });
    parseFreebuffEconomyIntoAccount(acct, sess);
    const updatedStatus = this.absorb(entry, sess, model);
    if (updatedStatus === 'active' && entry.instanceId) {
      acct.sessionStatus = 'active';
      acct.instanceId = entry.instanceId;
      if (typeof sess?.expires_at === 'string' || typeof sess?.expiresAt === 'string') {
        acct.expiresAt = sess.expires_at ?? sess.expiresAt;
      }
      return entry.instanceId;
    }
    if (updatedStatus === 'disabled' || updatedStatus === 'country_blocked' || updatedStatus === 'banned') {
      throw new GatewayError(entry.lastError || `Freebuff session ${updatedStatus}`, 403);
    }
    if (updatedStatus === 'model_locked' || updatedStatus === 'model_unavailable') {
      throw new GatewayError(entry.lastError || `Freebuff session ${updatedStatus}`, 409);
    }
    if (
      updatedStatus === 'premium_slot_taken' ||
      updatedStatus === 'purchase_claim_released' ||
      updatedStatus === 'purchase_in_use' ||
      updatedStatus === 'purchase_capacity'
    ) {
      const currentInstanceId = typeof sess?.currentInstanceId === 'string' ? sess.currentInstanceId : '';
      if (
        currentInstanceId &&
        !opts?.takeoverInstanceId &&
        updatedStatus !== 'purchase_claim_released'
      ) {
        entry.instanceId = undefined;
        return this.ensureSessionInner(acct, model, key, routeId, signal, {
          ...opts,
          takeoverInstanceId: currentInstanceId,
        });
      }
      throw new GatewayError(entry.lastError || `Freebuff session conflict: ${updatedStatus}`, 409);
    }
    if (updatedStatus === 'rate_limited' || updatedStatus === 'spend_limited' || updatedStatus === 'ip_capped') {
      throw new GatewayError(entry.lastError || `Freebuff session ${updatedStatus}`, 429);
    }
    if (updatedStatus === 'queued') {
      const waitSec = entry.pollAfterMs ? Math.max(1, Math.ceil((entry.pollAfterMs - Date.now()) / 1000)) : 5;
      throw new GatewayError(
        `waiting_room_queued: position ${entry.position ?? 0}/${entry.queueDepth ?? 0} (retry in ${waitSec}s)`,
        429,
      );
    }
    throw new GatewayError(entry.lastError || 'Freebuff session did not become active', 503);
  }

  async renew(acct: FreebuffAccount, model: string, routeId: string = freebuffRouteId()) {
    const renewalId = crypto.randomUUID();
    return this.ensureSession(acct, model, routeId, undefined, { renewalId });
  }

  async takeover(acct: FreebuffAccount, model: string, takeoverInstanceId: string, routeId: string = freebuffRouteId()) {
    return this.ensureSession(acct, model, routeId, undefined, { takeoverInstanceId });
  }

  async reuse(acct: FreebuffAccount, routeId: string = freebuffRouteId(), model?: string) {
    const entry = (model ? this.sessions.get(this.keyFor(acct.id, model)) : this.snapshot(acct.id))
      || this.entryFor(this.keyFor(acct.id, model));
    const iid = entry.instanceId || acct.instanceId;
    if (!iid) throw new GatewayError('No active instance ID to reuse', 400);
    const sess = await bearerReuseSession(acct.token, iid, routeId);
    this.absorb(entry, sess, entry.model || model || '');
    parseFreebuffEconomyIntoAccount(acct, sess);
    persist();
    return sess;
  }

  async release(acct: FreebuffAccount, routeId: string = freebuffRouteId()) {
    const instanceIds = new Set<string>();
    for (const k of this.keysForAccount(acct.id)) {
      const s = this.sessions.get(k);
      if (s?.instanceId) instanceIds.add(s.instanceId);
    }
    if (acct.instanceId) instanceIds.add(acct.instanceId);
    if (!instanceIds.size) {
      this.clearActive(acct.id);
      acct.sessionStatus = 'none';
      persist();
      return true;
    }
    let ok = true;
    for (const iid of instanceIds) {
      ok = (await bearerDeleteSession(acct.token, iid, routeId)) && ok;
    }
    this.clearActive(acct.id);
    acct.sessionStatus = 'ended';
    acct.instanceId = undefined;
    acct.expiresAt = '';
    persist();
    return ok;
  }

  private absorb(entry: ManagedSession, sess: any, model: string): ManagedSession['status'] {
    const rawStatus = String(sess?.status || 'none').trim().toLowerCase();
    entry.model = typeof sess?.model === 'string' ? sess.model : model;
    entry.lastError = sess?.message || sess?.error || undefined;
    const iid = sess?.instance_id || sess?.instanceId;
    if (rawStatus === 'active') {
      entry.status = 'active';
      entry.instanceId = typeof iid === 'string' ? iid : entry.instanceId;
      const exp = sess?.expires_at ?? sess?.expiresAt;
      entry.expiresAtMs = typeof exp === 'string' ? Date.parse(exp) || undefined : undefined;
      entry.position = undefined;
      entry.queueDepth = undefined;
    } else if (rawStatus === 'queued') {
      entry.status = 'queued';
      entry.instanceId = typeof iid === 'string' ? iid : entry.instanceId;
      entry.position = typeof sess?.position === 'number' ? sess.position : undefined;
      entry.queueDepth = typeof (sess?.queue_depth ?? sess?.queueDepth) === 'number'
        ? (sess.queue_depth ?? sess.queueDepth)
        : entry.position;
      const estWait = Number(sess?.estimated_wait_ms ?? sess?.estimatedWaitMs) || 5000;
      const waitMs = Math.min(Math.max(estWait, 1000), SESSION_POLL_INTERVAL_SEC * 1000);
      entry.pollAfterMs = Date.now() + waitMs;
    } else if (rawStatus === 'ended' || rawStatus === 'superseded') {
      entry.status = rawStatus;
      entry.instanceId = undefined;
    } else if (rawStatus) {
      entry.status = rawStatus;
    } else {
      entry.status = 'none';
    }
    return entry.status;
  }

  async heartbeatAll(routeId: string) {
    const accountsById = new Map(freebuffAccounts().map(a => [a.id, a]));
    const refreshedAds = new Set<string>();
    for (const [key, entry] of this.sessions.entries()) {
      const sep = key.indexOf(':');
      const accountId = sep === -1 ? key : key.slice(0, sep);
      const acct = accountsById.get(accountId);
      if (!acct || !acct.enabled || acct.kind !== 'bearer') continue;
      if (!entry.instanceId || entry.status !== 'active') continue;
      const ok = await bearerHeartbeat(acct.token, entry.instanceId, routeId, true).catch(() => false);
      if (ok) entry.heartbeatCount += 1;
      if (
        !refreshedAds.has(accountId) &&
        entry.expiresAtMs &&
        entry.expiresAtMs - Date.now() < 120_000 &&
        entry.expiresAtMs > Date.now()
      ) {
        refreshedAds.add(accountId);
        await freebuffAds.refresh(acct.token, routeId).catch(() => false);
      }
    }
  }

  snapshot(accountId: string, model?: string) {
    if (model) {
      return this.sessions.get(this.keyFor(accountId, model)) || null;
    }
    const exact = this.sessions.get(accountId);
    if (exact) return exact;
    let first: ManagedSession | null = null;
    for (const k of this.keysForAccount(accountId)) {
      const s = this.sessions.get(k);
      if (!s) continue;
      if (s.status === 'active') return s;
      if (!first) first = s;
    }
    return first;
  }
}

export const freebuffSessions = new FreebuffSessionManager();
