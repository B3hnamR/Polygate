import { spawn } from 'node:child_process';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { homedir } from 'node:os';
import path from 'node:path';
import { MAX_EXEC_OUTPUT_BYTES } from './device-policy';
import { resolveInCwd } from './device-paths';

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

export function writeFileSandboxed(req: any, cwdCanon: string) {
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

export function strReplaceSandboxed(req: any, cwdCanon: string) {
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

export function applyPatchSandboxed(req: any, cwdCanon: string) {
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

export async function runCommandSandboxed(opts: {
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
