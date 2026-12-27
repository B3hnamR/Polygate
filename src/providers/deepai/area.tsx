import {PoolSidebar,PoolActions,PoolSwitch} from '../../pool-navigation';
import {useWorkspaceTab} from '../../workspace';
import { useCallback, useEffect, useState } from 'react';
import { ArrowLeft, Bot, ChevronRight, Cpu, Loader2, SlidersHorizontal, Users } from 'lucide-react';
import { api } from '../../api';
import { DeepaiAccounts } from './accounts';
import { ApplyTag, Button, Field, Select, Toggle, type Snapshot } from '../../ui';
import type { Notice } from '../../panels';
import type { DeepaiProofMode } from '../../../shared/contracts/types';

export type DeepaiTab = 'Accounts' | 'Inference';

const TABS: { name: DeepaiTab; icon: any; blurb: string }[] = [
  { name: 'Accounts', icon: Users, blurb: 'Pooled DeepAI Code accounts, PKCE sign-in, Theos quotas, and machine IDs.' },
  { name: 'Inference', icon: SlidersHorizontal, blurb: 'Theos lane, check-in budget, context compaction, body-shape preset, proof mode, and extensions.' },
];

type DeepaiRuntimeSettings = {
  origin: string;
  lane: string;
  detectedLane: string;
  effectiveLane: string;
  checkInBudgetMs: number;
  maxRetries: number;
  maxInFlightPerAccount: number;
  contextBodyBytes: number;
  bodyCapMode: 'warn' | 'reject';
  presetDesktopShape: boolean;
  proofMode: DeepaiProofMode;
  proofHelper: string;
  requestTimeoutMs: number;
};

function DeepaiInferenceSettings({ notice }: { notice: Notice }) {
  const [form, setForm] = useState<DeepaiRuntimeSettings>({
    origin: 'https://api.deepai.org',
    lane: '',
    detectedLane: '',
    effectiveLane: '9',
    checkInBudgetMs: 10000,
    maxRetries: 2,
    maxInFlightPerAccount: 0,
    contextBodyBytes: 196608,
    bodyCapMode: 'warn',
    presetDesktopShape: false,
    proofMode: 'off',
    proofHelper: '',
    requestTimeoutMs: 120000,
  });
  const [drafts, setDrafts] = useState<Record<string, string>>({});
  const [savedProofHelper, setSavedProofHelper] = useState('');
  const [loaded, setLoaded] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [saved, setSaved] = useState(false);

  const numVal = (k: keyof DeepaiRuntimeSettings) => drafts[k] ?? String(form[k] ?? '');
  const setNumDraft = (k: keyof DeepaiRuntimeSettings, raw: string) => {
    setDrafts(d => ({ ...d, [k]: raw }));
    if (raw !== '' && Number.isFinite(Number(raw))) {
      setForm(f => ({ ...f, [k]: Number(raw) }));
    }
    setSaved(false);
  };

  const load = useCallback(async () => {
    setError('');
    try {
      const d = await api('/admin/deepai');
      if (d?.settings) {
        setForm(prev => ({ ...prev, ...d.settings }));
        setSavedProofHelper(String(d.settings.proofHelper || '').trim());
        setDrafts({});
      }
      setLoaded(true);
    } catch (e: any) {
      setError(e.message || String(e));
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load]);

  async function save(e: React.FormEvent) {
    e.preventDefault();
    const n = (k: keyof DeepaiRuntimeSettings) => {
      const raw = drafts[k];
      return raw !== undefined && raw.trim() !== '' ? Number(raw) : Number(form[k]);
    };
    const nextProofHelper = form.proofHelper.trim();
    const body: Record<string, unknown> = {
      origin: form.origin.trim(),
      lane: form.lane.trim(),
      checkInBudgetMs: n('checkInBudgetMs'),
      maxRetries: n('maxRetries'),
      maxInFlightPerAccount: n('maxInFlightPerAccount'),
      contextBodyBytes: n('contextBodyBytes'),
      bodyCapMode: form.bodyCapMode,
      presetDesktopShape: !!form.presetDesktopShape,
      proofMode: form.proofMode,
      requestTimeoutMs: n('requestTimeoutMs'),
    };
    if (form.proofMode === 'helper' || nextProofHelper !== savedProofHelper) {
      body.proofHelper = nextProofHelper;
    }
    setBusy(true);
    setError('');
    setSaved(false);
    try {
      const res = await api('/admin/deepai/settings', body);
      if (res?.settings) {
        setForm(prev => ({ ...prev, ...res.settings }));
        setSavedProofHelper(String(res.settings.proofHelper ?? nextProofHelper).trim());
        setDrafts({});
      }
      setSaved(true);
      notice('DeepAI settings saved');
    } catch (e: any) {
      setError(e.message || String(e));
    } finally {
      setBusy(false);
    }
  }

  async function detectLane() {
    setBusy(true);
    setError('');
    try {
      const res = await api('/admin/deepai/detect-lane', {});
      if (res?.settings) {
        setForm(prev => ({
          ...prev,
          detectedLane: res.settings.detectedLane ?? prev.detectedLane,
          effectiveLane: res.settings.effectiveLane ?? prev.effectiveLane,
        }));
      }
      notice(`Active DeepAI lane detected: ${res?.lane || form.effectiveLane}`);
    } catch (e: any) {
      setError(e.message || String(e));
    } finally {
      setBusy(false);
    }
  }

  return (
    <>
      <form onSubmit={e => void save(e)}>
        {error && (
          <p className="dialog-note error" role="alert">
            {error}
          </p>
        )}
        {!loaded && !error && (
          <div className="loading">
            <Loader2 className="spin" /> Loading DeepAI settings…
          </div>
        )}
        {!loaded && error && <Button onClick={() => void load()}>Reload settings</Button>}
        <fieldset className="plain-fieldset" disabled={!loaded || busy}>
          <section className="section-block form-section">
            <h2>Upstream &amp; Lane</h2>
            <div className="form-grid">
              <Field label="DeepAI Origin URL" hint="Default: https://api.deepai.org (or https://api2.deepai.org). Browser OAuth pins production to api.deepai.org.">
                <input
                  value={form.origin}
                  onChange={e => {
                    setForm({ ...form, origin: e.target.value });
                    setSaved(false);
                  }}
                />
              </Field>
              <Field
                label="Lane override"
                hint={`Effective lane: ${form.effectiveLane}. Leave blank for auto/default (9).`}
              >
                <div className="inline-form">
                  <input
                    value={form.lane}
                    placeholder={form.detectedLane || '9'}
                    onChange={e => {
                      setForm({ ...form, lane: e.target.value });
                      setSaved(false);
                    }}
                  />
                  <Button type="button" disabled={busy} onClick={() => void detectLane()}>
                    Detect lane
                  </Button>
                </div>
              </Field>
            </div>
          </section>

          <section className="section-block form-section">
            <h2>Pool, Check-in &amp; Context Compaction</h2>
            <div className="form-grid">
              <Field label="Pre-inference check-in budget (ms)" hint="Default: 10000. Bounds synchronous /theos nonce echo before chat.">
                <input
                  type="number"
                  required
                  min={500}
                  max={60000}
                  value={numVal('checkInBudgetMs')}
                  onChange={e => setNumDraft('checkInBudgetMs', e.target.value)}
                />
              </Field>
              <Field label="Max account failover retries" hint="Default: 2. Maximum account switches per request.">
                <input
                  type="number"
                  required
                  min={0}
                  max={10}
                  value={numVal('maxRetries')}
                  onChange={e => setNumDraft('maxRetries', e.target.value)}
                />
              </Field>
              <Field label="Max concurrent requests per account" hint="0 = unlimited.">
                <input
                  type="number"
                  required
                  min={0}
                  max={64}
                  value={numVal('maxInFlightPerAccount')}
                  onChange={e => setNumDraft('maxInFlightPerAccount', e.target.value)}
                />
              </Field>
              <Field label="Compaction body limit (bytes)" hint="Default: 196608 (192 KiB). Keeps system + first turn + newest turns under DeepAI's silent truncation cliff.">
                <input
                  type="number"
                  required
                  min={16384}
                  max={2097152}
                  value={numVal('contextBodyBytes')}
                  onChange={e => setNumDraft('contextBodyBytes', e.target.value)}
                />
              </Field>
              <Field label="Request timeout (ms)" hint="Upper limit per DeepAI request (1000–600000 ms).">
                <input
                  type="number"
                  required
                  min={1000}
                  max={600000}
                  value={numVal('requestTimeoutMs')}
                  onChange={e => setNumDraft('requestTimeoutMs', e.target.value)}
                />
              </Field>
              <Field label="When still over body limit after compaction">
                <Select
                  value={form.bodyCapMode}
                  onChange={v => {
                    setForm({ ...form, bodyCapMode: v as 'warn' | 'reject' });
                    setSaved(false);
                  }}
                >
                  <option value="warn">Warn and forward (default)</option>
                  <option value="reject">Reject with HTTP 400</option>
                </Select>
              </Field>
            </div>
            <Toggle
              checked={!!form.presetDesktopShape}
              onChange={presetDesktopShape => {
                setForm({ ...form, presetDesktopShape });
                setSaved(false);
              }}
              label="Preset desktop shape for remembered callers"
              detail="When a client key recently triggered a 400 shape refusal, automatically prepend a default system prompt on future user-only requests."
            />
          </section>

          <section className="section-block form-section">
            <h2>Attestation (<code>X-DeepAI-Code-Proof</code>)</h2>
            <div className="form-grid">
              <Field label="Proof mode" hint="Off omits the header. Random sends 32 random hex chars. Helper runs a local --attest binary.">
                <Select
                  value={form.proofMode}
                  onChange={v => {
                    setForm({ ...form, proofMode: v as DeepaiProofMode });
                    setSaved(false);
                  }}
                >
                  <option value="off">Off (default)</option>
                  <option value="random">Random (32 hex)</option>
                  <option value="helper">Local --attest helper</option>
                </Select>
              </Field>
              <Field label="Helper executable path" hint="Absolute path to t3-resource-monitor when Proof mode is Helper (local manager only).">
                <input
                  value={form.proofHelper}
                  disabled={form.proofMode !== 'helper'}
                  placeholder="C:\\path\\to\\t3-resource-monitor.exe"
                  onChange={e => {
                    setForm({ ...form, proofHelper: e.target.value });
                    setSaved(false);
                  }}
                />
              </Field>
            </div>
          </section>

          <div className="form-actions left">
            <Button variant="primary" type="submit">
              {busy ? 'Saving…' : 'Save DeepAI settings'}
            </Button>
            <ApplyTag when="save" />
            {saved && <span className="green" role="status">Settings saved.</span>}
          </div>
        </fieldset>
      </form>

      <section className="section-block form-section" style={{ marginTop: 18 }}>
        <h2>DeepAI extension endpoints</h2>
        <p className="subtle">Authenticated with any Polygate client API key (same as <code>/v1/chat/completions</code>, <code>/v1/responses</code>, <code>/v1/messages</code>).</p>
        <ul className="mono text-xs deepai-endpoints">
          <li>POST /v1/audio/transcriptions — Speech-to-text (multipart file, max 8 MB)</li>
          <li>POST /v1/deepai/web_search — Web search tool proxy</li>
          <li>POST /v1/deepai/find_service — Service recommendation proxy</li>
          <li>GET /v1/deepai/theos — Cached Theos quota snapshot (?force=1 to refresh)</li>
          <li>GET /v1/deepai/usage — Account usage summary (?account=id)</li>
        </ul>
      </section>
    </>
  );
}

export function DeepaiArea({
  data,
  notice,
  onBack,
  onDiscover,
  onRefresh,
  onEnable,
  enablePending = false,
  initialTab = 'Accounts',
}: {
  data: Snapshot;
  notice: Notice;
  onBack: () => void;
  onDiscover: () => void;
  onRefresh?: () => void;
  onEnable?: () => void;
  enablePending?: boolean;
  initialTab?: DeepaiTab;
}) {
  const [tab, setTab] = useWorkspaceTab('deepai-tab',initialTab,TABS);
  const provider = data.settings.providers.find(p => p.kind === 'deepai');
  const enabled = !!provider?.enabled;
  const active = TABS.find(t => t.name === tab) || TABS[0];

  return (
    <div className="app-shell zai-shell">
      <PoolSidebar>
        <PoolSwitch>
          <div className="brand-mark">
            <Cpu size={30} />
          </div>
          <span>
            DeepAI<small>DeepAI Code pool</small>
          </span>
        </PoolSwitch>
        <button
          type="button"
          className="nav-agent nav-back"
          onClick={onBack}
          title="Leave the DeepAI workspace"
          aria-label="Back to Polygate"
        >
          <ArrowLeft size={18} />
          <span>
            Polygate<small>Back to the gateway</small>
          </span>
        </button>
        <nav aria-label="DeepAI">
          {TABS.map(t => (
            <button
              key={t.name}
              type="button"
              className={`nav-item ${tab === t.name ? 'active' : ''}`}
              aria-current={tab === t.name ? 'page' : undefined}
              aria-label={t.name}
              title={t.name}
              onClick={() => setTab(t.name)}
            >
              <t.icon size={18} />
              <span>{t.name}</span>
            </button>
          ))}
        </nav>
        <div className="sidebar-bottom">
          <PoolActions/><div className="local-status">
            <span className={`status-dot ${enabled ? 'online' : ''}`} />
            <span>
              {enabled ? 'Provider enabled' : 'Provider off'}
              <small>{provider?.name || 'DeepAI Code'}</small>
            </span>
          </div>
        </div>
      </PoolSidebar>

      <main>
        <header className="page-header">
          <div>
            <div className="breadcrumb">
              Polygate <ChevronRight size={13} /> DeepAI
            </div>
            <h1>{tab}</h1>
            <p>{active.blurb}</p>
          </div>
        </header>
        <div className="page-content">
          {!enabled && (
            <div className="dialog-note info" style={{ marginBottom: 14 }}>
              <Bot size={16} />
              <p style={{ flex: 1 }}>The DeepAI Code provider is turned off. Enable it to route DeepAI models through your gateway.</p>
              {onEnable && (
                <Button variant="primary" disabled={enablePending} onClick={onEnable}>
                  {enablePending ? 'Enabling…' : 'Enable DeepAI Code'}
                </Button>
              )}
            </div>
          )}
          {tab === 'Accounts' && <DeepaiAccounts enabled={enabled} notice={notice} onChanged={onRefresh} onImported={()=>{onRefresh?.();if(enabled)onDiscover?.();}} />}
          {tab === 'Inference' && <DeepaiInferenceSettings notice={notice} />}
        </div>
      </main>
    </div>
  );
}
