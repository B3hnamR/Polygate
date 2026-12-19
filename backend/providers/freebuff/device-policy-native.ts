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
