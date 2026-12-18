import crypto from 'node:crypto';
import { chmodSync, existsSync, mkdirSync, openSync, closeSync, readFileSync, renameSync, writeFileSync, writeSync } from 'node:fs';
import path from 'node:path';
import { redactError } from '../../state';
import { PLAN_MODE_REFUSAL, READ_TOOLS, toolManifest } from './device-policy';
import { readFiles, readImage, listDirectory, runGlob, runCodeSearch } from './device-read';
import { writeFileSandboxed, strReplaceSandboxed, applyPatchSandboxed, runCommandSandboxed } from './device-write';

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
