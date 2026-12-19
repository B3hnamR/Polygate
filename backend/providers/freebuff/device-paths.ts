import { existsSync, realpathSync } from 'node:fs';
import path from 'node:path';
import { freebuffPolicy } from '../../state';
import { validateRelPathPolicy } from './device-policy-native';

function isInsideRoot(rootCanon: string, targetCanon: string): boolean {
  const rel = path.relative(rootCanon, targetCanon);
  return rel === '' || (!rel.startsWith('..' + path.sep) && rel !== '..' && !path.isAbsolute(rel));
}

/**
 * Resolves `rel` strictly inside canonical directory `cwdCanon`.
 * Rejects absolute paths, `.` / `..` segments, NUL bytes, Windows reserved device names, and symlink escapes.
 */
export function resolveInCwd(cwdCanon: string, rel: string): string {
  const check = validateRelPathPolicy(
    { rel: String(rel ?? ''), isAbs: path.isAbsolute(String(rel ?? '')), isWin32: process.platform === 'win32' },
    freebuffPolicy,
  );
  if (!check.ok) throw new Error(check.error);
  const joined = path.join(cwdCanon, ...check.parts);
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
