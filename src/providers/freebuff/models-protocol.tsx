import { useEffect, useState } from 'react';
import { AlertCircle, KeyRound, Loader2, RefreshCw, Search } from 'lucide-react';
import { api } from '../../api';
import { useConfirm } from '../../confirm';
import { type FreebuffDataResponse } from './accounts';
import { ApplyTag, Badge, Button, Field, Select, Toggle, when } from '../../ui';
import type { Notice } from '../../panels';

function isDeepseekExpensiveUtcWindow(now: Date = new Date()): boolean {
  const bj = new Date(now.getTime() + 8 * 3600_000);
  const bjDay = bj.getUTCDay();
  if (bjDay === 0 || bjDay === 6) return false;
  const h = now.getUTCHours();
  return h >= 0 && h < 10;
}

function fmtCtx(n?: number): string {
  if (!n || !Number.isFinite(n)) return '—';
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(n % 1_000_000 === 0 ? 0 : 1)}M`;
  return `${Math.round(n / 1000)}K`;
}

export function ModelsProtocolTab({
  data,
  onData,
  onDiscover,
  notice,
}: {
  data: FreebuffDataResponse;
  onData: (next: FreebuffDataResponse) => void;
  onDiscover: () => void;
  notice: Notice;
}) {
  const s = data.settings;
  const sSig = JSON.stringify([
    s.transportMode || 'auto',
    s.webHost || 'https://freebuff.com',
    s.baseUrl || 'https://www.codebuff.com',
    s.fallbackChain || [],
    !!s.keepalive,
    s.threadCleanupIntervalSec ?? 0,
    s.requestTimeoutMs ?? 120000,
    s.catalogEnabled !== false,
    s.deviceSigningEnabled !== false,
    s.compressRequests !== false,
    s.multiSession !== false,
    s.cliVersion || '0.2.39',
  ]);
  const [transportMode, setTransportMode] = useState(s.transportMode || 'auto');
  const [catalogEnabled, setCatalogEnabled] = useState(s.catalogEnabled !== false);
  const [deviceSigningEnabled, setDeviceSigningEnabled] = useState(s.deviceSigningEnabled !== false);
  const [compressRequests, setCompressRequests] = useState(s.compressRequests !== false);
  const [multiSession, setMultiSession] = useState(s.multiSession !== false);
  const [keepalive, setKeepalive] = useState(!!s.keepalive);

  const [webHost, setWebHost] = useState(s.webHost || 'https://freebuff.com');
  const [baseUrl, setBaseUrl] = useState(s.baseUrl || 'https://www.codebuff.com');
  const [cliVersion, setCliVersion] = useState(s.cliVersion || '0.2.39');
  const [fallbackText, setFallbackText] = useState((s.fallbackChain || []).join(', '));
  const [cleanupSec, setCleanupSec] = useState(String(s.threadCleanupIntervalSec ?? 0));
  const [timeoutMs, setTimeoutMs] = useState(String(s.requestTimeoutMs ?? 120000));

  const [modelSearch, setModelSearch] = useState('');
  const [modelFilter, setModelFilter] = useState<'all' | 'open' | 'locked' | 'multimodal' | 'live'>('all');

  const [dirty, setDirty] = useState(false);
  const [busy, setBusy] = useState('');
  const [error, setError] = useState('');
  const { confirm, dialog } = useConfirm();

  useEffect(() => {
    if (dirty) return;
    setTransportMode(s.transportMode || 'auto');
    setCatalogEnabled(s.catalogEnabled !== false);
    setDeviceSigningEnabled(s.deviceSigningEnabled !== false);
    setCompressRequests(s.compressRequests !== false);
    setMultiSession(s.multiSession !== false);
    setKeepalive(!!s.keepalive);
    setWebHost(s.webHost || 'https://freebuff.com');
    setBaseUrl(s.baseUrl || 'https://www.codebuff.com');
    setCliVersion(s.cliVersion || '0.2.39');
    setFallbackText((s.fallbackChain || []).join(', '));
    setCleanupSec(String(s.threadCleanupIntervalSec ?? 0));
    setTimeoutMs(String(s.requestTimeoutMs ?? 120000));
  }, [sSig, dirty]);

  const expensiveWindow = isDeepseekExpensiveUtcWindow();
  const cat = data.catalog;
  const dk = data.deviceKey;

  async function save(e: React.FormEvent) {
    e.preventDefault();
    setBusy('save');
    setError('');
    try {
      const next = (await api('/admin/freebuff/settings', {
        transportMode,
        catalogEnabled,
        deviceSigningEnabled,
        compressRequests,
        multiSession,
        keepalive,
        webHost: webHost.trim(),
        baseUrl: baseUrl.trim(),
        cliVersion: cliVersion.trim() || '0.2.39',
        fallbackChain: fallbackText
          .split(',')
          .map((x: string) => x.trim())
          .filter(Boolean),
        threadCleanupIntervalSec: Number(cleanupSec) || 0,
        requestTimeoutMs: Number(timeoutMs) || 120000,
      })) as FreebuffDataResponse;
      onData(next);
      setDirty(false);
      onDiscover();
      notice('Freebuff protocol & transport settings saved');
    } catch (err: any) {
      setError(err.message || String(err));
    } finally {
      setBusy('');
    }
  }

  async function refreshCatalog() {
    setBusy('catalog');
    setError('');
    try {
      const res = (await api('/admin/freebuff/catalog/refresh', {})) as FreebuffDataResponse & {
        result?: { ok: number; unsupported: number; error: number };
      };
      onData(res);
      onDiscover();
      notice(
        res.result
          ? `Catalog refreshed (${res.result.ok} live, ${res.result.unsupported} fallback, ${res.result.error} failed)`
          : 'Catalog refreshed',
      );
    } catch (err: any) {
      setError(err.message || String(err));
    } finally {
      setBusy('');
    }
  }

  async function rotateDeviceKey() {
    if (
      !(await confirm(
        'Generate a new Ed25519 device signing key pair? Existing registrations will be re-registered automatically on next catalog or session request.',
        { title: 'Rotate Ed25519 Device Key', confirm: 'Rotate key' },
      ))
    ) {
      return;
    }
    setBusy('rotate');
    setError('');
    try {
      const res = (await api('/admin/freebuff/device-key/rotate', {})) as FreebuffDataResponse;
      onData(res);
      notice('Rotated Ed25519 device key pair');
    } catch (err: any) {
      setError(err.message || String(err));
    } finally {
      setBusy('');
    }
  }

  const shownModels = (data.models || []).filter((m: any) => {
    if (modelFilter === 'open' && !m.availableNow) return false;
    if (modelFilter === 'locked' && m.availableNow) return false;
    if (modelFilter === 'multimodal' && !m.multimodal) return false;
    if (modelFilter === 'live' && m.source !== 'live') return false;
    const q = modelSearch.trim().toLowerCase();
    if (!q) return true;
    return [m.id, m.displayName, m.catalogKey, m.agent].join(' ').toLowerCase().includes(q);
  });

  return (
    <div className="zai-box">
      {dirty&&<div className="unsaved-edits"><span>Unsaved changes</span><Button disabled={!!busy} onClick={()=>setDirty(false)}>Discard</Button></div>}
      {dialog}
      <div className="dialog-note info" style={{ marginBottom: 14 }}>
        <AlertCircle size={15} />
        <p>
          DeepSeek window (UTC+8 weekday 00:00–10:00 UTC peak):{' '}
          <strong>
            {expensiveWindow
              ? 'Peak hours active (off-peak models deferred until 10:00 UTC)'
              : 'Off-peak window (all active Freebuff tiers open)'}
          </strong>
          .
        </p>
      </div>

      <form onSubmit={e => void save(e)} style={{ marginBottom: 18 }}>
        {error && (
          <div className="dialog-note error" role="alert" style={{ marginBottom: 12 }}>
            <AlertCircle size={15} />
            <p>{error}</p>
          </div>
        )}

        <section className="section-block form-section">
          <div className="section-top" style={{ padding: 0, marginBottom: 12 }}>
            <h2>Transport &amp; CLI v0.2.39 Protocol</h2>
            <div className="fb-chip-row">
              <Button disabled={!!busy} onClick={() => void refreshCatalog()}>
                {busy === 'catalog' ? <Loader2 size={14} className="spin" /> : <RefreshCw size={14} />} Refresh Catalog
              </Button>
              <Button disabled={!!busy} onClick={() => void rotateDeviceKey()}>
                {busy === 'rotate' ? <Loader2 size={14} className="spin" /> : <KeyRound size={14} />} Rotate Device Key
              </Button>
            </div>
          </div>

          <div className="pool-kpi-grid cols-4" style={{ marginBottom: 14 }}>
            <div className="pool-kpi">
              <span className="pool-kpi-label">Live Catalog</span>
              <strong className={`pool-kpi-value compact ${cat?.active ? 'good' : ''}`}>
                {cat?.active ? `${cat.rowCount} rows (v${cat.version})` : 'Compiled fallback'}
              </strong>
            </div>
            <div className="pool-kpi">
              <span className="pool-kpi-label">Catalog Refresh</span>
              <strong className="pool-kpi-value compact">
                {cat?.refreshAt ? when(cat.refreshAt) : '—'}
              </strong>
            </div>
            <div className="pool-kpi">
              <span className="pool-kpi-label">Ed25519 Device Key</span>
              <strong className="pool-kpi-value compact mono">
                {dk?.hasKey ? dk.publicKeyHint : dk?.available ? 'Lazy (on register)' : 'Unavailable'}
              </strong>
            </div>
            <div className="pool-kpi">
              <span className="pool-kpi-label">Key Registrations</span>
              <strong className="pool-kpi-value">{dk?.registrationsCount ?? 0}</strong>
            </div>
          </div>

          <Field
            label="Transport Mode"
            hint="Auto selects Workspace Agent if enabled, otherwise Web Cookie, otherwise Bearer PAT."
          >
            <Select
              value={transportMode}
              onChange={v => {
                setDirty(true);
                setTransportMode(v);
              }}
            >
              <option value="auto">Auto (Workspace → Web Cookie → Bearer)</option>
              <option value="workspace">Workspace Agent (Experimental Desktop 0.0.199)</option>
              <option value="web_cookie">Web Cookie (freebuff.com — 409 upstream)</option>
              <option value="bearer">Bearer PAT (codebuff.com CLI v0.2.39 protocol)</option>
            </Select>
          </Field>

          <Toggle
            checked={catalogEnabled}
            onChange={v => {
              setDirty(true);
              setCatalogEnabled(v);
            }}
            label="Dynamic server model catalog (x-freebuff-catalog-protocol: 1)"
            detail="Fetches live models, rotating handles (fbm1.*), cost ladders, and automatically retries once on stale handles."
          />
          <Toggle
            checked={deviceSigningEnabled}
            onChange={v => {
              setDirty(true);
              setDeviceSigningEnabled(v);
            }}
            label="Ed25519 device-bound request signing"
            detail="Registers this install's Ed25519 key per account and signs catalog, session admission, and chat completion requests."
          />
          <Toggle
            checked={compressRequests}
            onChange={v => {
              setDirty(true);
              setCompressRequests(v);
            }}
            label="Gzip request bodies (>= 1 KB) & SSE gzip recovery"
            detail="Compresses large completion payloads and automatically falls back to plain JSON if an upstream endpoint rejects gzip."
          />
          <Toggle
            checked={multiSession}
            onChange={v => {
              setDirty(true);
              setMultiSession(v);
            }}
            label="Multi-session admission & purchase continuity"
            detail="Uses /api/v1/freebuff/session/admission with cli: claim prefixes, attempt IDs, and compact liveness heartbeats."
          />
          <Toggle
            checked={keepalive}
            onChange={v => {
              setDirty(true);
              setKeepalive(v);
            }}
            label="Session heartbeat & ad-refresh keepalive"
            detail="Sends compact liveness heartbeats every 45s and refreshes due catalogs in the background."
          />

          <details className="disclosure">
            <summary>Advanced Endpoints, Fallback Chain &amp; Timeouts</summary>
            <div className="form-grid">
              <Field label="Codebuff API Base">
                <input
                  value={baseUrl}
                  onChange={e => {
                    setDirty(true);
                    setBaseUrl(e.target.value);
                  }}
                />
              </Field>
              <Field label="Web Host">
                <input
                  value={webHost}
                  onChange={e => {
                    setDirty(true);
                    setWebHost(e.target.value);
                  }}
                />
              </Field>
              <Field label="Presented CLI Version (x-freebuff-client-version)">
                <input
                  value={cliVersion}
                  onChange={e => {
                    setDirty(true);
                    setCliVersion(e.target.value);
                  }}
                />
              </Field>
              <Field label="Request Timeout (ms)">
                <input
                  type="number"
                  required
                  min={1000}
                  max={600000}
                  value={timeoutMs}
                  onChange={e => {
                    setDirty(true);
                    setTimeoutMs(e.target.value);
                  }}
                />
              </Field>
              <Field label="Thread Cleanup Interval (sec)" hint="0 = disabled.">
                <input
                  type="number"
                  required
                  min={0}
                  max={86400}
                  value={cleanupSec}
                  onChange={e => {
                    setDirty(true);
                    setCleanupSec(e.target.value);
                  }}
                />
              </Field>
              <Field label="Fallback Model Chain" hint="Comma-separated ordered fallback models.">
                <input
                  value={fallbackText}
                  onChange={e => {
                    setDirty(true);
                    setFallbackText(e.target.value);
                  }}
                />
              </Field>
            </div>
          </details>

          <div className="form-actions left" style={{ marginTop: 14 }}>
            <Button variant="primary" type="submit" disabled={!!busy}>
              {busy === 'save' ? 'Saving…' : 'Save protocol settings'}
            </Button>
            <ApplyTag when="save" />
          </div>
        </section>
      </form>

      {cat?.costLadder && cat.costLadder.stops.length > 0 && (
        <section className="section-block form-section" style={{ marginBottom: 18 }}>
          <div className="section-top" style={{ padding: 0, marginBottom: 10 }}>
            <h2>Live Cost Ladder</h2>
            <small className="muted">
              Top: {cat.costLadder.top} · New chat: {cat.costLadder.newTab}
            </small>
          </div>
          <div className="fb-chip-row">
            {cat.costLadder.stops.map(st => (
              <span key={st.stop} title={st.tooltip}>
                <Badge
                  state={st.state === 'open' ? 'available' : st.state === 'paid' ? 'cooldown' : 'neutral'}
                >
                  {st.label} ({st.state})
                </Badge>
              </span>
            ))}
          </div>
        </section>
      )}

      <section className="section-block">
        <div className="section-top" style={{ flexWrap: 'wrap' }}>
          <h2>Freebuff Model Catalog ({shownModels.length})</h2>
          <div className="search" style={{ maxWidth: 260 }}>
            <Search size={15} />
            <input
              type="search"
              placeholder="Filter models…"
              value={modelSearch}
              onChange={e => setModelSearch(e.target.value)}
            />
          </div>
        </div>
        <div className="fb-pill-row" style={{ padding: '0 21px' }}>
          {(
            [
              ['all', 'All'],
              ['open', 'Available'],
              ['locked', 'Locked / Off-window'],
              ['multimodal', 'Multimodal'],
              ['live', 'Live Server Only'],
            ] as const
          ).map(([val, label]) => (
            <button
              key={val}
              type="button"
              className={`fb-pill ${modelFilter === val ? 'active' : ''}`}
              onClick={() => setModelFilter(val)}
            >
              {label}
            </button>
          ))}
        </div>
        <div className="table-wrap">
          <table>
            <thead>
              <tr>
                <th>Model</th>
                <th>Source / Status</th>
                <th>Access / Context</th>
                <th>Efforts</th>
                <th>Fallback</th>
              </tr>
            </thead>
            <tbody>
              {shownModels.map((m: any) => (
                <tr key={m.id}>
                  <td>
                    <div className="fb-chip-row">
                      <strong>{m.displayName || m.id}</strong>
                      {Array.isArray(m.badges) &&
                        m.badges.map((b: any, idx: number) => (
                          <span key={idx} className="inline-label" title={b.tooltip || ''}>
                            {b.label}
                          </span>
                        ))}
                    </div>
                    <small className="mono muted">
                      {m.id}
                      {m.catalogKey && m.catalogKey !== m.id ? ` · key ${m.catalogKey}` : ''}
                    </small>
                  </td>
                  <td>
                    <div className="fb-chip-row">
                      <Badge state={m.availableNow ? 'available' : 'unavailable'}>
                        {m.availableNow ? 'Available' : m.access === 'locked' ? 'Plan Locked' : 'Paused / Off-window'}
                      </Badge>
                      <span className="inline-label">{m.source === 'live' ? 'Live' : 'Compiled'}</span>
                    </div>
                    {m.availableAt && <small className="muted">Returns {m.availableAt}</small>}
                  </td>
                  <td>
                    <div className="capabilities">
                      <span>{m.premium ? 'Premium' : 'Free'}</span>
                      {typeof m.priceFreebucks === 'number' && <span>{m.priceFreebucks} FB</span>}
                      <span>{fmtCtx(m.contextWindow)}</span>
                      {m.multimodal && <span>Images</span>}
                    </div>
                  </td>
                  <td className="mono">
                    {m.efforts ? m.efforts.join(', ') : '—'}
                    {m.defaultEffort && <small className="muted">default: {m.defaultEffort}</small>}
                  </td>
                  <td className="mono">{m.fallback || '—'}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </section>
    </div>
  );
}
