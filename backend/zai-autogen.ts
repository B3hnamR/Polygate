import { existsSync, mkdirSync, readFileSync, renameSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { logEvent } from './logbook';
import { notify } from './notifications';
import { GatewayError } from './queue';
import { persist, redactError, stateDir } from './state';
import type { ZaiAutoGenConfig } from './types';
import { runDoctor } from './zai-doctor';
import { generatorState, spawnGeneratorWorker, stopGeneratorWorker, type GeneratorIpSource } from './zai-generator';
import { isMailReady, usableMailDomains } from './zai-mail';

export type AutoGenStatus =
  | 'idle'
  | 'preparing'
  | 'running'
  | 'paused'
  | 'stopping'
  | 'stopped'
  | 'completed'
  | 'failed'
  | 'interrupted';

export type AutoGenEvent = {
  id: number;
  ts: number;
  level: 'info' | 'warn' | 'error';
  message: string;
  worker?: string;
};

export type AutoGenAttemptOutcome = {
  attemptId: string;
  qualified?: boolean;
  accountId?: string;
  category?: string;
};

export type AutoGenSnapshot = {
  status: AutoGenStatus;
  reason: string;
  runId: string;
  config: ZaiAutoGenConfig;
  counts: {
    attempts: number;
    completedAttempts: number;
    qualified: number;
    failed: number;
    duplicates: number;
    noPlan: number;
    consecutiveFailures: number;
    interruptedAttempts: number;
  };
  categories: Record<string, number>;
  active: number;
  events: AutoGenEvent[];
  startedAt: number;
  finishedAt: number;
};

export const DEFAULT_AUTOGEN_CONFIG: ZaiAutoGenConfig = {
  mode: 'goal',
  target: 5,
  attemptLimit: 10,
  concurrency: 2,
  cooldownSeconds: 8,
  ipSource: 'pool',
  ipSources: ['pool', 'direct'],
  ipMode: 'spread',
  ipPick: '',
  captcha: 'auto',
  timeoutSeconds: 240,
  failureLimit: 6,
  browserDisplay: 'background',
};

const ACTIVE_STATUSES = new Set<AutoGenStatus>(['preparing', 'running', 'stopping']);

const bound = (v: unknown, lo: number, hi: number, fallback: number) => {
  const n = Math.trunc(Number(v));
  return Number.isFinite(n) ? Math.max(lo, Math.min(hi, n)) : fallback;
};

export function validateAutoGenConfig(raw: Partial<ZaiAutoGenConfig> | undefined, base = DEFAULT_AUTOGEN_CONFIG): ZaiAutoGenConfig {
  const r = raw || {};
  const mode = r.mode === 'attempts' ? 'attempts' : r.mode === 'goal' ? 'goal' : base.mode;
  const ipSources: GeneratorIpSource[] = Array.isArray(r.ipSources) && r.ipSources.length
    ? (r.ipSources.filter(x => ['pool', 'direct', 'pin', 'psiphon', 'surfshark'].includes(x)) as GeneratorIpSource[])
    : base.ipSources;
  const ipSource: GeneratorIpSource = ipSources.includes(r.ipSource as GeneratorIpSource)
    ? (r.ipSource as GeneratorIpSource)
    : ipSources[0] || 'pool';

  return {
    mode,
    target: bound(r.target, 1, 500, base.target),
    attemptLimit: bound(r.attemptLimit, 1, 2000, base.attemptLimit),
    concurrency: bound(r.concurrency, 1, 8, base.concurrency),
    cooldownSeconds: bound(r.cooldownSeconds, 0, 300, base.cooldownSeconds),
    ipSource,
    ipSources: ipSources.length ? ipSources : ['pool', 'direct'],
    ipMode: r.ipMode === 'single' ? 'single' : r.ipMode === 'spread' ? 'spread' : base.ipMode,
    ipPick: typeof r.ipPick === 'string' ? r.ipPick.trim().slice(0, 64) : base.ipPick,
    captcha: ['auto', 'ai', 'classic', 'mint'].includes(String(r.captcha)) ? (r.captcha as any) : base.captcha,
    timeoutSeconds: bound(r.timeoutSeconds, 30, 900, base.timeoutSeconds),
    failureLimit: bound(r.failureLimit, 1, 100, base.failureLimit),
    browserDisplay: r.browserDisplay === 'desktop' ? 'desktop' : r.browserDisplay === 'background' ? 'background' : base.browserDisplay,
  };
}

export type AutoGenHooks = {
  preflight?: () => Promise<{ ok: boolean; error?: string }>;
  launchAttempt?: (attemptId: string, config: ZaiAutoGenConfig) => Promise<{
    stop: () => void;
    done: Promise<AutoGenAttemptOutcome>;
  }>;
};

export class AutoGenerateController {
  private readonly journalPath: string;
  private readonly hooks: AutoGenHooks;
  private status: AutoGenStatus = 'idle';
  private reason = '';
  private runId = '';
  private runConfig: ZaiAutoGenConfig = { ...DEFAULT_AUTOGEN_CONFIG };
  private counts = {
    attempts: 0,
    completedAttempts: 0,
    qualified: 0,
    failed: 0,
    duplicates: 0,
    noPlan: 0,
    consecutiveFailures: 0,
    interruptedAttempts: 0,
  };
  private categories: Record<string, number> = {};
  private accountIds = new Set<string>();
  private active = new Map<string, { slotIndex: number; stop: () => void; cancelled: boolean; timedOut: boolean }>();
  private readyAt: number[] = [];
  private events: AutoGenEvent[] = [];
  private eventSeq = 0;
  private startedAt = 0;
  private finishedAt = 0;
  private loopTimer: ReturnType<typeof setTimeout> | undefined;
  private loopDueAt = 0;

  constructor(opts: { journalPath?: string; hooks?: AutoGenHooks } = {}) {
    this.journalPath = opts.journalPath || join(stateDir, 'zai-autogen.json');
    this.hooks = opts.hooks || {};
    this.loadJournal();
  }

  savedConfig(): ZaiAutoGenConfig {
    const gen = generatorState();
    gen.autoGenerate = validateAutoGenConfig(gen.autoGenerate, DEFAULT_AUTOGEN_CONFIG);
    return { ...gen.autoGenerate, ipSources: [...gen.autoGenerate.ipSources] };
  }

  saveConfig(patch: Partial<ZaiAutoGenConfig>): ZaiAutoGenConfig {
    const gen = generatorState();
    gen.autoGenerate = validateAutoGenConfig(patch, this.savedConfig());
    persist();
    return this.savedConfig();
  }

  snapshot(): AutoGenSnapshot {
    return {
      status: this.status,
      reason: this.reason,
      runId: this.runId,
      config: { ...this.runConfig, ipSources: [...this.runConfig.ipSources] },
      counts: { ...this.counts },
      categories: { ...this.categories },
      active: this.active.size,
      events: this.events.slice(-60),
      startedAt: this.startedAt,
      finishedAt: this.finishedAt,
    };
  }

  private pushEvent(message: string, level: AutoGenEvent['level'] = 'info', worker?: string): void {
    this.eventSeq++;
    this.events.push({ id: this.eventSeq, ts: Date.now(), level, message, ...(worker ? { worker } : {}) });
    if (this.events.length > 200) this.events.shift();
  }

  private saveJournal(): void {
    try {
      mkdirSync(dirname(this.journalPath), { recursive: true });
      const tmp = `${this.journalPath}.${Date.now()}.tmp`;
      writeFileSync(
        tmp,
        JSON.stringify({
          status: this.status,
          reason: this.reason,
          runId: this.runId,
          config: this.runConfig,
          counts: this.counts,
          categories: this.categories,
          accountIds: [...this.accountIds],
          startedAt: this.startedAt,
          finishedAt: this.finishedAt,
        }),
        'utf8'
      );
      renameSync(tmp, this.journalPath);
    } catch {
      // Journal persistence is best-effort.
    }
  }

  private loadJournal(): void {
    if (!existsSync(this.journalPath)) return;
    try {
      const data = JSON.parse(readFileSync(this.journalPath, 'utf8'));
      this.runId = String(data.runId || '');
      this.runConfig = validateAutoGenConfig(data.config, DEFAULT_AUTOGEN_CONFIG);
      if (data.counts && typeof data.counts === 'object') {
        this.counts = { ...this.counts, ...data.counts };
      }
      if (data.categories && typeof data.categories === 'object') this.categories = data.categories;
      if (Array.isArray(data.accountIds)) this.accountIds = new Set(data.accountIds.map(String));
      this.startedAt = Number(data.startedAt) || 0;
      this.finishedAt = Number(data.finishedAt) || 0;
      const st = String(data.status || 'idle') as AutoGenStatus;
      if (ACTIVE_STATUSES.has(st)) {
        this.status = 'interrupted';
        this.reason = 'gateway_restart';
        this.pushEvent('Previous Auto Generate session was interrupted by restart; click Resume to continue.', 'warn');
      } else {
        this.status = st;
        this.reason = String(data.reason || '');
      }
    } catch {
      this.status = 'idle';
    }
  }

  private async runPreflight(): Promise<{ ok: boolean; error?: string }> {
    if (this.hooks.preflight) return await this.hooks.preflight();
    if (!isMailReady()) {
      return { ok: false, error: 'Finish Email setup (deploy Mail Worker and route at least one domain) before starting.' };
    }
    if (!usableMailDomains().length) {
      return { ok: false, error: 'Every configured email domain is currently marked blocked. Add another domain or clear blocked domains.' };
    }
    const doctor = await runDoctor(true);
    if (!doctor.ok) {
      const missing = doctor.checks.filter(c => !c.ok && !c.optional).map(c => c.label).join(', ');
      return { ok: false, error: `Doctor checks failed (${missing}). Run Doctor -> Prepare Python environment first.` };
    }
    return { ok: true };
  }

  async start(override?: Partial<ZaiAutoGenConfig>): Promise<AutoGenSnapshot> {
    if (ACTIVE_STATUSES.has(this.status)) {
      throw new GatewayError('Auto Generate is already running.', 409);
    }
    const cfg = override ? this.saveConfig(override) : this.savedConfig();
    this.status = 'preparing';
    this.reason = 'preflight';
    this.runId = Date.now().toString(36);
    this.runConfig = cfg;
    this.counts = {
      attempts: 0,
      completedAttempts: 0,
      qualified: 0,
      failed: 0,
      duplicates: 0,
      noPlan: 0,
      consecutiveFailures: 0,
      interruptedAttempts: 0,
    };
    this.categories = {};
    this.accountIds.clear();
    this.readyAt = Array(cfg.concurrency).fill(0);
    this.startedAt = Date.now();
    this.finishedAt = 0;
    this.events = [];
    this.pushEvent(`Preparing Auto Generate (${cfg.mode === 'goal' ? `goal ${cfg.target}` : `${cfg.attemptLimit} attempts`}, concurrency ${cfg.concurrency}).`);

    const check = await this.runPreflight();
    if (!check.ok) {
      this.status = 'failed';
      this.reason = check.error || 'Preflight failed';
      this.finishedAt = Date.now();
      this.pushEvent(this.reason, 'error');
      this.saveJournal();
      throw new GatewayError(this.reason, 400);
    }

    this.status = 'running';
    this.reason = '';
    this.pushEvent('Auto Generate started.', 'info');
    this.saveJournal();
    logEvent('info', 'zai-autogen', `Auto Generate started (${this.runId})`);
    this.scheduleLoop(0);
    return this.snapshot();
  }

  pause(reason = 'user_paused'): AutoGenSnapshot {
    if (this.status !== 'running' && this.status !== 'preparing') return this.snapshot();
    this.status = 'paused';
    this.reason = reason;
    this.pushEvent('Auto Generate paused; active workers will finish their current signup.', 'warn');
    this.saveJournal();
    return this.snapshot();
  }

  async resume(): Promise<AutoGenSnapshot> {
    if (this.status !== 'paused' && this.status !== 'interrupted') {
      throw new GatewayError('Only paused or interrupted runs can resume.', 400);
    }
    this.status = 'preparing';
    this.reason = 'preflight';
    const check = await this.runPreflight();
    if (!check.ok) {
      this.status = 'paused';
      this.reason = check.error || 'Preflight failed';
      this.pushEvent(this.reason, 'error');
      this.saveJournal();
      throw new GatewayError(this.reason, 400);
    }
    this.status = 'running';
    this.reason = '';
    this.counts.consecutiveFailures = 0;
    if (this.readyAt.length !== this.runConfig.concurrency) {
      this.readyAt = Array(this.runConfig.concurrency).fill(0);
    }
    this.pushEvent('Auto Generate resumed.', 'info');
    this.saveJournal();
    this.scheduleLoop(0);
    return this.snapshot();
  }

  stop(): AutoGenSnapshot {
    if (this.loopTimer) {
      clearTimeout(this.loopTimer);
      this.loopTimer = undefined;
    }
    if (!ACTIVE_STATUSES.has(this.status) && this.active.size === 0 && this.status !== 'interrupted') {
      return this.snapshot();
    }
    this.status = this.active.size > 0 ? 'stopping' : 'stopped';
    this.reason = 'user_stopped';
    if (this.active.size === 0) this.finishedAt = Date.now();
    this.pushEvent('Stop requested; terminating active workers.', 'warn');
    for (const slot of this.active.values()) {
      slot.cancelled = true;
      try {
        slot.stop();
      } catch {}
    }
    this.saveJournal();
    return this.snapshot();
  }

  reset(): AutoGenSnapshot {
    if (ACTIVE_STATUSES.has(this.status) || this.active.size > 0) {
      throw new GatewayError('Stop Auto Generate before resetting progress.', 409);
    }
    this.status = 'idle';
    this.reason = '';
    this.runId = '';
    this.counts = {
      attempts: 0,
      completedAttempts: 0,
      qualified: 0,
      failed: 0,
      duplicates: 0,
      noPlan: 0,
      consecutiveFailures: 0,
      interruptedAttempts: 0,
    };
    this.categories = {};
    this.accountIds.clear();
    this.events = [];
    this.startedAt = 0;
    this.finishedAt = 0;
    this.saveJournal();
    return this.snapshot();
  }

  private targetReached(): boolean {
    return this.runConfig.mode === 'goal'
      ? this.counts.qualified >= this.runConfig.target
      : this.counts.completedAttempts >= this.runConfig.attemptLimit;
  }

  private budgetRemaining(): boolean {
    // Both modes are bounded by attemptLimit: in goal mode it is the mandatory
    // safety budget, in attempts mode it is the target itself.
    return this.counts.attempts < this.runConfig.attemptLimit;
  }

  private scheduleLoop(delayMs: number): void {
    const due = Date.now() + Math.max(0, delayMs);
    if (this.loopTimer && this.loopDueAt > 0 && this.loopDueAt <= due) return;
    if (this.loopTimer) clearTimeout(this.loopTimer);
    this.loopDueAt = due;
    this.loopTimer = setTimeout(() => {
      this.loopTimer = undefined;
      this.loopDueAt = 0;
      void this.tick();
    }, Math.max(0, delayMs));
    this.loopTimer.unref?.();
  }

  private async tick(): Promise<void> {
    if (this.status !== 'running') {
      if (this.status === 'stopping' && this.active.size === 0) {
        this.status = 'stopped';
        this.finishedAt = Date.now();
        this.saveJournal();
      }
      return;
    }

    if (this.targetReached()) {
      if (this.active.size === 0) {
        this.status = 'completed';
        this.reason = this.runConfig.mode === 'goal' ? 'goal_reached' : 'attempts_completed';
        this.finishedAt = Date.now();
        this.pushEvent(`Auto Generate completed: ${this.counts.qualified} qualified account(s).`, 'info');
        notify('Auto Generate completed', `Generated ${this.counts.qualified} Z.ai account(s).`, 'success');
        this.saveJournal();
      }
      return;
    }

    const now = Date.now();
    let soonestDelay = 5_000;

    for (let slotIndex = 0; slotIndex < this.runConfig.concurrency; slotIndex++) {
      if (this.status !== 'running' || this.targetReached()) break;
      const inUse = [...this.active.values()].some(s => s.slotIndex === slotIndex);
      if (inUse) continue;

      if (!this.budgetRemaining()) {
        if (this.active.size === 0) {
          this.status = 'completed';
          this.reason = 'attempt_limit_reached';
          this.finishedAt = Date.now();
          this.pushEvent(`Attempt limit reached (${this.counts.qualified} qualified / ${this.counts.completedAttempts} finished).`, 'warn');
          this.saveJournal();
          return;
        }
        continue;
      }

      const readyTs = this.readyAt[slotIndex] || 0;
      if (readyTs > now) {
        soonestDelay = Math.min(soonestDelay, readyTs - now);
        continue;
      }

      this.counts.attempts++;
      const attemptId = `${this.runId}-${this.counts.attempts}`;
      this.saveJournal();

      await this.launchSlot(attemptId, slotIndex);
    }

    if (this.status === 'running') {
      const hasOpenReadySlot = Array.from({ length: this.runConfig.concurrency }, (_, i) => i).some(
        i => !([...this.active.values()].some(s => s.slotIndex === i)) && (this.readyAt[i] || 0) <= Date.now()
      );
      this.scheduleLoop(hasOpenReadySlot && this.budgetRemaining() && !this.targetReached() ? 10 : Math.max(100, soonestDelay));
    }
  }

  private async launchSlot(attemptId: string, slotIndex: number): Promise<void> {
    try {
      let handle: { stop: () => void; done: Promise<AutoGenAttemptOutcome> };
      if (this.hooks.launchAttempt) {
        handle = await this.hooks.launchAttempt(attemptId, this.runConfig);
      } else {
        const spawned = await spawnGeneratorWorker({
          kind: 'autogen',
          attemptId,
          ipSources: this.runConfig.ipSources,
          vpnMode: this.runConfig.ipMode,
          vpnPick: this.runConfig.ipPick,
          captcha: this.runConfig.captcha,
          browserDisplay: this.runConfig.browserDisplay === 'desktop' ? 'desktop' : 'headless',
          timeoutSeconds: this.runConfig.timeoutSeconds,
        });
        handle = {
          stop: () => stopGeneratorWorker(spawned.worker.id),
          done: spawned.done.then(w => ({
            attemptId,
            qualified: w.imported > 0 && w.status !== 'stopped',
            accountId: w.accountId || w.id,
            category: w.category || 'failed',
          })),
        };
      }

      const slot = { slotIndex, stop: handle.stop, cancelled: false, timedOut: false };
      this.active.set(attemptId, slot);

      void handle.done
        .then(res => this.finishAttempt(attemptId, res))
        .catch(() => this.finishAttempt(attemptId, { attemptId, category: 'failed' }));
    } catch (e: any) {
      this.active.set(attemptId, { slotIndex, stop: () => {}, cancelled: false, timedOut: false });
      this.pushEvent(`Launch failed (${attemptId}): ${redactError(String(e?.message || e))}`, 'error', attemptId);
      this.finishAttempt(attemptId, { attemptId, category: 'launch_failed' });
    }
  }

  private finishAttempt(attemptId: string, outcome: AutoGenAttemptOutcome): void {
    const slot = this.active.get(attemptId);
    if (!slot) return;
    this.active.delete(attemptId);

    this.readyAt[slot.slotIndex] = slot.cancelled ? 0 : Date.now() + this.runConfig.cooldownSeconds * 1000;
    this.counts.completedAttempts++;

    let category = outcome.category || 'failed';
    if (slot.cancelled) {
      category = slot.timedOut ? 'timeout' : 'stopped';
    } else if (outcome.qualified && outcome.accountId) {
      if (this.accountIds.has(outcome.accountId)) {
        category = 'duplicate';
        this.counts.duplicates++;
        this.counts.failed++;
        this.counts.consecutiveFailures++;
      } else {
        category = 'qualified';
        this.accountIds.add(outcome.accountId);
        this.counts.qualified++;
        this.counts.consecutiveFailures = 0;
      }
    } else {
      this.counts.failed++;
      this.counts.consecutiveFailures++;
      if (category === 'no_plan') this.counts.noPlan++;
    }

    this.categories[category] = (this.categories[category] || 0) + 1;
    this.pushEvent(
      `Attempt ${attemptId} finished: ${category.replace(/_/g, ' ')} (${this.counts.qualified} qualified / ${this.counts.failed} failed).`,
      category === 'qualified' ? 'info' : 'warn',
      attemptId
    );

    if (category === 'email_domain_blocked' && this.status === 'running') {
      this.status = 'paused';
      this.reason = 'email_domain_blocked';
      this.pushEvent('Auto-paused: email domain blocked by Z.ai (EMAIL_DOMAIN_BLOCKED).', 'error');
    } else if (this.counts.consecutiveFailures >= this.runConfig.failureLimit && this.status === 'running') {
      this.status = 'paused';
      this.reason = 'failure_limit';
      this.pushEvent(`Auto-paused after ${this.counts.consecutiveFailures} consecutive failures.`, 'warn');
    } else if (this.status === 'stopping' && this.active.size === 0) {
      this.status = 'stopped';
      this.finishedAt = Date.now();
    } else if (this.status === 'running' && (this.targetReached() || !this.budgetRemaining()) && this.active.size === 0) {
      this.status = 'completed';
      this.reason = this.targetReached() ? 'goal_reached' : 'attempt_limit_reached';
      this.finishedAt = Date.now();
      this.pushEvent(`Auto Generate finished: ${this.counts.qualified} qualified.`, 'info');
    }

    this.saveJournal();
    if (this.status === 'running') this.scheduleLoop(50);
  }
}

export const autoGenerate = new AutoGenerateController();
