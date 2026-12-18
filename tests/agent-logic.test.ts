import { test, expect } from 'bun:test';

test('attachments survive live inbox events and reopening message history', () => {
  const files = [{ name: 'screen.png', mime: 'image/png', data: 'iVBORw0KGgo=', source: { type: 'inline' as const } }];
  const item = { kind: 'user' as const, key: 'message', text: '', files };
  expect(fromHistory([{ id: 'message', type: 'user', text: '', files }])).toEqual([item]);
  expect(applyEvent([], { type: 'session.inbox.enqueued', data: { inboxID: 'message', item: { type: 'user', payload: { text: '', files } } } })).toEqual([item]);
});
import { fromHistory, fromInbox, applyEvent, approvalTitle, toolSubject, withChanges, undoBlocked, blocks, stepsSummary, latestTodos, modelProviders, matchModels, folderName, type Item } from '../src/agent-logic';
// The Agent page's transcript, from a session's history and its live events (OpenCode 2.x shapes).

test('history becomes the transcript: messages, reasoning, tools with their result, and stops', () => {
  const items = fromHistory([
    { id: 'msg_u', type: 'user', text: 'Fix the failing test' },
    { id: 'msg_a', type: 'assistant', content: [
      { type: 'reasoning', text: 'The bug is in text.js.' },
      { type: 'tool', id: 'call_1', name: 'shell', state: { status: 'completed', input: { command: 'npm test' }, content: [{ type: 'text', text: '# pass 3\n' }] } },
      { type: 'tool', id: 'call_2', name: 'edit', state: { status: 'error', input: { path: 'src/text.js' }, error: { message: 'Permission denied: edit' } } },
      { type: 'text', text: 'Done.' },
    ] },
    { id: 'msg_i', type: 'idle', outcome: 'interrupted' }, { id: 'msg_ok', type: 'idle', outcome: 'succeeded' },
    { id: 'msg_s', type: 'agent-switched', agent: 'polygate-plan' }, { id: 'msg_sys', type: 'system' },
  ]);
  expect(items.map(i => i.kind)).toEqual(['user', 'reasoning', 'tool', 'tool', 'text', 'note', 'note']);
  expect(items[2]).toMatchObject({ name: 'shell', status: 'done', output: '# pass 3\n', input: { command: 'npm test' } });
  expect(items[3]).toMatchObject({ status: 'failed', error: 'Permission denied: edit' });
  expect(items.slice(5).map(i => (i as any).text)).toEqual(['Stopped.', 'Mode: Plan']);
});

test('live events stream text and reasoning into one item each, and follow a tool from start to result', () => {
  const ev = (type: string, data: any) => ({ type, data: { sessionID: 's', assistantMessageID: 'm1', ...data } });
  let items: Item[] = [];
  for (const e of [
    { type: 'session.inbox.enqueued', data: { inboxID: 'msg_u', item: { type: 'user', payload: { text: 'hello' } } } },
    { type: 'session.inbox.enqueued', data: { inboxID: 'msg_u', item: { type: 'user', payload: { text: 'hello' } } } },
    ev('session.reasoning.started', { ordinal: 0 }), ev('session.reasoning.delta', { ordinal: 0, delta: 'Think' }), ev('session.reasoning.delta', { ordinal: 0, delta: 'ing' }), ev('session.reasoning.ended', { ordinal: 0, text: 'Thinking' }),
    ev('session.text.started', { ordinal: 0 }), ev('session.text.delta', { ordinal: 0, delta: 'Hel' }), ev('session.text.delta', { ordinal: 0, delta: 'lo' }),
    ev('session.tool.input.started', { id: 'call_1', name: 'shell' }), ev('session.tool.called', { id: 'call_1', input: { command: 'npm test' } }),
    ev('session.tool.success', { id: 'call_1', content: [{ type: 'text', text: 'ok' }] }),
    ev('session.text.ended', { ordinal: 0, text: 'Hello.' }),
  ]) items = applyEvent(items, e);
  expect(items.map(i => i.kind)).toEqual(['user', 'reasoning', 'text', 'tool']);
  expect(items[1]).toMatchObject({ text: 'Thinking', done: true }); expect((items[2] as any).text).toBe('Hello.');
  expect(items[3]).toMatchObject({ name: 'shell', status: 'done', input: { command: 'npm test' }, output: 'ok' });
});

test('retries keep one note that a new turn clears; stops, failures, auto-approvals and mode changes are noted', () => {
  let items: Item[] = [];
  for (const attempt of [2, 3]) items = applyEvent(items, { type: 'session.retry.scheduled', data: { attempt, error: { message: 'Gateway is paused.' } } });
  expect(items).toHaveLength(1); expect((items[0] as any).text).toContain('attempt 3');
  items = applyEvent(items, { type: 'session.execution.started', data: {} }); expect(items).toHaveLength(0);
  items = applyEvent(items, { type: 'agent.approval.auto', data: { requestID: 'per_1', resources: ['npm test'] } });
  items = applyEvent(items, { id: 'e1', type: 'session.execution.failed', data: { error: { message: 'boom' } } });
  items = applyEvent(items, { id: 'e2', type: 'session.execution.interrupted', data: {} });
  // Entering Full access stays quiet; changes away from it are still noted.
  items = applyEvent(items, { id: 'pg_1', type: 'agent.mode', data: { mode: 'full', fullUntil: 1 } });
  expect(applyEvent(items, { id: 'e3', type: 'session.agent.selected', data: { agent: 'polygate-full' } })).toBe(items);
  items = applyEvent(items, { id: 'pg_2', type: 'agent.mode', data: { mode: 'ask', reason: 'Full access ended. Ask for approval is active.' } });
  expect(items.map(i => (i as any).text)).toEqual(['Allowed for this session: npm test', 'This turn failed: boom', 'Stopped.', 'Full access ended. Ask for approval is active.']);
  expect(new Set(items.map(i => i.key)).size).toBe(items.length);
  expect(applyEvent(items, { type: 'server.heartbeat', data: {} })).toBe(items);
});

test('each turn\'s changed files sit at the end of that turn, from history and live', () => {
  const items = fromHistory([
    { id: 'u1', type: 'user', text: 'first' }, { id: 'a1', type: 'assistant', content: [{ type: 'text', text: 'did one' }] },
    { id: 'u2', type: 'user', text: 'second' }, { id: 'a2', type: 'assistant', content: [{ type: 'text', text: 'did two' }] },
  ]);
  const files = (file: string) => [{ file, status: 'modified', additions: 1, deletions: 0, patch: '+x' }];
  const merged = withChanges(items, [{ message: 'u1', at: 1, files: files('a.js') }, { message: 'u2', at: 2, files: files('b.js') }, { message: 'gone', at: 3, files: files('c.js') }]);
  expect(merged.map(i => i.kind === 'changes' ? `changes:${(i as any).files[0].file}` : (i as any).text)).toEqual(['first', 'did one', 'changes:a.js', 'second', 'did two', 'changes:b.js', 'changes:c.js']);
  expect(withChanges(merged, []).some(i => i.kind === 'changes')).toBe(false);
  let live: Item[] = [{ kind: 'user', key: 'u3', text: 'third' }];
  live = applyEvent(live, { type: 'agent.changes', data: { turn: { message: 'u3', files: files('d.js') } } });
  live = applyEvent(live, { type: 'agent.changes', data: { turn: { message: 'u3', files: [...files('d.js'), ...files('e.js')] } } });
  expect(live.filter(i => i.kind === 'changes').map(i => (i as any).files.length)).toEqual([2]);
});

test('approval cards and tool lines say what a request is about', () => {
  expect(approvalTitle('shell')).toBe('Run a command'); expect(approvalTitle('external_directory')).toBe('Use a folder outside the working folder'); expect(approvalTitle('odd')).toBe('Use odd');
  expect(toolSubject('shell', { command: 'npm test' })).toBe('npm test'); expect(toolSubject('read', { path: 'src/a.ts' })).toBe('src/a.ts'); expect(toolSubject('x', undefined)).toBe('');
  // OpenCode mixes separators (C:\\work\\app/src/text.js); paths inside the working folder are shown from it, others in full.
  const folder = 'C:\\Users\\me\\پروژه test\\app';
  expect(toolSubject('read', { path: 'C:\\Users\\me\\پروژه test\\app/src/text.js' }, folder)).toBe('src/text.js');
  expect(toolSubject('read', { path: 'c:\\users\\me\\پروژه test\\app' }, folder)).toBe('.');
  expect(toolSubject('read', { path: 'C:\\Users\\me\\other\\x.js' }, folder)).toBe('C:\\Users\\me\\other\\x.js');
  expect(toolSubject('shell', { command: 'C:\\Users\\me\\پروژه test\\app\\run.cmd' }, folder)).toBe('C:\\Users\\me\\پروژه test\\app\\run.cmd');
});

test('the transcript distinguishes saved rules, blocks, and Full access from session approvals', () => {
  let items = applyEvent([], { type: 'agent.approval.auto', data: { requestID: 'r', reason: 'Permission rule', resources: ['npm test'] } });
  items = applyEvent(items, { type: 'agent.approval.blocked', data: { requestID: 'b', resources: ['pwsh -enc x'] } });
  items = applyEvent(items, { type: 'agent.mode', data: { mode: 'full' } });
  expect(items.map(i => (i as any).text)).toEqual(['Permission rule: npm test', 'Blocked by permission rules: pwsh -enc x']);
  expect(fromHistory([{ id: 'full', type: 'agent-switched', agent: 'polygate-full' }])).toEqual([]);
});

test('a turn can be undone only when it and every later turn have a backup, and the card says why not', () => {
  const card = (message: string, undoable: boolean, why?: string): Item => ({ kind: 'changes', key: `changes:${message}`, message, files: [], undoable, ...(why ? { why } : {}) });
  const blocked = undoBlocked([card('m1', true), { kind: 'user', key: 'u', text: 'next' }, card('m2', false, 'Folder backups were off.'), card('m3', true)]);
  expect(blocked.get('m3')).toBeUndefined();
  expect(blocked.get('m2')).toBe('Folder backups were off.');
  expect(blocked.get('m1')).toMatch(/later turn/);
  const fromRecord = withChanges([{ kind: 'user', key: 'msg_1', text: 'go' }], [{ message: 'msg_1', at: 1, files: [], undoable: false, why: 'Off.' }]);
  expect(fromRecord[1]).toMatchObject({ kind: 'changes', undoable: false, why: 'Off.' });
  expect(applyEvent([], { type: 'agent.changes', data: { turn: { message: 'msg_2', files: [] } } })[0]).toMatchObject({ undoable: true });
});

test('the model picker: providers with their counts, and a search over name, id and provider with usable models first', () => {
  const models = [
    { id: 'a/gpt-5', name: 'GPT-5', provider: 'Alpha', usable: true },
    { id: 'b/free-gpt', name: 'Free GPT', provider: 'OpenCode Free', usable: false },
    { id: 'b/qwen-coder', name: 'Qwen Coder', provider: 'OpenCode Free', usable: true },
    { id: 'a/claude', name: 'Sonnet', provider: 'Alpha', usable: true },
  ];
  expect(modelProviders(models)).toEqual([{ name: 'Alpha', count: 2, usable: 2 }, { name: 'OpenCode Free', count: 2, usable: 1 }]);
  expect(matchModels(models, '', 'gpt').map(m => m.id)).toEqual(['a/gpt-5', 'b/free-gpt']);
  expect(matchModels(models, 'OpenCode Free', '').map(m => m.id)).toEqual(['b/qwen-coder', 'b/free-gpt']);
  expect(matchModels(models, '', '  free   coder ').map(m => m.id)).toEqual(['b/qwen-coder']);
  expect(matchModels(models, 'Alpha', 'qwen')).toEqual([]);
  expect(folderName('D:\\sample\\project\\')).toBe('project'); expect(folderName('/home/me/app')).toBe('app'); expect(folderName('D:\\')).toBe('D:');
});

test('runs of tool calls fold into one line of steps, said the way a person would', () => {
  const tool = (key: string, name: string, input: any = {}, status: any = 'done'): Item => ({ kind: 'tool', key, name, input, status });
  const items: Item[] = [{ kind: 'user', key: 'u', text: 'go' }, tool('t1', 'read', { filePath: 'C:\\p\\src\\a.ts' }), tool('t2', 'bash', { command: 'npm test' }), tool('t3', 'bash', { command: 'git status' }, 'failed'),
    { kind: 'text', key: 'x', text: 'Done.' }, tool('t4', 'edit', { filePath: 'src/a.ts' }), tool('t5', 'edit', { filePath: 'src/b.ts' }), tool('t6', 'grep', { pattern: 'x' })];
  const b = blocks(items);
  expect(b.map(x => x.kind)).toEqual(['user', 'steps', 'text', 'steps']);
  expect(stepsSummary((b[1] as any).tools)).toBe('Read a.ts, ran 2 commands (1 failed)');
  expect(stepsSummary((b[3] as any).tools)).toBe('Edited 2 files, searched the code');
  expect(stepsSummary([tool('t7', 'mystery') as any])).toBe('Used mystery');
});

test('thinking joins the run of steps around it: one line per run, opening to each thought and step in order', () => {
  const tool = (key: string, name: string): Item => ({ kind: 'tool', key, name, input: {}, status: 'done' });
  const thought = (key: string, text: string, done = true): Item => ({ kind: 'reasoning', key, text, done });
  const items: Item[] = [{ kind: 'user', key: 'u', text: 'go' }, thought('r1', 'plan'), tool('t1', 'bash'), thought('r2', 'more'), tool('t2', 'bash'),
    { kind: 'text', key: 'x', text: 'Looking further.' }, thought('r3', ''), thought('r4', 'last', false)];
  const b = blocks(items) as any[];
  expect(b.map(x => x.kind)).toEqual(['user', 'steps', 'text', 'steps']);
  expect(b[1].items.map((i: any) => i.key)).toEqual(['r1', 't1', 'r2', 't2']);
  expect(b[1].thoughts.length).toBe(2); expect(stepsSummary(b[1].tools)).toBe('Ran 2 commands');
  // An empty finished thought is left out; one still streaming is kept, so the line can say "Thinking".
  expect(b[3].items.map((i: any) => i.key)).toEqual(['r4']); expect(b[3].tools).toEqual([]);
});

test("the agent's newest task list is read from its todo tool", () => {
  const write = (key: string, todos: any[]): Item => ({ kind: 'tool', key, name: 'todowrite', input: { todos }, status: 'done' });
  expect(latestTodos([write('a', [{ content: 'old', status: 'pending' }]), write('b', [{ content: 'Read the code', status: 'completed' }, { content: 'Fix it', status: 'in_progress' }, { content: 'Test', status: 'weird' }])]))
    .toEqual([{ content: 'Read the code', status: 'completed' }, { content: 'Fix it', status: 'in_progress' }, { content: 'Test', status: 'pending' }]);
  expect(latestTodos([{ kind: 'text', key: 't', text: 'hi' }])).toEqual([]);
});

test('a provider error that arrives as raw JSON is shown as its sentence, in the retry note too', () => {
  const { plainError } = require('../backend/plain-error');
  expect(plainError('{"code":429,"reason":"TOKEN_LIMIT_EXCEEDED","message":"You have exceeded the token rate limit.","metadata":{}}')).toBe('You have exceeded the token rate limit. (429 TOKEN_LIMIT_EXCEEDED)');
  expect(plainError('Upstream: {"error":{"message":"Bad key","type":"auth_error"}}')).toBe('Upstream: Bad key (auth_error)');
  expect(plainError('Gateway is paused.')).toBe('Gateway is paused.');
  const note = applyEvent([], { type: 'session.retry.scheduled', data: { attempt: 2, error: { message: '{"code":429,"message":"Slow down"}' } } })[0] as any;
  expect(note.text).toBe('The model request failed: Slow down (429). Trying again (attempt 2).');
});

test('history parts and live final events use matching keys across reconnect snapshots',()=>{
 let items=fromHistory([{id:'assistant_fixture',type:'assistant',content:[{type:'text',text:'Partial'},{type:'reasoning',text:'Thinking'}]}]);
 items=applyEvent(items,{type:'session.text.ended',data:{assistantMessageID:'assistant_fixture',ordinal:0,text:'Complete answer'}});
 items=applyEvent(items,{type:'session.reasoning.ended',data:{assistantMessageID:'assistant_fixture',ordinal:0,text:'Finished thought'}});
 expect(items).toHaveLength(2);expect(items[0]).toMatchObject({kind:'text',text:'Complete answer'});expect(items[1]).toMatchObject({kind:'reasoning',text:'Finished thought'});
});

test('the plan restores explicit checklists and ignores quoted/code examples',()=>{
  const text='Plan:\n- [x] Inspect files\n- [/] Implement\n- [ ] Verify\n- [-] Cancelled\n\n```md\n- [x] Example only\n```\n> - [x] Quoted example';
  expect(latestTodos(fromHistory([{id:'a',type:'assistant',content:[{type:'text',text}]}]))).toEqual([{content:'Inspect files',status:'completed'},{content:'Implement',status:'in_progress'},{content:'Verify',status:'pending'},{content:'Cancelled',status:'cancelled'}]);
  expect(latestTodos([{kind:'text',key:'a',text},{kind:'text',key:'b',text:'- [x] Finish'}])).toEqual([{content:'Finish',status:'completed'}]);
  expect(latestTodos([{kind:'text',key:'a',text:'- Ordinary list\n- Another item'}])).toEqual([]);
});
test('nested task updates restore from Code Mode metadata; failed direct updates do not replace them',()=>{
  const todos=[{content:'Nested task',status:'completed' as const}];const metadata={toolCalls:[{tool:'tools.todowrite',status:'completed',input:{todos}}]};
  let items=applyEvent([],{type:'session.tool.input.started',data:{id:'exec',name:'execute'}});
  items=applyEvent(items,{type:'session.tool.progress',data:{id:'exec',metadata}});expect(latestTodos(items)).toEqual(todos);
  expect(latestTodos(fromHistory([{id:'a',type:'assistant',content:[{type:'tool',id:'exec',name:'execute',state:{status:'completed',metadata}}]}]))).toEqual(todos);
  items.push({kind:'tool',key:'bad',name:'todowrite',status:'failed',input:{todos:[{content:'Rejected',status:'pending'}]}});expect(latestTodos(items)).toEqual(todos);
  items.push({kind:'tool',key:'clear',name:'todowrite',status:'done',input:{todos:[]}});expect(latestTodos(items)).toEqual([]);
});

test('the model search is forgiving: separators, provider names and prefixes, word starts and short abbreviations, best first', () => {
  const ms = ['ag/claude-opus-5-5', 'ag/claude-opus-5-5-high', 'ag/claude-sonnet-5-5-high', 'ag/claude-sonnet-5-5-low', 'cx/gpt-6.1-sol', 'cx/gpt-6.1-terra', 'oc/qwen3.6-plus-free']
    .map(id => ({ id: '9rhit2/' + id, name: id, provider: '9RHit2', usable: true }));
  ms.push({ id: 'opencode/big-pickle', name: 'Big Pickle', provider: 'OpenCode Free', usable: true }, { id: 'kilo/qwen3-coder', name: 'Qwen3 Coder', provider: 'Kilo Free', usable: false });
  const names = (q: string) => matchModels(ms, '', q).map(m => m.name);
  expect(names('opus55')).toEqual(['ag/claude-opus-5-5', 'ag/claude-opus-5-5-high']);
  expect(names('gpt61')).toEqual(['cx/gpt-6.1-sol', 'cx/gpt-6.1-terra']);
  expect(names('6.1')).toEqual(['cx/gpt-6.1-sol', 'cx/gpt-6.1-terra']);
  expect(names('son hi')).toEqual(['ag/claude-sonnet-5-5-high']);
  expect(names('cx sol')).toEqual(['cx/gpt-6.1-sol']);
  expect(names('cop')).toEqual(['ag/claude-opus-5-5', 'ag/claude-opus-5-5-high']);
  expect(names('9rhit2 opus')).toEqual(['ag/claude-opus-5-5', 'ag/claude-opus-5-5-high']);
  expect(names('kilo qwen')).toEqual(['Qwen3 Coder']);
  expect(names('qwen')).toEqual(['oc/qwen3.6-plus-free', 'Qwen3 Coder']); // usable first
  expect(names('xyzzy')).toEqual([]);
});

test('question forms: shown fields follow earlier answers, required ones gate sending, and "(Recommended)" becomes a badge', async () => {
  const { formActive, formAnswer, formReady, splitRecommended } = await import('../src/agent-logic');
  const fields = [{ key: 'q0', type: 'string', options: [{ value: 'Terminal', label: 'Terminal (Recommended)' }], custom: true, required: true },
    { key: 'q1', type: 'multiselect', options: [{ value: 'a', label: 'A' }], when: [{ key: 'q0', op: 'eq', value: 'Web' }] },
    { key: 'q2', type: 'external', required: true }, { key: 'q3', type: 'string' }];
  expect(formReady(fields, {})).toBe(false);
  expect(formReady(fields, { q0: 'My own answer' })).toBe(true);
  expect(formActive(fields[1], { q0: 'Terminal' })).toBe(false); expect(formActive(fields[1], { q0: 'Web' })).toBe(true);
  // Hidden, external and empty answers are not sent.
  expect(formAnswer(fields, { q0: 'Terminal', q1: ['a'], q2: 'x', q3: '' })).toEqual({ q0: 'Terminal' });
  expect(formAnswer(fields, { q0: 'Web', q1: ['a', 'typed'] })).toEqual({ q0: 'Web', q1: ['a', 'typed'] });
  expect(splitRecommended('Terminal dashboard (Recommended)')).toEqual({ label: 'Terminal dashboard', recommended: true });
  expect(splitRecommended('Local files only')).toEqual({ label: 'Local files only', recommended: false });
});
test('a queued message waits outside the conversation until the agent takes it in, steers, or is taken back', () => {
  const q = (id: string, text: string, delivery = 'queue') => ({ type: 'session.inbox.enqueued', data: { inboxID: id, item: { type: 'user', delivery, payload: { text } } } });
  let items: Item[] = [{ kind: 'user', key: 'u0', text: 'start' }];
  for (const e of [q('q1', 'then the changelog'), q('s1', 'use tabs', 'steer'), q('q2', 'and the README'), q('q3', 'never mind')]) items = applyEvent(items, e);
  expect(items.map(i => [i.kind, i.key])).toEqual([['user', 'u0'], ['queued', 'q1'], ['user', 's1'], ['queued', 'q2'], ['queued', 'q3']]);
  items = applyEvent(items, { type: 'session.inbox.cancelled', data: { inboxID: 'q3' } });
  items = applyEvent(items, { type: 'session.inbox.delivery.changed', data: { inboxID: 'q2', delivery: 'steer' } });
  items = applyEvent(items, { type: 'session.inbox.delivered', data: { inboxID: 'q1' } });
  expect(items.map(i => [i.kind, i.key])).toEqual([['user', 'u0'], ['user', 's1'], ['user', 'q2'], ['user', 'q1']]);
  // Delivered again, or unknown: nothing changes.
  expect(applyEvent(items, { type: 'session.inbox.delivered', data: { inboxID: 'q1' } })).toBe(items);
  // Reopened: the engine's inbox list gives back what still waits; only user messages.
  expect(fromInbox([{ id: 'q9', type: 'user', delivery: 'queue', payload: { text: 'later' } }, { id: 'c1', type: 'compaction', delivery: 'queue', payload: {} }, { id: 's9', type: 'user', delivery: 'steer', payload: { text: 'now' } }]))
    .toEqual([{ kind: 'queued', key: 'q9', text: 'later' }, { kind: 'user', key: 's9', text: 'now' }]);
});
