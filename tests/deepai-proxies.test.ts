import { afterAll, afterEach, expect, test } from 'bun:test';
import { existsSync, readFileSync } from 'node:fs';
import net from 'node:net';
import { DEEPAI_BASE, DEEPAI_ID, settings } from '../backend/state';
import { DEEPAI_PROXY_SOURCES, PROXY_SOURCES } from '../backend/proxy-sources';
import { addVerified, removeProxies } from '../backend/proxy-engine';
import {
  __resetDeepaiProxiesForTest,
  classifyDeepaiCleanRouteResponse,
  clearDeepaiCleanProxies,
  DEEPAI_CLEAN_PROXIES_FILE,
  DEEPAI_CLEAN_ROUTE_ID,
  deepaiCleanProxies,
  isCleanRouteNonProxyError,
  pickDeepaiCleanProxy,
  probeDeepaiProxy,
  probeDeepaiProxyChat,
  removeDeepaiCleanProxy,
  retestDeepaiCleanProxies,
  startDeepaiFixRouting,
  testDeepaiProxyModel,
  waitForDeepaiFixRouting,
} from '../backend/providers/deepai/proxies';
import { backupChain, describeRoutes, viaDeepaiCleanPool } from '../backend/transport';
import type { Candidate } from '../backend/proxy-engine';
import type { DeepaiAccount } from '../backend/types';

const saved = {
  providers: structuredClone(settings.providers),
  routes: structuredClone(settings.routes),
  deepai: settings.deepai ? structuredClone(settings.deepai) : undefined,
  routeId: settings.routeId,
};

function restoreSettings() {
  settings.providers = structuredClone(saved.providers);
  settings.routes = structuredClone(saved.routes);
  settings.deepai = saved.deepai ? structuredClone(saved.deepai) : undefined;
  settings.routeId = saved.routeId;
}

const cleanServers: net.Server[] = [];

function listenHttpMock(handler: (reqLine: string, headers: Record<string, string>, socket: net.Socket) => void): Promise<number> {
  return new Promise(resolve => {
    const server = net.createServer(socket => {
      let buf = Buffer.alloc(0);
      socket.on('data', (chunk: Buffer | string) => {
        buf = Buffer.concat([buf, typeof chunk === 'string' ? Buffer.from(chunk) : chunk]);
        const end = buf.indexOf('\r\n\r\n');
        if (end < 0) return;
        const rawHead = buf.subarray(0, end).toString('latin1');
        const lines = rawHead.split('\r\n');
        const reqLine = lines[0] || '';
        const headers: Record<string, string> = {};
        for (const line of lines.slice(1)) {
          const i = line.indexOf(':');
          if (i > 0) headers[line.slice(0, i).trim().toLowerCase()] = line.slice(i + 1).trim();
        }
        handler(reqLine, headers, socket);
      });
    });
    cleanServers.push(server);
    server.listen(0, '127.0.0.1', () => {
      resolve((server.address() as net.AddressInfo).port);
    });
  });
}

function listenConnectProxy(targetHost: string, targetPort: number, behavior: 'tunnel' | 'refuse' | 'direct-html' = 'tunnel'): Promise<number> {
  return new Promise(resolve => {
    const server = net.createServer(client => {
      let buf = Buffer.alloc(0);
      const onData = (chunk: Buffer) => {
        buf = Buffer.concat([buf, chunk]);
        const end = buf.indexOf('\r\n\r\n');
        if (end < 0) return;
        client.off('data', onData);
        const rawHead = buf.subarray(0, end).toString('latin1');
        const isConnect = /^CONNECT\s+/i.test(rawHead);
        if (behavior === 'refuse') {
          client.end('HTTP/1.1 502 Bad Gateway\r\nConnection: close\r\n\r\n');
          return;
        }
        if (behavior === 'direct-html') {
          const html = '<!doctype html><html><title>403 Forbidden</title></html>';
          const reply = () => {
            client.end(`HTTP/1.1 403 Forbidden\r\nContent-Type: text/html\r\nContent-Length: ${Buffer.byteLength(html)}\r\nConnection: close\r\n\r\n${html}`);
          };
          if (isConnect) {
            client.write('HTTP/1.1 200 Connection Established\r\n\r\n');
            client.once('data', reply);
          } else {
            reply();
          }
          return;
        }
        const upstream = net.connect({ host: targetHost, port: targetPort }, () => {
          if (isConnect) {
            client.write('HTTP/1.1 200 Connection Established\r\n\r\n');
            const rest = buf.subarray(end + 4);
            if (rest.length) upstream.write(rest);
          } else {
            upstream.write(buf);
          }
          client.pipe(upstream);
          upstream.pipe(client);
        });
        upstream.on('error', () => client.destroy());
        client.on('error', () => upstream.destroy());
      };
      client.on('data', onData);
    });
    cleanServers.push(server);
    server.listen(0, '127.0.0.1', () => {
      resolve((server.address() as net.AddressInfo).port);
    });
  });
}

afterEach(() => {
  __resetDeepaiProxiesForTest({ clearFile: true });
  restoreSettings();
});

afterAll(() => {
  while (cleanServers.length) {
    try { cleanServers.pop()?.close(); } catch { /* ignore */ }
  }
  __resetDeepaiProxiesForTest({ clearFile: true });
  restoreSettings();
});

test('PROXY_SOURCES is deduplicated and includes all 17 curated DeepAI proxy sources', () => {
  const urls = PROXY_SOURCES.map(([, u]) => u);
  expect(new Set(urls).size).toBe(urls.length);
  expect(DEEPAI_PROXY_SOURCES.length).toBe(17);
  for (const [, u] of DEEPAI_PROXY_SOURCES) {
    expect(urls).toContain(u);
  }
});

test('classifyDeepaiCleanRouteResponse distinguishes clean check-in, non-proxy HTTP errors, and dirty/WAF responses', () => {
  expect(classifyDeepaiCleanRouteResponse(200, JSON.stringify({
    ok: true,
    check_in: { nonce: '0123456789abcdef0123456789abcdef', seconds: 300 },
  }))).toMatchObject({ outcome: 'clean' });

  expect(classifyDeepaiCleanRouteResponse(200, JSON.stringify({
    enabled: true,
    balance: '100',
    check_in: { nonce: '0123456789abcdef0123456789abcdef', seconds: 300 },
  }))).toMatchObject({ outcome: 'clean' });

  expect(classifyDeepaiCleanRouteResponse(200, JSON.stringify({
    error: { code: 'check_in_refused', message: 'refused' },
  }))).toEqual({ outcome: 'dirty', reason: 'check_in_refused' });

  expect(classifyDeepaiCleanRouteResponse(200, '')).toEqual({ outcome: 'dirty', reason: 'empty_or_html' });
  expect(classifyDeepaiCleanRouteResponse(200, '<!doctype html><html>challenge</html>', 'text/html')).toEqual({ outcome: 'dirty', reason: 'empty_or_html' });
  expect(classifyDeepaiCleanRouteResponse(200, 'not-json')).toEqual({ outcome: 'dirty', reason: 'invalid_json' });

  for (const status of [400, 404, 429]) {
    expect(isCleanRouteNonProxyError(status, '{"error":"bad_request"}', 'application/json')).toBe(true);
    expect(classifyDeepaiCleanRouteResponse(status, '{"error":"rate_limit"}', 'application/json')).toEqual({
      outcome: 'non_proxy_error',
      reason: `HTTP ${status}`,
    });
    expect(isCleanRouteNonProxyError(status, '<!doctype html><html>cf</html>', 'text/html')).toBe(false);
    expect(classifyDeepaiCleanRouteResponse(status, '<!doctype html><html>cf</html>', 'text/html').outcome).toBe('dirty');
  }
  expect(classifyDeepaiCleanRouteResponse(403, '<!doctype html><html>403</html>', 'text/html').outcome).toBe('dirty');
});

test('startDeepaiFixRouting requires at least one enabled DeepAI account', () => {
  settings.deepai = { accounts: [] };
  expect(() => startDeepaiFixRouting()).toThrow(/DeepAI account/i);
});

test('probeDeepaiProxy, startDeepaiFixRouting, route wiring, and clearDeepaiCleanProxies work end-to-end', async () => {
  const seenHeaders: Record<string, string>[] = [];
  const upstreamPort = await listenHttpMock((_reqLine, headers, socket) => {
    seenHeaders.push(headers);
    const body = JSON.stringify({
      ok: true,
      enabled: true,
      balance: '100',
      check_in: { nonce: 'abcdef0123456789abcdef0123456789', seconds: 300 },
    });
    const chunkHex = Buffer.byteLength(body).toString(16);
    socket.end(`HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n${chunkHex}\r\n${body}\r\n0\r\n\r\n`);
  });

  const cleanProxyPort = await listenConnectProxy('127.0.0.1', upstreamPort, 'tunnel');
  const badProxyPort = await listenConnectProxy('127.0.0.1', upstreamPort, 'refuse');
  const wafProxyPort = await listenConnectProxy('127.0.0.1', upstreamPort, 'direct-html');

  const account: DeepaiAccount = {
    id: 'deepai-test-1',
    name: 'test-user',
    apiKey: 'test-secret-deepai-key',
    enabled: true,
    group: 'default',
    addedAt: Date.now(),
    status: 'ok',
    checkInNonce: '0123456789abcdef0123456789abcdef',
    checkInSeconds: 300,
  };
  settings.deepai = { accounts: [account] };
  settings.providers = settings.providers.filter(p => p.id !== DEEPAI_ID && p.kind !== 'deepai');
  settings.providers.push({
    id: DEEPAI_ID,
    name: 'DeepAI Code',
    kind: 'deepai',
    enabled: true,
    baseUrl: DEEPAI_BASE,
    apiKey: '',
    models: ['glm-5.3-flash'],
    routeId: '',
  });

  const candidates: Candidate[] = [
    { url: `http://127.0.0.1:${badProxyPort}`, proxy: `http://127.0.0.1:${badProxyPort}`, proto: 'http', host: '127.0.0.1', port: badProxyPort },
    { url: `http://127.0.0.1:${wafProxyPort}`, proxy: `http://127.0.0.1:${wafProxyPort}`, proto: 'http', host: '127.0.0.1', port: wafProxyPort },
    { url: `http://127.0.0.1:${cleanProxyPort}`, proxy: `http://127.0.0.1:${cleanProxyPort}`, proto: 'http', host: '127.0.0.1', port: cleanProxyPort },
  ];

  startDeepaiFixRouting({
    candidates,
    targetUrl: `http://127.0.0.1:${upstreamPort}/deepai_code/theos`,
    concurrency: 3,
    timeoutMs: 3000,
    targetClean: 5,
    skipChatTest: true,
  });
  const done = await waitForDeepaiFixRouting();

  expect(done.running).toBe(false);
  expect(done.phase).toBe('done');
  expect(done.clean).toBe(1);
  expect(done.dirty).toBe(2);
  expect(done.routeAttached).toBe(true);
  expect(deepaiCleanProxies()[0].url).toBe(`http://127.0.0.1:${cleanProxyPort}`);
  expect(deepaiCleanProxies()[0].latency_ms).toBeGreaterThan(0);

  expect(existsSync(DEEPAI_CLEAN_PROXIES_FILE)).toBe(true);
  const disk = JSON.parse(readFileSync(DEEPAI_CLEAN_PROXIES_FILE, 'utf8'));
  expect(disk.length).toBe(1);
  expect(disk[0].url).toBe(`http://127.0.0.1:${cleanProxyPort}`);
  expect(typeof disk[0].latency_ms).toBe('number');

  // Verify DeepAI desktop headers sent through tunnel.
  expect(seenHeaders.length).toBe(1);
  expect(seenHeaders[0]['accept']).toBe('application/json');
  expect(seenHeaders[0]['api-key']).toBe('test-secret-deepai-key');
  expect(seenHeaders[0]['x-deepai-code-check-in']).toBe('0123456789abcdef0123456789abcdef');
  expect(seenHeaders[0]['x-deepai-code-beacon']).toContain('v=');
  expect(seenHeaders[0]['x-deepai-code-theos']).toBeTruthy();

  // Route is attached to DeepAI only and excluded from OpenCode Free backup chain.
  const route = settings.routes.find(r => r.id === DEEPAI_CLEAN_ROUTE_ID);
  expect(route?.only).toBe('deepai');
  expect(route?.enabled).toBe(true);
  expect(backupChain().some(x => x.id === DEEPAI_CLEAN_ROUTE_ID)).toBe(false);
  expect(describeRoutes()[DEEPAI_CLEAN_ROUTE_ID]?.role).toBe('active');
  expect(settings.providers.find(p => p.id === DEEPAI_ID)?.routes?.ids).toContain(DEEPAI_CLEAN_ROUTE_ID);

  // Direct non-proxy-error HTTP check (429 JSON) via probeDeepaiProxy.
  const nonProxyUpstreamPort = await listenHttpMock((_reqLine, _headers, socket) => {
    const body = '{"error":"rate_limited"}';
    socket.end(`HTTP/1.1 429 Too Many Requests\r\nContent-Type: application/json\r\nContent-Length: ${Buffer.byteLength(body)}\r\nConnection: close\r\n\r\n${body}`);
  });
  const npProxyPort = await listenConnectProxy('127.0.0.1', nonProxyUpstreamPort, 'tunnel');
  const npProbe = await probeDeepaiProxy(
    { url: `http://127.0.0.1:${npProxyPort}`, proxy: `http://127.0.0.1:${npProxyPort}`, proto: 'http', host: '127.0.0.1', port: npProxyPort },
    account,
    { targetUrl: `http://127.0.0.1:${nonProxyUpstreamPort}/deepai_code/theos`, timeoutMs: 2000 },
  );
  expect(npProbe.outcome).toBe('non_proxy_error');
  expect(npProbe.status).toBe(429);

  const cleared = clearDeepaiCleanProxies();
  expect(cleared.cleanCount).toBe(0);
  expect(cleared.routeAttached).toBe(false);
  expect(existsSync(DEEPAI_CLEAN_PROXIES_FILE)).toBe(false);
  expect(settings.providers.find(p => p.id === DEEPAI_ID)?.routes?.ids || []).not.toContain(DEEPAI_CLEAN_ROUTE_ID);
});

test('viaDeepaiCleanPool keeps clean proxies active on 429 JSON non-proxy errors and rotates off WAF 403 HTML', async () => {
  let reqCount = 0;
  const server = Bun.serve({
    port: 0,
    fetch(req) {
      reqCount++;
      const url = new URL(req.url);
      if (url.pathname === '/waf') {
        return new Response('<!doctype html><html><title>403 Forbidden</title></html>', {
          status: 403,
          headers: { 'content-type': 'text/html' },
        });
      }
      return Response.json({ error: 'too many requests' }, { status: 429 });
    },
  });
  try {
    const proxyPort = await listenConnectProxy('127.0.0.1', server.port!, 'tunnel');
    const proxyUrl = `http://127.0.0.1:${proxyPort}`;
    const route = {
      id: DEEPAI_CLEAN_ROUTE_ID,
      name: 'DeepAI Clean Proxies',
      kind: 'proxy' as const,
      url: '',
      enabled: true,
      managed: true,
      only: 'deepai' as const,
      models: [],
      poolUrls: [proxyUrl],
      poolCount: 1,
    };
    const r429 = await viaDeepaiCleanPool(route, `http://127.0.0.1:${server.port}/ok`, { method: 'GET' });
    expect(r429.status).toBe(429);
    await r429.body?.cancel();
    expect(reqCount).toBe(1);
    expect(pickDeepaiCleanProxy(new Set())).toBeUndefined(); // only route.poolUrls was set; confirm no crash on non_proxy_error

    // Now test WAF HTML triggers dirty rotation if a second proxy is listed.
    const serverOk = Bun.serve({
      port: 0,
      fetch() {
        return Response.json({ ok: true });
      },
    });
    try {
      const wafProxyPort = await listenConnectProxy('127.0.0.1', server.port!, 'direct-html');
      const goodProxyPort = await listenConnectProxy('127.0.0.1', serverOk.port!, 'tunnel');
      const rWaf = await viaDeepaiCleanPool(
        { ...route, poolUrls: [`http://127.0.0.1:${wafProxyPort}`, `http://127.0.0.1:${goodProxyPort}`] },
        `http://127.0.0.1:${serverOk.port}/ok`,
        { method: 'GET' },
      );
      expect(rWaf.status).toBe(200);
      await rWaf.body?.cancel();
    } finally {
      serverOk.stop(true);
    }
  } finally {
    server.stop(true);
  }
});

test('viaDeepaiCleanPool fails over quickly when a proxy stalls past headerTimeoutMs', async () => {
  const stallProxy = net.createServer(_sock => { /* hold socket open silently */ });
  cleanServers.push(stallProxy);
  const stallPort = await new Promise<number>(resolve => stallProxy.listen(0, '127.0.0.1', () => resolve((stallProxy.address() as net.AddressInfo).port)));
  const serverOk = Bun.serve({
    port: 0,
    fetch() {
      return Response.json({ id: 'fast-ok', choices: [{ message: { role: 'assistant', content: 'OK' } }] });
    },
  });
  try {
    const goodPort = await listenConnectProxy('127.0.0.1', serverOk.port!, 'tunnel');
    const route = {
      id: DEEPAI_CLEAN_ROUTE_ID,
      name: 'DeepAI Clean Proxies',
      kind: 'proxy' as const,
      url: '',
      enabled: true,
      managed: true,
      only: 'deepai' as const,
      models: [],
      poolUrls: [`http://127.0.0.1:${stallPort}`, `http://127.0.0.1:${goodPort}`],
      poolCount: 2,
    };
    const t0 = Date.now();
    const res = await viaDeepaiCleanPool(route, `http://127.0.0.1:${serverOk.port}/ok`, { method: 'GET' }, false, 180);
    const elapsed = Date.now() - t0;
    expect(res.status).toBe(200);
    expect(elapsed).toBeLessThan(3000);
    await res.body?.cancel();
  } finally {
    serverOk.stop(true);
  }
});

test('Stage-2 chat verification, retest pruning, model test, and single proxy removal work cleanly', async () => {
  const server = Bun.serve({
    port: 0,
    async fetch(req) {
      const url = new URL(req.url);
      if (url.pathname === '/deepai_code/theos') {
        return Response.json({ ok: true, enabled: true, balance: '50', check_in: { nonce: '0123456789abcdef0123456789abcdef', seconds: 300 } });
      }
      if (url.pathname === '/deepai_code/chat/completions') {
        const body: any = await req.json();
        return Response.json({
          id: 'chat-test',
          model: body.model,
          choices: [{ index: 0, message: { role: 'assistant', content: `OK from ${body.model}` }, finish_reason: 'stop' }],
        });
      }
      return new Response('not found', { status: 404 });
    },
  });
  try {
    const goodPort1 = await listenConnectProxy('127.0.0.1', server.port!, 'tunnel');
    const goodPort2 = await listenConnectProxy('127.0.0.1', server.port!, 'tunnel');
    const acct: DeepaiAccount = {
      id: 'deepai-chat-1',
      name: 'chat-user',
      apiKey: 'test-chat-key',
      enabled: true,
      group: 'default',
      addedAt: Date.now(),
      status: 'ok',
    };
    settings.deepai = { accounts: [acct] };
    settings.providers = settings.providers.filter(p => p.id !== DEEPAI_ID && p.kind !== 'deepai');
    settings.providers.push({
      id: DEEPAI_ID,
      name: 'DeepAI Code',
      kind: 'deepai',
      enabled: true,
      baseUrl: `http://127.0.0.1:${server.port}`,
      apiKey: '',
      models: ['deepseek-v4.1-flash'],
      routeId: '',
    });

    const candidates: Candidate[] = [
      { url: `http://127.0.0.1:${goodPort1}`, proxy: `http://127.0.0.1:${goodPort1}`, proto: 'http', host: '127.0.0.1', port: goodPort1 },
      { url: `http://127.0.0.1:${goodPort2}`, proxy: `http://127.0.0.1:${goodPort2}`, proto: 'http', host: '127.0.0.1', port: goodPort2 },
    ];
    startDeepaiFixRouting({
      candidates,
      targetUrl: `http://127.0.0.1:${server.port}/deepai_code/theos`,
      concurrency: 2,
      timeoutMs: 3000,
      targetClean: 5,
      chatModel: 'deepseek-v4.1-flash',
    });
    const job = await waitForDeepaiFixRouting();
    expect(job.cleanCount).toBe(2);
    expect(job.chatVerified).toBe(2);
    expect(deepaiCleanProxies().every(p => p.chatOk === true)).toBe(true);

    const directChat = await probeDeepaiProxyChat(`http://127.0.0.1:${goodPort1}`, acct, {
      model: 'deepseek-v4.1-flash',
      targetOrigin: `http://127.0.0.1:${server.port}`,
    });
    expect(directChat.ok).toBe(true);
    expect(directChat.reply).toBe('OK from deepseek-v4.1-flash');

    const modelTest = await testDeepaiProxyModel({
      model: 'deepseek-v4.1-flash',
      targetOrigin: `http://127.0.0.1:${server.port}`,
    });
    expect(modelTest.ok).toBe(true);
    expect(modelTest.reply).toBe('OK from deepseek-v4.1-flash');

    const retested = await retestDeepaiCleanProxies({
      model: 'deepseek-v4.1-flash',
      pruneDead: true,
      targetOrigin: `http://127.0.0.1:${server.port}`,
    });
    expect(retested.chatVerified).toBe(2);

    const afterRemove = removeDeepaiCleanProxy(`http://127.0.0.1:${goodPort1}`);
    expect(afterRemove.cleanCount).toBe(1);
    expect(afterRemove.routeAttached).toBe(true);
    const afterAllRemoved = removeDeepaiCleanProxy(`http://127.0.0.1:${goodPort2}`);
    expect(afterAllRemoved.cleanCount).toBe(0);
    expect(afterAllRemoved.routeAttached).toBe(false);
  } finally {
    server.stop(true);
  }
});

test('startDeepaiFixRouting({ fromPool: true }) tests shared alive pool proxies without downloading lists', async () => {
  removeProxies();
  settings.deepai = {
    accounts: [
      {
        id: 'pool-acct',
        name: 'Pool Tester',
        apiKey: 'dp-pool-test-key-0001',
        source: 'manual',
        enabled: true,
        status: 'ok',
        addedAt: Date.now(),
        machineId: '33333333-3333-4333-8333-333333333333',
      },
    ],
  };

  expect(() => startDeepaiFixRouting({ fromPool: true })).toThrow(/No alive proxies in the shared pool/i);

  const server = Bun.serve({
    port: 0,
    fetch: async req => {
      const url = new URL(req.url);
      if (url.pathname === '/deepai_code/theos') {
        return Response.json({ ok: true, check_in: { nonce: 'n1', seconds: 300 } });
      }
      if (url.pathname === '/deepai_code/chat/completions') {
        return Response.json({
          id: 'chat-from-pool',
          choices: [{ message: { content: 'OK from shared pool' } }],
        });
      }
      return new Response('not found', { status: 404 });
    },
  });

  try {
    const pPort = await listenConnectProxy('127.0.0.1', server.port!, 'tunnel');

    const c: Candidate = { url: `http://127.0.0.1:${pPort}`, proxy: `http://127.0.0.1:${pPort}`, proto: 'http', host: '127.0.0.1', port: pPort };
    addVerified([c], new Map([[c.url, { latency: 42, status: 200, exitIp: '203.0.113.55' }]]));

    settings.providers = settings.providers.filter(p => p.id !== DEEPAI_ID);
    settings.providers.push({
      id: DEEPAI_ID,
      name: 'DeepAI Code',
      kind: 'deepai',
      enabled: true,
      baseUrl: `http://127.0.0.1:${server.port}`,
      apiKey: '',
      models: ['deepseek-v4.1-flash'],
      routeId: '',
    });

    const initial = startDeepaiFixRouting({
      fromPool: true,
      targetUrl: `http://127.0.0.1:${server.port}/deepai_code/theos`,
      concurrency: 1,
      timeoutMs: 3000,
      chatModel: 'deepseek-v4.1-flash',
    });
    expect(initial.sourcesTotal).toBe(0);
    expect(initial.phase).toBe('check');
    const done = await waitForDeepaiFixRouting();
    expect(done.cleanCount).toBe(1);
    expect(done.chatVerified).toBe(1);
    expect(done.routeAttached).toBe(true);
    expect(deepaiCleanProxies()[0]?.url).toBe(c.url);
  } finally {
    removeProxies();
    server.stop(true);
  }
});

test('viaDeepaiCleanPool stops on TimeoutError abort without poisoning subsequent clean proxies', async () => {
  settings.deepai = {
    accounts: [{
      id: 'to-acct',
      name: 'Timeout Tester',
      apiKey: 'dp-to-test-001',
      source: 'manual',
      enabled: true,
      status: 'ok',
      addedAt: Date.now(),
      machineId: '44444444-4444-4444-8444-444444444444',
    }],
  };
  let p2ChatHits = 0;
  let stallP1 = false;
  const server = Bun.serve({
    port: 0,
    fetch: req => {
      const p = new URL(req.url).pathname;
      if (p === '/deepai_code/theos') return Response.json({ ok: true, check_in: { nonce: 'n', seconds: 300 } });
      if (p === '/p2') { p2ChatHits++; return Response.json({ ok: true }); }
      return Response.json({ ok: true });
    },
  });
  const p1Proxy = net.createServer(client => {
    if (stallP1) return; // hold open on subsequent request to trigger TimeoutError
    let buf = Buffer.alloc(0);
    const onData = (chunk: Buffer) => {
      buf = Buffer.concat([buf, chunk]);
      const end = buf.indexOf('\r\n\r\n');
      if (end < 0) return;
      client.off('data', onData);
      const upstream = net.connect({ host: '127.0.0.1', port: server.port! }, () => {
        client.write('HTTP/1.1 200 Connection Established\r\n\r\n');
        const rest = buf.subarray(end + 4);
        if (rest.length) upstream.write(rest);
        client.pipe(upstream);
        upstream.pipe(client);
      });
      upstream.on('error', () => client.destroy());
      client.on('error', () => upstream.destroy());
    };
    client.on('data', onData);
  });
  await new Promise<void>(r => p1Proxy.listen(0, '127.0.0.1', () => r()));
  cleanServers.push(p1Proxy);
  const p1Port = (p1Proxy.address() as net.AddressInfo).port;
  try {
    const p2Port = await listenConnectProxy('127.0.0.1', server.port!, 'tunnel');
    const c1: Candidate = { url: `http://127.0.0.1:${p1Port}`, proxy: `http://127.0.0.1:${p1Port}`, proto: 'http', host: '127.0.0.1', port: p1Port };
    const c2: Candidate = { url: `http://127.0.0.1:${p2Port}`, proxy: `http://127.0.0.1:${p2Port}`, proto: 'http', host: '127.0.0.1', port: p2Port };
    startDeepaiFixRouting({
      candidates: [c1, c2],
      targetUrl: `http://127.0.0.1:${server.port}/deepai_code/theos`,
      concurrency: 2,
      timeoutMs: 3000,
      skipChatTest: true,
    });
    const scanJob = await waitForDeepaiFixRouting();
    expect(scanJob.cleanCount).toBe(2);

    stallP1 = true;
    const route = settings.routes.find(r => r.id === DEEPAI_CLEAN_ROUTE_ID)!;
    let err: any;
    try {
      await viaDeepaiCleanPool(route, `http://127.0.0.1:${server.port}/p2`, {
        method: 'GET',
        signal: AbortSignal.timeout(120),
      }, false, 5000);
    } catch (e) {
      err = e;
    }
    expect(err).toBeTruthy();
    expect(p2ChatHits).toBe(0);
    // p2 must remain un-cooled and immediately answer on the next request
    expect(pickDeepaiCleanProxy(new Set([c1.url]))?.url).toBe(c2.url);
    const okRes = await viaDeepaiCleanPool(route, `http://127.0.0.1:${server.port}/p2`, {
      method: 'GET',
      signal: AbortSignal.timeout(3000),
    }, false, 5000);
    expect(okRes.status).toBe(200);
    expect(p2ChatHits).toBe(1);
    await okRes.body?.cancel();
  } finally {
    server.stop(true);
  }
});

test('empty candidates do not deadlock activePromise, and clear during retest prevents resurrection', async () => {
  settings.deepai = {
    accounts: [{
      id: 'deepai-race-1',
      name: 'race-user',
      apiKey: 'secret-race-key',
      enabled: true,
      group: 'default',
      addedAt: Date.now(),
      status: 'ok',
    }],
  };
  settings.providers = settings.providers.filter(p => p.id !== DEEPAI_ID && p.kind !== 'deepai');
  settings.providers.push({
    id: DEEPAI_ID,
    name: 'DeepAI Code',
    kind: 'deepai',
    enabled: true,
    baseUrl: DEEPAI_BASE,
    apiKey: '',
    models: ['glm-5.3-flash'],
    routeId: '',
  });

  // 1. Synchronous empty candidates must settle without deadlocking subsequent scans
  startDeepaiFixRouting({ candidates: [], skipChatTest: true });
  const emptyJob = await waitForDeepaiFixRouting();
  expect(emptyJob.running).toBe(false);
  expect(emptyJob.phase).toBe('error');

  let releaseSlowRetest!: () => void;
  const slowGate = new Promise<void>(r => { releaseSlowRetest = r; });
  let retestStarted!: () => void;
  const retestHit = new Promise<void>(r => { retestStarted = r; });
  let mode: 'checkin' | 'slow-chat' = 'checkin';

  const upstream = Bun.serve({
    port: 0,
    hostname: '127.0.0.1',
    async fetch() {
      if (mode === 'checkin') {
        return Response.json({ ok: true, enabled: true, check_in: { nonce: '0123456789abcdef0123456789abcdef', seconds: 300 } });
      }
      retestStarted();
      await slowGate;
      return Response.json({ id: 'chatcmpl-ok', choices: [{ message: { role: 'assistant', content: 'ok' } }] });
    },
  });

  try {
    const proxyPort = await listenConnectProxy('127.0.0.1', upstream.port!, 'tunnel');
    const cand: Candidate = { url: `http://127.0.0.1:${proxyPort}`, proxy: `http://127.0.0.1:${proxyPort}`, proto: 'http', host: '127.0.0.1', port: proxyPort };
    startDeepaiFixRouting({
      candidates: [cand],
      targetUrl: `http://127.0.0.1:${upstream.port}/deepai_code/theos`,
      concurrency: 1,
      timeoutMs: 3000,
      skipChatTest: true,
    });
    const first = await waitForDeepaiFixRouting();
    expect(first.cleanCount).toBe(1);

    mode = 'slow-chat';
    const retestPromise = retestDeepaiCleanProxies({ targetOrigin: `http://127.0.0.1:${upstream.port}` });
    await retestHit;

    // 2. Clearing while retest is in flight detaches immediately and prevents resurrection on completion
    const cleared = clearDeepaiCleanProxies();
    expect(cleared.cleanCount).toBe(0);
    expect(cleared.routeAttached).toBe(false);
    expect(cleared.running).toBe(false);

    releaseSlowRetest();
    const retestAfterClear = await retestPromise;
    expect(retestAfterClear.cleanCount).toBe(0);
    expect(deepaiCleanProxies()).toEqual([]);
    expect(existsSync(DEEPAI_CLEAN_PROXIES_FILE)).toBe(false);
    expect(settings.providers.find(p => p.id === DEEPAI_ID)?.routes?.ids || []).not.toContain(DEEPAI_CLEAN_ROUTE_ID);
  } finally {
    releaseSlowRetest?.();
    upstream.stop(true);
  }
});
