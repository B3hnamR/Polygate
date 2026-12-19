import { transform, type ProviderBridge } from './providers/native-transform';

export type ExplainErrorCode =
  | 'relay_refused'
  | 'egress_exhausted'
  | 'request_refused'
  | 'relay_unauthorized'
  | 'free_mode_cli_required'
  | 'chat_moved'
  | 'exit_refused'
  | null;

export type NoticeSource = 'warp' | 'https' | 'proxies' | 'models' | 'routes' | 'keys' | 'gateway';
export type WebhookKind = 'discord' | 'slack' | 'generic';
export type WebhookErrorKind = 'timeout' | 'refused' | 'dns' | 'reset' | 'tls' | 'other';

const EXPLAIN_CODES = new Set([
  'relay_refused',
  'egress_exhausted',
  'request_refused',
  'relay_unauthorized',
  'free_mode_cli_required',
  'chat_moved',
  'exit_refused',
]);
const NOTICE_SOURCES = new Set<NoticeSource>(['warp', 'https', 'proxies', 'models', 'routes', 'keys', 'gateway']);
const WEBHOOK_KINDS = new Set<WebhookKind>(['discord', 'slack', 'generic']);
const WEBHOOK_ERRORS = new Set<WebhookErrorKind>(['timeout', 'refused', 'dns', 'reset', 'tls', 'other']);
const LEVELS = ['info', 'success', 'warning', 'error'];

function isPlainObject(v: unknown): v is Record<string, any> {
  return !!v && typeof v === 'object' && !Array.isArray(v);
}

function callExplain(request: object, bridge?: ProviderBridge) {
  if (!bridge) return null;
  const invalid = () => Error('Invalid native explain policy result.');
  return { result: transform(request, bridge, invalid), invalid };
}

export function humanDurationPolicy(seconds: number, bridge?: ProviderBridge): string {
  const safe = Number.isFinite(seconds) ? seconds : 0;
  const native = callExplain({ op: 'human_duration', seconds: safe }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.text !== 'string') throw native.invalid();
    return native.result.text;
  }
  const s = Math.max(0, Math.round(safe));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  return h ? `${h} h ${m} min` : m ? `${m} min` : `${s} s`;
}

export function classifyExplainErrorPolicy(
  input: {
    status: number;
    upstreamType: string;
    upstreamText: string;
    message: string;
    hasExhausted: boolean;
    exhaustedRefused: boolean;
  },
  bridge?: ProviderBridge,
): ExplainErrorCode {
  const status = Number.isInteger(input.status) && input.status >= 0 && input.status <= 65535 ? input.status : 0;
  const native = callExplain({ op: 'classify_error', ...input, status }, bridge);
  if (native) {
    if (
      !isPlainObject(native.result) ||
      (native.result.code !== null && !EXPLAIN_CODES.has(native.result.code))
    ) {
      throw native.invalid();
    }
    return native.result.code;
  }
  if (input.exhaustedRefused) return 'relay_refused';
  if (input.hasExhausted) return 'egress_exhausted';
  if (status === 429 && /FreeUsageLimit|Free usage limit/i.test(input.message + input.upstreamType)) {
    return 'request_refused';
  }
  if (status === 401 && /Unauthorized relay request/i.test(input.upstreamText)) return 'relay_unauthorized';
  if (input.upstreamType === 'free_mode_cli_required' || /free_mode_cli_required/i.test(input.message)) {
    return 'free_mode_cli_required';
  }
  if (status === 409 && (input.upstreamType === 'chat_moved' || /chat_moved/i.test(input.message))) {
    return 'chat_moved';
  }
  if (status === 403 || status === 401) return 'exit_refused';
  return null;
}

export function noticeSourcePolicy(title: string, bridge?: ProviderBridge): NoticeSource {
  const native = callExplain({ op: 'notice_source', title }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || !NOTICE_SOURCES.has(native.result.source)) throw native.invalid();
    return native.result.source;
  }
  return /warp/i.test(title)
    ? 'warp'
    : /https|certificate/i.test(title)
      ? 'https'
      : /prox/i.test(title)
        ? 'proxies'
        : /kilo|model/i.test(title)
          ? 'models'
          : /route|exit/i.test(title)
            ? 'routes'
            : /budget|key/i.test(title)
              ? 'keys'
              : 'gateway';
}

export function classifyWebhookHostPolicy(url: string, bridge?: ProviderBridge): WebhookKind {
  const native = callExplain({ op: 'classify_webhook_host', url }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || !WEBHOOK_KINDS.has(native.result.kind)) throw native.invalid();
    return native.result.kind;
  }
  if (/discord(app)?\.com\/api\/webhooks/.test(url)) return 'discord';
  if (/hooks\.slack\.com/.test(url)) return 'slack';
  return 'generic';
}

export function webhookPlanPolicy(
  webhookKind: WebhookKind,
  level: string,
  minLevel: string,
  force: boolean,
  bridge?: ProviderBridge,
): { deliver: boolean; format: WebhookKind } {
  const native = callExplain({ op: 'webhook_plan', webhookKind, level, minLevel, force }, bridge);
  if (native) {
    if (
      !isPlainObject(native.result) ||
      typeof native.result.deliver !== 'boolean' ||
      !WEBHOOK_KINDS.has(native.result.format)
    ) {
      throw native.invalid();
    }
    return native.result as { deliver: boolean; format: WebhookKind };
  }
  const allow = force || LEVELS.indexOf(level) >= LEVELS.indexOf(minLevel);
  return { deliver: allow, format: webhookKind };
}

export function webhookErrorKindPolicy(raw: string, bridge?: ProviderBridge): WebhookErrorKind {
  const native = callExplain({ op: 'webhook_error_kind', raw }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || !WEBHOOK_ERRORS.has(native.result.kind)) throw native.invalid();
    return native.result.kind;
  }
  if (/timed? ?out|TimeoutError|aborted/i.test(raw)) return 'timeout';
  if (/FailedToOpenSocket|ECONNREFUSED|ConnectionRefused/i.test(raw)) return 'refused';
  if (/ENOTFOUND|getaddrinfo|DNS/i.test(raw)) return 'dns';
  if (/ECONNRESET|socket connection was closed/i.test(raw)) return 'reset';
  if (/certificate|TLS|SSL/i.test(raw)) return 'tls';
  return 'other';
}
