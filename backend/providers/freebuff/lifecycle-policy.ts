import { transform, type ProviderBridge } from '../native-transform';

export type SessionGateCode =
  | 'session_expired'
  | 'waiting_room_required'
  | 'session_superseded'
  | null;

export type AdmissionDecision = {
  outcome: 'active' | 'error' | 'takeover' | 'conflict' | 'queued' | 'inactive';
  httpStatus: number | null;
};

export type AttemptFailureDecision = {
  gate: SessionGateCode;
  releaseSession: boolean;
  clearActive: boolean;
  cooldownSeconds: number | null;
  retry: boolean;
};

export type RouteCheckChatState = 'refused' | 'busy' | 'unknown';

const GATES = new Set<Exclude<SessionGateCode, null>>([
  'session_expired',
  'waiting_room_required',
  'session_superseded',
]);
const OUTCOMES = new Set<AdmissionDecision['outcome']>([
  'active',
  'error',
  'takeover',
  'conflict',
  'queued',
  'inactive',
]);
const ROUTE_STATES = new Set<RouteCheckChatState>(['refused', 'busy', 'unknown']);

function isPlainObject(v: unknown): v is Record<string, any> {
  return !!v && typeof v === 'object' && !Array.isArray(v);
}

function isValidGate(v: unknown): v is SessionGateCode {
  return v === null || (typeof v === 'string' && GATES.has(v as any));
}

function localGate(statusCode?: number, errorCode?: string | null): SessionGateCode {
  if (errorCode === 'session_expired' && (statusCode === undefined || statusCode === 410)) {
    return 'session_expired';
  }
  if (errorCode === 'waiting_room_required' && (statusCode === undefined || statusCode === 428)) {
    return 'waiting_room_required';
  }
  if (errorCode === 'session_superseded' && (statusCode === undefined || statusCode === 409)) {
    return 'session_superseded';
  }
  return null;
}

function callLifecycle(command: object, bridge?: ProviderBridge) {
  if (!bridge) return null;
  const invalid = () => Error('Invalid native Freebuff lifecycle policy result.');
  return { result: transform({ op: 'lifecycle', command }, bridge, invalid), invalid };
}

export function classifySessionGatePolicy(
  statusCode?: number,
  errorCode?: string | null,
  bridge?: ProviderBridge,
): SessionGateCode {
  const native = callLifecycle(
    {
      action: 'gate',
      statusCode: typeof statusCode === 'number' && Number.isInteger(statusCode) ? statusCode : null,
      errorCode: typeof errorCode === 'string' ? errorCode : null,
    },
    bridge,
  );
  if (native) {
    if (!isPlainObject(native.result) || !isValidGate(native.result.gate)) throw native.invalid();
    return native.result.gate;
  }
  return localGate(statusCode, errorCode);
}

export function decideAdmissionOutcome(
  input: {
    status: string;
    hasInstanceId: boolean;
    hasCurrentInstanceId: boolean;
    hadTakeover: boolean;
  },
  bridge?: ProviderBridge,
): AdmissionDecision {
  const native = callLifecycle({ action: 'admission', ...input }, bridge);
  if (native) {
    const r = native.result;
    if (
      !isPlainObject(r) ||
      !OUTCOMES.has(r.outcome) ||
      (r.httpStatus !== null && (typeof r.httpStatus !== 'number' || !Number.isInteger(r.httpStatus)))
    ) {
      throw native.invalid();
    }
    return { outcome: r.outcome, httpStatus: r.httpStatus };
  }
  switch (input.status) {
    case 'active':
      return input.hasInstanceId
        ? { outcome: 'active', httpStatus: null }
        : { outcome: 'inactive', httpStatus: 503 };
    case 'disabled':
    case 'country_blocked':
    case 'banned':
      return { outcome: 'error', httpStatus: 403 };
    case 'model_locked':
    case 'model_unavailable':
      return { outcome: 'error', httpStatus: 409 };
    case 'premium_slot_taken':
    case 'purchase_claim_released':
    case 'purchase_in_use':
    case 'purchase_capacity':
      if (
        input.hasCurrentInstanceId &&
        !input.hadTakeover &&
        input.status !== 'purchase_claim_released'
      ) {
        return { outcome: 'takeover', httpStatus: null };
      }
      return { outcome: 'conflict', httpStatus: 409 };
    case 'rate_limited':
    case 'spend_limited':
    case 'ip_capped':
      return { outcome: 'error', httpStatus: 429 };
    case 'queued':
      return { outcome: 'queued', httpStatus: 429 };
    default:
      return { outcome: 'inactive', httpStatus: 503 };
  }
}

export function decideAttemptFailure(
  input: {
    statusCode?: number;
    errorCode?: string | null;
    hadActiveSession: boolean;
    hasMore: boolean;
    aborted: boolean;
  },
  bridge?: ProviderBridge,
): AttemptFailureDecision {
  const statusCode =
    typeof input.statusCode === 'number' && Number.isInteger(input.statusCode)
      ? input.statusCode
      : null;
  const errorCode = typeof input.errorCode === 'string' ? input.errorCode : null;
  const native = callLifecycle(
    {
      action: 'attempt_failure',
      statusCode,
      errorCode,
      hadActiveSession: input.hadActiveSession,
      hasMore: input.hasMore,
      aborted: input.aborted,
    },
    bridge,
  );
  if (native) {
    const r = native.result;
    if (
      !isPlainObject(r) ||
      !isValidGate(r.gate) ||
      typeof r.releaseSession !== 'boolean' ||
      typeof r.clearActive !== 'boolean' ||
      (r.cooldownSeconds !== null && (typeof r.cooldownSeconds !== 'number' || !Number.isInteger(r.cooldownSeconds) || r.cooldownSeconds < 0)) ||
      typeof r.retry !== 'boolean'
    ) {
      throw native.invalid();
    }
    return r as AttemptFailureDecision;
  }
  const gate = localGate(statusCode ?? undefined, errorCode);
  const releaseSession =
    statusCode === 403 && errorCode === 'free_mode_cli_required' && !input.hadActiveSession;
  const clearActive = !releaseSession && gate !== null;
  const cooldownSeconds =
    statusCode === 401 || statusCode === 403 || statusCode === 429 ? 120 : null;
  const retryable =
    statusCode === null ||
    statusCode === 401 ||
    statusCode === 403 ||
    statusCode === 429 ||
    statusCode >= 500;
  return {
    gate,
    releaseSession,
    clearActive,
    cooldownSeconds,
    retry: retryable && !input.aborted && input.hasMore,
  };
}

export function classifyRouteCheckStatus(
  statusCode?: number,
  bridge?: ProviderBridge,
): RouteCheckChatState {
  const code =
    typeof statusCode === 'number' && Number.isInteger(statusCode) ? statusCode : null;
  const native = callLifecycle({ action: 'route_check', statusCode: code }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || !ROUTE_STATES.has(native.result.chat)) {
      throw native.invalid();
    }
    return native.result.chat;
  }
  if (code === 401 || code === 403) return 'refused';
  if (code === 429) return 'busy';
  return 'unknown';
}
