import { transform, type ProviderBridge } from './providers/native-transform';

const SHARED_KINDS = new Set(['free', 'kilo', 'zai', 'freebuff']);

function isPlainObject(v: unknown): v is Record<string, any> {
  return !!v && typeof v === 'object' && !Array.isArray(v);
}

function callChecks(request: object, bridge?: ProviderBridge) {
  if (!bridge) return null;
  const invalid = () => Error('Invalid native model checks policy result.');
  return { result: transform(request, bridge, invalid), invalid };
}

export function isSharedProviderPolicy(kind: string, bridge?: ProviderBridge): boolean {
  const native = callChecks({ op: 'is_shared', kind }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.shared !== 'boolean') {
      throw native.invalid();
    }
    return native.result.shared;
  }
  return SHARED_KINDS.has(kind);
}

export function autoCheckMinutesPolicy(
  input: {
    ownMinutes?: number;
    autoProbe: boolean;
    kind: string;
    refreshMinutes: number;
  },
  bridge?: ProviderBridge,
): number {
  const native = callChecks(
    {
      op: 'auto_check_minutes',
      own_minutes: input.ownMinutes ?? null,
      auto_probe: input.autoProbe,
      kind: input.kind,
      refresh_minutes: input.refreshMinutes,
    },
    bridge,
  );
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.minutes !== 'number') {
      throw native.invalid();
    }
    return native.result.minutes;
  }
  return input.ownMinutes ?? (input.autoProbe && input.kind !== 'kilo' ? input.refreshMinutes : 0);
}

export function pickNextAutoCheckPolicy(
  input: {
    minutes: number;
    now: number;
    candidates: { id: string; cooldown_until: number; checked_at: number; attempted_at: number }[];
  },
  bridge?: ProviderBridge,
): string | undefined {
  const native = callChecks({ op: 'pick_next_auto_check', ...input }, bridge);
  if (native) {
    if (!isPlainObject(native.result)) throw native.invalid();
    if (native.result.id === null) return undefined;
    if (typeof native.result.id !== 'string') throw native.invalid();
    return native.result.id;
  }
  if (!Number.isFinite(input.minutes) || !input.minutes) return undefined;
  const due = input.now - input.minutes * 60000;
  return input.candidates
    .filter(c => c.cooldown_until <= input.now && Math.max(c.checked_at, c.attempted_at) < due)
    .sort((a, b) => a.checked_at - b.checked_at)[0]?.id;
}

export function formatCheckRunNotePolicy(
  input: { halted: string; stopped: boolean; done: number; total: number; limited: number },
  bridge?: ProviderBridge,
): string | undefined {
  const native = callChecks({ op: 'format_run_note', ...input }, bridge);
  if (native) {
    if (!isPlainObject(native.result)) throw native.invalid();
    if (native.result.note === null) return undefined;
    if (typeof native.result.note !== 'string') throw native.invalid();
    return native.result.note;
  }
  const own = input.limited
    ? `${input.limited === 1 ? '1 model has' : `${input.limited} models have`} no allowance of ${input.limited === 1 ? 'its' : 'their'} own left for now; the other models were still checked.`
    : '';
  return (
    [input.halted || (input.stopped ? `Stopped after ${input.done} of ${input.total}.` : ''), own]
      .filter(Boolean)
      .join(' ') || undefined
  );
}
