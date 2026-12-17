/**
 * Freebuff provider adapter, maintenance loops, and gateway integration.
 * Supports:
 * - Experimental Desktop 0.0.199 Workspace Agent backend
 * - Legacy Web Cookie transport (`freebuff.com/api/chat/stream`, 409 chat_moved upstream)
 * - Legacy Bearer PAT transport (`www.codebuff.com/api/v1/chat/completions`, 403 free_mode_cli_required upstream)
 */
import type { IncomingMessage, ServerResponse } from 'node:http';
import { AsyncLocalStorage } from 'node:async_hooks';
import { logEvent } from './logbook';
import { GatewayError } from './queue';
import { redactError, settings } from './state';
import { dispatchFreebuffTool, type FreebuffHostedToolName } from './freebuff-extras';
import { cancelFreebuffLogin } from './freebuff-auth';
import {
  FREEBUFF_CATALOG_STALE_ERROR,
  freebuffCatalogManager,
  isCatalogStaleError,
} from './freebuff-catalog';
import {
  bearerChatCompletions,
  bearerFinishRun,
  bearerGetSession,
  bearerStartRun,
  classifyFreeSessionGate,
  codebuffBaseOf,
  freebuffSessions,
  SESSION_HEARTBEAT_INTERVAL_SEC,
  webAuthSession,
  webChatStream,
  webDeleteThread,
  webListThreads,
} from './freebuff-clients';
import { freebuffDeviceWorker } from './freebuff-device-worker';
import {
  CATALOG_ROOT_AGENT_ID,
  freebuffCatalogEntries,
  resolveFreebuffModel,
  ROOT_AGENT_ID,
  supportsFreebuffReasoning,
} from './freebuff-models';
import { freebuffDeviceSigner, isFreebuffDeviceKeyUnknownError } from './freebuff-signing';
import {
  prepareFreebuffWirePayload,
  translateFreebuffSseResponse,
} from './freebuff-wire';
import {
  freebuffAccounts,
  freebuffProvider,
  freebuffRouteId,
  freebuffState,
  markFreebuffCooldown,
  markFreebuffFailure,
  markFreebuffOk,
  peekFreebuffAccount,
  pickFreebuffAccount,
  releaseFreebuffProbe,
} from './freebuff-pool';
import {
  extractWorkspaceOpenAiPrompt,
  resolveWorkspaceCookie,
  workspaceTurnToOpenAiSse,
} from './freebuff-workspace';
import type { GenerationAccounting } from './providers';
import type { FreebuffAccount, FreebuffTransportMode, Model, Provider } from './types';

export type FreebuffCallerContext = {
  protocol?: string;
  rawBody?: any;
  workspaceId?: string;
  clientStream?: boolean;
};

export const freebuffRequestContext = new AsyncLocalStorage<FreebuffCallerContext>();

let keepaliveTimer: ReturnType<typeof setInterval> | undefined;
let cleanupTimer: ReturnType<typeof setInterval> | undefined;

export function effectiveFreebuffTransportKind(): Exclude<FreebuffTransportMode, 'auto'> | null {
  const f = freebuffState();
  const mode = f.transportMode || 'auto';
  if (mode !== 'auto') return mode;
  if (f.workspace?.enabled) return 'workspace';
  const accts = freebuffAccounts().filter(a => a.enabled);
  if (accts.some(a => a.kind === 'cookie')) return 'web_cookie';
  if (accts.some(a => a.kind === 'bearer')) return 'bearer';
  return null;
}

export function freebuffCatalog() {
  if (!effectiveFreebuffTransportKind()) return [];
  const f = freebuffState();
  const mode = f.transportMode || 'auto';
  const wsOnly = f.workspace?.enabled && (mode === 'workspace' || mode === 'auto')
    ? f.workspace.model
    : undefined;
  return freebuffCatalogEntries(wsOnly, freebuffCatalogManager.liveRows());
}

export function resolveEffectiveTransport(): Exclude<FreebuffTransportMode, 'auto'> {
  const kind = effectiveFreebuffTransportKind();
  if (!kind) {
    throw new GatewayError(
      'No Freebuff account or enabled Workspace Agent configuration is ready',
      503,
      'provider_unavailable',
    );
  }
  return kind;
}

function messagesToWebPrompt(messages: any[]): string {
  const lines: string[] = [];
  for (const m of messages || []) {
    if (!m || typeof m !== 'object') continue;
    const role = String(m.role || 'user');
    let content = '';
    if (typeof m.content === 'string') {
      content = m.content;
    } else if (Array.isArray(m.content)) {
      content = m.content
        .map((part: any) => (typeof part?.text === 'string' ? part.text : ''))
        .filter(Boolean)
        .join('\n');
    }
    if (!content.trim()) continue;
    if (role === 'system') lines.push(`[system]\n${content}`);
    else if (role === 'assistant') lines.push(`[assistant]\n${content}`);
    else lines.push(content);
  }
  return lines.join('\n\n').trim() || 'Hello';
}

export async function freebuffChat(
  _p: Provider,
  model: Model,
  body: any,
  signal: AbortSignal,
  routeId: string,
  accounting?: GenerationAccounting,
): Promise<Response> {
  const f = freebuffState();
  const ctx = freebuffRequestContext.getStore();
  const transport = resolveEffectiveTransport();

  if (transport === 'workspace') {
    if (ctx?.protocol && ctx.protocol !== 'chat') {
      throw new GatewayError(
        'Experimental workspace agent supports /v1/agent/turns and the restricted OpenAI text bridge (/v1/chat/completions), not Anthropic/Responses/Completions',
        501,
        'unsupported_protocol',
      );
    }
    const wsCfg = f.workspace;
    if (!wsCfg?.enabled) {
      throw new GatewayError('Experimental Freebuff workspace backend is disabled', 503, 'workspace_disabled');
    }
    const sourceBody = ctx?.rawBody && typeof ctx.rawBody === 'object' ? { ...ctx.rawBody } : { ...body };
    if (!ctx) {
      // Internal probes/route-checks include max_tokens; strip it so workspace validation succeeds cleanly.
      delete sourceBody.max_tokens;
    }
    const wsBody = {
      ...sourceBody,
      model: model.upstreamId,
      ...(ctx?.workspaceId && sourceBody.workspace_id === undefined ? { workspace_id: ctx.workspaceId } : {}),
    };
    const prompt = extractWorkspaceOpenAiPrompt(wsBody, wsCfg, { allowImplicitWorkspaceId: true });
    accounting?.before({ ...body, model: wsCfg.model });
    try {
      return await workspaceTurnToOpenAiSse(prompt, routeId, signal);
    } catch (e) {
      accounting?.failed();
      throw e;
    }
  }

  if (transport === 'web_cookie') {
    const tried = new Set<string>();
    while (true) {
      const acct = pickFreebuffAccount('cookie', tried);
      if (!acct) {
        throw new GatewayError(
          'No available Freebuff Web Cookie account (none enabled or all cooling down)',
          503,
          'provider_unavailable',
        );
      }
      tried.add(acct.id);
      let touchedUpstream = false;
      let counted = false;
      try {
        const resolvedModel = resolveFreebuffModel(model.upstreamId, f.fallbackChain);
        const effort = supportsFreebuffReasoning(resolvedModel) ? body.reasoning_effort ?? null : null;
        const prompt = messagesToWebPrompt(body.messages || []);
        touchedUpstream = true;
        counted = true;
        accounting?.before({ ...body, model: resolvedModel }, undefined, undefined, acct.id);
        const { response } = await webChatStream({
          cookie: acct.token,
          model: resolvedModel,
          content: prompt,
          reasoningEffort: effort,
          webHost: f.webHost,
          routeId,
          signal,
        });
        markFreebuffOk(acct.id);
        return response;
      } catch (e: any) {
        if (counted) accounting?.failed();
        if (!touchedUpstream || signal.aborted) {
          releaseFreebuffProbe(acct.id);
          throw e;
        }
        const hasMore = !!peekFreebuffAccount('cookie', tried);
        if (e instanceof GatewayError) {
          if (e.status === 401 || e.status === 403 || e.status === 429) {
            markFreebuffCooldown(acct.id, 120, e.message);
          } else {
            markFreebuffFailure(acct.id, e.message);
          }
          if (hasMore && (e.status === 401 || e.status === 403 || e.status === 429 || e.status >= 500)) {
            continue;
          }
          return new Response(JSON.stringify({ error: { message: e.message, type: e.type || 'upstream_error' } }), {
            status: e.status,
            headers: { 'content-type': 'application/json' },
          });
        }
        markFreebuffFailure(acct.id, String(e?.message || e));
        if (hasMore) continue;
        throw e;
      }
    }
  }

  // Bearer PAT transport (CLI v0.2.39 catalog + signing + gzip + continuity; faithfully forwards upstream policies)
  const buildPayloadFor = (wireModel: string, resolvedModel: string) => {
    const p: Record<string, any> = { ...body, model: wireModel };
    if (model.output > 0) {
      if (typeof p.max_tokens === 'number' && p.max_tokens > model.output) {
        p.max_tokens = model.output;
      }
      if (typeof p.max_completion_tokens === 'number' && p.max_completion_tokens > model.output) {
        p.max_completion_tokens = model.output;
      }
    }
    if (!supportsFreebuffReasoning(resolvedModel)) {
      delete p.reasoning_effort;
    }
    return p;
  };

  const resolveModelForAccount = (acct: FreebuffAccount) => {
    const req = model.upstreamId.trim();
    if (req) {
      const liveTarget = freebuffCatalogManager.resolveTarget(acct, req);
      const row = liveTarget.row;
      const reqLow = req.toLowerCase();
      if (
        liveTarget.catalogMode &&
        row &&
        (row.key === req ||
          row.handle === req ||
          row.replacesKeys?.includes(req) ||
          row.legacyDigests?.some(d => d.toLowerCase() === reqLow) ||
          row.displayName.toLowerCase() === reqLow)
      ) {
        return { resolvedModel: liveTarget.catalogKey || req, target: liveTarget };
      }
    }
    const resolvedModel = resolveFreebuffModel(model.upstreamId, f.fallbackChain);
    return { resolvedModel, target: freebuffCatalogManager.resolveTarget(acct, resolvedModel) };
  };

  const tried = new Set<string>();
  while (true) {
    const acct = pickFreebuffAccount('bearer', tried);
    if (!acct) {
      throw new GatewayError(
        'No available Freebuff Bearer PAT account (none enabled or all cooling down)',
        503,
        'provider_unavailable',
      );
    }
    tried.add(acct.id);

    let runId = '';
    let finishDeferredToStream = false;
    let touchedUpstream = false;
    let counted = false;
    const finishOnce = (() => {
      let finished = false;
      return () => {
        if (finished || !runId) return;
        finished = true;
        void bearerFinishRun(acct.token, runId, routeId, 1).catch(() => {});
      };
    })();

    try {
      if (f.catalogEnabled !== false) {
        touchedUpstream = true;
        await freebuffCatalogManager.ensureFresh(acct, routeId, signal).catch(() => {});
      }
      let { resolvedModel, target } = resolveModelForAccount(acct);
      const reasoningEffort = supportsFreebuffReasoning(resolvedModel)
        ? (typeof body.reasoning_effort === 'string' ? body.reasoning_effort : target.row?.defaultEffort)
        : undefined;

      let payload = buildPayloadFor(target.wireModel, resolvedModel);
      let wire = prepareFreebuffWirePayload(payload, { modelLabel: target.row?.displayName });
      payload = wire.payload;
      let toolPlan = wire.toolPlan;

      const sessionKeyModel = target.catalogKey || resolvedModel;
      const hadActiveSession = freebuffSessions.hasActive(acct.id, sessionKeyModel);
      touchedUpstream = true;
      const instanceId = await freebuffSessions.ensureSession(acct, sessionKeyModel, routeId, signal);
      const agentId = target.catalogMode ? CATALOG_ROOT_AGENT_ID : ROOT_AGENT_ID;
      runId = await bearerStartRun(acct.token, agentId, routeId, signal);
      counted = true;
      accounting?.before({ ...payload, model: resolvedModel }, undefined, undefined, acct.id);
      let resp = await bearerChatCompletions(acct.token, payload, runId, instanceId, routeId, signal, {
        accountId: acct.id,
        userId: acct.userId,
        fetchId: target.fetchId,
        reasoningEffort,
        useCatalog: target.catalogMode,
      });

      if (resp.status === 409 && target.catalogMode) {
        const errText = await resp.clone().text().catch(() => '');
        let errCode: string | undefined;
        try {
          const parsed = JSON.parse(errText);
          errCode = parsed?.error?.code || parsed?.error || parsed?.code;
        } catch {}
        if (errCode === FREEBUFF_CATALOG_STALE_ERROR || isCatalogStaleError(errText)) {
          const refreshed = await freebuffCatalogManager.refreshAfterStale(acct, routeId, signal);
          if (refreshed) {
            ({ resolvedModel, target } = resolveModelForAccount(acct));
            payload = buildPayloadFor(target.wireModel, resolvedModel);
            wire = prepareFreebuffWirePayload(payload, { modelLabel: target.row?.displayName });
            payload = wire.payload;
            toolPlan = wire.toolPlan;
            await resp.body?.cancel().catch(() => {});
            resp = await bearerChatCompletions(acct.token, payload, runId, instanceId, routeId, signal, {
              accountId: acct.id,
              userId: acct.userId,
              fetchId: target.fetchId,
              reasoningEffort,
              useCatalog: target.catalogMode,
            });
          }
        }
      }

      if (!resp.ok) {
        accounting?.failed();
        const errSnippet = await resp.clone().text().catch(() => '');
        let errCode: string | undefined;
        try {
          const parsed = JSON.parse(errSnippet);
          errCode = typeof parsed?.error === 'string' ? parsed.error : parsed?.error?.code || parsed?.code;
        } catch {}
        if (isFreebuffDeviceKeyUnknownError(errCode)) {
          freebuffDeviceSigner.forgetRegistration({
            token: acct.token,
            accountId: acct.userId,
            apiHost: codebuffBaseOf(),
          });
        }
        const gate = classifyFreeSessionGate(resp.status, errCode);
        if (resp.status === 403 && errCode === 'free_mode_cli_required' && !hadActiveSession) {
          await freebuffSessions.release(acct, routeId).catch(() => {});
        } else if (gate) {
          freebuffSessions.clearActive(acct.id);
        }
        if (resp.status === 401 || resp.status === 403 || resp.status === 429) {
          markFreebuffCooldown(acct.id, 120, errCode ? `HTTP ${resp.status} (${errCode})` : `HTTP ${resp.status}`);
        } else {
          markFreebuffFailure(acct.id, errCode ? `HTTP ${resp.status} (${errCode})` : `HTTP ${resp.status}`);
        }
        const retryable = resp.status === 401 || resp.status === 403 || resp.status === 429 || resp.status >= 500;
        if (retryable && !signal.aborted && peekFreebuffAccount('bearer', tried)) {
          await resp.body?.cancel().catch(() => {});
          continue;
        }
        return resp;
      }
      markFreebuffOk(acct.id);
      resp = translateFreebuffSseResponse(resp, toolPlan);
      if (resp.body && runId) {
        finishDeferredToStream = true;
        const reader = resp.body.getReader();
        const wrapped = new ReadableStream<Uint8Array>({
          async pull(controller) {
            try {
              const { done, value } = await reader.read();
              if (done) {
                finishOnce();
                controller.close();
                return;
              }
              controller.enqueue(value);
            } catch (err) {
              finishOnce();
              controller.error(err);
            }
          },
          async cancel(reason) {
            finishOnce();
            await reader.cancel(reason).catch(() => {});
          },
        });
        return new Response(wrapped, {
          status: resp.status,
          statusText: resp.statusText,
          headers: resp.headers,
        });
      }
      return resp;
    } catch (e: any) {
      if (counted) accounting?.failed();
      if (!touchedUpstream || signal.aborted) {
        releaseFreebuffProbe(acct.id);
        throw e;
      }
      const hasMore = !!peekFreebuffAccount('bearer', tried);
      if (e instanceof GatewayError) {
        if (e.status === 401 || e.status === 403 || e.status === 429) {
          markFreebuffCooldown(acct.id, 120, e.message);
        } else {
          markFreebuffFailure(acct.id, e.message);
        }
        if (hasMore && (e.status === 401 || e.status === 403 || e.status === 429 || e.status >= 500)) {
          continue;
        }
        return new Response(JSON.stringify({ error: { message: e.message, type: e.type || 'upstream_error' } }), {
          status: e.status,
          headers: { 'content-type': 'application/json' },
        });
      }
      markFreebuffFailure(acct.id, String(e?.message || e));
      if (hasMore) continue;
      throw e;
    } finally {
      if (runId && !finishDeferredToStream) {
        finishOnce();
      }
    }
  }
}

export async function runFreebuffThreadCleanup(routeId: string = freebuffRouteId()) {
  let deleted = 0;
  for (const acct of freebuffAccounts()) {
    if (!acct.enabled || acct.kind !== 'cookie') continue;
    try {
      const list = await webListThreads(acct.token, routeId);
      const threads = Array.isArray(list?.threads) ? list.threads : [];
      for (const th of threads.slice(0, 10)) {
        if (typeof th?.id === 'string' && th.id) {
          if (await webDeleteThread(acct.token, th.id, routeId)) deleted++;
        }
      }
    } catch {}
  }
  return deleted;
}

function stopFreebuffTimers() {
  if (keepaliveTimer) {
    clearInterval(keepaliveTimer);
    keepaliveTimer = undefined;
  }
  if (cleanupTimer) {
    clearInterval(cleanupTimer);
    cleanupTimer = undefined;
  }
}

export function startFreebuffMaintenance() {
  stopFreebuffTimers();
  if (!freebuffProvider()?.enabled) {
    freebuffDeviceWorker.stop();
    return;
  }
  const f = freebuffState();
  const mode = f.transportMode || 'auto';
  const workspaceActive = mode === 'workspace' || (mode === 'auto' && !!f.workspace?.enabled);

  if (workspaceActive && f.workspace?.enabled && f.deviceWorker?.enabled) {
    if (!freebuffDeviceWorker.status().running) {
      void freebuffDeviceWorker.start(freebuffRouteId()).catch(e => {
        const msg = redactError(String(e?.message || e));
        freebuffDeviceWorker.setLastError(msg);
        logEvent('warn', 'freebuff', `Device worker auto-start failed: ${msg}`);
      });
    }
  } else {
    freebuffDeviceWorker.stop();
  }

  if (f.keepalive && !workspaceActive) {
    keepaliveTimer = setInterval(() => {
      const routeId = freebuffRouteId();
      void freebuffSessions.heartbeatAll(routeId).catch(() => {});
      if (f.catalogEnabled !== false) {
        for (const a of freebuffAccounts()) {
          if (a.enabled && a.kind === 'bearer') {
            void freebuffCatalogManager.ensureFresh(a, routeId).catch(() => {});
          }
        }
      }
    }, SESSION_HEARTBEAT_INTERVAL_SEC * 1000);
    keepaliveTimer.unref?.();
  }

  const cleanupSec = Number(f.threadCleanupIntervalSec) || 0;
  if (cleanupSec > 0 && !workspaceActive) {
    cleanupTimer = setInterval(() => {
      void runFreebuffThreadCleanup(freebuffRouteId()).catch(() => {});
    }, Math.max(30, cleanupSec) * 1000);
    cleanupTimer.unref?.();
  }
}

export async function handleFreebuffToolHttp(
  req: IncomingMessage,
  res: ServerResponse,
  tool: FreebuffHostedToolName,
  readJsonFn: (r: IncomingMessage) => Promise<any>,
  jsonFn: (r: ServerResponse, status: number, data: any) => void,
) {
  if (!settings.enabled) {
    throw new GatewayError('Polygate gateway is paused', 503, 'service_unavailable');
  }
  if (!freebuffProvider()?.enabled) {
    throw new GatewayError('Freebuff provider is disabled in Providers', 503, 'provider_unavailable');
  }
  const body = await readJsonFn(req);
  const acct = pickFreebuffAccount('bearer');
  if (!acct) {
    throw new GatewayError(
      'No available Freebuff Bearer PAT account (none enabled or all cooling down)',
      503,
      'provider_unavailable',
    );
  }
  try {
    const out = await dispatchFreebuffTool(acct.token, tool, body, freebuffRouteId());
    markFreebuffOk(acct.id);
    jsonFn(res, 200, out);
  } catch (e: any) {
    if (req.aborted || req.destroyed) {
      releaseFreebuffProbe(acct.id);
    } else if (e instanceof GatewayError && (e.status === 401 || e.status === 403 || e.status === 429)) {
      markFreebuffCooldown(acct.id, 120, e.message);
    } else {
      markFreebuffFailure(acct.id, String(e?.message || e));
    }
    throw e;
  }
}

export async function freebuffRouteCheck(routeId: string): Promise<{ chat: string; line: string; model?: string }> {
  const accts = freebuffAccounts().filter(a => a.enabled);
  const bearer = accts.find(a => a.kind === 'bearer');
  if (bearer) {
    try {
      const sess = await bearerGetSession(
        bearer.token,
        bearer.instanceId,
        routeId,
        AbortSignal.timeout(15_000),
        { userId: bearer.userId, compact: true },
      );
      if (sess?.status === 'country_blocked' || sess?.status === 'banned') {
        return {
          chat: 'refused',
          line: `but Freebuff refused this exit (${sess.status}${sess.message ? ': ' + String(sess.message).slice(0, 120) : ''})`,
        };
      }
      return { chat: 'ok', line: 'and Freebuff API answered a read-only session check (no Freebucks spent)' };
    } catch (e: any) {
      if (e instanceof GatewayError) {
        if (e.status === 401 || e.status === 403) {
          return { chat: 'refused', line: `but Freebuff refused the session check (HTTP ${e.status})` };
        }
        if (e.status === 429) {
          return { chat: 'busy', line: 'but Freebuff was busy (HTTP 429)' };
        }
      }
      return {
        chat: 'unknown',
        line: `but Freebuff session check failed (${redactError(String(e?.message || e)).slice(0, 140)})`,
      };
    }
  }
  const cookie = accts.find(a => a.kind === 'cookie');
  if (cookie) {
    try {
      await webAuthSession(cookie.token, routeId, AbortSignal.timeout(15_000));
      return { chat: 'ok', line: 'and Freebuff web session check succeeded (no Freebucks spent)' };
    } catch (e: any) {
      if (e instanceof GatewayError) {
        if (e.status === 401 || e.status === 403) {
          return { chat: 'refused', line: `but Freebuff web session check was refused (HTTP ${e.status})` };
        }
        if (e.status === 429) {
          return { chat: 'busy', line: 'but Freebuff was busy (HTTP 429)' };
        }
      }
      return {
        chat: 'unknown',
        line: `but Freebuff web session check failed (${redactError(String(e?.message || e)).slice(0, 140)})`,
      };
    }
  }
  const f = freebuffState();
  if (f.workspace?.enabled) {
    try {
      const wsCookie = resolveWorkspaceCookie(f.workspace);
      await webAuthSession(wsCookie, routeId, AbortSignal.timeout(15_000));
      return { chat: 'ok', line: 'and Freebuff workspace cookie session check succeeded (no Freebucks spent)' };
    } catch (e: any) {
      if (e instanceof GatewayError) {
        if (e.status === 401 || e.status === 403) {
          return { chat: 'refused', line: `but Freebuff workspace session check was refused (HTTP ${e.status})` };
        }
        if (e.status === 429) {
          return { chat: 'busy', line: 'but Freebuff was busy (HTTP 429)' };
        }
      }
      return {
        chat: 'unknown',
        line: `but Freebuff workspace session check failed (${redactError(String(e?.message || e)).slice(0, 140)})`,
      };
    }
  }
  return { chat: 'ok', line: 'and Freebuff is configured without pooled accounts (skipped paid chat check)' };
}

export function stopFreebuffRuntime() {
  stopFreebuffTimers();
  cancelFreebuffLogin();
  freebuffDeviceWorker.stop();
}
