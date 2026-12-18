import { test, expect, beforeAll, afterAll, afterEach } from 'bun:test';
import { readFileSync } from 'node:fs';
import path from 'node:path';
// Z.ai's coding plan (backend/zai.ts): account import and sharing in AutoZCoder's format, native & OpenAI translation,
// pooled auto-rotation by default, and optional single-account steady mode.
process.env.POLYGATE_ADMIN_TOKEN = 'test-admin-secret';
const { startGateway } = await import('../backend/main');
const { settings, models, removeModels, publicSettings, redactError, ZAI_ID } = await import('../backend/state');
const zai = await import('../backend/providers/zai/provider');
const zaiPool = await import('../backend/providers/zai/pool');
const fixture = JSON.parse(readFileSync(path.join(import.meta.dir, 'fixtures', 'zcode-stream.json'), 'utf8'));

const jwt = (claims: any) => ['e30', Buffer.from(JSON.stringify(claims)).toString('base64url'), 'sig'].join('.');
const A = '11111111-2222-4333-8444-555555555555', B = '66666666-7777-4888-9999-aaaaaaaaaaaa';
const tokenA = jwt({ user_id: A, exp: 0 }), tokenB = jwt({ sub: B, exp: Math.floor(Date.now() / 1000) + 86400 });
const copyA = JSON.stringify({ format: 'autozcoder-account', version: 1, account_id: A, email: 'a@example.test', name: 'First', device_mid: 'device-a', access_token: tokenA, expires_at_ms: 0 });
const now = () => Date.now() / 1000;
const balanceData = (remaining = 1000) => ({
  plans: [{ user_plan_id: 'p1', plan_id: 'start', name: 'Start Plan', status: 'active', starts_at: now() - 60, ends_at: now() + 30 * 86400 }],
  balances: [
    { user_plan_id: 'p1', show_name: 'GLM-5.4', available_units: remaining, total_units: 5000, used_units: 5000 - remaining, period_end: now() + 3600 },
    { user_plan_id: 'p1', show_name: 'glm-5.3-flash', available_units: 9000, total_units: 9000, used_units: 0, period_end: now() + 7200 },
  ],
});

const modes = new Map<string, string>();
let overloads = 0;
const sent: { token: string; body: any; headers: Record<string, string> }[] = [];
const billing: Record<string, string>[] = [];
const stream = () => new Response(fixture.events.map((e: any) => `event: ${e.type}\ndata: ${JSON.stringify(e)}\n\n`).join(''), { headers: { 'content-type': 'text/event-stream' } });

const zcode = Bun.serve({
  port: 0,
  hostname: '127.0.0.1',
  async fetch(req) {
    const url = new URL(req.url), token = (req.headers.get('authorization') || '').replace(/^Bearer /, ''), headers = Object.fromEntries(req.headers);
    if (url.pathname.endsWith('/zcode-plan/billing/balance')) {
      billing.push(headers);
      if (![tokenA, tokenB].includes(token) || modes.get(token) === 'dead') return new Response('{"error":"unauthorized"}', { status: 401 });
      return Response.json({ code: 0, data: balanceData(modes.get(token) === 'quota' ? 0 : 1000) });
    }
    if (!url.pathname.endsWith('/zcode-plan/anthropic/v1/messages')) return new Response('not found', { status: 404 });
    sent.push({ token, body: await req.json(), headers });
    const mode = modes.get(token) || 'ok';
    if (mode === 'dead') return new Response('{"error":{"message":"invalid token"}}', { status: 401, headers: { 'content-type': 'application/json' } });
    if (mode === 'quota') return Response.json({ error: { code: '11113', message: 'Insufficient balance' } });
    if (mode === 'stream-quota') {
      const parts = [': keepalive\r\n\r\ndata: {"type":"ping"}\r\n\r\ndata: {"error":{"code":"11', '113","message":"Insufficient balance"}}\r\n\r\n'];
      return new Response(new ReadableStream({ async start(controller) {
        controller.enqueue(new TextEncoder().encode(parts[0]));
        await Bun.sleep(10);
        controller.enqueue(new TextEncoder().encode(parts[1]));
        controller.close();
      } }), { headers: { 'content-type': 'text/event-stream' } });
    }
    if (mode === 'stream-block') return new Response('data: {"type":"ping"}\n\ndata: {"type":"error","error":{"code":"3012","message":"request has been blocked due to unusual activity."}}\n\n', { headers: { 'content-type': 'text/event-stream' } });
    if (mode === 'block') return Response.json({ error: { code: '3012', message: 'request has been blocked due to unusual activity.' } }, { status: 405 });
    if (mode === 'unsupported') return Response.json({ error: { code: '3012', message: 'This client is not supported. Please use the official ZCode client.' } }, { status: 405 });
    if (mode === 'suspended') return Response.json({ error: { code: '3012', message: 'Your account has been suspended for misusing the Start Plan.' } }, { status: 405 });
    if (mode === 'overload' && overloads-- > 0) return Response.json({ type: 'error', error: { type: 'overloaded_error', message: 'Overloaded' } }, { status: 529 });
    if (mode === 'truncated') return new Response(fixture.events.slice(0, 20).map((e: any) => `data: ${JSON.stringify(e)}\n\n`).join(''), { headers: { 'content-type': 'text/event-stream' } });
    return stream();
  },
});

let gateway: Awaited<ReturnType<typeof startGateway>>, base = '';
const admin = async (p: string, body?: any) => {
  const r = await fetch(base + p, { method: body === undefined ? 'GET' : 'POST', headers: { authorization: 'Bearer test-admin-secret', 'content-type': 'application/json' }, body: body === undefined ? undefined : JSON.stringify(body) });
  return { status: r.status, text: await r.clone().text(), body: (await r.json().catch(() => ({}))) as any };
};
const chat = (model = 'zai/GLM-5.4', extra: any = {}) =>
  fetch(base + '/v1/chat/completions', { method: 'POST', headers: { authorization: 'Bearer ' + settings.keys[0].value, 'content-type': 'application/json' }, body: JSON.stringify({ model, messages: [{ role: 'system', content: 'Be brief.' }, { role: 'user', content: 'hi' }], stream: false, ...extra }) });
const reset = () => { for (const m of models.values()) if (m.providerId === ZAI_ID) { m.state = 'unchecked'; m.cooldownUntil = 0; m.failCount = 0; } };
const saved = { providers: settings.providers, zai: settings.zai, cooldowns: settings.cooldowns, wait: zai.timing.wait };

beforeAll(async () => {
  settings.warp = { engine: 'disabled', autoStart: false, pool: 1, rotateMinutes: 0, helperPath: '', endpoint: '' } as any;
  settings.providers = [{ id: ZAI_ID, name: 'Z.ai (ZCode)', kind: 'zai', enabled: true, baseUrl: `http://127.0.0.1:${zcode.port}/api/v1`, apiKey: '', models: [], routeId: '' }];
  settings.zai = { active: '', accounts: [], poolMode: 'pool', strategy: 'round_robin', pacing: { enabled: false, minGapMs: 0, maxGapMs: 0 } };
  settings.cooldowns = true;
  removeModels(ZAI_ID);
  zai.timing.wait = async () => {};
  gateway = await startGateway(0);
  base = `http://127.0.0.1:${gateway.port}`;
});

afterEach(() => { modes.clear(); reset(); });
afterAll(async () => { removeModels(ZAI_ID); Object.assign(settings, { providers: saved.providers, zai: saved.zai, cooldowns: saved.cooldowns }); zai.timing.wait = saved.wait; await gateway?.close(); zcode.stop(true); });

test('an AutoZCoder account copy or a bare token is read; anything else is refused before Z.ai is asked', () => {
  expect(zai.parseImport(copyA)).toEqual({ id: A, token: tokenA, expiresAt: 0, email: 'a@example.test', name: 'First', deviceMid: 'device-a' });
  expect(zai.parseImport('Bearer ' + tokenB)).toMatchObject({ id: B, token: tokenB, deviceMid: '' });
  expect(() => zai.parseImport(JSON.stringify({ format: 'other', version: 1, access_token: tokenA }))).toThrow(/AutoZCoder account copy/);
  expect(() => zai.parseImport(JSON.stringify({ format: 'autozcoder-account', version: 1, account_id: B, access_token: tokenA }))).toThrow(/does not match/);
  expect(() => zai.parseImport(jwt({ user_id: A, exp: 1000 }))).toThrow(/expired/);
  expect(() => zai.parseImport(jwt({ user_id: 'not-a-uuid' }))).toThrow(/account ID/);
  expect(() => zai.parseImport(jwt({ user_id: A, sub: B }))).toThrow(/two different/);
  expect(() => zai.parseImport('two words')).toThrow(/one JWT/);
});

test('the billing balance gives each model its live quota and reset; later and expired buckets do not count', () => {
  const data = balanceData(700);
  data.balances.push({ user_plan_id: 'p1', show_name: 'GLM-5.4', available_units: 99999, total_units: 99999, used_units: 0, period_start: now() + 3600, period_end: now() + 7200 } as any);
  data.balances.push({ user_plan_id: 'p1', show_name: 'GLM-5.4', available_units: 5, total_units: 5, used_units: 0, period_end: now() - 10 } as any);
  data.balances.push({ user_plan_id: 'old', show_name: 'GLM-5.4', available_units: 5, total_units: 5, used_units: 0 } as any);
  data.balances.push({ user_plan_id: 'p1', show_name: 'GLM-5.3', available_units: 500, total_units: 500, used_units: 0, period_end: now() + 3600 } as any);
  data.balances.push({ user_plan_id: 'p1', capabilities: ['model:GLM-5.4'], available_units: 300, total_units: 300, used_units: 0, period_end: now() + 3600 } as any);
  const { plans, quotas } = zai.parseBalance(data);
  expect(plans[0]).toMatchObject({ name: 'Start Plan', status: 'active' });
  expect(quotas['GLM-5.4']).toMatchObject({ remaining: 1000, total: 5300, pendingRemaining: 99999, pendingTotal: 99999 });
  expect(quotas['GLM-5.4'].resetsAt).toBeGreaterThan(Date.now());
  expect(quotas['GLM-5.3']).toBeUndefined();
  expect(quotas['GLM-5.3-Flash'].remaining).toBe(9000);
});

test('the request keeps ZCode 4.2.0\'s three-block system envelope, keeps caller system in messages, annotates images and cache_control, and maps reasoning effort', () => {
  const body = zai.zaiBody({
    messages: [
      { role: 'system', content: 'Be brief.' },
      { role: 'user', content: [{ type: 'text', text: 'look' }, { type: 'image_url', image_url: { url: 'data:image/png;base64,AAAA' } }] },
      { role: 'assistant', content: null, tool_calls: [{ id: 'c1', type: 'function', function: { name: 'read', arguments: '{"path":"a"}' } }] },
      { role: 'tool', tool_call_id: 'c1', content: 'file text' },
      { role: 'user', content: 'and?' },
    ],
    tools: [{ type: 'function', function: { name: 'read', parameters: { type: 'object' } } }],
    reasoning_effort: 'medium',
    max_tokens: 900000,
  }, 'GLM-5.4', 'device-a', 'session-1');
  expect(body.model).toBe('glm-5.4');
  expect(body.system).toHaveLength(3);
  expect(body.system[0]).toEqual({ type: 'text', text: zai.ZCODE_IDENTITY });
  expect(body.system[1]).toEqual({ type: 'text', text: zai.ZCODE_HARNESS, cache_control: { type: 'ephemeral' } });
  expect(body.system[2]).toEqual({ type: 'text', text: zai.ZCODE_OUTPUT_STYLE, cache_control: { type: 'ephemeral' } });
  expect(body.messages.map((m: any) => [m.role, m.content.map((b: any) => b.type)])).toEqual([['system', ['text']], ['user', ['text', 'image', 'text']], ['assistant', ['tool_use']], ['user', ['tool_result', 'text']]]);
  expect(body.messages[0].content[0].text).toBe('Be brief.');
  expect(body.messages[1].content[1].source).toEqual({ type: 'base64', media_type: 'image/png', data: 'AAAA' });
  expect(body.messages[1].content[2].text).toBe('[Image: source: image.png]');
  expect(body.messages[3].content[1].cache_control).toEqual({ type: 'ephemeral' });
  expect(body.tools).toEqual([{ name: 'read', description: '', input_schema: { type: 'object' } }]);
  expect(body).toMatchObject({ thinking: { type: 'enabled' }, output_config: { effort: 'high' }, max_tokens: 131072, stream: true });
  expect(JSON.parse(body.metadata.user_id)).toEqual({ device_id: 'device-a', account_uuid: '', session_id: 'session-1' });
  expect(zai.effort({ reasoning_effort: 'none' })).toBe('low');
  expect(zai.effort({ reasoning_effort: 'xhigh' })).toBe('max');
  expect(() => zai.zaiBody({ messages: [{ role: 'user', content: 'hi' }], reasoning_effort: 'none' }, 'GLM-5.4', 'd', 's')).toThrow(/always use reasoning/);
  expect(() => zai.effort({ reasoning_effort: 'bogus' })).toThrow(/Reasoning effort/);
  expect(() => zai.zaiBody({ messages: [{ role: 'user', content: 'x' }], response_format: { type: 'json_object' } }, 'GLM-5.4', 'd', 's')).toThrow(/response_format/);
  expect(() => zai.zaiBody({ messages: [{ role: 'user', content: 'x' }], response_format: { type: 'text' } }, 'GLM-5.4', 'd', 's')).toThrow(/response_format/);
  for (const max_tokens of [0, -1, 1.5, true, '32']) expect(() => zai.zaiBody({ messages: [{ role: 'user', content: 'hi' }], max_tokens }, 'GLM-5.4', 'd', 's')).toThrow(/positive integer/);
  expect(zai.zaiBody({ messages: [{ role: 'user', content: 'hi' }], metadata: { user_id: 'caller-identity', custom: 'kept' } }, 'GLM-5.4', 'd', 's').metadata).toEqual({ user_id: 'caller-identity', custom: 'kept' });
});

test('the answer stream becomes OpenAI chunks with reasoning, text, finish and usage; a cut stream is an error', async () => {
  const read = async (events: any[]) => new Response(zai.toOpenAI(new Response(events.map(e => `data: ${JSON.stringify(e)}\n\n`).join('')).body!, 'GLM-5.3-Flash')).text();
  const out = await read(fixture.events);
  const chunks = out.split('\n\n').filter(Boolean).map(l => l.slice(6)).filter(l => l !== '[DONE]').map(l => JSON.parse(l));
  expect(chunks.map(c => c.choices[0]?.delta?.reasoning_content || '').join('')).toContain('think');
  expect(chunks.map(c => c.choices[0]?.delta?.content || '').join('')).toBe('hello'.repeat(10));
  expect(chunks.find(c => c.choices[0]?.finish_reason)?.choices[0].finish_reason).toBe('stop');
  expect(chunks.at(-1).usage).toMatchObject({ prompt_tokens: 29852, completion_tokens: 47 });
  expect(out.endsWith('data: [DONE]\n\n')).toBe(true);
  const eofRaw = `data: ${JSON.stringify({ type: 'message_start', message: { usage: { input_tokens: 12 } } })}\r\n\ndata: ${JSON.stringify({ type: 'message_delta', delta: { stop_reason: 'end_turn' }, usage: { input_tokens: null, output_tokens: 5 } })}\n\ndata: ${JSON.stringify({ type: 'message_stop' })}`;
  const eofOut = await new Response(zai.toOpenAI(new Response(eofRaw).body!, 'GLM-5.4')).text();
  const eofChunks = eofOut.split('\n\n').filter(Boolean).map(l => l.slice(6)).filter(l => l !== '[DONE]').map(l => JSON.parse(l));
  expect(eofChunks[0].id).not.toMatch(/^chatcmpl-chatcmpl-/);
  expect(eofChunks.at(-1).usage).toMatchObject({ prompt_tokens: 12, completion_tokens: 5, total_tokens: 17 });
  const tool = await read([
    { type: 'message_start', message: { id: 'm', usage: {} } },
    { type: 'content_block_start', index: 0, content_block: { type: 'tool_use', id: 't1', name: 'read', input: {} } },
    { type: 'content_block_delta', index: 0, delta: { type: 'input_json_delta', partial_json: '{"a":1}' } },
    { type: 'content_block_stop', index: 0 },
    { type: 'message_delta', delta: { stop_reason: 'tool_use' }, usage: { output_tokens: 3 } },
    { type: 'message_stop' },
  ]);
  expect(tool).toContain('"tool_calls":[{"index":0,"id":"t1","type":"function","function":{"name":"read","arguments":""}}]');
  expect(tool).toContain('"finish_reason":"tool_calls"');
  await expect(read(fixture.events.slice(0, 20))).rejects.toThrow(/ended before it was complete/);
});

test('import checks the account with Z.ai, keeps the token out of every listing, and populates catalog', async () => {
  expect((await admin('/admin/zai/import', { text: jwt({ user_id: '99999999-9999-4999-8999-999999999999' }) })).status).toBe(401);
  const first = await admin('/admin/zai/import', { text: copyA });
  expect(first.status).toBe(200);
  expect(billing.at(-1)).toMatchObject({ 'x-device-mid': 'device-a', 'x-zcode-app-version': '4.2.0', 'x-api-key': tokenA, 'x-zcode-query-source': 'main_turn' });
  zaiPool.zaiState().clientVersion = '4.0.0';
  expect(zaiPool.zaiClientVersion()).toBe('4.2.0');
  zaiPool.zaiState().clientVersion = '4.3.0';
  expect(zaiPool.zaiClientVersion()).toBe('4.3.0');
  delete zaiPool.zaiState().clientVersion;
  const second = await admin('/admin/zai/import', { text: tokenB });
  expect(second.status).toBe(200);
  const list = await admin('/admin/zai');
  expect(list.body.active).toBe(A);
  expect(list.body.poolMode).toBe('pool');
  expect(list.body.accounts.map((a: any) => [a.id, a.name, a.active])).toEqual([[A, 'First', true], [B, '', false]]);
  expect(list.body.accounts[0].quotas['GLM-5.4'].remaining).toBe(1000);
  for (const text of [list.text, JSON.stringify(publicSettings()), (await admin('/admin/state')).text]) {
    expect(text).not.toContain(tokenA);
    expect(text).not.toContain(tokenB);
  }
  expect(redactError('failed with ' + tokenA)).not.toContain(tokenA);
  const copy = (await admin('/admin/zai/export', { id: A })).body;
  expect(copy).toEqual({ format: 'autozcoder-account', version: 1, account_id: A, email: 'a@example.test', name: 'First', device_mid: 'device-a', access_token: tokenA, expires_at_ms: 0 });
  expect((await admin('/admin/zai/import', { text: JSON.stringify(copy) })).body.updated).toBe(true);
  expect(settings.zai!.accounts).toHaveLength(2);
  expect((await admin('/admin/providers/delete', { id: ZAI_ID })).status).toBe(400);
  await admin('/admin/discover', {});
  expect(['zai/GLM-5.4', 'zai/GLM-5.3-Flash'].every(id => models.has(id))).toBe(true);
});

test('native Anthropic /v1/messages and legacy /v1/completions work against Z.ai', async () => {
  const anth = await fetch(base + '/v1/messages', {
    method: 'POST',
    headers: { 'x-api-key': settings.keys[0].value, 'content-type': 'application/json' },
    body: JSON.stringify({ model: 'zai/GLM-5.4', system: 'Keep it concise.', max_tokens: 1024, messages: [{ role: 'user', content: 'hi' }] }),
  });
  expect(anth.status).toBe(200);
  const anthOut: any = await anth.json();
  expect(anthOut.content.map((b: any) => b.text).join('')).toContain('hello');
  expect(sent.at(-1)!.body.system[2].text).toContain('Keep it concise.');

  const cmpl = await fetch(base + '/v1/completions', {
    method: 'POST',
    headers: { authorization: 'Bearer ' + settings.keys[0].value, 'content-type': 'application/json' },
    body: JSON.stringify({ model: 'zai/GLM-5.4', prompt: 'hi', stream: false }),
  });
  expect(cmpl.status).toBe(200);
  const cmplOut: any = await cmpl.json();
  expect(cmplOut.object).toBe('text_completion');
  expect(cmplOut.choices[0].text).toBe('hello'.repeat(10));
});

test('pooled auto-rotation rotates around quota exhaustion and 405/3012 blocks seamlessly', async () => {
  settings.zai!.poolMode = 'pool';
  settings.zai!.strategy = 'lru';
  settings.zai!.accounts[0].lastUsed = 1;
  settings.zai!.accounts[1].lastUsed = 2;
  modes.set(tokenA, 'quota');
  const r = await chat();
  expect(r.status).toBe(200);
  expect(sent.at(-1)!.token).toBe(tokenB);
  expect(settings.zai!.accounts[0].exhausted!['GLM-5.4']).toBeGreaterThan(Date.now());
  delete settings.zai!.accounts[0].exhausted!['GLM-5.4'];
  delete settings.zai!.accounts[0].modelCaps?.['GLM-5.4'];

  modes.clear();
  const { affinityMap } = await import('../backend/providers/zai/pool');
  affinityMap.clear();
  await admin('/admin/zai/refresh', { id: A });
  settings.zai!.accounts[0].lastUsed = 1;
  settings.zai!.accounts[1].lastUsed = 2;
  modes.set(tokenA, 'block');
  const r2 = await chat();
  expect(r2.status).toBe(200);
  expect(sent.at(-1)!.token).toBe(tokenB);
  expect(settings.zai!.accounts[0].modelCaps?.['GLM-5.4']?.code).toBe('3012');
  // Flash on account A is still eligible.
  modes.delete(tokenA);
  expect((await chat('zai/GLM-5.3-Flash')).status).toBe(200);
  await admin('/admin/zai/account', { id: A, clearBlock: 'GLM-5.4' });
  settings.zai!.strategy = 'round_robin';
});

test('a fragmented quota error before message_start is handled before streaming begins', async () => {
  const { affinityMap } = await import('../backend/providers/zai/pool');
  const [first, second] = settings.zai!.accounts;
  settings.zai!.strategy = 'lru';
  first.lastUsed = 1;
  second.lastUsed = 2;
  affinityMap.clear();
  modes.set(tokenA, 'stream-quota');
  const before = sent.length;
  try {
    const response = await chat('zai/GLM-5.4', { stream: true });
    expect(response.status).toBe(200);
    expect(await response.text()).toContain('[DONE]');
    expect(sent.slice(before).map(r => r.token)).toEqual([tokenA, tokenB]);
    expect(first.modelCaps?.['GLM-5.4']?.code).toBe('11113');
  } finally {
    delete first.exhausted?.['GLM-5.4'];
    delete first.modelCaps?.['GLM-5.4'];
    affinityMap.clear();
    settings.zai!.strategy = 'round_robin';
  }
});

test('a block sent as the first stream event parks the model on that account and moves on, like the same block sent as an HTTP error', async () => {
  const { affinityMap } = await import('../backend/providers/zai/pool');
  const [first, second] = settings.zai!.accounts;
  settings.zai!.strategy = 'lru';
  first.lastUsed = 1;
  second.lastUsed = 2;
  affinityMap.clear();
  modes.set(tokenA, 'stream-block');
  const before = sent.length;
  try {
    const response = await chat('zai/GLM-5.4', { stream: true });
    expect(response.status).toBe(200);
    expect(await response.text()).toContain('[DONE]');
    expect(sent.slice(before).map(r => r.token)).toEqual([tokenA, tokenB]);
    expect(first.modelCaps?.['GLM-5.4']?.code).toBe('3012');
  } finally {
    modes.delete(tokenA);
    delete first.modelCaps?.['GLM-5.4'];
    affinityMap.clear();
    settings.zai!.strategy = 'round_robin';
  }
});

test('single steady mode pauses without switching accounts; overload retries 529; cut stream errors', async () => {
  await admin('/admin/zai/settings', { poolMode: 'single' });
  await admin('/admin/zai/account', { id: A, active: true });
  modes.set(tokenA, 'quota');
  const rQuota = await chat();
  expect(rQuota.status).toBe(429);
  expect(((await rQuota.json()) as any).error.message).toMatch(/no GLM-5\.4 quota left/);
  delete settings.zai!.accounts[0].exhausted!['GLM-5.4'];
  reset();

  overloads = 2;
  modes.set(tokenA, 'overload');
  const before = sent.length;
  expect((await chat()).status).toBe(200);
  expect(sent.length - before).toBe(3);

  modes.set(tokenA, 'truncated');
  expect((await chat()).status).not.toBe(200);

  modes.set(tokenA, 'dead');
  reset();
  const rDead = await chat();
  expect(rDead.status).toBe(503);
  expect(((await rDead.json()) as any).error.message).toMatch(/"First".*rejected (the|its) token/);
  modes.delete(tokenA);
  expect((await admin('/admin/zai/import', { text: copyA })).status).toBe(200);
  expect(settings.zai!.accounts[0].problem).toBeUndefined();
  await admin('/admin/zai/settings', { poolMode: 'pool' });
});

test('switching an account off takes it out of use, and removing it deletes its token', async () => {
  await admin('/admin/zai/account', { id: A, enabled: false });
  expect((await admin('/admin/zai')).body.active).toBe('');
  await admin('/admin/zai/remove', { id: B });
  expect((await chat()).status).toBe(503);
  expect(settings.zai!.accounts.map(a => a.id)).toEqual([A]);
  expect(JSON.stringify(settings.zai)).not.toContain(tokenB);
});

test('pool failover attempts are configurable with the AutoZCoder default of 3, bounded 1 to 20', async () => {
  expect((await admin('/admin/zai/settings', {})).body.settings.maxAttempts).toBe(3);
  expect((await admin('/admin/zai/settings', { maxAttempts: 50 })).status).toBe(400);
  expect((await admin('/admin/zai/settings', { maxAttempts: 0 })).status).toBe(400);
  expect((await admin('/admin/zai/settings', { maxAttempts: 6 })).body.settings.maxAttempts).toBe(6);
  expect(settings.zai!.maxAttempts).toBe(6);
  expect((await admin('/admin/zai/settings', { maxAttempts: 3 })).body.settings.maxAttempts).toBe(3);
});

test('password and open-log refuse forwarded requests even from loopback; a failed start reports its error', async () => {
  const post = (p: string, headers: Record<string, string> = {}) => fetch(base + p, { method: 'POST', headers: { authorization: 'Bearer test-admin-secret', 'content-type': 'application/json', ...headers }, body: JSON.stringify({ id: 'missing', startedAt: 1 }) });
  for (const action of ['password', 'open-log']) {
    expect((await post(`/admin/zai/generator/workers/${action}`, { 'x-forwarded-for': '203.0.113.9' })).status).toBe(403);
    expect((await post(`/admin/zai/generator/workers/${action}`, { forwarded: 'for=203.0.113.9' })).status).toBe(403);
    expect((await post(`/admin/zai/generator/workers/${action}`)).status).not.toBe(403);
  }
  // Copy log stays available to an authenticated remote admin.
  expect((await post('/admin/zai/generator/workers/log', { 'x-forwarded-for': '203.0.113.9' })).status).not.toBe(403);
  const start = await admin('/admin/zai/generator/start', { count: 2, ipSources: ['direct'] });
  expect(start.status).toBeGreaterThanOrEqual(400);
  expect(String(start.body.error?.message || start.body.error || start.text)).not.toBe('');
});

test('discover succeeds cleanly with empty Z.ai accounts and supports scoped providerId refresh', async () => {
  await admin('/admin/zai/import', { text: copyA });
  await admin('/admin/zai/account', { id: A, enabled: true });
  const withAcct = await admin('/admin/discover', { providerId: ZAI_ID });
  expect(withAcct.status).toBe(200);
  expect(['zai/GLM-5.4', 'zai/GLM-5.3-Flash'].every(id => models.has(id))).toBe(true);

  await admin('/admin/zai/remove', { id: A });
  expect(settings.zai!.accounts.length).toBe(0);

  const emptyDiscover = await admin('/admin/discover', {});
  expect(emptyDiscover.status).toBe(200);
  expect(['zai/GLM-5.4', 'zai/GLM-5.3-Flash'].some(id => models.has(id))).toBe(false);
});

test('GLM-5.4 reasoning and guidance toggles persist immediately via /admin/zai/settings round-trip', async () => {
  const wanted = { enabled: true, maxEffort: 'max', thinkingHistory: 'clear', discussBeforeDiverging: true, executionPacing: true };
  const saved = await admin('/admin/zai/settings', { glm54Reasoning: wanted });
  expect(saved.status).toBe(200);
  expect(saved.body.settings.glm54Reasoning).toEqual(wanted);
  const fetched = await admin('/admin/zai');
  expect(fetched.status).toBe(200);
  expect(fetched.body.settings.glm54Reasoning).toEqual(wanted);
  await admin('/admin/zai/settings', { glm54Reasoning: { enabled: false, maxEffort: 'high', thinkingHistory: 'follow_client', discussBeforeDiverging: false, executionPacing: false } });
});

test('client-sync rejects server-session custom paths and partial provider edit keeps enabled flag', async () => {
  const prevDesktop = process.env.POLYGATE_DESKTOP;
  delete process.env.POLYGATE_DESKTOP;
  try {
    const sess = await fetch(base + '/admin/session', {
      method: 'POST',
      headers: { authorization: 'Bearer test-admin-secret', 'content-type': 'application/json' },
      body: '{}',
    });
    expect(sess.status).toBe(200);
    const cookie = (sess.headers.get('set-cookie') || '').split(';')[0];
    const remoteCustom = await fetch(base + '/admin/zai/client-sync', {
      method: 'POST',
      headers: { cookie, 'content-type': 'application/json' },
      body: JSON.stringify({ dryRun: true, path: 'C:\\Windows\\win.ini' }),
    });
    expect(remoteCustom.status).toBe(403);
    const remoteDefault = await fetch(base + '/admin/zai/client-sync', {
      method: 'POST',
      headers: { cookie, 'content-type': 'application/json' },
      body: JSON.stringify({ dryRun: true }),
    });
    expect(remoteDefault.status).toBe(200);
  } finally {
    if (prevDesktop !== undefined) process.env.POLYGATE_DESKTOP = prevDesktop;
  }

  const zaiProvider = settings.providers.find(p => p.id === ZAI_ID)!;
  const prevEnabled = zaiProvider.enabled;
  const prevBaseUrl = zaiProvider.baseUrl;
  try {
    zaiProvider.enabled = false;
    const partial = await admin('/admin/providers', { id: ZAI_ID, kind: 'zai', name: zaiProvider.name, baseUrl: zaiProvider.baseUrl, apiKey: '' });
    expect(partial.status).toBe(200);
    expect(zaiProvider.enabled).toBe(false);
  } finally {
    zaiProvider.enabled = prevEnabled;
    zaiProvider.baseUrl = prevBaseUrl;
  }
});

test('AutoZCoder .txt snapshots import cleanly (single + concatenated bulk) and round-trip refresh_cookie and password', async () => {
  const snapA = [
    '# Zcode account snapshot',
    '',
    `account_id:       ${A}`,
    'email:            snap-a@example.test',
    'name:             Snap First',
    'device_mid:       mid-snap-a',
    'issuer:           https://auth.example.test',
    'client_id:        client-z',
    `access_token:     ${tokenA}`,
    'refresh_token:    rtok-a',
    'refresh_cookie:   rcookie-a',
    'password:         SecretPass!42',
  ].join('\n');
  const snapB = [
    `account_id:       ${B}`,
    'email:            snap-b@example.test',
    'name:             Snap Second',
    'device_mid:       mid-snap-b',
    `access_token:     ${tokenB}`,
    'refresh_cookie:   rcookie-b',
    'password:         SecondPass!99',
  ].join('\n');

  const parsed = zai.parseImport(snapA);
  expect(parsed).toMatchObject({
    id: A,
    token: tokenA,
    email: 'snap-a@example.test',
    name: 'Snap First',
    deviceMid: 'mid-snap-a',
    refreshToken: 'rtok-a',
    refreshCookie: 'rcookie-a',
    password: 'SecretPass!42',
  });
  expect(() => zai.parseImport(snapA.replace(A, B))).toThrow(/does not match/);
  expect(() => zai.parseImport('# Zcode account snapshot\nemail: nope@example.test')).toThrow(/no access_token/);

  const prevAccounts = [...settings.zai!.accounts];
  try {
    settings.zai!.accounts = [];
    const partial = 'email: one@example.test\naccess_token: first\nrefresh_token: first-refresh';
    const more = 'zcode_user_id: two\nemail: two@example.test\naccess_token: second';
    expect(zai.splitSnapshotBlocks(partial + '\n' + more)).toEqual([partial, more]);
    expect(zai.splitSnapshotBlocks(partial + '\n\naccount_id: late')).toHaveLength(1);
    const blocks = zai.splitSnapshotBlocks(`${snapA}\n${snapB}`);
    expect(blocks).toHaveLength(2);

    const bulkRes = await admin('/admin/zai/import-bulk', { text: `${snapA}\n${snapB}` });
    expect(bulkRes.status).toBe(200);
    expect(bulkRes.body.imported).toBe(2);
    expect(bulkRes.body.failed).toEqual([]);

    const expLocal = await admin('/admin/zai/export', { id: A });
    expect(expLocal.status).toBe(200);
    expect(expLocal.body.refresh_cookie).toBe('rcookie-a');
    expect(expLocal.body.password).toBe('SecretPass!42');

    const allLocal = await admin('/admin/zai/export-all', {});
    expect(allLocal.status).toBe(200);
    expect(allLocal.body.accounts).toHaveLength(2);
    expect(allLocal.body.accounts.find((x: any) => x.account_id === B)).toMatchObject({
      refresh_cookie: 'rcookie-b',
      password: 'SecondPass!99',
    });

    // Forwarded remote exports keep refresh_cookie while still redacting password.
    const fwdExport = await fetch(base + '/admin/zai/export', {
      method: 'POST',
      headers: { authorization: 'Bearer test-admin-secret', 'x-forwarded-for': '203.0.113.5', 'content-type': 'application/json' },
      body: JSON.stringify({ id: A }),
    });
    expect(fwdExport.status).toBe(200);
    const fwdJson: any = await fwdExport.json();
    expect(fwdJson.refresh_cookie).toBe('rcookie-a');
    expect(fwdJson.password).toBeUndefined();
  } finally {
    settings.zai!.accounts = prevAccounts;
  }
});
