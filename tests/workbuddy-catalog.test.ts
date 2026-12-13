import { test, expect, beforeAll, afterAll } from 'bun:test';
// State folder and POLYGATE_NO_DISCOVERY come from tests/setup.ts.
process.env.POLYGATE_ADMIN_TOKEN = 'workbuddy-catalog-test-secret';
const { startGateway } = await import('../backend/main');
const { settings, models, saveModel } = await import('../backend/state');
const { classifyWorkbuddyCatalog, planWorkbuddyImport, parseCredits, parseScheduleTime, twinFor, readLocalWorkbuddySnapshot, snapshotIsFresh, freeVariantId, creditVariantId } = await import('../backend/workbuddy-catalog');
const { workbuddyBizCode, WB_MODEL_LIMIT_CODES, WB_ACCOUNT_LIMIT_CODES, workbuddyCatalog, buildWorkbuddyImageBody, buildWorkbuddyEditBody } = await import('../backend/workbuddy');
const { WORKBUDDY_ID } = await import('../backend/state');
const { chainFor } = await import('../backend/chains');
const { catalogProblems } = await import('../backend/providers');

// The catalog WorkBuddy would answer today: a promoted free model with a same-named credit twin, a
// permanently free one, a plain credit model, a Pro-only one, a media model, a custom one and an
// expired promotion.
const NOW = Date.parse('2026-12-13T06:00:00Z');
const catalog = (): any => ({
  date: '2026-12-04T05:19:57.057Z',
  models: [
    { id: 'deepseek-v4.1-flash', name: 'Deepseek-V4.1-Flash', vendor: 'DeepSeek', credits: 'x0.33 credits', supportsToolCall: true, supportsImages: false, maxInputTokens: 128000, maxOutputTokens: 16384 },
    { id: 'deepseek-v4.1-flash-sg', name: 'Deepseek-V4.1-Flash', vendor: 'DeepSeek', credits: 'x0.11 credits', supportsToolCall: true, supportsImages: false, maxInputTokens: 128000, maxOutputTokens: 16384 },
    { id: 'hy4flash-free', name: 'Hunyuan-4-Flash', vendor: 'Tencent', credits: 'x0.00 credits', supportsToolCall: true, supportsImages: true, maxInputTokens: 128000, maxOutputTokens: 8192 },
    { id: 'hy4flash', name: 'Hunyuan-4-Flash', vendor: 'Tencent', credits: 'x0.50 credits', supportsToolCall: true, supportsImages: true, maxInputTokens: 128000, maxOutputTokens: 8192 },
    { id: 'glm-5.4', name: 'GLM-5.4', vendor: 'Zhipu', credits: 'x0.60 credits', supportsToolCall: true, supportsImages: false, maxInputTokens: 200000, maxOutputTokens: 32768 },
    { id: 'gpt-6-pro', name: 'GPT-6 Pro', vendor: 'OpenAI', credits: 'x1.00 credits', supportsToolCall: true, supportsImages: true, maxInputTokens: 200000, maxOutputTokens: 32768 },
    { id: 'hy-image-3.5', name: 'Hunyuan Image 3.5', vendor: 'Tencent', credits: 'x1.00 credits', tags: ['text-to-image', 'image-to-image'], supportsToolCall: false, maxInputTokens: 0, maxOutputTokens: 0 },
    // A text-to-image model the image endpoint does not route (the server answers "route config not found").
    { id: 'miora-image-pro', name: 'Miora Image Pro', vendor: 'Tencent', credits: 'x1.00 credits', tags: ['text-to-image'], supportsToolCall: false, maxInputTokens: 0, maxOutputTokens: 0 },
    { id: 'kling-video-v3', name: 'Kling Video', vendor: 'Kuaishou', credits: 'x2.00 credits', videoGeneration: true },
    { id: 'custom-local-claude', name: 'claude-fable-5.1', vendor: 'Custom', credits: 'x0.00 credits', supportsToolCall: true },
    { id: 'auto', name: 'Auto', vendor: 'Tencent' },
    { id: 'step-5', name: 'Step-5', vendor: 'StepFun', credits: 'x0.40 credits', supportsToolCall: false, supportsImages: false, maxInputTokens: 128000, maxOutputTokens: 8192 },
    { id: 'minimax-m4', name: 'MiniMax-M4', vendor: 'MiniMax', credits: 'x0.70 credits', supportsToolCall: true, supportsImages: false, maxInputTokens: 200000, maxOutputTokens: 16384 },
  ],
  modelTiers: [
    { id: 'pro-only', accessMode: 'paywall', enabled: true, badge: 'Pro Only', modelIds: ['gpt-6-pro'] },
    { id: 'disabled-tier', accessMode: 'paywall', enabled: false, badge: 'Old', modelIds: ['step-5'] },
  ],
  modelPromotions: [
    { id: 'promo-ds', enabled: true, kind: 'discount', modelIds: ['deepseek-v4.1-flash'], discount: { factor: 0 }, schedule: { validFrom: '2026-12-01T00:00:00+08:00', validUntil: '2026-12-15T00:00:00+08:00' } },
    { id: 'promo-expired', enabled: true, kind: 'discount', modelIds: ['minimax-m4'], discount: { factor: 0 }, schedule: { validFrom: '2026-11-01T00:00:00+08:00', validUntil: '2026-12-01T00:00:00+08:00' } },
  ],
});

test('catalog: every plan is read from the document, not from a fixed list', () => {
  const byId = Object.fromEntries(classifyWorkbuddyCatalog(catalog(), NOW).map((m) => [m.id, m]));
  expect(byId['deepseek-v4.1-flash'].plan).toBe('free');          // active promotion, factor 0
  expect(byId['deepseek-v4.1-flash'].promotion?.id).toBe('promo-ds');
  expect(byId['deepseek-v4.1-flash-sg'].plan).toBe('credit');
  expect(byId['hy4flash-free'].plan).toBe('free');                // x0.00 in the catalog itself
  expect(byId['hy4flash'].plan).toBe('credit');
  expect(byId['glm-5.4'].plan).toBe('credit');
  expect(byId['gpt-6-pro'].plan).toBe('premium');                 // paywall tier: not even with credits
  expect(byId['step-5'].plan).toBe('credit');                     // a disabled tier pays no wall
  expect(byId['minimax-m4'].plan).toBe('credit');                 // the promotion has expired
  expect(byId['hy-image-3.5'].plan).toBe('image');                      // text-to-image the image endpoint routes
  expect(byId['hy-image-3.5'].reason).toMatch(/Image generation/);
  expect(byId['miora-image-pro'].plan).toBe('skipped');                 // text-to-image, but not routed by the endpoint
  expect(byId['miora-image-pro'].reason).toMatch(/not routed/);
  expect(byId['kling-video-v3'].plan).toBe('skipped');
  expect(byId['custom-local-claude'].plan).toBe('skipped');       // the user's own custom model
  expect(byId['auto'].plan).toBe('skipped');                      // no credit figure
  expect(classifyWorkbuddyCatalog(catalog(), NOW)).toHaveLength(13);
});

test('catalog: a promotion that has not started yet does not make a model free', () => {
  const doc = catalog();
  doc.modelPromotions[0].schedule.validFrom = '2026-12-20T00:00:00+08:00';
  const byId = Object.fromEntries(classifyWorkbuddyCatalog(doc, NOW).map((m) => [m.id, m]));
  expect(byId['deepseek-v4.1-flash'].plan).toBe('credit');
  expect(byId['deepseek-v4.1-flash'].promotion).toBeUndefined();
});

test('catalog: parsing credit strings and schedule times', () => {
  expect(parseCredits('x2.00 credits')).toBe(2);
  expect(parseCredits('x0.11 credits')).toBeCloseTo(0.11);
  expect(parseCredits('0')).toBe(0);
  expect(parseCredits(1.5)).toBe(1.5);
  expect(parseCredits(undefined)).toBeNaN();
  expect(parseCredits('free')).toBeNaN();
  expect(parseScheduleTime('2026-12-15T00:00:00+08:00')).toBe(Date.parse('2026-12-14T16:00:00Z'));
  expect(parseScheduleTime('2026-12-15T00:00:00Z')).toBe(Date.parse('2026-12-15T00:00:00Z'));
  expect(parseScheduleTime(undefined)).toBe(0);
  expect(parseScheduleTime('garbage')).toBe(0);
});

test('catalog: the twin of a free model is the same-named credit model, then the unmarked id, then itself', () => {
  const all = classifyWorkbuddyCatalog(catalog(), NOW);
  const ds = all.find((m) => m.id === 'deepseek-v4.1-flash')!;
  expect(twinFor(ds, all).upstreamId).toBe('deepseek-v4.1-flash-sg');
  const hy = all.find((m) => m.id === 'hy4flash-free')!;
  // "Hunyuan-4-Flash" is also the credit model hy4flash's name, so the name rule comes first; both end at hy4flash.
  expect(twinFor(hy, all).upstreamId).toBe('hy4flash');
  // A free model with no sibling is its own twin: the same endpoint, billed once the allowance is gone.
  const qa = { ...all[0], id: 'quick-answer', name: 'Quick Answer', plan: 'free' as const, credits: 0 };
  expect(twinFor(qa, all).upstreamId).toBe('quick-answer');
});

test('catalog: import plan adds free+credit pairs with a chain, plain credit models, and nothing paywalled', () => {
  const plan = planWorkbuddyImport(classifyWorkbuddyCatalog(catalog(), NOW), WORKBUDDY_ID);
  const ids = plan.rows.map((r) => r.id);
  expect(ids).toEqual([
    'workbuddy/deepseek-v4.1-flash-free', 'workbuddy/deepseek-v4.1-flash-credit',
    'workbuddy/hy4flash-free', 'workbuddy/hy4flash-free-credit',
    'workbuddy/glm-5.4',
    // The image model is imported as-is: one row, no free/credit twins (it never chats, so it has no free variant).
    'workbuddy/hy-image-3.5',
    'workbuddy/step-5', 'workbuddy/minimax-m4',
  ]);
  // The same-named credit twin is not added a second time under its own id.
  expect(ids).not.toContain('workbuddy/deepseek-v4.1-flash-sg');
  expect(ids).not.toContain('workbuddy/hy4flash');
  const dsCredit = plan.rows.find((r) => r.id === 'workbuddy/deepseek-v4.1-flash-credit')!;
  expect(dsCredit.upstreamId).toBe('deepseek-v4.1-flash-sg');
  expect(dsCredit.name).toBe('Deepseek-V4.1-Flash (Credits after free)');
  expect(dsCredit.freeId).toBe('workbuddy/deepseek-v4.1-flash-free');
  const dsFree = plan.rows.find((r) => r.id === 'workbuddy/deepseek-v4.1-flash-free')!;
  expect(dsFree.name).toBe('Deepseek-V4.1-Flash (Free)');
  expect(dsFree.twinId).toBe('workbuddy/deepseek-v4.1-flash-credit');
  expect(dsFree.promotion?.until).toBe(Date.parse('2026-12-14T16:00:00Z'));
  // A catalog id that already ends in "-free" (hy4flash-free) is not suffixed twice.
  expect(freeVariantId(WORKBUDDY_ID, 'hy4flash-free')).toBe('workbuddy/hy4flash-free');
  expect(freeVariantId(WORKBUDDY_ID, 'deepseek-v4.1-flash')).toBe('workbuddy/deepseek-v4.1-flash-free');
  expect(creditVariantId(WORKBUDDY_ID, 'hy4flash-free')).toBe('workbuddy/hy4flash-free-credit');
  expect(plan.chains).toEqual([
    { name: 'deepseek-v4.1-flash', models: ['workbuddy/deepseek-v4.1-flash-free', 'workbuddy/deepseek-v4.1-flash-credit'], freeUpstreamId: 'deepseek-v4.1-flash' },
    { name: 'hy4flash-free', models: ['workbuddy/hy4flash-free', 'workbuddy/hy4flash-free-credit'], freeUpstreamId: 'hy4flash-free' },
  ]);
  expect(plan.excluded.map((e) => [e.id, e.plan]).sort()).toEqual([
    ['auto', 'skipped'], ['custom-local-claude', 'skipped'], ['gpt-6-pro', 'premium'], ['kling-video-v3', 'skipped'], ['miora-image-pro', 'skipped'],
  ]);
});

test('catalog: an empty or hostile document classifies to nothing and never throws', () => {
  expect(classifyWorkbuddyCatalog(null, NOW)).toEqual([]);
  expect(classifyWorkbuddyCatalog({}, NOW)).toEqual([]);
  expect(classifyWorkbuddyCatalog({ models: 'nope', modelTiers: [null, 7], modelPromotions: [{ modelIds: 'x' }] } as any, NOW)).toEqual([]);
  expect(classifyWorkbuddyCatalog({ models: [{ id: '' }, { id: 'a' }, null, { id: 'a' }] } as any, NOW).map((m) => [m.id, m.plan])).toEqual([['a', 'skipped']]);
});

test('catalog: a local snapshot is used only when it is recent', () => {
  expect(snapshotIsFresh(null, NOW)).toBe(false);
  expect(snapshotIsFresh({ date: '2026-12-04T05:19:57.057Z' }, NOW)).toBe(false);   // nine days old
  expect(snapshotIsFresh({ date: '2026-12-13T02:00:00Z' }, NOW)).toBe(true);
  expect(snapshotIsFresh({ date: 'not a date' }, NOW)).toBe(false);
  // Reading the real folder must not throw whether or not WorkBuddy is installed here.
  const snap = readLocalWorkbuddySnapshot();
  expect(snap === null || Array.isArray(snap.models)).toBe(true);
});

test('failover: the error code is read from error.code, response.data.code or a top-level code', () => {
  expect(workbuddyBizCode(429, '{"code":6004,"msg":"TPD limit"}')).toBe(6004);
  expect(workbuddyBizCode(200, '{"error":{"code":14018,"message":"Credits exhausted"}}')).toBe(14018);
  expect(workbuddyBizCode(400, '{"error":{"response":{"data":{"code":"14024"}}}}')).toBe(14024);
  expect(workbuddyBizCode(400, '{"error":{"code":0},"code":6005}')).toBe(6005);
  expect(workbuddyBizCode(429, 'not json')).toBe(6004);            // a bare 429 is a limit of some scope
  expect(workbuddyBizCode(500, '{"error":{"message":"boom"}}')).toBeUndefined();
  expect(workbuddyBizCode(401, '')).toBeUndefined();
  expect(WB_MODEL_LIMIT_CODES.has(6004)).toBe(true);
  expect(WB_MODEL_LIMIT_CODES.has(14024)).toBe(true);
  expect(WB_ACCOUNT_LIMIT_CODES.has(14018)).toBe(true);
  expect(WB_MODEL_LIMIT_CODES.has(14018)).toBe(false);
  expect(WB_ACCOUNT_LIMIT_CODES.has(6004)).toBe(false);
});

// ---- End to end: a WorkBuddy server that answers the way the real one does. ----
let gateway: Awaited<ReturnType<typeof startGateway>>, base = '';
let upstream: ReturnType<typeof Bun.serve>;
let savedProviders: typeof settings.providers, savedChains: typeof settings.chains;
const asked: string[] = [];
const askedAuth: string[] = [];
let freeRefusals = 0, creditAnswers = 0;
// Keep-alive pings the fake upstream saw, and how it should answer them (undefined = normally).
const pings: { auth: string; first: string; stream: boolean; maxTokens: number }[] = [];
let pingAuth: 'fail' | undefined, pingDown = false;
const billingCalls: string[] = [];
// Image endpoint calls the fake upstream saw: path, model, prompt, source images, and the headers that must be there.
const imageCalls: { path: string; model: string; prompt: string; image?: string[]; accept: string | null; auth: string; requestId: string | null }[] = [];
const reply = (status: number, body: unknown) => new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json' } });

beforeAll(async () => {
  savedProviders = settings.providers; savedChains = settings.chains;
  upstream = Bun.serve({
    port: 0,
    async fetch(req) {
      const url = new URL(req.url);
      if (url.pathname === '/v3/config') {
        if (req.headers.get('user-agent') !== 'WorkBuddyAI/5.12.3') return reply(200, { code: 12403, msg: 'check ua', data: null });
        if (!/^Bearer .+/.test(req.headers.get('authorization') || '')) return reply(200, { code: 0, msg: 'OK', data: { models: null } });
        return reply(200, { code: 0, msg: 'OK', data: catalog() });
      }
      if (url.pathname === '/v2/billing/meter/get-user-resource') {
        // The billing page: one package per account; "tok-ka-b" is out of credits, "tok-dead" is refused.
        const auth = req.headers.get('authorization') || '';
        billingCalls.push(auth);
        if (auth === 'Bearer tok-dead') return reply(403, { code: 10001, msg: 'forbidden' });
        // The rotation fixtures keep their own figures when refreshed in the background: tok-a 400 (resets in 1h), tok-b 900, tok-c 100 (5h).
        const fixture: Record<string, [number, number]> = { 'Bearer tok-a': [400, 1], 'Bearer tok-b': [900, 5], 'Bearer tok-c': [100, 5] };
        const [left, hours] = fixture[auth] || (auth === 'Bearer tok-ka-b' ? [0, 6] : [500, 6]);
        return reply(200, { code: 0, msg: 'OK', data: { Response: { Data: { Accounts: [{ CycleCapacitySize: 790, CycleCapacityUsed: 790 - left, CycleEndTime: new Date(Date.now() + hours * 3600_000).toISOString(), DeductionEndTime: new Date(Date.now() + 8 * 24 * 3600_000).toISOString() }] } } } });
      }
      if (url.pathname === '/v2/chat/completions') {
        const body = await req.json() as any;
        asked.push(body.model); askedAuth.push(req.headers.get('authorization') || '');
        // The daily keep-alive request, recognisable by its tiny size: answered as the test asks.
        const lastMsg = Array.isArray(body.messages) ? body.messages[body.messages.length - 1] : null;
        const isPing = body.model === 'hy4flash-free' && body.max_tokens === 8 && JSON.stringify(lastMsg?.content).includes('"hi"');
        if (isPing) {
          pings.push({ auth: req.headers.get('authorization') || '', first: body.messages?.[0]?.role, stream: body.stream, maxTokens: body.max_tokens });
          if (pingAuth !== undefined) return reply(401, { code: 10001, msg: 'token expired' });
          if (pingDown) return reply(500, { code: 500, msg: 'server busy' });
          return reply(200, { id: 'p1', choices: [{ index: 0, message: { role: 'assistant', content: 'Hello!' }, finish_reason: 'stop' }], usage: { prompt_tokens: 2, completion_tokens: 2, total_tokens: 4 } });
        }
        if (body.model === 'deepseek-v4.1-flash') { freeRefusals++; return reply(429, { code: 6004, msg: 'usage exceeds frequency limit, but don\'t worry, your usage will reset at 2026-12-14 07:19:17 UTC+8, alternatively, you can switch to the other models to continue using it.', resetAt: Date.now() + 3 * 3600_000, extra: { resetAt: Date.now() + 3 * 3600_000 } }); }
        if (body.model === 'deepseek-v4.1-flash-sg') { creditAnswers++; return reply(200, { id: 'c1', choices: [{ index: 0, message: { role: 'assistant', content: 'from the credit twin' }, finish_reason: 'stop' }], usage: { prompt_tokens: 3, completion_tokens: 5, total_tokens: 8 } }); }
        if (body.model === 'glm-5.4') return reply(429, { code: 14018, msg: 'Credits exhausted, please purchase credits or upgrade your plan' });
        if (body.model === 'hy4flash-free') return reply(400, { code: 11102, msg: 'model [hy4flash-free] service info not found', requestId: 'daec6f89', displayMsg: { en: 'Model unavailable. Please switch models' }, actions: ['SWITCH_MODEL', 'SUBMIT_FEEDBACK', 'RETRY'] });
        return reply(404, { code: 14002, msg: 'model not found' });
      }
      if (url.pathname === '/v2/images/generations' || url.pathname === '/v2/images/edits') {
        // The image endpoint: answered per model, as the live server does (14401 = route config not found).
        const body = await req.json() as any;
        imageCalls.push({ path: url.pathname, model: body.model, prompt: body.prompt, image: body.image, accept: req.headers.get('accept'), auth: req.headers.get('authorization') || '', requestId: req.headers.get('x-request-id') });
        if (req.headers.get('accept') !== 'application/json') return reply(400, { code: 14401, msg: 'Create image failed with error: accept header', requestId: 'r0' });
        if (body.model === 'hy-image-3.5') {
          if (body.prompt === 'credits exhausted' && req.headers.get('authorization') === 'Bearer tok-a') return reply(429, { code: 14018, msg: 'Credits exhausted, please purchase credits or upgrade your plan' });
          if (body.prompt === 'upstream broke') return reply(400, { code: 14401, msg: 'Create image failed with error: TokenHub returned HTTP 500', requestId: 'r1' });
          return reply(200, { code: 0, msg: 'OK', data: { data: [{ b64_json: 'iVBORw0KGgo=' }, { url: 'https://cdn.example/x.png' }], usage: { credit: 3 } }, request_id: 'req-1' });
        }
        return reply(400, { code: 14401, msg: `Create image failed with error: Image model [${body.model}] route config not found`, requestId: 'r2' });
      }
      return reply(404, {});
    },
  });
  settings.providers = [{ id: WORKBUDDY_ID, name: 'WorkBuddy AI', kind: 'workbuddy', enabled: true, baseUrl: `http://127.0.0.1:${upstream.port}`, apiKey: '', models: [], routeId: '' }];
  settings.chains = [];
  settings.workbuddy = { accounts: [{ id: 'wb-1', name: 'Test', accessToken: 'a.b.c', enabled: true, addedAt: 1 }] };
  gateway = await startGateway(0);
  base = `http://127.0.0.1:${gateway.port}`;
});
afterAll(async () => { settings.providers = savedProviders; settings.chains = savedChains; await gateway?.close(); upstream?.stop(true); });

const adminCall = async (p: string, body: unknown = {}) => { const r = await fetch(base + p, { method: 'POST', headers: { authorization: 'Bearer workbuddy-catalog-test-secret', 'content-type': 'application/json' }, body: JSON.stringify(body) }); return { status: r.status, body: (await r.json()) as any }; };
const ask = (model: string, key = settings.keys[0]?.value) => fetch(base + '/v1/chat/completions', { method: 'POST', headers: { authorization: 'Bearer ' + key, 'content-type': 'application/json' }, body: JSON.stringify({ model, messages: [{ role: 'user', content: 'Hello' }], stream: false }) });

test('import: reads the live catalog, adds the pairs and chains, and leaves out the paywalled models', async () => {
  const r = await adminCall('/admin/workbuddy/import');
  expect(r.status).toBe(200);
  expect(r.body.ok).toBe(true);
  expect(r.body.result.source).toBe('remote');
  expect(r.body.result.chains).toBe(2);
  expect(r.body.result.offered).toBe(8);
  expect(r.body.result.excluded).toHaveLength(5);
  expect([...models.keys()].filter((id) => id.startsWith(WORKBUDDY_ID + '/')).sort()).toEqual([
    'workbuddy/deepseek-v4.1-flash-credit', 'workbuddy/deepseek-v4.1-flash-free', 'workbuddy/glm-5.4', 'workbuddy/hy-image-3.5', 'workbuddy/hy4flash-free', 'workbuddy/hy4flash-free-credit', 'workbuddy/minimax-m4', 'workbuddy/step-5',
  ].sort());
  expect(models.get('workbuddy/gpt-6-pro')).toBeUndefined();
  // The image row is flagged for the images endpoint, has no free/credit twin, and is never offered to chat.
  const image = models.get('workbuddy/hy-image-3.5')!;
  expect(image.imageGen).toBe(true);
  expect(image.upstreamId).toBe('hy-image-3.5');
  const imageRow = settings.workbuddy!.catalog!.models.find((m) => m.id === 'workbuddy/hy-image-3.5')!;
  expect(imageRow.plan).toBe('image'); expect(imageRow.freeId).toBeUndefined(); expect(imageRow.twinId).toBeUndefined();
  expect((await (await fetch(base + '/v1/models', { headers: { authorization: 'Bearer ' + settings.keys[0]?.value } })).json() as any).data.some((m: any) => m.id === 'workbuddy/hy-image-3.5')).toBe(true);
  expect(workbuddyCatalog().some((m) => m.id === 'workbuddy/hy-image-3.5')).toBe(false);
  const chain = chainFor('deepseek-v4.1-flash')!;
  expect(chain.models).toEqual(['workbuddy/deepseek-v4.1-flash-free', 'workbuddy/deepseek-v4.1-flash-credit']);
  expect(settings.workbuddy!.catalog!.excluded.find((e) => e.id === 'gpt-6-pro')!.plan).toBe('premium');
  // The dashboard payload carries the catalog with each row's state.
  const state = await (await fetch(base + '/admin/workbuddy/state', { headers: { authorization: 'Bearer workbuddy-catalog-test-secret' } })).json() as any;
  expect(state.settings.catalog.models.find((m: any) => m.id === 'workbuddy/deepseek-v4.1-flash-free').plan).toBe('free');
  expect(state.settings.catalog.models.find((m: any) => m.id === 'workbuddy/deepseek-v4.1-flash-free').state).toBe('unchecked');
});

test('import: running it again changes nothing and keeps every row health', async () => {
  const before = models.get('workbuddy/glm-5.4')!;
  saveModel({ ...before, state: 'available', latency: 123, score: 77 });
  const chainId = chainFor('deepseek-v4.1-flash')!.id;
  const r = await adminCall('/admin/workbuddy/import');
  expect(r.body.result.added).toBe(0);
  expect(r.body.result.removed).toBe(0);
  expect(r.body.result.chains).toBe(2);
  expect(chainFor('deepseek-v4.1-flash')!.id).toBe(chainId);
  const after = models.get('workbuddy/glm-5.4')!;
  expect(after.state).toBe('available');
  expect(after.latency).toBe(123);
  expect(after.score).toBe(77);
});

// ---- Image generation (/v1/images/generations, /v1/images/edits) ----

const image = (path: string, body: unknown, key = settings.keys[0]?.value) => fetch(base + path, { method: 'POST', headers: { authorization: 'Bearer ' + key, 'content-type': 'application/json' }, body: JSON.stringify(body) });

test('image: the body sent upstream is the client\'s own (base64, 1024, n, the optional fields), nothing else', () => {
  expect(buildWorkbuddyImageBody('hy-image-3.5', { model: 'workbuddy/hy-image-3.5', prompt: '  a cat  ' })).toEqual({ model: 'hy-image-3.5', prompt: 'a cat', size: '1024x1024', response_format: 'b64_json', n: 1 });
  expect(buildWorkbuddyImageBody('hy-image-3.5', { prompt: 'x', size: '1536x1024', n: 9, quality: 'hd', style: 'vivid', background: 'transparent', response_format: 'url', extra: 1 })).toEqual({ model: 'hy-image-3.5', prompt: 'x', size: '1536x1024', response_format: 'b64_json', n: 4, quality: 'hd', style: 'vivid', background: 'transparent' });
  // A size that is not WxH falls back to the client's default; a bad n to 1.
  expect(buildWorkbuddyImageBody('hy-image-3.5', { prompt: 'x', size: 'big', n: 1.5 })).toMatchObject({ size: '1024x1024', n: 1 });
});

test('image: an edit carries 1-3 source images as data URLs or URLs, and refuses anything else', () => {
  const png = 'data:image/png;base64,iVBORw0KGgo=';
  const edit = buildWorkbuddyEditBody('hy-image-3.5', { prompt: 'add a hat', image: [png, 'https://x.example/a.png', png, png], input_fidelity: 'high' });
  expect(edit.image).toEqual([png, 'https://x.example/a.png', png]);           // never more than three
  expect(edit.input_fidelity).toBe('high');
  expect(buildWorkbuddyEditBody('hy-image-3.5', { prompt: 'x', image: png }).image).toEqual([png]);              // a single string is fine
  expect(buildWorkbuddyEditBody('hy-image-3.5', { prompt: 'x', image: ['not a url', 42, null, 'ftp://x/y.png'] }).image).toEqual([]);
  expect(buildWorkbuddyEditBody('hy-image-3.5', { prompt: 'x' }).image).toEqual([]);
});

test('image: a generation is answered in the OpenAI shape with the credits spent, and the account bookkeeping stays sane', async () => {
  imageCalls.length = 0;
  const before = settings.workbuddy!.accounts[0];
  const r = await image('/v1/images/generations', { model: 'workbuddy/hy-image-3.5', prompt: 'a red bicycle on a beach', size: '1024x1024', response_format: 'b64_json' });
  expect(r.status).toBe(200);
  expect(r.headers.get('content-type')).toContain('application/json');
  expect(r.headers.get('cache-control')).toBe('no-store');
  expect(r.headers.get('x-polygate-credits')).toBe('3');
  const out = await r.json() as any;
  expect(out.data).toEqual([{ b64_json: 'iVBORw0KGgo=' }, { url: 'https://cdn.example/x.png' }]);
  expect(out.usage).toEqual({ credit: 3, credits: 3 });
  expect(typeof out.created).toBe('number');
  // What went upstream: the client's own headers (JSON accept, a request id, the bearer), the routed model id, the trimmed prompt.
  expect(imageCalls).toHaveLength(1);
  expect(imageCalls[0].path).toBe('/v2/images/generations');
  expect(imageCalls[0].model).toBe('hy-image-3.5');
  expect(imageCalls[0].prompt).toBe('a red bicycle on a beach');
  expect(imageCalls[0].accept).toBe('application/json');
  expect(imageCalls[0].auth).toBe('Bearer a.b.c');
  expect(imageCalls[0].requestId).toMatch(/^[0-9a-f-]{36}$/);
  expect(imageCalls[0].image).toBeUndefined();
  // A generation is not a chat request: nothing was sent to the chat endpoint.
  expect(asked).not.toContain('hy-image-3.5');
  expect(before.status).toBe('ok');
  expect(before.lastError).toBe('');
  // The credits just spent are not in the quota figures yet: the account is marked for a re-read.
  expect(before.quotaCheckedAt).toBe(0);
});

test('image: the image model is refused on the chat endpoints, and a chat model on the image endpoint', async () => {
  const chat = await ask('workbuddy/hy-image-3.5');
  expect(chat.status).toBe(400);
  expect(((await chat.json()) as any).error.message).toMatch(/images\/generations/);
  const wrong = await image('/v1/images/generations', { model: 'workbuddy/glm-5.4', prompt: 'x' });
  expect(wrong.status).toBe(400);
  expect(((await wrong.json()) as any).error.message).toMatch(/chat model/);
  const unknown = await image('/v1/images/generations', { model: 'nope', prompt: 'x' });
  expect(unknown.status).toBe(404);
});

test('image: a request that cannot be answered is refused before any credit is spent', async () => {
  imageCalls.length = 0;
  for (const [body, msg] of [
    [{ model: 'workbuddy/hy-image-3.5' }, /prompt/],
    [{ model: 'workbuddy/hy-image-3.5', prompt: '   ' }, /prompt/],
    [{ prompt: 'x' }, /model/],
    [{ model: 'workbuddy/hy-image-3.5', prompt: 'x', image: ['garbage'] }, /image/],
  ] as const) {
    const r = await image('/v1/images/edits', body);
    expect(r.status).toBe(400);
    expect(((await r.json()) as any).error.message).toMatch(msg);
  }
  expect(imageCalls).toHaveLength(0);
});

test('image: an edit posts the source images to /v2/images/edits', async () => {
  imageCalls.length = 0;
  const png = 'data:image/png;base64,iVBORw0KGgo=';
  const r = await image('/v1/images/edits', { model: 'workbuddy/hy-image-3.5', prompt: 'put a hat on it', image: [png], size: '1024x1024' });
  expect(r.status).toBe(200);
  expect((await r.json() as any).data[0].b64_json).toBe('iVBORw0KGgo=');
  expect(imageCalls).toHaveLength(1);
  expect(imageCalls[0].path).toBe('/v2/images/edits');
  expect(imageCalls[0].image).toEqual([png]);
  expect(imageCalls[0].model).toBe('hy-image-3.5');
});

test('image: an edit also accepts OpenAI\'s multipart form (a file field named image)', async () => {
  imageCalls.length = 0;
  const form = new FormData();
  form.set('model', 'workbuddy/hy-image-3.5');
  form.set('prompt', 'multipart hat');
  form.set('image', new Blob([Buffer.from('iVBORw0KGgo=', 'base64')], { type: 'image/png' }), 'a.png');
  form.set('size', '1024x1024');
  const r = await fetch(base + '/v1/images/edits', { method: 'POST', headers: { authorization: 'Bearer ' + settings.keys[0]?.value }, body: form });
  expect(r.status).toBe(200);
  expect(imageCalls).toHaveLength(1);
  expect(imageCalls[0].path).toBe('/v2/images/edits');
  expect(imageCalls[0].model).toBe('hy-image-3.5');
  expect(imageCalls[0].prompt).toBe('multipart hat');
  expect(imageCalls[0].image).toHaveLength(1);
  expect(imageCalls[0].image![0]).toMatch(/^data:image\/png;base64,/);
  // A non-image file under the image field is refused before the call.
  const bad = new FormData(); bad.set('model', 'workbuddy/hy-image-3.5'); bad.set('prompt', 'x'); bad.set('image', new Blob(['hello'], { type: 'text/plain' }), 'a.txt');
  const refused = await fetch(base + '/v1/images/edits', { method: 'POST', headers: { authorization: 'Bearer ' + settings.keys[0]?.value }, body: bad });
  expect(refused.status).toBe(400);
  expect(imageCalls).toHaveLength(1);
});

test('image: an upstream error is passed on as is (status and body), and the account is not paused', async () => {
  const acct = settings.workbuddy!.accounts[0];
  const saved = { ...acct };
  const r = await image('/v1/images/generations', { model: 'workbuddy/hy-image-3.5', prompt: 'upstream broke' });
  expect(r.status).toBe(400);
  expect(((await r.json()) as any).code).toBe(14401);
  expect(acct.status).toBe('error');
  expect(acct.cooldownUntil).toBe(saved.cooldownUntil);           // a 14401 is not an account problem
  expect(acct.lastError).toMatch(/14401|route config/);
  Object.assign(acct, saved);
});

test('image: an account out of credits rests and the next one answers', async () => {
  const saved = settings.workbuddy!.accounts;
  settings.workbuddy = { ...settings.workbuddy!, maxRetries: 2, accounts: [
    { id: 'img-a', name: 'A', accessToken: 'tok-a', enabled: true, addedAt: 1 },
    { id: 'img-b', name: 'B', accessToken: 'tok-b', enabled: true, addedAt: 2 },
  ] };
  try {
    imageCalls.length = 0;
    // The billing fixture answers tok-a with 400 credits left (rotation drain) so it is picked first; it answers 14018.
    const r = await image('/v1/images/generations', { model: 'workbuddy/hy-image-3.5', prompt: 'credits exhausted' });
    expect(r.status).toBe(200);
    expect((await r.json() as any).usage.credit).toBe(3);
    const paths = imageCalls.map((c) => c.auth);
    expect(paths).toEqual(['Bearer tok-a', 'Bearer tok-b']);
    expect(settings.workbuddy.accounts.find((a) => a.id === 'img-a')!.status).toBe('blocked');
    expect(settings.workbuddy.accounts.find((a) => a.id === 'img-a')!.cooldownUntil).toBeGreaterThan(Date.now());
    expect(settings.workbuddy.accounts.find((a) => a.id === 'img-b')!.status).toBe('ok');
  } finally {
    settings.workbuddy!.accounts = saved;
  }
});

test('failover: a free model out of allowance moves to its credit twin without pausing the account', async () => {
  asked.length = 0; freeRefusals = 0; creditAnswers = 0;
  const acct = settings.workbuddy!.accounts[0];
  acct.cooldownUntil = 0; acct.status = 'ok'; acct.failures = 0;
  const r = await ask('deepseek-v4.1-flash');
  expect(r.status).toBe(200);
  const body = await r.json() as any;
  expect(body.choices[0].message.content).toBe('from the credit twin');
  expect(asked).toEqual(['deepseek-v4.1-flash', 'deepseek-v4.1-flash-sg']);
  expect(freeRefusals).toBe(1);
  // The account is not paused: it is the free model's allowance that ran out.
  expect(acct.cooldownUntil).toBe(0);
  expect(acct.status).not.toBe('blocked');
  // The free variant alone is paused for a while; the twin is untouched.
  const free = models.get('workbuddy/deepseek-v4.1-flash-free')!;
  const twin = models.get('workbuddy/deepseek-v4.1-flash-credit')!;
  expect(free.state).toBe('cooldown');
  // resetAt said the allowance returns in ~3 h; the pause is set to that, not to the 15-minute default.
  expect(free.cooldownUntil).toBeGreaterThan(Date.now() + 2.9 * 3600_000);
  expect(free.cooldownUntil).toBeLessThan(Date.now() + 3.1 * 3600_000);
  expect(/quota code 6004/.test(free.error)).toBe(true);
  expect(twin.state).toBe('available');
});

test('failover: while the free variant is paused the chain goes straight to the twin', async () => {
  asked.length = 0;
  const r = await ask('deepseek-v4.1-flash');
  expect(r.status).toBe(200);
  expect(asked).toEqual(['deepseek-v4.1-flash-sg']);
});

test('failover: the free variant alone never spends credits — it refuses instead of moving to the twin', async () => {
  asked.length = 0;
  models.get('workbuddy/deepseek-v4.1-flash-free')!.cooldownUntil = 0;
  models.get('workbuddy/deepseek-v4.1-flash-free')!.state = 'unchecked';
  const r = await ask('workbuddy/deepseek-v4.1-flash-free');
  expect(r.status).toBe(429);
  const body = await r.json() as any;
  expect(/quota code 6004/.test(body.error.message)).toBe(true);
  // Nothing else was asked: the twin, which would have cost credits, was not.
  expect(asked).toEqual(['deepseek-v4.1-flash']);
});

test('failover: the model-limit refusal is marked as this model\'s own allowance, so the gateway can move on', async () => {
  const { modelLimitResponse } = await import('../backend/workbuddy');
  const res = modelLimitResponse(models.get('workbuddy/deepseek-v4.1-flash-free')!, 6004, '{"code":6004}');
  expect(res.status).toBe(429);
  expect(res.headers.get('x-polygate-limit-scope')).toBe('model');
  // No resetAt in the body: the default pause is a quarter of an hour.
  expect(res.headers.get('retry-after')).toBe('900');
  expect((await res.json() as any).error.type).toBe('rate_limit_error');

  // The body WorkBuddy sent live (2026-12-13) carries resetAt; the pause then lasts exactly until then.
  const at = Date.now() + 2 * 3600_000;
  const live = JSON.stringify({ code: 6004, msg: 'usage exceeds frequency limit, but don\'t worry, your usage will reset at 2026-12-14 07:19:17 UTC+8, alternatively, you can switch to the other models to continue using it.', requestId: '51487e4f-139f-4c75-b91a-182c015599d3', resetAt: at, extra: { resetAt: at } });
  const { workbuddyResetAt } = await import('../backend/workbuddy');
  expect(workbuddyResetAt(live)).toBe(at);
  expect(workbuddyResetAt('{"code":6004}')).toBeUndefined();
  expect(workbuddyResetAt('not json')).toBeUndefined();
  // A reset time in the past (or absurdly far away) is ignored rather than pausing the model for ever.
  expect(workbuddyResetAt(JSON.stringify({ code: 6004, resetAt: Date.now() - 1000 }))).toBeUndefined();
  expect(workbuddyResetAt(JSON.stringify({ code: 6004, resetAt: Date.now() + 30 * 86_400_000 }))).toBeUndefined();
  // The live answer carried resetAt in unix SECONDS (1797203957 = 2026-12-14 02:39:17Z); it is read as such,
  // while a 13-digit value is milliseconds.
  expect(workbuddyResetAt(JSON.stringify({ code: 6004, resetAt: 1797203957 }), Date.parse('2026-12-13T06:00:00Z'))).toBe(1797203957_000);
  expect(workbuddyResetAt(JSON.stringify({ code: 6004, resetAt: '1797203957' }), Date.parse('2026-12-13T06:00:00Z'))).toBe(1797203957_000);
  expect(workbuddyResetAt(JSON.stringify({ code: 6004, resetAt: 1797203957_000 }), Date.parse('2026-12-13T06:00:00Z'))).toBe(1797203957_000);
  const timed = modelLimitResponse(models.get('workbuddy/deepseek-v4.1-flash-free')!, 6004, live, workbuddyResetAt(live));
  const wait = Number(timed.headers.get('retry-after'));
  expect(wait).toBeGreaterThan(7100);
  expect(wait).toBeLessThanOrEqual(7200);
  expect(/paused until /.test((await timed.json() as any).error.message)).toBe(true);
});

test('failover: the credit variant alone goes straight to credits', async () => {
  asked.length = 0;
  const r = await ask('workbuddy/deepseek-v4.1-flash-credit');
  expect(r.status).toBe(200);
  expect(asked).toEqual(['deepseek-v4.1-flash-sg']);
});

test('failover: an account out of credits is paused', async () => {
  const acct = settings.workbuddy!.accounts[0];
  Object.assign(acct, { cooldownUntil: 0, status: 'ok' });
  const glm = models.get('workbuddy/glm-5.4')!;
  glm.cooldownUntil = 0; glm.state = 'unchecked';
  const r = await ask('workbuddy/glm-5.4');
  expect(r.status).toBe(429);
  expect(acct.status).toBe('blocked');
  expect(acct.cooldownUntil).toBeGreaterThan(Date.now());
  Object.assign(acct, { cooldownUntil: 0, status: 'ok' });
});

test('failover: a model WorkBuddy lists but does not serve (11102) is retired, and the account stays fine', async () => {
  asked.length = 0;
  const acct = settings.workbuddy!.accounts[0];
  Object.assign(acct, { cooldownUntil: 0, status: 'ok', failures: 0 });
  const free = models.get('workbuddy/hy4flash-free')!;
  free.cooldownUntil = 0; free.state = 'unchecked';
  const twin = models.get('workbuddy/hy4flash-free-credit')!;
  twin.cooldownUntil = 0; twin.state = 'unchecked';
  const r = await ask('workbuddy/hy4flash-free');
  // 404 to the client (the model does not exist upstream), nothing else asked, the account untouched.
  expect(r.status).toBe(404);
  expect(/11102/.test(((await r.json() as any).error).message)).toBe(true);
  expect(asked).toEqual(['hy4flash-free']);
  expect(acct.status).toBe('ok');
  expect(acct.cooldownUntil).toBe(0);
  expect((free as { state: string }).state).toBe('unavailable');
  expect((twin as { state: string }).state).toBe('unchecked');
});

test('discover: WorkBuddy with no import yet is not a broken catalog', async () => {
  const saved = settings.workbuddy!.catalog;
  delete settings.workbuddy!.catalog;
  // A workbuddy provider with nothing imported lists no models and raises no catalog error.
  const { discover } = await import('../backend/providers');
  await discover(WORKBUDDY_ID);
  expect(catalogProblems().some((c) => c.providerId === WORKBUDDY_ID)).toBe(false);
  settings.workbuddy!.catalog = saved;
});

// ---- Rotation: how the next request picks an account from the pool. ----
const ROTATION_SECRET = 'Bearer workbuddy-catalog-test-secret';
type Acct = NonNullable<typeof settings.workbuddy>['accounts'][number];
const threeAccounts = (): Acct[] => [
  { id: 'wb-a', name: 'A', accessToken: 'tok-a', enabled: true, addedAt: 1, lastUsed: 0, quotaRemaining: 400, quotaResetAt: Date.now() + 1 * 3600_000 },
  { id: 'wb-b', name: 'B', accessToken: 'tok-b', enabled: true, addedAt: 2, lastUsed: 0, quotaRemaining: 900, quotaResetAt: Date.now() + 5 * 3600_000 },
  { id: 'wb-c', name: 'C', accessToken: 'tok-c', enabled: true, addedAt: 3, lastUsed: 0, quotaRemaining: 100, quotaResetAt: Date.now() + 5 * 3600_000 },
];
const setRotation = async (rotation: string, singleActiveId?: string) => {
  const r = await adminCall('/admin/workbuddy/settings', singleActiveId === undefined ? { rotation } : { rotation, singleActiveId });
  expect(r.status).toBe(200);
  return r.body.settings as { rotation: string; singleActiveId: string };
};
const pickFor = async (session: string) => {
  askedAuth.length = 0;
  const r = await fetch(base + '/v1/chat/completions', { method: 'POST', headers: { authorization: 'Bearer ' + settings.keys[0]?.value, 'content-type': 'application/json', 'x-session-id': session }, body: JSON.stringify({ model: 'workbuddy/deepseek-v4.1-flash-credit', messages: [{ role: 'user', content: 'hi' }], stream: false }) });
  await r.text();
  expect(askedAuth.length).toBe(1);
  return askedAuth[0];
};

test('rotation: drain nearest-reset spends the account whose quota returns soonest, then the one with the least left', async () => {
  settings.workbuddy!.accounts = threeAccounts();
  const saved = settings.workbuddy!.rotation;
  expect(await setRotation('drain')).toMatchObject({ rotation: 'drain', singleActiveId: '' });
  // A resets first; B and C reset together, C has less left, so C goes before B.
  // quotaCheckedAt is "now", so the background refresh (the fake billing page would reset these figures) leaves them alone.
  for (const a of settings.workbuddy!.accounts) a.quotaCheckedAt = Date.now();
  expect(await pickFor('rot-drain-1')).toBe('Bearer tok-a');
  expect(await pickFor('rot-drain-2')).toBe('Bearer tok-a');   // still A: nearest reset wins over lastUsed
  settings.workbuddy!.accounts[0].quotaResetAt = Date.now() + 9 * 3600_000; settings.workbuddy!.accounts[0].quotaCheckedAt = Date.now();
  expect(await pickFor('rot-drain-3')).toBe('Bearer tok-c');
  settings.workbuddy!.accounts[2].quotaResetAt = Date.now() + 9 * 3600_000; settings.workbuddy!.accounts[2].quotaCheckedAt = Date.now();
  expect(await pickFor('rot-drain-4')).toBe('Bearer tok-b');
  settings.workbuddy!.rotation = saved;
});

test('rotation: quota-aware always picks the most remaining', async () => {
  settings.workbuddy!.accounts = threeAccounts();
  const saved = settings.workbuddy!.rotation;
  await setRotation('quota');
  expect(await pickFor('rot-quota-1')).toBe('Bearer tok-b');
  expect(await pickFor('rot-quota-2')).toBe('Bearer tok-b');
  settings.workbuddy!.accounts[1].quotaRemaining = 10;
  expect(await pickFor('rot-quota-3')).toBe('Bearer tok-a');
  settings.workbuddy!.rotation = saved;
});

test('rotation: least in-flight goes to the account with the fewest running streams and releases when done', async () => {
  settings.workbuddy!.accounts = threeAccounts();
  const saved = settings.workbuddy!.rotation;
  await setRotation('inflight');
  expect(await pickFor('rot-inflight-1')).toBe('Bearer tok-a');
  expect(await pickFor('rot-inflight-2')).toBe('Bearer tok-b');
  expect(await pickFor('rot-inflight-3')).toBe('Bearer tok-c');
  // All released: the next one starts again from the idlest (all 0 → lastUsed, A was used longest ago).
  expect(await pickFor('rot-inflight-4')).toBe('Bearer tok-a');
  settings.workbuddy!.rotation = saved;
});

test('rotation: least recently used rotates by idle time', async () => {
  settings.workbuddy!.accounts = threeAccounts();
  const saved = settings.workbuddy!.rotation;
  await setRotation('lru');
  expect(await pickFor('rot-lru-1')).toBe('Bearer tok-a');
  settings.workbuddy!.accounts[0].lastUsed = Date.now();
  expect(await pickFor('rot-lru-2')).toBe('Bearer tok-b');
  settings.workbuddy!.accounts[1].lastUsed = Date.now();
  expect(await pickFor('rot-lru-3')).toBe('Bearer tok-c');
  settings.workbuddy!.rotation = saved;
});

test('rotation: strict round-robin cycles in a fixed order whatever the state, and skips one that is paused', async () => {
  settings.workbuddy!.accounts = threeAccounts();
  const saved = { rotation: settings.workbuddy!.rotation, cursor: settings.workbuddy!.rrCursor };
  await setRotation('rr');
  // The cursor names the account that goes NEXT; start it at A.
  settings.workbuddy!.rrCursor = 'wb-a';
  expect(await pickFor('rot-rr-1')).toBe('Bearer tok-a');
  expect(settings.workbuddy!.rrCursor).toBe('wb-b');
  expect(await pickFor('rot-rr-2')).toBe('Bearer tok-b');
  expect(await pickFor('rot-rr-3')).toBe('Bearer tok-c');
  expect(await pickFor('rot-rr-4')).toBe('Bearer tok-a');
  // B is paused: the order stays A, (B skipped), C.
  settings.workbuddy!.accounts[1].cooldownUntil = Date.now() + 60_000;
  settings.workbuddy!.rrCursor = 'wb-a';
  expect(await pickFor('rot-rr-5')).toBe('Bearer tok-a');
  expect(await pickFor('rot-rr-6')).toBe('Bearer tok-c');
  expect(settings.workbuddy!.rrCursor).toBe('wb-a');
  settings.workbuddy!.accounts[1].cooldownUntil = 0;
  settings.workbuddy!.rotation = saved.rotation; settings.workbuddy!.rrCursor = saved.cursor;
});

test('rotation: single active answers alone even when the strategy would pick another, and switching it off restores the pool', async () => {
  settings.workbuddy!.accounts = threeAccounts();
  const saved = { rotation: settings.workbuddy!.rotation, single: settings.workbuddy!.singleActiveId };
  // quota-aware would pick B (most remaining); single active C wins instead.
  expect(await setRotation('quota', 'wb-c')).toMatchObject({ rotation: 'quota', singleActiveId: 'wb-c' });
  expect(await pickFor('rot-single-1')).toBe('Bearer tok-c');
  expect(await pickFor('rot-single-2')).toBe('Bearer tok-c');
  // A paused single active account is not silently replaced by another one: the request fails over only through retries.
  settings.workbuddy!.accounts[2].cooldownUntil = Date.now() + 60_000;
  const r = await adminCall('/admin/workbuddy/settings', { singleActiveId: 'wb-c' });
  expect(r.status).toBe(200);
  expect(settings.workbuddy!.accounts[2].cooldownUntil).toBeUndefined();
  // An unknown strategy or account is refused.
  expect((await adminCall('/admin/workbuddy/settings', { rotation: 'random' })).status).toBe(400);
  expect((await adminCall('/admin/workbuddy/settings', { singleActiveId: 'wb-nope' })).status).toBe(404);
  // Off again: the pool is back and quota-aware picks B.
  expect(await setRotation('quota', '')).toMatchObject({ singleActiveId: '' });
  expect(await pickFor('rot-single-3')).toBe('Bearer tok-b');
  settings.workbuddy!.rotation = saved.rotation; settings.workbuddy!.singleActiveId = saved.single;
});

test('rotation: a removed account is dropped from single active and from the round-robin cursor', async () => {
  settings.workbuddy!.accounts = threeAccounts();
  await setRotation('rr', 'wb-b');
  settings.workbuddy!.rrCursor = 'wb-b';
  const { removeWorkbuddyAccount } = await import('../backend/workbuddy');
  removeWorkbuddyAccount('wb-b');
  expect(settings.workbuddy!.singleActiveId).toBeUndefined();
  expect(settings.workbuddy!.rrCursor).toBeUndefined();
  // The dashboard payload names the strategy as Polygate reads it (an unknown one reads as the default).
  settings.workbuddy!.rotation = 'nope' as any;
  const state = await (await fetch(base + '/admin/workbuddy/state', { headers: { authorization: ROTATION_SECRET } })).json() as any;
  expect(state.settings.rotation).toBe('drain');
  delete settings.workbuddy!.rotation;
});

// ---- Daily keep-alive: one tiny request per account not used today, on by default. ----
const KA_STATE = async () => (await (await fetch(base + '/admin/workbuddy/state', { headers: { authorization: ROTATION_SECRET } })).json() as any).settings;

test('keep-alive: on by default, pings every idle account once, leaves used and disabled ones alone, and never spends credits', async () => {
  const { workbuddyKeepAliveTick, utcDayOf, KEEP_ALIVE_MODEL } = await import('../backend/workbuddy');
  expect(utcDayOf(0)).toBe('1970-01-01');
  const saved = settings.workbuddy!;
  const now = Date.now();
  const today = utcDayOf(now);
  // A: idle today (ping). B: already used today by a real request (no ping). C: disabled (no ping). D: pinged ok earlier today (no repeat).
  settings.workbuddy = { accounts: [
    { id: 'ka-a', name: 'KA A', accessToken: 'tok-ka-a', enabled: true, addedAt: 1, lastUsed: now - 26 * 3600_000 },
    { id: 'ka-b', name: 'KA B', accessToken: 'tok-ka-b', enabled: true, addedAt: 2, lastUsed: now - 5 * 60_000 },
    { id: 'ka-c', name: 'KA C', accessToken: 'tok-ka-c', enabled: false, addedAt: 3, lastUsed: 0 },
    { id: 'ka-d', name: 'KA D', accessToken: 'tok-ka-d', enabled: true, addedAt: 4, lastUsed: now - 30 * 3600_000, keepAliveDay: today, keepAliveStatus: 'ok' },
  ] };
  pings.length = 0; pingAuth = undefined; pingDown = false;
  expect((await KA_STATE()).keepAlive).toBe(true);
  const sent = await workbuddyKeepAliveTick(now);
  expect(sent.map((s) => [s.accountId, s.ok])).toEqual([['ka-a', true]]);
  // The request WorkBuddy counts: stream, system first, 8 tokens at most, on the free model, with that account's token.
  expect(pings).toHaveLength(1);
  expect(pings[0]).toMatchObject({ auth: 'Bearer tok-ka-a', first: 'system', stream: true, maxTokens: 8 });
  const a = settings.workbuddy!.accounts[0];
  expect(a.keepAliveDay).toBe(today); expect(a.keepAliveStatus).toBe('ok'); expect(a.keepAliveAt).toBe(now);
  expect(a.lastUsed).toBe(now - 26 * 3600_000); // a ping is not a use: the rotation order does not move because of it
  // Pinging again the same day does nothing.
  expect(await workbuddyKeepAliveTick(now + 60_000)).toEqual([]);
  expect(pings).toHaveLength(1);
  expect(settings.workbuddy!.accounts[2].keepAliveDay).toBeUndefined();
  expect(settings.workbuddy!.accounts[1].keepAliveDay).toBeUndefined();
  expect(KEEP_ALIVE_MODEL).toBe('hy4flash-free');
  settings.workbuddy = saved;
});

test('keep-alive: a failed ping is retried on a later tick of the same day and never marks the account failed', async () => {
  const { workbuddyKeepAliveTick } = await import('../backend/workbuddy');
  const saved = settings.workbuddy!;
  const now = Date.now();
  settings.workbuddy = { accounts: [{ id: 'ka-e', name: 'KA E', accessToken: 'tok-ka-e', enabled: true, addedAt: 1, lastUsed: 0 }] };
  pings.length = 0; pingDown = true;
  expect(await workbuddyKeepAliveTick(now)).toEqual([{ accountId: 'ka-e', ok: false, note: 'server busy' }]);
  const e = settings.workbuddy!.accounts[0];
  expect(e.keepAliveStatus).toBe('failed'); expect(e.keepAliveDay).toBeUndefined();
  // The ping's failure is not the account's: nothing here may pause it or count as an error.
  expect(e.status).toBeUndefined(); expect(e.failures).toBeUndefined(); expect(e.cooldownUntil).toBeUndefined();
  // Same day, next tick: tried again, and this time it works.
  pingDown = false;
  expect((await workbuddyKeepAliveTick(now + 10 * 60_000)).map((s) => s.ok)).toEqual([true]);
  expect(pings).toHaveLength(2);
  expect(settings.workbuddy!.accounts[0].keepAliveStatus).toBe('ok');
  expect(settings.workbuddy!.accounts[0].keepAliveDay).toBe((await import('../backend/workbuddy')).utcDayOf(now));
  settings.workbuddy = saved;
});

test('keep-alive: a dead token is reported, the account keeps answering with its last error, and the dashboard shows it', async () => {
  const { workbuddyKeepAliveTick } = await import('../backend/workbuddy');
  const saved = settings.workbuddy!;
  const now = Date.now();
  settings.workbuddy = { accounts: [{ id: 'ka-f', name: 'KA F', accessToken: 'tok-ka-f', enabled: true, addedAt: 1, lastUsed: 0 }] };
  pings.length = 0; pingAuth = 'fail';
  const [r] = await workbuddyKeepAliveTick(now);
  expect(r.ok).toBe(false); expect(r.note).toMatch(/token expired|HTTP 401/);
  const f = settings.workbuddy!.accounts[0];
  expect(f.keepAliveStatus).toBe('failed'); expect(f.status).toBeUndefined(); expect(f.cooldownUntil).toBeUndefined();
  // The dashboard payload carries what the user needs to see it.
  const state = await (await fetch(base + '/admin/workbuddy/state', { headers: { authorization: ROTATION_SECRET } })).json() as any;
  const pub = state.settings.accounts.find((x: any) => x.id === 'ka-f');
  expect(pub.keepAliveStatus).toBe('failed'); expect(pub.keepAliveAt).toBe(now);
  pingAuth = undefined;
  settings.workbuddy = saved;
});

test('keep-alive: switched off, nothing is sent; switched on again from the dashboard, the daily pass resumes', async () => {
  const { workbuddyKeepAliveTick } = await import('../backend/workbuddy');
  const saved = settings.workbuddy!;
  const now = Date.now();
  settings.workbuddy = { accounts: [{ id: 'ka-g', name: 'KA G', accessToken: 'tok-ka-g', enabled: true, addedAt: 1, lastUsed: 0 }] };
  // Off through the dashboard.
  const off = await adminCall('/admin/workbuddy/settings', { keepAlive: false });
  expect(off.status).toBe(200); expect(off.body.settings.keepAlive).toBe(false);
  pings.length = 0;
  expect(await workbuddyKeepAliveTick(now)).toEqual([]);
  expect(pings).toHaveLength(0);
  // "Keep alive now" does nothing while it is off either.
  const now1 = await adminCall('/admin/workbuddy/keepalive');
  expect(now1.status).toBe(200); expect(now1.body.sent).toEqual([]); expect(pings).toHaveLength(0);
  // On again: the next pass pings the idle account, and "Keep alive now" pings right away.
  const on = await adminCall('/admin/workbuddy/settings', { keepAlive: true });
  expect(on.body.settings.keepAlive).toBe(true);
  const now2 = await adminCall('/admin/workbuddy/keepalive');
  expect(now2.body.sent.map((s: any) => [s.accountId, s.ok])).toEqual([['ka-g', true]]);
  expect(pings).toHaveLength(1);
  expect(settings.workbuddy!.accounts[0].keepAliveStatus).toBe('ok');
  settings.workbuddy = saved;
});

// ---- Export / Import / Refresh Quotas: the Z.ai toolbar, for WorkBuddy. ----
test('export: one account and all of them come back as share bundles with only the sign-in credentials, never cached', async () => {
  const { exportWorkbuddyAccount, exportAllWorkbuddyAccounts } = await import('../backend/workbuddy');
  const saved = settings.workbuddy!;
  settings.workbuddy = { accounts: [
    { id: 'ex-1', name: 'EX One', uid: 'uid-1', uin: 'uin-1', accessToken: 'tok-ex-1-aaaaaaaaaaaa', refreshToken: 'ref-1', expiresAt: Date.now() + 3600_000, enabled: true, addedAt: 1, source: 'oauth', quotaRemaining: 42, quotaSummary: '42 / 790 left', status: 'ok' },
    { id: 'ex-2', name: 'EX Two', accessToken: 'tok-ex-2-bbbbbbbbbbbb', enabled: false, addedAt: 2, source: 'manual', status: 'error', lastError: 'boom' },
  ] };
  const one = exportWorkbuddyAccount('ex-1')!;
  expect(one).toMatchObject({ format: 'polygate-workbuddy-account', version: 1, account_id: 'ex-1', name: 'EX One', uid: 'uid-1', uin: 'uin-1', access_token: 'tok-ex-1-aaaaaaaaaaaa', refresh_token: 'ref-1', source: 'oauth', enabled: true });
  expect(typeof one.expires_at_ms).toBe('number');
  // Usage bookkeeping and health are not shared: they belong to this install.
  expect(one).not.toHaveProperty('quotaRemaining'); expect(one).not.toHaveProperty('status'); expect(one).not.toHaveProperty('quotaSummary');
  // No refresh token: the key is left out rather than sent empty.
  const two = exportWorkbuddyAccount('ex-2')!;
  expect(two).not.toHaveProperty('refresh_token'); expect(two).not.toHaveProperty('expires_at_ms');
  expect(two.enabled).toBe(false);
  expect(exportWorkbuddyAccount('nope')).toBeUndefined();
  const all = exportAllWorkbuddyAccounts();
  expect(all).toMatchObject({ format: 'polygate-workbuddy-accounts', version: 1 });
  expect(all.accounts.map((a) => a!.account_id)).toEqual(['ex-1', 'ex-2']);
  expect(typeof all.exported_at).toBe('string');
  // Through the dashboard: same shape, and the response may not be cached anywhere.
  const r1 = await fetch(base + '/admin/workbuddy/export', { method: 'POST', headers: { authorization: ROTATION_SECRET, 'content-type': 'application/json' }, body: JSON.stringify({ id: 'ex-1' }) });
  expect(r1.status).toBe(200); expect(r1.headers.get('cache-control')).toMatch(/^no-store/);
  expect(((await r1.json()) as any).access_token).toBe('tok-ex-1-aaaaaaaaaaaa');
  const r2 = await fetch(base + '/admin/workbuddy/export-all', { method: 'POST', headers: { authorization: ROTATION_SECRET, 'content-type': 'application/json' }, body: '{}' });
  expect(r2.status).toBe(200); expect(r2.headers.get('cache-control')).toMatch(/^no-store/);
  expect(((await r2.json()) as any).accounts).toHaveLength(2);
  const r3 = await fetch(base + '/admin/workbuddy/export', { method: 'POST', headers: { authorization: ROTATION_SECRET, 'content-type': 'application/json' }, body: JSON.stringify({ id: 'ghost' }) });
  expect(r3.status).toBe(404);
  settings.workbuddy = saved;
});

test('import: a bundle (one, all, or a bare array) adds new accounts, refreshes known ones, and reports bad entries without stopping', async () => {
  const saved = settings.workbuddy!;
  settings.workbuddy = { accounts: [{ id: 'im-1', name: 'IM One', uid: 'uid-im-1', accessToken: 'tok-im-1-oldoldoldold', enabled: false, addedAt: 1 }] };
  const one = { format: 'polygate-workbuddy-account', version: 1, account_id: 'im-1', name: 'IM One', uid: 'uid-im-1', access_token: 'tok-im-1-newnewnewnew', refresh_token: 'ref-im-1', enabled: true };
  const fresh = { format: 'polygate-workbuddy-account', version: 1, name: 'IM Fresh', uid: 'uid-im-2', access_token: 'Bearer tok-im-2-cccccccccccc', enabled: false };
  const doc = { format: 'polygate-workbuddy-accounts', version: 1, exported_at: new Date().toISOString(), accounts: [one, fresh, { format: 'autozcoder-account', access_token: 'tok-zzz-dddddddddddd' }, { name: 'no token' }, 'not an account'] };
  const r = await adminCall('/admin/workbuddy/import-bundle', { bundle: doc });
  expect(r.status).toBe(200);
  expect(r.body.imported).toBe(1); expect(r.body.updated).toBe(1);
  expect(r.body.failed.map((f: any) => f.index)).toEqual([2, 3, 4]);
  expect(r.body.failed[0].error).toMatch(/not a WorkBuddy account/);
  expect(r.body.failed[1].error).toMatch(/no WorkBuddy access token/);
  expect(r.body.failed[2].error).toMatch(/is not an account/);
  const accs = r.body.settings.accounts;
  // Known account (same uid): the token is replaced, the refresh token is set, and the sender's on/off switch is honoured.
  const im1 = accs.find((a: any) => a.uid === 'uid-im-1');
  expect(im1.id).toBe('im-1'); expect(im1.enabled).toBe(true); expect(im1.hasRefresh).toBe(true);
  expect(settings.workbuddy!.accounts[0].accessToken).toBe('tok-im-1-newnewnewnew');
  // New account: the "Bearer " prefix is dropped, and it arrives switched off because the sender had it off.
  const im2 = accs.find((a: any) => a.uid === 'uid-im-2');
  expect(im2).toBeTruthy(); expect(im2.enabled).toBe(false); expect(im2.source).toBe('oauth');
  expect(settings.workbuddy!.accounts.find((a) => a.uid === 'uid-im-2')!.accessToken).toBe('tok-im-2-cccccccccccc');
  expect(accs).toHaveLength(2);
  // The response carries the account list for the table, and a bundle with nothing new simply updates nothing.
  expect(Array.isArray(r.body.accounts)).toBe(true);
  const again = await adminCall('/admin/workbuddy/import-bundle', { bundle: one });
  expect(again.body.imported).toBe(0); expect(again.body.updated).toBe(1); expect(again.body.settings.accounts).toHaveLength(2);
  // A bare array and a bare single account are accepted too.
  const bare = await adminCall('/admin/workbuddy/import-bundle', { bundle: [{ uid: 'uid-im-3', access_token: 'tok-im-3-eeeeeeeeeeee' }] });
  expect(bare.body.imported).toBe(1);
  const single = await adminCall('/admin/workbuddy/import-bundle', { bundle: { uid: 'uid-im-3', access_token: 'tok-im-3-ffffffffff', name: 'Renamed' } });
  expect(single.body.updated).toBe(1); expect(single.body.settings.accounts.find((a: any) => a.uid === 'uid-im-3').name).toBe('Renamed');
  settings.workbuddy = saved;
});

test('refresh-all: reads every enabled account balance, blocks an empty one, keeps a refused one as it was, and skips disabled ones', async () => {
  const saved = settings.workbuddy!;
  settings.workbuddy = { accounts: [
    { id: 'rq-a', name: 'RQ A', accessToken: 'tok-rq-a', enabled: true, addedAt: 1, status: 'blocked', cooldownUntil: Date.now() + 60_000, lastError: 'No credits remaining (old)' },
    { id: 'rq-b', name: 'RQ B', accessToken: 'tok-ka-b', enabled: true, addedAt: 2 },
    { id: 'rq-c', name: 'RQ C', accessToken: 'tok-dead', enabled: true, addedAt: 3, status: 'ok', quotaRemaining: 7, quotaSummary: '7 / 790 left' },
    { id: 'rq-d', name: 'RQ D', accessToken: 'tok-rq-d', enabled: false, addedAt: 4 },
  ] };
  billingCalls.length = 0; pings.length = 0;
  const r = await adminCall('/admin/workbuddy/refresh-all');
  expect(r.status).toBe(200);
  expect(r.body.ok).toBe(2); expect(r.body.failed).toBe(1); expect(r.body.failedNames).toEqual(['RQ C']);
  // Only enabled accounts were asked, and no chat was sent for any of them.
  expect(billingCalls.sort()).toEqual(['Bearer tok-dead', 'Bearer tok-ka-b', 'Bearer tok-rq-a']);
  expect(pings).toHaveLength(0);
  const accs = r.body.settings.accounts;
  const a = accs.find((x: any) => x.id === 'rq-a');
  // 500 left again, and the block is lifted since the balance is back and nothing else is wrong.
  expect(a.quotaRemaining).toBe(500); expect(a.quotaSummary).toBe('500 / 790 left'); expect(a.status).toBe('ok'); expect(a.cooldownUntil).toBe(0); expect(a.lastError).toBe('');
  expect(a.quotaResetAt).toBeGreaterThan(Date.now());
  const b = accs.find((x: any) => x.id === 'rq-b');
  expect(b.quotaRemaining).toBe(0); expect(b.status).toBe('blocked'); expect(b.lastError).toMatch(/No credits remaining/); expect(b.cooldownUntil).toBeGreaterThan(Date.now());
  // Refused: the last known figures stay, the account is marked as erroring so the user sees it.
  const c = accs.find((x: any) => x.id === 'rq-c');
  expect(c.quotaRemaining).toBe(7); expect(c.status).toBe('error'); expect(c.lastError).toMatch(/Unauthorized/);
  const d = accs.find((x: any) => x.id === 'rq-d');
  expect(d.quotaCheckedAt).toBe(0);
  settings.workbuddy = saved;
});
