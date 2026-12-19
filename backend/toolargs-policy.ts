import { transform, type ProviderBridge } from './providers/native-transform';

export type ToolSchemaSpec = { properties: Record<string, any>; required: string[] };
export type RepairResult = { args: string; renamed: string[] } | undefined;

const norm = (k: string) => k.toLowerCase().replace(/[^a-z0-9]/g, '');
const SYNONYMS: Record<string, string[]> = {
  filepath: ['path', 'file', 'filename', 'targetfile', 'absolutepath', 'fullpath'],
  path: ['filepath', 'file', 'dir', 'directory', 'folder'],
  command: ['cmd', 'shellcommand', 'script'],
  content: ['contents', 'text', 'filecontent'],
  pattern: ['glob', 'regex', 'query'],
  url: ['uri', 'link'],
  query: ['q', 'search', 'searchquery'],
  description: ['desc'],
};

const typeFits = (spec: any, v: unknown) => {
  const t = spec?.type;
  if (!t || Array.isArray(t)) return true;
  if (t === 'string') return typeof v === 'string';
  if (t === 'number' || t === 'integer') return typeof v === 'number';
  if (t === 'boolean') return typeof v === 'boolean';
  if (t === 'array') return Array.isArray(v);
  if (t === 'object') return !!v && typeof v === 'object' && !Array.isArray(v);
  return true;
};

function isPlainObject(v: unknown): v is Record<string, any> {
  return !!v && typeof v === 'object' && !Array.isArray(v);
}

function callToolArgs(request: object, bridge?: ProviderBridge) {
  if (!bridge) return null;
  const invalid = () => Error('Invalid native toolargs policy result.');
  return { result: transform(request, bridge, invalid), invalid };
}

export function repairArgsPolicy(
  schema: ToolSchemaSpec | undefined,
  raw: string,
  bridge?: ProviderBridge,
): RepairResult {
  const native = callToolArgs({ op: 'repair_args', schema: schema ?? null, raw }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.repaired !== 'boolean') {
      throw native.invalid();
    }
    if (!native.result.repaired) return undefined;
    if (
      typeof native.result.args !== 'string' ||
      !Array.isArray(native.result.renamed) ||
      native.result.renamed.some((r: unknown) => typeof r !== 'string')
    ) {
      throw native.invalid();
    }
    return { args: native.result.args, renamed: native.result.renamed };
  }
  if (!schema) return;
  let a: any;
  try {
    a = JSON.parse(raw);
  } catch {
    return;
  }
  if (!a || typeof a !== 'object' || Array.isArray(a)) return;
  const missing = schema.required.filter(r => !(r in a));
  if (!missing.length) return;
  const extra = Object.keys(a).filter(k => !(k in schema.properties));
  const renamed: string[] = [];
  const taken = new Set<string>();
  for (const want of missing) {
    const w = norm(want);
    const alts = SYNONYMS[w] || [];
    const exact = extra.filter(k => !taken.has(k) && norm(k) === w);
    const found = exact.length ? exact : extra.filter(k => !taken.has(k) && alts.includes(norm(k)));
    if (found.length !== 1 || !typeFits(schema.properties[want], a[found[0]])) continue;
    taken.add(found[0]);
    renamed.push(`${found[0]} \u2192 ${want}`);
  }
  if (!renamed.length) return;
  const out: any = {};
  for (const [k, v] of Object.entries(a)) {
    if (!taken.has(k)) {
      out[k] = v;
      continue;
    }
    const want = missing.find(m => renamed.includes(`${k} \u2192 ${m}`))!;
    out[want] = v;
  }
  return { args: JSON.stringify(out), renamed };
}
