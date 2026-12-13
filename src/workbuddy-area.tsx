import { useState, useEffect, useCallback, useRef } from 'react';
import { api } from './api';
import { Button, Badge, Empty, Field, Toggle, type Snapshot } from './ui';
import type { Notice } from './panels';
import { Activity, Box, Check, CheckCircle2, ChevronDown, ChevronUp, Copy, Download, ExternalLink, FileJson, KeyRound, Loader2, Play, Plus, RefreshCw, Send, Shield, Shuffle, Sparkles, Trash2, Upload, User, UserPlus, X } from 'lucide-react';

type Rotation = 'drain' | 'quota' | 'inflight' | 'lru' | 'rr';

const ROTATIONS: { id: Rotation; label: string; detail: string }[] = [
  { id: 'drain', label: 'Drain nearest-reset / lowest first (recommended)', detail: 'Use up the account whose quota returns soonest, then the one with the least left, so nothing expires unused.' },
  { id: 'quota', label: 'Quota aware (most remaining tokens)', detail: 'Always spend from the account with the most credits left.' },
  { id: 'inflight', label: 'Least in-flight concurrency', detail: 'Send to the account with the fewest requests running right now.' },
  { id: 'lru', label: 'Least recently used', detail: 'Rotate to the account that has been idle the longest.' },
  { id: 'rr', label: 'Strict round-robin', detail: 'Cycle through the accounts in a fixed order, whatever their state.' },
];

type WorkbuddyAccountView = {
  id: string;
  name: string;
  uid: string;
  uin: string;
  enabled: boolean;
  addedAt: number;
  lastUsed: number;
  expiresAt: number;
  hasRefresh: boolean;
  status: 'ok' | 'error' | 'blocked' | 'unknown';
  lastError: string;
  lastErrAt: number;
  failures: number;
  cooldownUntil: number;
  source: 'oauth' | 'manual';
  quotaRemaining?: number;
  quotaTotal?: number;
  quotaSummary?: string;
  quotaCheckedAt?: number;
  quotaResetAt?: number;
  keepAliveAt?: number;
  keepAliveStatus?: 'ok' | 'failed' | '';
  keepAliveNote?: string;
  tokenPreview: string;
};

type WorkbuddyCatalogModel = {
  id: string;
  upstreamId: string;
  name: string;
  plan: 'free' | 'credit' | 'image';
  credits: number;
  reason: string;
  context: number;
  output: number;
  reasoning: boolean;
  tools: boolean;
  images: boolean;
  promotion?: { id: string; until: number };
  twinId?: string;
  freeId?: string;
  state: 'unchecked' | 'available' | 'cooldown' | 'unavailable';
  cooldownUntil: number;
  error: string;
};

type WorkbuddyCatalogPayload = {
  importedAt: number;
  configDate?: string;
  models: WorkbuddyCatalogModel[];
  excluded: { id: string; name: string; plan: 'premium' | 'skipped'; reason: string }[];
};

type WorkbuddyStatePayload = {
  settings: {
    accounts: WorkbuddyAccountView[];
    maxRetries: number;
    requestTimeoutMs: number;
    rotation: Rotation;
    singleActiveId: string;
    keepAlive: boolean;
    catalog?: WorkbuddyCatalogPayload;
  };
  availability: { total: number; ready: number };
};

type ImportResult = { added: number; updated: number; removed: number; chains: number; blocked: string[]; source: 'remote' | 'snapshot'; offered: number; excluded: number };

export function WorkbuddyArea({
  data,
  notice,
  onEnable,
  enablePending,
  onRefresh,
  onDiscover,
}: {
  data: Snapshot;
  notice: Notice;
  onEnable?: () => void;
  enablePending?: boolean;
  onRefresh: () => void;
  onDiscover: () => void;
}) {
  const [wb, setWb] = useState<WorkbuddyStatePayload | null>(null);
  const [busy, setBusy] = useState('');
  const [loginSession, setLoginSession] = useState<{ sessionId: string; authUrl: string; state: string } | null>(null);
  const [showManual, setShowManual] = useState(false);
  const [manualToken, setManualToken] = useState('');
  const [manualRefresh, setManualRefresh] = useState('');
  const [manualName, setManualName] = useState('');
  const [bundleText, setBundleText] = useState('');
  const [showBundle, setShowBundle] = useState(false);
  const [exported, setExported] = useState('');
  const [maxRetries, setMaxRetries] = useState(2);
  const [timeoutMs, setTimeoutMs] = useState(120000);
  const pollRef = useRef<ReturnType<typeof setInterval> | null>(null);

  const loadState = useCallback(async () => {
    try {
      const res: WorkbuddyStatePayload = await api('/admin/workbuddy/state');
      setWb(res);
      setMaxRetries(res.settings.maxRetries ?? 2);
      setTimeoutMs(res.settings.requestTimeoutMs ?? 120000);
    } catch (e: any) {
      notice(e?.message || 'Failed to load WorkBuddy state', 'error');
    }
  }, [notice]);

  useEffect(() => {
    void loadState();
  }, [loadState]);

  useEffect(() => {
    return () => {
      if (pollRef.current) clearInterval(pollRef.current);
    };
  }, []);

  const stopPolling = () => {
    if (pollRef.current) {
      clearInterval(pollRef.current);
      pollRef.current = null;
    }
  };

  // Account rotation: which strategy picks the next account, and whether one account answers alone.
  const [rotOpen, setRotOpen] = useState(false);
  const rotRef = useRef<HTMLDivElement | null>(null);
  useEffect(() => {
    if (!rotOpen) return;
    const close = (e: MouseEvent) => { if (rotRef.current && !rotRef.current.contains(e.target as Node)) setRotOpen(false); };
    const esc = (e: KeyboardEvent) => { if (e.key === 'Escape') setRotOpen(false); };
    document.addEventListener('mousedown', close);
    document.addEventListener('keydown', esc);
    return () => { document.removeEventListener('mousedown', close); document.removeEventListener('keydown', esc); };
  }, [rotOpen]);
  const rotation: Rotation = wb?.settings.rotation || 'drain';
  const singleActive = wb?.settings.singleActiveId || '';
  const saveRotation = async (patch: { rotation?: Rotation; singleActiveId?: string }) => {
    setBusy('rotation');
    try {
      const res: WorkbuddyStatePayload = await api('/admin/workbuddy/settings', patch);
      setWb({ settings: res.settings, availability: res.availability });
      setRotOpen(false);
      notice(patch.singleActiveId ? 'Only that account answers now; the others are kept for when it is switched off.' : patch.singleActiveId === '' ? 'The pool is back: every enabled account takes its turn.' : 'Rotation strategy saved.');
    } catch (e: any) {
      notice(e?.message || 'Failed to save the rotation', 'error');
    } finally {
      setBusy('');
    }
  };

  // Daily keep-alive: one tiny request a day to each account that was not used, so WorkBuddy keeps granting its free credits.
  const keepAlive = wb?.settings.keepAlive !== false;
  const [keepingNow, setKeepingNow] = useState(false);
  const saveKeepAlive = async (on: boolean) => {
    setBusy('keep-alive');
    try {
      const res: WorkbuddyStatePayload = await api('/admin/workbuddy/settings', { keepAlive: on });
      setWb({ settings: res.settings, availability: res.availability });
      notice(on ? 'Daily keep-alive is on: each account that was not used today gets one tiny request.' : 'Daily keep-alive is off: Polygate sends nothing on its own.');
    } catch (e: any) {
      notice(e?.message || 'Failed to save the keep-alive setting', 'error');
    } finally {
      setBusy('');
    }
  };
  const keepAliveNow = async () => {
    setKeepingNow(true);
    try {
      const res: WorkbuddyStatePayload & { sent: { accountId: string; ok: boolean; note: string }[] } = await api('/admin/workbuddy/keepalive', {});
      setWb({ settings: res.settings, availability: res.availability });
      const sent = res.sent || [];
      const ok = sent.filter((x) => x.ok).length;
      notice(sent.length === 0
        ? 'Nothing to send: every enabled account was already used or kept alive today.'
        : `Kept alive ${sent.length} account${sent.length === 1 ? '' : 's'}${ok === sent.length ? '.' : ` (${ok} worked, ${sent.length - ok} failed; see the Status column).`}`,
        ok === sent.length ? undefined : 'error');
    } catch (e: any) {
      notice(e?.message || 'Keep alive now failed', 'error');
    } finally {
      setKeepingNow(false);
    }
  };

  // Refresh Quotas: every enabled account's balance, read from the billing page; no chat is sent.
  const refreshQuotas = async () => {
    setBusy('refresh-all');
    try {
      const res: WorkbuddyStatePayload & { ok: number; failed: number; failedNames: string[] } = await api('/admin/workbuddy/refresh-all', {});
      setWb({ settings: res.settings, availability: res.availability });
      notice(!accounts.length ? 'No accounts to refresh.'
        : res.failed ? `Refreshed ${res.ok} account${res.ok === 1 ? '' : 's'}; ${res.failed} failed (last known values kept).`
        : `Refreshed quotas for ${res.ok} account${res.ok === 1 ? '' : 's'}.`, res.failed ? 'error' : undefined);
    } catch (e: any) {
      notice(e?.message || 'Refresh failed', 'error');
    } finally {
      setBusy('');
    }
  };

  // Export: the sign-in credentials as a share bundle, copied to the clipboard like Z.ai does.
  const exportAccount = async (id: string) => {
    try {
      const r = await api('/admin/workbuddy/export', { id });
      await navigator.clipboard.writeText(JSON.stringify(r, null, 2));
      setExported(id);
      notice('Account bundle copied to clipboard.');
    } catch (e: any) {
      notice(e?.message || 'Could not copy the account bundle.', 'error');
    }
  };
  const exportAll = async () => {
    try {
      const r = await api('/admin/workbuddy/export-all', {});
      await navigator.clipboard.writeText(JSON.stringify(r, null, 2));
      setExported('all');
      notice(`Copied ${accounts.length} account bundle${accounts.length === 1 ? '' : 's'} to clipboard.`);
    } catch (e: any) {
      notice(e?.message || 'Could not copy the account bundles.', 'error');
    }
  };
  const importBundle = async () => {
    if (!bundleText.trim()) return;
    let parsed: unknown;
    try { parsed = JSON.parse(bundleText); } catch { notice('That is not valid JSON.', 'error'); return; }
    setBusy('import-bundle');
    try {
      const res: WorkbuddyStatePayload & { imported: number; updated: number; failed: { index: number; error: string }[] } = await api('/admin/workbuddy/import-bundle', { bundle: parsed });
      setWb({ settings: res.settings, availability: res.availability });
      const bad = res.failed || [];
      notice(`Imported ${res.imported} new, updated ${res.updated}${bad.length ? `; ${bad.length} failed: ${bad.map((f) => f.error).join('; ')}` : '.'}`, bad.length ? 'error' : undefined);
      if (!bad.length) { setBundleText(''); setShowBundle(false); }
    } catch (e: any) {
      notice(e?.message || 'Import failed', 'error');
    } finally {
      setBusy('');
    }
  };

  // Import Models: reads WorkBuddy's live catalog and applies it. The catalog travels back in the same
  // response, so the list redraws from what the server did rather than from a second request.
  const importModels = async () => {
    setBusy('import');
    try {
      const res: ImportResult & { settings: WorkbuddyStatePayload['settings'] } = await api('/admin/workbuddy/import', {});
      const free = (res.settings.catalog?.models || []).filter((m) => m.plan === 'free').length;
      notice(`${res.added} added, ${res.updated} refreshed${res.removed ? `, ${res.removed} removed` : ''} — ${free} free model${free === 1 ? '' : 's'} with a credit twin${res.blocked.length ? `; no automatic chain for ${res.blocked.join(', ')} (a chain of yours has that name)` : ''}`);
      await loadState();
      onRefresh();
      onDiscover();
    } catch (e: any) {
      notice(e?.message || 'Failed to import WorkBuddy models', 'error');
    } finally {
      setBusy('');
    }
  };

  const startOAuth = async () => {
    setBusy('oauth-start');
    try {
      const res: { sessionId: string; authUrl: string; state: string } = await api('/admin/workbuddy/login/start', {});
      setLoginSession(res);
      window.open(res.authUrl, '_blank', 'noopener,noreferrer');
      stopPolling();
      pollRef.current = setInterval(async () => {
        try {
          const p: { status: string; account?: WorkbuddyAccountView } = await api('/admin/workbuddy/login/poll', { sessionId: res.sessionId });
          if (p.status === 'ok') {
            stopPolling();
            setLoginSession(null);
            notice(`WorkBuddy account signed in: ${p.account?.name || 'OK'}`);
            await loadState();
            onRefresh();
            onDiscover();
          } else if (p.status === 'error' || p.status === 'cancelled') {
            stopPolling();
            setLoginSession(null);
          }
        } catch {
          // keep polling
        }
      }, 2000);
    } catch (e: any) {
      notice(e?.message || 'Failed to start WorkBuddy sign-in', 'error');
    } finally {
      setBusy('');
    }
  };

  const cancelOAuth = async () => {
    stopPolling();
    const sid = loginSession?.sessionId;
    setLoginSession(null);
    if (sid) {
      await api('/admin/workbuddy/login/cancel', { sessionId: sid }).catch(() => {});
    }
  };

  const addManual = async (e: any) => {
    e.preventDefault();
    if (!manualToken.trim()) return;
    setBusy('add-manual');
    try {
      await api('/admin/workbuddy/add', {
        accessToken: manualToken.trim(),
        refreshToken: manualRefresh.trim() || undefined,
        name: manualName.trim() || undefined,
      });
      setManualToken('');
      setManualRefresh('');
      setManualName('');
      setShowManual(false);
      notice('WorkBuddy account added');
      await loadState();
      onRefresh();
      onDiscover();
    } catch (e: any) {
      notice(e?.message || 'Failed to add account', 'error');
    } finally {
      setBusy('');
    }
  };

  const toggleAccount = async (a: WorkbuddyAccountView) => {
    setBusy(`toggle-${a.id}`);
    try {
      await api('/admin/workbuddy/account', { id: a.id, enabled: !a.enabled });
      await loadState();
      onRefresh();
    } catch (e: any) {
      notice(e?.message || 'Failed to update account', 'error');
    } finally {
      setBusy('');
    }
  };

  const probeAccount = async (a: WorkbuddyAccountView) => {
    setBusy(`probe-${a.id}`);
    try {
      const res: { account: WorkbuddyAccountView } = await api('/admin/workbuddy/probe', { id: a.id });
      const creditNote = res.account.quotaSummary ? ` (${res.account.quotaSummary})` : '';
      notice(res.account.status === 'ok' ? `${a.name}: healthy${creditNote}` : `${a.name}: ${res.account.lastError || 'error'}`, res.account.status === 'ok' ? 'ok' : 'error');
      await loadState();
    } catch (e: any) {
      notice(e?.message || 'Probe failed', 'error');
    } finally {
      setBusy('');
    }
  };

  const removeAccount = async (a: WorkbuddyAccountView) => {
    setBusy(`rm-${a.id}`);
    try {
      await api('/admin/workbuddy/remove', { id: a.id });
      notice(`Removed ${a.name}`);
      await loadState();
      onRefresh();
    } catch (e: any) {
      notice(e?.message || 'Failed to remove account', 'error');
    } finally {
      setBusy('');
    }
  };

  const saveSettings = async () => {
    setBusy('save-settings');
    try {
      await api('/admin/workbuddy/settings', { maxRetries, requestTimeoutMs: timeoutMs });
      notice('WorkBuddy pool settings saved');
      await loadState();
    } catch (e: any) {
      notice(e?.message || 'Failed to save settings', 'error');
    } finally {
      setBusy('');
    }
  };

  const copyText = async (val: string) => {
    try {
      await navigator.clipboard.writeText(val);
      notice('Copied to clipboard');
    } catch {
      notice('Clipboard unavailable', 'error');
    }
  };

  const accounts = wb?.settings.accounts || [];
  const ready = wb?.availability.ready ?? 0;
  const provider = data.settings.providers.find((p) => p.kind === 'workbuddy');
  const catalog = wb?.settings.catalog;
  const catalogModels = catalog?.models || [];
  const freeCount = catalogModels.filter((m) => m.plan === 'free').length;
  const now = Date.now();
  const catalogFresh = !!catalog;
  const importedAt = catalog?.importedAt ? new Date(catalog.importedAt).toLocaleString() : '';

  return (
    <div className="wb-area">
      {provider && !provider.enabled && (
        <div className="preset-banner">
          <div className="wb-banner-icon" aria-hidden="true">i</div>
          <div className="preset-copy">
            <strong>WorkBuddy AI is currently turned off</strong>
            <small>Enable it so clients can route requests to the models listed below once they are imported.</small>
          </div>
          <div className="preset-actions">
            {onEnable && (
              <Button variant="primary" disabled={enablePending} onClick={onEnable}>
                <Play size={14} /> Enable WorkBuddy AI
              </Button>
            )}
          </div>
        </div>
      )}

      <div className="wb-stats-grid">
        <div className="bento-stat">
          <div className="bento-stat-icon"><User size={18} /></div>
          <div className="bento-stat-body">
            <span className="bento-label">Account Pool</span>
            <strong className="bento-value">{ready} <small>/ {accounts.length} ready</small></strong>
            <span className="bento-sub">OAuth + automatic token refresh</span>
          </div>
        </div>
        <div className="bento-stat">
          <div className="bento-stat-icon"><Box size={18} /></div>
          <div className="bento-stat-body">
            <span className="bento-label">Imported Models</span>
            <strong className="bento-value">{catalogFresh ? catalogModels.length : '—'} <small>models</small></strong>
            <span className="bento-sub">{catalogFresh ? `${freeCount} free (with a credit twin) · ${catalogModels.length - freeCount} on credits` : 'Not imported yet'}</span>
          </div>
        </div>
        <div className="bento-stat accent-edge">
          <div className="bento-stat-icon"><Activity size={18} /></div>
          <div className="bento-stat-body">
            <span className="bento-label">Gateway Status</span>
            <strong className="bento-value">{provider?.enabled ? 'Active' : 'Paused'}</strong>
            <span className="bento-sub">IDE channel headers &amp; session affinity</span>
          </div>
        </div>
      </div>

      <section className="section-block">
        <div className="section-toolbar">
          <div className="section-title">
            <Sparkles size={18} />
            <h2>WorkBuddy AI Accounts</h2>
          </div>
          <div className="toolbar-spacer" />
          <Button variant="primary" disabled={busy === 'import' || !accounts.length} onClick={importModels} title="Read WorkBuddy's live catalog: add every free and credit model with a free→credit twin, leave out Pro-only ones">
            {busy === 'import' ? <Loader2 size={15} className="spin" /> : <Download size={15} />}
            Import Models
          </Button>
          <Button onClick={() => setShowManual((v) => !v)}>
            <KeyRound size={15} /> Import Token
          </Button>
          <Button disabled={!!busy || !accounts.length} onClick={refreshQuotas} title="Read every enabled account's balance from WorkBuddy's billing page (no chat is sent)">
            {busy === 'refresh-all' ? <Loader2 size={15} className="spin" /> : <RefreshCw size={15} />} Refresh Quotas
          </Button>
          <Button disabled={!!busy || !accounts.length} onClick={exportAll} title="Copy every account's sign-in bundle to the clipboard, in the same format Import Token accepts">
            {exported === 'all' ? <Check size={15} /> : <FileJson size={15} />} {exported === 'all' ? 'Copied All!' : 'Export All'}
          </Button>
          <Button variant="primary" disabled={busy === 'oauth-start' || !!loginSession} onClick={startOAuth}>
            {busy === 'oauth-start' ? <Loader2 size={15} className="spin" /> : <UserPlus size={15} />}
            Sign in with WorkBuddy
          </Button>
        </div>

        {loginSession && (
          <div className="wb-oauth-banner">
            <div className="wb-oauth-info">
              <Loader2 size={18} className="spin" />
              <div>
                <strong>Waiting for browser login…</strong>
                <small>Complete sign-in in the opened tab. Polygate will automatically capture and save your token.</small>
              </div>
            </div>
            <div className="wb-oauth-actions">
              <Button onClick={() => copyText(loginSession.authUrl)}>
                <Copy size={14} /> Copy Link
              </Button>
              <a className="button" href={loginSession.authUrl} target="_blank" rel="noopener noreferrer">
                <ExternalLink size={14} /> Open
              </a>
              <Button onClick={cancelOAuth}>
                <X size={14} /> Cancel
              </Button>
            </div>
          </div>
        )}

        {showManual && (
          <form className="wb-manual-form" onSubmit={addManual}>
            <div className="form-grid three">
              <Field label="Account Name (optional)">
                <input value={manualName} onChange={(e) => setManualName(e.target.value)} placeholder="e.g. WorkBuddy Main" />
              </Field>
              <Field label="Access Token (Bearer)">
                <input value={manualToken} onChange={(e) => setManualToken(e.target.value)} placeholder="eyJhbGciOiJSUzI1NiIs..." required />
              </Field>
              <Field label="Refresh Token (optional)">
                <input value={manualRefresh} onChange={(e) => setManualRefresh(e.target.value)} placeholder="eyJhbGciOiJIUzUxMiIs..." />
              </Field>
            </div>
            <div className="form-actions">
              <Button type="button" onClick={() => setShowManual(false)}>Cancel</Button>
              <Button type="button" onClick={() => setShowBundle((v) => !v)} title="Paste an account bundle from Export or Export All">
                <Upload size={14} /> {showBundle ? 'Hide Bundle' : 'Import Bundle'}
              </Button>
              <Button type="submit" variant="primary" disabled={busy === 'add-manual'}>
                <Plus size={14} /> Save Account
              </Button>
            </div>
            {showBundle && (
              <div className="wb-bundle">
                <Field label="Account bundle (from Export / Export All)">
                  <textarea value={bundleText} onChange={(e) => setBundleText(e.target.value)} rows={5} placeholder='{"format":"polygate-workbuddy-accounts","accounts":[…]}' />
                </Field>
                <div className="form-actions">
                  <Button type="button" variant="primary" disabled={!!busy || !bundleText.trim()} onClick={importBundle}>
                    {busy === 'import-bundle' ? <Loader2 size={14} className="spin" /> : <Upload size={14} />} Import Bundle
                  </Button>
                </div>
              </div>
            )}
          </form>
        )}

        {accounts.length === 0 ? (
          <Empty
            icon={Sparkles}
            title="No WorkBuddy AI accounts connected"
          >
            Click “Sign in with WorkBuddy” to authenticate via workbuddy.ai and unlock DeepSeek V4.1, GLM-5.2, Kimi-K2.7, and MiniMax-M3.
          </Empty>
        ) : (
          <div className="table-wrap">
            <table>
              <thead>
                <tr>
                  <th>Account</th>
                  <th>Source</th>
                  <th>Status</th>
                  <th>Credits</th>
                  <th>Token</th>
                  <th className="numeric">Actions</th>
                </tr>
              </thead>
              <tbody>
                {accounts.map((a) => {
                  const cooling = a.cooldownUntil > now;
                  const badgeState = !a.enabled ? 'neutral' : cooling ? 'warn' : a.status === 'ok' ? 'good' : a.status === 'error' || a.status === 'blocked' ? 'bad' : 'neutral';
                  const badgeLabel = !a.enabled ? 'Disabled' : cooling ? 'Cooldown' : a.status === 'ok' ? 'Active' : a.status === 'blocked' ? 'Limited' : a.status === 'error' ? 'Error' : 'Ready';
                  return (
                    <tr key={a.id}>
                      <td>
                        <strong className="model-name">{a.name}</strong>
                        <small className="muted">{a.uid || a.id}</small>
                      </td>
                      <td><span className="protocol">{a.source.toUpperCase()}</span></td>
                      <td>
                        <Badge state={badgeState}>{badgeLabel}</Badge>
                        {a.lastError && <small className="red">{a.lastError}</small>}
                        {!!a.keepAliveAt && (
                          <small className={`wb-ka-note ${a.keepAliveStatus === 'failed' ? 'red' : 'muted'}`} title={a.keepAliveNote ? `Keep-alive: ${a.keepAliveNote}` : `Keep-alive ${a.keepAliveStatus === 'ok' ? 'sent' : 'failed'} ${new Date(a.keepAliveAt!).toLocaleString()}`}>
                            Keep-alive {a.keepAliveStatus === 'ok' ? '✓' : '✗'} {new Date(a.keepAliveAt!).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })}
                          </small>
                        )}
                      </td>
                      <td>
                        {a.quotaSummary ? (
                          <span className={a.quotaRemaining === 0 ? 'red' : 'muted'}>{a.quotaSummary}</span>
                        ) : (
                          <span className="muted">—</span>
                        )}
                      </td>
                      <td><code className="muted wb-token">{a.tokenPreview}</code></td>
                      <td className="numeric">
                        <div className="row-actions">
                          <Button
                            disabled={busy === `toggle-${a.id}`}
                            onClick={() => toggleAccount(a)}
                            title={a.enabled ? 'Stop routing requests to this account' : 'Resume routing requests to this account'}
                          >
                            {a.enabled ? 'Disable' : 'Enable'}
                          </Button>
                          <Button onClick={() => exportAccount(a.id)} disabled={!!busy} title={exported === a.id ? 'Copied!' : "Export: copy this account's sign-in bundle to the clipboard"} aria-label="Export account">
                            {exported === a.id ? <Check size={14} /> : <FileJson size={14} />}
                          </Button>
                          <Button onClick={() => probeAccount(a)} disabled={busy === `probe-${a.id}`} title="Test live inference">
                            {busy === `probe-${a.id}` ? <Loader2 size={14} className="spin" /> : <CheckCircle2 size={14} />}
                            Probe
                          </Button>
                          <Button onClick={() => removeAccount(a)} disabled={busy === `rm-${a.id}`} title="Remove account">
                            <Trash2 size={14} />
                          </Button>
                        </div>
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        )}
      </section>

      <section className="section-block">
        <div className="section-toolbar">
          <div className="section-title">
            <Box size={18} />
            <h2>Imported Models</h2>
          </div>
          <div className="toolbar-spacer" />
          {catalog && <small className="wb-catalog-when">from WorkBuddy's catalog · {importedAt}</small>}
        </div>

        {!catalog && (
          <Empty
            icon={Box}
            title="No models imported yet"
          >
            Import Models reads WorkBuddy's live catalog. Every model that is free right now gets a credit twin and a chain that starts free and moves to credits when the free allowance is used up; credit-only models are added as they are; Pro-only models are left out, since credits cannot buy them.
          </Empty>
        )}

        {catalog && (
          <>
            <div className="wb-pair-legend">
              <span><Badge state="available">Free</Badge> free while the daily allowance lasts, never spends credits</span>
              <span><Badge state="warn">Credits</Badge> the same model on credits; the chain goes here when free runs out</span>
              <span><Badge state="neutral">Credits</Badge> a model that always costs credits</span>
            </div>
            <div className="table-wrap">
              <table className="wb-catalog-table">
                <thead>
                  <tr>
                    <th>Model</th>
                    <th>Ask for</th>
                    <th>Plan</th>
                    <th>Cost</th>
                    <th>Status</th>
                  </tr>
                </thead>
                <tbody>
                  {catalogModels.map((m) => {
                    const paused = m.state === 'cooldown' && m.cooldownUntil > now;
                    const chainName = m.plan === 'free' ? m.upstreamId : m.freeId ? catalogModels.find((f) => f.id === m.freeId)?.upstreamId : '';
                    return (
                      <tr key={m.id} className={m.plan === 'free' ? 'wb-row-free' : m.plan === 'image' ? 'wb-row-image' : m.freeId ? 'wb-row-twin' : ''}>
                        <td>
                          <strong>{m.name}</strong>
                          <small className="wb-model-id">{m.upstreamId}</small>
                        </td>
                        <td>
                          <code>{m.id.replace(/^workbuddy\//, '')}</code>
                          {m.plan === 'image' && (
                            <small className="wb-model-hint">image model — call <code>POST /v1/images/generations</code> (or <code>/v1/images/edits</code>), never chat</small>
                          )}
                          {m.plan === 'free' && (
                            <small className="wb-model-hint">
                              or <code>{chainName}</code> — free first, then <code>{chainName}-credit</code> automatically
                            </small>
                          )}
                        </td>
                        <td>
                          {m.plan === 'image' ? <Badge state="neutral">Image</Badge> : m.plan === 'free' ? <Badge state="available">Free</Badge> : m.freeId ? <Badge state="warn">Credits after free</Badge> : <Badge state="neutral">Credits</Badge>}
                        </td>
                        <td>
                          {m.plan === 'image' ? (
                            <span title={m.reason}>per image, ~3 credits</span>
                          ) : m.plan === 'free' ? (
                            <span title={m.reason}>{m.promotion?.until ? `Free until ${new Date(m.promotion.until).toDateString()}` : 'Free'}</span>
                          ) : (
                            <span title={m.reason}>x{m.credits} credits</span>
                          )}
                        </td>
                        <td>
                          {m.plan === 'image' ? (
                            <span title="Image models are not chat-checked: they are ready whenever an enabled account has credits">
                              <Badge state={accounts.some((a) => a.enabled) ? 'available' : 'unavailable'}>{accounts.some((a) => a.enabled) ? 'Images only' : 'No account'}</Badge>
                            </span>
                          ) : paused ? (
                            <Badge state="warn">Paused until {new Date(m.cooldownUntil).toLocaleTimeString()}</Badge>
                          ) : m.state === 'available' ? (
                            <Badge state="available">Ready</Badge>
                          ) : m.state === 'unavailable' ? (
                            <Badge state="unavailable">Unavailable</Badge>
                          ) : (
                            <Badge state="neutral">Unchecked</Badge>
                          )}
                          {m.error && <small className="wb-model-error">{m.error.slice(0, 120)}</small>}
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            </div>
            {catalog.excluded.length > 0 && (
              <details className="wb-excluded">
                <summary>{catalog.excluded.length} model{catalog.excluded.length === 1 ? '' : 's'} left out — Pro-only ones cannot be used even with credits</summary>
                <ul>
                  {catalog.excluded.map((e) => (
                    <li key={e.id}>
                      <strong>{e.name}</strong> <code>{e.id}</code>
                      <Badge state={e.plan === 'premium' ? 'unavailable' : 'neutral'}>{e.plan === 'premium' ? 'Pro Only' : 'Skipped'}</Badge>
                      <small>{e.reason}</small>
                    </li>
                  ))}
                </ul>
              </details>
            )}
          </>
        )}
      </section>

      <details className="section-block wb-policy-card">
        <summary className="wb-policy-summary">
          <div className="wb-policy-title">
            <Shield size={18} />
            <div>
              <strong>Pool &amp; Retry Policy</strong>
              <small>Configure automatic account rotation, retry attempts on rate-limits, and upstream timeouts.</small>
            </div>
          </div>
          <ChevronDown size={16} className="wb-policy-chevron" />
        </summary>
        <div className="wb-policy-body">
          <div className="wb-rotation">
            <div className="wb-rotation-head">
              <Shuffle size={15} />
              <strong>Account Rotation</strong>
              <small>How the next request picks an account from the pool. A conversation stays on the account it started with for 30 minutes whatever the strategy.</small>
            </div>
            <div className="wb-rotation-row wb-keepalive">
              <Toggle checked={keepAlive} disabled={busy === 'keep-alive'} onChange={saveKeepAlive} label="Daily keep-alive" detail="One tiny request a day to each account that was not used, so WorkBuddy keeps granting its free credits." />
              <Button disabled={keepingNow || !keepAlive || accounts.length === 0} onClick={keepAliveNow} title="Send today's request now to every account that has not been used today">
                {keepingNow ? <Loader2 size={14} className="spin" /> : <Send size={14} />} Keep alive now
              </Button>
            </div>
            <div className="wb-rotation-row" ref={rotRef}>
              <span className="wb-pill wb-pill-label">Rotation</span>
              <button
                type="button"
                className={'wb-pill' + (singleActive ? ' wb-pill-on' : '')}
                disabled={busy === 'rotation' || accounts.length === 0}
                onClick={() => saveRotation({ singleActiveId: singleActive ? '' : (accounts.find((a) => a.id === singleActive)?.id || accounts[0].id) })}
                title={singleActive ? 'Turn off: every enabled account takes its turn' : 'Use one account alone; the others wait until this is switched off'}
              >
                {busy === 'rotation' ? <Loader2 size={13} className="spin" /> : singleActive ? <Check size={13} /> : null}
                Single Active
                {singleActive && <em>{accounts.find((a) => a.id === singleActive)?.name || singleActive}</em>}
              </button>
              {singleActive && accounts.length > 1 && (
                <select
                  className="wb-pill wb-pill-select"
                  value={singleActive}
                  disabled={busy === 'rotation'}
                  onChange={(e) => saveRotation({ singleActiveId: e.target.value })}
                  title="Which account answers alone"
                >
                  {accounts.map((a) => <option key={a.id} value={a.id}>{a.name}{a.enabled ? '' : ' (disabled)'}</option>)}
                </select>
              )}
              <div className="wb-rotation-picker">
                <button
                  type="button"
                  className={'wb-pill wb-pill-strategy' + (rotOpen ? ' wb-pill-open' : '')}
                  disabled={busy === 'rotation'}
                  onClick={() => setRotOpen((v) => !v)}
                  aria-haspopup="listbox"
                  aria-expanded={rotOpen}
                  title={ROTATIONS.find((r) => r.id === rotation)?.detail}
                >
                  {ROTATIONS.find((r) => r.id === rotation)?.label.split(' (')[0]}
                  {rotOpen ? <ChevronUp size={14} /> : <ChevronDown size={14} />}
                </button>
                {rotOpen && (
                  <ul className="wb-rotation-menu" role="listbox" aria-label="Rotation strategy">
                    {ROTATIONS.map((r) => (
                      <li key={r.id} role="option" aria-selected={r.id === rotation}>
                        <button
                          type="button"
                          className={'wb-rotation-item' + (r.id === rotation ? ' is-selected' : '')}
                          disabled={busy === 'rotation'}
                          onClick={() => saveRotation({ rotation: r.id })}
                          title={r.detail}
                        >
                          <span>
                            <strong>{r.label}</strong>
                            <small>{r.detail}</small>
                          </span>
                          {r.id === rotation && <Check size={16} />}
                        </button>
                      </li>
                    ))}
                  </ul>
                )}
              </div>
            </div>
          </div>
          <div className="form-grid">
            <Field label="Max Failover Retries">
              <input type="number" min={0} max={10} value={maxRetries} onChange={(e) => setMaxRetries(Number(e.target.value))} />
            </Field>
            <Field label="Request Timeout (ms)">
              <input type="number" min={5000} max={600000} step={1000} value={timeoutMs} onChange={(e) => setTimeoutMs(Number(e.target.value))} />
            </Field>
          </div>
          <div className="form-actions">
            <Button variant="primary" disabled={busy === 'save-settings'} onClick={saveSettings}>
              <RefreshCw size={14} /> Save Policy
            </Button>
          </div>
        </div>
      </details>
    </div>
  );
}
