import { randomUUID } from 'node:crypto';
import { requireChromium } from '../../browser';
import { logEvent } from '../../logbook';
import { notify } from '../../notifications';
import { GatewayError } from '../../queue';
import { cancelSignup, qwenMailProvider, qwenTempMailLolReady, resolveQwenExit, startSignup, type SignupJob } from './generator';
import { persist, settings } from '../../state';
import type { Provider, QwenAutoGenConfig, QwenExitSource } from '../../types';
import { isMailReady, usableMailDomains, withMailScope } from '../zai/mail';

export type QwenAutoGenStatus = 'idle' | 'running' | 'paused' | 'stopping' | 'stopped' | 'completed' | 'failed';

export type QwenAutoGenEvent = {
  id: number;
  ts: number;
  level: 'info' | 'warn' | 'error';
  message: string;
};

export type QwenAutoGenSnapshot = {
  status: QwenAutoGenStatus;
  reason: string;
  runId: string;
  config: QwenAutoGenConfig;
  counts: {
    attempts: number;
    completedAttempts: number;
    succeeded: number;
    failed: number;
    consecutiveFailures: number;
  };
  active: number;
  events: QwenAutoGenEvent[];
  startedAt: number;
  finishedAt: number;
};

export const DEFAULT_QWEN_AUTOGEN_CONFIG: QwenAutoGenConfig = {
  mode: 'goal',
  target: 5,
  attemptLimit: 20,
  concurrency: 2,
  cooldownSeconds: 15,
  sources: ['psiphon', 'surfshark', 'routes', 'direct'],
  vpnMode: 'spread',
  vpnPick: '',
  pinnedProxy: '',
  mailProvider: undefined,
  domain: '',
  timeoutMinutes: 10,
  failureLimit: 5,
};

const VALID_SOURCES = new Set<QwenExitSource>(['psiphon', 'surfshark', 'routes', 'pool', 'warp', 'direct', 'pin']);
const ACTIVE_STATUSES = new Set<QwenAutoGenStatus>(['running', 'paused', 'stopping']);

export function validateQwenAutoGenConfig(
  raw: Partial<QwenAutoGenConfig> | undefined,
  base: QwenAutoGenConfig = DEFAULT_QWEN_AUTOGEN_CONFIG
): QwenAutoGenConfig {
  if (raw !== undefined && (!raw || typeof raw !== 'object' || Array.isArray(raw))) {
    throw new GatewayError('Config must be an object', 400);
  }
  const r: QwenAutoGenConfig = { ...base, ...raw, sources: [...(raw?.sources ?? base.sources)] };
  for (const key of Object.keys(r)) {
    if (!(key in DEFAULT_QWEN_AUTOGEN_CONFIG)) throw new GatewayError(`Unknown config field: ${key}`, 400);
  }
  const bounds = {
    target: [1, 1000],
    attemptLimit: [1, 10000],
    concurrency: [1, 5],
    cooldownSeconds: [0, 3600],
    timeoutMinutes: [1, 30],
    failureLimit: [1, 100],
  } as const;
  for (const [key, [lo, hi]] of Object.entries(bounds)) {
    const val = r[key as keyof typeof bounds];
    if (!Number.isInteger(val) || val < lo || val > hi) {
      throw new GatewayError(`${key} must be an integer between ${lo} and ${hi}`, 400);
    }
  }
  if (!['goal', 'attempts'].includes(r.mode)) throw new GatewayError('Invalid mode', 400);
  if (!['spread', 'single'].includes(r.vpnMode)) throw new GatewayError('Invalid vpnMode', 400);
  if (!Array.isArray(r.sources) || !r.sources.length || r.sources.length > 7 || new Set(r.sources).size !== r.sources.length || r.sources.some(s => !VALID_SOURCES.has(s))) {
    throw new GatewayError('Select at least one valid exit source', 400);
  }
  if (typeof r.vpnPick !== 'string' || r.vpnPick.length > 64) throw new GatewayError('Invalid vpnPick', 400);
  if (typeof r.pinnedProxy !== 'string' || r.pinnedProxy.length > 300) throw new GatewayError('Invalid pinnedProxy', 400);
  if (r.mailProvider !== undefined && r.mailProvider !== 'cloudflare' && r.mailProvider !== 'temptf' && r.mailProvider !== 'tempmail_lol') {
    throw new GatewayError('Invalid mailProvider', 400);
  }
  if (typeof r.domain !== 'string' || r.domain.length > 253) throw new GatewayError('Invalid domain', 400);
  if (r.mode === 'goal' && r.attemptLimit < r.target) throw new GatewayError('attemptLimit must be at least target in goal mode', 400);
  return r;
}

export type QwenAutoGenHooks = {
  preflight?: (cfg: QwenAutoGenConfig) => Promise<void>;
  launchAttempt?: (
    p: Provider,
    cfg: QwenAutoGenConfig,
    onDone: (job: SignupJob) => void
  ) => Promise<{ id: string; stop: () => void }>;
};

export class QwenAutoGenController {
  private readonly hooks: QwenAutoGenHooks;
  private status: QwenAutoGenStatus = 'idle';
  private reason = '';
  private runId = '';
  private runConfig: QwenAutoGenConfig = { ...DEFAULT_QWEN_AUTOGEN_CONFIG };
  private counts = { attempts: 0, completedAttempts: 0, succeeded: 0, failed: 0, consecutiveFailures: 0 };
  private active = new Map<string, { slotIndex: number; stop: () => void; cancelled: boolean }>();
  private readyAt: Record<number, number> = {};
  private events: QwenAutoGenEvent[] = [];
  private nextEventId = 1;
  private startedAt = 0;
  private finishedAt = 0;
  private provider?: Provider;
  private loopTimer?: ReturnType<typeof setTimeout>;
  private starting = false;

  constructor(hooks: QwenAutoGenHooks = {}) {
    this.hooks = hooks;
  }

  savedConfig(): QwenAutoGenConfig {
    const q = settings.qwenwork ??= { accounts: [], strategy: 'failover' };
    q.autogen = validateQwenAutoGenConfig(q.autogen, DEFAULT_QWEN_AUTOGEN_CONFIG);
    return { ...q.autogen, sources: [...q.autogen.sources] };
  }

  updateConfig(patch: Partial<QwenAutoGenConfig>): QwenAutoGenConfig {
    const next = validateQwenAutoGenConfig(patch, this.savedConfig());
    settings.qwenwork!.autogen = next;
    persist();
    return { ...next, sources: [...next.sources] };
  }

  snapshot(): QwenAutoGenSnapshot {
    const config = ACTIVE_STATUSES.has(this.status) ? { ...this.runConfig, sources: [...this.runConfig.sources] } : this.savedConfig();
    return {
      status: this.status,
      reason: this.reason,
      runId: this.runId,
      config,
      counts: { ...this.counts },
      active: this.active.size,
      events: [...this.events],
      startedAt: this.startedAt,
      finishedAt: this.finishedAt,
    };
  }

  private pushEvent(message: string, level: 'info' | 'warn' | 'error' = 'info'): void {
    this.events.push({ id: this.nextEventId++, ts: Date.now(), level, message });
    if (this.events.length > 80) this.events.splice(0, this.events.length - 80);
  }

  private targetReached(): boolean {
    return this.runConfig.mode === 'goal' && this.counts.succeeded >= this.runConfig.target;
  }

  private budgetRemaining(): boolean {
    return this.counts.attempts < this.runConfig.attemptLimit;
  }

  private scheduleLoop(ms = 25): void {
    if (this.loopTimer) clearTimeout(this.loopTimer);
    this.loopTimer = setTimeout(() => void this.tick(), ms);
    this.loopTimer.unref?.();
  }

  async start(p: Provider, override?: Partial<QwenAutoGenConfig>): Promise<QwenAutoGenSnapshot> {
    if (this.starting || ACTIVE_STATUSES.has(this.status)) {
      throw new GatewayError('QwenWork Auto Generate is already active. Stop or pause it first.', 409);
    }
    this.starting = true;
    try {
      const cfg = override ? this.updateConfig(override) : this.savedConfig();
      if (cfg.sources.includes('pin') && !/^https?:\/\/|^socks[45][ah]?:\/\//.test(cfg.pinnedProxy.trim())) {
        throw new GatewayError('Pinned proxy must be an http(s) or socks URL.', 400);
      }
      if (this.hooks.preflight) {
        await this.hooks.preflight(cfg);
      } else {
        requireChromium();
        const mailSource = cfg.mailProvider || qwenMailProvider();
        if (mailSource === 'cloudflare' && !withMailScope('qwenwork', () => isMailReady() && usableMailDomains().length > 0)) {
          throw new GatewayError('Configure and verify your Cloudflare mail inbox (QwenWork → Email setup) before starting QwenWork Auto Generate.', 409);
        }
        if (mailSource === 'tempmail_lol' && !qwenTempMailLolReady()) {
          throw new GatewayError('Save your TempMail.lol API key (QwenWork → Email setup) before starting QwenWork Auto Generate.', 409);
        }
        const exit = await resolveQwenExit(cfg.sources, { pinnedProxy: cfg.pinnedProxy, vpnMode: cfg.vpnMode, vpnPick: cfg.vpnPick, checkOnly: true });
        if (!exit) throw new GatewayError('None of the chosen PolyGate exits are ready right now.', 409);
      }

      this.provider = p;
      this.runId = randomUUID().slice(0, 8);
      this.runConfig = cfg;
      this.status = 'running';
      this.reason = '';
      this.counts = { attempts: 0, completedAttempts: 0, succeeded: 0, failed: 0, consecutiveFailures: 0 };
      this.active.clear();
      this.readyAt = {};
      this.events = [];
      this.startedAt = Date.now();
      this.finishedAt = 0;
      this.pushEvent(`Auto Generate started (${cfg.mode === 'goal' ? `target ${cfg.target}` : `${cfg.attemptLimit} attempts`}, ${cfg.concurrency} parallel).`);
      logEvent('info', 'qwenwork-signup', `QwenWork Auto Generate started (${this.runId})`);
      this.scheduleLoop(10);
      return this.snapshot();
    } finally {
      this.starting = false;
    }
  }

  pause(): QwenAutoGenSnapshot {
    if (this.status !== 'running') return this.snapshot();
    this.status = 'paused';
    this.reason = 'user_paused';
    this.pushEvent('Auto Generate paused.', 'warn');
    if (this.loopTimer) { clearTimeout(this.loopTimer); this.loopTimer = undefined; }
    return this.snapshot();
  }

  resume(): QwenAutoGenSnapshot {
    if (this.status !== 'paused') return this.snapshot();
    this.status = 'running';
    this.reason = '';
    this.counts.consecutiveFailures = 0;
    this.pushEvent('Auto Generate resumed.');
    this.scheduleLoop(10);
    return this.snapshot();
  }

  stop(): QwenAutoGenSnapshot {
    if (this.loopTimer) { clearTimeout(this.loopTimer); this.loopTimer = undefined; }
    if (!ACTIVE_STATUSES.has(this.status)) return this.snapshot();
    this.status = this.active.size ? 'stopping' : 'stopped';
    this.reason = 'user_stopped';
    if (!this.active.size) this.finishedAt = Date.now();
    this.pushEvent('Auto Generate stopped.', 'warn');
    for (const slot of this.active.values()) {
      slot.cancelled = true;
      slot.stop();
    }
    return this.snapshot();
  }

  resetForTests(): void {
    if (this.loopTimer) { clearTimeout(this.loopTimer); this.loopTimer = undefined; }
    this.active.clear();
    this.readyAt = {};
    this.status = 'idle';
    this.reason = '';
    this.runId = '';
    this.events = [];
    this.counts = { attempts: 0, completedAttempts: 0, succeeded: 0, failed: 0, consecutiveFailures: 0 };
    this.startedAt = 0;
    this.finishedAt = 0;
  }

  private async tick(): Promise<void> {
    if (this.status !== 'running' || !this.provider) return;
    if (this.targetReached()) {
      if (!this.active.size) {
        this.status = 'completed';
        this.reason = 'goal_reached';
        this.finishedAt = Date.now();
        this.pushEvent(`Auto Generate completed (${this.counts.succeeded} accounts added).`);
        notify('QwenWork Auto Generate complete', `${this.counts.succeeded} accounts added.`, 'success');
      }
      return;
    }

    const now = Date.now();
    let soonestDelay = 5_000;
    for (let slotIndex = 0; slotIndex < this.runConfig.concurrency; slotIndex++) {
      if (this.status !== 'running' || this.targetReached()) break;
      if (this.runConfig.mode === 'goal' && this.counts.succeeded + this.active.size >= this.runConfig.target) break;
      if ([...this.active.values()].some(s => s.slotIndex === slotIndex)) continue;
      if (!this.budgetRemaining()) {
        if (!this.active.size) {
          this.status = 'completed';
          this.reason = 'attempts_exhausted';
          this.finishedAt = Date.now();
          this.pushEvent(`Attempt limit reached (${this.counts.succeeded} added / ${this.counts.failed} failed).`, 'warn');
          return;
        }
        continue;
      }
      const ready = this.readyAt[slotIndex] || 0;
      if (ready > now) {
        soonestDelay = Math.min(soonestDelay, ready - now);
        continue;
      }
      this.counts.attempts++;
      await this.launchSlot(slotIndex);
    }

    if (this.status === 'running') {
      const openReady = Array.from({ length: this.runConfig.concurrency }, (_, i) => i)
        .some(i => ![...this.active.values()].some(s => s.slotIndex === i) && (this.readyAt[i] || 0) <= Date.now());
      const goalAtCapacity = this.runConfig.mode === 'goal' && this.counts.succeeded + this.active.size >= this.runConfig.target;
      this.scheduleLoop(openReady && this.budgetRemaining() && !this.targetReached() && !goalAtCapacity ? 25 : Math.max(250, soonestDelay));
    }
  }

  private async launchSlot(slotIndex: number): Promise<void> {
    if (!this.provider) return;
    const key = `${this.runId}-slot-${this.counts.attempts}`;
    const slot = { slotIndex, stop: () => {}, cancelled: false };
    this.active.set(key, slot);
    const onDone = (doneJob: SignupJob) => this.finishSlot(key, doneJob.state === 'complete', doneJob.state === 'cancelled', doneJob.message);
    try {
      if (this.hooks.launchAttempt) {
        const res = await this.hooks.launchAttempt(this.provider, this.runConfig, onDone);
        slot.stop = res.stop;
      } else {
        const started = await startSignup(this.provider, {
          kind: 'autogen',
          autoCredentials: true,
          allowConcurrent: true,
          sources: this.runConfig.sources,
          vpnMode: this.runConfig.vpnMode,
          vpnPick: this.runConfig.vpnPick,
          proxy: this.runConfig.pinnedProxy,
          mailProvider: this.runConfig.mailProvider,
          domain: this.runConfig.domain,
          timeoutMinutes: this.runConfig.timeoutMinutes,
          headless: false,
          onDone,
        });
        slot.stop = () => { cancelSignup(started.job.id); };
      }
      if (slot.cancelled || this.status === 'stopping' || this.status === 'failed') {
        slot.cancelled = true;
        slot.stop();
      }
    } catch (e: any) {
      this.finishSlot(key, false, slot.cancelled, e?.message || 'Failed to launch worker');
    }
  }

  private finishSlot(key: string, ok: boolean, cancelled: boolean, message: string): void {
    const slot = this.active.get(key);
    if (!slot) return;
    this.active.delete(key);
    this.counts.completedAttempts++;
    this.readyAt[slot.slotIndex] = cancelled ? 0 : Date.now() + this.runConfig.cooldownSeconds * 1000;

    if (ok) {
      this.counts.succeeded++;
      this.counts.consecutiveFailures = 0;
      this.pushEvent(`Attempt succeeded (${this.counts.succeeded} added): ${message}`);
    } else if (!cancelled) {
      this.counts.failed++;
      this.counts.consecutiveFailures++;
      this.pushEvent(`Attempt failed (${this.counts.consecutiveFailures}/${this.runConfig.failureLimit}): ${message}`, 'warn');
    }

    if (this.status === 'stopping' && !this.active.size) {
      this.status = 'stopped';
      this.finishedAt = Date.now();
    } else if (!cancelled && this.counts.consecutiveFailures >= this.runConfig.failureLimit && this.status === 'running') {
      this.status = 'failed';
      this.reason = 'failure_limit';
      this.finishedAt = Date.now();
      this.pushEvent('Consecutive failure limit reached; stopped Auto Generate.', 'error');
      for (const other of this.active.values()) {
        other.cancelled = true;
        other.stop();
      }
    } else if (this.status === 'running' && (this.targetReached() || !this.budgetRemaining()) && !this.active.size) {
      this.status = 'completed';
      this.reason = this.targetReached() ? 'goal_reached' : 'attempts_exhausted';
      this.finishedAt = Date.now();
      this.pushEvent(`Auto Generate finished (${this.counts.succeeded} added / ${this.counts.failed} failed).`);
    }

    if (this.status === 'running') this.scheduleLoop(25);
  }
}

export const qwenAutoGen = new QwenAutoGenController();
