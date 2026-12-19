import { strict as assert } from 'node:assert';
import {
  buildOfficialRootPrompt,
  buildToolTranslationPlan,
  prepareFreebuffWirePayload,
  toolPlanToJson,
  translateOfficialCallToClient,
} from '../backend/providers/freebuff/wire';
import type { ProviderBridge } from '../backend/providers/native-transform';

const READ_TOOL = {
  type: 'function',
  function: {
    name: 'read',
    parameters: {
      type: 'object',
      properties: {
        file_path: { type: 'string' },
        offset: { type: 'number' },
        limit: { type: 'number' },
      },
      required: ['file_path'],
    },
  },
};

const READ_END_LINE_TOOL = {
  type: 'function',
  function: {
    name: 'view_file',
    parameters: {
      type: 'object',
      properties: {
        path: { type: 'string' },
        start_line: { type: 'number' },
        end_line: { type: 'number' },
      },
      required: ['path'],
    },
  },
};

const EDIT_TOOL = {
  type: 'function',
  function: {
    name: 'edit',
    parameters: {
      type: 'object',
      properties: {
        file_path: { type: 'string' },
        old_string: { type: 'string' },
        new_string: { type: 'string' },
        replace_all: { type: 'boolean' },
      },
      required: ['file_path', 'old_string', 'new_string'],
    },
  },
};

const BULK_EDIT_TOOL = {
  type: 'function',
  function: {
    name: 'apply_patch',
    parameters: {
      type: 'object',
      properties: {
        path: { type: 'string' },
        edits: {
          type: 'array',
          items: {
            type: 'object',
            properties: { oldText: { type: 'string' }, newText: { type: 'string' } },
          },
        },
      },
    },
  },
};

const BASH_TOOL = {
  type: 'function',
  function: {
    name: 'bash',
    parameters: {
      type: 'object',
      properties: {
        command: { type: 'string' },
        workdir: { type: 'string' },
        timeout: { type: 'number' },
        run_in_background: { type: 'boolean' },
      },
      required: ['command'],
    },
  },
};

const TODO_TOOL = {
  type: 'function',
  function: {
    name: 'todowrite',
    parameters: {
      type: 'object',
      properties: {
        action: { type: 'string' },
        todos: {
          type: 'array',
          items: {
            type: 'object',
            properties: { content: { type: 'string' }, status: { type: 'string' } },
          },
        },
      },
    },
  },
};

export function verifyFreebuffWire(bridge: ProviderBridge) {
  let count = 0;
  const dateOpts = { modelLabel: 'Gemini 4 Argon', date: '2026-12-17' };

  assert.equal(buildOfficialRootPrompt(dateOpts, bridge), buildOfficialRootPrompt(dateOpts));
  count++;
  assert.equal(
    buildOfficialRootPrompt({ modelLabel: '   ', date: '2026-12-17' }, bridge),
    buildOfficialRootPrompt({ modelLabel: '   ', date: '2026-12-17' }),
  );
  count++;

  for (const tools of [
    [],
    [READ_TOOL, EDIT_TOOL, BASH_TOOL],
    [READ_END_LINE_TOOL, BULK_EDIT_TOOL, TODO_TOOL],
  ]) {
    assert.deepEqual(
      toolPlanToJson(buildToolTranslationPlan(tools, bridge)),
      toolPlanToJson(buildToolTranslationPlan(tools)),
    );
    count++;
  }

  const bodies: Record<string, any>[] = [
    {
      model: 'fbm1.handle',
      messages: [
        { role: 'system', content: 'client system' },
        { role: 'developer', content: [{ type: 'text', text: 'dev rules' }] },
        { role: 'user', content: 'hi' },
      ],
      tools: [READ_TOOL, EDIT_TOOL, BASH_TOOL, TODO_TOOL],
      temperature: 0.2,
      stream: true,
      tool_choice: { type: 'function', function: { name: 'read' } },
    },
    {
      model: 'fbm1.handle',
      messages: [{ role: 'user', content: 'hello' }],
      tools: [],
    },
    {
      model: 'fbm1.handle',
      tools: [READ_TOOL, EDIT_TOOL, BASH_TOOL, TODO_TOOL],
      messages: [
        { role: 'user', content: 'do work' },
        {
          role: 'assistant',
          content: null,
          tool_calls: [
            {
              id: 'c1',
              type: 'function',
              function: { name: 'read', arguments: JSON.stringify({ file_path: 'src/a.ts', offset: 10, limit: 20 }) },
            },
            {
              id: 'c2',
              type: 'function',
              function: { name: 'edit', arguments: JSON.stringify({ file_path: 'src/a.ts', old_string: 'old', new_string: 'new', replace_all: true }) },
            },
            {
              id: 'c3',
              type: 'function',
              function: { name: 'bash', arguments: JSON.stringify({ command: 'bun test', workdir: 'app', timeout: 5000, run_in_background: true }) },
            },
            {
              id: 'c4',
              type: 'function',
              function: { name: 'todowrite', arguments: JSON.stringify({ todos: [{ content: 'step 1', status: 'completed' }, { content: 'step 2', status: 'pending' }] }) },
            },
            {
              id: 'c5',
              type: 'function',
              function: { name: 'read', arguments: '{not-json' },
            },
          ],
        },
        { role: 'tool', tool_call_id: 'c1', name: 'read', content: 'file body' },
      ],
    },
  ];

  for (const body of bodies) {
    const got = prepareFreebuffWirePayload(body, dateOpts, bridge);
    const want = prepareFreebuffWirePayload(body, dateOpts);
    assert.deepEqual(got.payload, want.payload);
    assert.deepEqual(toolPlanToJson(got.toolPlan), toolPlanToJson(want.toolPlan));
    count++;
  }

  const singlePlan = buildToolTranslationPlan([READ_TOOL, EDIT_TOOL, BASH_TOOL, TODO_TOOL]);
  const bulkPlan = buildToolTranslationPlan([READ_END_LINE_TOOL, BULK_EDIT_TOOL]);

  const callCases: Array<[string, string, Record<string, any>, typeof singlePlan]> = [
    ['read_files', 'r1', { paths: [{ path: 'src/a.ts', offset: 5, limit: 10 }, 'src/b.ts'] }, singlePlan],
    ['read_files', 'r2', { paths: [{ path: 'src/a.ts', offset: 5, limit: 10 }] }, bulkPlan],
    ['str_replace', 'e1', { path: 'src/a.ts', replacements: [{ oldString: 'a', newString: 'b' }, { oldString: 'c', newString: 'd', allowMultiple: true }] }, singlePlan],
    ['str_replace', 'e2', { path: 'src/a.ts', replacements: [{ oldString: 'a', newString: 'b' }, { oldString: 'c', newString: 'd' }] }, bulkPlan],
    ['run_terminal_command', 'b1', { command: 'ls', cwd: 'src', timeout_seconds: 5, process_type: 'BACKGROUND' }, singlePlan],
    ['write_todos', 't1', { todos: [{ task: 'do it', completed: true }] }, singlePlan],
  ];

  for (const [officialName, id, args, plan] of callCases) {
    assert.deepEqual(
      translateOfficialCallToClient(officialName, id, args, plan, bridge),
      translateOfficialCallToClient(officialName, id, args, plan),
    );
    count++;
  }

  return count;
}
