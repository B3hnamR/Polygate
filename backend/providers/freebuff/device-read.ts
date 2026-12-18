import { existsSync, readdirSync, readFileSync, statSync } from 'node:fs';
import path from 'node:path';
import { MAX_READ_BYTES, MAX_IMAGE_BYTES } from './device-policy';
import { resolveInCwd } from './device-paths';

// ===========================================================================
// Read Tools
// ===========================================================================

export function readFiles(req: any, cwdCanon: string) {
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

export function readImage(req: any, cwdCanon: string) {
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

export function listDirectory(req: any, cwdCanon: string) {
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

export function runGlob(req: any, cwdCanon: string) {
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

export function runCodeSearch(req: any, cwdCanon: string) {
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
