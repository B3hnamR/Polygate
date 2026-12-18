import { afterAll, afterEach, beforeEach, expect, test } from 'bun:test';
import { existsSync, readFileSync } from 'node:fs';
import type { Model, Provider } from '../backend/types';
import { settings, ZAI_ID } from '../backend/state';
import { affinityMap, getInFlight } from '../backend/providers/zai/pool';
import { idleUpstream, resetZaiPacing, timing, zaiBody, zaiChat, zaiRequestContext } from '../backend/providers/zai/provider';
import { DEFAULT_GLM54_REASONING, DISCUSS_BEFORE_DIVERGING, EXECUTION_PACING } from '../backend/providers/zai/reasoning';

const enc = new TextEncoder();
const frame = (event: any) => `data: ${JSON.stringify(event)}\n\n`;
const start = { type: 'message_start', message: { id: 'success', usage: { input_tokens: 4 } } };
const content = { type: 'content_block_start', index: 0, content_block: { type: 'text', text: 'answer' } };
const finish = { type: 'message_delta', delta: { stop_reason: 'end_turn' }, usage: { output_tokens: 2, server_tool_use: { web_search_requests: 0 }, service_tier: 'standard' } };
const stop = { type: 'message_stop' };
const complete = [start, content, finish, stop];
const input = { messages: [{ role: 'user', content: 'hi' }] };
const provider: Provider = { id: ZAI_ID, name: 'Z.ai', kind: 'zai', enabled: true, baseUrl: '', apiKey: '', models: [], routeId: '' };
const model = { upstreamId: 'GLM-5.4' } as Model;
const saved = { zai: settings.zai, providers: settings.providers, routes: settings.routes, wait: timing.wait, paceWait: timing.paceWait };
let calls = 0;
let reply: (call: number) => Response = () => new Response(complete.map(frame).join(''), { headers: { 'content-type': 'text/event-stream' } });
const server = Bun.serve({ hostname: '127.0.0.1', port: 0, fetch() { return reply(++calls); } });
provider.baseUrl = `http://127.0.0.1:${server.port}/api/v1`;

beforeEach(() => {
  calls = 0;
  affinityMap.clear();
  resetZaiPacing();
  timing.paceWait = saved.paceWait;
  settings.routes = [{ id: 'direct', name: 'Direct', kind: 'direct', url: '', enabled: true, models: [] }];
  settings.providers = [provider];
  settings.zai = { active: 'inference-sync-a', poolMode: 'pool', strategy: 'lru', pacing: { enabled: false, minGapMs: 0, maxGapMs: 0 }, accounts: ['a', 'b'].map((id, index) => ({ id: `inference-sync-${id}`, token: 'test-token', name: id, email: '', deviceMid: id, enabled: true, expiresAt: 0, addedAt: index, lastUsed: index })) };
  timing.wait = async () => {};
  reply = () => new Response(complete.map(frame).join(''), { headers: { 'content-type': 'text/event-stream' } });
});
afterEach(() => { affinityMap.clear(); });
afterAll(() => { Object.assign(settings, { zai: saved.zai, providers: saved.providers, routes: saved.routes }); timing.wait = saved.wait; timing.paceWait = saved.paceWait; resetZaiPacing(); server.stop(true); });
const invoke = (stream: boolean, signal = new AbortController().signal, includeUsage = false) => zaiRequestContext.run({ clientStream: stream, includeUsage }, () => zaiChat(provider, model, { ...input, stream: true }, signal));
const inFlight = () => settings.zai!.accounts.reduce((sum, account) => sum + getInFlight(account.id), 0);

test('native and OpenAI tools explicitly default to auto; unsupported options fail validation', () => {
  const tools = [{ type: 'function', function: { name: 'read' } }];
  for (const tool_choice of [undefined, 'auto']) expect(zaiBody({ ...input, tools, tool_choice }, 'GLM-5.4', 'd', 's').tool_choice).toEqual({ type: 'auto' });
  expect(zaiBody(input, 'GLM-5.4', 'd', 's', { ...input, tools: [{ name: 'read', input_schema: {} }] }).tool_choice).toEqual({ type: 'auto' });
  for (const n of [2, 0, '1', true, 1.1]) expect(() => zaiBody({ ...input, n }, 'GLM-5.4', 'd', 's')).toThrow(/n=1/);
  expect(() => zaiBody({ ...input, logprobs: true }, 'GLM-5.4', 'd', 's')).toThrow(/logprobs/);
  expect(() => zaiBody({ ...input, top_logprobs: 0 }, 'GLM-5.4', 'd', 's')).toThrow(/top_logprobs/);
  expect(zaiBody({ ...input, n: 1, logprobs: false }, 'GLM-5.4', 'd', 's').model).toBe('glm-5.4');
});

test('usage is opt-in for stream clients and retained for buffered completions; extra usage fields are accepted', async () => {
  expect(await (await invoke(true)).text()).not.toContain('"usage"');
  const streaming = await (await invoke(true, undefined, true)).text();
  expect(streaming).toContain('"usage":null');
  expect(streaming).toContain('"total_tokens":6');
  expect(await (await invoke(false)).text()).toContain('"total_tokens":6');
  expect(inFlight()).toBe(0);
});

test('stream retries twice before content, discards old prelude, rotates accounts and releases slots', async () => {
  reply = call => new Response((call < 3 ? [{ ...start, message: { id: 'discard-me' } }, { type: 'ping' }] : complete).map(frame).join(''), { headers: { 'content-type': 'text/event-stream' } });
  const response = await invoke(true);
  const text = await response.text();
  expect(calls).toBe(3);
  expect(text).not.toContain('discard-me');
  expect(text).toContain('answer');
  expect(inFlight()).toBe(0);
});

test('buffered completion retries the whole truncated answer once, streaming never replays committed content', async () => {
  reply = call => new Response((call === 1 ? [start, content] : complete).map(frame).join(''), { headers: { 'content-type': 'text/event-stream' } });
  expect(await (await invoke(false)).text()).toContain('answer');
  expect(calls).toBe(2);
  calls = 0;
  const response = await invoke(true);
  await expect(response.text()).rejects.toThrow(/ended before/);
  expect(calls).toBe(1);
  expect(inFlight()).toBe(0);
});

test('transient SSE errors retry but validation SSE errors do not', async () => {
  for (const [code, expected] of [['api_error', 2], ['invalid_request_error', 1]] as const) {
    calls = 0;
    reply = call => new Response((call === 1 ? [start, { type: 'error', error: { type: code, message: code } }] : complete).map(frame).join(''), { headers: { 'content-type': 'text/event-stream' } });
    if (expected === 2) expect(await (await invoke(true)).text()).toContain('answer');
    else await expect(invoke(true)).rejects.toThrow(code);
    expect(calls).toBe(expected);
    expect(inFlight()).toBe(0);
  }
});

test('idle read timeout resets per chunk, times out silence, and honors cancellation', async () => {
  let index = 0;
  const active = new ReadableStream<Uint8Array>({ async pull(out) { await Bun.sleep(15); if (index++ < 5) out.enqueue(enc.encode('x')); else out.close(); } });
  expect(await new Response(idleUpstream(active, new AbortController().signal, 50)).text()).toBe('xxxxx');
  let cancelled = 0;
  const stalled = () => new ReadableStream<Uint8Array>({ pull() {}, cancel() { cancelled++; } });
  await expect(new Response(idleUpstream(stalled(), new AbortController().signal, 10)).text()).rejects.toThrow(/timed out/);
  const controller = new AbortController();
  const waiting = new Response(idleUpstream(stalled(), controller.signal, 1000)).text();
  controller.abort(new Error('client cancelled'));
  await expect(waiting).rejects.toThrow(/client cancelled/);
  expect(cancelled).toBe(2);
});

test('canceling an unread returned stream releases the pool slot and never retries', async () => {
  reply = () => new Response(new ReadableStream<Uint8Array>({ start(out) { out.enqueue(enc.encode([start, content].map(frame).join(''))); }, pull() {} }), { headers: { 'content-type': 'text/event-stream' } });
  const controller = new AbortController();
  const response = await invoke(true, controller.signal);
  controller.abort(new Error('disconnected'));
  await response.body!.cancel();
  expect(calls).toBe(1);
  expect(inFlight()).toBe(0);
});

test('pacing reserves concurrent waits outside a shared waiting chain', async () => {
  settings.zai!.pacing = { enabled: true, minGapMs: 1000, maxGapMs: 1000 };
  const waits: { ms: number; resolve: () => void }[] = [];
  timing.paceWait = ms => new Promise<void>(resolve => { waits.push({ ms, resolve }); });
  const requests = [invoke(true), invoke(true), invoke(true)];
  await Bun.sleep(20);
  expect(waits).toHaveLength(2);
  expect(waits[1].ms - waits[0].ms).toBeGreaterThan(900);
  for (const wait of waits) wait.resolve();
  await Promise.all(requests.map(async request => (await request).text()));
  expect(inFlight()).toBe(0);
});

test('GLM-5.4 policy caps effort, maps disabled to low, preserves client history, and leaves other models unchanged', () => {
  settings.zai!.glm54Reasoning = { ...DEFAULT_GLM54_REASONING, enabled: false };
  for (const extra of [{ reasoning_effort: 'NONE' }, { thinking: { type: 'off' } }]) {
    expect(() => zaiBody({ ...input, ...extra }, 'GLM-5.4', 'd', 's')).toThrow(/always use reasoning/);
  }
  settings.zai!.glm54Reasoning = { ...DEFAULT_GLM54_REASONING, enabled: true };
  for (const extra of [{ reasoning_effort: 'none' }, { reasoning_effort: 'NONE' }, { enable_thinking: false }, { thinking: { type: 'off' } }, { reasoning: { enabled: false } }]) expect(zaiBody({ ...input, ...extra }, 'GLM-5.4', 'd', 's')).toMatchObject({ thinking: { type: 'enabled' }, output_config: { effort: 'low' } });
  expect(zaiBody({ ...input, reasoning_effort: 'LIGHT' }, 'GLM-5.4', 'd', 's')).toMatchObject({ output_config: { effort: 'low' } });
  expect(zaiBody({ ...input, output_config: { effort: 'ULTRA' }, thinking: { clear_thinking: false } }, 'GLM-5.4', 'd', 's')).toMatchObject({ output_config: { effort: 'high' }, thinking: { clear_thinking: false } });
  settings.zai!.glm54Reasoning.thinkingHistory = 'clear';
  expect(zaiBody(input, 'GLM-5.4', 'd', 's', { ...input, thinking: { type: 'disabled', clear_thinking: false }, output_config: { custom: 'kept' } })).toMatchObject({ thinking: { type: 'enabled', clear_thinking: true }, output_config: { effort: 'low', custom: 'kept' } });
  expect(() => zaiBody({ ...input, reasoning_effort: 'none' }, 'GLM-5.3-Flash', 'd', 's')).toThrow(/always use reasoning/);
});

test('guidance is byte-for-byte upstream, independent, GLM-5.4-only, and preserves caller instructions without duplication', () => {
  const source = new URL('../../AutoZCoder/zcode_gateway/zcode_bootstrap.py', import.meta.url);
  if (existsSync(source)) {
    const upstream = readFileSync(source, 'utf8');
    for (const [name, prompt] of Object.entries({ DISCUSS_BEFORE_DIVERGING, EXECUTION_PACING })) expect(upstream.match(new RegExp(`${name} = """([\\s\\S]*?)"""`))?.[1]).toBe(prompt);
  }
  settings.zai!.glm54Reasoning = { ...DEFAULT_GLM54_REASONING, discussBeforeDiverging: true, executionPacing: true };
  const body = zaiBody(input, 'GLM-5.4', 'd', 's', { ...input, system: 'Caller instructions' });
  expect(body.system).toHaveLength(3);
  expect(body.system[2].text).toContain('Caller instructions');
  expect(body.system[2].text).toContain(DISCUSS_BEFORE_DIVERGING);
  expect(body.system[2].text).toContain(EXECUTION_PACING);
  const again = zaiBody(input, 'GLM-5.4', 'd', 's', body);
  expect(again.system).toEqual(body.system);
  expect(zaiBody(input, 'GLM-5.3-Flash', 'd', 's').system[2].text).not.toContain(EXECUTION_PACING);
  settings.zai!.bootstrapHarness = false;
  expect(zaiBody(input, 'GLM-5.4', 'd', 's').system.at(-1).text).toBe(EXECUTION_PACING);
});
