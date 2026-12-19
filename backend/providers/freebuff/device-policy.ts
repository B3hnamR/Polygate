import crypto from 'node:crypto';
import { existsSync, realpathSync, statSync } from 'node:fs';
import path from 'node:path';
import { GatewayError } from '../../queue';
import { freebuffPolicy } from '../../state';
import {
  deviceIdentityPolicy,
  folderBindingPolicy,
  toolManifestPolicy,
  validateDeviceConfigPolicy,
} from './device-policy-native';
import { freebuffAccounts, freebuffInstallId, freebuffState } from './pool';
import { UUID_RE } from './workspace';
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
  return deviceIdentityPolicy(sha256Hex, freebuffPolicy);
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

export function deviceFolderBinding(
  apiHost: string,
  accountId: string,
  installId: string,
  folder: FolderIdentity,
): string {
  return folderBindingPolicy(
    {
      apiHost,
      accountId,
      installId,
      folderPath: folder.path,
      dev: folder.dev,
      ino: folder.ino,
    },
    freebuffPolicy,
  );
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
  const cwd = String(cfg.cwd || '').trim();
  const check = validateDeviceConfigPolicy(
    {
      enabled: cfg.enabled,
      deviceId: String(cfg.deviceId || ''),
      bindingId: String(cfg.bindingId || ''),
      cwd,
      cwdIsAbs: !!cwd && path.isAbsolute(cwd),
      cwdIsDir: !!cwd && path.isAbsolute(cwd) && existsSync(cwd) && statSync(cwd).isDirectory(),
      projectId: String(cfg.projectId || ''),
    },
    freebuffPolicy,
  );
  if (!check.ok) throw new GatewayError(check.error, 400);
  if (requireToken) {
    resolveDeviceBearer(cfg);
  }
}

export function toolManifest(safetyMode: 'read_only' | 'full_tools' = 'read_only') {
  return toolManifestPolicy(safetyMode, freebuffPolicy);
}
