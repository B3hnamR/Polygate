import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { AlertCircle, Bot, ChevronRight, Clipboard, Cpu, FileText, KeyRound, Loader2, Pause, Play, Puzzle, RefreshCw, RotateCcw, Square, Terminal, Trash2, Wrench } from 'lucide-react';
import { api } from '../../api';
import { useConfirm } from '../../confirm';
import { Badge, Button, Field, Progress, Select, Toggle, usePoll, when, tabKeys } from '../../ui';
import type { Notice } from '../../panels';
import { CaptchaCardsGrid, type CaptchaCardItem } from './captcha-cards';

type WorkerInfo = {
  id: string;
  kind: 'manual' | 'autogen' | 'claim';
  status: 'running' | 'stopped' | 'finished' | 'failed';
  startedAt: number;
  finishedAt: number;
  exitCode: number | null;
  ipSource: string;
  exitLabel?: string;
  proxyUsed: string;
  imported: number;
  category?: string;
  logs: string[];
  email?: string;
  hasPassword?: boolean;
  hasLog?: boolean;
  starter?: boolean | null;
  startPlan?: boolean;
  globalBuild?: boolean;
  giveaway500?: boolean;
  giveaway500Unavailable?: boolean;
};

type AutoGenSnap = {
  status: 'idle' | 'preparing' | 'running' | 'paused' | 'stopping' | 'stopped' | 'completed' | 'failed' | 'interrupted';
  reason: string;
  runId: string;
  config: {
    mode: 'goal' | 'attempts';
    target: number;
    attemptLimit: number;
    concurrency: number;
    cooldownSeconds: number;
    ipSource: string;
    ipSources: ('pool' | 'direct' | 'pin' | 'psiphon' | 'surfshark')[];
    ipMode: 'spread' | 'single';
    ipPick: string;
    captcha: 'auto' | 'ai' | 'classic' | 'mint' | 'cards';
    timeoutSeconds: number;
    failureLimit: number;
    browserDisplay: 'background' | 'desktop';
  };
  counts: {
    attempts: number;
    completedAttempts: number;
    qualified: number;
    failed: number;
    duplicates: number;
    noPlan: number;
    consecutiveFailures: number;
  };
  categories: Record<string, number>;
  active: number;
  events: { id: number; ts: number; level: string; message: string; worker?: string }[];
  startedAt: number;
  finishedAt: number;
};

type GenSnapshot = {
  settings: {
    zcodeautoDir: string;
    pythonExe: string;
    options: {
      browsers: number;
      captcha: string;
      aiJudge: string;
      ipSources: string[];
      vpnMode: 'spread' | 'single';
      vpnPick: string;
      proxyTypes: string;
      countryFilter: string;
      pinnedProxy: string;
      browserDisplay: 'auto' | 'desktop' | 'virtual' | 'headless';
      retries: number;
      claimStart: boolean;
    };
    aiJudge: { url: string; model: string; apiKey: string; apiKeySet: boolean };
  };
  workers: WorkerInfo[];
  platform: string;
  mailReady: boolean;
  usableDomains: string[];
  autogen: AutoGenSnap;
};

const ALL_IP_SOURCES: { id: 'pool' | 'direct' | 'psiphon' | 'surfshark' | 'pin'; label: string }[] = [
  { id: 'pool', label: 'Proxy Pool' },
  { id: 'psiphon', label: 'Psiphon' },
  { id: 'surfshark', label: 'Surfshark' },
  { id: 'pin', label: 'Pinned Proxy' },
  { id: 'direct', label: 'Direct IP' },
];

/**
 * A saved config from before ipSources existed carries only the legacy
 * ipSource. Lift it into the list on load, so the chip the UI already shows as
 * selected can actually be toggled off.
 */
function normalizeAutoConfig(cfg: AutoGenSnap['config']): AutoGenSnap['config'] {
  if (cfg.ipSources?.length) return cfg;
  return { ...cfg, ipSources: [cfg.ipSource] as AutoGenSnap['config']['ipSources'] };
}

/**
 * Numeric inputs keep the last valid value while a field is mid-edit: an empty
 * box yields 0 and a partial entry yields NaN, both of which the backend
 * rejects (validateAutoGenConfig) if a save lands at that moment.
 */
const numberOr = (raw: string, previous: number): number => {
  const n = Number(raw);
  return raw.trim() === '' || !Number.isFinite(n) ? previous : n;
};

/**
 * Worker log tail. Follows new output, but stops following the moment the
 * reader scrolls up, so a log that is being read does not yank itself away.
 * Switching worker always jumps to the newest line.
 */
function WorkerLog({ id, text }: { id: string; text: string }) {
  const box = useRef<HTMLPreElement>(null);
  const stick = useRef(true);
  useLayoutEffect(() => { stick.current = true; const el = box.current; if (el) el.scrollTop = el.scrollHeight; }, [id]);
  useLayoutEffect(() => {
    const el = box.current;
    if (el && stick.current) el.scrollTop = el.scrollHeight;
  }, [text]);
  return (
    <pre
      ref={box}
      className="code-block worker-log"
      tabIndex={0}
      aria-label={`Log for worker ${id}`}
      onScroll={e => {
        const el = e.currentTarget;
        // 24px of slack so a near-bottom position still counts as following.
        stick.current = el.scrollHeight - el.scrollTop - el.clientHeight < 24;
      }}
    >
      {text}
    </pre>
  );
}

const WORKER_TONE: Record<string, string> = { running: 'good', finished: 'good', stopped: 'warn', failed: 'bad' };

/** Port of planBadges() (generator.js:22-31): what the run actually won. */
function planBadges(w: WorkerInfo): { label: string; tone: string }[] {
  const out: { label: string; tone: string }[] = [];
  if (w.giveaway500) out.push({ label: '500M claimed', tone: 'warn' });
  else if (w.giveaway500Unavailable) out.push({ label: '500M unavailable', tone: 'warn' });
  if (w.globalBuild) out.push({ label: '100M global build', tone: 'warn' });
  else if (w.startPlan) out.push({ label: 'Start Plan', tone: 'good' });
  else if (w.starter === true) out.push({ label: 'Starter', tone: 'good' });
  else if (w.starter === false && !w.startPlan && !w.giveaway500 && !w.globalBuild) out.push({ label: 'No plan', tone: '' });
  return out;
}

const shortWorkerId = (id: string) => {
  const m = /^([0-9a-f]{32})-(\d+)$/i.exec(id);
  return m ? `#${m[2]} · ${m[1].slice(0, 6)}` : id;
};

/**
 * One self-contained card per worker, like the AutoZCoder job board: identity,
 * state, route, and its own log tail. A running worker opens expanded so new
 * output is visible without hunting for a tab.
 */
function WorkerCard({ w, platform, open, onToggle, onStop, onRemove, busy, notice }: {
  w: WorkerInfo; platform: string; open: boolean; onToggle: () => void; onStop: () => void; onRemove: () => void; busy: boolean; notice: Notice;
}) {
  const live = w.status === 'running';
  const tail = w.logs.length ? w.logs.join('\n') : `Worker ${w.id} starting (${w.proxyUsed || 'direct'})…`;
  const detail = async (action: 'log' | 'open-log' | 'password') => {
    try {
      const r = await api(`/admin/zai/generator/workers/${action}`, { id: w.id, startedAt: w.startedAt });
      if (action === 'open-log') notice('Log opened', 'ok');
      else {
        await navigator.clipboard.writeText(action === 'password' ? r.password : r.log);
        notice(action === 'password' ? 'Password copied' : 'Log copied', 'ok');
      }
    } catch (e: any) { notice(e?.message || 'Could not read worker details', 'error'); }
  };
  return (
    <div className={`worker-card ${live ? 'live' : ''}`}>
      <div className="worker-card-head">
        <button type="button" className="worker-card-toggle" onClick={onToggle} aria-expanded={open} title={w.id}>
          <ChevronRight size={15} className={open ? 'rot' : ''} />
          <b className="mono">{shortWorkerId(w.id)}</b>
        </button>
        {!live && w.category === 'email_domain_blocked'
          ? <Badge state="bad">Domain blocked</Badge>
          : <Badge state={w.category === 'timeout' ? 'warn' : (WORKER_TONE[w.status] || '')}>{w.category === 'timeout' ? 'Timed out' : w.status}</Badge>}
        {live && w.category === 'email_domain_blocked' && <Badge state="bad">Domain blocked</Badge>}
        {w.email && <span className="mono text-xs muted truncate" title={w.email}>{w.email}</span>}
        <span className="mono text-xs faint" title={w.exitLabel ? `${w.exitLabel} (${w.proxyUsed})` : w.proxyUsed}>{w.exitLabel || w.ipSource}</span>
        {planBadges(w).map(b => <Badge key={b.label} state={b.tone}>{b.label}</Badge>)}
        {w.imported > 0 && <span className="worker-chip">+{w.imported} imported</span>}
        {w.exitCode !== null && !live && <span className="faint text-xs">exit {w.exitCode}</span>}
        <span className="spacer" />
        {w.hasLog && platform === 'win32' && <Button variant="quiet" onClick={() => void detail('open-log')}><FileText size={14} /> Open log</Button>}
        {w.hasLog && <Button variant="quiet" onClick={() => void detail('log')} title="Copy this worker's full log"><Clipboard size={14} /> Copy log</Button>}
        {w.hasPassword && <Button variant="quiet" onClick={() => void detail('password')} title="Copy the signup password"><KeyRound size={14} /> Copy password</Button>}
        {live
          ? <Button variant="danger" disabled={busy} onClick={onStop}>{busy ? <Loader2 size={14} className="spin" /> : <Square size={14} />} Kill</Button>
          : <Button variant="quiet" disabled={busy} onClick={onRemove} title="Remove from the list" aria-label={`Remove ${w.id}`}><Trash2 size={14} /></Button>}
      </div>
      {open && <WorkerLog id={w.id} text={tail} />}
    </div>
  );
}

let saveQueue = Promise.resolve();

export function ZaiGeneratorPage({
  mode,
  notice,
  go,
}: {
  mode: 'manual' | 'autogen';
  notice: Notice;
  go: (p: 'Email setup' | 'Doctor' | 'Providers') => void;
}) {
  const [settingsReady, setSettingsReady] = useState(false);
  const { data, reload, error } = usePoll<GenSnapshot>('/admin/zai/generator', 2000, settingsReady);
  const { data: autoData, reload: reloadAuto, error: autoError } = usePoll<{ status: AutoGenSnap; savedConfig: AutoGenSnap['config'] }>('/admin/zai/autogen', 2000);
  const { confirm, dialog } = useConfirm();
  const [busy, setBusy] = useState('');
  const [expanded, setExpanded] = useState<Record<string, boolean>>({});
  const savedTab=()=>{try{return localStorage.getItem('polygate-generator-'+mode)==='captchas'?'captchas':'runner';}catch{return 'runner';}};
  const [viewTab, showTab] = useState<'runner' | 'captchas'>(savedTab);
  const setViewTab=(tab:'runner'|'captchas')=>{showTab(tab);try{localStorage.setItem('polygate-generator-'+mode,tab);}catch{}};
  useEffect(() => { showTab(savedTab()); }, [mode]);

  // Manual form
  const [manualCount, setManualCount] = useState(1);
  const [manualForm, setManualForm] = useState<GenSnapshot['settings'] | null>(null);
  const [judgeKey, setJudgeKey] = useState('');
  const [manualDirty, setManualDirty] = useState(false);

  // AutoGen form
  const [autoForm, setAutoForm] = useState<AutoGenSnap['config'] | null>(null);
  const [autoDirty, setAutoDirty] = useState(false);

  const liveWorkers = (data?.workers || []).some(w => w.status === 'running')
    || ['preparing', 'running', 'stopping'].includes((autoData?.status || data?.autogen)?.status || '');
  const liveCardsStrategy = mode === 'autogen'
    ? autoForm?.captcha === 'cards'
    : manualForm?.options.captcha === 'cards';
  const cardsPoll = usePoll<{ cards: CaptchaCardItem[]; count: number; counts?: { manual: number; autogen: number } }>(
    `/admin/zai/captcha-cards?kind=${mode}`,
    liveWorkers || viewTab === 'captchas' || liveCardsStrategy ? 1500 : 6000,
  );

  useEffect(() => {
    if (data && !manualDirty) setManualForm(data.settings);
    if (autoData && !autoDirty) setAutoForm(normalizeAutoConfig(autoData.savedConfig));
  }, [data, autoData]);

  // Debounce edits, but flush the last pending save when leaving the page.
  const pendingSave = useRef<{ timer: ReturnType<typeof setTimeout>; save: () => void } | null>(null);
  const starting = useRef(false);
  const currentForm = useRef(manualForm);
  currentForm.current = manualForm;
  function persistOptions(form: GenSnapshot['settings'], apiKey?: string) {
    if (pendingSave.current) {
      clearTimeout(pendingSave.current.timer);
      pendingSave.current = null;
    }
    const payload = { ...form, aiJudge: { url: form.aiJudge.url, model: form.aiJudge.model, apiKey } };
    const saved = saveQueue.catch(() => {}).then(async () => {
      await api('/admin/zai/generator/settings', payload);
      await reload();
      if (currentForm.current === form) setManualDirty(false);
    });
    saveQueue = saved;
    return saved;
  }
  useEffect(() => {
    if (!manualDirty || !manualForm) {
      pendingSave.current = null;
      return;
    }
    const save = () => {
      pendingSave.current = null;
      void persistOptions(manualForm).catch(e => notice(e?.message || 'Could not save signup options', 'error'));
    };
    const timer = setTimeout(save, 600);
    pendingSave.current = { timer, save };
    return () => clearTimeout(timer);
  }, [manualForm, manualDirty]);
  useEffect(() => {
    let mounted = true;
    void saveQueue.catch(() => {}).then(() => { if (mounted) setSettingsReady(true); });
    return () => {
      mounted = false;
      pendingSave.current?.save();
    };
  }, []);

  async function run<T = any>(name: string, path: string, body: unknown, okMsg = ''): Promise<T | null> {
    setBusy(name);
    try {
      const res = await api(path, body);
      if (okMsg) notice(okMsg);
      await Promise.all([reload(), reloadAuto()]);
      return res as T;
    } catch (e: any) {
      notice(e?.message || String(e), 'error');
      return null;
    } finally {
      setBusy('');
    }
  }

  const activeError = mode === 'autogen' ? (autoError || error) : error;
  if ((!data && error) || (mode === 'autogen' && !autoData && autoError)) {
    return (
      <div className="error-banner" role="alert">
        <AlertCircle size={16} />
        <span>{activeError}</span>
        <Button onClick={() => { void reload(); void reloadAuto(); }}>Try again</Button>
      </div>
    );
  }
  if (!data || !manualForm) {
    return (
      <div className="loading">
        <Loader2 className="spin" /> Loading Z.ai Generator…
      </div>
    );
  }

  const ag = autoData?.status || data.autogen;
  const toggleSource = (list: string[], id: string) => (list.includes(id) ? list.filter(x => x !== id) : [...list, id]);

  const mailBanner = !data.mailReady && (
    <div className="dialog-note warn" style={{ marginBottom: 14 }}>
      <AlertCircle size={16} />
      <p style={{ flex: 1 }}>
        <strong>Email setup required:</strong> Configure a Cloudflare Mail Worker &amp; catch-all domain before launching signups.
      </p>
      <Button onClick={() => go('Email setup')}>Open Email Setup</Button>
      <Button onClick={() => go('Doctor')}>Open Doctor</Button>
    </div>
  );

  const shownWorkers = data.workers.filter(w => mode === 'autogen' ? w.kind === 'autogen' : w.kind !== 'autogen');
  const allCards = cardsPoll.data?.cards || [];
  const runningCount = shownWorkers.filter(w => w.status === 'running').length;
  const strategyIsCards = liveCardsStrategy;

  const tabsBar = (
    <div className="gen-tabs" role="tablist" onKeyDown={tabKeys} aria-label={mode === 'autogen' ? 'Auto Generate views' : 'Manual signup views'}>
      <button
        type="button"
        role="tab"
        tabIndex={viewTab === 'runner'?0:-1} aria-selected={viewTab === 'runner'}
        className={`gen-tab ${viewTab === 'runner' ? 'active' : ''}`}
        onClick={() => setViewTab('runner')}
      >
        {mode === 'autogen' ? 'Auto Generate & Workers' : 'Manual Signup & Workers'}
      </button>
      <button
        type="button"
        role="tab"
        tabIndex={viewTab === 'captchas'?0:-1} aria-selected={viewTab === 'captchas'}
        className={`gen-tab ${viewTab === 'captchas' ? 'active' : ''}`}
        onClick={() => setViewTab('captchas')}
      >
        <Puzzle size={15} />
        <span>Captchas</span>
        {allCards.length > 0 && <span className="gen-tab-badge">{allCards.length}</span>}
      </button>
    </div>
  );

  const pendingCardsBanner = allCards.length > 0 && (
    <div className="dialog-note info" style={{ marginBottom: 14 }}>
      <Puzzle size={16} />
      <p style={{ flex: 1 }}>
        <strong>{allCards.length} captcha{allCards.length === 1 ? '' : 's'} waiting</strong> — solve {allCards.length === 1 ? 'it' : 'them'} side-by-side in the Captchas tab.
      </p>
      <Button variant="primary" onClick={() => setViewTab('captchas')}>Open Captchas ({allCards.length})</Button>
    </div>
  );

  const captchasView = (
    <section className="section-block form-section captcha-cards-section">
      <div className="section-top">
        <div className="section-title">
          <Puzzle size={19} />
          <h2>Live Captcha Cards</h2>
        </div>
        <div className="row-actions">
          <Badge state={allCards.length ? 'healthy' : 'neutral'}>{allCards.length} waiting</Badge>
          <span className="subtle">{runningCount} worker{runningCount === 1 ? '' : 's'} running</span>
          <Button variant="quiet" onClick={() => void cardsPoll.reload()}><RefreshCw size={14} /> Refresh</Button>
          {runningCount > 0 && (
            <Button
              disabled={!!busy}
              onClick={() => void run(
                mode === 'autogen' ? 'ag-stop' : 'man-stop',
                mode === 'autogen' ? '/admin/zai/autogen/stop' : '/admin/zai/generator/stop',
                {},
                mode === 'autogen' ? 'Stop requested' : 'Stopped active generator workers',
              )}
            >
              <Square size={14} /> Stop
            </Button>
          )}
        </div>
      </div>
      <p className="subtle" style={{ marginBottom: 12 }}>
        Drag each puzzle piece into its slot, click anywhere on the background, or use Left/Right arrows + Enter. Solving a card submits it directly to that worker&apos;s browser.
      </p>
      <CaptchaCardsGrid
        cards={allCards}
        onDone={() => { void cardsPoll.reload(); void reload(); }}
        notice={notice}
        emptyHint={strategyIsCards
          ? 'Start workers with In-app Captcha Cards selected — their puzzles will appear side-by-side here automatically.'
          : 'Choose "In-app Captcha Cards (manual)" as your Captcha Strategy to solve worker captchas right here.'}
      />
    </section>
  );

  const workerBoard = <section className="section-block form-section">
    <div className="section-top">
      <div className="section-title"><Cpu size={18} /><h2>Worker Processes &amp; Logs</h2></div>
      <div className="row-actions">
        <span className="subtle">{shownWorkers.filter(w => w.status === 'running').length} running</span>
        {shownWorkers.some(w => w.status !== 'running') && <Button variant="quiet" disabled={!!busy} onClick={() => void run('wclear', '/admin/zai/generator/workers/clear', { kind: mode }, 'Cleared finished workers')}>Clear finished</Button>}
      </div>
    </div>
    {shownWorkers.length ? <div className="worker-board">{shownWorkers.map(w => <WorkerCard
      key={w.id} w={w} platform={data.platform}
      open={expanded[w.id] ?? w.status === 'running'}
      onToggle={() => setExpanded(s => ({ ...s, [w.id]: !(s[w.id] ?? w.status === 'running') }))}
      onStop={() => void run(`stop-${w.id}`, '/admin/zai/generator/stop', { id: w.id }, `Stopping ${w.id}`)}
      onRemove={() => void run(`rm-${w.id}`, '/admin/zai/generator/workers/remove', { id: w.id }, `Removed ${w.id}`)}
      busy={busy === `stop-${w.id}` || busy === `rm-${w.id}`} notice={notice}
    />)}</div> : <p className="muted">No worker runs recorded in this session yet.</p>}
  </section>;

  if (mode === 'autogen') {
    if (!autoForm) {
      return (
        <div className="loading">
          <Loader2 className="spin" /> Loading Auto Generate…
        </div>
      );
    }
    const active = ['preparing', 'running', 'stopping'].includes(ag.status);
    const goalTotal = ag.config.mode === 'goal' ? ag.config.target : ag.config.attemptLimit;
    const goalCurrent = ag.config.mode === 'goal' ? ag.counts.qualified : ag.counts.completedAttempts;
    const pct = goalTotal > 0 ? Math.min(100, Math.round((goalCurrent / goalTotal) * 100)) : 0;

    return (
      <div className="stack-lg">
        {dialog}
        {mailBanner}
        {tabsBar}
        {viewTab === 'captchas' ? captchasView : (
          <>
            {pendingCardsBanner}
            <section className="section-block form-section">
          <div className="section-top">
            <div className="section-title">
              <Bot size={19} />
              <h2>Auto Generate Controller</h2>
            </div>
            <Badge state={ag.status === 'running' || ag.status === 'completed' ? 'healthy' : ag.status === 'paused' || ag.status === 'interrupted' ? 'cooldown' : ag.status === 'failed' ? 'error' : 'neutral'}>
              {ag.status.toUpperCase()}{ag.reason ? ` · ${ag.reason}` : ''}
            </Badge>
          </div>
          <p className="subtle">
            Runs signup workers until your target qualified Z.ai account count or attempt budget is met. Pauses when email or routing needs repair, stops at the failure limit, and recovers progress after a restart.
          </p>

          <div className="warp-stats" style={{ marginBottom: 12 }}>
            <div><span>Qualified</span><strong>{ag.counts.qualified}</strong></div>
            <div><span>Attempts</span><strong>{ag.counts.completedAttempts} / {ag.counts.attempts}</strong></div>
            <div><span>Active Slots</span><strong>{ag.active}</strong></div>
            <div><span>Duplicates / Failed</span><strong>{ag.counts.duplicates} / {ag.counts.failed}</strong></div>
          </div>

          {(active || ag.counts.attempts > 0) && (
            <div className="progress-block" style={{ marginBottom: 14 }}>
              <Progress value={pct} label="Auto Generate progress" />
              <small>{goalCurrent} of {goalTotal} {ag.config.mode === 'goal' ? 'qualified accounts' : 'attempts'}</small>
            </div>
          )}

          <div className="form-grid three">
            <Field label="Run Mode">
              <Select
                value={autoForm.mode}
                onChange={v => {
                  setAutoDirty(true);
                  setAutoForm(f => f && ({ ...f, mode: v as 'goal' | 'attempts' }));
                }}
              >
                <option value="goal">Reach Target Qualified Count</option>
                <option value="attempts">Fixed Attempt Budget</option>
              </Select>
            </Field>
            <Field label="Target Qualified">
              <input
                type="number"
                min={1}
                max={1000}
                value={autoForm.target}
                onChange={e => {
                  setAutoDirty(true);
                  setAutoForm(f => f && ({ ...f, target: numberOr(e.target.value, f.target) }));
                }}
              />
            </Field>
            <Field label="Max Attempts Cap">
              <input
                type="number"
                min={1}
                max={10000}
                value={autoForm.attemptLimit}
                onChange={e => {
                  setAutoDirty(true);
                  setAutoForm(f => f && ({ ...f, attemptLimit: numberOr(e.target.value, f.attemptLimit) }));
                }}
              />
            </Field>
            <Field label="Concurrency (workers)">
              <input
                type="number"
                min={1}
                max={100}
                value={autoForm.concurrency}
                onChange={e => {
                  setAutoDirty(true);
                  setAutoForm(f => f && ({ ...f, concurrency: numberOr(e.target.value, f.concurrency) }));
                }}
              />
            </Field>
            <Field label="Slot Cooldown (sec)">
              <input
                type="number"
                min={0}
                max={3600}
                value={autoForm.cooldownSeconds}
                onChange={e => {
                  setAutoDirty(true);
                  setAutoForm(f => f && ({ ...f, cooldownSeconds: numberOr(e.target.value, f.cooldownSeconds) }));
                }}
              />
            </Field>
            <Field label="Consecutive Failure Limit">
              <input
                type="number"
                min={1}
                max={100}
                value={autoForm.failureLimit}
                onChange={e => {
                  setAutoDirty(true);
                  setAutoForm(f => f && ({ ...f, failureLimit: numberOr(e.target.value, f.failureLimit) }));
                }}
              />
            </Field>
            <Field label="Attempt Timeout (sec)" hint="Default: 900s (15 min). Auto-extends by +120s once captcha is solved so email verification can finish.">
              <input
                type="number"
                min={60}
                max={3600}
                value={autoForm.timeoutSeconds}
                onChange={e => {
                  setAutoDirty(true);
                  setAutoForm(f => f && ({ ...f, timeoutSeconds: numberOr(e.target.value, f.timeoutSeconds) }));
                }}
              />
            </Field>
            <Field label="Captcha Strategy">
              <Select
                value={autoForm.captcha}
                onChange={v => {
                  setAutoDirty(true);
                  setAutoForm(f => f && ({ ...f, captcha: v as any }));
                }}
              >
                <option value="auto">Auto (computer vision + AI judge)</option>
                <option value="cards">In-app Captcha Cards (manual)</option>
                <option value="mint">Traceless Captcha Mint</option>
                <option value="ai">AI Slider Judge</option>
                <option value="classic">Classic Computer Vision</option>
              </Select>
            </Field>
            <Field label="Browser Display">
              <Select
                value={autoForm.browserDisplay}
                onChange={v => {
                  setAutoDirty(true);
                  setAutoForm(f => f && ({ ...f, browserDisplay: v as 'background' | 'desktop' }));
                }}
              >
                <option value="background">{data.platform === 'linux' ? 'Background (Headless / Xvfb)' : 'Background (Headless)'}</option>
                <option value="desktop">Visible Desktop Window</option>
              </Select>
            </Field>
          </div>

          <div className="field" style={{ marginTop: 8 }}>
            <span>Exit IP Sources</span>
            <div className="chip-row" style={{ marginTop: 6 }}>
              {ALL_IP_SOURCES.map(src => {
                const on = (autoForm.ipSources.length ? autoForm.ipSources : [autoForm.ipSource]).includes(src.id as any);
                return (
                  <button
                    key={src.id}
                    type="button"
                    className={`button ${on ? 'primary' : ''}`}
                    onClick={() => {
                      const next = toggleSource(autoForm.ipSources.length ? autoForm.ipSources : [autoForm.ipSource], src.id) as AutoGenSnap['config']['ipSources'];
                      if (next.length) {
                        setAutoDirty(true);
                        setAutoForm(f => f && ({ ...f, ipSources: next, ipSource: next[0] }));
                      }
                    }}
                  >
                    {src.label}
                  </button>
                );
              })}
            </div>
          </div>

          <div className="form-actions" style={{ marginTop: 14 }}>
            {!active && ag.status !== 'paused' && ag.status !== 'interrupted' && (
              <Button variant="primary" disabled={!!busy} onClick={() => void run('ag-start', '/admin/zai/autogen/start', autoForm, 'Auto Generate started')}>
                <Play size={14} /> Start Auto Generate
              </Button>
            )}
            {(ag.status === 'paused' || ag.status === 'interrupted') && (
              <Button variant="primary" disabled={!!busy} onClick={() => void run('ag-resume', '/admin/zai/autogen/resume', {}, 'Resumed Auto Generate')}>
                <Play size={14} /> Resume
              </Button>
            )}
            {ag.status === 'running' && (
              <Button disabled={!!busy} onClick={() => void run('ag-pause', '/admin/zai/autogen/pause', {}, 'Paused Auto Generate')}>
                <Pause size={14} /> Pause
              </Button>
            )}
            {(active || ag.status === 'paused' || ag.status === 'interrupted') && (
              <Button disabled={!!busy} onClick={() => void run('ag-stop', '/admin/zai/autogen/stop', {}, 'Stop requested')}>
                <Square size={14} /> Stop
              </Button>
            )}
            {!active && ag.status !== 'paused' && (
              <Button disabled={!!busy} onClick={async () => { if (await confirm('Reset Auto Generate counters and event log?', { title: 'Reset Auto Generate progress', confirm: 'Reset' })) void run('ag-reset', '/admin/zai/autogen/reset', {}, 'Reset progress'); }}>
                <RotateCcw size={14} /> Reset Progress
              </Button>
            )}
            <Button disabled={!!busy || !autoDirty} onClick={async () => { if (await run('ag-save', '/admin/zai/autogen/config', autoForm, 'Auto Generate settings saved')) setAutoDirty(false); }}>
              Save Config
            </Button>
          </div>
        </section>

        <section className="section-block form-section">
          <div className="section-top">
            <div className="section-title">
              <Terminal size={18} />
              <h2>Events &amp; Outcome Breakdown</h2>
            </div>
          </div>
          {Object.keys(ag.categories).length > 0 && (
            <div className="chip-row" style={{ marginBottom: 10 }}>
              {Object.entries(ag.categories).map(([cat, count]) => (
                <span key={cat} className={`chip ${cat === 'qualified' ? 'ok' : 'warn'}`}>
                  {cat.replace(/_/g, ' ')}: {count}
                </span>
              ))}
            </div>
          )}
          <div className="code-block text-xs" style={{ maxHeight: 240, overflow: 'auto' }}>
            {ag.events.length ? ag.events.slice(-40).map(ev => `[${when(ev.ts)}] ${ev.message.replace(/\b([0-9a-f]{6})[0-9a-f]{26}-(\d+)\b/gi, '#$2 ($1)')}`).join('\n') : 'No Auto Generate events yet.'}
          </div>
        </section>
        {workerBoard}
          </>
        )}
      </div>
    );
  }

  const isLinux = data.platform === 'linux';
  const isBrowserManual = manualForm.options.captcha === 'manual';

  return (
    <div className="stack-lg">
      {dialog}
      {mailBanner}
      {tabsBar}
      {viewTab === 'captchas' ? captchasView : (
        <>
          {pendingCardsBanner}
          <section className="section-block form-section">
        <div className="section-top">
          <div className="section-title">
            <Wrench size={19} />
            <h2>Manual Z.ai Signup Runner</h2>
          </div>
          <Badge state={data.usableDomains.length ? 'healthy' : 'cooldown'}>
            {data.usableDomains.length ? `Domains: ${data.usableDomains.join(', ')}` : 'No usable domains'}
          </Badge>
        </div>
        <p className="subtle">
          Launches one or more supervised Playwright signup passes with your selected IP sources, captcha solver, AI Judge, and post-signup Start Plan claim options. Accounts auto-import directly into Z.ai Pool.
        </p>

        <div className="form-grid three">
          <Field label="Concurrent Browsers">
            <input type="number" min={1} max={8} value={manualCount} onChange={e => setManualCount(Number(e.target.value) || 1)} />
          </Field>
          <Field label="Captcha Strategy">
            <Select
              value={manualForm.options.captcha}
              onChange={v => {
                setManualDirty(true);
                setManualForm(f => {
                  if (!f) return f;
                  const nextDisplay = v === 'manual' && (f.options.browserDisplay === 'headless' || f.options.browserDisplay === 'virtual')
                    ? 'desktop'
                    : v === 'cards' && (f.options.browserDisplay === 'auto' || f.options.browserDisplay === 'desktop')
                      ? 'headless'
                      : f.options.browserDisplay;
                  return { ...f, options: { ...f.options, captcha: v, browserDisplay: nextDisplay } };
                });
              }}
            >
              <option value="auto">Auto</option>
              <option value="cards">In-app Captcha Cards (manual)</option>
              <option value="mint">Traceless Captcha Mint</option>
              <option value="ai">AI Judge</option>
              <option value="classic">Classic Vision</option>
              <option value="manual">Manual Slider (browser window)</option>
            </Select>
          </Field>
          <Field label="Browser Display" hint={isBrowserManual ? 'Browser-window manual slider requires a visible Desktop Browser.' : undefined}>
            <Select
              disabled={isBrowserManual}
              value={isBrowserManual ? 'desktop' : (!isLinux && manualForm.options.browserDisplay === 'virtual' ? 'auto' : manualForm.options.browserDisplay)}
              onChange={v => {
                setManualDirty(true);
                setManualForm(f => f && ({ ...f, options: { ...f.options, browserDisplay: v as any } }));
              }}
            >
              <option value="auto">{isLinux ? 'Auto (desktop, virtual display on headless Linux)' : 'Auto (Desktop Browser)'}</option>
              <option value="desktop">Desktop Browser</option>
              {isLinux && <option value="virtual">Linux Virtual Display (xvfb-run)</option>}
              <option value="headless">Headless Chromium</option>
            </Select>
          </Field>
          <Field label="Proxy Type Filter">
            <Select
              value={manualForm.options.proxyTypes}
              onChange={v => {
                setManualDirty(true);
                setManualForm(f => f && ({ ...f, options: { ...f.options, proxyTypes: v } }));
              }}
            >
              <option value="all">All (HTTP + SOCKS)</option>
              <option value="socks">SOCKS4/5</option>
              <option value="socks5">SOCKS5 only</option>
              <option value="http">HTTP only</option>
            </Select>
          </Field>
          <Field label="Country Filter (optional)" hint="Comma-separated ISO codes, e.g. US,DE">
            <input
              value={manualForm.options.countryFilter}
              onChange={e => {
                setManualDirty(true);
                setManualForm(f => f && ({ ...f, options: { ...f.options, countryFilter: e.target.value } }));
              }}
              placeholder="Any country"
            />
          </Field>
        </div>

        <div className="field" style={{ marginTop: 8 }}>
          <span>IP Sources</span>
          <div className="chip-row" style={{ marginTop: 6 }}>
            {ALL_IP_SOURCES.map(src => {
              const on = manualForm.options.ipSources.includes(src.id);
              return (
                <button
                  key={src.id}
                  type="button"
                  className={`button ${on ? 'primary' : ''}`}
                  onClick={() => {
                    const next = toggleSource(manualForm.options.ipSources, src.id);
                    if (next.length) {
                      setManualDirty(true);
                      setManualForm(f => f && ({ ...f, options: { ...f.options, ipSources: next } }));
                    }
                  }}
                >
                  {src.label}
                </button>
              );
            })}
          </div>
        </div>

        {manualForm.options.ipSources.includes('pin') && (
          <Field label="Pinned Proxy URL" hint="Used when Pinned Proxy is selected">
            <input
              value={manualForm.options.pinnedProxy}
              onChange={e => {
                setManualDirty(true);
                setManualForm(f => f && ({ ...f, options: { ...f.options, pinnedProxy: e.target.value } }));
              }}
              placeholder="socks5://127.0.0.1:1080"
            />
          </Field>
        )}

        <details className="disclosure" style={{ marginTop: 12 }}>
          <summary>Advanced: AI Judge Endpoint, Python Path &amp; Claim Options</summary>
          <div className="form-grid" style={{ marginTop: 10 }}>
            <Field label="AI Judge Base URL (optional)" hint="Leave empty to use Polygate's own local gateway">
              <input
                value={manualForm.aiJudge.url}
                onChange={e => {
                  setManualDirty(true);
                  setManualForm(f => f && ({ ...f, aiJudge: { ...f.aiJudge, url: e.target.value } }));
                }}
                placeholder="Default: local Polygate /v1"
              />
            </Field>
            <Field label="AI Judge Model">
              <input
                value={manualForm.aiJudge.model}
                onChange={e => {
                  setManualDirty(true);
                  setManualForm(f => f && ({ ...f, aiJudge: { ...f.aiJudge, model: e.target.value } }));
                }}
              />
            </Field>
            <Field label="AI Judge API Key (optional)" hint={manualForm.aiJudge.apiKeySet ? 'Saved encrypted' : ''}>
              <input
                type="password"
                value={judgeKey}
                onChange={e => {
                  setJudgeKey(e.target.value);
                }}
                placeholder={manualForm.aiJudge.apiKeySet ? '•••••••• (saved)' : 'Uses gateway key if empty'}
              />
            </Field>
            <Field label="Custom Python Exe (optional)">
              <input
                value={manualForm.pythonExe}
                onChange={e => {
                  setManualDirty(true);
                  setManualForm(f => f && ({ ...f, pythonExe: e.target.value }));
                }}
                placeholder="Auto-detect genenv / PATH"
              />
            </Field>
          </div>
        </details>

        <Toggle
          checked={manualForm.options.claimStart}
          onChange={v => {
            setManualDirty(true);
            setManualForm(f => f && ({ ...f, options: { ...f.options, claimStart: v } }));
          }}
          label="Claim Start Plan and Global/Weekend Build after signup"
          detail="Runs the billing preview and marketing claim pass when enabled."
        />

        <div className="form-actions" style={{ marginTop: 14 }}>
          <Button
            variant="primary"
            disabled={!!busy}
            onClick={async () => {
              if (starting.current) return;
              starting.current = true;
              setBusy('man-start');
              try {
                await persistOptions(manualForm);
                const launched = await run<{ started?: string[]; error?: string }>(
                  'man-start',
                  '/admin/zai/generator/start',
                  {
                    count: manualCount,
                    ipSources: manualForm.options.ipSources,
                    proxyTypes: manualForm.options.proxyTypes,
                    countryFilter: manualForm.options.countryFilter,
                    pinnedProxy: manualForm.options.pinnedProxy,
                    vpnMode: manualForm.options.vpnMode,
                    vpnPick: manualForm.options.vpnPick,
                    captcha: manualForm.options.captcha,
                    browserDisplay: manualForm.options.browserDisplay,
                    claimStart: manualForm.options.claimStart,
                  },
                );
                // Some workers may have started before a later one failed: say how many run, and why the rest did not.
                if (launched) {
                  const n = launched.started?.length || 0;
                  if (launched.error) notice(`Started ${n} of ${manualCount} signup workers. The rest did not start: ${launched.error}`, 'error');
                  else notice(n === 1 ? 'Launched signup worker' : `Launched ${n} signup workers`);
                }
              } catch (e: any) {
                notice(e.message || 'Could not save signup options', 'error');
              } finally {
                starting.current = false;
                setBusy('');
              }
            }}
          >
            <Play size={14} /> Start Manual Signup ({manualCount})
          </Button>
          <Button disabled={!!busy} onClick={() => void run('man-stop', '/admin/zai/generator/stop', {}, 'Stopped active generator workers')}>
            <Square size={14} /> Stop All Workers
          </Button>
          <Button disabled={!!busy} onClick={async () => {
            const r = await run<any>('imp', '/admin/zai/generator/import-results', {});
            if (r) notice(`Scanned results: imported ${r.imported}, updated ${r.updated}`);
          }}>
            <RefreshCw size={14} /> Import Disk Results
          </Button>
          <Button
            disabled={!!busy || (!manualDirty && !judgeKey)}
            onClick={async () => {
              setBusy('save-gen');
              try {
                // An empty box means "keep the saved key": an empty string would be stored and wipe it.
                await persistOptions(manualForm, judgeKey.trim() || undefined);
                setJudgeKey(current => current === judgeKey ? '' : current);
                notice('Generator settings saved');
              } catch (e: any) {
                notice(e.message || 'Could not save signup options', 'error');
              } finally {
                setBusy('');
              }
            }}
          >
            Save Defaults
          </Button>
        </div>
      </section>

      {workerBoard}
        </>
      )}
    </div>
  );
}
