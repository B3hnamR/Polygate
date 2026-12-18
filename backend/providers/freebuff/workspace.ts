/**
 * Experimental Desktop 0.0.199 Cloud Workspace Agent transport.
 * Ported from Freebuff-2API (`src/workspace.rs` and `handle_agent_turn` in `src/api.rs`).
 */
import crypto from 'node:crypto';
import {
  closeSync,
  existsSync,
  fsyncSync,
  mkdirSync,
  openSync,
  readFileSync,
  unlinkSync,
  writeSync,
} from 'node:fs';
import type { IncomingMessage, ServerResponse } from 'node:http';
import path from 'node:path';
import { readJson, json } from '../../gateway';
import { modelAllowed } from '../../keys';
import { GatewayError } from '../../queue';
import { FREEBUFF_ID, settings, providerData } from '../../state';
import { networkFetch } from '../../transport';
import { freebuffAccounts, freebuffProvider, freebuffRouteId, freebuffState } from './pool';
import type { ApiKey, FreebuffWorkspaceSettings } from '../../types';

export const UUID_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
export const PROJECT_ID_RE = /^[A-Za-z0-9_-]{1,200}$/;
const MAX_SSE_BYTES = 1024 * 1024;
const MAX_OUTPUT_BYTES = 16 * 1024 * 1024;
const MAX_EVENTS = 100_000;
const MAX_PROMPT_BYTES = 64 * 1024;

export type WorkspaceFetchFn = (
  url: string,
  init: RequestInit,
  routeId: string,
) => Promise<Response>;

export type WorkspaceEvent =
  | { type: 'accepted'; run_id: string }
  | { type: 'text'; id: string; text: string }
  | { type: 'reasoning'; id: string; text: string }
  | { type: 'usage'; usage: Record<string, any> }
  | { type: 'completed'; usage: Record<string, any> }
  | { type: 'error'; run_id: string; message: string };

export class WorkspaceTurnError extends Error {
  readonly code: 'busy' | 'pending' | 'refused' | 'upstream' | 'invalid';
  readonly status: number;

  constructor(
    code: 'busy' | 'pending' | 'refused' | 'upstream' | 'invalid',
    message: string,
    status: number = 409,
  ) {
    super(message);
    this.code = code;
    this.status = status;
  }
}

export function defaultPendingPath(): string {
  return path.join(providerData('freebuff'), 'freebuff-workspace-pending.json');
}

/** Confines `workspace.pendingPath` strictly inside the Freebuff data directory. */
export function resolvePendingPath(raw?: string): string {
  const clean = String(raw || '').trim();
  if (!clean) return defaultPendingPath();
  if (clean.includes('\0') || path.isAbsolute(clean) || /^[A-Za-z]:/.test(clean) || clean.startsWith('/') || clean.startsWith('\\')) {
    throw new GatewayError('workspace.pendingPath must be a relative filename inside Freebuff data', 400);
  }
  const root = path.resolve(providerData('freebuff'));
  const resolved = path.resolve(root, clean);
  const rel = path.relative(root, resolved);
  if (!rel || rel === '.' || rel.startsWith('..' + path.sep) || rel === '..' || path.isAbsolute(rel)) {
    throw new GatewayError('workspace.pendingPath must stay inside Freebuff data', 400);
  }
  return resolved;
}

export function hasSecureSessionCookie(cookie: string): boolean {
  return cookie
    .split(';')
    .map(p => p.trim())
    .some(
      p =>
        p.startsWith('__Secure-next-auth.session-token=') &&
        p.length > '__Secure-next-auth.session-token='.length,
    );
}

export function resolveWorkspaceCookie(cfg: FreebuffWorkspaceSettings): string {
  const fromAcct = cfg.cookieAccountId
    ? freebuffAccounts().find(a => a.id === cfg.cookieAccountId && a.kind === 'cookie')?.token
    : '';
  const cookie = (fromAcct || cfg.cookie || '').trim();
  if (!cookie || !hasSecureSessionCookie(cookie)) {
    throw new GatewayError(
      'Workspace requires a valid __Secure-next-auth.session-token cookie (select a cookie account or paste one)',
      400,
    );
  }
  return cookie;
}

export function validateWorkspaceConfig(cfg: FreebuffWorkspaceSettings, requireCookie = true): void {
  if (!cfg.enabled) return;
  for (const [name, value] of [
    ['workspaceId', cfg.workspaceId],
    ['deviceSessionId', cfg.deviceSessionId],
    ['bindingId', cfg.bindingId],
    ['instanceId', cfg.instanceId],
  ] as const) {
    if (!UUID_RE.test(String(value || '').trim())) {
      throw new GatewayError(`workspace.${name} must be a UUID`, 400);
    }
  }
  if (!cfg.projectId || !PROJECT_ID_RE.test(cfg.projectId)) {
    throw new GatewayError('workspace.projectId must be 1–200 alphanumeric/-/_ characters', 400);
  }
  if (!cfg.model || !cfg.model.trim() || !['low', 'medium', 'high'].includes(cfg.effort)) {
    throw new GatewayError('workspace model/effort is invalid', 400);
  }
  if (requireCookie) {
    resolveWorkspaceCookie(cfg);
  }
}

export function validatePrompt(prompt: unknown): string {
  if (typeof prompt !== 'string' || !prompt.trim()) {
    throw new GatewayError('prompt must contain 1..65536 bytes of text', 400, 'invalid_request_error');
  }
  if (Buffer.byteLength(prompt, 'utf8') > MAX_PROMPT_BYTES) {
    throw new GatewayError('prompt must contain 1..65536 bytes of text', 400, 'invalid_request_error');
  }
  return prompt;
}

const ALLOWED_OPENAI_KEYS = new Set(['model', 'messages', 'stream', 'workspace_id']);

/**
 * Narrow OpenAI compatibility contract matching Freebuff-2API:
 * accepts only one plain-text user message (no system/history/tools/media).
 */
export function extractWorkspaceOpenAiPrompt(
  body: any,
  cfg: FreebuffWorkspaceSettings,
  opts?: { allowImplicitWorkspaceId?: boolean },
): string {
  if (!body || typeof body !== 'object' || Array.isArray(body)) {
    throw new GatewayError('request must be an object', 400, 'invalid_request_error');
  }
  for (const key of Object.keys(body)) {
    if (!ALLOWED_OPENAI_KEYS.has(key)) {
      throw new GatewayError(`unsupported workspace bridge option: ${key}`, 400, 'invalid_request_error');
    }
  }
  if (!opts?.allowImplicitWorkspaceId || body.workspace_id !== undefined) {
    if (body.workspace_id !== cfg.workspaceId) {
      throw new GatewayError(
        'workspace_id must match the configured persistent agent',
        400,
        'invalid_request_error',
      );
    }
  }
  if (body.model !== undefined && body.model !== cfg.model) {
    const bare = String(body.model).includes('/') ? String(body.model).split('/').slice(1).join('/') : '';
    if (body.model !== cfg.model && bare !== cfg.model) {
      throw new GatewayError(
        'model must match the configured workspace model',
        400,
        'invalid_request_error',
      );
    }
  }
  if (body.stream !== undefined && typeof body.stream !== 'boolean') {
    throw new GatewayError('stream must be boolean', 400, 'invalid_request_error');
  }
  const messages = body.messages;
  if (!Array.isArray(messages) || messages.length !== 1) {
    throw new GatewayError(
      'workspace bridge accepts one new user text message, not replayed history/system/tools; use /v1/agent/turns',
      400,
      'invalid_request_error',
    );
  }
  const msg = messages[0];
  if (
    !msg ||
    typeof msg !== 'object' ||
    msg.role !== 'user' ||
    Object.keys(msg).some(k => k !== 'role' && k !== 'content')
  ) {
    throw new GatewayError(
      'workspace bridge accepts one new user text message, not replayed history/system/tools; use /v1/agent/turns',
      400,
      'invalid_request_error',
    );
  }
  return validatePrompt(msg.content);
}

/** Chunk-safe SSE decoder that buffers raw bytes until newline boundaries so split UTF-8 stays intact. */
export class WorkspaceSseDecoder {
  private buffer: Buffer = Buffer.alloc(0);
  private dataLines: string[] = [];
  private frameBytes = 0;

  push(chunk: Uint8Array): any[] {
    this.buffer = Buffer.concat([this.buffer, Buffer.from(chunk)]);
    const frames: any[] = [];
    let consumed = 0;

    while (true) {
      const rel = this.buffer.indexOf(0x0a, consumed);
      if (rel === -1) break;
      const lineBytes = this.buffer.subarray(consumed, rel);
      const line = lineBytes.toString('utf8').replace(/\r$/, '');
      this.frameBytes += Buffer.byteLength(line, 'utf8');
      if (this.frameBytes > MAX_SSE_BYTES) {
        throw new Error('SSE frame too large');
      }
      if (line === '') {
        if (this.dataLines.length > 0) {
          frames.push(JSON.parse(this.dataLines.join('\n')));
          this.dataLines = [];
        }
        this.frameBytes = 0;
      } else if (line.startsWith('data:')) {
        const payload = line.slice(5);
        this.dataLines.push(payload.startsWith(' ') ? payload.slice(1) : payload);
      }
      consumed = rel + 1;
    }

    if (consumed > 0) {
      this.buffer = this.buffer.subarray(consumed);
    }
    if (this.buffer.length + this.frameBytes > MAX_SSE_BYTES) {
      throw new Error('SSE frame too large');
    }
    return frames;
  }
}

export type PendingJournal = {
  runId: string;
  workspaceId: string;
  createdAt: string;
};

export function writePendingJournal(filePath: string, runId: string, workspaceId: string): void {
  const dir = path.dirname(filePath);
  if (dir) mkdirSync(dir, { recursive: true, mode: 0o700 });
  let fd: number;
  try {
    fd = openSync(filePath, 'wx', 0o600);
  } catch (e: any) {
    if (e?.code === 'EEXIST') {
      throw new WorkspaceTurnError(
        'pending',
        'workspace has an unresolved run; reconcile the pending journal before sending again',
        409,
      );
    }
    throw new WorkspaceTurnError('upstream', 'failed to lock pending workspace journal', 502);
  }
  try {
    const body = JSON.stringify({
      runId,
      workspaceId,
      createdAt: new Date().toISOString(),
    });
    writeSync(fd, body);
    fsyncSync(fd);
  } finally {
    closeSync(fd);
  }
}

export function readPendingJournal(filePath: string): PendingJournal | null {
  if (!existsSync(filePath)) return null;
  try {
    const raw = readFileSync(filePath, 'utf8');
    const parsed = JSON.parse(raw);
    if (parsed && typeof parsed.runId === 'string') return parsed as PendingJournal;
  } catch {}
  return { runId: '', workspaceId: '', createdAt: '' };
}

export function clearPendingJournal(filePath: string): boolean {
  if (!existsSync(filePath)) return false;
  try {
    unlinkSync(filePath);
    return true;
  } catch {
    return false;
  }
}

export function workspaceUsageToOpenAi(value: any) {
  return {
    prompt_tokens: Number(value?.inputTokens) || 0,
    completion_tokens: Number(value?.outputTokens) || 0,
    total_tokens: Number(value?.totalTokens) || 0,
  };
}

export function workspaceEventToOpenAiChunk(
  event: WorkspaceEvent,
  runId: string,
  model: string,
  created: number,
) {
  if (event.type === 'accepted') {
    return {
      id: `chatcmpl-${runId}`,
      object: 'chat.completion.chunk',
      created,
      model,
      choices: [{ index: 0, delta: { role: 'assistant' }, finish_reason: null }],
    };
  }
  if (event.type === 'text') {
    return {
      id: `chatcmpl-${runId}`,
      object: 'chat.completion.chunk',
      created,
      model,
      choices: [{ index: 0, delta: { content: event.text }, finish_reason: null }],
    };
  }
  if (event.type === 'reasoning') {
    return {
      id: `chatcmpl-${runId}`,
      object: 'chat.completion.chunk',
      created,
      model,
      choices: [{ index: 0, delta: { reasoning_content: event.text }, finish_reason: null }],
    };
  }
  if (event.type === 'completed') {
    return {
      id: `chatcmpl-${runId}`,
      object: 'chat.completion.chunk',
      created,
      model,
      choices: [{ index: 0, delta: {}, finish_reason: 'stop' }],
      usage: workspaceUsageToOpenAi(event.usage),
    };
  }
  return null;
}

class EventState {
  seen = new Set<number>();
  after = 0;
  usage: Record<string, any> = {};
  outputBytes = 0;

  apply(event: any, emit: (ev: WorkspaceEvent) => void): void {
    const rawId = event?.id;
    let id: number;
    if (typeof rawId === 'string' && /^\d+$/.test(rawId)) {
      id = Number(rawId);
    } else if (typeof rawId === 'number' && Number.isSafeInteger(rawId) && rawId >= 0) {
      id = rawId;
    } else {
      throw new Error('event ID missing');
    }
    if (!Number.isSafeInteger(id) || id < 0) {
      throw new Error('event ID missing');
    }
    if (this.seen.has(id)) return;
    this.seen.add(id);
    if (this.seen.size > MAX_EVENTS) {
      throw new Error('too many workspace events');
    }
    if (id > this.after) this.after = id;

    const kind = event?.kind;
    if (kind === 'chunk' || kind === 'reasoning_chunk') {
      if (typeof event.payload !== 'string') throw new Error('invalid text chunk');
      this.outputBytes += Buffer.byteLength(event.payload, 'utf8');
      if (this.outputBytes > MAX_OUTPUT_BYTES) {
        throw new Error('workspace output too large');
      }
      emit({
        type: kind === 'chunk' ? 'text' : 'reasoning',
        id: String(id),
        text: event.payload,
      });
    } else if (kind === 'metrics' && event?.payload?.usage && typeof event.payload.usage === 'object') {
      this.usage = event.payload.usage;
      emit({ type: 'usage', usage: this.usage });
    }
  }
}

export class FreebuffWorkspaceClient {
  private readonly cfg: FreebuffWorkspaceSettings;
  private readonly cookie: string;
  private readonly baseUrl: string;
  private readonly fetchFn: WorkspaceFetchFn;
  private readonly timeoutMs: number;
  private readonly pendingFile: string;
  private static activeTurn = false;

  constructor(opts: {
    config: FreebuffWorkspaceSettings;
    cookie: string;
    baseUrl?: string;
    fetchFn?: WorkspaceFetchFn;
    timeoutMs?: number;
    pendingPathOverride?: string;
  }) {
    this.cfg = opts.config;
    this.cookie = opts.cookie;
    this.baseUrl = (opts.baseUrl || 'https://freebuff.com').replace(/\/+$/, '');
    this.fetchFn = opts.fetchFn || ((u, init, routeId) => networkFetch(u, init, routeId));
    this.timeoutMs = Math.max(1000, opts.timeoutMs ?? 120_000);
    this.pendingFile = opts.pendingPathOverride || resolvePendingPath(opts.config.pendingPath);
  }

  static isBusy(): boolean {
    return FreebuffWorkspaceClient.activeTurn;
  }

  static __resetLockForTests(): void {
    FreebuffWorkspaceClient.activeTurn = false;
  }

  get config(): FreebuffWorkspaceSettings {
    return this.cfg;
  }

  get pendingPath(): string {
    return this.pendingFile;
  }

  private headers(extra?: Record<string, string>): Record<string, string> {
    return {
      cookie: this.cookie,
      origin: this.baseUrl,
      'x-freebuff-client': 'desktop',
      'x-freebuff-desktop-version': '0.0.199',
      'x-freebuff-cloud-questions': '1',
      'x-freebuff-workspace-renderer': 'web-workspace',
      ...extra,
    };
  }

  private async getJson(reqPath: string, routeId: string, signal?: AbortSignal): Promise<any> {
    const combined = signal
      ? AbortSignal.any([signal, AbortSignal.timeout(20_000)])
      : AbortSignal.timeout(20_000);
    const resp = await this.fetchFn(
      `${this.baseUrl}${reqPath}`,
      {
        method: 'GET',
        headers: this.headers(),
        signal: combined,
      },
      routeId,
    );
    if (!resp.ok) {
      await resp.body?.cancel().catch(() => {});
      throw new Error('workspace read failed');
    }
    return resp.json();
  }

  private async fetchHistory(
    runId: string,
    state: EventState,
    emit: (ev: WorkspaceEvent) => void,
    routeId: string,
    signal?: AbortSignal,
  ): Promise<void> {
    let cursor: string | null = null;
    for (let pageIdx = 0; pageIdx < 1000; pageIdx++) {
      let reqPath = `/api/workspace/cloud/history/runs/${encodeURIComponent(runId)}/events?limit=100`;
      if (cursor !== null) {
        reqPath += `&cursor=${encodeURIComponent(cursor)}`;
      }
      const page = await this.getJson(reqPath, routeId, signal);
      const items = page?.items;
      if (!Array.isArray(items)) throw new Error('missing event history');
      for (const ev of items) state.apply(ev, emit);
      const next = typeof page?.nextCursor === 'string' ? page.nextCursor : null;
      if (next === null) return;
      if (next === cursor) throw new Error('event pagination did not advance');
      cursor = next;
    }
    throw new Error('event history too large');
  }

  async reconcileRun(
    runId: string,
    state: EventState,
    emit: (ev: WorkspaceEvent) => void,
    routeId: string,
    signal?: AbortSignal,
  ): Promise<boolean> {
    const status = await this.getJson(
      `/api/workspace/cloud/history/runs/${encodeURIComponent(runId)}`,
      routeId,
      signal,
    );
    const s = typeof status?.status === 'string' ? status.status : '';
    if (s === 'completed') {
      await this.fetchHistory(runId, state, emit, routeId, signal);
      clearPendingJournal(this.pendingFile);
      emit({ type: 'completed', usage: state.usage });
      return true;
    }
    if (s === 'failed' || s === 'cancelled' || s === 'canceled') {
      clearPendingJournal(this.pendingFile);
      throw new Error('workspace run failed or was canceled');
    }
    if (!s) throw new Error('workspace run status missing');
    return false;
  }

  async reconcilePending(routeId: string = freebuffRouteId()) {
    const pending = readPendingJournal(this.pendingFile);
    if (!pending) return { pending: false, status: 'none' };
    if (!pending.runId) {
      return { pending: true, runId: '', status: 'corrupt' };
    }
    const status = await this.getJson(
      `/api/workspace/cloud/history/runs/${encodeURIComponent(pending.runId)}`,
      routeId,
    );
    const s = typeof status?.status === 'string' ? status.status : 'unknown';
    if (s === 'completed' || s === 'failed' || s === 'cancelled' || s === 'canceled') {
      clearPendingJournal(this.pendingFile);
      return { pending: false, runId: pending.runId, status: s, cleared: true };
    }
    return { pending: true, runId: pending.runId, workspaceId: pending.workspaceId, status: s, cleared: false };
  }

  private async follow(
    runId: string,
    emit: (ev: WorkspaceEvent) => void,
    routeId: string,
    signal: AbortSignal,
  ): Promise<void> {
    const state = new EventState();
    await this.fetchHistory(runId, state, emit, routeId, signal);
    for (let reconnect = 0; reconnect < 4; reconnect++) {
      if (signal.aborted) throw new Error('aborted');
      if (await this.reconcileRun(runId, state, emit, routeId, signal)) return;

      const streamPath = `/api/workspace/cloud/runs/${encodeURIComponent(runId)}/stream?after=${state.after}`;
      const resp = await this.fetchFn(
        `${this.baseUrl}${streamPath}`,
        { method: 'GET', headers: this.headers(), signal },
        routeId,
      );
      const ct = resp.headers.get('content-type') || '';
      if (!resp.ok || !ct.includes('text/event-stream') || !resp.body) {
        await resp.body?.cancel().catch(() => {});
        throw new Error('invalid workspace event stream');
      }

      const reader = resp.body.getReader();
      const decoder = new WorkspaceSseDecoder();
      let nextRead = reader.read();
      try {
        while (true) {
          let timerId: ReturnType<typeof setTimeout> | undefined;
          const tick = new Promise<'tick'>(resolve => {
            timerId = setTimeout(() => resolve('tick'), 2000);
          });
          const outcome = await Promise.race([
            nextRead.then(res => ({ kind: 'read' as const, res })),
            tick.then(() => ({ kind: 'tick' as const })),
          ]);
          if (timerId) clearTimeout(timerId);
          if (outcome.kind === 'tick') {
            if (signal.aborted) throw new Error('aborted');
            if (await this.reconcileRun(runId, state, emit, routeId, signal)) {
              return;
            }
            continue;
          }
          const { done, value } = outcome.res;
          if (done) break;
          nextRead = reader.read();
          const envelopes = decoder.push(value);
          for (const envelope of envelopes) {
            if (envelope?.error !== undefined && envelope.error !== null) {
              throw new Error('workspace stream reported an error');
            }
            if (envelope?.v !== 1) {
              throw new Error('unsupported workspace stream version');
            }
            if (Array.isArray(envelope?.questions) && envelope.questions.length > 0) {
              throw new Error('workspace requires interactive answers; use the official client');
            }
            if (Array.isArray(envelope?.events)) {
              for (const ev of envelope.events) state.apply(ev, emit);
            }
          }
        }
      } finally {
        await reader.cancel().catch(() => {});
        reader.releaseLock();
      }

      await this.fetchHistory(runId, state, emit, routeId, signal);
      await new Promise(r => setTimeout(r, 300));
    }
    throw new Error('workspace stream disconnected repeatedly');
  }

  /**
   * Starts a workspace cloud turn under an exclusive in-process lock + crash-safe pending journal.
   * Returns a stream of `WorkspaceEvent` values plus the generated `runId`.
   */
  async startTurn(
    prompt: string,
    routeId: string = freebuffRouteId(),
    outerSignal?: AbortSignal,
  ): Promise<{ runId: string; stream: ReadableStream<WorkspaceEvent> }> {
    if (FreebuffWorkspaceClient.activeTurn) {
      throw new WorkspaceTurnError('busy', 'another workspace turn is active', 409);
    }
    FreebuffWorkspaceClient.activeTurn = true;
    const runId = crypto.randomUUID();
    let handoff = false;

    try {
      writePendingJournal(this.pendingFile, runId, this.cfg.workspaceId);
      const body = {
        run: {
          adTelemetry: true,
          workspaceId: this.cfg.workspaceId,
          deviceExecution: {
            sessionId: this.cfg.deviceSessionId,
            bindingId: this.cfg.bindingId,
          },
          projectId: this.cfg.projectId,
          runId,
          instanceId: this.cfg.instanceId,
          prompt,
          model: this.cfg.model,
          agentMode: 'build',
          injectAgentsMd: true,
          effort: this.cfg.effort,
        },
        admission: {
          wire: this.cfg.model,
          model: this.cfg.model,
          attemptId: runId,
          walletLimit: 0,
          catalog: false,
        },
      };

      const sendSignal = outerSignal
        ? AbortSignal.any([outerSignal, AbortSignal.timeout(45_000)])
        : AbortSignal.timeout(45_000);

      let resp: Response;
      try {
        resp = await this.fetchFn(
          `${this.baseUrl}/api/workspace/cloud/sends`,
          {
            method: 'POST',
            headers: this.headers({ 'content-type': 'application/json' }),
            body: JSON.stringify(body),
            signal: sendSignal,
          },
          routeId,
        );
      } catch {
        throw new WorkspaceTurnError(
          'upstream',
          'workspace request failed; check the pending journal before retrying',
          502,
        );
      }

      if (!resp.ok) {
        await resp.body?.cancel().catch(() => {});
        throw new WorkspaceTurnError(
          'upstream',
          'workspace request failed; check the pending journal before retrying',
          502,
        );
      }

      let value: any;
      try {
        value = await resp.json();
      } catch {
        throw new WorkspaceTurnError(
          'upstream',
          'workspace request failed; check the pending journal before retrying',
          502,
        );
      }

      if (value?.kind === 'refused') {
        clearPendingJournal(this.pendingFile);
        const rawStatus = value?.admission?.status;
        const safeStatus =
          typeof rawStatus === 'string' &&
          rawStatus.length <= 64 &&
          /^[A-Za-z0-9_]+$/.test(rawStatus)
            ? rawStatus
            : 'refused';
        throw new WorkspaceTurnError('refused', `workspace admission refused: ${safeStatus}`, 409);
      }
      if (value?.kind !== 'submitted') {
        throw new WorkspaceTurnError(
          'upstream',
          'workspace request failed; check the pending journal before retrying',
          502,
        );
      }

      const timeoutMs = this.timeoutMs;
      const client = this;
      const stream = new ReadableStream<WorkspaceEvent>({
        async start(controller) {
          const emit = (ev: WorkspaceEvent) => {
            try {
              controller.enqueue(ev);
            } catch {}
          };
          emit({ type: 'accepted', run_id: runId });
          const driver = AbortSignal.timeout(timeoutMs);
          try {
            await client.follow(runId, emit, routeId, driver);
          } catch {
            emit({
              type: 'error',
              run_id: runId,
              message:
                'Run not completed successfully. Inspect the official client and pending journal before retrying; downstream disconnect does not cancel the upstream run.',
            });
          } finally {
            FreebuffWorkspaceClient.activeTurn = false;
            try {
              controller.close();
            } catch {}
          }
        },
        cancel() {
          // Do NOT clear pending journal or release lock early while upstream reconciles, unless stream loop exited.
        },
      });
      handoff = true;
      return { runId, stream };
    } finally {
      if (!handoff) {
        FreebuffWorkspaceClient.activeTurn = false;
      }
    }
  }
}

export function createConfiguredWorkspaceClient(opts?: {
  baseUrl?: string;
  fetchFn?: WorkspaceFetchFn;
}): FreebuffWorkspaceClient {
  const f = freebuffState();
  const cfg = f.workspace;
  if (!cfg || !cfg.enabled) {
    throw new GatewayError('Experimental Freebuff workspace backend is disabled', 503, 'workspace_disabled');
  }
  validateWorkspaceConfig(cfg, true);
  const cookie = resolveWorkspaceCookie(cfg);
  return new FreebuffWorkspaceClient({
    config: cfg,
    cookie,
    baseUrl: opts?.baseUrl || f.webHost || 'https://freebuff.com',
    fetchFn: opts?.fetchFn,
    timeoutMs: f.requestTimeoutMs ?? 120_000,
  });
}

export async function workspaceTurnToOpenAiSse(
  prompt: string,
  routeId: string,
  signal?: AbortSignal,
  clientOverride?: FreebuffWorkspaceClient,
): Promise<Response> {
  const client = clientOverride || createConfiguredWorkspaceClient();
  let turn: { runId: string; stream: ReadableStream<WorkspaceEvent> };
  try {
    turn = await client.startTurn(prompt, routeId, signal);
  } catch (e: any) {
    if (e instanceof WorkspaceTurnError) {
      throw new GatewayError(e.message, e.status, 'workspace_error');
    }
    throw e;
  }

  const model = client.config.model;
  const created = Math.floor(Date.now() / 1000);
  const reader = turn.stream.getReader();

  const sseStream = new ReadableStream<Uint8Array>({
    async pull(controller) {
      while (true) {
        const { done, value } = await reader.read();
        if (done) {
          controller.close();
          return;
        }
        if (value.type === 'error') {
          controller.enqueue(
            Buffer.from(
              `data: ${JSON.stringify({
                error: { type: 'workspace_error', message: value.message, run_id: turn.runId },
              })}\n\n`,
            ),
          );
          controller.close();
          await reader.cancel().catch(() => {});
          return;
        }
        const chunk = workspaceEventToOpenAiChunk(value, turn.runId, model, created);
        if (!chunk) continue;
        controller.enqueue(Buffer.from(`data: ${JSON.stringify(chunk)}\n\n`));
        if (value.type === 'completed') {
          controller.enqueue(Buffer.from('data: [DONE]\n\n'));
          controller.close();
          await reader.cancel().catch(() => {});
          return;
        }
        return;
      }
    },
    cancel(reason) {
      return reader.cancel(reason);
    },
  });

  return new Response(sseStream, { headers: { 'content-type': 'text/event-stream' } });
}

/** Handles `POST /v1/agent/turns` and `POST /v1/freebuff/agent/turns`. */
export async function handleFreebuffAgentTurn(req: IncomingMessage, res: ServerResponse, clientKeyInfo?: ApiKey) {
  if (!settings.enabled) {
    return json(res, 503, {
      error: { type: 'gateway_paused', message: 'Gateway is paused. Resume it in Polygate.' },
    });
  }
  const provider = freebuffProvider();
  if (!provider?.enabled) {
    return json(res, 503, {
      error: { type: 'provider_unavailable', message: 'Freebuff provider is disabled' },
    });
  }
  const f = freebuffState();
  const cfg = f.workspace;
  if (!cfg?.enabled) {
    return json(res, 503, {
      error: { type: 'workspace_disabled', message: 'experimental workspace backend is disabled' },
    });
  }
  if (clientKeyInfo && !modelAllowed(clientKeyInfo, `${FREEBUFF_ID}/${cfg.model}`)) {
    return json(res, 403, {
      error: { type: 'permission_error', message: 'This API key is not allowed to use that model' },
    });
  }
  const body = await readJson(req);
  if (!body || typeof body !== 'object' || Array.isArray(body)) {
    return json(res, 400, {
      error: { type: 'invalid_request_error', message: 'JSON object required' },
    });
  }
  const allowedKeys = new Set(['workspace_id', 'prompt', 'stream']);
  if (
    Object.keys(body).some(k => !allowedKeys.has(k)) ||
    body.workspace_id !== cfg.workspaceId ||
    (body.stream !== undefined && typeof body.stream !== 'boolean')
  ) {
    return json(res, 400, {
      error: {
        type: 'invalid_request_error',
        message: 'use the configured workspace_id, prompt and optional boolean stream only',
      },
    });
  }
  const prompt = validatePrompt(body.prompt);
  const client = createConfiguredWorkspaceClient();
  let turn: { runId: string; stream: ReadableStream<WorkspaceEvent> };
  try {
    turn = await client.startTurn(prompt, freebuffRouteId());
  } catch (e: any) {
    if (e instanceof WorkspaceTurnError) {
      return json(res, e.status, { error: { type: 'workspace_error', message: e.message } });
    }
    throw e;
  }

  const streaming = body.stream !== false;
  const reader = turn.stream.getReader();
  if (streaming) {
    res.writeHead(200, {
      'content-type': 'text/event-stream',
      'cache-control': 'no-cache',
      connection: 'keep-alive',
    });
    try {
      while (true) {
        const { done, value } = await reader.read();
        if (done) break;
        res.write(`data: ${JSON.stringify(value)}\n\n`);
        if (value.type === 'completed' || value.type === 'error') break;
      }
    } finally {
      reader.releaseLock();
      res.end();
    }
    return;
  }

  let text = '';
  let reasoning = '';
  let usage: Record<string, any> = {};
  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) {
        return json(res, 502, {
          error: {
            type: 'workspace_error',
            message: 'workspace stream ended without confirmed completion',
          },
        });
      }
      if (value.type === 'text') text += value.text;
      else if (value.type === 'reasoning') reasoning += value.text;
      else if (value.type === 'usage') usage = value.usage;
      else if (value.type === 'error') {
        return json(res, 502, { error: { type: 'workspace_error', message: value.message } });
      } else if (value.type === 'completed') {
        return json(res, 200, {
          run_id: turn.runId,
          status: 'completed',
          text,
          reasoning,
          usage: value.usage || usage,
        });
      }
    }
  } finally {
    reader.releaseLock();
  }
}
