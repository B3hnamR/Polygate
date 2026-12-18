import * as poolApi from '../backend/providers/deepai/pool';
import {spyOn} from 'bun:test';
import { afterAll, beforeAll, expect, test } from 'bun:test';
import { settings, DEEPAI_ID } from '../backend/state';
import { enrollDeepaiAccount } from '../backend/providers/deepai/auth';
import {
  acquireAccountSlot,
  deepaiAccounts,
  hasQuota,
  pickDeepaiAccount,
  releaseAccountSlot,
  resetDeepaiRuntime,
} from '../backend/providers/deepai/pool';
import { __resetDeepaiShapeMemory, deepaiChat } from '../backend/providers/deepai/provider';
import {
  ShapeMemory,
  chatBodyFallback,
  compactChatBody,
  ensureSystemMessage,
  responsesToChatSse,
  sanitizeChatToolPairs,
} from '../backend/providers/deepai/shape';
import { GatewayError } from '../backend/queue';
import type { Model, Provider } from '../backend/types';

let mockUpstream: ReturnType<typeof Bun.serve>;
let upstreamOrigin = '';
const hits: { path: string; apiKey: string; body: any; headers: Record<string, string> }[] = [];
let mockHandler: (req: Request, url: URL, body: any) => Response | Promise<Response> = () =>
  new Response('data: {"choices":[{"index":0,"delta":{"content":"ok"},"finish_reason":"stop"}]}\n\ndata: [DONE]\n\n', {
    headers: { 'content-type': 'text/event-stream' },
  });

const saved = {
  providers: settings.providers,
  routes: settings.routes,
  deepai: settings.deepai,
  routeId: settings.routeId,
};

let relayServer: ReturnType<typeof Bun.serve>;

beforeAll(() => {
  relayServer = Bun.serve({
    port: 0,
    async fetch(req) {
      const target = req.headers.get('x-relay-target') || '';
      const p = req.headers.get('x-relay-path') || '/';
      const body = req.method === 'GET' ? undefined : await req.text();
      return fetch(target + p, { method: req.method, headers: req.headers, body, redirect: 'manual' });
    },
  });

  mockUpstream = Bun.serve({
    port: 0,
    async fetch(req) {
      const url = new URL(req.url);
      let body: any = undefined;
      if (req.method !== 'GET') {
        const raw = await req.text();
        try { body = JSON.parse(raw); } catch { body = raw; }
      }
      hits.push({
        path: url.pathname,
        apiKey: req.headers.get('api-key') || '',
        body,
        headers: Object.fromEntries(req.headers.entries()),
      });
      return mockHandler(req, url, body);
    },
  });
  upstreamOrigin = `http://127.0.0.1:${mockUpstream.port}`;
});

afterAll(() => {
  resetDeepaiRuntime();
  __resetDeepaiShapeMemory();
  Object.assign(settings, saved);
  mockUpstream?.stop(true);
  relayServer?.stop(true);
});

const makeProvider = (routes?: any): Provider => ({
  id: DEEPAI_ID,
  name: 'DeepAI Code',
  kind: 'deepai',
  enabled: true,
  baseUrl: upstreamOrigin,
  apiKey: '',
  models: [],
  routeId: '',
  ...(routes ? { routes } : {}),
});

const makeModel = (id = 'glm-5.3-flash'): Model => ({
  id: `deepai/${id}`,
  upstreamId: id,
  providerId: DEEPAI_ID,
  name: id,
  context: 320000,
  output: 131072,
  reasoning: true,
  tools: true,
  state: 'available',
  latency: 0,
  score: 70,
  priority: 100,
  failCount: 0,
  cooldownUntil: 0,
  checkedAt: 0,
  error: '',
});

function resetPool(maxRetries = 4) {
  hits.length = 0;
  resetDeepaiRuntime();
  __resetDeepaiShapeMemory();
  settings.routes = [
    { id: 'direct', name: 'Direct', kind: 'direct', url: '', enabled: true, models: [] },
    { id: 'r1', name: 'Relay 1', kind: 'relay', url: `http://127.0.0.1:${relayServer.port}`, enabled: true, models: [] },
    { id: 'r2', name: 'Relay 2', kind: 'relay', url: `http://127.0.0.1:${relayServer.port}`, enabled: true, models: [] },
  ];
  settings.routeId = 'direct';
  settings.failover = true;
  settings.providers = [makeProvider()];
  settings.deepai = { accounts: [], origin: upstreamOrigin, maxRetries, checkInBudgetMs: 1000 };
}

test('Scheduler prefers positive/unknown quota over zero/negative and respects requireQuota', () => {
  resetPool();
  const now = Date.now();
  const aZero = enrollDeepaiAccount({ apiKey: 'dak_zero', name: 'zero', source: 'manual' }).account;
  aZero.theos = { enabled: true, balance: '0', checkedAt: now - 60_000 };

  const aNeg = enrollDeepaiAccount({ apiKey: 'dak_neg', name: 'neg', source: 'manual' }).account;
  aNeg.theos = { enabled: true, balance: '-5.0', refreshAt: new Date(now + 3600_000).toISOString(), checkedAt: now - 3600_000 };

  const aPos = enrollDeepaiAccount({ apiKey: 'dak_pos', name: 'pos', source: 'manual' }).account;
  aPos.theos = { enabled: true, balance: '25', checkedAt: now };

  expect(hasQuota(aZero, now)).toBe(false);
  expect(hasQuota(aNeg, now)).toBe(false);
  expect(hasQuota(aPos, now)).toBe(true);
  // Zero quota stale (> 15m) re-enters round 1
  expect(hasQuota({ ...aZero, theos: { enabled: true, balance: '0', checkedAt: now - 20 * 60_000 } }, now)).toBe(true);
  // Negative balance stays blocked until refreshAt passes
  expect(hasQuota({ ...aNeg, theos: { enabled: true, balance: '-5.0', refreshAt: new Date(now - 1000).toISOString(), checkedAt: now - 3600_000 } }, now)).toBe(true);

  const pickedPaid = pickDeepaiAccount({ requireQuota: true, now });
  expect(pickedPaid.account?.id).toBe(aPos.id);

  // Exclude positive -> paid model returns none, free model falls back to zero/neg
  const paidNone = pickDeepaiAccount({ exclude: new Set([aPos.id]), requireQuota: true, now });
  expect(paidNone.hasEligible).toBe(false);
  expect(paidNone.account).toBeUndefined();

  const freeFallback = pickDeepaiAccount({ exclude: new Set([aPos.id]), requireQuota: false, now });
  expect(freeFallback.hasEligible).toBe(true);
  expect(freeFallback.account).toBeTruthy();
});

test('Same-account 5xx retry preserves prefix cache before rotating, while theos_exhausted retires account', async () => {
  resetPool(5);
  const p = makeProvider();
  const a1 = enrollDeepaiAccount({ apiKey: 'dak_a1', name: 'a1', source: 'manual' }).account;
  const a2 = enrollDeepaiAccount({ apiKey: 'dak_a2', name: 'a2', source: 'manual' }).account;
  a1.checkInNonce = '1'.repeat(32);
  a2.checkInNonce = '2'.repeat(32);

  let step = 0;
  mockHandler = (_req, url) => {
    if (url.pathname === '/deepai_code/theos') return Response.json({ enabled: true, balance: '10' });
    step++;
    if (step === 1) return new Response('bad gateway', { status: 502 });
    return new Response('data: {"choices":[{"index":0,"delta":{"content":"cached-hit"},"finish_reason":"stop"}]}\n\ndata: [DONE]\n\n', {
      headers: { 'content-type': 'text/event-stream' },
    });
  };

  const res = await deepaiChat(
    p,
    makeModel(),
    { messages: [{ role: 'user', content: 'hi' }], stream: true },
    new AbortController().signal,
    'direct',
    'sess-cache',
  );
  expect(res.ok).toBe(true);
  await res.text();
  // Both chat hits went to a1 (same-account 5xx retry!)
  const chatHits = hits.filter(h => h.path === '/deepai_code/chat/completions');
  expect(chatHits.length).toBe(2);
  expect(chatHits[0].apiKey).toBe('dak_a1');
  expect(chatHits[1].apiKey).toBe('dak_a1');

  // Now simulate sticky a1 getting 403 theos_exhausted -> switches to a2 and marks quotaUntil
  hits.length = 0;
  mockHandler = (req, url) => {
    if (url.pathname === '/deepai_code/theos') return Response.json({ enabled: true, balance: '10' });
    if (req.headers.get('api-key') === 'dak_a1') {
      return new Response(
        JSON.stringify({ error: { code: 'theos_exhausted', message: 'Exhausted', refresh_at: new Date(Date.now() + 3600_000).toISOString() } }),
        { status: 403, headers: { 'content-type': 'application/json' } },
      );
    }
    return new Response('data: {"choices":[{"index":0,"delta":{"content":"from-a2"},"finish_reason":"stop"}]}\n\ndata: [DONE]\n\n', {
      headers: { 'content-type': 'text/event-stream' },
    });
  };
  const res2 = await deepaiChat(
    p,
    makeModel(),
    { messages: [{ role: 'user', content: 'hi' }], stream: true },
    new AbortController().signal,
    'direct',
    'sess-cache',
  );
  expect(res2.ok).toBe(true);
  const body2 = await res2.text();
  expect(body2).toContain('from-a2');
  expect(a1.quotaUntil!).toBeGreaterThan(Date.now());
  expect(a2.status).toBe('ok');
});

test('HTML WAF rotates Polygate route without blaming account, and 3xx normalizes to 401', async () => {
  const p = makeProvider({ ids: ['r1', 'r2'], spread: false });
  resetPool(4);
  settings.providers = [p];
  const a1 = enrollDeepaiAccount({ apiKey: 'dak_waf', name: 'waf', source: 'manual' }).account;
  a1.checkInNonce = '3'.repeat(32);

  let reqNo = 0;
  mockHandler = (_req, url) => {
    if (url.pathname === '/deepai_code/theos') return Response.json({ enabled: true, balance: '10' });
    reqNo++;
    if (reqNo === 1) {
      return new Response('<!doctype html><html><title>403 Forbidden</title></html>', {
        status: 403,
        headers: { 'content-type': 'text/html' },
      });
    }
    return new Response('data: {"choices":[{"index":0,"delta":{"content":"route2-ok"},"finish_reason":"stop"}]}\n\ndata: [DONE]\n\n', {
      headers: { 'content-type': 'text/event-stream' },
    });
  };

  const res = await deepaiChat(
    p,
    makeModel(),
    { messages: [{ role: 'user', content: 'hi' }], stream: true },
    new AbortController().signal,
    'r1',
    'sess-waf',
  );
  expect(res.ok).toBe(true);
  await res.text();
  expect(a1.status).toBe('ok');
  expect(a1.failures).toBe(0);

  // HTTP 3xx normalizes to 401 auth_required and is never followed
  mockHandler = (_req, url) => {
    if (url.pathname === '/deepai_code/theos') return Response.json({ enabled: true, balance: '10' });
    return new Response('', { status: 302, headers: { location: 'https://evil.example/login' } });
  };
  const r3xx = await deepaiChat(
    p,
    makeModel(),
    { messages: [{ role: 'user', content: 'hi' }], stream: true },
    new AbortController().signal,
    'r1',
    'sess-3xx',
  );
  expect(r3xx.status).toBe(401);
  const parsed3xx = (await r3xx.json()) as any;
  expect(parsed3xx.error.code).toBe('auth_required');
});

test('Context compaction preserves system + first user + newest turns and sanitizes orphaned tool pairs', () => {
  const msgs = [
    { role: 'system', content: 'sys prompt' },
    { role: 'user', content: 'initial goal' },
    { role: 'assistant', content: null, tool_calls: [{ id: 'tc1', type: 'function', function: { name: 'read', arguments: '{}' } }] },
    { role: 'tool', tool_call_id: 'tc1', content: 'x'.repeat(2500) },
    { role: 'assistant', content: 'middle summary ' + 'y'.repeat(2500) },
    { role: 'user', content: 'latest question' },
  ];
  const fit = compactChatBody({ model: 'gpt', messages: msgs, stream: true }, 1600);
  expect(fit.changed).toBe(true);
  expect(fit.bytes).toBeLessThanOrEqual(1600);
  expect(fit.payload.messages[0].role).toBe('system');
  expect(fit.payload.messages[1].content).toBe('initial goal');
  expect(fit.payload.messages[fit.payload.messages.length - 1].content).toBe('latest question');

  // Orphaned tool result without preceding assistant tool_calls is dropped
  const cleaned = sanitizeChatToolPairs([
    { role: 'user', content: 'trimmed' },
    { role: 'tool', tool_call_id: 'orphan', content: 'stale output' },
    { role: 'assistant', content: null, tool_calls: [{ id: 'kept', type: 'function', function: { name: 'f', arguments: '{}' } }] },
    { role: 'tool', tool_call_id: 'kept', content: 'ok' },
  ]);
  expect(cleaned.some(m => m.tool_call_id === 'orphan')).toBe(false);
  expect(cleaned.some(m => m.tool_call_id === 'kept')).toBe(true);

  // Body cap reject mode throws 400 invalid_request_error
  resetPool(1);
  settings.deepai!.contextBodyBytes = 100;
  settings.deepai!.bodyCapMode = 'reject';
  enrollDeepaiAccount({ apiKey: 'dak_cap', name: 'cap', source: 'manual' });
  expect(
    deepaiChat(makeProvider(), makeModel(), { messages: [{ role: 'user', content: 'z'.repeat(500) }], stream: true }, new AbortController().signal, 'direct', 's'),
  ).rejects.toMatchObject({ status: 400 });
});

test('Desktop-shape 400 fallback adds system prompt, remembers caller, and 409 session_busy rotates cleanly', async () => {
  resetPool(3);
  const a1 = enrollDeepaiAccount({ apiKey: 'dak_s1', name: 's1', source: 'manual' }).account;
  const a2 = enrollDeepaiAccount({ apiKey: 'dak_s2', name: 's2', source: 'manual' }).account;
  a1.checkInNonce = '4'.repeat(32);
  a2.checkInNonce = '5'.repeat(32);

  mockHandler = (_req, url, body) => {
    if (url.pathname === '/deepai_code/theos') return Response.json({ enabled: true, balance: '10' });
    const hasSys = Array.isArray(body?.messages) && body.messages.some((m: any) => m.role === 'system');
    if (!hasSys || body?.extra_unknown_field) {
      return new Response(
        JSON.stringify({ error: { code: 'invalid_request_error', message: 'This request cannot be accepted.' } }),
        { status: 400, headers: { 'content-type': 'application/json' } },
      );
    }
    return new Response('data: {"choices":[{"index":0,"delta":{"content":"shaped"},"finish_reason":"stop"}]}\n\ndata: [DONE]\n\n', {
      headers: { 'content-type': 'text/event-stream' },
    });
  };

  const res = await deepaiChat(
    makeProvider(),
    makeModel(),
    { messages: [{ role: 'user', content: 'hello' }], extra_unknown_field: 123, stream: true },
    new AbortController().signal,
    'direct',
    'sess-shape',
  );
  expect(res.ok).toBe(true);
  expect(await res.text()).toContain('shaped');

  const chatCalls = hits.filter(h => h.path === '/deepai_code/chat/completions');
  expect(chatCalls.length).toBe(2);
  expect(chatCalls[1].body.extra_unknown_field).toBeUndefined();
  expect(chatCalls[1].body.messages[0].role).toBe('system');

  // Check ShapeMemory + EnsureSystemMessage unit helpers
  const mem = new ShapeMemory();
  mem.mark('key-abc');
  expect(mem.needed('key-abc')).toBe(true);
  const ensured = ensureSystemMessage({ messages: [{ role: 'user', content: 'hi' }] });
  expect(ensured.inserted).toBe(true);
  expect(ensured.payload.messages[0].role).toBe('system');
  const fb = chatBodyFallback({ model: 'm', messages: [{ role: 'user', content: 'hi' }], junk: true });
  expect(fb?.junk).toBeUndefined();

  // Check slot tracking
  expect(acquireAccountSlot(a1.id)).toBe(true);
  expect(deepaiAccounts().length).toBe(2);
  releaseAccountSlot(a1.id);
});

test('deepaiChat propagates accounting GatewayError, fails over across accounts on repeated 502, and returns error Response when exhausted', async () => {
  const p = makeProvider();
  resetPool(2);
  const a1 = enrollDeepaiAccount({ apiKey: 'dak_f1', name: 'f1', source: 'manual' }).account;
  const a2 = enrollDeepaiAccount({ apiKey: 'dak_f2', name: 'f2', source: 'manual' }).account;
  a1.checkInNonce = '6'.repeat(32);
  a2.checkInNonce = '7'.repeat(32);

  // 1) GatewayError thrown by accounting.before must propagate intact without penalizing account failures
  await expect(
    deepaiChat(p, makeModel(), { messages: [{ role: 'user', content: 'hi' }], stream: true }, new AbortController().signal, 'direct', 'sess-acct-err', {
      before: () => { throw new GatewayError('Budget reached', 429, 'rate_limited'); },
      failed: () => {},
    } as any),
  ).rejects.toMatchObject({ status: 429, message: 'Budget reached' });
  expect(a1.failures).toBe(0);

  // 2) Repeated 502 on the first account fails over to the second account with default maxRetries=2
  hits.length = 0;
  let failedKey = '';
  mockHandler = (req, url) => {
    if (url.pathname === '/deepai_code/theos') return Response.json({ enabled: true, balance: '10' });
    const k = req.headers.get('api-key') || '';
    if (!failedKey) failedKey = k;
    if (k === failedKey) return new Response('bad gateway', { status: 502 });
    return new Response('data: {"choices":[{"index":0,"delta":{"content":"a2-rescued"},"finish_reason":"stop"}]}\n\ndata: [DONE]\n\n', {
      headers: { 'content-type': 'text/event-stream' },
    });
  };
  const rescued = await deepaiChat(p, makeModel(), { messages: [{ role: 'user', content: 'hi' }], stream: true }, new AbortController().signal, 'direct', 'sess-502');
  expect(rescued.ok).toBe(true);
  expect(await rescued.text()).toContain('a2-rescued');
  const seenKeys = hits.filter(h => h.path === '/deepai_code/chat/completions').map(h => h.apiKey);
  const otherKey = failedKey === 'dak_f1' ? 'dak_f2' : 'dak_f1';
  expect(seenKeys).toEqual([failedKey, failedKey, otherKey]);

  // 3) Exhausted pool returns an error Response (not throwing GatewayError) so gateway chains can fall back
  a1.quotaUntil = Date.now() + 60_000;
  a2.quotaUntil = Date.now() + 60_000;
  const exhaustedRes = await deepaiChat(p, makeModel(), { messages: [{ role: 'user', content: 'hi' }], stream: true }, new AbortController().signal, 'direct', 'sess-exhausted');
  expect(exhaustedRes.status).toBe(429);
  const exhaustedJson = (await exhaustedRes.json()) as any;
  expect(exhaustedJson.error.type).toBe('insufficient_quota');
});

test('responsesToChatSse emits [DONE] on response.completed, forwards response.failed, and does not fabricate stop on cut streams', async () => {
  const sseHeaders = { 'content-type': 'text/event-stream' };
  const completedSrc = new Response(
    [
      'data: {"type":"response.output_text.delta","delta":"hello"}',
      'data: {"type":"response.completed","response":{"usage":{"input_tokens":3,"output_tokens":1}}}',
    ].join('\n\n') + '\n\n',
    { headers: sseHeaders },
  );
  const completedText = await (await responsesToChatSse(completedSrc, 'gpt-test')).text();
  expect(completedText).toContain('"content":"hello"');
  expect(completedText).toContain('"finish_reason":"stop"');
  expect(completedText).toContain('data: [DONE]');

  const failedSrc = new Response(
    'data: \n\ndata: {"type":"response.failed","response":{"error":{"message":"provider failed"}}}\n\ndata: [DONE]\n\n',
    { headers: sseHeaders },
  );
  const failedText = await (await responsesToChatSse(failedSrc, 'gpt-test')).text();
  expect(failedText).toContain('provider failed');
  expect(failedText).not.toContain('data: [DONE]');

  const emptyEventSrc = new Response(
    'data: \n\ndata: {"type":"response.output_text.delta","delta":"hi"}\n\ndata: {"type":"response.completed"}\n\n',
    { headers: sseHeaders },
  );
  const emptyEventText = await (await responsesToChatSse(emptyEventSrc, 'gpt-test')).text();
  expect(emptyEventText).toContain('"content":"hi"');
  expect(emptyEventText).toContain('data: [DONE]');

  const cutSrc = new Response(
    'data: {"type":"response.output_text.delta","delta":"partial"}\n\n',
    { headers: sseHeaders },
  );
  const cutText = await (await responsesToChatSse(cutSrc, 'gpt-test')).text();
  expect(cutText).toContain('"content":"partial"');
  expect(cutText).not.toContain('"finish_reason":"stop"');
  expect(cutText).not.toContain('data: [DONE]');
});

test('deepaiChat fails over when an SSE stream opens 200 and emits response.failed before output', async () => {
  const p = makeProvider();
  resetPool(1);
  settings.providers = [p];
  settings.deepai!.maxRetries = 2;
  const a1 = enrollDeepaiAccount({ apiKey: 'dak_early_fail_1', name: 'early1', source: 'manual' }).account;
  const a2 = enrollDeepaiAccount({ apiKey: 'dak_early_fail_2', name: 'early2', source: 'manual' }).account;
  a1.checkInNonce = 'a'.repeat(32);
  a2.checkInNonce = 'b'.repeat(32);

  mockHandler = (req, url) => {
    if (url.pathname === '/deepai_code/theos') return Response.json({ enabled: true, balance: '10' });
    if (req.headers.get('api-key') === 'dak_early_fail_1') {
      return new Response(
        'data: {"type":"response.created","response":{"id":"r1"}}\n\ndata: {"type":"response.failed","response":{"error":{"message":"upstream early fail"}}}\n\n',
        { headers: { 'content-type': 'text/event-stream' } },
      );
    }
    return new Response(
      'data: {"type":"response.output_text.delta","delta":"from-a2-sse"}\n\ndata: {"type":"response.completed"}\n\n',
      { headers: { 'content-type': 'text/event-stream' } },
    );
  };

  const res = await deepaiChat(
    p,
    makeModel('openai/gpt-5'),
    { messages: [{ role: 'user', content: 'hi' }], stream: true },
    new AbortController().signal,
    'direct',
    'sess-early-sse-fail',
  );
  expect(res.ok).toBe(true);
  const body = await res.text();
  expect(body).toContain('from-a2-sse');
  expect(a1.failures).toBeGreaterThan(0);
  expect(a2.status).toBe('ok');
});

test('early stream errors settle the attempt and split CRLF frames return JSON', async () => {
  const p = makeProvider();
  resetPool(1);
  settings.providers = [p];
  settings.deepai!.maxRetries = 0;
  const account = enrollDeepaiAccount({apiKey:'dak_fixture_stream',name:'stream',source:'manual'}).account;
  account.checkInNonce='a'.repeat(32);
  let failed=0;
  const run=()=>deepaiChat(p,makeModel(),{messages:[{role:'user',content:'hi'}],stream:true},
    new AbortController().signal,'direct','fixture',{before(){},failed(){failed++;}} as any);
  const mock=spyOn(poolApi,'deepaiFetch').mockImplementation(async()=>new Response(new ReadableStream({
    pull(controller){controller.error(new Error('interrupted'));},
  }),{headers:{'content-type':'text/event-stream'}}));
  try{
    expect((await run()).status).toBe(502);
    expect(failed).toBe(1);
    expect(account.failures).toBeGreaterThan(0);
    mock.mockImplementation(async()=>new Response(new ReadableStream({
      start(c){
        for(const chunk of ['data: {"type":"error","error":{"message":"early"}}\r','\n\r','\ndata: [DONE]\n\n'])
          c.enqueue(new TextEncoder().encode(chunk));
        c.close();
      }
    }),{headers:{'content-type':'text/event-stream'}}));
    const result=await run();
    expect(result.status).toBe(502);
    expect(result.headers.get('content-type')).toBe('application/json; charset=utf-8');
    expect(await result.json()).toMatchObject({error:{message:'early'}});
  }finally{mock.mockRestore();}
});
