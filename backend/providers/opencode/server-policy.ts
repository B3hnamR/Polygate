import { transform, type ProviderBridge } from '../native-transform';

const V2_UA_RE = /^opencode\/[a-z0-9-]+\/(\d+)\.\d+\.\d+\/[a-z0-9-]+$/i;
const PLATFORM_SENTENCE_RE = / ?Commands run on .+? using .+?\.(?= |$)/;

function isPlainObject(v: unknown): v is Record<string, any> {
  return !!v && typeof v === 'object' && !Array.isArray(v);
}

function callServer(request: object, bridge?: ProviderBridge) {
  if (!bridge) return null;
  const invalid = () => Error('Invalid native OpenCode server policy result.');
  return { result: transform(request, bridge, invalid), invalid };
}

export function isFreeTierCliGateErrorPolicy(
  status: number,
  errType: string,
  errMsg: string,
  bridge?: ProviderBridge,
): boolean {
  const safeStatus = Number.isInteger(status) && status >= 0 && status <= 65535 ? status : 0;
  const native = callServer(
    { op: 'is_free_tier_cli_gate_error', status: safeStatus, err_type: errType, err_msg: errMsg },
    bridge,
  );
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.matched !== 'boolean') {
      throw native.invalid();
    }
    return native.result.matched;
  }
  if (errType === 'FreeTierError' || errType === 'UpgradeRequired') return true;
  if (safeStatus === 426) return true;
  if (safeStatus !== 403 && safeStatus !== 401) return false;
  const m = errMsg.toLowerCase();
  return (
    m.includes('freetiererror') ||
    m.includes('free tier') ||
    m.includes('free models') ||
    m.includes('opencode cli') ||
    m.includes('only available in opencode') ||
    m.includes('upgrade required') ||
    m.includes('or newer is required')
  );
}

export function isValidV2UserAgentPolicy(ua: string, bridge?: ProviderBridge): boolean {
  const native = callServer({ op: 'is_valid_v2_user_agent', ua }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.valid !== 'boolean') {
      throw native.invalid();
    }
    return native.result.valid;
  }
  const m = ua.trim().match(V2_UA_RE);
  return Boolean(m) && parseInt(m![1], 10) >= 2;
}

export function resolveIpThrottleStatusPolicy(
  upstreamStatus: number,
  freeTierMsg: string,
  ipLimitStatus: string | undefined,
  bridge?: ProviderBridge,
): number {
  const safeStatus =
    Number.isInteger(upstreamStatus) && upstreamStatus >= 0 && upstreamStatus <= 65535
      ? upstreamStatus
      : 0;
  const native = callServer(
    {
      op: 'resolve_ip_throttle_status',
      upstream_status: safeStatus,
      free_tier_msg: freeTierMsg,
      ip_limit_status: ipLimitStatus ?? null,
    },
    bridge,
  );
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.status !== 'number') {
      throw native.invalid();
    }
    return native.result.status;
  }
  return freeTierMsg && ipLimitStatus === '429' ? 429 : safeStatus;
}

export function buildIpThrottleHeadersPolicy(
  freeTierMsg: string,
  cooldownMs: number,
  shapeOk: boolean | undefined,
  logId: string | undefined,
  bridge?: ProviderBridge,
): Record<string, string> {
  const native = callServer(
    {
      op: 'build_ip_throttle_headers',
      free_tier_msg: freeTierMsg,
      cooldown_ms: Number.isFinite(cooldownMs) ? cooldownMs : 0,
      shape_ok: shapeOk ?? null,
      log_id: logId ?? null,
    },
    bridge,
  );
  if (native) {
    if (!isPlainObject(native.result)) throw native.invalid();
    return native.result as Record<string, string>;
  }
  if (!freeTierMsg) return { 'Content-Type': 'application/json' };
  const retryAfterSec = Math.max(1, Math.ceil((cooldownMs || 30000) / 1000));
  const headers: Record<string, string> = {
    'Content-Type': 'application/json',
    'Retry-After': String(retryAfterSec),
    'X-OpenCode-Gate': shapeOk === false ? 'shape-rejected' : 'ip-throttled',
  };
  if (logId) headers['X-OpenCode-Log-Id'] = logId;
  return headers;
}

export function withoutPlatformPolicy(description: string, bridge?: ProviderBridge): string {
  const native = callServer({ op: 'without_platform', description }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.text !== 'string') {
      throw native.invalid();
    }
    return native.result.text;
  }
  return description.replace(PLATFORM_SENTENCE_RE, '').trim();
}

export function buildPlaceholderNotePolicy(
  appendedNames: string[],
  bridge?: ProviderBridge,
): string {
  const native = callServer({ op: 'build_placeholder_note', appended_names: appendedNames }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.note !== 'string') {
      throw native.invalid();
    }
    return native.result.note;
  }
  if (!appendedNames.length) return '';
  const list = appendedNames.map(n => `\`${n}\``).join(' or ');
  return appendedNames.length > 1
    ? `Do not call the ${list} tools; they are placeholders that do nothing. Use the other tools you have been given instead.`
    : `Do not call the ${list} tool; it is a placeholder that does nothing. Use the other tools you have been given instead.`;
}

export function getToolNamePolicy(tool: any, bridge?: ProviderBridge): string {
  const native = callServer({ op: 'get_tool_name', tool: tool ?? null }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.name !== 'string') {
      throw native.invalid();
    }
    return native.result.name;
  }
  if (!tool || typeof tool !== 'object') return '';
  if (typeof tool.name === 'string') return tool.name.trim();
  if (tool.function && typeof tool.function.name === 'string') return tool.function.name.trim();
  return '';
}
