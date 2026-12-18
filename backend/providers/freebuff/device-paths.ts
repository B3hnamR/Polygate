import { existsSync, realpathSync } from 'node:fs';
import path from 'node:path';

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
