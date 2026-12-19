import { transform, type ProviderBridge } from '../native-transform';

const CAMPAIGN_NAMES = new Set(['ZCODE GLOBAL BUILD', 'ZCODE WEEKEND BUILD']);
const WEEKEND_START_DAY = 6;
const WEEKEND_LENGTH_MS = 2 * 86_400_000;
const DEFAULT_DAILY_TIME = '19:02';
const DEFAULT_UTC_OFFSET = 8.0;
const MAX_CAPTCHA_BYTES = 2 * 1024 * 1024;
const STALE_CARD_MS = 10 * 60 * 1000;
const DATA_URL_RE = /^data:image\/(png|jpeg|jpg|webp);base64,([A-Za-z0-9+/=]+)$/i;

function isPlainObject(v: unknown): v is Record<string, any> {
  return !!v && typeof v === 'object' && !Array.isArray(v);
}

function callClaims(request: object, bridge?: ProviderBridge) {
  if (!bridge) return null;
  const invalid = () => Error('Invalid native Z.ai claims policy result.');
  return { result: transform(request, bridge, invalid), invalid };
}

export function isStartPlanIdPolicy(
  planId: string,
  includeCampaign = false,
  bridge?: ProviderBridge,
): boolean {
  const native = callClaims(
    { op: 'is_start_plan_id', plan_id: planId, include_campaign: includeCampaign },
    bridge,
  );
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.ok !== 'boolean') {
      throw native.invalid();
    }
    return native.result.ok;
  }
  const id = (planId || '').trim();
  return (
    id.startsWith('zcode-v3-start-plan-') &&
    (includeCampaign || !['zcode-v3-start-plan-1024', 'zcode-v3-start-plan-500m'].includes(id))
  );
}

export function isCampaignPlanNamePolicy(name: string, bridge?: ProviderBridge): boolean {
  const native = callClaims({ op: 'is_campaign_plan_name', name }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.matched !== 'boolean') {
      throw native.invalid();
    }
    return native.result.matched;
  }
  return CAMPAIGN_NAMES.has(String(name || '').trim().toUpperCase().replace(/\s+/g, ' '));
}

export function parseDailyTimePolicy(
  raw?: string,
  bridge?: ProviderBridge,
): { hour: number; minute: number; formatted: string } {
  const native = callClaims({ op: 'parse_daily_time', raw: raw ?? null }, bridge);
  if (native) {
    const r = native.result;
    if (
      !isPlainObject(r) ||
      !Number.isInteger(r.hour) ||
      !Number.isInteger(r.minute) ||
      typeof r.formatted !== 'string'
    ) {
      throw native.invalid();
    }
    return { hour: r.hour, minute: r.minute, formatted: r.formatted };
  }
  const m = /^(\d{1,2}):(\d{2})$/.exec(String(raw || '').trim());
  if (m) {
    const h = Number(m[1]);
    const min = Number(m[2]);
    if (h >= 0 && h <= 23 && min >= 0 && min <= 59) {
      return {
        hour: h,
        minute: min,
        formatted: `${String(h).padStart(2, '0')}:${String(min).padStart(2, '0')}`,
      };
    }
  }
  return { hour: 19, minute: 2, formatted: DEFAULT_DAILY_TIME };
}

export function weekendWindowPolicy(
  nowMs: number,
  utcOffsetHours = DEFAULT_UTC_OFFSET,
  bridge?: ProviderBridge,
): {
  active: boolean;
  startsAt: number;
  endsAt: number;
  nextStartsAt: number;
  utcOffsetHours: number;
} {
  const safeNow = Number.isFinite(nowMs) ? Math.trunc(nowMs) : 0;
  const native = callClaims(
    { op: 'weekend_window', now_ms: safeNow, utc_offset_hours: utcOffsetHours },
    bridge,
  );
  if (native) {
    const r = native.result;
    if (
      !isPlainObject(r) ||
      typeof r.active !== 'boolean' ||
      typeof r.startsAt !== 'number' ||
      typeof r.endsAt !== 'number' ||
      typeof r.nextStartsAt !== 'number' ||
      typeof r.utcOffsetHours !== 'number'
    ) {
      throw native.invalid();
    }
    return r as any;
  }
  const offsetMs = utcOffsetHours * 3_600_000;
  const shifted = new Date(safeNow + offsetMs);
  const daysSinceSat = (shifted.getUTCDay() - WEEKEND_START_DAY + 7) % 7;
  const startLocalMs = Date.UTC(
    shifted.getUTCFullYear(),
    shifted.getUTCMonth(),
    shifted.getUTCDate() - daysSinceSat,
    0,
    0,
    0,
    0,
  );
  const endLocalMs = startLocalMs + WEEKEND_LENGTH_MS;
  const active = shifted.getTime() >= startLocalMs && shifted.getTime() < endLocalMs;
  const nextLocalMs =
    startLocalMs > shifted.getTime() ? startLocalMs : startLocalMs + 7 * 86_400_000;
  return {
    active,
    startsAt: startLocalMs - offsetMs,
    endsAt: endLocalMs - offsetMs,
    nextStartsAt: nextLocalMs - offsetMs,
    utcOffsetHours,
  };
}

export function clampPollIntervalMsPolicy(rawSec: unknown, bridge?: ProviderBridge): number {
  const n = Number(rawSec);
  const safe = Number.isFinite(n) && n !== 0 ? n : null;
  const native = callClaims({ op: 'clamp_poll_interval_ms', raw_sec: safe }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || !Number.isInteger(native.result.ms)) {
      throw native.invalid();
    }
    return native.result.ms;
  }
  return Math.max(1, Math.min(30, Math.trunc(safe ?? 2))) * 1000;
}

export function validateCaptchaDataUrlPolicy(
  raw: string,
  label: string,
  bridge?: ProviderBridge,
): { ok: true; mime: string; decoded_len: number } | { ok: false; error: string } {
  const native = callClaims({ op: 'validate_captcha_data_url', raw, label }, bridge);
  if (native) {
    const r = native.result;
    if (!isPlainObject(r) || typeof r.ok !== 'boolean') throw native.invalid();
    if (!r.ok) {
      if (typeof r.error !== 'string') throw native.invalid();
      return { ok: false, error: r.error };
    }
    if (typeof r.mime !== 'string' || !Number.isInteger(r.decoded_len)) throw native.invalid();
    return { ok: true, mime: r.mime, decoded_len: r.decoded_len };
  }
  const value = raw.trim();
  const match = DATA_URL_RE.exec(value);
  if (!match) return { ok: false, error: `Invalid ${label} image data URL` };
  const subtype = match[1].toLowerCase() === 'jpg' ? 'jpeg' : match[1].toLowerCase();
  const b64 = match[2];
  const eq = b64.indexOf('=');
  const prefixLen = eq >= 0 ? eq : b64.length;
  const decoded_len = Math.floor((prefixLen * 3) / 4);
  if (!decoded_len || decoded_len > MAX_CAPTCHA_BYTES) {
    return { ok: false, error: `${label} image size out of bounds` };
  }
  return { ok: true, mime: `image/${subtype}`, decoded_len };
}

export function isStaleCardPolicy(
  updatedAt: number,
  now: number,
  bridge?: ProviderBridge,
): boolean {
  const native = callClaims({ op: 'is_stale_card', updated_at: updatedAt, now }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.stale !== 'boolean') {
      throw native.invalid();
    }
    return native.result.stale;
  }
  return now - updatedAt > STALE_CARD_MS;
}
