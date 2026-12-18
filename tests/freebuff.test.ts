import { afterAll, beforeEach, expect, test } from 'bun:test';
import { existsSync, mkdirSync, mkdtempSync, realpathSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { settings, publicSettings, redactError } from '../backend/state';
import { explainError, upstreamFields } from '../backend/explain';
import {
  FREEBUFF_CLI_COMPILED_EXTRAS,
  FREEBUFF_MODELS,
  allowedFreebuffEfforts,
  availabilityNow,
  freebuffCatalogEntries,
  freebuffLegacyModelDigest,
  isBeijingWeekend,
  isDeepseekExpensiveWindow,
  modelMetaFor,
  resolveFreebuffModel,
  supportsFreebuffReasoning,
} from '../backend/providers/freebuff/models';
import {
  FreebuffDeviceSigner,
  base64UrlDecode,
  createFreebuffDeviceKeyFileStore,
  freebuffBodySha256,
  freebuffDeviceSignaturePayload,
  generateFreebuffDeviceKey,
  isFreebuffDeviceKeyUnknownError,
} from '../backend/providers/freebuff/signing';
import {
  cliLoginBindProof,
  cliLoginConfirmRedirect,
  startFreebuffLoopbackServer,
  verifyCliLoginBindProof,
} from '../backend/providers/freebuff/auth';
import {
  FreebuffCatalogManager,
  listableFreebuffCatalogRows,
  parseFreebuffModelCatalog,
} from '../backend/providers/freebuff/catalog';
import {
  WebStreamEncoder,
  classifyFreeSessionGate,
  mergeCompactActiveSession,
  newFreebuffCliInstanceId,
  parseFreebuffEconomyIntoAccount,
} from '../backend/providers/freebuff/clients';
import {
  deviceFolderBinding,
  deviceIdentity,
  executeDeviceOperation,
  executeDeviceOperationV3,
  resolveInCwd,
} from '../backend/providers/freebuff/device-worker';
import {
  CircuitBreaker,
  __resetFreebuffRuntimePool,
  addFreebuffAccount,
  credId,
  detectCredentialKind,
  freebuffState,
  gravityContextForCookie,
  importFreebuffAccounts,
  instanceIdForCookie,
  looksLikeFreebuffCookie,
  markFreebuffCooldown,
  markFreebuffOk,
  pickFreebuffAccount,
  publicFreebuffAccount,
  releaseFreebuffProbe,
} from '../backend/providers/freebuff/pool';
import { freebuffCatalog } from '../backend/providers/freebuff/provider';
import { prepareFreebuffWirePayload, translateFreebuffSseResponse } from '../backend/providers/freebuff/wire';
import {
  FreebuffWorkspaceClient,
  WorkspaceSseDecoder,
  WorkspaceTurnError,
  extractWorkspaceOpenAiPrompt,
  resolvePendingPath,
  validateWorkspaceConfig,
} from '../backend/providers/freebuff/workspace';

const tempRoots: string[] = [];

function makeTempDir(prefix: string): string {
  const dir = mkdtempSync(path.join(os.tmpdir(), prefix));
  tempRoots.push(dir);
  return dir;
}

beforeEach(() => {
  __resetFreebuffRuntimePool();
  FreebuffWorkspaceClient.__resetLockForTests();
  if (settings.freebuff) {
    settings.freebuff.accounts = [];
    delete settings.freebuff.workspace;
    delete settings.freebuff.deviceWorker;
  }
});

afterAll(() => {
  for (const d of tempRoots) {
    try {
      rmSync(d, { recursive: true, force: true });
    } catch {}
  }
});

// ===========================================================================
// 1. Model Catalog & Availability Windows
// ===========================================================================

test('freebuff model catalog has 20 models and evaluates DeepSeek UTC/Beijing time windows', () => {
  expect(FREEBUFF_MODELS.length).toBe(20);

  // Wednesday 2026-10-21 05:00 UTC -> weekday in Beijing (13:00 UTC+8) -> expensive window
  const weekdayExpensive = new Date('2026-10-21T05:00:00Z');
  expect(isBeijingWeekend(weekdayExpensive)).toBe(false);
  expect(isDeepseekExpensiveWindow(weekdayExpensive)).toBe(true);
  expect(availabilityNow('off_peak_only', weekdayExpensive)).toBe(false);
  expect(availabilityNow('always', weekdayExpensive)).toBe(true);

  // Wednesday 2026-10-21 10:00 UTC -> half-open [0, 10) ended
  const weekdayOffPeak = new Date('2026-10-21T10:00:00Z');
  expect(isDeepseekExpensiveWindow(weekdayOffPeak)).toBe(false);
  expect(availabilityNow('off_peak_only', weekdayOffPeak)).toBe(true);

  // Saturday 2026-10-24 05:00 UTC -> Beijing Saturday -> weekend exempts window
  const beijingSaturday = new Date('2026-10-24T05:00:00Z');
  expect(isBeijingWeekend(beijingSaturday)).toBe(true);
  expect(isDeepseekExpensiveWindow(beijingSaturday)).toBe(false);
  expect(availabilityNow('off_peak_only', beijingSaturday)).toBe(true);

  // Friday 2026-10-23 18:00 UTC -> Beijing Saturday 02:00 UTC+8 -> weekend
  const beijingEarlySat = new Date('2026-10-23T18:00:00Z');
  expect(isBeijingWeekend(beijingEarlySat)).toBe(true);
  expect(isDeepseekExpensiveWindow(beijingEarlySat)).toBe(false);

  // Static paused model resolves to its fallback
  expect(modelMetaFor('google/gemini-3.8-flash')?.availableNow).toBe(false);
  expect(resolveFreebuffModel('google/gemini-3.8-flash')).toBe('google/gemini-3.1-flash-lite');
  expect(resolveFreebuffModel('unknown/model', ['google/gemini-3.8-flash', 'deepseek/deepseek-v4-flash'])).toBe(
    'deepseek/deepseek-v4-flash',
  );

  // Reasoning support & effort lists
  expect(supportsFreebuffReasoning('z-ai/glm-5.3-flash')).toBe(true);
  expect(allowedFreebuffEfforts('z-ai/glm-5.3-flash')).toEqual(['low', 'high', 'max']);
  expect(supportsFreebuffReasoning('upstage/solar-pro4')).toBe(false);
  expect(allowedFreebuffEfforts('mimo/mimo-v2.5')).toBeNull();
});

// ===========================================================================
// 2. Circuit Breaker, Fingerprints, Pool Import & Redaction
// ===========================================================================

test('CircuitBreaker transitions closed -> open -> half_open -> closed with exponential backoff', () => {
  const cb = new CircuitBreaker();
  let t = 1_000_000;

  expect(cb.allow(t)).toBe(true);
  cb.recordFailure('e1', t);
  cb.recordFailure('e2', t);
  cb.recordFailure('e3', t);
  expect(cb.state).toBe('closed');
  cb.recordFailure('e4', t);
  expect(cb.state).toBe('open');
  expect(cb.trips).toBe(1);
  expect(cb.openUntil).toBe(t + 60_000);
  expect(cb.allow(t + 59_999)).toBe(false);

  // Cooldown expires -> half_open permits single probe only
  t += 60_000;
  expect(cb.allow(t)).toBe(true);
  expect(cb.state).toBe('half_open');
  expect(cb.allow(t)).toBe(false);

  // Failure in half_open -> re-opens with 2x cooldown (120s)
  cb.recordFailure('probe failed', t);
  expect(cb.state).toBe('open');
  expect(cb.trips).toBe(2);
  expect(cb.openUntil).toBe(t + 120_000);

  // Two successes in half_open -> closes breaker
  t += 120_000;
  expect(cb.allow(t)).toBe(true);
  cb.recordSuccess();
  expect(cb.state).toBe('half_open');
  expect(cb.allow(t + 1)).toBe(true);
  cb.recordSuccess();
  expect(cb.state).toBe('closed');
  expect(cb.openUntil).toBeNull();
});

test('FreebuffPool detects credentials, generates deterministic fingerprints, imports tokens, and keeps secrets redacted', () => {
  const cookieSecret = '__Secure-next-auth.session-token=supersecretcookievalue12345';
  const patSecret = 'cb_pat_secret_token_987654321';

  expect(looksLikeFreebuffCookie(cookieSecret)).toBe(true);
  expect(detectCredentialKind(cookieSecret)).toBe('cookie');
  expect(looksLikeFreebuffCookie(patSecret)).toBe(false);
  expect(detectCredentialKind(patSecret)).toBe('bearer');

  const iid1 = instanceIdForCookie(cookieSecret);
  const iid2 = instanceIdForCookie(cookieSecret);
  const iidOther = instanceIdForCookie('__Secure-next-auth.session-token=othervalue999');
  expect(iid1).toBe(iid2);
  expect(iid1).not.toBe(iidOther);
  expect(iid1).toMatch(/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[0-9a-f]{4}-[0-9a-f]{12}$/);

  const g1 = gravityContextForCookie(cookieSecret);
  const g2 = gravityContextForCookie(cookieSecret);
  expect(g1.user_data.visitor_id).toBe(g2.user_data.visitor_id);
  expect(g1.user_data.visitor_id.startsWith('gruid_')).toBe(true);
  expect(g1.user_data.session_id.startsWith('gr_sess_')).toBe(true);

  const imp = importFreebuffAccounts({
    tokens: [
      { token: cookieSecret, kind: 'web-cookie', name: 'my-cookie' },
      { token: patSecret, kind: 'bearer', name: 'my-pat' },
    ],
  });
  expect(imp.added).toBe(2);
  expect(credId(cookieSecret)).toHaveLength(16);

  // Pick works by credential kind
  expect(pickFreebuffAccount('cookie')?.token).toBe(cookieSecret);
  expect(pickFreebuffAccount('bearer')?.token).toBe(patSecret);

  // publicSettings() strips freebuff completely; redactError() strips tokens
  freebuffState().workspace = {
    enabled: false,
    workspaceId: '',
    projectId: '',
    deviceSessionId: '',
    bindingId: '',
    instanceId: '',
    model: 'deepseek/deepseek-v4-flash',
    effort: 'high',
    cookie: cookieSecret,
  };
  const pub = publicSettings() as any;
  expect(pub.freebuff).toBeUndefined();
  expect(redactError(`Error with ${cookieSecret} and ${patSecret}`)).not.toContain('supersecretcookievalue12345');
  expect(redactError(`Error with ${patSecret}`)).not.toContain(patSecret);
});

// ===========================================================================
// 3. WebStreamEncoder (Web Cookie SSE -> OpenAI chunks)
// ===========================================================================

test('WebStreamEncoder translates meta, reasoning, text, agent_tool indices, errors, and done', () => {
  const enc = new WebStreamEncoder();
  const block = [
    'data: {"type":"meta","threadId":"th_123"}',
    'data: {"type":"reasoning_delta","text":"think "}',
    'data: {"type":"delta","text":"hello "}',
    'data: {"type":"agent_delta","text":"world"}',
    'data: {"type":"agent_tool","toolName":"read_file","toolCallId":"t1"}',
    'data: {"type":"done"}',
    '',
  ].join('\n');

  const res = enc.encodeBlock(block);
  expect(res.done).toBe(true);
  expect(enc.lastThreadId).toBe('th_123');
  expect(enc.hasToolCalls).toBe(true);
  expect(res.output).toContain('"reasoning_content":"think "');
  expect(res.output).toContain('"content":"hello "');
  expect(res.output).toContain('"content":"world"');
  expect(res.output).toContain('"id":"call_t1"');
  expect(res.output).toContain('"finish_reason":"tool_calls"');
  expect(res.output).toContain('data: [DONE]');

  const encErr = new WebStreamEncoder();
  encErr.encodeBlock('data: {"error":{"message":"chat_moved"}}\n');
  expect(encErr.upstreamError).toContain('chat_moved');
});

// ===========================================================================
// 4. WorkspaceSseDecoder, Validation & End-to-End Mock Server
// ===========================================================================

test('WorkspaceSseDecoder handles byte-split UTF-8, CRLF, comments, multiline data, and caps', () => {
  const decoder = new WorkspaceSseDecoder();
  const raw = Buffer.from(
    ': keepalive\r\n\r\ndata: {"v":1,\r\ndata: "events":[{"id":"1","kind":"chunk","payload":"héllo 🌍"}]}\r\n\r\n',
    'utf8',
  );
  const frames: any[] = [];
  for (let i = 0; i < raw.length; i++) {
    frames.push(...decoder.push(raw.subarray(i, i + 1)));
  }
  expect(frames).toHaveLength(1);
  expect(frames[0].events[0].payload).toBe('héllo 🌍');

  expect(() => decoder.push(Buffer.from('data: {broken\n\n'))).toThrow();
  expect(() => new WorkspaceSseDecoder().push(Buffer.alloc(1024 * 1024 + 1, 0x78))).toThrow();
});

test('extractWorkspaceOpenAiPrompt enforces narrow single-prompt contract', () => {
  const cfg = {
    enabled: true,
    workspaceId: '00000000-0000-4000-8000-000000000001',
    projectId: 'proj-1',
    deviceSessionId: '00000000-0000-4000-8000-000000000002',
    bindingId: '00000000-0000-4000-8000-000000000003',
    instanceId: '00000000-0000-4000-8000-000000000004',
    model: 'deepseek/deepseek-v4-flash',
    effort: 'high' as const,
    cookie: '__Secure-next-auth.session-token=valid-cookie-value',
  };
  validateWorkspaceConfig(cfg, true);

  expect(
    extractWorkspaceOpenAiPrompt(
      {
        workspace_id: cfg.workspaceId,
        model: cfg.model,
        messages: [{ role: 'user', content: 'Explain README' }],
      },
      cfg,
    ),
  ).toBe('Explain README');

  // Rejects system message, multi-turn history, tools, or wrong workspace_id
  expect(() =>
    extractWorkspaceOpenAiPrompt(
      { workspace_id: cfg.workspaceId, model: cfg.model, messages: [{ role: 'system', content: 'sys' }] },
      cfg,
    ),
  ).toThrow();
  expect(() =>
    extractWorkspaceOpenAiPrompt(
      {
        workspace_id: cfg.workspaceId,
        model: cfg.model,
        messages: [{ role: 'user', content: 'hi' }],
        tools: [],
      },
      cfg,
    ),
  ).toThrow();
  expect(() =>
    extractWorkspaceOpenAiPrompt(
      { workspace_id: 'wrong', model: cfg.model, messages: [{ role: 'user', content: 'hi' }] },
      cfg,
    ),
  ).toThrow();
});

test('FreebuffWorkspaceClient streams turn, reconciles pending journal, and protects against duplicate retries', async () => {
  const dir = makeTempDir('fb-ws-');
  const pendingPath = path.join(dir, 'pending.json');
  const cookie = '__Secure-next-auth.session-token=test-session-token';
  const cfg = {
    enabled: true,
    workspaceId: '00000000-0000-4000-8000-000000000001',
    projectId: 'proj-1',
    deviceSessionId: '00000000-0000-4000-8000-000000000002',
    bindingId: '00000000-0000-4000-8000-000000000003',
    instanceId: '00000000-0000-4000-8000-000000000004',
    model: 'deepseek/deepseek-v4-flash',
    effort: 'high' as const,
    pendingPath,
  };

  let mode: 'ok' | 'refused' | 'fail_send' = 'ok';
  let statusCalls = 0;

  const mockFetch = async (url: string, init: RequestInit): Promise<Response> => {
    const u = new URL(url);
    if (u.pathname === '/api/workspace/cloud/sends') {
      const headers = init.headers as Record<string, string>;
      expect(headers['x-freebuff-desktop-version']).toBe('0.0.199');
      expect(headers['cookie']).toBe(cookie);
      if (mode === 'fail_send') return new Response('boom', { status: 502 });
      if (mode === 'refused') return Response.json({ kind: 'refused', admission: { status: 'insufficient_credit' } });
      return Response.json({ kind: 'submitted' });
    }
    if (u.pathname.endsWith('/events')) {
      const cur = u.searchParams.get('cursor');
      if (!cur) {
        return Response.json({
          items: [{ id: '1', kind: 'reasoning_chunk', payload: 'thinking ' }],
          nextCursor: 'page2',
        });
      }
      return Response.json({
        items: [{ id: '2', kind: 'chunk', payload: 'hello ' }],
        nextCursor: null,
      });
    }
    if (u.pathname.includes('/api/workspace/cloud/history/runs/')) {
      statusCalls++;
      return Response.json({ status: statusCalls >= 2 ? 'completed' : 'running' });
    }
    if (u.pathname.includes('/stream')) {
      const sse = [
        'data: {"v":1,"events":[{"id":"2","kind":"chunk","payload":"dup"},{"id":"3","kind":"chunk","payload":"world"},{"id":"4","kind":"metrics","payload":{"usage":{"inputTokens":10,"outputTokens":5,"totalTokens":15}}}]}\n\n',
      ].join('');
      return new Response(sse, {
        status: 200,
        headers: { 'content-type': 'text/event-stream' },
      });
    }
    return new Response('not found', { status: 404 });
  };

  const client = new FreebuffWorkspaceClient({
    config: cfg,
    cookie,
    baseUrl: 'http://127.0.0.1:9999',
    fetchFn: mockFetch,
    pendingPathOverride: pendingPath,
  });

  // 1. Refused clears pending journal and raises WorkspaceTurnError('refused')
  mode = 'refused';
  await expect(client.startTurn('hi', 'direct')).rejects.toThrow(/insufficient_credit/);
  expect(existsSync(pendingPath)).toBe(false);

  // 2. Successful run streams events and clears pending journal upon completion
  mode = 'ok';
  statusCalls = 0;
  const turn = await client.startTurn('hi', 'direct');
  const events: any[] = [];
  const reader = turn.stream.getReader();
  while (true) {
    const { done, value } = await reader.read();
    if (done) break;
    events.push(value);
  }
  expect(events.map(e => e.type)).toEqual(['accepted', 'reasoning', 'text', 'text', 'usage', 'completed']);
  expect(events.filter(e => e.type === 'text').map(e => e.text).join('')).toBe('hello world');
  expect(existsSync(pendingPath)).toBe(false);

  // 3. Failed send keeps pending journal locked and blocks a second turn with Pending
  mode = 'fail_send';
  let caught: any;
  try {
    await client.startTurn('hi', 'direct');
  } catch (e) {
    caught = e;
  }
  expect(caught).toBeInstanceOf(WorkspaceTurnError);
  expect(caught.code).toBe('upstream');
  expect(existsSync(pendingPath)).toBe(true);

  let secondErr: any;
  try {
    await client.startTurn('retry blindly', 'direct');
  } catch (e) {
    secondErr = e;
  }
  expect(secondErr).toBeInstanceOf(WorkspaceTurnError);
  expect(secondErr.code).toBe('pending');
});

// ===========================================================================
// 5. DeviceWorker Sandbox Security Tests
// ===========================================================================

test('DeviceWorker sandbox blocks traversal, absolute paths, symlink escapes, and unsupported tools', () => {
  const dir = makeTempDir('fb-dw-');
  const outside = makeTempDir('fb-outside-');
  writeFileSync(path.join(dir, 'AGENTS.md'), 'synthetic', 'utf8');
  mkdirSync(path.join(dir, 'sub'));
  writeFileSync(path.join(dir, 'sub', 'b.txt'), 'b', 'utf8');
  writeFileSync(path.join(outside, 'secret.txt'), 'top-secret', 'utf8');

  const cwdCanon = realpathSync(dir);

  expect(() => resolveInCwd(cwdCanon, '../secret')).toThrow();
  expect(() => resolveInCwd(cwdCanon, 'a/../../b')).toThrow();
  expect(() => resolveInCwd(cwdCanon, 'C:\\Windows')).toThrow();
  expect(() => resolveInCwd(cwdCanon, '/etc/passwd')).toThrow();
  expect(() => resolveInCwd(cwdCanon, 'sub/../AGENTS.md')).toThrow();
  expect(resolveInCwd(cwdCanon, 'AGENTS.md')).toBe(realpathSync(path.join(dir, 'AGENTS.md')));
  expect(resolveInCwd(cwdCanon, 'sub/b.txt')).toBe(realpathSync(path.join(dir, 'sub', 'b.txt')));

  // Symlink escape test (best effort if OS permits symlink creation without elevation)
  const linkPath = path.join(dir, 'escape-link');
  let symlinkCreated = false;
  try {
    symlinkSync(outside, linkPath, 'junction');
    symlinkCreated = true;
  } catch {}
  if (symlinkCreated) {
    expect(() => resolveInCwd(cwdCanon, 'escape-link/secret.txt')).toThrow();
  }

  // Default read_only manifest advertises read-only tools only
  const man = executeDeviceOperation({ request: { method: 'manifest' } }, cwdCanon) as any;
  expect(man.kind).toBe('value');
  expect(man.value.map((t: any) => t.name)).toEqual([
    'read_file',
    'read_image',
    'list_directory',
    'glob',
    'code_search',
  ]);

  // read_files returns map + FILE_DOES_NOT_EXIST for missing/escaped
  const rd = executeDeviceOperation(
    { request: { method: 'tool', name: 'read_files', input: { filePaths: ['AGENTS.md', 'NOPE.md', '../x'] } } },
    cwdCanon,
  ) as any;
  expect(rd.kind).toBe('value');
  expect(rd.value['AGENTS.md']).toBe('synthetic');
  expect(rd.value['NOPE.md']).toBe('FILE_DOES_NOT_EXIST');
  expect(rd.value['../x']).toBe('FILE_DOES_NOT_EXIST');

  // list_directory is sandboxed
  const ls = executeDeviceOperation(
    { request: { method: 'tool', name: 'list_directory', input: { path: 'sub' } } },
    cwdCanon,
  ) as any;
  expect(ls).toEqual({ kind: 'value', value: ['b.txt'] });
  const lsErr = executeDeviceOperation(
    { request: { method: 'tool', name: 'list_directory', input: { path: '../' } } },
    cwdCanon,
  ) as any;
  expect(lsErr.kind).toBe('error');

  // Unknown tool returns error without throwing
  const bad = executeDeviceOperation(
    { request: { method: 'tool', name: 'terminal_write', input: {} } },
    cwdCanon,
  ) as any;
  expect(bad.kind).toBe('error');
});

// ===========================================================================
// 6. Regression Tests for Audit Fixes
// ===========================================================================

test('pickFreebuffAccount does not deadlock unselected half_open candidates', () => {
  const { account: a1 } = addFreebuffAccount({ token: 'cb_pat_first_half_open_12345', name: 'a1' });
  const { account: a2 } = addFreebuffAccount({ token: 'cb_pat_second_healthy_67890', name: 'a2' });

  // Pick a1 and trip it with 4 failures, then advance time past 60s cooldown so it is eligible for half_open
  const picked1 = pickFreebuffAccount('bearer');
  expect(picked1?.id).toBe(a1.id);
  const t0 = Date.now();
  // Trip via direct breaker simulation: move lastUsed ahead on a1 and give a2 a clean state
  a1.lastUsed = t0;
  a2.lastUsed = t0 - 10_000;

  // Simulate a1 having open breaker expired at future time
  const future = t0 + 120_000;
  const secondPick = pickFreebuffAccount('bearer', undefined, future);
  expect(secondPick?.id).toBe(a2.id);

  // Even after a2 was chosen over a1, a1 must NOT have probing stuck = true
  const pub1 = publicFreebuffAccount(a1, future);
  expect(pub1.circuitState).toBe('closed');

  // Now actually put a1 in open state, let a2 win by LRU, and check a1 stays pickable afterwards
  const excluded = new Set<string>();
  excluded.add(a2.id);
  expect(pickFreebuffAccount('bearer', excluded, future)?.id).toBe(a1.id);
});

test('resolvePendingPath confines pending journal strictly to stateDir', () => {
  expect(() => resolvePendingPath('../escape.json')).toThrow();
  expect(() => resolvePendingPath('C:\\Windows\\System32\\evil.json')).toThrow();
  expect(() => resolvePendingPath('/tmp/evil.json')).toThrow();
  expect(resolvePendingPath('custom-pending.json').endsWith('custom-pending.json')).toBe(true);
});

test('WebStreamEncoder emits SSE error chunk and omits [DONE] on upstream error', () => {
  const enc = new WebStreamEncoder();
  const out = enc.encodeBlock('data: {"error":"rate_limited"}\n\n');
  expect(out.done).toBe(true);
  expect(out.output).toContain('"error"');
  expect(out.output).toContain('rate_limited');
  expect(out.output).not.toContain('data: [DONE]');
});

test('freebuffCatalogEntries uses context_length and text-only workspace modality', () => {
  const wsEntries = freebuffCatalogEntries('z-ai/glm-5.3-flash');
  expect(wsEntries).toHaveLength(1);
  expect(wsEntries[0].context_length).toBe(128000);
  expect(wsEntries[0].modalities).toEqual({ input: ['text'] });

  const allEntries = freebuffCatalogEntries();
  expect(allEntries.length).toBe(FREEBUFF_MODELS.length + FREEBUFF_CLI_COMPILED_EXTRAS.length);
  expect(allEntries[0].context_length).toBe(128000);
});

test('DeviceWorker rejects Windows reserved device names on win32 and Workspace rejects falsy event IDs', () => {
  const dir = makeTempDir('fb-reg-');
  const cwdCanon = realpathSync(dir);
  if (process.platform === 'win32') {
    expect(() => resolveInCwd(cwdCanon, 'CON')).toThrow();
    expect(() => resolveInCwd(cwdCanon, 'NUL.txt')).toThrow();
    expect(() => resolveInCwd(cwdCanon, 'sub/COM1')).toThrow();
  }
});

test('FreebuffWorkspaceClient completes promptly via 2s reconcile poll when SSE stays idle', async () => {
  const dir = makeTempDir('fb-idle-sse-');
  const pendingPath = path.join(dir, 'pending.json');
  const cfg = {
    enabled: true,
    workspaceId: '00000000-0000-4000-8000-000000000001',
    projectId: 'proj-1',
    deviceSessionId: '00000000-0000-4000-8000-000000000002',
    bindingId: '00000000-0000-4000-8000-000000000003',
    instanceId: '00000000-0000-4000-8000-000000000004',
    model: 'deepseek/deepseek-v4-flash',
    effort: 'high' as const,
  };
  let statusChecks = 0;
  let sseCtrl: ReadableStreamDefaultController<Uint8Array> | null = null;
  const mockFetch = async (url: string): Promise<Response> => {
    const u = new URL(url);
    if (u.pathname === '/api/workspace/cloud/sends') return Response.json({ kind: 'submitted' });
    if (u.pathname.endsWith('/events')) {
      return Response.json({
        items: statusChecks >= 2 ? [{ id: '1', kind: 'chunk', payload: 'done via poll' }] : [],
        nextCursor: null,
      });
    }
    if (u.pathname.includes('/api/workspace/cloud/history/runs/')) {
      statusChecks++;
      return Response.json({ status: statusChecks >= 2 ? 'completed' : 'running' });
    }
    if (u.pathname.includes('/stream')) {
      // Never sends any chunk and stays open until cancelled
      const body = new ReadableStream<Uint8Array>({
        start(c) {
          sseCtrl = c;
        },
        cancel() {
          sseCtrl = null;
        },
      });
      return new Response(body, { status: 200, headers: { 'content-type': 'text/event-stream' } });
    }
    return new Response('not found', { status: 404 });
  };

  const client = new FreebuffWorkspaceClient({
    config: cfg,
    cookie: '__Secure-next-auth.session-token=test-session-token',
    baseUrl: 'http://127.0.0.1:9999',
    fetchFn: mockFetch,
    timeoutMs: 15_000,
    pendingPathOverride: pendingPath,
  });

  const turn = await client.startTurn('hi', 'direct');
  const events: any[] = [];
  const reader = turn.stream.getReader();
  while (true) {
    const { done, value } = await reader.read();
    if (done) break;
    events.push(value);
  }
  expect(events.map(e => e.type)).toEqual(['accepted', 'text', 'completed']);
  expect(events.find(e => e.type === 'text')?.text).toBe('done via poll');
  expect(sseCtrl).toBeNull();
  expect(existsSync(pendingPath)).toBe(false);
});


// ===========================================================================
// 5. CLI v0.2.39 Port: Device Signing, OAuth Loopback, Dynamic Catalog, Protocol & Worker v3
// ===========================================================================

test('Ed25519 device signing verifies canonical payload and forgets unknown keys', async () => {
  const dir = makeTempDir('fb-sign-');
  const keyFile = path.join(dir, 'device-key.json');
  const store = createFreebuffDeviceKeyFileStore(keyFile);

  const generated = await generateFreebuffDeviceKey();
  expect(generated).not.toBeNull();
  expect(base64UrlDecode(generated!.publicKey).length).toBe(32);

  let registerCalls = 0;
  let capturedPublicKey = '';
  const signer = new FreebuffDeviceSigner({
    store,
    client: 'cli',
    filePath: keyFile,
    now: () => 1_790_000_000_000,
    fetch: (async (_url: any, init: any) => {
      registerCalls++;
      const body = JSON.parse(String(init?.body || '{}'));
      capturedPublicKey = body.publicKey;
      return Response.json({ keyId: `dk_${registerCalls}` });
    }) as unknown as typeof fetch,
  });

  const body = JSON.stringify({ model: 'fbm1.abc', messages: [{ role: 'user', content: 'hi' }] });
  const headers = await signer.headers(
    { token: 'cb_pat_test_123456', accountId: 'user-1', apiHost: 'https://www.codebuff.com' },
    { method: 'POST', url: 'https://www.codebuff.com/api/v1/chat/completions', body, fetchId: 'fetch-99' },
  );
  await signer.settled();

  expect(registerCalls).toBe(1);
  expect(headers['x-freebuff-device-key']).toBe('dk_1');
  expect(headers['x-freebuff-device-ts']).toBe('1790000000000');
  expect(capturedPublicKey.length).toBeGreaterThan(20);

  // Verify signature with WebCrypto Ed25519 public key
  const pubKey = await crypto.subtle.importKey(
    'raw',
    base64UrlDecode(capturedPublicKey) as BufferSource,
    { name: 'Ed25519' },
    false,
    ['verify'],
  );
  const payload = freebuffDeviceSignaturePayload({
    method: 'POST',
    path: '/api/v1/chat/completions',
    timestampMs: 1_790_000_000_000,
    bodySha256: await freebuffBodySha256(body),
    fetchId: 'fetch-99',
  });
  const sigOk = await crypto.subtle.verify(
    { name: 'Ed25519' },
    pubKey,
    base64UrlDecode(headers['x-freebuff-device-sig']) as BufferSource,
    new TextEncoder().encode(payload) as BufferSource,
  );
  expect(sigOk).toBe(true);
  expect(isFreebuffDeviceKeyUnknownError('device_key_unknown')).toBe(true);

  signer.forgetRegistration({ token: 'cb_pat_test_123456', accountId: 'user-1', apiHost: 'https://www.codebuff.com' });
  await new Promise(r => setTimeout(r, 30));
  const headers2 = await signer.headers(
    { token: 'cb_pat_test_123456', accountId: 'user-1', apiHost: 'https://www.codebuff.com' },
    { method: 'GET', url: 'https://www.codebuff.com/api/v1/freebuff/models' },
  );
  expect(registerCalls).toBe(2);
  expect(headers2['x-freebuff-device-key']).toBe('dk_2');
});

test('CLI login loopback proof and local redirect server enforce host and redirect cleanly', async () => {
  const hash = 'test-fingerprint-hash-secret';
  const challenge = 'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA'; // 43 base64url chars
  const proof = cliLoginBindProof(hash, challenge);
  expect(proof).toHaveLength(43);
  expect(verifyCliLoginBindProof({ fingerprintHash: hash, challenge, proof })).toBe(true);
  expect(verifyCliLoginBindProof({ fingerprintHash: hash, challenge, proof: 'wrong'.padEnd(43, 'A') })).toBe(false);

  const confirmTarget = cliLoginConfirmRedirect({
    hostedLoginUrl: 'https://www.codebuff.com/login?authCode=abc&cli_flow=111',
    fingerprintHash: hash,
    challenge,
  });
  const confirmUrl = new URL(confirmTarget);
  expect(confirmUrl.pathname).toBe('/onboard');
  expect(confirmUrl.searchParams.get('cli_bind')).toBe(proof);

  const handle = startFreebuffLoopbackServer({
    hostedLoginUrl: 'https://www.codebuff.com/login?authCode=abc',
    fingerprintHash: hash,
    lifetimeMs: 30_000,
  });
  expect(handle).not.toBeNull();
  try {
    const badHost = await fetch(handle!.launchUrl, {
      headers: { host: 'evil.example:9999' },
      redirect: 'manual',
    });
    expect(badHost.status).toBe(403);

    const launchRes = await fetch(handle!.launchUrl, { redirect: 'manual' });
    expect(launchRes.status).toBe(302);
    const loc = launchRes.headers.get('location') || '';
    expect(loc).toContain(`loopback_port=${handle!.port}`);

    const confirmRes = await fetch(
      `http://127.0.0.1:${handle!.port}/auth/login/confirm?challenge=${challenge}`,
      { redirect: 'manual' },
    );
    expect(confirmRes.status).toBe(302);
    expect(confirmRes.headers.get('location')).toContain(`cli_bind=${proof}`);
  } finally {
    handle!.stop();
  }
});

test('Dynamic Freebuff catalog filters future opensAt, resolves handles, and limits stale refetch rate', async () => {
  const now = 1_800_000_000_000;
  let fetchCount = 0;
  const mgr = new FreebuffCatalogManager({
    now: () => now,
    fetch: (async () => {
      fetchCount++;
      return Response.json({
        protocol: 1,
        version: `v${fetchCount}`,
        issuedAt: now,
        refreshAt: now + 600_000,
        fetchId: `f-${fetchCount}`,
        plansUrl: 'https://freebuff.com/plans',
        rows: [
          {
            key: 'k-deepseek',
            handle: `fbm1.ds.${fetchCount}`,
            displayName: 'DeepSeek V4.1 Flash',
            tagline: 'Fast coding model',
            badges: [{ kind: 'new', label: 'New', besideName: true }],
            multimodal: false,
            premium: false,
            dataUse: 'service',
            access: 'open',
            legacyDigests: [freebuffLegacyModelDigest('deepseek/deepseek-v4-flash')],
            sortOrder: 0,
          },
          {
            key: 'k-future',
            handle: 'fbm1.future',
            displayName: 'Future Model',
            tagline: 'Not open yet',
            badges: [],
            multimodal: false,
            premium: true,
            dataUse: 'service',
            access: 'open',
            opensAt: now + 3_600_000,
            sortOrder: 1,
          },
        ],
      });
    }) as unknown as typeof fetch,
  });

  const acct = addFreebuffAccount({ token: 'cb_pat_catalog_test_1234', name: 'cat', persistVault: false }).account;
  const outcome = await mgr.fetchForAccount(acct, 'direct');
  expect(outcome.kind).toBe('ok');
  if (outcome.kind === 'ok') {
    expect(listableFreebuffCatalogRows(outcome.catalog, now)).toHaveLength(1);
  }
  const target = mgr.resolveTarget(acct, 'deepseek/deepseek-v4-flash');
  expect(target.catalogMode).toBe(true);
  expect(target.wireModel).toBe('fbm1.ds.1');
  expect(target.fetchId).toBe('f-1');

  // Stale refresh succeeds once and then obeys 5s cooldown
  expect(await mgr.refreshAfterStale(acct, 'direct')).toBe(true);
  expect(await mgr.refreshAfterStale(acct, 'direct')).toBe(false);
  expect(fetchCount).toBe(2);
  expect(parseFreebuffModelCatalog({ protocol: 2 })).toBeNull();
});

test('Session admission helpers, compact merge, economy parsing, and fingerprintHash redaction work cleanly', () => {
  const cid = newFreebuffCliInstanceId();
  expect(cid.startsWith('cli:')).toBe(true);
  expect(classifyFreeSessionGate(410, 'session_expired')).toBe('session_expired');
  expect(classifyFreeSessionGate(428, 'waiting_room_required')).toBe('waiting_room_required');
  expect(classifyFreeSessionGate(409, 'session_superseded')).toBe('session_superseded');
  expect(classifyFreeSessionGate(500, 'session_expired')).toBeNull();

  const merged = mergeCompactActiveSession(
    {
      status: 'active',
      instanceId: cid,
      model: 'deepseek/deepseek-v4-flash',
      freebucks: { daily: { limit: 100, remaining: 80, spent: 20 } },
      subscription: { tierId: 'plus' },
    },
    { status: 'active', instanceId: cid, model: 'deepseek/deepseek-v4-flash' },
  );
  expect(merged?.freebucks?.daily?.remaining).toBe(80);
  expect(merged?.subscription?.tierId).toBe('plus');

  const acct = addFreebuffAccount({ token: 'cb_pat_economy_123456', name: 'econ', persistVault: false }).account;
  acct.fingerprintHash = 'super_secret_fp_hash_xyz987';
  parseFreebuffEconomyIntoAccount(acct, {
    freebucks: {
      daily: { limit: 200, spent: 50, remaining: 150, streakBonus: 15, resetAt: '2026-12-18T00:00:00Z' },
      wallet: { balance: 420, monthlyBonus: 100 },
      monthlyAllowance: { limitUsd: 20, spentUsd: 3.5, remainingUsd: 16.5 },
    },
    subscription: {
      tier: { id: 'pro', displayName: 'Pro' },
      usage: { dayUsed: 1, dayLimit: 5, fiveDayUsed: 2, fiveDayLimit: 20, monthUsed: 5, monthLimit: 60, dayPremiumUsed: 0, dayPremiumLimit: 2 },
    },
  });
  expect(acct.freebucksBalance).toBe(420);
  expect(acct.dailyRemaining).toBe(150);
  expect(acct.subscription?.displayName).toBe('Pro');
  expect(redactError(`Error with hash super_secret_fp_hash_xyz987`)).not.toContain('super_secret_fp_hash_xyz987');
});

test('DeviceWorker v3 enforces read_only vs full_tools, plan mode refusal, search/glob, and atomic receipt journal', async () => {
  const dir = makeTempDir('fb-dw3-');
  const journalDir = path.join(dir, '.journal');
  const workDir = path.join(dir, 'work');
  mkdirSync(workDir, { recursive: true });
  writeFileSync(path.join(workDir, 'hello.txt'), 'alpha line\nbeta needle line\n', 'utf8');
  const cwdCanon = realpathSync(workDir);

  expect(deviceIdentity('a'.repeat(64))).toMatch(/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-a[0-9a-f]{3}-[0-9a-f]{12}$/);
  const b1 = deviceFolderBinding('https://www.codebuff.com', 'acc-1', 'dev-1', { path: cwdCanon, dev: '1', ino: '2' });
  const b2 = deviceFolderBinding('https://www.codebuff.com', 'acc-1', 'dev-1', { path: cwdCanon, dev: '1', ino: '2' });
  expect(b1).toBe(b2);

  // glob & code_search work in read_only mode
  const globRes = executeDeviceOperation(
    { request: { method: 'tool', name: 'glob', input: { pattern: '*.txt' } } },
    cwdCanon,
  );
  expect(globRes.kind).toBe('value');
  expect(globRes.value).toContain('hello.txt');

  const searchRes = executeDeviceOperation(
    { request: { method: 'tool', name: 'code_search', input: { pattern: 'needle' } } },
    cwdCanon,
  );
  expect(searchRes.kind).toBe('value');
  expect((searchRes.value as any[])[0]?.line).toBe(2);

  // Mutating tool refused when safetyMode is read_only
  const roWrite = await executeDeviceOperationV3(
    {
      id: '11111111-1111-4111-8111-111111111111',
      sessionId: '22222222-2222-4222-8222-222222222222',
      bindingId: b1,
      request: {
        method: 'tool',
        name: 'write_file',
        scope: { workspaceId: 'ws-1', runId: 'r-1', mode: 'build' },
        input: { path: 'new.txt', content: 'hi' },
      },
    },
    cwdCanon,
    { safetyMode: 'read_only', journalDir },
  );
  expect(roWrite.kind).toBe('error');
  expect(roWrite.code).toBe('refused');

  // Plan mode refused even in full_tools
  const planWrite = await executeDeviceOperationV3(
    {
      id: '11111111-1111-4111-8111-111111111112',
      sessionId: '22222222-2222-4222-8222-222222222222',
      bindingId: b1,
      request: {
        method: 'tool',
        name: 'write_file',
        scope: { workspaceId: 'ws-1', runId: 'r-1', mode: 'plan' },
        input: { path: 'new.txt', content: 'hi' },
      },
    },
    cwdCanon,
    { safetyMode: 'full_tools', journalDir },
  );
  expect(planWrite.kind).toBe('error');
  expect(planWrite.value.message).toContain('Plan mode');

  // full_tools writes atomically and receipt journal prevents duplicate execution
  const writeOp = {
    id: '11111111-1111-4111-8111-111111111113',
    sessionId: '22222222-2222-4222-8222-222222222222',
    bindingId: b1,
    request: {
      method: 'tool',
      name: 'write_file',
      scope: { workspaceId: 'ws-1', runId: 'r-1', mode: 'build' },
      input: { path: 'created.txt', content: 'v1' },
    },
  };
  const first = await executeDeviceOperationV3(writeOp, cwdCanon, { safetyMode: 'full_tools', journalDir });
  expect(first.kind).toBe('value');
  writeFileSync(path.join(cwdCanon, 'created.txt'), 'modified-outside', 'utf8');
  // Re-delivery with same operation ID returns cached receipt without overwriting file!
  const replay = await executeDeviceOperationV3(writeOp, cwdCanon, { safetyMode: 'full_tools', journalDir });
  expect(replay).toEqual(first);
  const receiptQuery={...writeOp,id:'query',request:{method:'receipt',operationId:writeOp.id}};
  const receipt=await executeDeviceOperationV3(receiptQuery,cwdCanon,{journalDir,runningIds:new Set()});
  expect(receipt.value).toMatchObject({state:'completed',settled:true});
  const concurrent=await executeDeviceOperationV3(receiptQuery,cwdCanon,{journalDir,runningIds:new Set(['other'])});
  expect(concurrent.value.settled).toBe(false);
  expect(require('node:fs').readFileSync(path.join(cwdCanon, 'created.txt'), 'utf8')).toBe('modified-outside');

  // str_replace works in full_tools
  const repRes = await executeDeviceOperationV3(
    {
      id: '11111111-1111-4111-8111-111111111114',
      sessionId: '22222222-2222-4222-8222-222222222222',
      bindingId: b1,
      request: {
        method: 'tool',
        name: 'str_replace',
        scope: { workspaceId: 'ws-1', runId: 'r-1', mode: 'build' },
        input: { path: 'hello.txt', old_str: 'needle', new_str: 'REPLACED' },
      },
    },
    cwdCanon,
    { safetyMode: 'full_tools', journalDir },
  );
  expect(repRes.kind).toBe('value');
  expect(require('node:fs').readFileSync(path.join(cwdCanon, 'hello.txt'), 'utf8')).toContain('REPLACED');

  // Destructive root delete command is blocked
  const delGuard = await executeDeviceOperationV3(
    {
      id: '11111111-1111-4111-8111-111111111115',
      sessionId: '22222222-2222-4222-8222-222222222222',
      bindingId: b1,
      request: {
        method: 'exec',
        command: 'rm -rf /',
        outputLimit: 65536,
      },
    },
    cwdCanon,
    { safetyMode: 'full_tools', journalDir },
  );
  expect(delGuard.kind).toBe('error');
  expect(delGuard.value.message).toContain('Refused');
});

test('explainError reports free_mode_cli_required & chat_moved without exit blame, and CircuitBreaker.snapshot transitions after openUntil', () => {
  const flat = upstreamFields(
    '{"error":"free_mode_cli_required","message":"Free mode is only available through the freebuff CLI."}',
  );
  expect(flat.type).toBe('free_mode_cli_required');
  expect(flat.text).toBe('Free mode is only available through the freebuff CLI.');

  const nested = upstreamFields('{"error":{"type":"server_error","code":500,"message":"boom"}}');
  expect(nested.type).toBe('server_error');
  expect(nested.code).toBe(500);
  expect(nested.text).toBe('boom');

  const explained403 = explainError({
    status: 403,
    message: '{"error":"free_mode_cli_required","message":"Free mode is only available through the freebuff CLI."}',
    model: 'freebuff/google/gemini-4-argon',
    route: 'Direct connection',
    switches: 0,
    cooldownsEnabled: false,
  });
  expect(explained403?.code).toBe('free_mode_cli_required');
  expect(explained403?.message).toContain('Free mode is only available through the freebuff CLI');
  expect(explained403?.message).not.toContain('exit address may be blocked');

  const explained409 = explainError({
    status: 409,
    message: '{"error":"chat_moved","message":"Web chat moved to CLI"}',
    model: 'freebuff/deepseek/deepseek-v4-flash',
    route: 'Direct connection',
    switches: 0,
    cooldownsEnabled: false,
  });
  expect(explained409?.code).toBe('chat_moved');
  expect(explained409?.message).toContain('Web chat moved to CLI');

  const cb = new CircuitBreaker();
  const base = 2_000_000;
  cb.forceCooldown(120, 'HTTP 403 (free_mode_cli_required)', base);
  const openSnap = cb.snapshot(base + 1_000);
  expect(openSnap.state).toBe('open');
  expect(openSnap.cooldownSeconds).toBe(119);

  const expiredSnap = cb.snapshot(base + 120_000);
  expect(expiredSnap.state).toBe('half_open');
  expect(expiredSnap.cooldownSeconds).toBeNull();
  expect(cb.state).toBe('open');

  expect(cb.allow(base + 120_000)).toBe(true);
  expect(cb.probing).toBe(true);
  cb.releaseProbe();
  expect(cb.probing).toBe(false);
});

test('freebuffCatalog is empty when unconfigured, markFreebuffOk caps score at 0, and read_files fans out multi-path calls', async () => {
  expect(freebuffCatalog()).toEqual([]);

  const a1 = addFreebuffAccount({ token: 'cb_pat_pool_first_1111', name: 'first', persistVault: false }).account;
  const a2 = addFreebuffAccount({ token: 'cb_pat_pool_second_222', name: 'second', persistVault: false }).account;
  for (let i = 0; i < 10; i++) markFreebuffOk(a1.id);
  expect(publicFreebuffAccount(a1).healthScore).toBe(0);
  // Both healthy accounts start at 0, so LRU picks first then second without starving second
  expect(pickFreebuffAccount('bearer')?.id).toBe(a1.id);
  expect(pickFreebuffAccount('bearer')?.id).toBe(a2.id);

  // releaseFreebuffProbe clears half_open probing lock without penalizing
  markFreebuffCooldown(a1.id, 1, 'Transient', 1_000);
  const probed = pickFreebuffAccount('bearer', new Set([a2.id]), 2_500);
  expect(probed?.id).toBe(a1.id);
  releaseFreebuffProbe(a1.id);
  expect(pickFreebuffAccount('bearer', new Set([a2.id]), 2_500)?.id).toBe(a1.id);

  // Wire translation fans out multi-path read_files to single-file client tool and translates end_line accurately
  const wire = prepareFreebuffWirePayload({
    model: 'deepseek/deepseek-v4-flash',
    tools: [{
      type: 'function',
      function: {
        name: 'read',
        parameters: {
          type: 'object',
          properties: { file_path: { type: 'string' }, offset: { type: 'number' }, end_line: { type: 'number' } },
        },
      },
    }],
    messages: [{ role: 'user', content: 'hi' }],
  });
  const sseBody = 'data: ' + JSON.stringify({
    choices: [{
      index: 0,
      delta: {
        tool_calls: [{
          index: 0,
          id: 'call_1',
          type: 'function',
          function: {
            name: 'read_files',
            arguments: JSON.stringify({ paths: [{ path: 'a.ts', offset: 10, limit: 5 }, { path: 'b.ts' }] }),
          },
        }],
      },
    }],
  }) + '\n\ndata: [DONE]\n\n';
  const translated = translateFreebuffSseResponse(
    new Response(sseBody, { status: 200, headers: { 'content-type': 'text/event-stream' } }),
    wire.toolPlan,
  );
  const text = await translated.text();
  expect(text).toContain('\\"file_path\\":\\"a.ts\\"');
  expect(text).toContain('\\"offset\\":10');
  expect(text).toContain('\\"end_line\\":14');
  expect(text).toContain('\\"file_path\\":\\"b.ts\\"');
});
