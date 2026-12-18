import crypto from 'node:crypto';
import { existsSync, realpathSync, statSync } from 'node:fs';
import path from 'node:path';
import { GatewayError } from '../../queue';
import { freebuffAccounts, freebuffInstallId, freebuffState } from './pool';
import { PROJECT_ID_RE, UUID_RE } from './workspace';
import type { FreebuffDeviceWorkerSettings } from '../../types';

export const MAX_READ_BYTES = 1024 * 1024;
export const MAX_IMAGE_BYTES = 5 * 1024 * 1024;
export const MAX_NDJSON_BUFFER = 1024 * 1024;
export const MAX_EXEC_OUTPUT_BYTES = 1024 * 1024;
export const DEVICE_HEARTBEAT_MS = 10_000;
export const WATCHDOG_MS = DEVICE_HEARTBEAT_MS * 3;
export const RECONNECT_DELAYS_MS = [250, 1000, 3000, 10_000, 30_000];
export const RECEIPT_MS = 10 * 60_000;
export const TOMBSTONE_MS = 35 * 24 * 60 * 60_000;
export const PRUNE_MS = 60 * 60_000;
export const PLAN_MODE_REFUSAL = 'Plan mode cannot change files. Present the plan instead.';

export const DEVICE_SESSION_HEADER = 'x-freebuff-device-session';
export const DEVICE_TOKEN_HEADER = 'x-freebuff-device-token';
export const DEVICE_PROJECT_HEADER = 'x-freebuff-device-project';

export const READ_TOOLS = new Set(['read_image', 'read_files', 'read_file', 'list_directory', 'glob', 'code_search', 'end_turn']);

export function deviceIdentity(sha256Hex: string): string {
  return `${sha256Hex.slice(0, 8)}-${sha256Hex.slice(8, 12)}-4${sha256Hex.slice(13, 16)}-a${sha256Hex.slice(17, 20)}-${sha256Hex.slice(20, 32)}`;
}

export type FolderIdentity = { path: string; dev: string; ino: string };

export function deviceFolderIdentity(folderPath: string): FolderIdentity {
  const canonicalPath = realpathSync(folderPath);
  const st = statSync(canonicalPath, { bigint: true });
  if (!st.isDirectory()) throw new Error('Local folder is unavailable');
  return {
    path: canonicalPath,
    dev: st.dev.toString(),
    ino: st.ino.toString(),
  };
}

function bindingIdPart(id: string): number | string {
  const numeric = Number(id);
  return Number.isSafeInteger(numeric) ? numeric : id;
}

export function deviceFolderBinding(
  apiHost: string,
  accountId: string,
  installId: string,
  folder: FolderIdentity,
): string {
  const digest = crypto
    .createHash('sha256')
    .update(
      JSON.stringify([
        apiHost.replace(/\/+$/, ''),
        accountId,
        installId,
        folder.path,
        bindingIdPart(folder.dev),
        bindingIdPart(folder.ino),
      ]),
    )
    .digest('hex');
  return deviceIdentity(digest);
}

export function deriveDeviceWorkerBinding(opts: {
  cwd: string;
  apiBase?: string;
  bearerAccountId?: string;
  installId?: string;
}): { cwd: string; deviceId: string; bindingId: string; installId: string } {
  const rawCwd = String(opts.cwd || '').trim();
  if (!rawCwd || !path.isAbsolute(rawCwd)) {
    throw new GatewayError('Sandbox Folder (cwd) must be an existing absolute directory path', 400);
  }
  const folder = deviceFolderIdentity(rawCwd);
  const installId = (opts.installId || freebuffInstallId()).trim();
  const deviceId = UUID_RE.test(installId)
    ? installId
    : deviceIdentity(crypto.createHash('sha256').update(installId).digest('hex'));
  const acct = opts.bearerAccountId
    ? freebuffAccounts().find(a => a.id === opts.bearerAccountId)
    : freebuffAccounts().find(a => a.enabled && a.kind === 'bearer');
  const accountKey = acct?.userId || acct?.id || 'polygate-default';
  const apiHost = (opts.apiBase || freebuffState().baseUrl || 'https://www.codebuff.com').replace(/\/+$/, '');
  const bindingId = deviceFolderBinding(apiHost, accountKey, deviceId, folder);
  return { cwd: folder.path, deviceId, bindingId, installId: deviceId };
}

export function resolveDeviceBearer(cfg: FreebuffDeviceWorkerSettings): string {
  const fromAcct = cfg.bearerAccountId
    ? freebuffAccounts().find(a => a.id === cfg.bearerAccountId && a.kind === 'bearer')?.token
    : '';
  const token = (fromAcct || cfg.bearerToken || '').trim();
  if (!token || token.length < 8) {
    throw new GatewayError(
      'Device worker requires a valid Bearer PAT (select a PAT account or enter one)',
      400,
    );
  }
  return token;
}

export function validateDeviceWorkerConfig(
  cfg: FreebuffDeviceWorkerSettings,
  requireToken = true,
): void {
  if (!cfg.enabled) return;
  for (const [name, value] of [
    ['deviceId', cfg.deviceId],
    ['bindingId', cfg.bindingId],
  ] as const) {
    if (!UUID_RE.test(String(value || '').trim())) {
      throw new GatewayError(`deviceWorker.${name} must be a UUID`, 400);
    }
  }
  const cwd = String(cfg.cwd || '').trim();
  if (!cwd || !path.isAbsolute(cwd)) {
    throw new GatewayError('deviceWorker.cwd must be an absolute path', 400);
  }
  if (!existsSync(cwd) || !statSync(cwd).isDirectory()) {
    throw new GatewayError('deviceWorker.cwd must be an existing directory', 400);
  }
  if (!cfg.projectId || !PROJECT_ID_RE.test(cfg.projectId)) {
    throw new GatewayError('deviceWorker.projectId must be 1–200 alphanumeric/-/_ characters', 400);
  }
  if (requireToken) {
    resolveDeviceBearer(cfg);
  }
}

export function toolManifest(safetyMode: 'read_only' | 'full_tools' = 'read_only') {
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
        properties: { pattern: { type: 'string' }, cwd: { type: 'string' }, max_results: { type: 'number' } },
        required: ['pattern'],
      },
      endsAgentStep: false,
    },
    {
      name: 'code_search',
      description: 'Search text or regex inside files under the bound folder.',
      inputSchema: {
        type: 'object',
        properties: { pattern: { type: 'string' }, cwd: { type: 'string' }, max_results: { type: 'number' } },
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
          properties: { path: { type: 'string' }, old_str: { type: 'string' }, new_str: { type: 'string' } } as any,
          required: ['path', 'old_str', 'new_str'],
        },
        endsAgentStep: false,
      },
      {
        name: 'run_terminal_command',
        description: 'Run a bounded command inside the bound folder.',
        inputSchema: {
          type: 'object',
          properties: { command: { type: 'string' }, cwd: { type: 'string' }, timeout_seconds: { type: 'number' } } as any,
          required: ['command'],
        },
        endsAgentStep: false,
      },
    );
  }
  return base;
}
