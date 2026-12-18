import { copyFileSync, existsSync, readFileSync, renameSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import { dirname, join } from 'node:path';
import { settings } from './state';

export type KiloSyncStatus = {
  found: boolean;
  path: string;
  gatewayProviders: string[];
  modelsTotal: number;
  modelsFlagged: number;
  modelsMissingFlag: string[];
  needsSync: boolean;
  error: string;
};

const VARIANT_LADDERS: [string, Record<string, any>][] = [
  ['glm-5.4', { low: { reasoning_effort: 'low' }, high: { reasoning_effort: 'high' }, max: { reasoning_effort: 'max' } }],
  ['glm-5.3-flash', { low: { reasoning_effort: 'low' }, high: { reasoning_effort: 'high' }, max: { reasoning_effort: 'max' } }],
];

// Mirrors client_sync.py: everything is reasoning-capable EXCEPT models that
// are clearly non-reasoning (embeddings, speech, moderation, image/vision, the
// retired glm-5.3). Flagging text-embed-3 or whisper as reasoning adds a
// thinking selector that the provider does not support, so Kilo renders a
// broken control for every non-Z.ai provider that PolyGate fronts.
const NON_REASONING_MARKERS = [
  'embed', 'rerank', 'tts', 'whisper', 'speech', 'audio',
  'moderation', 'guard', 'dall-e', 'imagen',
];

function shouldFlagReasoning(modelId: string): boolean {
  const low = modelId.toLowerCase().trim();
  if (low === 'glm-5.3') return false;
  return !NON_REASONING_MARKERS.some(marker => low.includes(marker));
}

function ladderForModel(modelId: string): Record<string, any> | undefined {
  const low = modelId.toLowerCase();
  for (const [family, ladder] of VARIANT_LADDERS) {
    if (low.includes(family)) return ladder;
  }
  return undefined;
}

export function kiloConfigPaths(): string[] {
  const home = os.homedir();
  return [
    join(home, '.config', 'kilo', 'kilo.jsonc'),
    join(home, '.config', 'kilo', 'kilo.json'),
  ];
}

export function findKiloConfig(): string | null {
  for (const p of kiloConfigPaths()) {
    if (existsSync(p)) return p;
  }
  return null;
}

export function stripJsonComments(text: string): string {
  let out = '';
  let inStr = false;
  let escaped = false;
  for (let i = 0; i < text.length; i++) {
    const ch = text[i];
    const next = text[i + 1];
    if (inStr) {
      out += ch;
      if (escaped) escaped = false;
      else if (ch === '\\') escaped = true;
      else if (ch === '"') inStr = false;
      continue;
    }
    if (ch === '"') {
      inStr = true;
      out += ch;
      continue;
    }
    if (ch === '/' && next === '/') {
      while (i < text.length && text[i] !== '\n') i++;
      if (i < text.length) out += '\n';
      continue;
    }
    if (ch === '/' && next === '*') {
      i += 2;
      while (i < text.length && !(text[i] === '*' && text[i + 1] === '/')) i++;
      i++;
      continue;
    }
    out += ch;
  }
  return out.replace(/,(\s*[}\]])/g, '$1');
}

function isGatewayBaseUrl(rawUrl: string): boolean {
  try {
    const url = new URL(rawUrl.includes('://') ? rawUrl : `http://${rawUrl}`);
    const host = url.hostname.toLowerCase().replace(/^\[|\]$/g, '');
    // Loopback (including IPv6 ::1) is always the gateway.
    if (['127.0.0.1', 'localhost', '0.0.0.0', '::1'].includes(host)) return true;
    if (host.startsWith('127.')) return true;
    // A Polygate install also serves HTTPS on its configured domain / IP, plus
    // any extra names the operator trusts. Without this, Kilo sync silently
    // skips reasoning flags on every remote install (the README's own setup).
    const https = settings.https;
    const names = new Set<string>();
    if (https?.domain) names.add(String(https.domain).toLowerCase());
    if (https?.ip) names.add(String(https.ip).toLowerCase());
    for (const extra of String(process.env.POLYGATE_ALLOWED_HOSTS || '').split(/[,\s]+/)) {
      const name = extra.trim().toLowerCase();
      if (name) names.add(name);
    }
    return names.has(host);
  } catch { return false; }
}

function providerBlocks(text: string): { name: string; start: number; end: number }[] {
  const out: { name: string; start: number; end: number }[] = [];
  const anchor = text.indexOf('"provider"');
  if (anchor < 0) return out;
  const brace = text.indexOf('{', anchor);
  if (brace < 0) return out;

  let i = brace + 1;
  let depth = 1;
  while (i < text.length && depth > 0) {
    const ch = text[i];
    if (ch === '"') {
      i++;
      while (i < text.length && text[i] !== '"') {
        i += text[i] === '\\' ? 2 : 1;
      }
    } else if (ch === '{') {
      depth++;
      if (depth === 2) {
        let j = i - 1;
        while (j > brace && ' \t\r\n:'.includes(text[j])) j--;
        if (j > brace && text[j] === '"') {
          let k = j - 1;
          while (k > brace && text[k] !== '"') k--;
          out.push({ name: text.slice(k + 1, j), start: i, end: i });
        }
      }
    } else if (ch === '}') {
      depth--;
      if (depth === 1 && out.length) out[out.length - 1].end = i;
    }
    i++;
  }
  return out;
}

function insertModelFlags(text: string, provider: string, models: Record<string, Record<string, any>>): { text: string; changed: number } {
  const block = providerBlocks(text).find(b => b.name === provider);
  if (!block) return { text, changed: 0 };
  let segment = text.slice(block.start, block.end);
  let changed = 0;

  for (const [modelId, fields] of Object.entries(models)) {
    const escapedId = modelId.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
    const re = new RegExp(`("${escapedId}"\\s*:\\s*\\{)`);
    const m = re.exec(segment);
    if (!m) continue;
    const insertion =
      '\n        ' +
      Object.entries(fields)
        .map(([k, v]) => `"${k}": ${JSON.stringify(v)}`)
        .join(',\n        ');
    const tail = segment.slice(m.index + m[0].length);
    segment = segment.slice(0, m.index + m[0].length) + insertion + (tail.trimStart().startsWith('}') ? '' : ',') + tail;
    changed++;
  }
  if (!changed) return { text, changed: 0 };
  return { text: text.slice(0, block.start) + segment + text.slice(block.end), changed };
}

export function inspectKiloConfig(explicitPath?: string): KiloSyncStatus {
  const status: KiloSyncStatus = {
    found: false,
    path: '',
    gatewayProviders: [],
    modelsTotal: 0,
    modelsFlagged: 0,
    modelsMissingFlag: [],
    needsSync: false,
    error: '',
  };
  const target = explicitPath || findKiloConfig();
  if (!target || !existsSync(target)) return status;
  status.found = true;
  status.path = target;

  let data: any;
  try {
    const raw = readFileSync(target, 'utf8');
    data = JSON.parse(stripJsonComments(raw));
  } catch (e: any) {
    status.error = e?.message || String(e);
    return status;
  }

  const providers = data?.provider;
  if (!providers || typeof providers !== 'object') return status;
  for (const [name, cfg] of Object.entries<any>(providers)) {
    if (!cfg || typeof cfg !== 'object') continue;
    const baseUrl = String(cfg?.options?.baseURL || '');
    if (!isGatewayBaseUrl(baseUrl)) continue;
    status.gatewayProviders.push(name);
    const models = cfg?.models;
    if (!models || typeof models !== 'object') continue;
    for (const [modelId, mcfg] of Object.entries<any>(models)) {
      if (!mcfg || typeof mcfg !== 'object') continue;
      status.modelsTotal++;
      if (mcfg.reasoning || mcfg.variants) status.modelsFlagged++;
      else if (shouldFlagReasoning(modelId)) status.modelsMissingFlag.push(modelId);
    }
  }
  status.needsSync = status.modelsMissingFlag.length > 0;
  return status;
}

export function syncKiloReasoning(opts: { path?: string; dryRun?: boolean } = {}) {
  const status = inspectKiloConfig(opts.path);
  if (!status.found) return { ok: false, changed: 0, models: [] as string[], backup: '', path: '', error: 'Kilo config not found' };
  if (status.error) return { ok: false, changed: 0, models: [] as string[], backup: '', path: status.path, error: status.error };
  if (!status.needsSync) return { ok: true, changed: 0, models: [] as string[], backup: '', path: status.path, error: '' };

  const toAdd: Record<string, Record<string, any>> = {};
  for (const modelId of status.modelsMissingFlag) {
    const entry: Record<string, any> = { reasoning: true };
    const ladder = ladderForModel(modelId);
    if (ladder) entry.variants = ladder;
    toAdd[modelId] = entry;
  }
  if (opts.dryRun) {
    return { ok: true, changed: 0, models: Object.keys(toAdd).sort(), backup: '', path: status.path, error: '' };
  }

  let text = readFileSync(status.path, 'utf8');
  let totalChanged = 0;
  for (const provider of status.gatewayProviders) {
    const r = insertModelFlags(text, provider, toAdd);
    text = r.text;
    totalChanged += r.changed;
  }
  if (!totalChanged) {
    return { ok: false, changed: 0, models: [], backup: '', path: status.path, error: 'No model blocks matched in config' };
  }
  try {
    JSON.parse(stripJsonComments(text));
  } catch (e: any) {
    return { ok: false, changed: 0, models: [], backup: '', path: status.path, error: `Refused invalid JSON result: ${e?.message || e}` };
  }

  const stamp = new Date().toISOString().replace(/[:.]/g, '-');
  const backup = `${status.path}.bak-${stamp}`;
  const tmp = join(dirname(status.path), `.${Date.now()}.tmp`);
  copyFileSync(status.path, backup);
  writeFileSync(tmp, text, 'utf8');
  renameSync(tmp, status.path);

  return { ok: true, changed: totalChanged, models: Object.keys(toAdd).sort(), backup, path: status.path, error: '' };
}
