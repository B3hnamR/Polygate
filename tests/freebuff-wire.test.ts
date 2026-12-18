import { expect, test } from 'bun:test';
import {
  OFFICIAL_ROOT_TOOL_CATALOG,
  prepareFreebuffWirePayload,
  translateFreebuffSseResponse,
} from '../backend/providers/freebuff/wire';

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
      },
      required: ['command'],
    },
  },
};

function sseResponse(events: string[]): Response {
  const encoder = new TextEncoder();
  const stream = new ReadableStream<Uint8Array>({
    start(controller) {
      for (const event of events) controller.enqueue(encoder.encode(event));
      controller.close();
    },
  });
  return new Response(stream, { status: 200, headers: { 'content-type': 'text/event-stream' } });
}

async function readSseData(resp: Response): Promise<any[]> {
  const text = await resp.text();
  const chunks: any[] = [];
  for (const line of text.split(/\r?\n/)) {
    if (!line.startsWith('data:')) continue;
    const data = line.slice(5).trim();
    if (!data || data === '[DONE]') continue;
    chunks.push(JSON.parse(data));
  }
  return chunks;
}

test('prepareFreebuffWirePayload injects the official root prompt and catalog without dropping client controls', () => {
  const body = {
    model: 'fbm1.handle',
    messages: [
      { role: 'system', content: 'client system rules' },
      { role: 'user', content: 'hi' },
    ],
    tools: [READ_TOOL, BASH_TOOL],
    temperature: 0.2,
    stream: true,
    codebuff_metadata: { cost_mode: 'free', surface: 'cli' },
  };
  const { payload, toolPlan } = prepareFreebuffWirePayload(body, {
    modelLabel: 'Gemini 4 Argon',
    date: '2026-12-17',
  });

  expect(payload.messages[0].role).toBe('system');
  expect(payload.messages[0].content.startsWith('You are Buffy, the coding agent behind Freebuff.')).toBe(true);
  expect(payload.messages[0].content).toContain('Current date: December 17, 2026.');
  expect(payload.messages[0].content).toContain('Model: Gemini 4 Argon.');
  expect(payload.messages[0].content.endsWith('client system rules')).toBe(true);
  expect(payload.tools.length).toBe(OFFICIAL_ROOT_TOOL_CATALOG.length);
  expect(payload.tools.length).toBe(17);
  expect(payload.provider.data_collection).toBe('deny');
  expect(payload.temperature).toBe(0.2);
  expect(payload.codebuff_metadata.cost_mode).toBe('free');
  expect(toolPlan.enabled).toBe(true);
  expect(toolPlan.officialToClient.get('read_files')?.clientName).toBe('read');
  expect(toolPlan.officialToClient.get('run_terminal_command')?.clientName).toBe('bash');
});

test('prepareFreebuffWirePayload omits tools for tool-free requests', () => {
  const { payload, toolPlan } = prepareFreebuffWirePayload({
    model: 'fbm1.handle',
    messages: [{ role: 'user', content: 'hello' }],
    tools: [],
  });
  expect(payload.tools).toBeUndefined();
  expect(payload.messages[0].role).toBe('system');
  expect(payload.messages[0].content.startsWith('You are Buffy, the coding agent behind Freebuff.')).toBe(true);
  expect(toolPlan.enabled).toBe(false);
});

test('prepareFreebuffWirePayload rewrites client tool-call history to the official shapes', () => {
  const body = {
    model: 'fbm1.handle',
    tools: [READ_TOOL, EDIT_TOOL, BASH_TOOL],
    messages: [
      { role: 'system', content: 'client system' },
      { role: 'user', content: 'change it' },
      {
        role: 'assistant',
        content: null,
        tool_calls: [
          {
            id: 'call_read',
            type: 'function',
            function: { name: 'read', arguments: JSON.stringify({ file_path: 'src/a.ts', offset: 10, limit: 20 }) },
          },
          {
            id: 'call_edit',
            type: 'function',
            function: {
              name: 'edit',
              arguments: JSON.stringify({ file_path: 'src/a.ts', old_string: 'old', new_string: 'new', replace_all: true }),
            },
          },
          {
            id: 'call_bash',
            type: 'function',
            function: { name: 'bash', arguments: JSON.stringify({ command: 'bun test', workdir: 'app', timeout: 5000 }) },
          },
        ],
      },
      { role: 'tool', tool_call_id: 'call_read', content: 'content' },
    ],
  };

  const { payload } = prepareFreebuffWirePayload(body);
  const assistant = payload.messages.find((m: any) => m.role === 'assistant');
  expect(assistant.tool_calls[0].function.name).toBe('read_files');
  expect(JSON.parse(assistant.tool_calls[0].function.arguments)).toEqual({
    paths: [{ path: 'src/a.ts', offset: 10, limit: 20 }],
  });
  expect(assistant.tool_calls[1].function.name).toBe('str_replace');
  expect(JSON.parse(assistant.tool_calls[1].function.arguments)).toEqual({
    path: 'src/a.ts',
    replacements: [{ oldString: 'old', newString: 'new', allowMultiple: true }],
  });
  expect(assistant.tool_calls[2].function.name).toBe('run_terminal_command');
  expect(JSON.parse(assistant.tool_calls[2].function.arguments)).toEqual({
    command: 'bun test',
    cwd: 'app',
    timeout_seconds: 5,
  });
});

test('translateFreebuffSseResponse maps streamed official tool calls back to client names and arguments', async () => {
  const { toolPlan } = prepareFreebuffWirePayload({
    model: 'fbm1.handle',
    messages: [{ role: 'user', content: 'read' }],
    tools: [READ_TOOL, BASH_TOOL],
  });
  const resp = sseResponse([
    ': connected 2026-12-17T00:00:00.000Z\n\n',
    `data: ${JSON.stringify({
      id: 'chatcmpl-1',
      object: 'chat.completion.chunk',
      created: 1,
      model: 'fbc/test',
      choices: [{ index: 0, delta: { tool_calls: [{ index: 0, id: 'call_1', type: 'function', function: { name: 'read_files', arguments: '{"paths":[{"path":"src/a.ts",' } }] }, finish_reason: null }],
    })}\n\n`,
    `data: ${JSON.stringify({
      id: 'chatcmpl-1',
      object: 'chat.completion.chunk',
      created: 1,
      model: 'fbc/test',
      choices: [{ index: 0, delta: { tool_calls: [{ index: 0, function: { arguments: '"offset":5}]}' } }] }, finish_reason: null }],
    })}\n\n`,
    `data: ${JSON.stringify({
      id: 'chatcmpl-1',
      object: 'chat.completion.chunk',
      created: 1,
      model: 'fbc/test',
      choices: [{ index: 0, delta: {}, finish_reason: 'tool_calls' }],
    })}\n\n`,
    'data: [DONE]\n\n',
  ]);

  const translated = translateFreebuffSseResponse(resp, toolPlan);
  const chunks = await readSseData(translated);
  const toolChunk = chunks.find(chunk => chunk.choices?.[0]?.delta?.tool_calls);
  expect(toolChunk).toBeDefined();
  const call = toolChunk.choices[0].delta.tool_calls[0];
  expect(call.function.name).toBe('read');
  expect(JSON.parse(call.function.arguments)).toEqual({ file_path: 'src/a.ts', offset: 5 });
  expect(chunks.some(chunk => chunk.choices?.[0]?.finish_reason === 'tool_calls')).toBe(true);
});

test('translateFreebuffSseResponse splits bulk str_replace calls for single-edit client tools', async () => {
  const { toolPlan } = prepareFreebuffWirePayload({
    model: 'fbm1.handle',
    messages: [{ role: 'user', content: 'edit' }],
    tools: [EDIT_TOOL],
  });
  const resp = sseResponse([
    `data: ${JSON.stringify({
      id: 'chatcmpl-2',
      object: 'chat.completion.chunk',
      created: 1,
      model: 'fbc/test',
      choices: [{
        index: 0,
        delta: {
          tool_calls: [{
            index: 0,
            id: 'call_2',
            type: 'function',
            function: {
              name: 'str_replace',
              arguments: JSON.stringify({
                path: 'src/a.ts',
                replacements: [
                  { oldString: 'one', newString: 'two' },
                  { oldString: 'three', newString: 'four', allowMultiple: true },
                ],
              }),
            },
          }],
        },
        finish_reason: null,
      }],
    })}\n\n`,
    `data: ${JSON.stringify({
      id: 'chatcmpl-2',
      object: 'chat.completion.chunk',
      created: 1,
      model: 'fbc/test',
      choices: [{ index: 0, delta: {}, finish_reason: 'tool_calls' }],
    })}\n\n`,
    'data: [DONE]\n\n',
  ]);

  const chunks = await readSseData(translateFreebuffSseResponse(resp, toolPlan));
  const calls = chunks.flatMap(chunk => chunk.choices?.[0]?.delta?.tool_calls ?? []);
  expect(calls.length).toBe(2);
  expect(calls[0].function.name).toBe('edit');
  expect(JSON.parse(calls[0].function.arguments)).toEqual({ file_path: 'src/a.ts', old_string: 'one', new_string: 'two' });
  expect(calls[1].id).toBe('call_2-1');
  expect(JSON.parse(calls[1].function.arguments)).toEqual({
    file_path: 'src/a.ts',
    old_string: 'three',
    new_string: 'four',
    replace_all: true,
  });
});
