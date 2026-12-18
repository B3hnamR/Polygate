import { useEffect, useRef, useState } from 'react';
import { AlertCircle, Calendar, CheckCircle2, Gift, Loader2, Play, ShieldCheck, Square, Ticket } from 'lucide-react';
import { api } from '../../api';
import { Badge, Button, Field, Progress, Select, Toggle, usePoll, when } from '../../ui';
import type { Notice } from '../../panels';

type ClaimsSnapshot = {
  batch: {
    running: boolean;
    stopRequested: boolean;
    total: number;
    done: number;
    succeeded: number;
    alreadyClaimed: number;
    failed: number;
    needsCaptcha: number;
    startedAt: number;
    finishedAt: number;
    currentEmail: string;
    lastError: string;
    batchError?: string;
    results: {
      accountId: string;
      email: string;
      ok: boolean;
      claimed: boolean;
      alreadyClaimed: boolean;
      needsCaptcha: boolean;
      route?: string;
      granted: string[];
      error?: string;
    }[];
  };
  schedule: {
    enabled: boolean;
    dailyTime: string;
    utcOffsetHours: number;
    lastRunDate?: string;
    lastRunAt?: number;
    lastError?: string;
  };
  weekend: {
    active: boolean;
    startsAt: number;
    endsAt: number;
    nextStartsAt: number;
    utcOffsetHours: number;
  };
  captcha: {
    enabled: boolean;
    size: number;
    ttlSeconds: number;
    ready: number;
    minted: number;
    failed: number;
  };
};

export function ZaiClaimsPage({ notice }: { notice: Notice }) {
  const { data, reload, error } = usePoll<ClaimsSnapshot>('/admin/zai/claims/status', 2500);
  const [busy, setBusy] = useState('');
  const [includeClaimed, setIncludeClaimed] = useState(false);
  const [dailyOnly, setDailyOnly] = useState(false);
  const [forceDirect, setForceDirect] = useState(true);
  const [planId, setPlanId] = useState('');
  const [sched, setSched] = useState({ enabled: false, dailyTime: '19:02', utcOffsetHours: 8 });
  const [schedDirty, setSchedDirty] = useState(false);
  const [poolCfg, setPoolCfg] = useState({ size: 0, ttlSeconds: 75 });
  const [poolDirty, setPoolDirty] = useState(false);
  const scheduleRevision = useRef(0);
  const poolRevision = useRef(0);

  useEffect(() => {
    if (data && !schedDirty) {
      setSched({
        enabled: !!data.schedule.enabled,
        dailyTime: data.schedule.dailyTime || '19:02',
        utcOffsetHours: data.schedule.utcOffsetHours ?? 8,
      });
    }
    if (data && !poolDirty) {
      setPoolCfg({
        size: data.captcha.size ?? 0,
        ttlSeconds: data.captcha.ttlSeconds ?? 75,
      });
    }
  }, [data, schedDirty, poolDirty]);

  async function run<T = any>(name: string, path: string, body: unknown, okMsg = ''): Promise<T | null> {
    setBusy(name);
    try {
      const res = await api(path, body);
      if (okMsg) notice(okMsg);
      await reload();
      return res as T;
    } catch (e: any) {
      notice(e?.message || String(e), 'error');
      return null;
    } finally {
      setBusy('');
    }
  }

  if (!data && error) {
    return (
      <div className="error-banner" role="alert">
        <AlertCircle size={16} />
        <span>{error}</span>
        <Button onClick={() => void reload()}>Try again</Button>
      </div>
    );
  }
  if (!data) {
    return (
      <div className="loading">
        <Loader2 className="spin" /> Loading Batch Claims &amp; Schedule…
      </div>
    );
  }

  const { batch, weekend, captcha, schedule } = data;
  const pct = batch.total > 0 ? Math.round((batch.done / batch.total) * 100) : 0;

  return (
    <div className="stack-lg">
      <section className="section-block form-section">
        <div className="section-top">
          <div className="section-title">
            <Gift size={19} />
            <h2>Batch Billing Claims (Pure HTTP + Captcha Mint)</h2>
          </div>
          <Badge state={weekend.active ? 'healthy' : 'neutral'}>
            {weekend.active ? 'Weekend Drop Active' : `Next drop ${when(weekend.nextStartsAt)}`}
          </Badge>
        </div>
        <p className="subtle">
          Claims Start Plan and Global/Weekend Build offers for saved successful signups without a recorded grant. Accounts run one at a time; this does not create new signups.
        </p>

        <div className="form-grid three">
          <Field label="Specific Plan ID (optional)" hint="Leave empty to claim all eligible offers">
            <input value={planId} onChange={e => setPlanId(e.target.value)} placeholder="Auto-discover offers" />
          </Field>
          <div style={{ display: 'flex', flexDirection: 'column', gap: 6, justifyContent: 'center' }}>
            <Toggle checked={includeClaimed} onChange={setIncludeClaimed} label="Include accounts with active Start Plan" detail="Still checks for rotating campaign cards" />
          </div>
          <div style={{ display: 'flex', flexDirection: 'column', gap: 6, justifyContent: 'center' }}>
            <Toggle checked={dailyOnly} onChange={setDailyOnly} label="Campaign drops only" detail="Filter to ZCODE GLOBAL / WEEKEND BUILD cards" />
          </div>
        </div>
        <Field label="Batch Claim Connection">
          <Select aria-label="Batch Claim Connection" value={forceDirect ? 'direct' : 'proxy'} disabled={batch.running || !!busy} onChange={v => setForceDirect(v === 'direct')}>
            <option value="direct">Direct (no proxy)</option>
            <option value="proxy">Proxy pool, then direct</option>
          </Select>
        </Field>

        <div className="form-actions">
          {!batch.running ? (
            <>
              <Button variant="primary" disabled={!!busy} onClick={() => void run('start', '/admin/zai/claims/start', { forceDirect, includeAlreadyClaimed: includeClaimed, dailyOnly, ...(planId.trim() ? { planId: planId.trim() } : {}) }, 'Batch claim started')}>
                <Play size={14} /> Claim All Pending
              </Button>
              <Button disabled={!!busy} onClick={() => void run('dry', '/admin/zai/claims/start', { forceDirect, dryRun: true, includeAlreadyClaimed: includeClaimed, dailyOnly, ...(planId.trim() ? { planId: planId.trim() } : {}) }, 'Dry run check started')}>
                Dry Run (Check Offers)
              </Button>
            </>
          ) : (
            <Button variant="primary" disabled={!!busy} onClick={() => void run('stop', '/admin/zai/claims/stop', {}, 'Stop requested')}>
              <Square size={14} /> Stop Batch
            </Button>
          )}
        </div>

        {(batch.batchError || batch.lastError) && (
          <div className="dialog-note error" role="alert" style={{ marginTop: 12 }}>
            <AlertCircle size={15} />
            <p>{batch.batchError || batch.lastError}</p>
          </div>
        )}

        {(batch.running || batch.done > 0) && (
          <div style={{ marginTop: 14 }}>
            <div className="progress-block">
              <Progress value={batch.total ? pct : 100} label="Batch claim progress" />
              <small>
                {batch.running ? `Processing ${batch.currentEmail || '…'} (${batch.done}/${batch.total})` : `Finished ${batch.done}/${batch.total} · Claimed: ${batch.succeeded} · Already held: ${batch.alreadyClaimed} · Failed: ${batch.failed}`}
              </small>
            </div>
            {batch.results.length > 0 && (
              <div className="table-wrap" style={{ marginTop: 10, maxHeight: 320, overflow: 'auto' }}>
                <table>
                  <thead>
                    <tr>
                      <th>Account</th>
                      <th>Outcome</th>
                      <th>Granted Plans</th>
                      <th>Route</th>
                      <th>Detail</th>
                    </tr>
                  </thead>
                  <tbody>
                    {batch.results.map(r => (
                      <tr key={r.accountId}>
                        <td className="mono">{r.email}</td>
                        <td>
                          <Badge state={r.claimed ? 'healthy' : r.alreadyClaimed ? 'neutral' : r.needsCaptcha ? 'cooldown' : 'error'}>
                            {r.alreadyClaimed ? 'Already active' : r.claimed ? 'Claimed' : r.needsCaptcha ? 'Captcha needed' : 'Failed'}
                          </Badge>
                        </td>
                        <td className="mono">{r.granted.join(', ') || '-'}</td>
                        <td>{r.route || '-'}</td>
                        <td className="muted cell-wrap">{r.error || (r.ok ? 'OK' : '-')}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
          </div>
        )}
      </section>

      <div className="overview-pair">
        <section className="section-block form-section">
          <div className="section-top">
            <div className="section-title">
              <Calendar size={18} />
              <h2>Daily Claim Schedule</h2>
            </div>
            <Badge state={schedule.enabled ? 'healthy' : 'neutral'}>{schedule.enabled ? 'Active' : 'Disabled'}</Badge>
          </div>
          <p className="subtle">Runs a daily claim pass after the configured time (UTC+8 tracks Beijing drops automatically).</p>
          {schedule.lastError && (
            <div className="dialog-note error" role="alert" style={{ marginBottom: 10 }}>
              <AlertCircle size={15} />
              <p>{schedule.lastError}</p>
            </div>
          )}
          <div className="form-grid">
            <Field label="Daily Time (HH:MM)">
              <input
                value={sched.dailyTime}
                onChange={e => {
                  scheduleRevision.current++;
                  setSchedDirty(true);
                  setSched(s => ({ ...s, dailyTime: e.target.value }));
                }}
                placeholder="19:02"
              />
            </Field>
            <Field label="UTC Offset (hours)">
              <Select
                value={String(sched.utcOffsetHours)}
                onChange={v => {
                  scheduleRevision.current++;
                  setSchedDirty(true);
                  setSched(s => ({ ...s, utcOffsetHours: Number(v) }));
                }}
              >
                <option value="8">UTC+8 (Beijing / Drops)</option>
                <option value="3.5">UTC+3:30 (Tehran)</option>
                <option value="0">UTC (0)</option>
              </Select>
            </Field>
          </div>
          <Toggle
            checked={sched.enabled}
            onChange={v => {
              scheduleRevision.current++;
              setSchedDirty(true);
              setSched(s => ({ ...s, enabled: v }));
            }}
            label="Enable Daily Claim Scheduler"
          />
          {schedule.lastRunDate && (
            <p className="muted" style={{ marginTop: 8 }}>
              Last run: <strong>{schedule.lastRunDate}</strong>{schedule.lastRunAt ? ` (${when(schedule.lastRunAt)})` : ''}
            </p>
          )}
          <div className="form-actions">
            <Button variant="primary" disabled={!!busy} onClick={async () => {
              const revision = scheduleRevision.current;
              if (await run('sched', '/admin/zai/claims/schedule', sched, 'Claim schedule saved') && scheduleRevision.current === revision) setSchedDirty(false);
            }}>
              Save Schedule
            </Button>
            <Button disabled={!!busy} onClick={() => void run('run-now', '/admin/zai/claims/schedule', { runNow: true }, 'Triggered scheduled claim pass')}>
              Run Now
            </Button>
          </div>
        </section>

        <section className="section-block form-section">
          <div className="section-top">
            <div className="section-title">
              <Ticket size={18} />
              <h2>Captcha-Mint Prefetch Pool</h2>
            </div>
            <Badge state={captcha.enabled ? 'healthy' : 'neutral'}>{captcha.enabled ? `${captcha.ready}/${captcha.size} ready` : 'On-demand'}</Badge>
          </div>
          <p className="subtle">
            Pre-mints single-use Aliyun traceless captcha tickets using Bun + happy-dom so claims don&apos;t wait 10-20s per ticket.
          </p>
          <div className="warp-stats" style={{ marginBottom: 10 }}>
            <div><span>Ready</span><strong>{captcha.ready}</strong></div>
            <div><span>Minted</span><strong>{captcha.minted}</strong></div>
            <div><span>Failed</span><strong>{captcha.failed}</strong></div>
          </div>
          <div className="form-grid">
            <Field label="Prefetch Pool Size" hint="0 disables background pre-minting">
              <input
                type="number"
                min={0}
                max={10}
                value={poolCfg.size}
                onChange={e => {
                  poolRevision.current++;
                  setPoolDirty(true);
                  setPoolCfg(c => ({ ...c, size: Number(e.target.value) }));
                }}
              />
            </Field>
            <Field label="Ticket TTL (sec)" hint="Max 90s (Aliyun cutoff)">
              <input
                type="number"
                min={15}
                max={90}
                value={poolCfg.ttlSeconds}
                onChange={e => {
                  poolRevision.current++;
                  setPoolDirty(true);
                  setPoolCfg(c => ({ ...c, ttlSeconds: Number(e.target.value) }));
                }}
              />
            </Field>
          </div>
          <div className="form-actions">
            <Button variant="primary" disabled={!!busy} onClick={async () => {
              const revision = poolRevision.current;
              if (await run('cap-cfg', '/admin/zai/captcha/config', poolCfg, 'Captcha pool updated') && poolRevision.current === revision) setPoolDirty(false);
            }}>
              Save Pool Config
            </Button>
            <Button disabled={!!busy} onClick={async () => {
              const r = await run<any>('cap-test', '/admin/zai/captcha/mint', {});
              if (r?.ok) notice(`Minted test captcha ticket cleanly (${r.length} chars, region ${r.region})`);
            }}>
              <ShieldCheck size={14} /> Test Sidecar Mint
            </Button>
          </div>
        </section>
      </div>
    </div>
  );
}
