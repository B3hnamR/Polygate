import { spawn } from 'node:child_process';
import { existsSync, readdirSync, realpathSync, statSync, unlinkSync } from 'node:fs';
import path from 'node:path';
import { GatewayError } from '../../queue';
import { redactError, providerData } from '../../state';
import { networkFetch } from '../../transport';
import { freebuffControlSender } from '../native-transport';
import { freebuffRouteId, freebuffState, maskSecret, registerFreebuffDeviceWorkerProbe } from './pool';
import type { FreebuffDeviceWorkerSettings } from '../../types';
import { MAX_NDJSON_BUFFER, DEVICE_HEARTBEAT_MS, WATCHDOG_MS, RECONNECT_DELAYS_MS, RECEIPT_MS, TOMBSTONE_MS, PRUNE_MS, DEVICE_SESSION_HEADER, DEVICE_TOKEN_HEADER, DEVICE_PROJECT_HEADER, resolveDeviceBearer, validateDeviceWorkerConfig } from './device-policy';
import { executeDeviceOperationV3 } from './device-dispatch';

// ===========================================================================
// Protocol v3 Device Worker Manager
// ===========================================================================

class FreebuffDeviceWorkerManager {
  private controller: AbortController | null = null;
  private running = false;
  private state: 'stopped' | 'connecting' | 'connected' | 'reconnecting' = 'stopped';
  private startedAt = 0;
  private sessionId = '';
  private sessionToken = '';
  private projectId = '';
  private bindingId = '';
  private safetyMode: 'read_only' | 'full_tools' = 'read_only';
  private operationsHandled = 0;
  private lastEventAt = 0;
  private lastError = '';
  private cwd = '';
  private prunedAt = 0;
  private backgroundPids = new Map<string, Set<number>>();
  private pendingOps = new Map<string, AbortController>();
  private runningOps = new Set<string>();

  constructor() {
    registerFreebuffDeviceWorkerProbe(() => this.running);
  }

  private journalDir(): string {
    return path.join(providerData('freebuff'), 'freebuff-device-journal');
  }

  private countJournalEntries(): number {
    const dir = this.journalDir();
    if (!existsSync(dir)) return 0;
    try {
      return readdirSync(dir).filter(n => n.endsWith('.json')).length;
    } catch {
      return 0;
    }
  }

  private pruneJournal() {
    const now = Date.now();
    if (now - this.prunedAt < PRUNE_MS) return;
    this.prunedAt = now;
    const dir = this.journalDir();
    if (!existsSync(dir)) return;
    try {
      for (const name of readdirSync(dir)) {
        if (!/^[a-f0-9]{64}\.(started|json|json\.tmp)$/.test(name)) continue;
        const full = path.join(dir, name);
        const st = statSync(full);
        const maxAge = name.endsWith('.started') ? TOMBSTONE_MS : RECEIPT_MS;
        if (st.mtimeMs < now - maxAge) {
          try {
            unlinkSync(full);
          } catch {}
        }
      }
    } catch {}
  }

  setLastError(msg: string) {
    this.lastError = redactError(msg, 300);
  }

  status() {
    let activeBackgroundPids = 0;
    for (const set of this.backgroundPids.values()) activeBackgroundPids += set.size;
    return {
      running: this.running,
      state: this.state,
      protocolVersion: 3,
      safetyMode: this.safetyMode,
      startedAt: this.startedAt,
      sessionIdMasked: this.sessionId ? maskSecret(this.sessionId) : '',
      projectId: this.projectId,
      bindingIdMasked: this.bindingId ? maskSecret(this.bindingId) : '',
      operationsHandled: this.operationsHandled,
      activeBackgroundPids,
      journalCount: this.countJournalEntries(),
      lastEventAt: this.lastEventAt,
      lastError: this.lastError,
      cwd: this.cwd,
    };
  }

  stop(): boolean {
    const wasRunning = this.running || !!this.controller;
    if (this.controller) {
      this.controller.abort();
      this.controller = null;
    }
    for (const c of this.pendingOps.values()) {
      try {
        c.abort();
      } catch {}
    }
    this.pendingOps.clear();
    this.runningOps.clear();
    for (const set of this.backgroundPids.values()) {
      for (const pid of set) {
        if (process.platform === 'win32') {
          try {
            const k = spawn('taskkill.exe', ['/PID', String(pid), '/T', '/F'], { stdio: 'ignore', windowsHide: true });
            k.unref();
            continue;
          } catch {}
        }
        try {
          process.kill(pid);
        } catch {}
      }
    }
    this.backgroundPids.clear();
    this.running = false;
    this.state = 'stopped';
    return wasRunning;
  }

  async start(routeId: string = freebuffRouteId()) {
    const f = freebuffState();
    const cfg = f.deviceWorker;
    if (!cfg || !cfg.enabled) {
      throw new GatewayError('Enable the Freebuff device worker first in settings', 400);
    }
    validateDeviceWorkerConfig(cfg, true);
    const bearer = resolveDeviceBearer(cfg);
    const cwdCanon = realpathSync(cfg.cwd.trim());
    const apiBase = (cfg.apiBase || f.baseUrl || 'https://www.codebuff.com').replace(/\/+$/, '');

    this.stop();
    const ctrl = new AbortController();
    this.controller = ctrl;
    this.running = true;
    this.state = 'connecting';
    this.startedAt = Date.now();
    this.operationsHandled = 0;
    this.lastEventAt = 0;
    this.lastError = '';
    this.sessionId = '';
    this.sessionToken = '';
    this.projectId = cfg.projectId;
    this.bindingId = cfg.bindingId;
    this.safetyMode = cfg.safetyMode === 'full_tools' ? 'full_tools' : 'read_only';
    this.cwd = cwdCanon;

    void this.runLoop({ cfg, bearer, cwdCanon, apiBase, routeId, signal: ctrl.signal });
    return this.status();
  }

  private async runLoop(opts: {
    cfg: FreebuffDeviceWorkerSettings;
    bearer: string;
    cwdCanon: string;
    apiBase: string;
    routeId: string;
    signal: AbortSignal;
  }) {
    const { cfg, bearer, cwdCanon, apiBase, routeId, signal } = opts;
    const authHeader = { authorization: `Bearer ${bearer}` };
    const safetyMode = cfg.safetyMode === 'full_tools' ? 'full_tools' : 'read_only';

    try {
      let useConnect: boolean | undefined;
      let attempt = 0;
      while (!signal.aborted) {
        try {
          if (useConnect === undefined) {
            const capUrl = `${apiBase}/api/v1/cloud/device-execution/capabilities?protocolVersion=3&connect=1`;
            const capResp = await networkFetch(
              capUrl,
              { method: 'GET', headers: authHeader, signal: AbortSignal.any([signal, AbortSignal.timeout(20_000)]) },
              routeId,
              freebuffControlSender(capUrl, 'deviceCapabilities', authHeader),
            );
            const capData: any = await capResp.json().catch(() => null);
            if (!capResp.ok) throw new Error(`device capabilities failed (${capResp.status})`);
            if (capData && capData.enabled === false) {
              this.setLastError('Running device execution is disabled for this account');
              break;
            }
            useConnect = Boolean(capData?.connect);
          }

          let body: ReadableStream<Uint8Array> | null = null;
          if (this.sessionId && this.sessionToken) {
            const evUrl = `${apiBase}/api/v1/cloud/device-execution/${encodeURIComponent(this.sessionId)}/events`;
            const evHeaders = {
              ...authHeader,
              [DEVICE_TOKEN_HEADER]: this.sessionToken,
              accept: 'application/x-ndjson',
            };
            const ev = await networkFetch(
              evUrl,
              {
                method: 'GET',
                headers: evHeaders,
                signal,
              },
              routeId,
              freebuffControlSender(evUrl, 'deviceEvents', evHeaders),
            );
            if (ev.status === 410) {
              await ev.body?.cancel().catch(() => {});
              this.sessionId = '';
              this.sessionToken = '';
            } else if (!ev.ok || !ev.body) {
              await ev.body?.cancel().catch(() => {});
              throw new Error(`device events stream failed (${ev.status})`);
            } else {
              body = ev.body;
            }
          }

          if (!body) {
            if (useConnect) {
              const connUrl = `${apiBase}/api/v1/cloud/device-execution/connect`;
              const connHeaders = { ...authHeader, 'content-type': 'application/json' };
              const connBody = JSON.stringify({
                registration: {
                  protocolVersion: 3,
                  deviceId: cfg.deviceId,
                  bindingId: cfg.bindingId,
                  context: {
                    platform: process.platform,
                    displayName: 'PolyGate',
                    nativeTools: true,
                    cwd: cwdCanon,
                    rg: '',
                  },
                },
                project: { id: cfg.projectId, name: cfg.projectName || 'Freebuff' },
                ...(this.sessionId ? { sessionId: this.sessionId } : {}),
              });
              const conn = await networkFetch(
                connUrl,
                {
                  method: 'POST',
                  headers: connHeaders,
                  body: connBody,
                  signal,
                },
                routeId,
                freebuffControlSender(connUrl, 'deviceConnect', connHeaders, connBody),
              );
              if (!conn.ok || !conn.body) {
                const raw = await conn.text().catch(() => '');
                throw new Error(`device connect failed (${conn.status}): ${raw.slice(0, 160)}`);
              }
              const sid = conn.headers.get(DEVICE_SESSION_HEADER) || '';
              const dtok = conn.headers.get(DEVICE_TOKEN_HEADER) || '';
              if (!sid || !dtok) throw new Error('connect response missing session headers');
              this.sessionId = sid;
              this.sessionToken = dtok;
              this.projectId = conn.headers.get(DEVICE_PROJECT_HEADER) || this.projectId;
              body = conn.body;
            } else {
              const regUrl = `${apiBase}/api/v1/cloud/device-execution/register`;
              const regHeaders = { ...authHeader, 'content-type': 'application/json' };
              const regBody = JSON.stringify({
                protocolVersion: 3,
                context: { cwd: cwdCanon, rg: '', platform: process.platform, nativeTools: true },
                deviceId: cfg.deviceId,
                bindingId: cfg.bindingId,
              });
              const reg = await networkFetch(
                regUrl,
                {
                  method: 'POST',
                  headers: regHeaders,
                  body: regBody,
                  signal: AbortSignal.any([signal, AbortSignal.timeout(20_000)]),
                },
                routeId,
                freebuffControlSender(regUrl, 'deviceRegister', regHeaders, regBody),
              );
              if (!reg.ok) {
                await reg.body?.cancel().catch(() => {});
                throw new Error(`device register failed (${reg.status})`);
              }
              const regData: any = await reg.json();
              this.sessionId = String(regData?.sessionId || '');
              this.sessionToken = String(regData?.token || '');
              if (!this.sessionId || !this.sessionToken) throw new Error('register missing sessionId/token');

              const projUrl = `${apiBase}/api/v1/cloud/device-execution/${encodeURIComponent(this.sessionId)}/project`;
              const projHeaders = { ...authHeader, [DEVICE_TOKEN_HEADER]: this.sessionToken, 'content-type': 'application/json' };
              const projBody = JSON.stringify({ id: cfg.projectId, name: cfg.projectName || 'Freebuff' });
              const proj = await networkFetch(
                projUrl,
                {
                  method: 'POST',
                  headers: projHeaders,
                  body: projBody,
                  signal: AbortSignal.any([signal, AbortSignal.timeout(20_000)]),
                },
                routeId,
                freebuffControlSender(projUrl, 'deviceProject', projHeaders, projBody),
              );
              await proj.body?.cancel().catch(() => {});
              if (!proj.ok) throw new Error(`device project association failed (${proj.status})`);

              const evUrl = `${apiBase}/api/v1/cloud/device-execution/${encodeURIComponent(this.sessionId)}/events`;
              const evHeaders = { ...authHeader, [DEVICE_TOKEN_HEADER]: this.sessionToken, accept: 'application/x-ndjson' };
              const ev = await networkFetch(
                evUrl,
                {
                  method: 'GET',
                  headers: evHeaders,
                  signal,
                },
                routeId,
                freebuffControlSender(evUrl, 'deviceEvents', evHeaders),
              );
              if (!ev.ok || !ev.body) {
                await ev.body?.cancel().catch(() => {});
                throw new Error(`device events stream failed (${ev.status})`);
              }
              body = ev.body;
            }
          }

          attempt = 0;
          this.state = 'connected';
          await this.readStream({ body, apiBase, authHeader, cwdCanon, safetyMode, bindingId: cfg.bindingId, routeId, signal });
        } catch (err: any) {
          if (signal.aborted) break;
          this.setLastError(String(err?.message || err));
          this.state = 'reconnecting';
          const delay = RECONNECT_DELAYS_MS[Math.min(attempt++, RECONNECT_DELAYS_MS.length - 1)];
          await new Promise<void>(resolve => {
            if (signal.aborted) return resolve();
            const onAbort = () => { clearTimeout(t); resolve(); };
            const t = setTimeout(() => { signal.removeEventListener('abort', onAbort); resolve(); }, delay);
            (t as { unref?: () => void }).unref?.();
            signal.addEventListener('abort', onAbort, { once: true });
          });
        }
      }
    } catch (e: any) {
      if (!signal.aborted) {
        this.setLastError(String(e?.message || e));
      }
    } finally {
      if (this.controller?.signal === signal) {
        this.running = false;
        this.state = 'stopped';
        this.controller = null;
      }
    }
  }

  private async readStream(opts: {
    body: ReadableStream<Uint8Array>;
    apiBase: string;
    authHeader: Record<string, string>;
    cwdCanon: string;
    safetyMode: 'read_only' | 'full_tools';
    bindingId: string;
    routeId: string;
    signal: AbortSignal;
  }) {
    const reader = opts.body.getReader();
    let buf = Buffer.alloc(0);
    let lastFrameAt = Date.now();
    const watchdog = setInterval(() => {
      if (Date.now() - lastFrameAt > WATCHDOG_MS) {
        void reader.cancel().catch(() => {});
      }
    }, DEVICE_HEARTBEAT_MS);
    (watchdog as { unref?: () => void }).unref?.();

    const devHeaders = () => ({
      ...opts.authHeader,
      [DEVICE_TOKEN_HEADER]: this.sessionToken,
      'content-type': 'application/json',
    });

    const handleOperation = async (op: any) => {
      const opId = String(op?.id || '');
      if (!opId || this.pendingOps.has(opId)) return;
      if (typeof op?.expiresAt === 'number' && op.expiresAt <= Date.now()) return;
      if (op?.bindingId && op.bindingId !== opts.bindingId) return;

      const opCtrl = new AbortController();
      this.pendingOps.set(opId, opCtrl);
      const opSig = AbortSignal.any([opts.signal, opCtrl.signal]);
      try {
        const authUrl = `${opts.apiBase}/api/v1/cloud/device-execution/${encodeURIComponent(this.sessionId)}/authorize`;
        const authHeaders = devHeaders();
        const authBody = JSON.stringify({ id: opId });
        const authRes = await networkFetch(
          authUrl,
          {
            method: 'POST',
            headers: authHeaders,
            body: authBody,
            signal: AbortSignal.any([opSig, AbortSignal.timeout(15_000)]),
          },
          opts.routeId,
          freebuffControlSender(authUrl, 'deviceAuthorize', authHeaders, authBody),
        );
        await authRes.body?.cancel().catch(() => {});
        if (!authRes.ok) return;

        this.pruneJournal();
        const opSessionId = String(op?.sessionId || this.sessionId || 'session');
        const opBindingId = String(op?.bindingId || opts.bindingId || 'binding');
        const runningKey = `${opSessionId}:${opBindingId}:${opId}`;
        if (op?.request?.method !== 'receipt') this.runningOps.add(runningKey);
        let result: any;
        try {
          result = await executeDeviceOperationV3(
            { ...op, sessionId: opSessionId, bindingId: opBindingId },
            opts.cwdCanon,
            {
              safetyMode: opts.safetyMode,
              journalDir: this.journalDir(),
              runningIds: this.runningOps,
              backgroundPids: this.backgroundPids,
              signal: opSig,
            },
          );
        } finally {
          this.runningOps.delete(runningKey);
        }
        this.operationsHandled += 1;

        const resUrl = `${opts.apiBase}/api/v1/cloud/device-execution/${encodeURIComponent(this.sessionId)}/results`;
        const resHeaders = devHeaders();
        const resBody = JSON.stringify({ id: opId, result });
        const postRes = await networkFetch(
          resUrl,
          {
            method: 'POST',
            headers: resHeaders,
            body: resBody,
            signal: AbortSignal.any([opts.signal, AbortSignal.timeout(15_000)]),
          },
          opts.routeId,
          freebuffControlSender(resUrl, 'deviceResults', resHeaders, resBody),
        );
        await postRes.body?.cancel().catch(() => {});
      } catch (err: any) {
        if (!opts.signal.aborted) {
          this.setLastError(String(err?.message || err));
        }
      } finally {
        this.pendingOps.delete(opId);
      }
    };

    try {
      while (!opts.signal.aborted) {
        const { done, value } = await reader.read();
        if (done) break;
        buf = Buffer.concat([buf, Buffer.from(value)]);
        let nl: number;
        while ((nl = buf.indexOf(0x0a)) !== -1) {
          const line = buf.subarray(0, nl).toString('utf8').trim();
          buf = buf.subarray(nl + 1);
          if (!line) continue;
          lastFrameAt = Date.now();
          this.lastEventAt = lastFrameAt;
          let parsed: any;
          try {
            parsed = JSON.parse(line);
          } catch {
            continue;
          }
          if (parsed?.type === 'ready') {
            this.state = 'connected';
          } else if (parsed?.type === 'cancel' && typeof parsed.id === 'string') {
            this.pendingOps.get(parsed.id)?.abort();
          } else if (parsed?.type === 'operation' && parsed.operation) {
            void handleOperation(parsed.operation);
          }
        }
        if (buf.length > MAX_NDJSON_BUFFER) {
          throw new Error('device stream frame too large');
        }
      }
    } finally {
      clearInterval(watchdog);
      await reader.cancel().catch(() => {});
      reader.releaseLock();
    }
  }
}

export const freebuffDeviceWorker = new FreebuffDeviceWorkerManager();
