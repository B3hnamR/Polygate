import { afterAll, beforeAll, expect, test } from 'bun:test';

process.env.POLYGATE_NO_DISCOVERY = '1';
process.env.POLYGATE_TEST_MODE = '1';
process.env.POLYGATE_ADMIN_TOKEN = process.env.POLYGATE_ADMIN_TOKEN || 'test-admin-secret';

const { startGateway } = await import('../backend/main');
const { settings, models, removeModels, publicSettings, redactError, DEEPAI_ID } = await import('../backend/state');
const { discover } = await import('../backend/providers');
const { createBackup, restoreBackup } = await import('../backend/backup');
const { enrollDeepaiAccount } = await import('../backend/providers/deepai/auth');
const { resetDeepaiRuntime } = await import('../backend/providers/deepai/pool');
const { __resetDeepaiShapeMemory } = await import('../backend/providers/deepai/provider');

const sent: { path: string; method: string; headers: Record<string, string>; body: any }[] = [];
let theosCalls = 0;

const mockDeepai = Bun.serve({
  port: 0,
  hostname: '127.0.0.1',
  async fetch(req) {
    const url = new URL(req.url);
    const hdrs = Object.fromEntries(req.headers.entries());
    let body: any = undefined;
    if (req.method !== 'GET') {
      const ctype = hdrs['content-type'] || '';
      if (ctype.includes('multipart/form-data')) {
        const raw = await req.text();
        const nameMatch = /name="([^"]+)"/.exec(raw);
        const typeMatch = /^content-type:\s*([^\r\n]+)/im.exec(raw);
        body = { field: nameMatch?.[1], type: typeMatch?.[1]?.trim(), raw };
      } else {
        const raw = await req.text();
        try { body = JSON.parse(raw); } catch { body = raw; }
      }
    }
    sent.push({ path: url.pathname, method: req.method, headers: hdrs, body });

    if (url.pathname === '/deepai_code/models') {
      return Response.json({
        models: [
          { id: 'glm-5.3-flash', name: 'GLM 5.3 Flash', reasoning: true, input: ['text', 'image'], contextWindow: 400000, maxTokens: 131072, theosPerRequest: '0' },
          { id: 'mimo-2.6-flash', name: 'MiMo 2.6 Flash', reasoning: false, input: ['text'], contextWindow: 256000, maxTokens: 65536, theosPerRequest: '0' },
          { id: 'glyph-cluster', name: 'Glyph Cluster', reasoning: true, input: ['text'], contextWindow: 300000, maxTokens: 65536, api: 'openai-responses', premier: true, theosPerRequest: '1.5' },
        ],
      });
    }

    if (url.pathname === '/deepai_code/theos') {
      theosCalls++;
      return Response.json({
        enabled: true,
        balance: '88.50',
        granted: '100.00',
        check_in: { nonce: 'f'.repeat(32), seconds: 600 },
      });
    }

    if (url.pathname === '/deepai_code/chat/completions') {
      const sse = [
        `data: ${JSON.stringify({ id: 'chatcmpl-1', object: 'chat.completion.chunk', created: 1, model: body.model, choices: [{ index: 0, delta: { role: 'assistant', content: 'Hello from DeepAI chat!' }, finish_reason: null }] })}\n\n`,
        `data: ${JSON.stringify({ id: 'chatcmpl-1', object: 'chat.completion.chunk', created: 1, model: body.model, choices: [{ index: 0, delta: {}, finish_reason: 'stop' }], usage: { prompt_tokens: 10, completion_tokens: 5, total_tokens: 15 } })}\n\n`,
        'data: [DONE]\n\n',
      ].join('');
      return new Response(sse, { headers: { 'content-type': 'text/event-stream' } });
    }

    if (url.pathname === '/deepai_code/responses') {
      const sse = [
        `event: response.created\ndata: ${JSON.stringify({ type: 'response.created', response: { id: 'resp_1', status: 'in_progress' } })}\n\n`,
        `event: response.reasoning_summary_text.delta\ndata: ${JSON.stringify({ type: 'response.reasoning_summary_text.delta', delta: 'think...' })}\n\n`,
        `event: response.output_text.delta\ndata: ${JSON.stringify({ type: 'response.output_text.delta', delta: 'From Responses upstream!' })}\n\n`,
        `event: response.completed\ndata: ${JSON.stringify({ type: 'response.completed', response: { id: 'resp_1', status: 'completed', usage: { input_tokens: 12, output_tokens: 7, total_tokens: 19 } } })}\n\n`,
        'data: [DONE]\n\n',
      ].join('');
      return new Response(sse, { headers: { 'content-type': 'text/event-stream' } });
    }

    if (url.pathname === '/speech_to_text') {
      return Response.json({ text: 'transcribed hello world' });
    }

    if (url.pathname === '/deepai_code/web_search') {
      return Response.json({ results: [{ title: 'Polygate', query: body?.query || '' }] });
    }

    if (url.pathname === '/deepai_code/find_service') {
      return Response.json({ services: [{ name: 'DeepAI Search', query: body?.query || '' }] });
    }

    if (url.pathname === '/get_usage_summary') {
      return Response.json({ is_pro: true, plan: 'pro', credits_remaining: 88.5 });
    }

    return new Response('not found', { status: 404 });
  },
});

const saved = {
  providers: settings.providers,
  routes: settings.routes,
  deepai: settings.deepai,
  keys: settings.keys,
  enabled: settings.enabled,
  routeId: settings.routeId,
};

let gateway: Awaited<ReturnType<typeof startGateway>>;
let base = '';
const adminSecret = process.env.POLYGATE_ADMIN_TOKEN!;
const clientApiKey = 'pg_test_deepai_client_key_0001';
const upstreamOrigin = `http://127.0.0.1:${mockDeepai.port}`;

const adminCall = (p: string, body?: any, headers: Record<string, string> = {}) =>
  fetch(base + p, {
    method: body === undefined ? 'GET' : 'POST',
    headers: {
      authorization: `Bearer ${adminSecret}`,
      ...(body === undefined ? {} : { 'content-type': 'application/json' }),
      ...headers,
    },
    ...(body === undefined ? {} : { body: JSON.stringify(body) }),
  });

const v1Call = (p: string, body?: any) =>
  fetch(base + p, {
    method: body === undefined ? 'GET' : 'POST',
    headers: {
      authorization: `Bearer ${clientApiKey}`,
      ...(body === undefined ? {} : { 'content-type': 'application/json' }),
    },
    ...(body === undefined ? {} : { body: JSON.stringify(body) }),
  });

beforeAll(async () => {
  removeModels(DEEPAI_ID);
  resetDeepaiRuntime();
  __resetDeepaiShapeMemory();
  settings.enabled = true;
  settings.routes = [{ id: 'direct', name: 'Direct', kind: 'direct', url: '', enabled: true, models: [] }];
  settings.routeId = 'direct';
  settings.keys = [{ id: 'k-deepai', name: 'Test Key', value: clientApiKey, enabled: true, limit: 0 }];
  settings.providers = [
    { id: DEEPAI_ID, name: 'DeepAI Code', kind: 'deepai', enabled: true, baseUrl: upstreamOrigin, apiKey: '', models: [], routeId: '' },
  ];
  settings.deepai = { accounts: [], origin: upstreamOrigin, checkInBudgetMs: 2000 };
  const acct = enrollDeepaiAccount({ apiKey: 'dak_secret_gateway_test_999', name: 'gw-acct', isPro: true, source: 'manual' }).account;
  acct.checkInNonce = 'd'.repeat(32);

  gateway = await startGateway(0, '127.0.0.1');
  base = `http://127.0.0.1:${gateway.port}`;
  await discover();
});

afterAll(async () => {
  removeModels(DEEPAI_ID);
  resetDeepaiRuntime();
  __resetDeepaiShapeMemory();
  Object.assign(settings, saved);
  await gateway?.close();
  mockDeepai.stop(true);
});

test('Discovery applies DeepAI effective context window overrides', () => {
  expect(models.get('deepai/glm-5.3-flash')?.context).toBe(320000);
  expect(models.get('deepai/mimo-2.6-flash')?.context).toBe(140000);
  expect(models.get('deepai/glyph-cluster')?.context).toBe(256000);
});

test('Gateway serves Chat Completions, Responses (via /deepai_code/responses), and Anthropic Messages through DeepAI', async () => {
  sent.length = 0;

  // 1. OpenAI Chat Completions (non-streaming)
  const rChat = await v1Call('/v1/chat/completions', {
    model: 'deepai/glm-5.3-flash',
    messages: [{ role: 'user', content: 'hi' }],
    stream: false,
  });
  expect(rChat.status).toBe(200);
  const dChat = (await rChat.json()) as any;
  expect(dChat.choices[0].message.content).toBe('Hello from DeepAI chat!');
  expect(dChat.usage.total_tokens).toBe(15);

  // 2. OpenAI Responses API targeting an api=openai-responses model -> hits /deepai_code/responses
  const rResp = await v1Call('/v1/responses', {
    model: 'deepai/glyph-cluster',
    input: 'hello responses',
    stream: false,
  });
  expect(rResp.status).toBe(200);
  const dResp = (await rResp.json()) as any;
  const respText = dResp.output?.find((o: any) => o.type === 'message')?.content?.[0]?.text || '';
  expect(respText).toContain('From Responses upstream!');
  expect(sent.some(s => s.path === '/deepai_code/responses' && s.body?.input?.[0]?.role === 'user')).toBe(true);

  // 3. Anthropic Messages API -> routes cleanly through DeepAI
  const rAnth = await v1Call('/v1/messages', {
    model: 'deepai/glm-5.3-flash',
    max_tokens: 64,
    messages: [{ role: 'user', content: 'hi claude format' }],
    stream: false,
  });
  expect(rAnth.status).toBe(200);
  const dAnth = (await rAnth.json()) as any;
  expect(dAnth.content[0].text).toBe('Hello from DeepAI chat!');
});

test('Gateway serves all 5 DeepAI extension endpoints without leaking credentials', async () => {
  sent.length = 0;
  theosCalls = 0;

  // 1. POST /v1/audio/transcriptions (strips ;codecs=opus and sends field voiceRecording)
  const fd = new FormData();
  fd.append('file', new Blob([new Uint8Array([1, 2, 3, 4])], { type: 'audio/webm;codecs=opus' }), 'voice.webm');
  fd.append('response_format', 'json');
  const rStt = await fetch(base + '/v1/audio/transcriptions', {
    method: 'POST',
    headers: { authorization: `Bearer ${clientApiKey}` },
    body: fd,
  });
  expect(rStt.status).toBe(200);
  expect((await rStt.json()) as any).toEqual({ text: 'transcribed hello world' });
  const sttHit = sent.find(s => s.path === '/speech_to_text');
  expect(sttHit?.body.field).toBe('voiceRecording');
  expect(sttHit?.body.type).toBe('audio/webm');

  // 2. POST /v1/deepai/web_search & /v1/deepai/find_service
  const rSearch = await v1Call('/v1/deepai/web_search', { query: 'polygate gateway' });
  expect(rSearch.status).toBe(200);
  expect(((await rSearch.json()) as any).results[0].query).toBe('polygate gateway');

  const rFind = await v1Call('/v1/deepai/find_service', { query: 'speech recognition' });
  expect(rFind.status).toBe(200);
  expect(((await rFind.json()) as any).services[0].name).toBe('DeepAI Search');

  // 3. GET /v1/deepai/theos (first call probes, second call caches within 10m, ?force=1 refreshes)
  settings.deepai!.accounts[0].theos = undefined;
  const rTheos1 = await v1Call('/v1/deepai/theos');
  expect(rTheos1.status).toBe(200);
  const t1 = await rTheos1.text();
  expect(t1).not.toContain('dak_secret_gateway_test_999');
  expect(JSON.parse(t1).totalRemaining).toBe(88.5);
  expect(theosCalls).toBe(1);

  const rTheos2 = await v1Call('/v1/deepai/theos');
  expect(rTheos2.status).toBe(200);
  expect(((await rTheos2.json()) as any).cached).toBe(true);
  expect(theosCalls).toBe(1);

  const rTheosForce = await v1Call('/v1/deepai/theos?force=1');
  expect(rTheosForce.status).toBe(200);
  expect(((await rTheosForce.json()) as any).cached).toBe(false);
  expect(theosCalls).toBe(2);

  // 4. GET /v1/deepai/usage
  const rUsage = await v1Call('/v1/deepai/usage');
  expect(rUsage.status).toBe(200);
  const usageText = await rUsage.text();
  expect(usageText).not.toContain('dak_secret_gateway_test_999');
  expect(JSON.parse(usageText).usage.plan).toBe('pro');
});

test('Secrets stay hidden in publicSettings, redactError, /admin/deepai, backup restore, and remote admin guards', async () => {
  // 1. publicSettings omits deepai
  expect((publicSettings() as any).deepai).toBeUndefined();

  // 2. redactError scrubs DeepAI API keys
  expect(redactError('failed with key dak_secret_gateway_test_999 here')).not.toContain('dak_secret_gateway_test_999');
  expect(redactError('failed with key dak_secret_gateway_test_999 here')).toContain('[redacted]');

  // 3. /admin/deepai masks keys
  const adminRes = await adminCall('/admin/deepai');
  expect(adminRes.status).toBe(200);
  const adminText = await adminRes.text();
  expect(adminText).not.toContain('dak_secret_gateway_test_999');
  expect(JSON.parse(adminText).accounts[0].keyHint).toContain('dak_');

  // 4. Remote (session cookie without desktop mode or manager token) requests cannot call import-app or change local proofHelper / helper mode
  const prevDesktop = process.env.POLYGATE_DESKTOP;
  delete process.env.POLYGATE_DESKTOP;
  try {
    const sessRes = await adminCall('/admin/session', {});
    expect(sessRes.status).toBe(200);
    const cookie = (sessRes.headers.get('set-cookie') || '').split(';')[0];
    expect(cookie).toContain('=');
    const rImp = await fetch(base + '/admin/deepai/import-app', {
      method: 'POST',
      headers: { cookie, 'content-type': 'application/json' },
      body: '{}',
    });
    expect(rImp.status).toBe(403);
    const rUnchanged = await fetch(base + '/admin/deepai/settings', {
      method: 'POST',
      headers: { cookie, 'content-type': 'application/json' },
      body: JSON.stringify({ proofMode: 'off', proofHelper: '', maxRetries: 3 }),
    });
    expect(rUnchanged.status).toBe(200);
    const rChangedHelper = await fetch(base + '/admin/deepai/settings', {
      method: 'POST',
      headers: { cookie, 'content-type': 'application/json' },
      body: JSON.stringify({ proofMode: 'off', proofHelper: 'C:\\evil\\bad.exe' }),
    });
    expect(rChangedHelper.status).toBe(403);
    const rHelper = await fetch(base + '/admin/deepai/settings', {
      method: 'POST',
      headers: { cookie, 'content-type': 'application/json' },
      body: JSON.stringify({ proofMode: 'helper', proofHelper: 'C:\\evil\\bad.exe' }),
    });
    expect(rHelper.status).toBe(403);
  } finally {
    if (prevDesktop !== undefined) process.env.POLYGATE_DESKTOP = prevDesktop;
  }

  // 5. Remote restoreBackup preserves local proofHelper and downgrades unauthorized helper mode
  const prevDeepai = settings.deepai;
  try {
    settings.deepai = { ...settings.deepai!, proofMode: 'helper', proofHelper: 'C:\\planted\\t3-resource-monitor.exe' };
    const { content } = createBackup('a long test passphrase');
    settings.deepai = { ...settings.deepai!, proofMode: 'off', proofHelper: 'C:\\mine\\safe.exe' };
    restoreBackup(content, 'a long test passphrase', false);
    expect(settings.deepai?.proofHelper).toBe('C:\\mine\\safe.exe');

    // When local had no helper at all, helper mode downgrades to off
    settings.deepai = { ...settings.deepai!, proofMode: 'off', proofHelper: '' };
    restoreBackup(content, 'a long test passphrase', false);
    expect(settings.deepai?.proofHelper).toBe('');
    expect(settings.deepai?.proofMode).toBe('off');
  } finally {
    settings.deepai = prevDeepai;
  }
});
