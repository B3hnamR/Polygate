import { expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';
// The Playground's own send and regenerate handlers, run from the source: a prompt sent with one pane must not be added to the second pane,
// or turning Compare on later would send earlier prompts to the second model without the first model's replies.
const source = readFileSync(new URL('../src/pages/playground.tsx', import.meta.url), 'utf8');
const between = (start: string, end: string) => { const a = source.indexOf(start), b = source.indexOf(end, a); if (a < 0 || b < 0) throw new Error(`Missing ${start}`); return source.slice(a, b); };
const transpiler = new Bun.Transpiler({ loader: 'ts' });
const handlers = (scope: Record<string, unknown>) => {
  const bindings = { providerReady:true, apiKey: 'test-key', inFlight: { current: false }, ...scope };
  return new Function(...Object.keys(bindings), transpiler.transformSync(between('  function send()', '  function clear()')) + '\nreturn { send, regenerate };')(...Object.values(bindings));
};
type Turn = { role: 'user' | 'assistant'; content: string };

// Run start/send/clear together so the lock and controller identities are shared,
// while the API completion and React's queued state updaters remain controllable.
function requestHarness(apiKey = 'test-key', compare = false, providerReady=true) {
  let turns: Turn[][] = [[], []], running = [false, false], draft = 'hello', refreshes = 0;
  let queueUpdates = false;
  const queued: (() => void)[] = [];
  const controller = { current: null as AbortController | null }, inFlight = { current: false };
  const requests: { signal: AbortSignal; put: (turn: Turn) => void; resolve: () => void; reject: (error: Error) => void }[] = [];
  const bindings = {
    providerReady, apiKey, controller, inFlight, compare, slots: compare ? 2 : 1, busy: false,
    model: 'one', model2: 'two', protocol: 'chat', system: '', params: {}, stream: true,
    draft, turns, AbortController,
    setDraft: (value: string) => { draft = value; },
    setTurns: (value: Turn[][] | ((current: Turn[][]) => Turn[][])) => {
      const apply = () => { turns = typeof value === 'function' ? value(turns) : value; };
      if (queueUpdates && typeof value === 'function') queued.push(apply); else apply();
    },
    setRunning: (value: boolean[] | ((current: boolean[]) => boolean[])) => {
      const apply = () => { running = typeof value === 'function' ? value(running) : value; };
      if (queueUpdates && typeof value === 'function') queued.push(apply); else apply();
    },
    buildRequest: () => ({ path: 'chat/completions', body: {} }),
    execute: (_path: string, _body: unknown, _key: string, signal: AbortSignal, put: (turn: Turn) => void) => new Promise<void>((resolve, reject) => requests.push({ signal, put, resolve, reject })),
    refresh: () => { refreshes++; },
  };
  const actions = new Function(...Object.keys(bindings), transpiler.transformSync(between('  async function start(', '  function savePrompt()')) + '\nreturn { start, send, regenerate, clear };')(...Object.values(bindings));
  return { ...actions, requests, inFlight, controller, turns: () => turns, running: () => running, draft: () => draft, refreshes: () => refreshes,
    queue: () => { queueUpdates = true; }, flush: () => { queueUpdates = false; while (queued.length) queued.shift()!(); } };
}
const conversation = (content: string): Turn[][] => [[{ role: 'user', content }], []];
const settle = async () => { for (let i = 0; i < 6; i++) await Promise.resolve(); };

test('a prompt goes only to the panes in use, and regenerate leaves an unused pane alone', () => {
  let sent: Turn[][] = [];
  const history: Turn[][] = [[{ role: 'user', content: 'first' }, { role: 'assistant', content: 'one' }], []];
  const solo = handlers({ draft: '  second  ', busy: false, setDraft: () => {}, start: (all: Turn[][]) => { sent = all; }, turns: history, slots: 1 });
  solo.send();
  expect(sent[0].map(t => t.content)).toEqual(['first', 'one', 'second']);
  expect(sent[1]).toEqual([]);
  const both = handlers({ draft: 'third', busy: false, setDraft: () => {}, start: (all: Turn[][]) => { sent = all; }, turns: [[...history[0]], [{ role: 'user', content: 'x' }]], slots: 2 });
  both.send();
  expect(sent[1].map(t => t.content)).toEqual(['x', 'third']);
  const regen = handlers({ draft: '', busy: false, setDraft: () => {}, start: (all: Turn[][]) => { sent = all; }, turns: [[...history[0]], [{ role: 'user', content: 'q' }, { role: 'assistant', content: 'a' }]], slots: 1 });
  regen.regenerate();
  expect(sent[0].map(t => t.content)).toEqual(['first']);
  expect(sent[1].map(t => t.content)).toEqual(['q', 'a']);
});

test('missing client key preserves the draft and prevents send and direct start', async () => {
  const h = requestHarness('');
  h.send();
  await h.start(conversation('bypass'));
  expect(h.requests).toHaveLength(0);
  expect(h.draft()).toBe('hello');
  expect(h.turns()).toEqual([[], []]);
  expect(h.running()).toEqual([false, false]);
  expect(h.inFlight.current).toBe(false);
});

test('synchronous lock blocks rapid sends before rerender and releases on completion', async () => {
  const h = requestHarness();
  h.send(); h.send();
  await h.start(conversation('overlapping start'));
  expect(h.requests).toHaveLength(1);
  expect(h.inFlight.current).toBe(true);
  expect(h.running()).toEqual([true, false]);
  h.requests[0].resolve(); await settle();
  expect(h.inFlight.current).toBe(false);
  expect(h.running()).toEqual([false, false]);
  expect(h.refreshes()).toBe(1);
  const next = h.start(conversation('next'));
  expect(h.requests).toHaveLength(2);
  h.requests[1].resolve(); await next;
});

for (const outcome of ['success', 'failure', 'abort'] as const) test(`old ${outcome} callbacks cannot change a new chat or release its lock`, async () => {
  const h = requestHarness();
  const old = h.start(conversation('old'));
  h.clear();
  expect(h.requests[0].signal.aborted).toBe(true);
  expect(h.turns()).toEqual([[], []]);
  const current = h.start(conversation('new'));
  const expected = structuredClone(h.turns());
  h.requests[0].put({ role: 'assistant', content: 'late old response' });
  if (outcome === 'success') h.requests[0].resolve();
  else h.requests[0].reject(outcome === 'abort' ? new DOMException('Aborted', 'AbortError') : new Error('Old failure'));
  await old;
  expect(h.turns()).toEqual(expected);
  expect(h.running()).toEqual([true, false]);
  expect(h.inFlight.current).toBe(true);
  expect(h.refreshes()).toBe(0);
  h.requests[1].put({ role: 'assistant', content: 'current answer' });
  h.requests[1].resolve(); await current;
  expect(h.turns()[0].map((t: Turn) => t.content)).toEqual(['new', 'current answer']);
  expect(h.inFlight.current).toBe(false);
  expect(h.refreshes()).toBe(1);
});

test('queued old response and finalizer updaters recheck identity after New chat', async () => {
  const h = requestHarness();
  const old = h.start(conversation('old'));
  h.queue();
  h.requests[0].put({ role: 'assistant', content: 'queued old answer' });
  h.requests[0].resolve(); await old;
  h.clear();
  const current = h.start(conversation('new'));
  h.flush();
  expect(h.turns()[0].map((t: Turn) => t.content)).toEqual(['new', '']);
  expect(h.running()).toEqual([true, false]);
  expect(h.inFlight.current).toBe(true);
  h.requests[1].resolve(); await current;
});

test('compare regeneration does not request an empty second conversation', async () => {
  const h = requestHarness('test-key', true);
  const pending = h.start(conversation('only first pane'));
  expect(h.requests).toHaveLength(1);
  expect(h.running()).toEqual([true, false]);
  expect(h.turns()[1]).toEqual([]);
  h.requests[0].resolve(); await pending;
  expect(h.inFlight.current).toBe(false);
});

test('no enabled provider preserves the draft and prevents direct requests',async()=>{
  const h=requestHarness('key',false,false);
  h.send();
  await h.start(conversation('blocked'));
  expect(h.requests).toHaveLength(0);
  expect(h.draft()).toBe('hello');
});
