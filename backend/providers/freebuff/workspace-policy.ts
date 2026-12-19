import { transform, type ProviderBridge } from '../native-transform';

const COOKIE_PREFIX = '__Secure-next-auth.session-token=';
const MAX_PROMPT_BYTES = 65_536;
const UUID_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const PROJECT_ID_RE = /^[A-Za-z0-9_-]{1,200}$/;
const ALLOWED_OPENAI_KEYS = new Set(['model', 'messages', 'stream', 'workspace_id']);
const UNSUPPORTED_MSG =
  'workspace bridge accepts one new user text message, not replayed history/system/tools; use /v1/agent/turns';
const PROMPT_ERR = 'prompt must contain 1..65536 bytes of text';

function isPlainObject(v: unknown): v is Record<string, any> {
  return !!v && typeof v === 'object' && !Array.isArray(v);
}

function callWorkspace(command: object, bridge?: ProviderBridge) {
  if (!bridge) return null;
  const invalid = () => Error('Invalid native Freebuff workspace policy result.');
  return { result: transform({ op: 'workspace', command }, bridge, invalid), invalid };
}

export function hasSecureSessionCookiePolicy(cookie: string, bridge?: ProviderBridge): boolean {
  const native = callWorkspace({ op: 'has_session_cookie', cookie }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.ok !== 'boolean') {
      throw native.invalid();
    }
    return native.result.ok;
  }
  return cookie
    .split(';')
    .map(p => p.trim())
    .some(p => p.startsWith(COOKIE_PREFIX) && p.length > COOKIE_PREFIX.length);
}

export function validateWorkspaceConfigPolicy(
  input: {
    enabled: boolean;
    workspaceId: string;
    deviceSessionId: string;
    bindingId: string;
    instanceId: string;
    projectId: string;
    model: string;
    effort: string;
  },
  bridge?: ProviderBridge,
): { ok: true } | { ok: false; error: string } {
  const native = callWorkspace(
    {
      op: 'validate_config',
      enabled: input.enabled,
      workspace_id: input.workspaceId,
      device_session_id: input.deviceSessionId,
      binding_id: input.bindingId,
      instance_id: input.instanceId,
      project_id: input.projectId,
      model: input.model,
      effort: input.effort,
    },
    bridge,
  );
  if (native) {
    const r = native.result;
    if (!isPlainObject(r) || typeof r.ok !== 'boolean') throw native.invalid();
    if (!r.ok) {
      if (typeof r.error !== 'string') throw native.invalid();
      return { ok: false, error: r.error };
    }
    return { ok: true };
  }
  if (!input.enabled) return { ok: true };
  for (const [name, value] of [
    ['workspaceId', input.workspaceId],
    ['deviceSessionId', input.deviceSessionId],
    ['bindingId', input.bindingId],
    ['instanceId', input.instanceId],
  ] as const) {
    if (!UUID_RE.test(String(value || '').trim())) {
      return { ok: false, error: `workspace.${name} must be a UUID` };
    }
  }
  if (!input.projectId || !PROJECT_ID_RE.test(input.projectId)) {
    return {
      ok: false,
      error: 'workspace.projectId must be 1\u2013200 alphanumeric/-/_ characters',
    };
  }
  if (!input.model || !input.model.trim() || !['low', 'medium', 'high'].includes(input.effort)) {
    return { ok: false, error: 'workspace model/effort is invalid' };
  }
  return { ok: true };
}

export function validateWorkspacePromptPolicy(
  prompt: unknown,
  bridge?: ProviderBridge,
): { ok: true; prompt: string } | { ok: false; error: string } {
  const native = callWorkspace({ op: 'validate_prompt', prompt: prompt ?? null }, bridge);
  if (native) {
    const r = native.result;
    if (!isPlainObject(r) || typeof r.ok !== 'boolean') throw native.invalid();
    if (!r.ok) {
      if (typeof r.error !== 'string') throw native.invalid();
      return { ok: false, error: r.error };
    }
    if (typeof r.prompt !== 'string') throw native.invalid();
    return { ok: true, prompt: r.prompt };
  }
  if (typeof prompt !== 'string' || !prompt.trim()) {
    return { ok: false, error: PROMPT_ERR };
  }
  if (Buffer.byteLength(prompt, 'utf8') > MAX_PROMPT_BYTES) {
    return { ok: false, error: PROMPT_ERR };
  }
  return { ok: true, prompt };
}

export function extractWorkspaceOpenAiPromptPolicy(
  body: any,
  workspaceId: string,
  model: string,
  allowImplicitWorkspaceId: boolean,
  bridge?: ProviderBridge,
): { ok: true; prompt: string } | { ok: false; error: string } {
  const native = callWorkspace(
    {
      op: 'extract_openai_prompt',
      body: body ?? null,
      workspace_id: workspaceId,
      model,
      allow_implicit_workspace_id: allowImplicitWorkspaceId,
    },
    bridge,
  );
  if (native) {
    const r = native.result;
    if (!isPlainObject(r) || typeof r.ok !== 'boolean') throw native.invalid();
    if (!r.ok) {
      if (typeof r.error !== 'string') throw native.invalid();
      return { ok: false, error: r.error };
    }
    if (typeof r.prompt !== 'string') throw native.invalid();
    return { ok: true, prompt: r.prompt };
  }
  if (!body || typeof body !== 'object' || Array.isArray(body)) {
    return { ok: false, error: 'request must be an object' };
  }
  for (const key of Object.keys(body)) {
    if (!ALLOWED_OPENAI_KEYS.has(key)) {
      return { ok: false, error: `unsupported workspace bridge option: ${key}` };
    }
  }
  if (!allowImplicitWorkspaceId || body.workspace_id !== undefined) {
    if (body.workspace_id !== workspaceId) {
      return { ok: false, error: 'workspace_id must match the configured persistent agent' };
    }
  }
  if (body.model !== undefined && body.model !== model) {
    const bare = String(body.model).includes('/') ? String(body.model).split('/').slice(1).join('/') : '';
    if (body.model !== model && bare !== model) {
      return { ok: false, error: 'model must match the configured workspace model' };
    }
  }
  if (body.stream !== undefined && typeof body.stream !== 'boolean') {
    return { ok: false, error: 'stream must be boolean' };
  }
  const messages = body.messages;
  if (!Array.isArray(messages) || messages.length !== 1) {
    return { ok: false, error: UNSUPPORTED_MSG };
  }
  const msg = messages[0];
  if (
    !msg ||
    typeof msg !== 'object' ||
    msg.role !== 'user' ||
    Object.keys(msg).some(k => k !== 'role' && k !== 'content')
  ) {
    return { ok: false, error: UNSUPPORTED_MSG };
  }
  return validateWorkspacePromptPolicy(msg.content);
}

export function workspaceUsageToOpenAiPolicy(
  value: any,
  bridge?: ProviderBridge,
): { prompt_tokens: number; completion_tokens: number; total_tokens: number } {
  const native = callWorkspace({ op: 'usage_to_openai', usage: value ?? null }, bridge);
  if (native) {
    const r = native.result;
    if (
      !isPlainObject(r) ||
      typeof r.prompt_tokens !== 'number' ||
      typeof r.completion_tokens !== 'number' ||
      typeof r.total_tokens !== 'number'
    ) {
      throw native.invalid();
    }
    return {
      prompt_tokens: r.prompt_tokens,
      completion_tokens: r.completion_tokens,
      total_tokens: r.total_tokens,
    };
  }
  return {
    prompt_tokens: Number(value?.inputTokens) || 0,
    completion_tokens: Number(value?.outputTokens) || 0,
    total_tokens: Number(value?.totalTokens) || 0,
  };
}

export function workspaceEventToOpenAiChunkPolicy(
  event: Record<string, any>,
  runId: string,
  model: string,
  created: number,
  bridge?: ProviderBridge,
): Record<string, any> | null {
  const native = callWorkspace(
    { op: 'event_to_openai_chunk', event, run_id: runId, model, created },
    bridge,
  );
  if (native) {
    if (native.result === null) return null;
    if (!isPlainObject(native.result)) throw native.invalid();
    return native.result;
  }
  if (event.type === 'accepted') {
    return {
      id: `chatcmpl-${runId}`,
      object: 'chat.completion.chunk',
      created,
      model,
      choices: [{ index: 0, delta: { role: 'assistant' }, finish_reason: null }],
    };
  }
  if (event.type === 'text') {
    return {
      id: `chatcmpl-${runId}`,
      object: 'chat.completion.chunk',
      created,
      model,
      choices: [{ index: 0, delta: { content: event.text }, finish_reason: null }],
    };
  }
  if (event.type === 'reasoning') {
    return {
      id: `chatcmpl-${runId}`,
      object: 'chat.completion.chunk',
      created,
      model,
      choices: [{ index: 0, delta: { reasoning_content: event.text }, finish_reason: null }],
    };
  }
  if (event.type === 'completed') {
    return {
      id: `chatcmpl-${runId}`,
      object: 'chat.completion.chunk',
      created,
      model,
      choices: [{ index: 0, delta: {}, finish_reason: 'stop' }],
      usage: workspaceUsageToOpenAiPolicy(event.usage),
    };
  }
  return null;
}
