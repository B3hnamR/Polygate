import { transform, type ProviderBridge } from '../native-transform';

const INBOX_REJECTED_RE = /inbox poll got HTTP (401|403|404|503)\b/;
const POST_CAPTCHA_LINE_RE = /\bCaptcha solved!|\bWaiting for the verification email/i;
const JWT_LINE_RE =
  /([^\s:]+@[^\s:]+):([^:\s]*):(?:([^:\s]+):)?(eyJ[A-Za-z0-9_.-]+\.[A-Za-z0-9_.-]+\.[A-Za-z0-9_.-]+)/;

export type ParsedWorkerLine = {
  email: string | null;
  proxyUsed: string | null;
  starter: boolean | null;
  starterFallbackFalse: boolean;
  globalBuild: boolean;
  giveaway500: boolean;
  giveaway500Unavailable: boolean;
  startPlan: boolean;
  inboxRejectedStatus: number | null;
  postCaptcha: boolean;
};

function isPlainObject(v: unknown): v is Record<string, any> {
  return !!v && typeof v === 'object' && !Array.isArray(v);
}

function callGen(request: object, bridge?: ProviderBridge) {
  if (!bridge) return null;
  const invalid = () => Error('Invalid native Z.ai generator policy result.');
  return { result: transform(request, bridge, invalid), invalid };
}

export function parseWorkerLinePolicy(line: string, bridge?: ProviderBridge): ParsedWorkerLine {
  const native = callGen({ op: 'parse_worker_line', line }, bridge);
  if (native) {
    const r = native.result;
    if (
      !isPlainObject(r) ||
      (r.email !== null && typeof r.email !== 'string') ||
      (r.proxy_used !== null && typeof r.proxy_used !== 'string') ||
      (r.starter !== null && typeof r.starter !== 'boolean') ||
      typeof r.starter_fallback_false !== 'boolean' ||
      typeof r.global_build !== 'boolean' ||
      typeof r.giveaway500 !== 'boolean' ||
      typeof r.giveaway500_unavailable !== 'boolean' ||
      typeof r.start_plan !== 'boolean' ||
      (r.inbox_rejected_status !== null && !Number.isInteger(r.inbox_rejected_status)) ||
      typeof r.post_captcha !== 'boolean'
    ) {
      throw native.invalid();
    }
    return {
      email: r.email,
      proxyUsed: r.proxy_used,
      starter: r.starter,
      starterFallbackFalse: r.starter_fallback_false,
      globalBuild: r.global_build,
      giveaway500: r.giveaway500,
      giveaway500Unavailable: r.giveaway500_unavailable,
      startPlan: r.start_plan,
      inboxRejectedStatus: r.inbox_rejected_status,
      postCaptcha: r.post_captcha,
    };
  }
  let email: string | null = null;
  let proxyUsed: string | null = null;
  let starter: boolean | null = null;
  let starterFallbackFalse = false;
  if (line.includes('Account token email=')) {
    email = line.split('Account token email=').pop()?.trim() || null;
  } else if (line.includes('Using pool proxy:')) {
    proxyUsed = line.split('Using pool proxy:').pop()?.trim() || null;
  } else if (line.includes('proxy=') && line.includes('email=')) {
    const m = /proxy=([^\s]+)/.exec(line);
    if (m) proxyUsed = m[1];
  }
  const created = /(\d+) fully created.*?\((\d+) with Starter plan\)/.exec(line);
  if (created) {
    const madeCount = Number(created[1]);
    const starters = Number(created[2]);
    if (starters) starter = true;
    else if (madeCount) starterFallbackFalse = true;
  }
  const inbox = INBOX_REJECTED_RE.exec(line);
  return {
    email,
    proxyUsed,
    starter,
    starterFallbackFalse,
    globalBuild:
      line.includes('100M Global Build active') ||
      line.includes('issued=1') ||
      line.includes('progress=3/3') ||
      line.includes('tasks 3/3 complete'),
    giveaway500: line.includes('500M giveaway claimed'),
    giveaway500Unavailable: line.includes('500M giveaway unavailable'),
    startPlan: line.includes('Start Plan claimed'),
    inboxRejectedStatus: inbox ? Number(inbox[1]) : null,
    postCaptcha: POST_CAPTCHA_LINE_RE.test(line),
  };
}

export function classifyGeneratorFailurePolicy(
  logs: string[],
  timedOut: boolean,
  stopped: boolean,
  bridge?: ProviderBridge,
): string {
  const native = callGen({ op: 'classify_failure', logs, timed_out: timedOut, stopped }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.category !== 'string') {
      throw native.invalid();
    }
    return native.result.category;
  }
  if (stopped) return 'stopped';
  if (timedOut) return 'timeout';
  const joined = logs.join('\n');
  if (joined.includes('EMAIL_DOMAIN_BLOCKED')) return 'email_domain_blocked';
  if (/mail.*timeout|verification.*timeout/i.test(joined)) return 'mail_timeout';
  if (/captcha.*fail|slider.*fail|3007/i.test(joined)) return 'captcha_failed';
  if (/proxy_unavailable|no working proxy|CONNECT refused/i.test(joined)) return 'proxy_unavailable';
  if (/browser|playwright|chromium|EXECUTABLE/i.test(joined)) return 'browser_failed';
  if (/finish.*signup|signup.*failed/i.test(joined)) return 'finish_signup_failed';
  return 'failed';
}

export function redactJwtLinesPolicy(
  text: string,
  all: boolean,
  bridge?: ProviderBridge,
): string {
  const native = callGen({ op: 'redact_jwt_lines', text, all }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.text !== 'string') {
      throw native.invalid();
    }
    return native.result.text;
  }
  return all
    ? text.replace(new RegExp(JWT_LINE_RE.source, 'g'), '$1:[redacted]:[redacted]')
    : text.replace(JWT_LINE_RE, '$1:[redacted]:[redacted]');
}

export function normalizeGeneratorOptionsPolicy(
  patch: Record<string, any>,
  current: Record<string, any>,
  bridge?: ProviderBridge,
): Record<string, any> {
  const native = callGen({ op: 'normalize_options', patch, current }, bridge);
  if (native) {
    if (!isPlainObject(native.result)) throw native.invalid();
    return native.result;
  }
  const o = patch;
  const cur = current;
  return {
    browsers:
      o.browsers !== undefined
        ? Math.max(1, Math.min(8, Math.trunc(Number(o.browsers) || 1)))
        : cur.browsers,
    captcha: ['auto', 'ai', 'classic', 'mint', 'manual', 'cards'].includes(o.captcha)
      ? o.captcha
      : cur.captcha,
    aiJudge: ['auto', 'ai', 'classic'].includes(o.aiJudge) ? o.aiJudge : cur.aiJudge,
    ipSources:
      Array.isArray(o.ipSources) && o.ipSources.length
        ? o.ipSources.filter((x: string) =>
            ['pool', 'direct', 'pin', 'psiphon', 'surfshark'].includes(x),
          )
        : cur.ipSources,
    vpnMode: o.vpnMode === 'single' || o.vpnMode === 'spread' ? o.vpnMode : cur.vpnMode,
    vpnPick: typeof o.vpnPick === 'string' ? o.vpnPick.trim().slice(0, 32) : cur.vpnPick,
    proxyTypes: ['all', 'socks', 'socks5', 'socks4', 'http'].includes(o.proxyTypes)
      ? o.proxyTypes
      : cur.proxyTypes,
    countryFilter:
      typeof o.countryFilter === 'string'
        ? o.countryFilter.trim().slice(0, 120)
        : cur.countryFilter,
    pinnedProxy:
      typeof o.pinnedProxy === 'string' ? o.pinnedProxy.trim().slice(0, 256) : cur.pinnedProxy,
    browserDisplay: ['auto', 'desktop', 'virtual', 'headless'].includes(o.browserDisplay)
      ? o.browserDisplay
      : cur.browserDisplay,
    retries:
      o.retries !== undefined
        ? Math.max(0, Math.min(10, Math.trunc(Number(o.retries) || 0)))
        : cur.retries,
    claimStart: o.claimStart !== undefined ? !!o.claimStart : cur.claimStart,
  };
}

export function validateAutogenConfigPolicy(
  config: any,
  bridge?: ProviderBridge,
): { ok: true; config: Record<string, any> } | { ok: false; error: string } {
  const native = callGen({ op: 'validate_autogen_config', config: config ?? null }, bridge);
  if (native) {
    const r = native.result;
    if (!isPlainObject(r) || typeof r.ok !== 'boolean') throw native.invalid();
    if (!r.ok) {
      if (typeof r.error !== 'string') throw native.invalid();
      return { ok: false, error: r.error };
    }
    if (!isPlainObject(r.config)) throw native.invalid();
    return { ok: true, config: r.config };
  }
  if (!isPlainObject(config)) return { ok: false, error: 'Config must be an object' };
  const allowedKeys = new Set([
    'mode',
    'target',
    'attemptLimit',
    'concurrency',
    'cooldownSeconds',
    'ipSource',
    'ipSources',
    'ipMode',
    'ipPick',
    'captcha',
    'timeoutSeconds',
    'failureLimit',
    'browserDisplay',
  ]);
  for (const key of Object.keys(config)) {
    if (!allowedKeys.has(key)) return { ok: false, error: 'Unknown config fields' };
  }
  const bounds: Record<string, [number, number]> = {
    target: [1, 1000],
    attemptLimit: [1, 10000],
    concurrency: [1, 100],
    cooldownSeconds: [0, 3600],
    timeoutSeconds: [60, 3600],
    failureLimit: [1, 100],
  };
  for (const [key, [lo, hi]] of Object.entries(bounds)) {
    const value = config[key];
    if (!Number.isInteger(value) || value < lo || value > hi) {
      return { ok: false, error: `${key} must be an integer between ${lo} and ${hi}` };
    }
  }
  const enums: Record<string, string[]> = {
    mode: ['goal', 'attempts'],
    ipSource: ['pool', 'direct', 'pin', 'psiphon', 'surfshark'],
    ipMode: ['spread', 'single'],
    captcha: ['auto', 'ai', 'classic', 'mint', 'cards'],
    browserDisplay: ['background', 'desktop'],
  };
  for (const [key, choices] of Object.entries(enums)) {
    if (!choices.includes(config[key])) return { ok: false, error: `Invalid ${key}` };
  }
  if (
    !Array.isArray(config.ipSources) ||
    config.ipSources.length > 5 ||
    new Set(config.ipSources).size !== config.ipSources.length ||
    config.ipSources.some((s: unknown) => !['pool', 'direct', 'pin', 'psiphon', 'surfshark'].includes(s as string))
  ) {
    return { ok: false, error: 'Invalid ipSources' };
  }
  if (typeof config.ipPick !== 'string' || config.ipPick.length > 64) {
    return { ok: false, error: 'Invalid ipPick' };
  }
  if (config.mode === 'goal' && config.attemptLimit < config.target) {
    return { ok: false, error: 'attemptLimit must be at least target in goal mode' };
  }
  return { ok: true, config: { ...config, ipSources: [...config.ipSources] } };
}
