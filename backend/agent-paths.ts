import { realpathSync } from 'node:fs';
import path from 'node:path';

export const folderKey = (folder: string) => {
  let cur = path.resolve(folder);
  const rest: string[] = [];
  for (;;) {
    try { cur = realpathSync(cur); break; } catch (e: any) {
      if (e?.code !== 'ENOENT') break;
      const parent = path.dirname(cur);
      if (parent === cur) break;
      rest.unshift(path.basename(cur));
      cur = parent;
    }
  }
  const resolved = rest.length ? path.join(cur, ...rest) : cur;
  return process.platform === 'win32' ? resolved.toLowerCase() : resolved;
};

export function foldersOverlap(a: string, b: string) {
  if (!a || !b) return false;
  const x = folderKey(a), y = folderKey(b);
  const contains = (parent: string, child: string) => {
    const rel = path.relative(parent, child);
    return !rel || rel !== '..' && !rel.startsWith('..' + path.sep) && !path.isAbsolute(rel);
  };
  return contains(x, y) || contains(y, x);
}
