import {usePoolControls} from '../../pool-controls';
import { Fragment, useCallback, useEffect, useState } from 'react';
import {
  AlertCircle,
  CheckCircle2,
  ChevronDown,
  ChevronUp,
  Copy,
  Download,
  ExternalLink,
  Flame,
  KeyRound,
  Loader2,
  LogOut,
  Plus,
  RefreshCw,
  RotateCcw,
  Sparkles,
  Trash2,
  Upload,
} from 'lucide-react';
import { api } from '../../api';
import { useConfirm } from '../../confirm';
import { AccountSearch } from '../../account-search';
import { Badge, Button, Empty, Field, Select, when } from '../../ui';
import type { Notice } from '../../panels';

export type PublicFreebuffAccount = {
  id: string;
  name: string;
  kind: 'cookie' | 'bearer';
  tokenHint: string;
  enabled: boolean;
  addedAt: number;
  lastUsed: number;
  status: string;
  lastError: string;
  lastErrAt: number;
  userId?: string;
  email: string;
  accessTier: string;
  countryCode: string;
  freebucksBalance: number | null;
  dailyRemaining: number | null;
  dailyLimit: number | null;
  dailyResetAt: string;
  freebucks?: {
    daily?: { limit: number; spent: number; remaining: number; streakBonus?: number; resetAt?: string; note?: string };
    wallet?: { balance: number; monthlyBonus?: number; nextBonusAt?: string };
    monthlyAllowance?: { limitUsd: number; spentUsd: number; remainingUsd: number; resetAt?: string };
    prices?: Record<string, number>;
  } | null;
  subscription?: {
    tierId?: string;
    displayName?: string;
    active?: boolean;
    usage?: {
      dayUsed: number;
      dayLimit: number;
      fiveDayUsed: number;
      fiveDayLimit: number;
      monthUsed: number;
      monthLimit: number;
      dayPremiumUsed: number;
      dayPremiumLimit: number;
      dayResetAt?: string;
      periodEndsAt?: string;
    };
  } | null;
  streak?: {
    streak: number;
    todayUsed: boolean;
    todayCredited?: boolean | null;
    freebucksDailyBonus?: number | null;
    nextResetAt?: string;
    timeZone?: string;
  } | null;
  cloudTurns?: {
    enabled: boolean;
    arm: string | null;
  } | null;
  sessionStatus: string;
  instanceId: string;
  expiresAt: string;
  checkedAt: number;
  rateLimitsByModel?: Record<string, any> | null;
  hasOauthSession?: boolean;
  healthScore: number;
  circuitState: 'closed' | 'open' | 'half_open';
  cooldownUntil: number | null;
  cooldownSeconds: number | null;
  trips: number;
  breakerReason: string;
  lastOkAt: number;
};

export type FreebuffLoginSnapshot = {
  state: 'idle' | 'starting' | 'awaiting_user' | 'done' | 'cancelled' | 'expired' | 'error';
  launchUrl: string;
  hostedLoginUrl: string;
  loopbackActive: boolean;
  expiresAt: string;
  email: string;
  accountId: string;
  error: string;
};

export type FreebuffPoolAvail = {
  total: number;
  enabled: number;
  ready: number;
  cooling: number;
  cookieCount: number;
  bearerCount: number;
  totalFreebucks: number;
  totalDailyRemaining?: number;
  activeStreaks?: number;
  workspaceEnabled: boolean;
  deviceWorkerRunning: boolean;
};

export type FreebuffDataResponse = {
  accounts: PublicFreebuffAccount[];
  pool: FreebuffPoolAvail;
  settings: any;
  models: any[];
  catalog?: {
    enabled: boolean;
    active: boolean;
    accountCount: number;
    version: string;
    issuedAt: number;
    refreshAt: number;
    fetchIdHint: string;
    plansUrl: string;
    rowCount: number;
    rows: any[];
    sections: any[];
    costLadder: {
      stops: Array<{ stop: string; label: string; tooltip: string; rowKey?: string; effort?: string; state: string }>;
      top: string;
      newTab: string;
      resetsAt: string;
    } | null;
  };
  deviceKey?: {
    available: boolean;
    hasKey: boolean;
    publicKeyHint: string;
    registrationsCount: number;
  };
  login?: FreebuffLoginSnapshot;
  ads: {
    requests: number;
    impressionsConfirmed: number;
    lastError: string | null;
    policy?: Record<string, any> | null;
    lastPolicyAt?: number;
  };
  pending: { runId: string; workspaceId: string; createdAt: string } | null;
  deviceWorker: {
    running: boolean;
    state?: 'stopped' | 'connecting' | 'connected' | 'reconnecting';
    protocolVersion?: number;
    safetyMode?: 'read_only' | 'full_tools';
    startedAt: number;
    sessionIdMasked: string;
    projectId?: string;
    bindingIdMasked?: string;
    operationsHandled: number;
    activeBackgroundPids?: number;
    journalCount?: number;
    lastEventAt: number;
    lastError: string;
    cwd: string;
  };
};

const isLoginPending = (s?: FreebuffLoginSnapshot | null) =>
  !!s && (s.state === 'starting' || s.state === 'awaiting_user');

export function FreebuffAccounts({
  data,
  onData,
  onImported,
  onChanged,
  notice,
}: {
  data: FreebuffDataResponse | null;
  onData: (next: FreebuffDataResponse) => void;
  onImported: () => void;
  onChanged?: () => void;
  notice: Notice;
}) {
  const [query, setQuery] = useState('');
  const [kindFilter, setKindFilter] = useState<'all' | 'bearer' | 'cookie'>('all');
  const [enabledOnly, setEnabledOnly] = useState(false);
  const [addingManual, setAddingManual] = useState(false);
  const [importingBulk, setImportingBulk] = useState(false);
  const [manualName, setManualName] = useState('');
  const [manualKind, setManualKind] = useState<'auto' | 'cookie' | 'bearer'>('auto');
  const [manualToken, setManualToken] = useState('');
  const [bulkText, setBulkText] = useState('');
  const [openDetailsId, setOpenDetailsId] = useState('');
  const [threadsFor, setThreadsFor] = useState('');
  const [threadsList, setThreadsList] = useState<any[]>([]);
  const [login, setLogin] = useState<FreebuffLoginSnapshot | null>(data?.login || null);
  const [busy, setBusy] = useState('');
  const [error, setError] = useState('');
  const { confirm, dialog } = useConfirm();

  useEffect(() => {
    if (data?.login) setLogin(data.login);
  }, [data?.login?.state, data?.login?.launchUrl, data?.login?.accountId]);

  const reload = useCallback(async () => {
    try {
      const next = (await api('/admin/freebuff')) as FreebuffDataResponse;
      onData(next);
      if (next.login) setLogin(next.login);
      setError('');
    } catch (e: any) {
      setError(e.message || String(e));
    }
  }, [onData]);

  useEffect(() => {
    if (!data) void reload();
  }, [data, reload]);

  const loginActive = isLoginPending(login);

  useEffect(() => {
    if (!loginActive) return;
    let alive = true;
    const poll = () => {
      void api('/admin/freebuff/login/status')
        .then((res: any) => {
          if (!alive || !res?.login) return;
          const next = res.login as FreebuffLoginSnapshot;
          setLogin(next);
          if (next.state === 'done') {
            void reload().then(() => onImported());
            notice(`Signed in with Freebuff${next.email ? ` (${next.email})` : ''}`);
          }
        })
        .catch(() => {});
    };
    const timer = setInterval(poll, 2000);
    return () => {
      alive = false;
      clearInterval(timer);
    };
  }, [loginActive, reload, onImported, notice]);

  async function run<T = any>(tag: string, fn: () => Promise<T>) {
    setBusy(tag);
    setError('');
    try {
      const res = await fn();
      if ((res as any)?.accounts) onData(res as FreebuffDataResponse);
      else await reload();
      return res;
    } catch (e: any) {
      setError(e.message || String(e));
      return null;
    } finally {
      setBusy('');
    }
  }

  async function startOAuth() {
    setBusy('login');
    setError('');
    try {
      const res = (await api('/admin/freebuff/login/start', {})) as FreebuffDataResponse;
      onData(res);
      if (res.login) setLogin(res.login);
    } catch (e: any) {
      setError(e.message || String(e));
    } finally {
      setBusy('');
    }
  }

  async function cancelOAuth() {
    setBusy('login-cancel');
    try {
      const res = (await api('/admin/freebuff/login/cancel', {})) as FreebuffDataResponse;
      onData(res);
      setLogin(null);
    } catch (e: any) {
      setError(e.message || String(e));
    } finally {
      setBusy('');
    }
  }

  async function submitManual(e: React.FormEvent) {
    e.preventDefault();
    if (!manualToken.trim()) return;
    const res = await run('add', () =>
      api('/admin/freebuff/add', {
        name: manualName.trim() || undefined,
        token: manualToken.trim(),
        ...(manualKind !== 'auto' ? { kind: manualKind } : {}),
      }),
    );
    if (res) {
      setManualName('');
      setManualToken('');
      setAddingManual(false);
      onImported();
      notice(res.created ? 'Freebuff credential added' : 'Freebuff credential updated');
    }
  }

  async function submitBulk(e: React.FormEvent) {
    e.preventDefault();
    if (!bulkText.trim()) return;
    const res = await run('import', () => api('/admin/freebuff/import', { text: bulkText.trim() }));
    if (res) {
      setBulkText('');
      setImportingBulk(false);
      onImported();
      notice(
        `Imported Freebuff credentials: ${res.added} added, ${res.updated} updated${res.skipped ? `, ${res.skipped} skipped` : ''}`,
      );
    }
  }

  async function exportAll() {
    setBusy('export');
    setError('');
    try {
      const out = await api('/admin/freebuff/export', {});
      await navigator.clipboard.writeText(JSON.stringify(out, null, 2));
      notice('Freebuff credential export copied to clipboard');
    } catch (e: any) {
      setError(e.message || String(e));
    } finally {
      setBusy('');
    }
  }

  async function viewThreads(accountId: string) {
    if (threadsFor === accountId) {
      setThreadsFor('');
      setThreadsList([]);
      return;
    }
    setBusy(`threads:${accountId}`);
    setError('');
    try {
      const res = await api('/admin/freebuff/threads', { id: accountId });
      setThreadsFor(accountId);
      setThreadsList(Array.isArray(res?.threads) ? res.threads : []);
    } catch (e: any) {
      setError(e.message || String(e));
    } finally {
      setBusy('');
    }
  }

  async function deleteThread(accountId: string, threadId: string) {
    setBusy(`delthread:${threadId}`);
    setError('');
    try {
      await api('/admin/freebuff/threads/delete', { id: accountId, threadId });
      setThreadsList(prev => prev.filter(t => t.id !== threadId));
      notice('Thread deleted');
    } catch (e: any) {
      setError(e.message || String(e));
    } finally {
      setBusy('');
    }
  }

  async function sessionAction(accountId: string, action: 'renew' | 'reuse' | 'release') {
    const r = await run(`sess:${action}:${accountId}`, () =>
      api('/admin/freebuff/account/session', { id: accountId, action }),
    );
    if (r) {
      onImported();
      notice(
        action === 'release'
          ? 'Session released'
          : action === 'renew'
            ? 'Session hour renewed'
            : 'Session reused',
      );
    }
  }

  const healthTools=usePoolControls('freebuff',reload,onChanged);
  const accounts = data?.accounts || [];
  const pool = data?.pool;
  const shown = accounts.filter(a => {
    if (enabledOnly && !a.enabled) return false;
    if (kindFilter !== 'all' && a.kind !== kindFilter) return false;
    const q = query.trim().toLowerCase();
    if (!q) return true;
    return [a.name, a.email, a.kind, a.accessTier, a.countryCode, a.status, a.tokenHint]
      .join(' ')
      .toLowerCase()
      .includes(q);
  });

  return (
    <div className="zai-box">
      {dialog}
      <div className="dialog-note info" style={{ marginBottom: 14 }}>
        <AlertCircle size={15} />
        <p>
          CLI v0.2.39 protocol supported: browser OAuth + loopback sign-in, server-driven model catalog, Ed25519 signing, gzip requests, and Freebucks/streak telemetry. Legacy web chat (<code>409 chat_moved</code>) and direct non-CLI PAT completions (<code>403 free_mode_cli_required</code>) remain controlled upstream.
        </p>
      </div>

      {accounts.length > 0 && (
        <div className="pool-kpi-grid" style={{ marginBottom: 14 }}>
          <div className="pool-kpi">
            <span className="pool-kpi-label">Accounts</span>
            <strong className="pool-kpi-value">{pool?.total ?? 0}</strong>
          </div>
          <div className="pool-kpi">
            <span className="pool-kpi-label">Ready</span>
            <strong className={`pool-kpi-value ${(pool?.ready ?? 0) > 0 ? 'good' : ''}`}>
              {pool?.ready ?? 0}
            </strong>
          </div>
          <div className="pool-kpi">
            <span className="pool-kpi-label">Circuit Open</span>
            <strong className={`pool-kpi-value ${(pool?.cooling ?? 0) > 0 ? 'amber' : ''}`}>
              {pool?.cooling ?? 0}
            </strong>
          </div>
          <div className="pool-kpi">
            <span className="pool-kpi-label">Freebucks (Wallet / Daily)</span>
            <strong className="pool-kpi-value compact mono">
              {(pool?.totalFreebucks ?? 0).toLocaleString()} / {(pool?.totalDailyRemaining ?? 0).toLocaleString()}
            </strong>
          </div>
          <div className="pool-kpi">
            <span className="pool-kpi-label">Active Streaks</span>
            <strong className="pool-kpi-value">{pool?.activeStreaks ?? 0}</strong>
          </div>
        </div>
      )}

      <div className="zai-actions-bar">
        <Button variant="primary" disabled={!!busy || loginActive} onClick={() => void startOAuth()}>
          {loginActive ? <Loader2 size={14} className="spin" /> : <KeyRound size={14} />}{' '}
          {loginActive ? 'Waiting for Sign-in…' : 'Sign in with Freebuff'}
        </Button>
        <Button
          disabled={!!busy}
          onClick={() => {
            setAddingManual(!addingManual);
            setImportingBulk(false);
          }}
        >
          <Plus size={14} /> {addingManual ? 'Close' : 'Add credential'}
        </Button>
        <Button
          disabled={!!busy}
          onClick={() => {
            setImportingBulk(!importingBulk);
            setAddingManual(false);
          }}
        >
          <Upload size={14} /> {importingBulk ? 'Close' : 'Import JSON / lines'}
        </Button>
        {accounts.length > 0 && (
          <>
            <Button
              disabled={!!busy}
              onClick={() =>
                void run('probe-all', () => api('/admin/freebuff/probe-all', {})).then(r => {
                  if (r?.summary) {
                    onImported();
                    notice(`Probed ${r.summary.total} account(s): ${r.summary.ok} ok, ${r.summary.failed} failed`);
                  }
                })
              }
            >
              {busy === 'probe-all' ? <Loader2 size={14} className="spin" /> : <RefreshCw size={14} />} Probe all
            </Button>
            <Button disabled={!!busy} onClick={() => void exportAll()}>
              <Download size={14} /> Export JSON
            </Button>
          </>
        )}
      </div>

      {login &&
        login.state !== 'idle' &&
        login.state !== 'cancelled' &&
        (loginActive || login.error || login.state === 'done') && (
          <div
            className={`dialog-note ${login.error || login.state === 'expired' ? 'error' : login.state === 'done' ? 'good' : 'info'}`}
            style={{ marginBottom: 14, flexWrap: 'wrap' }}
          >
            {loginActive ? (
              <Loader2 size={15} className="spin" />
            ) : login.error || login.state === 'expired' ? (
              <AlertCircle size={15} />
            ) : (
              <CheckCircle2 size={15} />
            )}
            {loginActive && (login.launchUrl || login.hostedLoginUrl) ? (
              <div style={{ flex: 1, minWidth: 220 }}>
                <p style={{ margin: '0 0 8px' }}>
                  <strong>Complete Freebuff sign-in in your browser:</strong> approve access and PolyGate will import the PAT automatically.{' '}
                  {login.loopbackActive && <Badge state="available">Loopback auto-confirm active</Badge>}
                  {login.expiresAt && <span className="muted"> · Expires {when(Date.parse(login.expiresAt))}</span>}
                </p>
                <div className="fb-chip-row">
                  <a
                    className="button primary"
                    href={login.launchUrl || login.hostedLoginUrl}
                    target="_blank"
                    rel="noreferrer noopener"
                  >
                    <ExternalLink size={14} /> Open Freebuff Sign-In
                  </a>
                  {login.hostedLoginUrl && (
                    <Button
                      onClick={() => {
                        void navigator.clipboard.writeText(login.hostedLoginUrl).then(
                          () => notice('Sign-in link copied'),
                          () => notice('Clipboard unavailable', 'error'),
                        );
                      }}
                    >
                      <Copy size={14} /> Copy link
                    </Button>
                  )}
                  <Button disabled={busy === 'login-cancel'} onClick={() => void cancelOAuth()}>
                    Cancel
                  </Button>
                </div>
              </div>
            ) : (
              <p style={{ flex: 1 }}>
                {login.error ||
                  (login.state === 'done'
                    ? `Signed in and imported ${login.email || 'Freebuff account'}.`
                    : 'Preparing Freebuff OAuth session…')}
              </p>
            )}
          </div>
        )}

      {error && (
        <div className="dialog-note error" role="alert" style={{ marginBottom: 12 }}>
          <AlertCircle size={15} />
          <p>{error}</p>
        </div>
      )}

      {addingManual && (
        <form className="section-block form-section" style={{ marginBottom: 16 }} onSubmit={e => void submitManual(e)}>
          <h2>Add Freebuff Cookie or Bearer PAT</h2>
          <div className="form-grid">
            <Field label="Label (optional)">
              <input value={manualName} onChange={e => setManualName(e.target.value)} placeholder="Account name" />
            </Field>
            <Field label="Credential type">
              <Select value={manualKind} onChange={v => setManualKind(v as any)}>
                <option value="auto">Auto-detect (Cookie vs PAT)</option>
                <option value="bearer">Bearer PAT (Codebuff CLI / API token)</option>
                <option value="cookie">Web Cookie (__Secure-next-auth.session-token=...)</option>
              </Select>
            </Field>
          </div>
          <Field
            label="Cookie string or Bearer token"
            hint="Stored locally in Polygate's encrypted vault and masked in all responses."
          >
            <textarea
              rows={3}
              required
              spellCheck={false}
              autoComplete="off"
              value={manualToken}
              onChange={e => setManualToken(e.target.value)}
              placeholder="cb_...  or  __Secure-next-auth.session-token=..."
            />
          </Field>
          <div className="form-actions">
            <Button onClick={() => setAddingManual(false)}>Cancel</Button>
            <Button type="submit" variant="primary" disabled={!!busy || !manualToken.trim()}>
              {busy === 'add' ? 'Saving…' : 'Save credential'}
            </Button>
          </div>
        </form>
      )}

      {importingBulk && (
        <form className="section-block form-section" style={{ marginBottom: 16 }} onSubmit={e => void submitBulk(e)}>
          <h2>Bulk Import Cookies, PATs, or Freebuff-2API tokens.json</h2>
          <Field label="Paste tokens.json, JSON array, or one credential per line">
            <textarea
              rows={6}
              required
              spellCheck={false}
              autoComplete="off"
              value={bulkText}
              onChange={e => setBulkText(e.target.value)}
              placeholder={'{"tokens": [{"token": "...", "kind": "bearer"}]}\n# or one token/cookie per line'}
            />
          </Field>
          <div className="form-actions">
            <Button onClick={() => setImportingBulk(false)}>Cancel</Button>
            <Button type="submit" variant="primary" disabled={!!busy || !bulkText.trim()}>
              {busy === 'import' ? 'Importing…' : 'Import credentials'}
            </Button>
          </div>
        </form>
      )}

      {accounts.length > 0 && (
        <div className="fb-pill-row" role="group" aria-label="Credential kind filter">
          {(
            [
              ['all', `All (${accounts.length})`],
              ['bearer', `Bearer PAT (${pool?.bearerCount ?? 0})`],
              ['cookie', `Web Cookie (${pool?.cookieCount ?? 0})`],
            ] as const
          ).map(([val, label]) => (
            <button
              key={val}
              type="button"
              className={`fb-pill ${kindFilter === val ? 'active' : ''}`}
              onClick={() => setKindFilter(val)}
            >
              {label}
            </button>
          ))}
        </div>
      )}

      {healthTools.controls(shown)}
      <AccountSearch
        provider="Freebuff"
        query={query}
        setQuery={setQuery}
        enabledOnly={enabledOnly}
        setEnabledOnly={setEnabledOnly}
        count={healthTools.apply(shown).length}
        total={accounts.length}
      />

      {accounts.length === 0 ? (
        <Empty icon={KeyRound} title="No Freebuff credentials yet">
          Click <strong>Sign in with Freebuff</strong> above to sign in with your browser automatically, or paste a Bearer PAT / Cookie manually.
        </Empty>
      ) : !shown.length ? (
        <p className="muted" role="status">
          No matching Freebuff accounts.
        </p>
      ) : (
        <section className="section-block">
          <div className="table-wrap">
            <table>
              <thead>
                <tr>
                  <th>Account</th>
                  <th>Economy (Daily / Wallet / Plan)</th>
                  <th>Circuit &amp; Status</th>
                  <th />
                </tr>
              </thead>
              <tbody>
                {healthTools.apply(shown).map(a => {
                  const daily = a.freebucks?.daily;
                  const limit = daily?.limit ?? a.dailyLimit;
                  const remaining = daily?.remaining ?? a.dailyRemaining;
                  const pct =
                    typeof limit === 'number' && limit > 0 && typeof remaining === 'number'
                      ? Math.max(0, Math.min(100, Math.round((remaining / limit) * 100)))
                      : null;
                  const monthly = a.freebucks?.monthlyAllowance;
                  const isOpen = openDetailsId === a.id;

                  return (
                    <Fragment key={a.id}>
                      <tr>
                        <td>
                          <div className="fb-chip-row">
                            <strong>{a.name}</strong>
                            <Badge state={a.kind === 'cookie' ? 'available' : 'neutral'}>
                              {a.kind === 'cookie' ? 'Cookie' : 'PAT'}
                            </Badge>
                            {a.streak && a.streak.streak > 0 && (
                              <span className="inline-label" title="Daily usage streak">
                                <Flame size={11} style={{ verticalAlign: -1, marginRight: 2 }} />
                                {a.streak.streak}d
                              </span>
                            )}
                            {a.cloudTurns && (
                              <span className="inline-label" title={`Cloud turns arm: ${a.cloudTurns.arm || 'default'}`}>
                                {a.cloudTurns.enabled ? 'Cloud' : 'Local'}
                              </span>
                            )}
                          </div>
                          <small className="mono muted">
                            {a.email || a.tokenHint}
                            {a.accessTier ? ` · ${a.accessTier}` : ''}
                            {a.countryCode ? ` · ${a.countryCode}` : ''}
                          </small>
                        </td>
                        <td>
                          <div className="fb-economy-row">
                            {pct !== null ? (
                              <div className="fb-meter-wrap" title={daily?.note || 'Daily Freebucks pool'}>
                                <span>
                                  Daily {remaining}/{limit}
                                  {daily?.streakBonus ? ` (+${daily.streakBonus})` : ''}
                                </span>
                                <span className="fb-meter">
                                  <i
                                    className={`fb-meter-fill ${pct <= 10 ? 'bad' : pct <= 30 ? 'warn' : ''}`}
                                    style={{ width: `${pct}%` }}
                                  />
                                </span>
                              </div>
                            ) : (
                              <span className="muted">Daily: —</span>
                            )}
                            <small className="muted">
                              Wallet: {a.freebucksBalance !== null ? `${a.freebucksBalance} FB` : '—'}
                              {monthly && monthly.limitUsd > 0
                                ? ` · $${monthly.remainingUsd.toFixed(2)}/$${monthly.limitUsd.toFixed(2)}`
                                : ''}
                              {a.subscription?.displayName ? ` · ${a.subscription.displayName}` : ''}
                            </small>
                          </div>
                        </td>
                        <td>
                          <Badge
                            state={
                              !a.enabled
                                ? 'neutral'
                                : a.circuitState === 'open' || a.circuitState === 'half_open'
                                  ? 'cooldown'
                                  : a.status === 'ok'
                                    ? 'available'
                                    : a.status === 'error'
                                      ? 'unavailable'
                                      : 'unchecked'
                            }
                          >
                            {!a.enabled
                              ? 'Disabled'
                              : a.circuitState === 'open'
                                ? `Open (${a.cooldownSeconds ?? 0}s)`
                                : a.circuitState === 'half_open'
                                  ? 'Half-open'
                                  : a.status || 'Unknown'}
                          </Badge>
                          {a.lastError && (
                            <small className="amber model-why" title={a.lastError}>
                              {a.lastError}
                            </small>
                          )}
                          {!!a.checkedAt && <small className="muted">Checked {when(a.checkedAt)}</small>}
                        </td>
                        <td>
                          <div className="row-actions">
                            <Button
                              disabled={!!busy}
                              title="Probe quota, streak, catalog & session"
                              onClick={() =>
                                void run(`probe:${a.id}`, () => api('/admin/freebuff/probe', { id: a.id })).then(r => {
                                  if (r) onImported();
                                })
                              }
                            >
                              {busy === `probe:${a.id}` ? <Loader2 size={14} className="spin" /> : <RefreshCw size={14} />}{' '}
                              Probe
                            </Button>
                            <Button
                              disabled={!!busy}
                              title="Show session, Freebucks & rate-limit details"
                              onClick={() => setOpenDetailsId(isOpen ? '' : a.id)}
                            >
                              {isOpen ? <ChevronUp size={14} /> : <ChevronDown size={14} />} Details
                            </Button>
                            {a.kind === 'cookie' && (
                              <Button disabled={!!busy} onClick={() => void viewThreads(a.id)}>
                                {busy === `threads:${a.id}` ? (
                                  <>
                                    <Loader2 size={14} className="spin" /> Loading
                                  </>
                                ) : threadsFor === a.id ? (
                                  'Hide threads'
                                ) : (
                                  'Threads'
                                )}
                              </Button>
                            )}
                            <Button
                              disabled={!!busy}
                              onClick={() =>
                                void run(`toggle:${a.id}`, () =>
                                  api('/admin/freebuff/account', { id: a.id, enabled: !a.enabled }),
                                ).then(r => {
                                  if (r) onImported();
                                })
                              }
                            >
                              {a.enabled ? 'Pause' : 'Resume'}
                            </Button>
                            <button
                              type="button"
                              className="icon-button danger"
                              aria-label={`Remove ${a.name}`}
                              disabled={!!busy}
                              onClick={async () => {
                                if (
                                  await confirm(`Remove Freebuff credential "${a.name}"?`, {
                                    title: 'Remove credential',
                                    confirm: 'Remove',
                                  })
                                ) {
                                  const r = await run(`rm:${a.id}`, () => api('/admin/freebuff/remove', { id: a.id }));
                                  if (r) {
                                    if (threadsFor === a.id) {
                                      setThreadsFor('');
                                      setThreadsList([]);
                                    }
                                    if (openDetailsId === a.id) setOpenDetailsId('');
                                    onImported();
                                  }
                                }
                              }}
                            >
                              <Trash2 size={15} />
                            </button>
                          </div>
                        </td>
                      </tr>
                      {isOpen && (
                        <tr>
                          <td colSpan={4} style={{ padding: 0 }}>
                            <div className="fb-details-panel">
                              <div className="fb-details-grid">
                                <div>
                                  <span className="muted">Session Status</span>
                                  <strong className="mono">{a.sessionStatus || 'none'}</strong>
                                </div>
                                <div>
                                  <span className="muted">Instance ID</span>
                                  <strong className="mono">{a.instanceId || '—'}</strong>
                                </div>
                                <div>
                                  <span className="muted">Expires / Reset</span>
                                  <strong className="mono">
                                    {a.expiresAt
                                      ? when(Date.parse(a.expiresAt))
                                      : a.dailyResetAt
                                        ? `Daily resets ${when(Date.parse(a.dailyResetAt))}`
                                        : '—'}
                                  </strong>
                                </div>
                                <div>
                                  <span className="muted">Streak / Bonus</span>
                                  <strong>
                                    {a.streak
                                      ? `${a.streak.streak}d · today ${a.streak.todayUsed ? 'used' : 'unused'}${
                                          a.streak.freebucksDailyBonus ? ` (+${a.streak.freebucksDailyBonus} FB)` : ''
                                        }`
                                      : '—'}
                                  </strong>
                                </div>
                              </div>

                              {a.subscription?.usage && (
                                <div className="muted">
                                  Subscription usage — Today: {a.subscription.usage.dayUsed}/{a.subscription.usage.dayLimit}, 5d:{' '}
                                  {a.subscription.usage.fiveDayUsed}/{a.subscription.usage.fiveDayLimit}, Month:{' '}
                                  {a.subscription.usage.monthUsed}/{a.subscription.usage.monthLimit}, Premium today:{' '}
                                  {a.subscription.usage.dayPremiumUsed}/{a.subscription.usage.dayPremiumLimit}
                                </div>
                              )}

                              {a.rateLimitsByModel && Object.keys(a.rateLimitsByModel).length > 0 && (
                                <div className="fb-chip-row">
                                  <span className="muted">Rate limits:</span>
                                  {Object.entries(a.rateLimitsByModel).map(([k, v]: [string, any]) => (
                                    <span key={k} className="chip">
                                      {k}: {typeof v?.remaining === 'number' ? `${v.remaining}/${v.limit ?? '?'}` : JSON.stringify(v)}
                                    </span>
                                  ))}
                                </div>
                              )}

                              {a.lastError && (
                                <div className="amber mono" style={{ overflowWrap: 'anywhere' }}>
                                  Last error: {a.lastError}
                                </div>
                              )}

                              <div className="fb-chip-row">
                                {a.kind === 'bearer' && (
                                  <>
                                    <Button
                                      disabled={!!busy}
                                      onClick={() => void sessionAction(a.id, 'renew')}
                                    >
                                      <RefreshCw size={13} /> Renew Hour
                                    </Button>
                                    {a.instanceId && (
                                      <>
                                        <Button
                                          disabled={!!busy}
                                          onClick={() => void sessionAction(a.id, 'reuse')}
                                        >
                                          Reuse Session
                                        </Button>
                                        <Button
                                          disabled={!!busy}
                                          onClick={() => void sessionAction(a.id, 'release')}
                                        >
                                          Release Slot
                                        </Button>
                                      </>
                                    )}
                                    <Button
                                      disabled={!!busy}
                                      onClick={() =>
                                        void run(`ad:${a.id}`, () => api('/admin/freebuff/ad-refresh', { id: a.id })).then(r => {
                                          if (r) notice(r.ok ? 'Ad impression confirmed' : 'No ad returned');
                                        })
                                      }
                                    >
                                      <Sparkles size={13} /> Ad Refresh
                                    </Button>
                                    {a.hasOauthSession && (
                                      <Button
                                        disabled={!!busy}
                                        onClick={() =>
                                          void run(`logout:${a.id}`, () =>
                                            api('/admin/freebuff/account/logout', { id: a.id }),
                                          ).then(r => {
                                            if (r) notice('CLI session logged out upstream');
                                          })
                                        }
                                      >
                                        <LogOut size={13} /> Logout CLI session
                                      </Button>
                                    )}
                                  </>
                                )}
                                {a.circuitState !== 'closed' && (
                                  <Button
                                    disabled={!!busy}
                                    onClick={() =>
                                      void run(`reset:${a.id}`, () =>
                                        api('/admin/freebuff/account', { id: a.id, resetBreaker: true }),
                                      ).then(r => {
                                        if (r) onImported();
                                      })
                                    }
                                  >
                                    <RotateCcw size={13} /> Reset Breaker
                                  </Button>
                                )}
                              </div>
                            </div>
                          </td>
                        </tr>
                      )}
                    </Fragment>
                  );
                })}
              </tbody>
            </table>
          </div>
        </section>
      )}

      {threadsFor && (
        <section className="section-block form-section" style={{ marginTop: 14 }}>
          <div className="form-actions" style={{ justifyContent: 'space-between', marginBottom: 10 }}>
            <h2 style={{ margin: 0 }}>Upstream Web Threads</h2>
            <Button
              onClick={() => {
                setThreadsFor('');
                setThreadsList([]);
              }}
            >
              Close
            </Button>
          </div>
          {!threadsList.length ? (
            <p className="subtle" style={{ margin: 0 }}>
              No upstream threads returned for this account.
            </p>
          ) : (
            <div className="table-wrap">
              <table>
                <thead>
                  <tr>
                    <th>Thread ID</th>
                    <th>Title / Model</th>
                    <th />
                  </tr>
                </thead>
                <tbody>
                  {threadsList.map(t => (
                    <tr key={t.id}>
                      <td className="mono">{t.id}</td>
                      <td>
                        <strong>{t.title || 'Untitled'}</strong>
                        <small className="muted">{t.model || ''}</small>
                      </td>
                      <td>
                        <Button
                          variant="danger"
                          aria-label={`Delete thread ${t.id}`}
                          disabled={!!busy}
                          onClick={() => void deleteThread(threadsFor, t.id)}
                        >
                          {busy === `delthread:${t.id}` ? <Loader2 size={14} className="spin" /> : <Trash2 size={14} />}{' '}
                          Delete
                        </Button>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
        </section>
      )}
    </div>
  );
}
