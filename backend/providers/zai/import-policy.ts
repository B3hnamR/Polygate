import { transform, type ProviderBridge } from '../native-transform';

const SNAPSHOT_LINE_RE = /^([a-z][a-z0-9_]*)\s*:\s*(.*)$/i;
const SNAPSHOT_MARKER_RE = /^(?:access_token|account_id|zcode_user_id|refresh_token|device_mid)\s*:\s*\S/im;
const SNAPSHOT_HEADER_RE = /^#\s*zcode account snapshot\b/i;

function isPlainObject(v: unknown): v is Record<string, any> {
  return !!v && typeof v === 'object' && !Array.isArray(v);
}

function callImport(request: object, bridge?: ProviderBridge) {
  if (!bridge) return null;
  const invalid = () => Error('Invalid native Z.ai import policy result.');
  return { result: transform(request, bridge, invalid), invalid };
}

export function looksLikeSnapshotPolicy(text: string, bridge?: ProviderBridge): boolean {
  const native = callImport({ op: 'looks_like_snapshot', text }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.matched !== 'boolean') {
      throw native.invalid();
    }
    return native.result.matched;
  }
  return SNAPSHOT_MARKER_RE.test(text) || SNAPSHOT_HEADER_RE.test(text);
}

export function splitSnapshotBlocksPolicy(text: string, bridge?: ProviderBridge): string[] {
  const native = callImport({ op: 'split_snapshot_blocks', text }, bridge);
  if (native) {
    if (
      !isPlainObject(native.result) ||
      !Array.isArray(native.result.blocks) ||
      native.result.blocks.some((b: unknown) => typeof b !== 'string')
    ) {
      throw native.invalid();
    }
    return native.result.blocks as string[];
  }
  const blocks: string[] = [];
  let cur: string[] = [];
  let seenKeys = new Set<string>();
  let hasToken = false;
  let tokenLine = -1;
  let possibleStart = -1;
  const flush = () => {
    if (cur.some(l => l.trim() && !l.trim().startsWith('#'))) {
      blocks.push(cur.join('\n').trim());
    }
    cur = [];
    seenKeys = new Set<string>();
    hasToken = false;
    possibleStart = tokenLine = -1;
  };
  for (const rawLine of text.split(/\r?\n/)) {
    const trimmed = rawLine.trim();
    if (/^[-=]{3,}\s*$/.test(trimmed)) {
      flush();
      continue;
    }
    if (SNAPSHOT_HEADER_RE.test(trimmed)) {
      if (cur.some(l => l.trim() && !l.trim().startsWith('#'))) flush();
      cur.push(rawLine);
      continue;
    }
    const m = SNAPSHOT_LINE_RE.exec(trimmed);
    if (m) {
      const k = m[1].toLowerCase();
      const token = k === 'access_token' || k === 'token';
      if (k === 'captured_at' && seenKeys.size) flush();
      if (hasToken) {
        if (
          possibleStart < 0 &&
          (seenKeys.has(k) || ['account_id', 'zcode_user_id', 'email', 'name', 'device_mid'].includes(k))
        ) {
          possibleStart = cur.length;
        }
        if (token) {
          const start = possibleStart > tokenLine ? possibleStart : cur.length;
          const leading = cur.splice(start);
          flush();
          cur = leading;
          for (const line of leading) {
            const field = SNAPSHOT_LINE_RE.exec(line.trim());
            if (field) seenKeys.add(field[1].toLowerCase());
          }
        }
      }
      cur.push(rawLine);
      seenKeys.add(k);
      if (token) {
        hasToken = true;
        tokenLine = cur.length - 1;
      }
      continue;
    }
    cur.push(rawLine);
  }
  flush();
  return blocks;
}

export function parseSnapshotFieldsPolicy(
  text: string,
  bridge?: ProviderBridge,
): { ok: true; fields: Record<string, string> } | { ok: false; error: string } {
  const native = callImport({ op: 'parse_snapshot_fields', text }, bridge);
  if (native) {
    const r = native.result;
    if (!isPlainObject(r) || typeof r.ok !== 'boolean') throw native.invalid();
    if (!r.ok) {
      if (typeof r.error !== 'string') throw native.invalid();
      return { ok: false, error: r.error };
    }
    if (!isPlainObject(r.fields)) throw native.invalid();
    const fields: Record<string, string> = {};
    for (const [k, v] of Object.entries(r.fields)) {
      if (typeof v !== 'string') throw native.invalid();
      fields[k] = v;
    }
    return { ok: true, fields };
  }
  if (text.length > 24576) return { ok: false, error: 'That account copy is too large.' };
  const raw: Record<string, string> = {};
  for (const rawLine of text.split(/\r?\n/)) {
    const line = rawLine.trim();
    if (!line || line.startsWith('#')) continue;
    const m = SNAPSHOT_LINE_RE.exec(line);
    if (m) raw[m[1].toLowerCase()] = m[2].trim();
  }
  const accessToken = raw.access_token || raw.token || '';
  if (!accessToken) return { ok: false, error: 'That account snapshot has no access_token.' };
  const accountId = raw.account_id || raw.zcode_user_id || '';
  return {
    ok: true,
    fields: {
      access_token: accessToken,
      ...(accountId ? { account_id: accountId } : {}),
      ...(raw.email ? { email: raw.email } : {}),
      ...(raw.name ? { name: raw.name } : {}),
      ...(raw.device_mid ? { device_mid: raw.device_mid } : {}),
      ...(raw.refresh_token ? { refresh_token: raw.refresh_token } : {}),
      ...(raw.refresh_cookie ? { refresh_cookie: raw.refresh_cookie } : {}),
      ...(raw.password ? { password: raw.password } : {}),
      ...(raw.client_id ? { client_id: raw.client_id } : {}),
      ...(raw.issuer ? { issuer: raw.issuer } : {}),
    },
  };
}
