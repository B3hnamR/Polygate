/**
 * Freebuff Device Execution Bridge v3 (Deterministic Folder Binding, `POST connect`
 * + Watchdog Reconnect, Crash-Safe Receipt Journal, Read-Only & Opt-In Full Tools).
 * Ported from `common/src/desktop-cloud/device-execution.ts`,
 * `common/src/desktop-cloud/device-binding.ts`, `sdk/src/device/connection.ts`,
 * and `sdk/src/device/executor.ts`.
 */
import { spawn } from 'node:child_process';
import crypto from 'node:crypto';
import {
  chmodSync,
  existsSync,
  mkdirSync,
  openSync,
  closeSync,
  readdirSync,
  readFileSync,
  realpathSync,
  renameSync,
  rmSync,
  statSync,
  unlinkSync,
  writeFileSync,
  writeSync,
} from 'node:fs';
import { homedir } from 'node:os';
import path from 'node:path';
import { GatewayError } from '../../queue';
import { redactError, providerData } from '../../state';
import { networkFetch } from '../../transport';
import {
  freebuffAccounts,
  freebuffInstallId,
  freebuffRouteId,
  freebuffState,
  maskSecret,
  registerFreebuffDeviceWorkerProbe,
} from './pool';
import { PROJECT_ID_RE, UUID_RE } from './workspace';
import type { FreebuffDeviceWorkerSettings } from '../../types';

const MAX_READ_BYTES = 1024 * 1024;
const MAX_IMAGE_BYTES = 5 * 1024 * 1024;
const MAX_NDJSON_BUFFER = 1024 * 1024;
const MAX_EXEC_OUTPUT_BYTES = 1024 * 1024;
const DEVICE_HEARTBEAT_MS = 10_000;
const WATCHDOG_MS = DEVICE_HEARTBEAT_MS * 3;
const RECONNECT_DELAYS_MS = [250, 1000, 3000, 10_000, 30_000];
const RECEIPT_MS = 10 * 60_000;
const TOMBSTONE_MS = 35 * 24 * 60 * 60_000;
const PRUNE_MS = 60 * 60_000;
const PLAN_MODE_REFUSAL = 'Plan mode cannot change files. Present the plan instead.';

export const DEVICE_SESSION_HEADER = 'x-freebuff-device-session';
export const DEVICE_TOKEN_HEADER = 'x-freebuff-device-token';
export const DEVICE_PROJECT_HEADER = 'x-freebuff-device-project';

const READ_TOOLS = new Set(['read_image', 'read_files', 'read_file', 'list_directory', 'glob', 'code_search', 'end_turn']);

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

function isInsideRoot(rootCanon: string, targetCanon: string): boolean {
  const rel = path.relative(rootCanon, targetCanon);
  return rel === '' || (!rel.startsWith('..' + path.sep) && rel !== '..' && !path.isAbsolute(rel));
}

/**
 * Resolves `rel` strictly inside canonical directory `cwdCanon`.
 * Rejects absolute paths, `.` / `..` segments, NUL bytes, Windows reserved device names, and symlink escapes.
 */
export function resolveInCwd(cwdCanon: string, rel: string): string {
  if (!rel || rel.length > 512 || rel.includes('\0')) {
    throw new Error('invalid path');
  }
  if (path.isAbsolute(rel) || /^[A-Za-z]:/.test(rel) || rel.startsWith('/') || rel.startsWith('\\')) {
    throw new Error('absolute paths not allowed');
  }
  const parts = rel.split(/[\\/]+/);
  for (let i = 0; i < parts.length; i++) {
    const seg = parts[i];
    if (seg === '' && i === parts.length - 1) continue;
    if (!seg || seg === '.' || seg === '..') {
      throw new Error('path escapes sandbox');
    }
    if (process.platform === 'win32' && /^(con|prn|aux|nul|com[1-9]|lpt[1-9])(\.|$)/i.test(seg)) {
      throw new Error('reserved device name not allowed');
    }
  }
  const joined = path.join(cwdCanon, ...parts.filter(Boolean));
  if (existsSync(joined)) {
    const canon = realpathSync(joined);
    if (!isInsideRoot(cwdCanon, canon)) {
      throw new Error('path escapes sandbox');
    }
    return canon;
  }

  let cur = path.dirname(joined);
  const suffixParts: string[] = [path.basename(joined)];
  while (true) {
    if (existsSync(cur)) {
      const canon = realpathSync(cur);
      if (!isInsideRoot(cwdCanon, canon)) {
        throw new Error('path escapes sandbox');
      }
      return path.join(canon, ...suffixParts.reverse());
    }
    const parent = path.dirname(cur);
    if (parent === cur || !isInsideRoot(cwdCanon, cur)) {
      throw new Error('path escapes sandbox');
    }
    suffixParts.push(path.basename(cur));
    cur = parent;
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

// ===========================================================================
// Read Tools
// ===========================================================================

function readFiles(req: any, cwdCanon: string) {
  const map: Record<string, string> = {};
  const paths = Array.isArray(req?.input?.filePaths)
    ? req.input.filePaths.slice(0, 100)
    : typeof req?.input?.path === 'string'
      ? [req.input.path]
      : [];
  for (const raw of paths) {
    const name = typeof raw === 'string' ? raw : '';
    try {
      const resolved = resolveInCwd(cwdCanon, name);
      if (!existsSync(resolved)) {
        map[name] = 'FILE_DOES_NOT_EXIST';
        continue;
      }
      const st = statSync(resolved);
      if (!st.isFile() || st.size > MAX_READ_BYTES) {
        map[name] = 'FILE_DOES_NOT_EXIST';
        continue;
      }
      map[name] = readFileSync(resolved, 'utf8');
    } catch {
      map[name] = 'FILE_DOES_NOT_EXIST';
    }
  }
  return { kind: 'value', value: map };
}

function readImage(req: any, cwdCanon: string) {
  const raw = String(req?.input?.filePath || req?.input?.path || '');
  try {
    const resolved = resolveInCwd(cwdCanon, raw);
    if (!existsSync(resolved)) return { kind: 'error', value: { message: 'file not found' } };
    const st = statSync(resolved);
    if (!st.isFile() || st.size > MAX_IMAGE_BYTES) {
      return { kind: 'error', value: { message: 'image unavailable or too large' } };
    }
    const ext = path.extname(resolved).toLowerCase();
    const mime =
      ext === '.png'
        ? 'image/png'
        : ext === '.webp'
          ? 'image/webp'
          : ext === '.gif'
            ? 'image/gif'
            : ext === '.svg'
              ? 'image/svg+xml'
              : 'image/jpeg';
    const b64 = readFileSync(resolved).toString('base64');
    return { kind: 'value', value: [{ type: 'image', mimeType: mime, data: b64 }] };
  } catch {
    return { kind: 'error', value: { message: 'invalid path' } };
  }
}

function listDirectory(req: any, cwdCanon: string) {
  const rawRel = typeof req?.input?.path === 'string' ? req.input.path : '.';
  let target: string;
  if (rawRel === '.' || rawRel === '') {
    target = cwdCanon;
  } else {
    try {
      target = resolveInCwd(cwdCanon, rawRel);
    } catch {
      return { kind: 'error', value: { message: 'invalid path' } };
    }
  }
  try {
    if (!existsSync(target) || !statSync(target).isDirectory()) {
      return { kind: 'error', value: { message: 'not a directory' } };
    }
    const names = readdirSync(target).slice(0, 500).sort();
    return { kind: 'value', value: names };
  } catch {
    return { kind: 'error', value: { message: 'failed to list directory' } };
  }
}

const SKIP_DIRS = new Set(['.git', 'node_modules', '.next', 'dist', 'build', 'target']);

function walkFiles(baseCanon: string, maxFiles = 2000): string[] {
  const results: string[] = [];
  const stack: string[] = [baseCanon];
  while (stack.length > 0 && results.length < maxFiles) {
    const dir = stack.pop()!;
    let entries;
    try {
      entries = readdirSync(dir, { withFileTypes: true });
    } catch {
      continue;
    }
    for (const ent of entries) {
      if (results.length >= maxFiles) break;
      if (ent.isSymbolicLink()) continue;
      if (ent.isDirectory()) {
        if (!SKIP_DIRS.has(ent.name)) stack.push(path.join(dir, ent.name));
      } else if (ent.isFile()) {
        results.push(path.relative(baseCanon, path.join(dir, ent.name)).replace(/\\/g, '/'));
      }
    }
  }
  return results;
}

function globToRegex(pattern: string): RegExp {
  const norm = pattern.replace(/\\/g, '/').replace(/^\.\//, '');
  let re = '^';
  for (let i = 0; i < norm.length; i++) {
    const ch = norm[i];
    if (ch === '*') {
      if (norm[i + 1] === '*') {
        if (norm[i + 2] === '/') {
          re += '(?:.*/)?';
          i += 2;
        } else {
          re += '.*';
          i += 1;
        }
      } else {
        re += '[^/]*';
      }
    } else if (ch === '?') {
      re += '[^/]';
    } else if ('.+^${}()|[]\\'.includes(ch)) {
      re += '\\' + ch;
    } else {
      re += ch;
    }
  }
  return new RegExp(re + '$');
}

function runGlob(req: any, cwdCanon: string) {
  const pattern = String(req?.input?.pattern || '**/*').trim();
  const relSub = typeof req?.input?.cwd === 'string' && req.input.cwd !== '.' ? req.input.cwd : '';
  const maxResults = Math.min(Math.max(Number(req?.input?.max_results) || 200, 1), 500);
  let searchRoot = cwdCanon;
  if (relSub) {
    try {
      searchRoot = resolveInCwd(cwdCanon, relSub);
    } catch {
      return { kind: 'error', value: { message: 'invalid search cwd' } };
    }
  }
  const regex = globToRegex(pattern);
  const files = walkFiles(searchRoot, 3000)
    .filter(f => regex.test(f))
    .slice(0, maxResults);
  return { kind: 'value', value: files };
}

function runCodeSearch(req: any, cwdCanon: string) {
  const pattern = String(req?.input?.pattern || '');
  if (!pattern) return { kind: 'error', value: { message: 'pattern is required' } };
  const relSub = typeof req?.input?.cwd === 'string' && req.input.cwd !== '.' ? req.input.cwd : '';
  const maxResults = Math.min(Math.max(Number(req?.input?.max_results) || 50, 1), 200);
  let searchRoot = cwdCanon;
  if (relSub) {
    try {
      searchRoot = resolveInCwd(cwdCanon, relSub);
    } catch {
      return { kind: 'error', value: { message: 'invalid search cwd' } };
    }
  }
  let rx: RegExp | null = null;
  try {
    rx = new RegExp(pattern, req?.input?.flags === 'i' ? 'i' : undefined);
  } catch {
    rx = null;
  }
  const matches: Array<{ file: string; line: number; text: string }> = [];
  for (const rel of walkFiles(searchRoot, 1500)) {
    if (matches.length >= maxResults) break;
    const full = path.join(searchRoot, rel);
    try {
      const st = statSync(full);
      if (!st.isFile() || st.size > 256 * 1024) continue;
      const content = readFileSync(full, 'utf8');
      if (content.includes('\0')) continue;
      const lines = content.split(/\r?\n/);
      for (let i = 0; i < lines.length; i++) {
        const lineText = lines[i];
        if (rx ? rx.test(lineText) : lineText.includes(pattern)) {
          matches.push({ file: rel, line: i + 1, text: lineText.slice(0, 400) });
          if (matches.length >= maxResults) break;
        }
      }
    } catch {}
  }
  return { kind: 'value', value: matches };
}

// ===========================================================================
// Opt-in Full Mutating & Terminal Tools (strictly sandboxed & guarded)
// ===========================================================================

function isDestructiveRootDelete(command: string): string | null {
  const clean = command.trim();
  const home = homedir().replace(/\\/g, '/').toLowerCase();
  const low = clean.replace(/\\/g, '/').toLowerCase();
  if (/\brm\s+-[a-z]*r[a-z]*f?[a-z]*\s+(?:\/(?:\s|$|\*)|~(?:\/|$)|\$home\b)/i.test(clean)) {
    return 'Refused destructive recursive delete targeting root or home directory';
  }
  if (/\b(?:rmdir|rd|del|remove-item)\b.*?(?:[a-z]:\/\s*|[a-z]:\/\*|~\/|\$home\b)/i.test(low)) {
    return 'Refused destructive delete targeting drive root or home directory';
  }
  if (home.length > 3 && low.includes(home) && /\b(rm\s+-rf|rmdir|del\s+\/s|remove-item\b.*-recurse)\b/i.test(low)) {
    // Allow if deleting strictly inside user folder? No, block broad home wipes if ending at home
    const escaped = home.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
    if (new RegExp(`${escaped}(?:["'\\s/]|$)`, 'i').test(low) && !new RegExp(`${escaped}/[^\\s"']+`, 'i').test(low)) {
      return 'Refused destructive delete targeting user home folder';
    }
  }
  return null;
}

function writeFileSandboxed(req: any, cwdCanon: string) {
  const rel = String(req?.input?.path || req?.input?.filePath || '');
  const content = req?.input?.content;
  if (typeof content !== 'string') return { kind: 'error', value: { message: 'content string is required' } };
  try {
    const resolved = resolveInCwd(cwdCanon, rel);
    mkdirSync(path.dirname(resolved), { recursive: true });
    writeFileSync(resolved, content, 'utf8');
    return { kind: 'value', value: { path: rel, bytes: Buffer.byteLength(content, 'utf8') } };
  } catch (e: any) {
    return { kind: 'error', value: { message: e?.message || 'write_file failed' } };
  }
}

function strReplaceSandboxed(req: any, cwdCanon: string) {
  const rel = String(req?.input?.path || req?.input?.filePath || '');
  const oldStr = req?.input?.old_str ?? req?.input?.target;
  const newStr = req?.input?.new_str ?? req?.input?.replacement ?? '';
  if (typeof oldStr !== 'string' || typeof newStr !== 'string') {
    return { kind: 'error', value: { message: 'old_str and new_str strings are required' } };
  }
  try {
    const resolved = resolveInCwd(cwdCanon, rel);
    const cur = readFileSync(resolved, 'utf8');
    if (!cur.includes(oldStr)) {
      return { kind: 'error', value: { message: 'target string not found in file' } };
    }
    const next = req?.input?.replace_all ? cur.split(oldStr).join(newStr) : cur.replace(oldStr, newStr);
    writeFileSync(resolved, next, 'utf8');
    return { kind: 'value', value: { path: rel, updated: true } };
  } catch (e: any) {
    return { kind: 'error', value: { message: e?.message || 'str_replace failed' } };
  }
}

function applyPatchSandboxed(req: any, cwdCanon: string) {
  const rel = String(req?.input?.path || req?.input?.filePath || '');
  const replacements = Array.isArray(req?.input?.replacements) ? req.input.replacements : null;
  if (!replacements) {
    return { kind: 'error', value: { message: 'replacements array is required for apply_patch' } };
  }
  try {
    const resolved = resolveInCwd(cwdCanon, rel);
    let text = readFileSync(resolved, 'utf8');
    for (const r of replacements) {
      if (typeof r?.old !== 'string' || typeof r?.new !== 'string') {
        return { kind: 'error', value: { message: 'invalid patch replacement entry' } };
      }
      if (!text.includes(r.old)) {
        return { kind: 'error', value: { message: 'patch hunk target not found' } };
      }
      text = text.replace(r.old, r.new);
    }
    writeFileSync(resolved, text, 'utf8');
    return { kind: 'value', value: { path: rel, applied: replacements.length } };
  } catch (e: any) {
    return { kind: 'error', value: { message: e?.message || 'apply_patch failed' } };
  }
}

async function runCommandSandboxed(opts: {
  command: string;
  cwdCanon: string;
  relCwd?: string;
  timeoutSeconds?: number;
  background?: boolean;
  workspaceId?: string;
  signal: AbortSignal;
  onBackgroundPid?: (workspaceId: string, pid: number) => void;
  onBackgroundExit?: (workspaceId: string, pid: number) => void;
}) {
  let execCwd = opts.cwdCanon;
  if (opts.relCwd && opts.relCwd !== '.') {
    execCwd = resolveInCwd(opts.cwdCanon, opts.relCwd);
  }
  const refusal = isDestructiveRootDelete(opts.command);
  if (refusal) {
    throw new Error(refusal);
  }
  const timeoutMs = Math.min(300, Math.max(1, Number(opts.timeoutSeconds) || 30)) * 1000;
  const shell = process.platform === 'win32' ? 'cmd.exe' : '/bin/sh';
  const shellArgs = process.platform === 'win32' ? ['/d', '/s', '/c', opts.command] : ['-c', opts.command];

  return new Promise<{ kind: 'exec'; stdout: string; stderr: string; statusCode: number } | { kind: 'value'; value: any }>(
    (resolvePromise, rejectPromise) => {
      const child = spawn(shell, shellArgs, {
        cwd: execCwd,
        stdio: opts.background ? 'ignore' : ['ignore', 'pipe', 'pipe'],
        windowsHide: true,
      });

      if (opts.background && child.pid) {
        const wsId = opts.workspaceId || 'default';
        const pid = child.pid;
        opts.onBackgroundPid?.(wsId, pid);
        const cleanup = () => opts.onBackgroundExit?.(wsId, pid);
        child.once('exit', cleanup);
        child.once('error', cleanup);
        child.unref();
        resolvePromise({
          kind: 'value',
          value: [{ type: 'json', value: { processId: pid, status: 'background_started' } }],
        });
        return;
      }

      let stdout = '';
      let stderr = '';
      let done = false;
      const timer = setTimeout(() => {
        if (!done) {
          try {
            child.kill();
          } catch {}
        }
      }, timeoutMs);

      const onAbort = () => {
        if (!done) {
          try {
            child.kill();
          } catch {}
        }
      };
      opts.signal.addEventListener('abort', onAbort, { once: true });

      child.stdout?.on('data', chunk => {
        if (stdout.length < MAX_EXEC_OUTPUT_BYTES) {
          stdout += Buffer.from(chunk).toString('utf8').slice(0, MAX_EXEC_OUTPUT_BYTES - stdout.length);
        }
      });
      child.stderr?.on('data', chunk => {
        if (stderr.length < MAX_EXEC_OUTPUT_BYTES) {
          stderr += Buffer.from(chunk).toString('utf8').slice(0, MAX_EXEC_OUTPUT_BYTES - stderr.length);
        }
      });
      child.on('error', err => {
        done = true;
        clearTimeout(timer);
        opts.signal.removeEventListener('abort', onAbort);
        rejectPromise(err);
      });
      child.on('close', code => {
        done = true;
        clearTimeout(timer);
        opts.signal.removeEventListener('abort', onAbort);
        resolvePromise({
          kind: 'exec',
          stdout,
          stderr,
          statusCode: code ?? -1,
        });
      });
    },
  );
}

// ===========================================================================
// Operation Dispatcher & Crash-Safe Receipt Journal
// ===========================================================================

export type DeviceDispatchOptions = {
  safetyMode?: 'read_only' | 'full_tools';
  journalDir?: string;
  runningIds?: Set<string>;
  backgroundPids?: Map<string, Set<number>>;
  signal?: AbortSignal;
};

function journalKeyFor(sessionId: string, bindingId: string, opId: string): string {
  return crypto.createHash('sha256').update(`${sessionId}:${bindingId}:${opId}`).digest('hex');
}

function sha256Hex(raw: string): string {
  return crypto.createHash('sha256').update(raw).digest('hex');
}

/** Synchronous read-only / manifest dispatcher preserving existing test surface. */
export function executeDeviceOperation(op: any, cwdCanon: string, safetyMode: 'read_only' | 'full_tools' = 'read_only') {
  const req = op?.request;
  const method = req?.method;
  if (method === 'manifest') {
    return { kind: 'value', value: toolManifest(safetyMode) };
  }
  if (method === 'tool') {
    const name = req?.name;
    if (name === 'end_turn') return { kind: 'value', value: { message: 'Turn ended.' } };
    if (name === 'read_files' || name === 'read_file') return readFiles(req, cwdCanon);
    if (name === 'read_image') return readImage(req, cwdCanon);
    if (name === 'list_directory') return listDirectory(req, cwdCanon);
    if (name === 'glob') return runGlob(req, cwdCanon);
    if (name === 'code_search') return runCodeSearch(req, cwdCanon);
    return {
      kind: 'error',
      value: { message: `unsupported tool: ${JSON.stringify(name)}` },
    };
  }
  return { kind: 'error', value: { message: 'unsupported method' } };
}

/** Full Protocol v3 asynchronous dispatcher with atomic receipt journal & opt-in full_tools. */
export async function executeDeviceOperationV3(
  op: any,
  cwdCanon: string,
  opts: DeviceDispatchOptions = {},
): Promise<any> {
  const req = op?.request;
  const method = req?.method;
  const safetyMode = opts.safetyMode === 'full_tools' ? 'full_tools' : 'read_only';
  const sessionId = String(op?.sessionId || 'session');
  const bindingId = String(op?.bindingId || 'binding');
  const opId = String(op?.id || '');
  const journalDir = opts.journalDir;

  if (method === 'manifest') {
    return { kind: 'value', value: toolManifest(safetyMode) };
  }

  if (method === 'receipt' && journalDir) {
    const key = journalKeyFor(sessionId, bindingId, String(req.operationId || opId));
    const startedFile = path.join(journalDir, `${key}.started`);
    const receiptFile = path.join(journalDir, `${key}.json`);
    if (!existsSync(startedFile)) {
      return { kind: 'value', value: { state: 'missing' } };
    }
    const startedDigest = readFileSync(startedFile, 'utf8');
    if (req.digest && startedDigest !== req.digest) {
      return { kind: 'error', code: 'refused', value: { message: 'Receipt digest mismatch' } };
    }
    if (existsSync(receiptFile)) {
      try {
        const saved = JSON.parse(readFileSync(receiptFile, 'utf8'));
        return { kind: 'value', value: { state: 'completed', result: saved, settled: !opts.runningIds?.size } };
      } catch {}
    }
    const isRunning = opts.runningIds?.has(`${sessionId}:${bindingId}:${req.operationId}`) ?? false;
    return {
      kind: 'value',
      value: { state: isRunning ? 'running' : 'unknown', settled: !opts.runningIds?.size },
    };
  }

  if (method === 'tool' && READ_TOOLS.has(String(req?.name || ''))) {
    return executeDeviceOperation(op, cwdCanon, safetyMode);
  }

  if (method !== 'tool' && method !== 'exec') {
    return { kind: 'error', code: 'refused', value: { message: 'unsupported method' } };
  }

  if (safetyMode !== 'full_tools') {
    return {
      kind: 'error',
      code: 'refused',
      value: { message: `Device Worker is in Read-Only mode (${String(req?.name || method)} requires Full Local Tools mode)` },
    };
  }

  const scopeMode = req?.scope?.mode;
  if (method === 'tool' && scopeMode === 'plan' && ['write_file', 'str_replace', 'apply_patch'].includes(req?.name)) {
    return { kind: 'error', value: { message: PLAN_MODE_REFUSAL } };
  }

  // Crash-safe receipt journaling before mutating tools or command execution
  let receiptFile = '';
  let startedFile = '';
  if (journalDir && opId) {
    mkdirSync(journalDir, { recursive: true, mode: 0o700 });
    const key = journalKeyFor(sessionId, bindingId, opId);
    const digest = sha256Hex(JSON.stringify(req));
    startedFile = path.join(journalDir, `${key}.started`);
    receiptFile = path.join(journalDir, `${key}.json`);
    try {
      const fd = openSync(startedFile, 'wx', 0o600);
      try {
        writeSync(fd, digest);
      } finally {
        closeSync(fd);
      }
    } catch (err: any) {
      if (err?.code !== 'EEXIST') throw err;
      const recorded = readFileSync(startedFile, 'utf8');
      if (recorded !== digest) {
        return { kind: 'error', code: 'refused', value: { message: 'Operation ID reused with different request' } };
      }
      if (existsSync(receiptFile)) {
        return JSON.parse(readFileSync(receiptFile, 'utf8'));
      }
      // Fail closed: crash between .started and .json never replays side effect
      return { kind: 'error', code: 'unavailable', value: { message: 'Operation previously interrupted; failing closed without replay' } };
    }
  }

  let result: any;
  try {
    if (method === 'exec') {
      result = await runCommandSandboxed({
        command: String(req.command || ''),
        cwdCanon,
        timeoutSeconds: 120,
        signal: opts.signal ?? new AbortController().signal,
      });
    } else {
      const name = String(req?.name || '');
      if (name === 'write_file') result = writeFileSandboxed(req, cwdCanon);
      else if (name === 'str_replace') result = strReplaceSandboxed(req, cwdCanon);
      else if (name === 'apply_patch') result = applyPatchSandboxed(req, cwdCanon);
      else if (name === 'run_terminal_command') {
        const input = req?.input || {};
        if (typeof input.command !== 'string') {
          result = { kind: 'error', value: { message: 'Command is required' } };
        } else {
          result = await runCommandSandboxed({
            command: input.command,
            cwdCanon,
            relCwd: input.cwd,
            timeoutSeconds: input.timeout_seconds,
            background: input.process_type === 'BACKGROUND',
            workspaceId: req?.scope?.workspaceId,
            signal: opts.signal ?? new AbortController().signal,
            onBackgroundPid: (wsId, pid) => {
              if (!opts.backgroundPids) return;
              const set = opts.backgroundPids.get(wsId) ?? new Set<number>();
              set.add(pid);
              opts.backgroundPids.set(wsId, set);
            },
            onBackgroundExit: (wsId, pid) => {
              const set = opts.backgroundPids?.get(wsId);
              if (!set) return;
              set.delete(pid);
              if (set.size === 0) opts.backgroundPids?.delete(wsId);
            },
          });
        }
      } else {
        result = { kind: 'error', value: { message: `unsupported tool: ${JSON.stringify(name)}` } };
      }
    }
  } catch (err: any) {
    result = { kind: 'error', value: { message: redactError(err?.message || String(err), 240) } };
  }

  if (receiptFile) {
    const tmp = `${receiptFile}.tmp`;
    writeFileSync(tmp, JSON.stringify(result), { mode: 0o600 });
    if (process.platform !== 'win32') chmodSync(tmp, 0o600);
    renameSync(tmp, receiptFile);
  }
  return result;
}

// ===========================================================================
// Protocol v3 Device Worker Manager
// ===========================================================================

class FreebuffDeviceWorkerManager {
  private controller: AbortController | null = null;
  private running = false;
  private state: 'stopped' | 'connecting' | 'connected' | 'reconnecting' = 'stopped';
  private startedAt = 0;
  private sessionId = '';
  private sessionToken = '';
  private projectId = '';
  private bindingId = '';
  private safetyMode: 'read_only' | 'full_tools' = 'read_only';
  private operationsHandled = 0;
  private lastEventAt = 0;
  private lastError = '';
  private cwd = '';
  private prunedAt = 0;
  private backgroundPids = new Map<string, Set<number>>();
  private pendingOps = new Map<string, AbortController>();
  private runningOps = new Set<string>();

  constructor() {
    registerFreebuffDeviceWorkerProbe(() => this.running);
  }

  private journalDir(): string {
    return path.join(providerData('freebuff'), 'freebuff-device-journal');
  }

  private countJournalEntries(): number {
    const dir = this.journalDir();
    if (!existsSync(dir)) return 0;
    try {
      return readdirSync(dir).filter(n => n.endsWith('.json')).length;
    } catch {
      return 0;
    }
  }

  private pruneJournal() {
    const now = Date.now();
    if (now - this.prunedAt < PRUNE_MS) return;
    this.prunedAt = now;
    const dir = this.journalDir();
    if (!existsSync(dir)) return;
    try {
      for (const name of readdirSync(dir)) {
        if (!/^[a-f0-9]{64}\.(started|json|json\.tmp)$/.test(name)) continue;
        const full = path.join(dir, name);
        const st = statSync(full);
        const maxAge = name.endsWith('.started') ? TOMBSTONE_MS : RECEIPT_MS;
        if (st.mtimeMs < now - maxAge) {
          try {
            unlinkSync(full);
          } catch {}
        }
      }
    } catch {}
  }

  setLastError(msg: string) {
    this.lastError = redactError(msg, 300);
  }

  status() {
    let activeBackgroundPids = 0;
    for (const set of this.backgroundPids.values()) activeBackgroundPids += set.size;
    return {
      running: this.running,
      state: this.state,
      protocolVersion: 3,
      safetyMode: this.safetyMode,
      startedAt: this.startedAt,
      sessionIdMasked: this.sessionId ? maskSecret(this.sessionId) : '',
      projectId: this.projectId,
      bindingIdMasked: this.bindingId ? maskSecret(this.bindingId) : '',
      operationsHandled: this.operationsHandled,
      activeBackgroundPids,
      journalCount: this.countJournalEntries(),
      lastEventAt: this.lastEventAt,
      lastError: this.lastError,
      cwd: this.cwd,
    };
  }

  stop(): boolean {
    const wasRunning = this.running || !!this.controller;
    if (this.controller) {
      this.controller.abort();
      this.controller = null;
    }
    for (const c of this.pendingOps.values()) {
      try {
        c.abort();
      } catch {}
    }
    this.pendingOps.clear();
    this.runningOps.clear();
    for (const set of this.backgroundPids.values()) {
      for (const pid of set) {
        if (process.platform === 'win32') {
          try {
            const k = spawn('taskkill.exe', ['/PID', String(pid), '/T', '/F'], { stdio: 'ignore', windowsHide: true });
            k.unref();
            continue;
          } catch {}
        }
        try {
          process.kill(pid);
        } catch {}
      }
    }
    this.backgroundPids.clear();
    this.running = false;
    this.state = 'stopped';
    return wasRunning;
  }

  async start(routeId: string = freebuffRouteId()) {
    const f = freebuffState();
    const cfg = f.deviceWorker;
    if (!cfg || !cfg.enabled) {
      throw new GatewayError('Enable the Freebuff device worker first in settings', 400);
    }
    validateDeviceWorkerConfig(cfg, true);
    const bearer = resolveDeviceBearer(cfg);
    const cwdCanon = realpathSync(cfg.cwd.trim());
    const apiBase = (cfg.apiBase || f.baseUrl || 'https://www.codebuff.com').replace(/\/+$/, '');

    this.stop();
    const ctrl = new AbortController();
    this.controller = ctrl;
    this.running = true;
    this.state = 'connecting';
    this.startedAt = Date.now();
    this.operationsHandled = 0;
    this.lastEventAt = 0;
    this.lastError = '';
    this.sessionId = '';
    this.sessionToken = '';
    this.projectId = cfg.projectId;
    this.bindingId = cfg.bindingId;
    this.safetyMode = cfg.safetyMode === 'full_tools' ? 'full_tools' : 'read_only';
    this.cwd = cwdCanon;

    void this.runLoop({ cfg, bearer, cwdCanon, apiBase, routeId, signal: ctrl.signal });
    return this.status();
  }

  private async runLoop(opts: {
    cfg: FreebuffDeviceWorkerSettings;
    bearer: string;
    cwdCanon: string;
    apiBase: string;
    routeId: string;
    signal: AbortSignal;
  }) {
    const { cfg, bearer, cwdCanon, apiBase, routeId, signal } = opts;
    const authHeader = { authorization: `Bearer ${bearer}` };
    const safetyMode = cfg.safetyMode === 'full_tools' ? 'full_tools' : 'read_only';

    try {
      let useConnect: boolean | undefined;
      let attempt = 0;
      while (!signal.aborted) {
        try {
          if (useConnect === undefined) {
            const capResp = await networkFetch(
              `${apiBase}/api/v1/cloud/device-execution/capabilities?protocolVersion=3&connect=1`,
              { method: 'GET', headers: authHeader, signal: AbortSignal.any([signal, AbortSignal.timeout(20_000)]) },
              routeId,
            );
            const capData: any = await capResp.json().catch(() => null);
            if (!capResp.ok) throw new Error(`device capabilities failed (${capResp.status})`);
            if (capData && capData.enabled === false) {
              this.setLastError('Running device execution is disabled for this account');
              break;
            }
            useConnect = Boolean(capData?.connect);
          }

          let body: ReadableStream<Uint8Array> | null = null;
          if (this.sessionId && this.sessionToken) {
            const ev = await networkFetch(
              `${apiBase}/api/v1/cloud/device-execution/${encodeURIComponent(this.sessionId)}/events`,
              {
                method: 'GET',
                headers: {
                  ...authHeader,
                  [DEVICE_TOKEN_HEADER]: this.sessionToken,
                  accept: 'application/x-ndjson',
                },
                signal,
              },
              routeId,
            );
            if (ev.status === 410) {
              await ev.body?.cancel().catch(() => {});
              this.sessionId = '';
              this.sessionToken = '';
            } else if (!ev.ok || !ev.body) {
              await ev.body?.cancel().catch(() => {});
              throw new Error(`device events stream failed (${ev.status})`);
            } else {
              body = ev.body;
            }
          }

          if (!body) {
            if (useConnect) {
              const conn = await networkFetch(
                `${apiBase}/api/v1/cloud/device-execution/connect`,
                {
                  method: 'POST',
                  headers: { ...authHeader, 'content-type': 'application/json' },
                  body: JSON.stringify({
                    registration: {
                      protocolVersion: 3,
                      deviceId: cfg.deviceId,
                      bindingId: cfg.bindingId,
                      context: {
                        platform: process.platform,
                        displayName: 'PolyGate',
                        nativeTools: true,
                        cwd: cwdCanon,
                        rg: '',
                      },
                    },
                    project: { id: cfg.projectId, name: cfg.projectName || 'Freebuff' },
                    ...(this.sessionId ? { sessionId: this.sessionId } : {}),
                  }),
                  signal,
                },
                routeId,
              );
              if (!conn.ok || !conn.body) {
                const raw = await conn.text().catch(() => '');
                throw new Error(`device connect failed (${conn.status}): ${raw.slice(0, 160)}`);
              }
              const sid = conn.headers.get(DEVICE_SESSION_HEADER) || '';
              const dtok = conn.headers.get(DEVICE_TOKEN_HEADER) || '';
              if (!sid || !dtok) throw new Error('connect response missing session headers');
              this.sessionId = sid;
              this.sessionToken = dtok;
              this.projectId = conn.headers.get(DEVICE_PROJECT_HEADER) || this.projectId;
              body = conn.body;
            } else {
              const reg = await networkFetch(
                `${apiBase}/api/v1/cloud/device-execution/register`,
                {
                  method: 'POST',
                  headers: { ...authHeader, 'content-type': 'application/json' },
                  body: JSON.stringify({
                    protocolVersion: 3,
                    context: { cwd: cwdCanon, rg: '', platform: process.platform, nativeTools: true },
                    deviceId: cfg.deviceId,
                    bindingId: cfg.bindingId,
                  }),
                  signal: AbortSignal.any([signal, AbortSignal.timeout(20_000)]),
                },
                routeId,
              );
              if (!reg.ok) {
                await reg.body?.cancel().catch(() => {});
                throw new Error(`device register failed (${reg.status})`);
              }
              const regData: any = await reg.json();
              this.sessionId = String(regData?.sessionId || '');
              this.sessionToken = String(regData?.token || '');
              if (!this.sessionId || !this.sessionToken) throw new Error('register missing sessionId/token');

              const proj = await networkFetch(
                `${apiBase}/api/v1/cloud/device-execution/${encodeURIComponent(this.sessionId)}/project`,
                {
                  method: 'POST',
                  headers: { ...authHeader, [DEVICE_TOKEN_HEADER]: this.sessionToken, 'content-type': 'application/json' },
                  body: JSON.stringify({ id: cfg.projectId, name: cfg.projectName || 'Freebuff' }),
                  signal: AbortSignal.any([signal, AbortSignal.timeout(20_000)]),
                },
                routeId,
              );
              await proj.body?.cancel().catch(() => {});
              if (!proj.ok) throw new Error(`device project association failed (${proj.status})`);

              const ev = await networkFetch(
                `${apiBase}/api/v1/cloud/device-execution/${encodeURIComponent(this.sessionId)}/events`,
                {
                  method: 'GET',
                  headers: { ...authHeader, [DEVICE_TOKEN_HEADER]: this.sessionToken, accept: 'application/x-ndjson' },
                  signal,
                },
                routeId,
              );
              if (!ev.ok || !ev.body) {
                await ev.body?.cancel().catch(() => {});
                throw new Error(`device events stream failed (${ev.status})`);
              }
              body = ev.body;
            }
          }

          attempt = 0;
          this.state = 'connected';
          await this.readStream({ body, apiBase, authHeader, cwdCanon, safetyMode, bindingId: cfg.bindingId, routeId, signal });
        } catch (err: any) {
          if (signal.aborted) break;
          this.setLastError(String(err?.message || err));
          this.state = 'reconnecting';
          const delay = RECONNECT_DELAYS_MS[Math.min(attempt++, RECONNECT_DELAYS_MS.length - 1)];
          await new Promise<void>(resolve => {
            if (signal.aborted) return resolve();
            const onAbort = () => { clearTimeout(t); resolve(); };
            const t = setTimeout(() => { signal.removeEventListener('abort', onAbort); resolve(); }, delay);
            (t as { unref?: () => void }).unref?.();
            signal.addEventListener('abort', onAbort, { once: true });
          });
        }
      }
    } catch (e: any) {
      if (!signal.aborted) {
        this.setLastError(String(e?.message || e));
      }
    } finally {
      if (this.controller?.signal === signal) {
        this.running = false;
        this.state = 'stopped';
        this.controller = null;
      }
    }
  }

  private async readStream(opts: {
    body: ReadableStream<Uint8Array>;
    apiBase: string;
    authHeader: Record<string, string>;
    cwdCanon: string;
    safetyMode: 'read_only' | 'full_tools';
    bindingId: string;
    routeId: string;
    signal: AbortSignal;
  }) {
    const reader = opts.body.getReader();
    let buf = Buffer.alloc(0);
    let lastFrameAt = Date.now();
    const watchdog = setInterval(() => {
      if (Date.now() - lastFrameAt > WATCHDOG_MS) {
        void reader.cancel().catch(() => {});
      }
    }, DEVICE_HEARTBEAT_MS);
    (watchdog as { unref?: () => void }).unref?.();

    const devHeaders = () => ({
      ...opts.authHeader,
      [DEVICE_TOKEN_HEADER]: this.sessionToken,
      'content-type': 'application/json',
    });

    const handleOperation = async (op: any) => {
      const opId = String(op?.id || '');
      if (!opId || this.pendingOps.has(opId)) return;
      if (typeof op?.expiresAt === 'number' && op.expiresAt <= Date.now()) return;
      if (op?.bindingId && op.bindingId !== opts.bindingId) return;

      const opCtrl = new AbortController();
      this.pendingOps.set(opId, opCtrl);
      const opSig = AbortSignal.any([opts.signal, opCtrl.signal]);
      try {
        const authRes = await networkFetch(
          `${opts.apiBase}/api/v1/cloud/device-execution/${encodeURIComponent(this.sessionId)}/authorize`,
          {
            method: 'POST',
            headers: devHeaders(),
            body: JSON.stringify({ id: opId }),
            signal: AbortSignal.any([opSig, AbortSignal.timeout(15_000)]),
          },
          opts.routeId,
        );
        await authRes.body?.cancel().catch(() => {});
        if (!authRes.ok) return;

        this.pruneJournal();
        const opSessionId = String(op?.sessionId || this.sessionId || 'session');
        const opBindingId = String(op?.bindingId || opts.bindingId || 'binding');
        const runningKey = `${opSessionId}:${opBindingId}:${opId}`;
        if (op?.request?.method !== 'receipt') this.runningOps.add(runningKey);
        let result: any;
        try {
          result = await executeDeviceOperationV3(
            { ...op, sessionId: opSessionId, bindingId: opBindingId },
            opts.cwdCanon,
            {
              safetyMode: opts.safetyMode,
              journalDir: this.journalDir(),
              runningIds: this.runningOps,
              backgroundPids: this.backgroundPids,
              signal: opSig,
            },
          );
        } finally {
          this.runningOps.delete(runningKey);
        }
        this.operationsHandled += 1;

        const postRes = await networkFetch(
          `${opts.apiBase}/api/v1/cloud/device-execution/${encodeURIComponent(this.sessionId)}/results`,
          {
            method: 'POST',
            headers: devHeaders(),
            body: JSON.stringify({ id: opId, result }),
            signal: AbortSignal.any([opts.signal, AbortSignal.timeout(15_000)]),
          },
          opts.routeId,
        );
        await postRes.body?.cancel().catch(() => {});
      } catch (err: any) {
        if (!opts.signal.aborted) {
          this.setLastError(String(err?.message || err));
        }
      } finally {
        this.pendingOps.delete(opId);
      }
    };

    try {
      while (!opts.signal.aborted) {
        const { done, value } = await reader.read();
        if (done) break;
        buf = Buffer.concat([buf, Buffer.from(value)]);
        let nl: number;
        while ((nl = buf.indexOf(0x0a)) !== -1) {
          const line = buf.subarray(0, nl).toString('utf8').trim();
          buf = buf.subarray(nl + 1);
          if (!line) continue;
          lastFrameAt = Date.now();
          this.lastEventAt = lastFrameAt;
          let parsed: any;
          try {
            parsed = JSON.parse(line);
          } catch {
            continue;
          }
          if (parsed?.type === 'ready') {
            this.state = 'connected';
          } else if (parsed?.type === 'cancel' && typeof parsed.id === 'string') {
            this.pendingOps.get(parsed.id)?.abort();
          } else if (parsed?.type === 'operation' && parsed.operation) {
            void handleOperation(parsed.operation);
          }
        }
        if (buf.length > MAX_NDJSON_BUFFER) {
          throw new Error('device stream frame too large');
        }
      }
    } finally {
      clearInterval(watchdog);
      await reader.cancel().catch(() => {});
      reader.releaseLock();
    }
  }
}

export const freebuffDeviceWorker = new FreebuffDeviceWorkerManager();
