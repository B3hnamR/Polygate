import { existsSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { randomUUID } from 'node:crypto';
import { logEvent } from '../../logbook';
import { notify } from '../../notifications';
import { GatewayError } from '../../queue';
import { persist, providerData, writeFileAtomic } from '../../state';
import type { ZaiAutoGenConfig, ZaiGeneratorSettings } from '../../types';
import { runDoctor } from './doctor';
import { generatorState, listWorkers, resolveWorkerExit, spawnGeneratorWorker, stopGeneratorWorker, type GeneratorIpSource } from './generator';
import { isMailReady, testWorkerInbox, usableMailDomains } from './mail';
import { availabilityMatrix, zaiAccounts } from './pool';
import { MAX_ZAI_ACCOUNTS } from './auth';
import { findMintScript } from './captcha';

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
  target: 20,
  attemptLimit: 100,
  concurrency: 1,
  cooldownSeconds: 60,
  ipSource: 'direct',
  ipSources: [],
  ipMode: 'spread',
  ipPick: '',
  captcha: 'ai',
  timeoutSeconds: 900,
  failureLimit: 5,
  browserDisplay: 'background',
};

const ACTIVE_STATUSES = new Set<AutoGenStatus>(['preparing', 'running', 'paused', 'stopping']);
const PAUSE_CATEGORIES = new Set(['pool_empty', 'proxy_unavailable', 'mail_error', 'mail_timeout', 'rate_limited', 'registration_error', 'email_domain_blocked']);
const CATEGORIES = new Set(['qualified', 'duplicate', 'failed', 'no_plan', 'signup_failed', 'registration_failed', 'launch_failed', 'timeout', 'stopped', 'interrupted', 'proxy_unavailable', 'captcha_failed', 'other', 'mail_error', 'pool_empty', 'rate_limited', 'generated', 'registration_error', 'finish_signup_failed', 'browser_failed', 'mail_timeout', 'email_domain_blocked']);

export function validateAutoGenConfig(raw: Partial<ZaiAutoGenConfig> | undefined, base = DEFAULT_AUTOGEN_CONFIG): ZaiAutoGenConfig {
  if (raw !== undefined && (!raw || typeof raw !== 'object' || Array.isArray(raw))) throw new GatewayError('Config must be an object', 400);
  const r = { ...base, ...raw };
  for (const key of Object.keys(r)) if (!(key in DEFAULT_AUTOGEN_CONFIG)) throw new GatewayError('Unknown config fields', 400);
  const bounds = { target: [1, 1000], attemptLimit: [1, 10000], concurrency: [1, 100], cooldownSeconds: [0, 3600], timeoutSeconds: [60, 3600], failureLimit: [1, 100] } as const;
  for (const [key, [lo, hi]] of Object.entries(bounds)) {
    const value = r[key as keyof typeof bounds];
    if (!Number.isInteger(value) || value < lo || value > hi) throw new GatewayError(`${key} must be an integer between ${lo} and ${hi}`, 400);
  }
  for (const [key, choices] of Object.entries({ mode: ['goal', 'attempts'], ipSource: ['pool', 'direct', 'pin', 'psiphon', 'surfshark'], ipMode: ['spread', 'single'], captcha: ['auto', 'ai', 'classic', 'mint', 'cards'], browserDisplay: ['background', 'desktop'] })) {
    if (!choices.includes((r as any)[key])) throw new GatewayError(`Invalid ${key}`, 400);
  }
  if (!Array.isArray(r.ipSources) || r.ipSources.length > 5 || new Set(r.ipSources).size !== r.ipSources.length
    || r.ipSources.some(s => !['pool', 'direct', 'pin', 'psiphon', 'surfshark'].includes(s))) throw new GatewayError('Invalid ipSources', 400);
  if (typeof r.ipPick !== 'string' || r.ipPick.length > 64) throw new GatewayError('Invalid ipPick', 400);
  if (r.mode === 'goal' && r.attemptLimit < r.target) throw new GatewayError('attemptLimit must be at least target in goal mode', 400);
  return { ...r, ipSources: [...r.ipSources] };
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
  private receipts: Record<string, { accountId: string; registeredAt: number }> = {};
  private outcomes: Record<string, string> = {};
  private active = new Map<string, { slotIndex: number; stop: () => void; cancelled: boolean; timedOut: boolean; timer?: ReturnType<typeof setTimeout> }>();
  private launchInProgress = false;
  private runtimeSettings?: ZaiGeneratorSettings;
  private exitHistory = { last: '' };
  private readyAt: number[] = [];
  private events: AutoGenEvent[] = [];
  private eventSeq = 0;
  private startedAt = 0;
  private finishedAt = 0;
  private loopTimer: ReturnType<typeof setTimeout> | undefined;
  private loopDueAt = 0;

  constructor(opts: { journalPath?: string; hooks?: AutoGenHooks } = {}) {
    this.journalPath = opts.journalPath || join(providerData('zai'), 'zai-autogen.json');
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

  recordRegistration(attemptId: string, accountId: string, registeredAt = Date.now()): void {
    if (!this.runId || !attemptId.startsWith(this.runId + '-') || !accountId || accountId.length > 256) throw new Error('Invalid registration acknowledgement');
    const sequence = Number(attemptId.slice(this.runId.length + 1));
    if (!Number.isInteger(sequence) || sequence < 1 || sequence > this.counts.attempts
      || `${this.runId}-${sequence}` !== attemptId) throw new Error('Invalid attempt ID');
    const old = this.receipts[attemptId];
    if (old && old.accountId !== accountId) throw new Error('Registration identity changed');
    if (old) return;
    if (!Number.isFinite(registeredAt)) throw new Error('Invalid registration time');
    const next = { ...this.receipts, [attemptId]: { accountId, registeredAt } };
    writeFileAtomic(this.journalPath + '.registrations', JSON.stringify({ runId: this.runId, registrations: next }));
    this.receipts = next;
  }

  private saveJournal(): void {
    try {
      writeFileAtomic(
        this.journalPath,
        JSON.stringify({
          status: this.status,
          reason: this.reason,
          runId: this.runId,
          config: this.runConfig,
          counts: this.counts,
          categories: this.categories,
          accountIds: [...this.accountIds],
          outcomes: this.outcomes,
          startedAt: this.startedAt,
          finishedAt: this.finishedAt,
          activeAttempts: [...this.active].map(([id, slot]) => ({ id, slotIndex: slot.slotIndex })),
          active: this.active.size,
          readyAt: this.readyAt,
        }),
      );
    } catch {
      this.status = 'failed';
      this.reason = 'persistence_error';
      for (const slot of this.active.values()) { slot.cancelled = true; slot.stop(); }
      throw new GatewayError('Could not persist Auto Generate progress', 500);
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
      if (Object.values(this.counts).some(n => !Number.isInteger(n) || n < 0 || n > 10000)) throw new Error('Invalid counters');
      if (data.categories && typeof data.categories === 'object') this.categories = data.categories;
      if (Array.isArray(data.accountIds)) this.accountIds = new Set(data.accountIds.map(String));
      this.outcomes = data.outcomes && typeof data.outcomes === 'object' ? data.outcomes : {};
      try {
        const journal = JSON.parse(readFileSync(this.journalPath + '.registrations', 'utf8'));
        if (journal.runId === this.runId && journal.registrations && typeof journal.registrations === 'object') this.receipts = journal.registrations;
      } catch (e: any) { if (e.code !== 'ENOENT') throw e; }
      for (const account of zaiAccounts()) {
        if (account.generatorRunId === this.runId && account.generatorAttemptId) this.recordRegistration(account.generatorAttemptId, account.id, account.generatorRegisteredAt);
      }
      this.startedAt = Number(data.startedAt) || 0;
      this.finishedAt = Number(data.finishedAt) || 0;
      const st = String(data.status || 'idle') as AutoGenStatus;
      if (!['idle', 'preparing', 'running', 'paused', 'stopping', 'stopped', 'completed', 'failed', 'interrupted'].includes(st)) throw new Error('Invalid status');
      this.readyAt = Array.isArray(data.readyAt) ? data.readyAt.map((t: number) => Math.max(0, Math.min(Number(t) || 0, Date.now() + this.runConfig.cooldownSeconds * 1000))) : [];
      if (ACTIVE_STATUSES.has(st)) {
        this.status = 'interrupted';
        this.reason = 'process_restart';
        for (const attempt of Array.isArray(data.activeAttempts) ? data.activeAttempts : []) {
          if (this.outcomes[attempt.id] || this.receipts[attempt.id]) continue;
          this.counts.completedAttempts++;
          this.outcomes[attempt.id] = 'interrupted';
          this.counts.interruptedAttempts++;
          this.categories.interrupted = (this.categories.interrupted || 0) + 1;
        }
        const unknown = Math.max(0, Number(data.active || 0) - (data.activeAttempts?.length || 0));
        this.counts.completedAttempts += unknown;
        this.counts.interruptedAttempts += unknown;
        if (unknown) this.categories.interrupted = (this.categories.interrupted || 0) + unknown;
        this.pushEvent('Previous Auto Generate session was interrupted by restart; click Resume to continue.', 'warn');
      } else {
        this.status = st;
        this.reason = String(data.reason || '');
      }
      for (const [attemptId, receipt] of Object.entries(this.receipts)) {
        const old = this.outcomes[attemptId];
        if (old === 'qualified' || old === 'duplicate') continue;
        const sequence = Number(attemptId.slice(this.runId.length + 1));
        if (attemptId !== `${this.runId}-${sequence}` || !Number.isInteger(sequence) || sequence < 1
          || sequence > this.counts.attempts || typeof receipt.accountId !== 'string' || !receipt.accountId
          || receipt.accountId.length > 256 || !Number.isFinite(receipt.registeredAt)) throw new Error('Invalid registration receipt');
        if (old) {
          if (--this.categories[old] <= 0) delete this.categories[old];
          if (old === 'interrupted') this.counts.interruptedAttempts--;
          else { this.counts.failed--; if (old === 'no_plan') this.counts.noPlan--; }
        } else this.counts.completedAttempts++;
        const category = this.accountIds.has(receipt.accountId) ? 'duplicate' : 'qualified';
        if (category === 'qualified') { this.accountIds.add(receipt.accountId); this.counts.qualified++; }
        else { this.counts.failed++; this.counts.duplicates++; }
        this.outcomes[attemptId] = category;
        this.categories[category] = (this.categories[category] || 0) + 1;
        const slot = data.activeAttempts?.find((a: any) => a.id === attemptId)?.slotIndex;
        if (Number.isInteger(slot) && slot >= 0 && slot < 100) this.readyAt[slot] = Math.max(0, receipt.registeredAt + this.runConfig.cooldownSeconds * 1000);
      }
      if (ACTIVE_STATUSES.has(st) || Object.keys(this.receipts).length) this.saveJournal();
    } catch {
      this.status = 'failed';
      this.reason = 'invalid_saved_progress';
    }
  }

  private async runPreflight(): Promise<{ ok: boolean; error?: string }> {
    if (this.hooks.preflight) return await this.hooks.preflight();
    if (!isMailReady()) {
      return { ok: false, error: 'Finish Email setup (deploy Mail Worker, route at least one domain, and check domain delivery) before starting.' };
    }
    if (!usableMailDomains().length) {
      return { ok: false, error: 'Every configured email domain is currently marked blocked. Add another domain or clear blocked domains.' };
    }
    if (listWorkers().some(w => w.kind !== 'autogen' && w.status === 'running')) return { ok: false, error: 'Finish or stop existing signup workers first' };
    if (zaiAccounts().length >= MAX_ZAI_ACCOUNTS) return { ok: false, error: `The Z.ai pool is full (${MAX_ZAI_ACCOUNTS} accounts). Purge drained accounts before generating more.` };
    const doctor = await runDoctor(true);
    if (!doctor.ok) {
      const missing = doctor.checks.filter(c => !c.ok && !c.optional).map(c => c.label).join(', ');
      return { ok: false, error: `Doctor checks failed (${missing}). Run Doctor -> Prepare Python environment first.` };
    }
    if (!(await testWorkerInbox()).ok) return { ok: false, error: 'Inbox verification failed; repair Email setup before generating' };
    const g = structuredClone(generatorState());
    if (this.runConfig.captcha === 'mint' && !findMintScript()) return { ok: false, error: 'The captcha-mint sidecar is missing; pick another solver' };
    if (g.aiJudge?.url && (!g.aiJudge.model || !g.aiJudge.apiKey)) return { ok: false, error: 'Custom AI needs a model and API key' };
    if (this.runConfig.captcha === 'ai' && !g.aiJudge?.url && !availabilityMatrix().models['GLM-5.3-Flash']?.availableOn) return { ok: false, error: 'AI judge needs usable GLM-5.3-Flash quota or an external vision endpoint' };
    const sources = this.runConfig.ipSources.length ? this.runConfig.ipSources : [this.runConfig.ipSource];
    this.exitHistory = { last: '' };
    if (!await resolveWorkerExit(sources, { pinnedProxy: g.options?.pinnedProxy, proxyTypes: g.options?.proxyTypes, countryFilter: g.options?.countryFilter, vpnMode: this.runConfig.ipMode, vpnPick: this.runConfig.ipPick, history: this.exitHistory, checkOnly: true })) return { ok: false, error: 'No selected IP source has a usable exit' };
    this.runtimeSettings = g;
    return { ok: true };
  }

  async start(override?: Partial<ZaiAutoGenConfig>): Promise<AutoGenSnapshot> {
    if (ACTIVE_STATUSES.has(this.status) || this.active.size) {
      throw new GatewayError('Auto Generate is already running.', 409);
    }
    const cfg = override ? this.saveConfig(override) : this.savedConfig();
    this.status = 'preparing';
    this.reason = 'preflight';
    this.runId = randomUUID().replace(/-/g, '');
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
    this.receipts = {};
    this.outcomes = {};
    this.readyAt = Array(cfg.concurrency).fill(0);
    this.startedAt = Date.now();
    this.finishedAt = 0;
    this.events = [];
    this.pushEvent(`Preparing Auto Generate (${cfg.mode === 'goal' ? `goal ${cfg.target}` : `${cfg.attemptLimit} attempts`}, concurrency ${cfg.concurrency}).`);

    this.saveJournal();
    const runId = this.runId;
    const check = await this.runPreflight().catch(() => ({ ok: false, error: 'Auto Generate prerequisites could not be verified' }));
    if (this.runId !== runId || this.status !== 'preparing') return this.snapshot();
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
    if (this.status !== 'running' && this.status !== 'preparing') throw new GatewayError('Only a running or preparing run can be paused', 409);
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
    const previous = this.status;
    this.status = 'preparing';
    this.reason = 'preflight';
    const runId = this.runId;
    const check = await this.runPreflight().catch(() => ({ ok: false, error: 'Auto Generate prerequisites could not be verified' }));
    if (this.runId !== runId || this.status !== 'preparing') return this.snapshot();
    if (!check.ok) {
      this.status = previous;
      this.reason = check.error || 'Preflight failed';
      this.pushEvent(this.reason, 'error');
      this.saveJournal();
      throw new GatewayError(this.reason, 400);
    }
    this.status = 'running';
    this.reason = '';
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
    this.readyAt.fill(0);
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
    this.receipts = {};
    this.outcomes = {};
    this.events = [];
    this.readyAt = [];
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
      void this.tick().catch(() => {
        this.status = 'failed'; this.reason ||= 'scheduler_error';
        for (const slot of this.active.values()) { slot.cancelled = true; slot.stop(); }
      });
    }, Math.max(0, delayMs));
    this.loopTimer.unref?.();
  }

  private async tick(): Promise<void> {
    if (this.launchInProgress) return;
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
        this.reason = this.runConfig.mode === 'goal' ? 'goal_reached' : 'attempts_exhausted';
        this.finishedAt = Date.now();
        this.pushEvent(`Auto Generate completed: ${this.counts.qualified} qualified account(s).`, 'info');
        notify('Auto Generate completed', `Generated ${this.counts.qualified} Z.ai account(s).`, 'success');
        this.saveJournal();
      }
      return;
    }

    // A full pool cannot adopt another account; stop rather than launch workers
    // whose registration will be rejected by the cap (F4).
    if (zaiAccounts().length >= MAX_ZAI_ACCOUNTS) {
      if (this.active.size > 0) return;
      this.status = 'failed';
      this.reason = 'pool_full';
      this.finishedAt = Date.now();
      this.pushEvent(`Z.ai pool is full (${MAX_ZAI_ACCOUNTS}); stopped before launching more workers. Purge drained accounts to continue.`, 'error');
      this.saveJournal();
      return;
    }

    const now = Date.now();
    let soonestDelay = 5_000;

    for (let slotIndex = 0; slotIndex < this.runConfig.concurrency; slotIndex++) {
      if (this.status !== 'running' || this.targetReached() || zaiAccounts().length >= MAX_ZAI_ACCOUNTS
        || (this.runConfig.mode === 'goal' && this.counts.qualified + this.active.size >= this.runConfig.target)) break;
      const inUse = [...this.active.values()].some(s => s.slotIndex === slotIndex);
      if (inUse) continue;

      if (!this.budgetRemaining()) {
        if (this.active.size === 0) {
          this.status = 'completed';
          this.reason = 'attempts_exhausted';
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
      this.launchInProgress = true;
      try { await this.launchSlot(attemptId, slotIndex); }
      finally { this.launchInProgress = false; }
    }

    if (this.status === 'running') {
      const hasOpenReadySlot = Array.from({ length: this.runConfig.concurrency }, (_, i) => i).some(
        i => !([...this.active.values()].some(s => s.slotIndex === i)) && (this.readyAt[i] || 0) <= Date.now()
      );
      this.scheduleLoop(hasOpenReadySlot && this.budgetRemaining() && !this.targetReached() ? 10 : Math.max(100, soonestDelay));
    }
  }

  private async launchSlot(attemptId: string, slotIndex: number): Promise<void> {
    const slot: { slotIndex: number; stop: () => void; cancelled: boolean; timedOut: boolean; timer?: ReturnType<typeof setTimeout> } = { slotIndex, stop: () => {}, cancelled: false, timedOut: false };
    this.active.set(attemptId, slot);
    this.saveJournal();
    const backstopSec = this.runConfig.timeoutSeconds + (this.hooks.launchAttempt ? 0 : 15);
    slot.timer = setTimeout(() => { slot.cancelled = true; slot.timedOut = true; slot.stop(); }, backstopSec * 1000);
    slot.timer.unref?.();
    try {
      let handle: { stop: () => void; done: Promise<AutoGenAttemptOutcome> };
      if (this.hooks.launchAttempt) {
        handle = await this.hooks.launchAttempt(attemptId, this.runConfig);
      } else {
        const spawned = await spawnGeneratorWorker({
          kind: 'autogen',
          attemptId,
          ipSources: this.runConfig.ipSources.length ? this.runConfig.ipSources : [this.runConfig.ipSource],
          vpnMode: this.runConfig.ipMode,
          vpnPick: this.runConfig.ipPick,
          captcha: this.runConfig.captcha,
          browserDisplay: this.runConfig.browserDisplay === 'desktop' ? 'desktop' : 'headless',
          timeoutSeconds: this.runConfig.timeoutSeconds,
          onTimeoutExtended: newDeadlineAt => {
            if (slot.cancelled || !this.active.has(attemptId)) return;
            if (slot.timer) clearTimeout(slot.timer);
            slot.timer = setTimeout(
              () => { slot.cancelled = true; slot.timedOut = true; slot.stop(); },
              Math.max(1000, newDeadlineAt - Date.now() + 15_000)
            );
            slot.timer.unref?.();
          },
          settings: this.runtimeSettings,
          exitHistory: this.exitHistory,
          onRegistered: accountId => this.recordRegistration(attemptId, accountId),
        });
        handle = {
          stop: () => stopGeneratorWorker(spawned.worker.id, slot.timedOut ? { timedOut: true, timeoutSeconds: this.runConfig.timeoutSeconds } : undefined),
          done: spawned.done.then(w => ({
            attemptId,
            qualified: w.category === 'qualified',
            accountId: w.accountId,
            category: w.category || 'failed',
          })),
        };
      }

      slot.stop = handle.stop;
      if (slot.cancelled || this.status === 'stopping' || this.status === 'failed') { slot.cancelled = true; slot.stop(); }

      void handle.done
        .then(res => this.finishAttempt(attemptId, res))
        .catch(() => this.finishAttempt(attemptId, { attemptId, category: 'failed' }));
    } catch (e: any) {
      this.pushEvent(`Worker could not start (${attemptId}).`, 'error', attemptId);
      this.finishAttempt(attemptId, { attemptId, category: e?.category === 'proxy_unavailable' ? e.category : 'launch_failed' });
    }
  }

  private finishAttempt(attemptId: string, outcome: AutoGenAttemptOutcome): void {
    const slot = this.active.get(attemptId);
    if (!slot) return;
    if (slot.timer) clearTimeout(slot.timer);
    this.active.delete(attemptId);

    this.readyAt[slot.slotIndex] = slot.cancelled && !slot.timedOut ? 0 : Date.now() + this.runConfig.cooldownSeconds * 1000;
    this.counts.completedAttempts++;

    const receipt = this.receipts[attemptId];
    if (receipt) this.readyAt[slot.slotIndex] = Date.now() + this.runConfig.cooldownSeconds * 1000;
    if (receipt) outcome = { attemptId, qualified: true, accountId: receipt.accountId, category: 'qualified' };
    let category = CATEGORIES.has(outcome.category || '') ? outcome.category! : 'other';
    if (category === 'qualified') category = 'failed';
    if (slot.cancelled && !receipt) {
      category = slot.timedOut ? 'timeout' : 'stopped';
      this.counts.failed++;
      this.counts.consecutiveFailures++;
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
      if (category === 'duplicate') this.counts.duplicates++;
      if (category === 'no_plan') this.counts.noPlan++;
    }

    this.categories[category] = (this.categories[category] || 0) + 1;
    this.outcomes[attemptId] = category;
    this.pushEvent(
      `Attempt ${attemptId} finished: ${category.replace(/_/g, ' ')} (${this.counts.qualified} qualified / ${this.counts.failed} failed).`,
      category === 'qualified' ? 'info' : 'warn',
      attemptId
    );

    if (PAUSE_CATEGORIES.has(category) && this.status === 'running') {
      this.status = 'paused';
      this.reason = category;
      this.pushEvent(`Queue paused for prerequisite failure: ${category.replace(/_/g, ' ')}. Repair it before Resume.`, 'warn');
    } else if (this.counts.consecutiveFailures >= this.runConfig.failureLimit && this.status === 'running') {
      this.status = 'failed';
      this.reason = 'failure_limit';
      this.finishedAt = Date.now();
      this.pushEvent('Consecutive failure limit reached; session stopped launching attempts.', 'error');
      for (const other of this.active.values()) { other.cancelled = true; other.stop(); }
    } else if (this.status === 'stopping' && this.active.size === 0) {
      this.status = 'stopped';
      this.finishedAt = Date.now();
    } else if (this.status === 'running' && (this.targetReached() || !this.budgetRemaining()) && this.active.size === 0) {
      this.status = 'completed';
      this.reason = this.runConfig.mode === 'goal' && this.targetReached() ? 'goal_reached' : 'attempts_exhausted';
      this.finishedAt = Date.now();
      this.pushEvent(`Auto Generate finished: ${this.counts.qualified} qualified.`, 'info');
    }

    this.saveJournal();
    if (this.status === 'running') this.scheduleLoop(50);
  }
}

export const autoGenerate = new AutoGenerateController();
