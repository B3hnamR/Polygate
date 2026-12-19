import { createHash } from 'node:crypto';
import { transform, type ProviderBridge } from '../native-transform';
import { PROJECT_ID_RE, UUID_RE } from './workspace';

function isPlainObject(v: unknown): v is Record<string, any> {
  return !!v && typeof v === 'object' && !Array.isArray(v);
}

function callDevice(command: object, bridge?: ProviderBridge) {
  if (!bridge) return null;
  const invalid = () => Error('Invalid native Freebuff device policy result.');
  return { result: transform({ op: 'device', command }, bridge, invalid), invalid };
}

function bindingIdPart(id: string): number | string {
  const numeric = Number(id);
  return Number.isSafeInteger(numeric) ? numeric : id;
}

export function deviceIdentityPolicy(sha256Hex: string, bridge?: ProviderBridge): string {
  const native = callDevice({ op: 'device_identity', sha256_hex: sha256Hex }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.id !== 'string') {
      throw native.invalid();
    }
    return native.result.id;
  }
  return `${sha256Hex.slice(0, 8)}-${sha256Hex.slice(8, 12)}-4${sha256Hex.slice(13, 16)}-a${sha256Hex.slice(17, 20)}-${sha256Hex.slice(20, 32)}`;
}

export function folderBindingPolicy(
  input: {
    apiHost: string;
    accountId: string;
    installId: string;
    folderPath: string;
    dev: string;
    ino: string;
  },
  bridge?: ProviderBridge,
): string {
  const native = callDevice(
    {
      op: 'folder_binding',
      api_host: input.apiHost,
      account_id: input.accountId,
      install_id: input.installId,
      folder_path: input.folderPath,
      dev: input.dev,
      ino: input.ino,
    },
    bridge,
  );
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.binding_id !== 'string') {
      throw native.invalid();
    }
    return native.result.binding_id;
  }
  const digest = createHash('sha256')
    .update(
      JSON.stringify([
        input.apiHost.replace(/\/+$/, ''),
        input.accountId,
        input.installId,
        input.folderPath,
        bindingIdPart(input.dev),
        bindingIdPart(input.ino),
      ]),
    )
    .digest('hex');
  return deviceIdentityPolicy(digest);
}

export function validateDeviceConfigPolicy(
  input: {
    enabled: boolean;
    deviceId: string;
    bindingId: string;
    cwd: string;
    cwdIsAbs: boolean;
    cwdIsDir: boolean;
    projectId: string;
  },
  bridge?: ProviderBridge,
): { ok: true } | { ok: false; error: string } {
  const native = callDevice(
    {
      op: 'validate_config',
      enabled: input.enabled,
      device_id: input.deviceId,
      binding_id: input.bindingId,
      cwd: input.cwd,
      cwd_is_abs: input.cwdIsAbs,
      cwd_is_dir: input.cwdIsDir,
      project_id: input.projectId,
    },
    bridge,
  );
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.ok !== 'boolean') {
      throw native.invalid();
    }
    if (!native.result.ok) {
      if (typeof native.result.error !== 'string') throw native.invalid();
      return { ok: false, error: native.result.error };
    }
    return { ok: true };
  }
  if (!input.enabled) return { ok: true };
  if (!UUID_RE.test(input.deviceId.trim())) {
    return { ok: false, error: 'deviceWorker.deviceId must be a UUID' };
  }
  if (!UUID_RE.test(input.bindingId.trim())) {
    return { ok: false, error: 'deviceWorker.bindingId must be a UUID' };
  }
  if (!input.cwd.trim() || !input.cwdIsAbs) {
    return { ok: false, error: 'deviceWorker.cwd must be an absolute path' };
  }
  if (!input.cwdIsDir) {
    return { ok: false, error: 'deviceWorker.cwd must be an existing directory' };
  }
  if (!input.projectId || !PROJECT_ID_RE.test(input.projectId)) {
    return {
      ok: false,
      error: 'deviceWorker.projectId must be 1\u2013200 alphanumeric/-/_ characters',
    };
  }
  return { ok: true };
}

export function toolManifestPolicy(
  safetyMode: 'read_only' | 'full_tools' = 'read_only',
  bridge?: ProviderBridge,
) {
  const native = callDevice({ op: 'tool_manifest', safety_mode: safetyMode }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || !Array.isArray(native.result.tools)) {
      throw native.invalid();
    }
    return native.result.tools;
  }
  const base = [
    {
      name: 'read_file',
      description: 'Read small text files under the bound folder.',
      inputSchema: {
        type: 'object',
        properties: { filePaths: { type: 'array', items: { type: 'string' } } },
        required: ['filePaths'],
      },
      endsAgentStep: false,
    },
    {
      name: 'read_image',
      description: 'Read an image file inside the bound folder.',
      inputSchema: {
        type: 'object',
        properties: { filePath: { type: 'string' } },
        required: ['filePath'],
      },
      endsAgentStep: false,
    },
    {
      name: 'list_directory',
      description: 'List entries under a directory inside the bound folder.',
      inputSchema: {
        type: 'object',
        properties: { path: { type: 'string' } },
        required: [],
      },
      endsAgentStep: false,
    },
    {
      name: 'glob',
      description: 'Match relative file patterns inside the bound folder.',
      inputSchema: {
        type: 'object',
        properties: {
          pattern: { type: 'string' },
          cwd: { type: 'string' },
          max_results: { type: 'number' },
        },
        required: ['pattern'],
      },
      endsAgentStep: false,
    },
    {
      name: 'code_search',
      description: 'Search text or regex inside files under the bound folder.',
      inputSchema: {
        type: 'object',
        properties: {
          pattern: { type: 'string' },
          cwd: { type: 'string' },
          max_results: { type: 'number' },
        },
        required: ['pattern'],
      },
      endsAgentStep: false,
    },
  ];
  if (safetyMode === 'full_tools') {
    base.push(
      {
        name: 'write_file',
        description: 'Write or overwrite a file strictly inside the bound folder.',
        inputSchema: {
          type: 'object',
          properties: { path: { type: 'string' }, content: { type: 'string' } } as any,
          required: ['path', 'content'],
        },
        endsAgentStep: false,
      },
      {
        name: 'str_replace',
        description: 'Replace text strictly inside a file in the bound folder.',
        inputSchema: {
          type: 'object',
          properties: {
            path: { type: 'string' },
            old_str: { type: 'string' },
            new_str: { type: 'string' },
          } as any,
          required: ['path', 'old_str', 'new_str'],
        },
        endsAgentStep: false,
      },
      {
        name: 'run_terminal_command',
        description: 'Run a bounded command inside the bound folder.',
        inputSchema: {
          type: 'object',
          properties: {
            command: { type: 'string' },
            cwd: { type: 'string' },
            timeout_seconds: { type: 'number' },
          } as any,
          required: ['command'],
        },
        endsAgentStep: false,
      },
    );
  }
  return base;
}

const DRIVE_PREFIX_RE = /^[A-Za-z]:/;
const RESERVED_WIN_RE = /^(?:con|prn|aux|nul|com[1-9]|lpt[1-9])(?:\.|$)/i;
const READ_TOOLS = new Set([
  'read_image',
  'read_files',
  'read_file',
  'list_directory',
  'glob',
  'code_search',
  'end_turn',
]);
const PLAN_MODE_REFUSAL = 'Plan mode cannot change files. Present the plan instead.';

export function validateRelPathPolicy(
  input: { rel: string; isAbs: boolean; isWin32: boolean },
  bridge?: ProviderBridge,
): { ok: true; parts: string[] } | { ok: false; error: string } {
  const native = callDevice(
    { op: 'validate_rel_path', rel: input.rel, is_abs: input.isAbs, is_win32: input.isWin32 },
    bridge,
  );
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.ok !== 'boolean') {
      throw native.invalid();
    }
    if (!native.result.ok) {
      if (typeof native.result.error !== 'string') throw native.invalid();
      return { ok: false, error: native.result.error };
    }
    if (
      !Array.isArray(native.result.parts) ||
      native.result.parts.some((p: unknown) => typeof p !== 'string')
    ) {
      throw native.invalid();
    }
    return { ok: true, parts: native.result.parts as string[] };
  }
  if (!input.rel || input.rel.length > 512 || input.rel.includes('\0')) {
    return { ok: false, error: 'invalid path' };
  }
  if (
    input.isAbs ||
    DRIVE_PREFIX_RE.test(input.rel) ||
    input.rel.startsWith('/') ||
    input.rel.startsWith('\\')
  ) {
    return { ok: false, error: 'absolute paths not allowed' };
  }
  const rawParts = input.rel.split(/[\\/]+/);
  const parts: string[] = [];
  for (let i = 0; i < rawParts.length; i++) {
    const seg = rawParts[i];
    if (!seg) continue;
    if (seg === '.' || seg === '..') return { ok: false, error: 'path escapes sandbox' };
    if (input.isWin32 && RESERVED_WIN_RE.test(seg)) {
      return { ok: false, error: 'reserved device name not allowed' };
    }
    parts.push(seg);
  }
  if (!parts.length) return { ok: false, error: 'path escapes sandbox' };
  return { ok: true, parts };
}

export type DeviceGateResult =
  | { action: 'manifest' | 'receipt' | 'read_tool' | 'execute' }
  | { action: 'refuse'; code: string | null; message: string };

export function gateDeviceOperationPolicy(
  input: { method: string; toolName: string; safetyMode: string; scopeMode: string },
  bridge?: ProviderBridge,
): DeviceGateResult {
  const native = callDevice(
    {
      op: 'gate_operation',
      method: input.method,
      tool_name: input.toolName,
      safety_mode: input.safetyMode,
      scope_mode: input.scopeMode,
    },
    bridge,
  );
  if (native) {
    const r = native.result;
    if (!isPlainObject(r) || typeof r.action !== 'string') throw native.invalid();
    if (
      r.action === 'manifest' ||
      r.action === 'receipt' ||
      r.action === 'read_tool' ||
      r.action === 'execute'
    ) {
      return { action: r.action };
    }
    if (
      r.action === 'refuse' &&
      (r.code === null || typeof r.code === 'string') &&
      typeof r.message === 'string'
    ) {
      return { action: 'refuse', code: r.code, message: r.message };
    }
    throw native.invalid();
  }
  if (input.method === 'manifest') return { action: 'manifest' };
  if (input.method === 'receipt') return { action: 'receipt' };
  if (input.method === 'tool' && READ_TOOLS.has(input.toolName)) return { action: 'read_tool' };
  if (input.method !== 'tool' && input.method !== 'exec') {
    return { action: 'refuse', code: 'refused', message: 'unsupported method' };
  }
  if (input.safetyMode !== 'full_tools') {
    return {
      action: 'refuse',
      code: 'refused',
      message: `Device Worker is in Read-Only mode (${input.toolName || input.method} requires Full Local Tools mode)`,
    };
  }
  if (
    input.method === 'tool' &&
    input.scopeMode === 'plan' &&
    ['write_file', 'str_replace', 'apply_patch'].includes(input.toolName)
  ) {
    return { action: 'refuse', code: null, message: PLAN_MODE_REFUSAL };
  }
  return { action: 'execute' };
}
