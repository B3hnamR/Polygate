import { transform, type ProviderBridge } from './providers/native-transform';

export type ValidatedTemplate = {
  id: string | null;
  kind: 'command' | 'skill';
  name: string;
  text: string;
};

export type ProjectValidationResult =
  | { ok: true; templates: ValidatedTemplate[] }
  | { ok: false; error: string };

export type ChainMemberSnapshot = {
  context: number;
  output: number;
  is_free: boolean;
};

export type ChainSummaryResult = {
  id: string;
  name: string;
  provider: 'Model chains';
  context: number;
  output: number;
  reasoning: false;
  efforts: string[];
  usable: boolean;
  reason: string;
  members: string[];
  description: string;
  free: boolean;
};

const INSTRUCTIONS_RE = /(?:^|\/)(?:AGENTS|CLAUDE)\.md$/i;
const SOURCE_TEMPLATE_RE = /(?:^|\/)(?:commands?\/[^\r\n]*\.md|skills\/[^\r\n]*\/SKILL\.md)$/i;
const TEMPLATE_ID_RE = /^[a-zA-Z0-9_-]{1,80}$/;
const MIME_RE = /^[\w.+-]+\/[\w.+-]+$/;
const MAX_AGENT_FILES = 8;
const MAX_AGENT_FILE_BYTES = 10 * 1024 * 1024;
const EMPTY_CHAIN_REASON = 'No enabled, permitted tool-capable models are available in this chain.';

function isPlainObject(v: unknown): v is Record<string, any> {
  return !!v && typeof v === 'object' && !Array.isArray(v);
}

function callAgentPolicy(request: object, bridge?: ProviderBridge) {
  if (!bridge) return null;
  const invalid = () => Error('Invalid native agent policy result.');
  return { result: transform(request, bridge, invalid), invalid };
}

function sanitizeJsonValue(v: unknown): unknown {
  if (v === undefined) return null;
  return v;
}

export function validateProjectPreferencesPolicy(
  input: {
    revision: unknown;
    currentRevision: string;
    instructions: unknown;
    templates: unknown;
  },
  bridge?: ProviderBridge,
): ProjectValidationResult {
  const safeTemplates = Array.isArray(input.templates)
    ? input.templates.map(t => (t === undefined ? null : t))
    : sanitizeJsonValue(input.templates);
  const native = callAgentPolicy(
    {
      op: 'validate_project_preferences',
      revision: sanitizeJsonValue(input.revision),
      current_revision: input.currentRevision,
      instructions: sanitizeJsonValue(input.instructions),
      templates: safeTemplates,
    },
    bridge,
  );
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.ok !== 'boolean') {
      throw native.invalid();
    }
    if (!native.result.ok) {
      if (typeof native.result.error !== 'string') throw native.invalid();
      return { ok: false, error: native.result.error };
    }
    if (!Array.isArray(native.result.templates)) throw native.invalid();
    const out: ValidatedTemplate[] = [];
    for (const t of native.result.templates) {
      if (
        !isPlainObject(t) ||
        (t.id !== null && typeof t.id !== 'string') ||
        (t.kind !== 'command' && t.kind !== 'skill') ||
        typeof t.name !== 'string' ||
        typeof t.text !== 'string'
      ) {
        throw native.invalid();
      }
      out.push({ id: t.id, kind: t.kind, name: t.name, text: t.text });
    }
    return { ok: true, templates: out };
  }

  if (input.revision !== input.currentRevision) {
    return { ok: false, error: 'Project preferences changed. Refresh before saving again.' };
  }
  if (
    typeof input.instructions !== 'string' ||
    Buffer.byteLength(input.instructions) > 32000 ||
    input.instructions.includes('\0')
  ) {
    return { ok: false, error: 'Instructions must be text of up to 32,000 bytes.' };
  }
  if (!Array.isArray(input.templates) || input.templates.length > 50) {
    return { ok: false, error: 'Save up to 50 commands and skills.' };
  }
  const seen = new Set<string>();
  let bytes = Buffer.byteLength(input.instructions);
  const templates: ValidatedTemplate[] = [];
  for (const t of input.templates as any[]) {
    if (
      !['command', 'skill'].includes(t?.kind) ||
      typeof t.name !== 'string' ||
      !t.name.trim() ||
      t.name.length > 80 ||
      /[\x00-\x1f]/.test(t.name) ||
      typeof t.text !== 'string' ||
      !t.text.trim() ||
      Buffer.byteLength(t.text) > 32000 ||
      t.text.includes('\0')
    ) {
      return { ok: false, error: 'Each command or skill needs a name and text (up to 32,000 bytes).' };
    }
    const key = t.kind + ':' + t.name.trim().toLowerCase();
    if (seen.has(key)) {
      return { ok: false, error: 'Command and skill names must be unique within their kind.' };
    }
    seen.add(key);
    bytes += Buffer.byteLength(t.text);
    templates.push({
      id: typeof t.id === 'string' && TEMPLATE_ID_RE.test(t.id) ? t.id : null,
      kind: t.kind,
      name: t.name.trim(),
      text: t.text,
    });
  }
  if (bytes > 128000) {
    return { ok: false, error: 'Project text must total 128,000 bytes or less.' };
  }
  return { ok: true, templates };
}

export function isProjectSourcePolicy(
  path: string,
  bytes: number,
  bridge?: ProviderBridge,
): boolean {
  const safeBytes = Number.isInteger(bytes) && bytes >= 0 ? bytes : 0;
  const native = callAgentPolicy({ op: 'is_project_source', path, bytes: safeBytes }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.match !== 'boolean') {
      throw native.invalid();
    }
    return native.result.match;
  }
  return safeBytes <= 32000 && (INSTRUCTIONS_RE.test(path) || SOURCE_TEMPLATE_RE.test(path));
}

export function trustBehaviorPolicy(
  path: string,
  bridge?: ProviderBridge,
): { instructions: boolean; behavior: 'instructions' | 'disabled' } {
  const native = callAgentPolicy({ op: 'trust_behavior', path }, bridge);
  if (native) {
    if (
      !isPlainObject(native.result) ||
      typeof native.result.instructions !== 'boolean' ||
      (native.result.behavior !== 'instructions' && native.result.behavior !== 'disabled')
    ) {
      throw native.invalid();
    }
    return { instructions: native.result.instructions, behavior: native.result.behavior };
  }
  const instructions = INSTRUCTIONS_RE.test(path);
  return { instructions, behavior: instructions ? 'instructions' : 'disabled' };
}

export function chainSummaryPolicy(
  input: {
    name: string;
    description: string;
    stepNames: string[];
    members: ChainMemberSnapshot[];
  },
  bridge?: ProviderBridge,
): ChainSummaryResult {
  const members = input.members.map(m => ({
    context: Number.isFinite(m.context) ? m.context : 0,
    output: Number.isFinite(m.output) ? m.output : 0,
    is_free: !!m.is_free,
  }));
  const native = callAgentPolicy(
    {
      op: 'chain_summary',
      name: input.name,
      description: input.description,
      step_names: input.stepNames,
      members,
    },
    bridge,
  );
  if (native) {
    const r = native.result;
    if (
      !isPlainObject(r) ||
      typeof r.id !== 'string' ||
      typeof r.name !== 'string' ||
      r.provider !== 'Model chains' ||
      typeof r.context !== 'number' ||
      typeof r.output !== 'number' ||
      r.reasoning !== false ||
      !Array.isArray(r.efforts) ||
      typeof r.usable !== 'boolean' ||
      typeof r.reason !== 'string' ||
      !Array.isArray(r.members) ||
      typeof r.description !== 'string' ||
      typeof r.free !== 'boolean'
    ) {
      throw native.invalid();
    }
    return r as ChainSummaryResult;
  }
  const limit = (field: 'context' | 'output', fallback: number) =>
    members.length ? Math.min(...members.map(m => (m[field] > 0 ? m[field] : fallback))) : fallback;
  const known = members.map(m => m.output).filter(n => n > 0);
  const usable = members.length > 0;
  return {
    id: input.name,
    name: input.name,
    provider: 'Model chains',
    context: limit('context', 32000),
    output: known.length ? Math.min(...known) : 0,
    reasoning: false,
    efforts: [],
    usable,
    reason: usable ? '' : EMPTY_CHAIN_REASON,
    members: input.stepNames,
    description: input.description,
    free: members.some(m => m.is_free),
  };
}

export type AttachmentValidationResult =
  | { ok: true; normalized: { name: string; mime: string }[] }
  | { ok: false; error: string };

export function validateAgentFilesPolicy(
  value: unknown,
  bridge?: ProviderBridge,
): AttachmentValidationResult {
  const present = value !== undefined;
  const safeFiles = Array.isArray(value) ? value.map(f => (f === undefined ? null : f)) : sanitizeJsonValue(value);
  const native = callAgentPolicy({ op: 'validate_attachments', present, files: safeFiles }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.ok !== 'boolean') {
      throw native.invalid();
    }
    if (!native.result.ok) {
      if (typeof native.result.error !== 'string') throw native.invalid();
      return { ok: false, error: native.result.error };
    }
    if (!Array.isArray(native.result.normalized)) throw native.invalid();
    const out: { name: string; mime: string }[] = [];
    for (const item of native.result.normalized) {
      if (!isPlainObject(item) || typeof item.name !== 'string' || typeof item.mime !== 'string') {
        throw native.invalid();
      }
      out.push({ name: item.name, mime: item.mime });
    }
    return { ok: true, normalized: out };
  }
  if (!present) return { ok: true, normalized: [] };
  if (!Array.isArray(value) || value.length > MAX_AGENT_FILES) {
    return { ok: false, error: `Attach up to ${MAX_AGENT_FILES} files per message.` };
  }
  let total = 0;
  const normalized: { name: string; mime: string }[] = [];
  for (const f of value as any[]) {
    if (!f || typeof f.name !== 'string' || !f.name.trim() || f.name.length > 255 || /[\x00-\x1f]/.test(f.name)) {
      return { ok: false, error: 'Each attachment needs a valid file name.' };
    }
    if (typeof f.mime !== 'string' || !MIME_RE.test(f.mime)) {
      return { ok: false, error: 'Each attachment needs a valid file type.' };
    }
    if (typeof f.data !== 'string' || !f.data.length || f.data.length % 4 || !/^[A-Za-z0-9+/]*={0,2}$/.test(f.data)) {
      return { ok: false, error: 'An attachment contains invalid file data.' };
    }
    const bytes = Buffer.from(f.data, 'base64');
    if (bytes.toString('base64') !== f.data) {
      return { ok: false, error: 'An attachment contains invalid file data.' };
    }
    total += bytes.length;
    if (total > MAX_AGENT_FILE_BYTES) {
      return { ok: false, error: 'Attachments must total 10 MiB or less per message.' };
    }
    normalized.push({ name: f.name, mime: f.mime.toLowerCase() });
  }
  return { ok: true, normalized };
}

const UNSAFE_PENDING_TAGS = new Set(['busy', 'delegated', 'gap', 'foreign']);
const SHA256_PENDING_RE = /^[a-f0-9]{64}$/;

export function validatePendingTurnsPolicy(
  value: any,
  bridge?: ProviderBridge,
): { ok: true; legacy: boolean } | { ok: false } {
  const native = callAgentPolicy({ op: 'validate_pending_turns', value: value ?? null }, bridge);
  if (native) {
    const r = native.result;
    if (!isPlainObject(r) || typeof r.ok !== 'boolean') throw native.invalid();
    if (!r.ok) return { ok: false };
    if (typeof r.legacy !== 'boolean') throw native.invalid();
    return { ok: true, legacy: r.legacy };
  }
  const savedFile = (f: any) => f && SHA256_PENDING_RE.test(f.hash) && Number.isInteger(f.mode);
  const validBackup = (b: any) =>
    b &&
    b.files &&
    typeof b.files === 'object' &&
    !Array.isArray(b.files) &&
    Object.values(b.files).every(savedFile) &&
    Array.isArray(b.excluded) &&
    b.excluded.every((x: any) => typeof x === 'string');
  if (value && value.version === undefined && validBackup(value)) {
    return { ok: true, legacy: true };
  }
  if (
    !value ||
    value.version !== 1 ||
    (value.backup !== undefined && !validBackup(value.backup)) ||
    (value.turnMessage !== undefined && typeof value.turnMessage !== 'string') ||
    (value.unsafeTurn !== undefined && !UNSAFE_PENDING_TAGS.has(value.unsafeTurn)) ||
    !Array.isArray(value.completions) ||
    !value.completions.every(
      (c: any) =>
        c &&
        typeof c.id === 'string' &&
        c.id &&
        Number.isFinite(c.at) &&
        (c.message === undefined || typeof c.message === 'string') &&
        (c.noBackup === undefined || c.noBackup === 'off' || UNSAFE_PENDING_TAGS.has(c.noBackup)) &&
        Array.isArray(c.files) &&
        c.files.every(
          (f: any) =>
            f &&
            typeof f.file === 'string' &&
            typeof f.status === 'string' &&
            typeof f.patch === 'string' &&
            Number.isFinite(f.additions) &&
            Number.isFinite(f.deletions) &&
            (f.hashOnly === undefined || f.hashOnly === true) &&
            (f.after === undefined ||
              f.after === null ||
              (typeof f.after === 'string' && SHA256_PENDING_RE.test(f.after))) &&
            (f.before === undefined || f.before === null || savedFile(f.before)),
        ),
    )
  ) {
    return { ok: false };
  }
  return { ok: true, legacy: false };
}
