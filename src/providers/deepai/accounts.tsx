import {usePoolControls} from '../../pool-controls';
import {AccountSearch} from '../../account-search';
import { useCallback, useEffect, useRef, useState } from 'react';
import {
  AlertCircle,
  Check,
  CheckCircle2,
  Copy,
  Cpu,
  KeyRound,
  Laptop,
  Loader2,
  Plus,
  RefreshCw,
  RotateCcw,
  Route as RouteIcon,
  Square,
  Terminal,
  Trash2,
  X,
} from 'lucide-react';
import { api } from '../../api';
import { useConfirm } from '../../confirm';
import { Badge, Button, Empty, Field, QuotaRing, when } from '../../ui';
import type { Notice } from '../../panels';
import type { DeepaiAllowance } from '../../../shared/contracts/types';

type PublicDeepaiAccount = {
  id: string;
  name: string;
  keyHint: string;
  isPro: boolean;
  enabled: boolean;
  group: string;
  addedAt: number;
  lastUsed: number;
  status: string;
  ready: boolean;
  degraded: boolean;
  inFlight: number;
  lastError: string;
  lastErrAt: number;
  failures: number;
  quotaUntil: number;
  machineId: string;
  machineFp: string;
  theos?: DeepaiAllowance;
  checkInAt: number;
  ackedAt: number;
  checkInLockedUntil: number;
  source: string;
};

type PoolAvail = {
  total: number;
  enabled: number;
  ready: number;
  degraded: number;
  blocked: number;
  quotaExhausted: number;
  totalTheos: number;
  availableTheos?: number;
  totalGranted?: number;
  knownTheosAccounts?: number;
  withTheosAccounts?: number;
  nextRefreshAt?: number;
  inFlightTotal: number;
  lane: string;
};

const fmtTheos = (n: number) =>
  Number.isFinite(n)
    ? Math.max(0, Math.round(n * 100) / 100).toLocaleString(undefined, { maximumFractionDigits: 2 })
    : '0';

type DeepaiListResponse = {
  accounts: PublicDeepaiAccount[];
  pool: PoolAvail;
  settings?: any;
};

type LoginStatus = {
  id: string;
  running: boolean;
  status: 'idle' | 'pending' | 'succeeded' | 'failed' | 'cancelled' | 'expired';
  authUrl?: string;
  redirectUri?: string;
  callbackListening?: boolean;
  error?: string;
};

type AppStatus = {
  found: boolean;
  path?: string;
  username?: string;
  isPro?: boolean;
};

type DeepaiRoutingStatus = {
  running: boolean;
  phase: 'idle' | 'download' | 'check' | 'done' | 'stopped' | 'error';
  sourcesTotal: number;
  sourcesDone: number;
  candidatesTotal: number;
  tested: number;
  clean: number;
  chatVerified?: number;
  nonProxyErrors: number;
  dirty: number;
  message: string;
  error?: string;
  startedAt: number;
  finishedAt: number;
  routeAttached: boolean;
  cleanCount: number;
  proxies: {
    url: string;
    proto: string;
    latencyMs: number;
    checkedAt: number;
    chatOk?: boolean;
    chatLatencyMs?: number;
    chatModel?: string;
    chatError?: string;
  }[];
};

export function DeepaiAccounts({
  enabled,
  onImported,
  onChanged,
  notice,
}: {
  enabled: boolean;
  onImported: () => void;
  onChanged?: () => void;
  notice?: Notice;
}) {
  const [data, setData] = useState<DeepaiListResponse | null>(null);
  const [appStatus, setAppStatus] = useState<AppStatus | null>(null);
  const [login, setLogin] = useState<LoginStatus | null>(null);
  const [callbackInput, setCallbackInput] = useState('');
  const [addingManual, setAddingManual] = useState(false);
  const [enabledOnly,setEnabledOnly]=useState(false);
  const [query,setQuery]=useState('');
  const [manualName, setManualName] = useState('');
  const [manualKey, setManualKey] = useState('');
  const [manualGroup, setManualGroup] = useState('default');
  const [busy, setBusy] = useState('');
  const [error, setError] = useState('');
  const [copiedUrl, setCopiedUrl] = useState(false);
  const [cbOpen, setCbOpen] = useState(false);
  const [cbUserToggled, setCbUserToggled] = useState(false);
  const [dismissedLoginKey, setDismissedLoginKey] = useState('');
  const lastNotifiedLoginId = useRef('');
  const [usageInfo, setUsageInfo] = useState<Record<string, any>>({});
  const [routing, setRouting] = useState<DeepaiRoutingStatus | null>(null);
  const [proxyTest, setProxyTest] = useState<{ ok: boolean; status: number; latencyMs: number; model: string; proxy: string; reply?: string; error?: string } | null>(null);
  const { confirm, dialog } = useConfirm();

  const load = useCallback(async () => {
    try {
      const next = (await api('/admin/deepai')) as DeepaiListResponse;
      setData(next);
      setError('');
    } catch (e: any) {
      setError(e.message || String(e));
    }
  }, []);

  const healthTools=usePoolControls('deepai',load,onChanged);
  const loadRouting = useCallback(async () => {
    try {
      const next = (await api('/admin/deepai/routing')) as DeepaiRoutingStatus;
      setRouting(next);
      return next;
    } catch {
      return null;
    }
  }, []);

  useEffect(() => {
    void load();
    void loadRouting();
    void api('/admin/deepai/app-status')
      .then(d => setAppStatus(d as AppStatus))
      .catch(() => {});
  }, [load, loadRouting]);

  const onImportedRef = useRef(onImported);
  onImportedRef.current = onImported;

  useEffect(() => {
    if (!routing?.running) return;
    const t = setInterval(() => {
      void api('/admin/deepai/routing')
        .then((s: DeepaiRoutingStatus) => {
          setRouting(s);
          if (!s.running) {
            void load();
            if (s.routeAttached || s.cleanCount > 0) onImportedRef.current();
          }
        })
        .catch(() => {});
    }, 1000);
    return () => clearInterval(t);
  }, [routing?.running, load]);

  useEffect(() => {
    if (!login?.running) return;
    const t = setInterval(() => {
      void api('/admin/deepai/login/status')
        .then((s: LoginStatus) => {
          setLogin(s);
          if (!s.running && s.status === 'succeeded') {
            setCallbackInput('');
            void load();
            onImportedRef.current();
          }
        })
        .catch(() => {});
    }, 1500);
    return () => clearInterval(t);
  }, [login?.running, load]);

  useEffect(() => {
    if (login?.running && !login.callbackListening && !cbUserToggled) {
      setCbOpen(true);
    } else if (!login?.running) {
      setCbUserToggled(false);
    }
  }, [login?.running, login?.callbackListening, cbUserToggled]);

  async function run<T = any>(tag: string, fn: () => Promise<T>) {
    setBusy(tag);
    setError('');
    try {
      const res = await fn();
      if ((res as any)?.accounts) setData(res as DeepaiListResponse);
      else await load();
      return res;
    } catch (e: any) {
      setError(e.message || String(e));
      return null;
    } finally {
      setBusy('');
    }
  }

  useEffect(() => {
    if (!login || login.running || login.status !== 'succeeded') return;
    const key = `${login.id || 'ok'}:${login.status}`;
    if (lastNotifiedLoginId.current !== key) {
      lastNotifiedLoginId.current = key;
      notice?.('Signed in and imported DeepAI account.');
    }
    const timer = setTimeout(() => setDismissedLoginKey(key), 6000);
    return () => clearTimeout(timer);
  }, [login?.id, login?.running, login?.status, notice]);

  async function startLogin() {
    setError('');
    setDismissedLoginKey('');
    setBusy('login');
    try {
      const res = (await api('/admin/deepai/login/start', {})) as LoginStatus;
      setLogin(res);
    } catch (e: any) {
      setError(e.message || String(e));
    } finally {
      setBusy('');
    }
  }

  async function submitCallback(e: React.FormEvent) {
    e.preventDefault();
    if (!callbackInput.trim()) return;
    const trimmed = callbackInput.trim();
    const payload = /^https?:\/\//i.test(trimmed) ? { url: trimmed } : { code: trimmed };
    const r = await run('cb', () => api('/admin/deepai/login/callback', payload));
    if (r) {
      setLogin(r as LoginStatus);
      setCallbackInput('');
      onImported();
    }
  }

  async function submitManual(e: React.FormEvent) {
    e.preventDefault();
    if (!manualKey.trim()) return;
    const r = await run('add', () =>
      api('/admin/deepai/add', {
        name: manualName.trim() || undefined,
        apiKey: manualKey.trim(),
        group: manualGroup.trim() || 'default',
      }),
    );
    if (r) {
      setManualKey('');
      setManualName('');
      setAddingManual(false);
      onImported();
    }
  }

  async function loadUsage(id: string) {
    if (usageInfo[id]) {
      setUsageInfo(prev => {
        const next = { ...prev };
        delete next[id];
        return next;
      });
      return;
    }
    setBusy(`usage:${id}`);
    setError('');
    try {
      const r = await api('/admin/deepai/usage', { id });
      setUsageInfo(prev => ({ ...prev, [id]: r.usage }));
    } catch (e: any) {
      setError(e.message || String(e));
    } finally {
      setBusy('');
    }
  }

  async function fixRouting() {
    setBusy('fixroute');
    setError('');
    try {
      const next = (await api('/admin/deepai/routing/fix', {})) as DeepaiRoutingStatus;
      setRouting(next);
    } catch (e: any) {
      setError(e.message || String(e));
    } finally {
      setBusy('');
    }
  }

  async function stopRouting() {
    setBusy('stoproute');
    try {
      const next = (await api('/admin/deepai/routing/stop', {})) as DeepaiRoutingStatus;
      setRouting(next);
    } catch (e: any) {
      setError(e.message || String(e));
    } finally {
      setBusy('');
    }
  }

  async function clearRouting() {
    if (
      !(await confirm('Reset the DeepAI clean proxy pool and detach routing?', {
        title: 'Reset DeepAI routing',
        confirm: 'Reset',
      }))
    ) {
      return;
    }
    setBusy('clearroute');
    setError('');
    setProxyTest(null);
    try {
      const next = (await api('/admin/deepai/routing/clear', {})) as DeepaiRoutingStatus;
      setRouting(next);
      onImported();
    } catch (e: any) {
      setError(e.message || String(e));
    } finally {
      setBusy('');
    }
  }

  async function retestRouting() {
    setBusy('retestroute');
    setError('');
    setProxyTest(null);
    try {
      const next = (await api('/admin/deepai/routing/retest', { model: 'deepseek-v4.1-flash', pruneDead: true })) as DeepaiRoutingStatus;
      setRouting(next);
      onImported();
    } catch (e: any) {
      setError(e.message || String(e));
    } finally {
      setBusy('');
    }
  }

  async function testDeepseekViaProxy() {
    setBusy('testproxy');
    setError('');
    setProxyTest(null);
    try {
      const res = await api('/admin/deepai/routing/test', { model: 'deepseek-v4.1-flash' });
      setProxyTest(res);
      await loadRouting();
    } catch (e: any) {
      setError(e.message || String(e));
    } finally {
      setBusy('');
    }
  }

  const avail = data?.pool;
  const hasEnabledAccount = !!data?.accounts.some(a => a.enabled);
  const showRoutingCard =
    !!routing &&
    (routing.running ||
      routing.cleanCount > 0 ||
      routing.phase === 'stopped' ||
      routing.phase === 'error' ||
      routing.phase === 'done');
  const routingPct = !routing
    ? 0
    : routing.candidatesTotal > 0
      ? Math.min(100, Math.round((routing.tested / routing.candidatesTotal) * 100))
      : routing.sourcesTotal > 0
        ? Math.min(100, Math.round((routing.sourcesDone / routing.sourcesTotal) * 100))
        : 0;

  return (
    <div className="zai-box">
      {dialog}
      {!data && error && (
        <div className="dialog-note error" role="alert">
          <AlertCircle size={15} />
          <span style={{ flex: 1 }}>{error}</span>
          <Button disabled={!!busy} onClick={() => void load()}>
            Try again
          </Button>
        </div>
      )}
      {!data && !error && (
        <div className="loading">
          <Loader2 className="spin" /> Loading DeepAI accounts…
        </div>
      )}
      {data && (() => {
        const availableTheos = avail?.availableTheos ?? avail?.totalTheos ?? 0;
        const totalTheos = avail?.totalTheos ?? availableTheos;
        const filter=query.trim().toLowerCase();
        const filtered=data.accounts.filter(a=>(!enabledOnly||a.enabled)&&[a.name,a.id,a.group,a.status,a.enabled?'enabled':'disabled'].join(' ').toLowerCase().includes(filter));
        const totalGranted = avail?.totalGranted ?? 0;
        const knownTheos = avail?.knownTheosAccounts ?? 0;
        const withTheos = avail?.withTheosAccounts ?? 0;
        const degradedTotal = (avail?.degraded ?? 0) + (avail?.quotaExhausted ?? 0);
        const nextRefreshAt = avail?.nextRefreshAt ?? 0;
        const theosPct = totalGranted > 0 ? Math.min(100, Math.round((availableTheos / totalGranted) * 100)) : 0;

        return (
        <>
          {data.accounts.length>0&&<><div className="pool-kpi-grid">
            <div className="pool-kpi">
              <span className="pool-kpi-label">Accounts</span>
              <strong className="pool-kpi-value">{data.accounts.length}</strong>
            </div>
            <div className="pool-kpi">
              <span className="pool-kpi-label">Ready</span>
              <strong className={`pool-kpi-value ${(avail?.ready ?? 0) > 0 ? 'good' : ''}`}>{avail?.ready ?? 0}</strong>
            </div>
            <div className="pool-kpi">
              <span className="pool-kpi-label">Degraded</span>
              <strong className={`pool-kpi-value ${degradedTotal > 0 ? 'amber' : ''}`}>{degradedTotal}</strong>
            </div>
            <div className="pool-kpi">
              <span className="pool-kpi-label">Blocked</span>
              <strong className={`pool-kpi-value ${(avail?.blocked ?? 0) > 0 ? 'red' : ''}`}>{avail?.blocked ?? 0}</strong>
            </div>
            <div className="pool-kpi">
              <span className="pool-kpi-label">Lane</span>
              <strong className="pool-kpi-value mono">{avail?.lane || '9'}</strong>
            </div>
          </div>

          {(() => {
            const theosTone: 'ok' | 'low' | 'warn' = theosPct === 0 ? 'warn' : theosPct <= 15 ? 'low' : 'ok';
            return (
              <div className="pool-quota-grid">
                <div className="pool-quota-card">
                  <div className="pool-quota-head">
                    <div>
                      <span className="pool-kpi-label">Total Theos Available</span>
                      <strong className="pool-quota-value">{fmtTheos(availableTheos)}</strong>
                    </div>
                    {totalGranted > 0 && (
                      <div className="pool-quota-meter">
                        <QuotaRing pct={theosPct} tone={theosTone} size={36} label={`Theos ${theosPct}% remaining`} />
                        <span className={`quota-pct ${theosTone}`}>{theosPct}%</span>
                      </div>
                    )}
                  </div>
                  <span className="pool-quota-sub">
                    {knownTheos}/{data.accounts.length} accounts with known balance | {withTheos} with balance
                    {totalGranted > 0 ? ` | ${fmtTheos(totalGranted)} total granted` : ''}
                    {totalTheos > availableTheos ? ` | ${fmtTheos(totalTheos)} total incl. paused` : ''}
                    {nextRefreshAt > Date.now() ? ` · next reset ${when(nextRefreshAt)}` : ''}
                  </span>
                </div>
              </div>
            );
          })()}

          </>}
          <div className="zai-actions-bar">
            <Button variant="primary" disabled={!!busy || !!login?.running} onClick={() => void startLogin()}>
              <KeyRound size={14} />
              {login?.running ? 'Waiting for Sign-in…' : 'Sign in with DeepAI'}
            </Button>
            {appStatus?.found && (
              <Button
                disabled={!!busy}
                title={appStatus.path}
                onClick={() =>
                  void run('app', () => api('/admin/deepai/import-app', {})).then(r => {
                    if (r) onImported();
                  })
                }
              >
                <Laptop size={14} />
                Import DeepAI Code App
              </Button>
            )}
            <Button disabled={!!busy} onClick={() => setAddingManual(!addingManual)}>
              <Plus size={14} />
              {addingManual ? 'Close' : 'Add API key'}
            </Button>
            {(data.accounts.length>0||routing?.running)&&<><Button
              disabled={!!busy || !data.accounts.length}
              onClick={() => void run('probeall', () => api('/admin/deepai/probe-all', {}))}
            >
              <RefreshCw size={14} className={busy === 'probeall' ? 'spin' : ''} />
              Refresh Theos
            </Button>
            {routing?.running ? (
              <Button disabled={!!busy} onClick={() => void stopRouting()}>
                <Square size={14} />
                Stop Fix Routing
              </Button>
            ) : (
              <Button
                disabled={!!busy || !hasEnabledAccount}
                title={
                  hasEnabledAccount
                    ? 'Scan DeepAI proxy sources via /deepai_code/theos and attach clean proxies for DeepAI'
                    : 'Enable or add a DeepAI account first'
                }
                onClick={() => void fixRouting()}
              >
                <RouteIcon size={14} />
                Fix Routing
              </Button>
            )}
          </>}</div>

          {showRoutingCard && routing && (
            <div className="deepai-routing-card">
              <div className="deepai-routing-head">
                <div className="zai-id">
                  <strong>DeepAI Clean Proxy Routing</strong>
                  <Badge
                    state={
                      routing.running
                        ? 'cooldown'
                        : routing.phase === 'error'
                          ? 'error'
                          : routing.routeAttached && routing.cleanCount > 0
                            ? 'healthy'
                            : 'neutral'
                    }
                  >
                    {routing.running
                      ? 'Scanning…'
                      : routing.phase === 'error'
                        ? 'Failed'
                        : routing.phase === 'stopped'
                          ? `Stopped · ${routing.cleanCount} clean`
                          : routing.routeAttached && routing.cleanCount > 0
                            ? `Active · ${routing.cleanCount} clean`
                            : routing.cleanCount > 0
                              ? `${routing.cleanCount} clean`
                              : routing.phase === 'done'
                                ? '0 clean'
                                : 'Idle'}
                  </Badge>
                </div>
                <div className="row-actions">
                  {routing.running ? (
                    <Button disabled={!!busy} onClick={() => void stopRouting()}>
                      <Square size={13} />
                      Stop
                    </Button>
                  ) : (
                    <>
                      {routing.cleanCount === 0 && (routing.phase === 'done' || routing.phase === 'stopped' || routing.phase === 'error') && (
                        <Button disabled={!!busy || !hasEnabledAccount} onClick={() => void fixRouting()}>
                          <RefreshCw size={13} className={busy === 'fixroute' ? 'spin' : ''} />
                          Retry scan
                        </Button>
                      )}
                      {(routing.cleanCount > 0 || routing.routeAttached) && (
                        <>
                          <Button disabled={!!busy} onClick={() => void retestRouting()}>
                            <RefreshCw size={13} className={busy === 'retestroute' ? 'spin' : ''} />
                            {busy === 'retestroute' ? 'Re-testing…' : 'Re-test (Chat)'}
                          </Button>
                          <Button disabled={!!busy} onClick={() => void testDeepseekViaProxy()}>
                            <Terminal size={13} />
                            {busy === 'testproxy' ? 'Testing DeepSeek…' : 'Test DeepSeek'}
                          </Button>
                          <Button disabled={!!busy} onClick={() => void clearRouting()}>
                            <RotateCcw size={13} />
                            Reset routing
                          </Button>
                        </>
                      )}
                    </>
                  )}
                </div>
              </div>
              {routing.message && <p className="subtle" style={{ margin: 0 }}>{routing.message}</p>}
              {routing.running && (
                <div className="zai-bar" aria-label="DeepAI proxy scan progress">
                  <span style={{ width: `${Math.max(4, routingPct)}%` }} />
                </div>
              )}
              <div className="deepai-routing-stats mono">
                <span>Clean: {routing.running ? routing.clean : routing.cleanCount}</span>
                <span>Chat-verified: {routing.chatVerified ?? 0}</span>
                <span>Checked: {routing.tested}{routing.candidatesTotal ? `/${routing.candidatesTotal}` : ''}</span>
                <span>Non-proxy errors: {routing.nonProxyErrors}</span>
                {routing.sourcesTotal > 0 && (
                  <span>Sources: {routing.sourcesDone}/{routing.sourcesTotal}</span>
                )}
              </div>
              {proxyTest && (
                <div className={`dialog-note ${proxyTest.ok ? 'good' : 'error'}`}>
                  {proxyTest.ok ? <CheckCircle2 size={15} /> : <AlertCircle size={15} />}
                  <div style={{ flex: 1 }}>
                    <p>
                      <strong>{proxyTest.model}</strong> via <code className="mono">{proxyTest.proxy}</code> —{' '}
                      {proxyTest.ok ? `HTTP ${proxyTest.status} in ${proxyTest.latencyMs} ms` : (proxyTest.error || `HTTP ${proxyTest.status}`)}
                    </p>
                    {proxyTest.reply && <p className="mono muted" style={{ marginTop: 4 }}>{proxyTest.reply}</p>}
                  </div>
                </div>
              )}
              {routing.proxies.length > 0 && (
                <details className="disclosure">
                  <summary>
                    Verified DeepAI proxies ({routing.cleanCount > routing.proxies.length ? `fastest ${routing.proxies.length} of ${routing.cleanCount}` : routing.proxies.length})
                  </summary>
                  <div className="deepai-routing-list">
                    {routing.proxies.map(p => (
                      <div key={p.url} className="deepai-routing-item mono">
                        <span>{p.url}</span>
                        <span className="muted">
                          {p.chatOk === true
                            ? `chat ${p.chatLatencyMs ?? p.latencyMs} ms`
                            : p.chatOk === false
                              ? `chat failed (${p.latencyMs} ms)`
                              : `${p.latencyMs} ms`}
                        </span>
                      </div>
                    ))}
                  </div>
                </details>
              )}
            </div>
          )}

          {login && (login.running || ((login.error || login.status === 'succeeded') && dismissedLoginKey !== `${login.id || 'ok'}:${login.status}`)) && (
            <div
              className={`dialog-note ${login.error ? 'error' : login.status === 'succeeded' ? 'good' : 'info'}`}
            >
              {login.running ? (
                <Loader2 size={15} className="spin" />
              ) : login.error ? (
                <AlertCircle size={15} />
              ) : (
                <CheckCircle2 size={15} />
              )}
              <div style={{ flex: 1 }}>
                {login.running && login.authUrl ? (
                  <>
                    <p>
                      <strong>Complete PKCE sign-in in your browser:</strong> open the link below.{' '}
                      {login.callbackListening
                        ? 'Your local callback listener will capture it automatically.'
                        : 'Loopback port unavailable here — paste the redirected URL below.'}
                    </p>
                    <div className="row-actions" style={{ marginTop: 6 }}>
                      <a className="button primary" href={login.authUrl} target="_blank" rel="noreferrer noopener">
                        Open DeepAI Sign-in
                      </a>
                      <Button
                        onClick={async () => {
                          try {
                            await navigator.clipboard.writeText(login.authUrl!);
                            setCopiedUrl(true);
                            setTimeout(() => setCopiedUrl(false), 2000);
                          } catch {
                            const msg = 'Clipboard unavailable. Select and copy the link.';
                            if (notice) notice(msg, 'error');
                            else setError(msg);
                          }
                        }}
                      >
                        {copiedUrl ? <Check size={13} /> : <Copy size={13} />}
                        {copiedUrl ? 'Copied' : 'Copy link'}
                      </Button>
                      <Button
                        onClick={() =>
                          void api('/admin/deepai/login/cancel', {})
                            .then(s => setLogin(s as LoginStatus))
                            .catch((e: any) => setError(e?.message || String(e)))
                        }
                      >
                        Cancel
                      </Button>
                    </div>
                    <details
                      className="disclosure"
                      open={cbOpen}
                      onToggle={e => {
                        const isOpen = (e.currentTarget as HTMLDetailsElement).open;
                        if (isOpen !== cbOpen) {
                          setCbOpen(isOpen);
                          setCbUserToggled(true);
                        }
                      }}
                      style={{ marginTop: 10 }}
                    >
                      <summary>Remote / Docker? Paste redirected callback URL manually</summary>
                      <form className="inline-form" style={{ marginTop: 8 }} onSubmit={e => void submitCallback(e)}>
                        <input
                          aria-label="Paste DeepAI callback URL or code"
                          placeholder="Paste http://127.0.0.1:.../auth-callback?code=... here"
                          value={callbackInput}
                          onChange={e => setCallbackInput(e.target.value)}
                        />
                        <Button type="submit" disabled={!!busy || !callbackInput.trim()}>
                          Complete sign-in
                        </Button>
                      </form>
                    </details>
                  </>
                ) : (
                  <p>{login.error || (login.status === 'succeeded' ? 'Signed in and imported DeepAI account.' : 'Processing…')}</p>
                )}
              </div>
              {!login.running && (
                <button
                  type="button"
                  className="icon-button"
                  aria-label="Dismiss"
                  onClick={() => setDismissedLoginKey(`${login.id || 'ok'}:${login.status}`)}
                >
                  <X size={14} />
                </button>
              )}
            </div>
          )}

          {addingManual && (
            <form className="zai-import-form" onSubmit={e => void submitManual(e)}>
              <div className="form-grid">
                <Field label="DeepAI API Key" hint="Stored encrypted in Polygate's settings vault; masked in UI and logs.">
                  <input
                    type="password"
                    autoComplete="off"
                    required
                    value={manualKey}
                    onChange={e => setManualKey(e.target.value)}
                    placeholder="Enter DeepAI API key"
                  />
                </Field>
                <Field label="Label (optional)">
                  <input
                    value={manualName}
                    onChange={e => setManualName(e.target.value)}
                    placeholder="My DeepAI account"
                  />
                </Field>
                <Field label="Group">
                  <input
                    value={manualGroup}
                    onChange={e => setManualGroup(e.target.value)}
                    placeholder="default"
                  />
                </Field>
              </div>
              <div className="form-actions left">
                <Button type="submit" variant="primary" disabled={!!busy || !manualKey.trim()}>
                  {busy === 'add' ? 'Saving…' : 'Save account'}
                </Button>
                <Button onClick={() => setAddingManual(false)}>Cancel</Button>
              </div>
            </form>
          )}

          {error && (
            <div className="dialog-note error">
              <AlertCircle size={15} />
              <p>{error}</p>
            </div>
          )}

          {healthTools.controls(filtered)}
      <AccountSearch provider="DeepAI" total={data.accounts.length} count={healthTools.apply(filtered).length} query={query} setQuery={setQuery} enabledOnly={enabledOnly} setEnabledOnly={setEnabledOnly}/>
      <div className="zai-cards">
            {!!data.accounts.length&&!filtered.length&&<p>No matching accounts.</p>}
            {data.accounts.length === 0 && (
              <Empty icon={KeyRound} title="No DeepAI accounts yet">
                {enabled
                  ? 'Sign in with DeepAI, import from the DeepAI Code app, or add an API key to populate the pool.'
                  : 'Enable DeepAI Code above and add accounts to serve DeepAI models.'}
              </Empty>
            )}
            {healthTools.apply(filtered).map(a => {
              const quotaActive = a.quotaUntil > Date.now();
              const badgeState =
                !a.enabled
                  ? 'neutral'
                  : a.status === 'blocked'
                    ? 'error'
                    : quotaActive
                      ? 'cooldown'
                      : a.degraded
                        ? 'cooldown'
                        : a.ready
                          ? 'healthy'
                          : 'neutral';
              const badgeLabel = !a.enabled
                ? 'Paused'
                : a.status === 'blocked'
                  ? 'Blocked'
                  : quotaActive
                    ? `Quota wait until ${when(a.quotaUntil)}`
                    : a.degraded
                      ? 'Degraded'
                      : a.status === 'ok'
                        ? 'Ready'
                        : 'Unchecked';
              const u = usageInfo[a.id];

              return (
                <div key={a.id} className={`zai-card ${a.ready && a.enabled ? 'active' : ''} ${!a.enabled ? 'off' : ''}`}>
                  <div className="zai-card-head">
                    <div className="zai-id">
                      <strong className="mono">{a.name}</strong>
                      <div className="zai-badges">
                        <span className="protocol mono">{a.keyHint}</span>
                        <span className="protocol">{a.source}</span>
                        <span className="protocol">group:{a.group || 'default'}</span>
                        {a.isPro && <Badge state="healthy">Pro</Badge>}
                        <Badge state={badgeState}>{badgeLabel}</Badge>
                        {a.inFlight > 0 && <span className="protocol">{a.inFlight} active</span>}
                      </div>
                    </div>
                    <div className="row-actions">
                      <Button
                        disabled={!!busy}
                        title="Check Theos quota and echo check-in"
                        onClick={() => void run(`probe:${a.id}`, () => api('/admin/deepai/probe', { id: a.id }))}
                      >
                        <RefreshCw size={13} className={busy === `probe:${a.id}` ? 'spin' : ''} />
                        Theos
                      </Button>
                      <Button
                        disabled={!!busy}
                        title="Query /get_usage_summary"
                        aria-expanded={!!u}
                        onClick={() => void loadUsage(a.id)}
                      >
                        {busy === `usage:${a.id}` ? <Loader2 size={13} className="spin" /> : null}
                        {u ? 'Hide usage' : 'Usage'}
                      </Button>
                      <Button
                        disabled={!!busy}
                        title="Assign a fresh per-account machine ID (isolates free daily Theos grants)"
                        onClick={() =>
                          void run(`mach:${a.id}`, () =>
                            api('/admin/deepai/account', { id: a.id, assignMachine: true }),
                          )
                        }
                      >
                        <Cpu size={13} />
                        New Machine ID
                      </Button>
                      {(a.status === 'error' || a.status === 'blocked' || quotaActive) && (
                        <Button
                          disabled={!!busy}
                          onClick={() =>
                            void run(`clr:${a.id}`, () =>
                              api('/admin/deepai/account', { id: a.id, clearErrors: true }),
                            )
                          }
                        >
                          Clear errors
                        </Button>
                      )}
                      <Button
                        disabled={!!busy}
                        onClick={() =>
                          void run(`tog:${a.id}`, () =>
                            api('/admin/deepai/account', { id: a.id, enabled: !a.enabled }),
                          ).then(r => {
                            if (r) onImported();
                          })
                        }
                      >
                        {a.enabled ? 'Pause' : 'Resume'}
                      </Button>
                      <button
                        className="icon-button danger"
                        aria-label={`Remove ${a.name}`}
                        disabled={!!busy}
                        onClick={async () => {
                          if (
                            await confirm(
                              <>
                                Remove DeepAI account <strong>{a.name}</strong>?
                              </>,
                              { title: 'Remove account', confirm: 'Remove' },
                            )
                          ) {
                            void run(`rm:${a.id}`, () => api('/admin/deepai/remove', { id: a.id })).then(r => {
                              if (r) onImported();
                            });
                          }
                        }}
                      >
                        <Trash2 size={14} />
                      </button>
                    </div>
                  </div>

                  {(() => {
                    const rawBal = a.theos?.balance !== undefined && a.theos.balance !== ''
                      ? Number(String(a.theos.balance).trim())
                      : typeof a.theos?.remaining === 'number'
                        ? a.theos.remaining
                        : NaN;
                    const rawGranted = a.theos?.granted !== undefined && a.theos.granted !== ''
                      ? Number(String(a.theos.granted).trim())
                      : NaN;
                    const hasTile = Number.isFinite(rawBal) && Number.isFinite(rawGranted) && rawGranted > 0;
                    const pct = hasTile ? Math.max(0, Math.min(100, Math.round((rawBal / rawGranted) * 100))) : 0;
                    const tone: 'ok' | 'low' | 'warn' = pct === 0 ? 'warn' : pct <= 15 ? 'low' : 'ok';
                    return (
                      <>
                        <div className="provider-meta" style={{ marginTop: 6 }}>
                          {!hasTile && (
                            <>
                              <span>
                                Theos balance:{' '}
                                <strong className="mono">
                                  {a.theos?.balance ?? (a.theos?.remaining !== undefined ? String(a.theos.remaining) : 'Unknown')}
                                </strong>
                                {a.theos?.granted ? ` (granted ${a.theos.granted})` : ''}
                              </span>
                              {a.theos?.refreshAt && <span>Resets: {a.theos.refreshAt}</span>}
                            </>
                          )}
                          {a.machineFp && <span className="mono">Machine: {a.machineFp}…</span>}
                          {a.ackedAt > 0 && <span>Check-in: {when(a.ackedAt)}</span>}
                          {a.checkInLockedUntil > Date.now() && (
                            <span className="amber">Check-in paused until {when(a.checkInLockedUntil)}</span>
                          )}
                        </div>
                        {hasTile && (
                          <div className="quota-strip">
                            <div className={`quota-tile ${tone}`}>
                              <QuotaRing pct={pct} tone={tone} size={28} label={`Theos allowance ${pct}% remaining`} />
                              <div className="quota-tile-main">
                                <div className="quota-tile-top">
                                  <span className="mono quota-tile-name">Theos allowance</span>
                                  <span className="mono quota-tile-nums">
                                    <strong>{fmtTheos(rawBal)}</strong>
                                    <span className="muted">/ {fmtTheos(rawGranted)}</span>
                                    <span className={`quota-pct ${tone}`}>{pct}%</span>
                                  </span>
                                </div>
                                {a.theos?.refreshAt && (
                                  <div className="quota-tile-sub muted">
                                    <span>Resets {a.theos.refreshAt}</span>
                                  </div>
                                )}
                              </div>
                            </div>
                          </div>
                        )}
                      </>
                    );
                  })()}

                  {a.lastError && (
                    <p className="red mono text-xs" style={{ marginTop: 6 }}>
                      {a.lastError}
                    </p>
                  )}

                  {u && (
                    <pre className="code-block text-xs" style={{ marginTop: 8 }}>
                      {JSON.stringify(u, null, 2)}
                    </pre>
                  )}
                </div>
              );
            })}
          </div>
        </>
        );
      })()}
    </div>
  );
}
