import {PoolSidebar,PoolActions,PoolSwitch} from '../../pool-navigation';
import { useCallback, useEffect, useState } from 'react';
import {
  AlertCircle,
  ArrowLeft,
  Bot,
  ChevronRight,
  Copy,
  FolderCode,
  KeyRound,
  Loader2,
  Network,
  Play,
  RefreshCw,
  Search,
  SlidersHorizontal,
  Sparkles,
  Square,
  Terminal,
  Users,
  Wand2,
} from 'lucide-react';
import { BASE, api } from '../../api';
import { useConfirm } from '../../confirm';
import { FreebuffAccounts, type FreebuffDataResponse } from './accounts';
import { FreebuffToolsTab } from './tools';
import { useWorkspaceTab } from '../../workspace';
import { ApplyTag, Badge, Button, Field, Select, Toggle, tickWhileVisible, when, type Snapshot } from '../../ui';
import type { Notice } from '../../panels';

export type FreebuffTab = 'Accounts' | 'Models & Protocol' | 'Workspace' | 'Device Worker' | 'Tools & Extras';

const TABS: { name: FreebuffTab; icon: any; blurb: string }[] = [
  {
    name: 'Accounts',
    icon: Users,
    blurb: 'Sign in with Freebuff, Web Cookies & Bearer PATs, Freebucks daily/wallet economy, streaks, and sessions.',
  },
  {
    name: 'Models & Protocol',
    icon: SlidersHorizontal,
    blurb: 'Transport mode, CLI v0.2.39 catalog & Ed25519 signing, gzip compression, cost ladder, and model directory.',
  },
  {
    name: 'Workspace',
    icon: Terminal,
    blurb: 'Experimental Desktop 0.0.199 Cloud Workspace Agent transport (/v1/agent/turns & restricted OpenAI bridge).',
  },
  {
    name: 'Device Worker',
    icon: FolderCode,
    blurb: 'Protocol v3 folder execution bridge with deterministic binding, receipt journal, and read-only or opt-in full tools.',
  },
  {
    name: 'Tools & Extras',
    icon: Sparkles,
    blurb: 'Hosted Freebuff web/docs/image tools, chat titler, quick status, ads policy, and sponsored proposals.',
  },
];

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

function WorkspaceTab({
  data,
  onData,
  notice,
}: {
  data: FreebuffDataResponse;
  onData: (next: FreebuffDataResponse) => void;
  notice: Notice;
}) {
  const ws = data.settings.workspace;
  const dw = data.settings.deviceWorker;
  const wsSig = JSON.stringify([
    !!ws.enabled,
    ws.workspaceId || '',
    ws.projectId || '',
    ws.deviceSessionId || '',
    ws.bindingId || '',
    ws.instanceId || '',
    ws.model || 'deepseek/deepseek-v4-flash',
    ws.effort || 'high',
    ws.cookieAccountId || '',
    ws.pendingPath || '',
  ]);
  const [form, setForm] = useState({
    enabled: !!ws.enabled,
    workspaceId: ws.workspaceId || '',
    projectId: ws.projectId || '',
    deviceSessionId: ws.deviceSessionId || '',
    bindingId: ws.bindingId || '',
    instanceId: ws.instanceId || '',
    model: ws.model || 'deepseek/deepseek-v4-flash',
    effort: (ws.effort || 'high') as 'low' | 'medium' | 'high',
    cookieAccountId: ws.cookieAccountId || '',
    cookie: '',
    pendingPath: ws.pendingPath || '',
  });
  const [dirty, setDirty] = useState(false);
  const [busy, setBusy] = useState('');
  const [error, setError] = useState('');
  const { confirm, dialog } = useConfirm();

  useEffect(() => {
    if (dirty) return;
    setForm(prev => ({
      ...prev,
      enabled: !!ws.enabled,
      workspaceId: ws.workspaceId || '',
      projectId: ws.projectId || '',
      deviceSessionId: ws.deviceSessionId || '',
      bindingId: ws.bindingId || '',
      instanceId: ws.instanceId || '',
      model: ws.model || 'deepseek/deepseek-v4-flash',
      effort: (ws.effort || 'high') as 'low' | 'medium' | 'high',
      cookieAccountId: ws.cookieAccountId || '',
      pendingPath: ws.pendingPath || '',
    }));
  }, [wsSig, dirty]);

  const updateForm = (patch: Partial<typeof form>) => {
    setDirty(true);
    setForm(prev => ({ ...prev, ...patch }));
  };

  const cookieAccounts = data.accounts.filter(a => a.kind === 'cookie');
  const turnsUrl = `${location.origin}${BASE}/v1/agent/turns`;

  function fillFromDeviceWorker() {
    updateForm({
      ...(dw.projectId ? { projectId: dw.projectId } : {}),
      ...(dw.bindingId ? { bindingId: dw.bindingId } : {}),
    });
    notice('Copied Project ID and Binding ID from Device Worker settings');
  }

  async function save(e: React.FormEvent) {
    e.preventDefault();
    setBusy('save');
    setError('');
    try {
      const { cookie, ...rest } = form;
      const next = (await api('/admin/freebuff/settings', {
        workspace: {
          ...rest,
          ...(cookie.trim() ? { cookie: cookie.trim() } : {}),
        },
      })) as FreebuffDataResponse;
      onData(next);
      setDirty(false);
      setForm(f => ({ ...f, cookie: '' }));
      notice('Freebuff Workspace Agent settings saved');
    } catch (err: any) {
      setError(err.message || String(err));
    } finally {
      setBusy('');
    }
  }

  async function reconcilePending() {
    setBusy('reconcile');
    setError('');
    try {
      const res = await api('/admin/freebuff/workspace/reconcile', {});
      onData(res as FreebuffDataResponse);
      notice(`Pending journal status: ${res.result?.status || 'checked'}`);
    } catch (err: any) {
      setError(err.message || String(err));
    } finally {
      setBusy('');
    }
  }

  async function clearPending() {
    if (
      !(await confirm(
        'Clear the pending run journal lock on disk? Only do this after verifying the previous run is no longer active on Freebuff.',
        { title: 'Clear pending journal', confirm: 'Clear lock' },
      ))
    ) {
      return;
    }
    setBusy('clear');
    setError('');
    try {
      const res = await api('/admin/freebuff/workspace/clear-pending', {});
      onData(res as FreebuffDataResponse);
      notice('Pending journal cleared');
    } catch (err: any) {
      setError(err.message || String(err));
    } finally {
      setBusy('');
    }
  }

  return (
    <div className="zai-box">
      {dialog}
      <div className="dialog-note info" style={{ marginBottom: 14 }}>
        <AlertCircle size={15} />
        <p>
          Experimental Desktop 0.0.199 transport: requires an active Freebuff Desktop session or the standalone Device Worker bound to your target folder. Accepts one plain-text user prompt per turn via <code>/v1/agent/turns</code> or <code>/v1/chat/completions</code> (no system prompts, history replay, custom tools, or Anthropic <code>/v1/messages</code>).
        </p>
      </div>

      {data.pending && (
        <section className="section-block form-section" style={{ marginBottom: 16 }}>
          <div className="form-actions" style={{ justifyContent: 'space-between', marginBottom: 8 }}>
            <h2 style={{ margin: 0 }}>Pending Run Journal</h2>
            <Badge state="cooldown">Unresolved Run</Badge>
          </div>
          <p className="subtle" style={{ marginBottom: 12 }}>
            Run <code className="mono">{data.pending.runId || 'unknown'}</code> is locked on disk to prevent duplicate turns. Reconcile against upstream or clear manually before retrying.
          </p>
          <div className="form-actions left">
            <Button disabled={!!busy} onClick={() => void reconcilePending()}>
              {busy === 'reconcile' ? <Loader2 size={14} className="spin" /> : <RefreshCw size={14} />} Reconcile run
            </Button>
            <Button variant="danger" disabled={!!busy} onClick={() => void clearPending()}>
              {busy === 'clear' ? <Loader2 size={14} className="spin" /> : null} Clear pending lock
            </Button>
          </div>
        </section>
      )}

      {dirty&&<div className="unsaved-edits"><span>Unsaved changes</span><Button disabled={!!busy} onClick={()=>{setForm(f=>({...f,cookie:''}));setDirty(false);}}>Discard</Button></div>}
      <form onSubmit={e => void save(e)} style={{ marginBottom: 18 }}>
        {error && (
          <div className="dialog-note error" role="alert" style={{ marginBottom: 12 }}>
            <AlertCircle size={15} />
            <p>{error}</p>
          </div>
        )}
        <section className="section-block form-section">
          <div className="section-top" style={{ padding: 0, marginBottom: 12 }}>
            <h2>Workspace Bindings</h2>
            {(dw.projectId || dw.bindingId) && (
              <Button disabled={!!busy} onClick={fillFromDeviceWorker}>
                <Wand2 size={14} /> Fill IDs from Device Worker
              </Button>
            )}
          </div>
          <Toggle
            checked={form.enabled}
            onChange={enabled => updateForm({ enabled })}
            label="Enable experimental Workspace Agent backend"
            detail="Routes /v1/agent/turns and single-prompt chat turns through /api/workspace/cloud/sends."
          />
          <div className="form-grid" style={{ marginTop: 12 }}>
            <Field label="Workspace ID (UUID)">
              <input
                value={form.workspaceId}
                onChange={e => updateForm({ workspaceId: e.target.value })}
                placeholder="00000000-0000-4000-8000-000000000001"
              />
            </Field>
            <Field label="Project ID">
              <input
                value={form.projectId}
                onChange={e => updateForm({ projectId: e.target.value })}
                placeholder="desktop-project-id"
              />
            </Field>
            <Field label="Device Session ID (UUID)">
              <input
                value={form.deviceSessionId}
                onChange={e => updateForm({ deviceSessionId: e.target.value })}
                placeholder="00000000-0000-4000-8000-000000000002"
              />
            </Field>
            <Field label="Binding ID (UUID)">
              <input
                value={form.bindingId}
                onChange={e => updateForm({ bindingId: e.target.value })}
                placeholder="00000000-0000-4000-8000-000000000003"
              />
            </Field>
            <Field label="Instance ID (UUID)">
              <input
                value={form.instanceId}
                onChange={e => updateForm({ instanceId: e.target.value })}
                placeholder="00000000-0000-4000-8000-000000000004"
              />
            </Field>
            <Field label="Model ID">
              <input
                value={form.model}
                onChange={e => updateForm({ model: e.target.value })}
                placeholder="deepseek/deepseek-v4-flash"
              />
            </Field>
            <Field label="Reasoning Effort">
              <Select
                value={form.effort}
                onChange={v => updateForm({ effort: v as 'low' | 'medium' | 'high' })}
              >
                <option value="low">low</option>
                <option value="medium">medium</option>
                <option value="high">high</option>
              </Select>
            </Field>
            <Field label="Web Cookie Account">
              <Select
                value={form.cookieAccountId}
                onChange={v => updateForm({ cookieAccountId: v })}
              >
                <option value="">Use custom cookie below</option>
                {cookieAccounts.map(a => (
                  <option key={a.id} value={a.id}>
                    {a.name} ({a.email || a.tokenHint})
                  </option>
                ))}
              </Select>
            </Field>
          </div>
          {!form.cookieAccountId && (
            <Field
              label="Dedicated Session Cookie"
              hint={
                ws.hasCookie
                  ? `Saved (${ws.cookieHint}). Enter a new cookie to replace it.`
                  : 'Paste __Secure-next-auth.session-token=...'
              }
            >
              <input
                type="password"
                autoComplete="off"
                value={form.cookie}
                onChange={e => updateForm({ cookie: e.target.value })}
                placeholder={ws.hasCookie ? 'Saved in vault' : '__Secure-next-auth.session-token=...'}
              />
            </Field>
          )}
          <div className="form-actions left" style={{ marginTop: 12 }}>
            <Button variant="primary" type="submit" disabled={!!busy}>
              {busy === 'save' ? 'Saving…' : 'Save Workspace settings'}
            </Button>
            <ApplyTag when="save" />
          </div>
        </section>
      </form>

      <section className="section-block form-section">
        <h2>Workspace Agent Endpoint</h2>
        <p className="subtle">
          Authenticated with any Polygate client API key. Send a JSON body with your configured <code>workspace_id</code> and single plain-text <code>prompt</code>:
        </p>
        <button
          type="button"
          className="copy-value"
          style={{ marginBottom: 10 }}
          onClick={() => {
            void navigator.clipboard.writeText(turnsUrl).then(
              () => notice('Copied endpoint URL'),
              () => notice('Clipboard unavailable', 'error'),
            );
          }}
        >
          <code>POST {turnsUrl}</code>
          <Copy size={15} />
        </button>
        <pre className="code-block" style={{ margin: 0 }}>
          {JSON.stringify(
            {
              workspace_id: form.workspaceId || '00000000-0000-4000-8000-000000000001',
              prompt: 'Summarize the repository layout',
              stream: true,
            },
            null,
            2,
          )}
        </pre>
      </section>
    </div>
  );
}

function DeviceWorkerTab({
  data,
  onData,
  notice,
}: {
  data: FreebuffDataResponse;
  onData: (next: FreebuffDataResponse) => void;
  notice: Notice;
}) {
  const dw = data.settings.deviceWorker;
  const st = data.deviceWorker;
  const dwSig = JSON.stringify([
    !!dw.enabled,
    dw.cwd || '',
    dw.deviceId || '',
    dw.bindingId || '',
    dw.projectId || '',
    dw.projectName || 'Freebuff',
    dw.bearerAccountId || '',
    dw.apiBase || 'https://www.codebuff.com',
    dw.safetyMode || 'read_only',
  ]);
  const [form, setForm] = useState({
    enabled: !!dw.enabled,
    cwd: dw.cwd || '',
    deviceId: dw.deviceId || '',
    bindingId: dw.bindingId || '',
    projectId: dw.projectId || '',
    projectName: dw.projectName || 'Freebuff',
    bearerAccountId: dw.bearerAccountId || '',
    bearerToken: '',
    apiBase: dw.apiBase || 'https://www.codebuff.com',
    safetyMode: (dw.safetyMode === 'full_tools' ? 'full_tools' : 'read_only') as 'read_only' | 'full_tools',
  });
  const [dirty, setDirty] = useState(false);
  const [busy, setBusy] = useState('');
  const [error, setError] = useState('');

  useEffect(() => {
    if (dirty) return;
    setForm(prev => ({
      ...prev,
      enabled: !!dw.enabled,
      cwd: dw.cwd || '',
      deviceId: dw.deviceId || '',
      bindingId: dw.bindingId || '',
      projectId: dw.projectId || '',
      projectName: dw.projectName || 'Freebuff',
      bearerAccountId: dw.bearerAccountId || '',
      apiBase: dw.apiBase || 'https://www.codebuff.com',
      safetyMode: dw.safetyMode === 'full_tools' ? 'full_tools' : 'read_only',
    }));
  }, [dwSig, dirty]);

  const updateForm = (patch: Partial<typeof form>) => {
    setDirty(true);
    setForm(prev => ({ ...prev, ...patch }));
  };

  const patAccounts = data.accounts.filter(a => a.kind === 'bearer');

  async function deriveIds() {
    if (!form.cwd.trim()) {
      setError('Enter Sandbox Folder (cwd) first before deriving IDs');
      return;
    }
    setBusy('derive');
    setError('');
    try {
      const res = await api('/admin/freebuff/device-worker/derive', {
        cwd: form.cwd.trim(),
        apiBase: form.apiBase.trim(),
        bearerAccountId: form.bearerAccountId || undefined,
      });
      if (res?.derived) {
        updateForm({
          cwd: res.derived.cwd,
          deviceId: res.derived.deviceId,
          bindingId: res.derived.bindingId,
        });
        notice('Derived deterministic Device ID & Binding ID from folder identity');
      }
    } catch (err: any) {
      setError(err.message || String(err));
    } finally {
      setBusy('');
    }
  }

  async function save(e: React.FormEvent) {
    e.preventDefault();
    setBusy('save');
    setError('');
    try {
      const { bearerToken, ...rest } = form;
      const next = (await api('/admin/freebuff/settings', {
        deviceWorker: {
          ...rest,
          ...(bearerToken.trim() ? { bearerToken: bearerToken.trim() } : {}),
        },
      })) as FreebuffDataResponse;
      onData(next);
      setDirty(false);
      setForm(f => ({ ...f, bearerToken: '' }));
      notice('Freebuff Device Worker settings saved');
    } catch (err: any) {
      setError(err.message || String(err));
    } finally {
      setBusy('');
    }
  }

  async function toggleWorker(start: boolean) {
    setBusy(start ? 'start' : 'stop');
    setError('');
    try {
      const next = (await api(
        start ? '/admin/freebuff/device-worker/start' : '/admin/freebuff/device-worker/stop',
        {},
      )) as FreebuffDataResponse;
      onData(next);
      notice(start ? 'Device Worker started' : 'Device Worker stopped');
    } catch (err: any) {
      setError(err.message || String(err));
    } finally {
      setBusy('');
    }
  }

  const tools =
    form.safetyMode === 'full_tools'
      ? ['read_file', 'read_image', 'list_directory', 'glob', 'code_search', 'write_file', 'str_replace', 'apply_patch', 'run_terminal_command']
      : ['read_file', 'read_image', 'list_directory', 'glob', 'code_search'];

  const workerState = st.state || (st.running ? 'connected' : 'stopped');

  return (
    <div className="zai-box">
      <section className="section-block form-section" style={{ marginBottom: 16 }}>
        <div className="section-top" style={{ padding: 0, marginBottom: 10 }}>
          <h2>Worker Runtime</h2>
          <div className="fb-chip-row">
            <Badge state="neutral">Protocol v{st.protocolVersion || 3}</Badge>
            <Badge state={(st.safetyMode || 'read_only') === 'full_tools' ? 'cooldown' : 'available'}>
              {(st.safetyMode || 'read_only') === 'full_tools' ? 'Full Tools' : 'Read-Only'}
            </Badge>
            <Badge
              state={
                workerState === 'connected'
                  ? 'available'
                  : workerState === 'reconnecting' || workerState === 'connecting'
                    ? 'cooldown'
                    : 'neutral'
              }
            >
              {workerState}
            </Badge>
          </div>
        </div>
        <div className="fb-chip-row" style={{ marginBottom: 12 }}>
          {tools.map(t => (
            <span key={t} className="chip">
              {t}
            </span>
          ))}
        </div>
        <div className="pool-kpi-grid" style={{ marginBottom: 12 }}>
          <div className="pool-kpi">
            <span className="pool-kpi-label">Session</span>
            <strong className="pool-kpi-value compact mono">{st.sessionIdMasked || '—'}</strong>
          </div>
          <div className="pool-kpi">
            <span className="pool-kpi-label">Binding ID</span>
            <strong className="pool-kpi-value compact mono">{st.bindingIdMasked || '—'}</strong>
          </div>
          <div className="pool-kpi">
            <span className="pool-kpi-label">Operations</span>
            <strong className="pool-kpi-value">{st.operationsHandled}</strong>
          </div>
          <div className="pool-kpi">
            <span className="pool-kpi-label">Journal / PIDs</span>
            <strong className="pool-kpi-value compact mono">
              {st.journalCount ?? 0} / {st.activeBackgroundPids ?? 0}
            </strong>
          </div>
          <div className="pool-kpi">
            <span className="pool-kpi-label">Sandbox Folder</span>
            <strong className="pool-kpi-value compact mono">{st.cwd || dw.cwd || 'Not set'}</strong>
          </div>
        </div>
        {st.lastError && (
          <div className="dialog-note error" role="alert" style={{ marginBottom: 12 }}>
            <AlertCircle size={15} />
            <p>{st.lastError}</p>
          </div>
        )}
        <div className="form-actions left">
          <Button variant="primary" disabled={!!busy || st.running} onClick={() => void toggleWorker(true)}>
            {busy === 'start' ? <Loader2 size={14} className="spin" /> : <Play size={14} />} Start worker
          </Button>
          <Button disabled={!!busy || !st.running} onClick={() => void toggleWorker(false)}>
            {busy === 'stop' ? <Loader2 size={14} className="spin" /> : <Square size={14} />} Stop worker
          </Button>
        </div>
      </section>

      {dirty&&<div className="unsaved-edits"><span>Unsaved changes</span><Button disabled={!!busy} onClick={()=>{setForm(f=>({...f,bearerToken:''}));setDirty(false);}}>Discard</Button></div>}
      <form onSubmit={e => void save(e)}>
        {error && (
          <div className="dialog-note error" role="alert" style={{ marginBottom: 12 }}>
            <AlertCircle size={15} />
            <p>{error}</p>
          </div>
        )}
        <section className="section-block form-section">
          <div className="section-top" style={{ padding: 0, marginBottom: 12 }}>
            <h2>Device Worker v3 Configuration</h2>
            <Button disabled={!!busy || !form.cwd.trim()} onClick={() => void deriveIds()}>
              {busy === 'derive' ? <Loader2 size={14} className="spin" /> : <Wand2 size={14} />} Auto-Derive Binding IDs
            </Button>
          </div>
          <Toggle
            checked={form.enabled}
            onChange={enabled => updateForm({ enabled })}
            label="Enable standalone Device Worker"
            detail="Auto-starts when Workspace Agent is enabled (local manager access required)."
          />
          {form.safetyMode === 'full_tools' && (
            <div className="dialog-note info" style={{ marginTop: 10, marginBottom: 10 }}>
              <AlertCircle size={15} />
              <p>
                <strong>Full Local Tools mode enabled:</strong> Freebuff cloud turns can write/patch files inside <code>cwd</code> and run terminal commands (with destructive root-delete protection and crash-safe receipt journaling). Switch back to Read-Only if you only want code inspection.
              </p>
            </div>
          )}
          <div className="form-grid" style={{ marginTop: 12 }}>
            <Field label="Safety Mode" hint="Read-Only allows file/search inspection only. Full Tools enables edits & commands.">
              <Select
                value={form.safetyMode}
                onChange={v => updateForm({ safetyMode: v as 'read_only' | 'full_tools' })}
              >
                <option value="read_only">Read-Only Sandbox (Recommended)</option>
                <option value="full_tools">Full Local Tools (Write &amp; Terminal — Opt-In)</option>
              </Select>
            </Field>
            <Field label="Bearer PAT Account">
              <Select
                value={form.bearerAccountId}
                onChange={v => updateForm({ bearerAccountId: v })}
              >
                <option value="">Use custom token below</option>
                {patAccounts.map(a => (
                  <option key={a.id} value={a.id}>
                    {a.name} ({a.tokenHint})
                  </option>
                ))}
              </Select>
            </Field>
            <Field label="Sandboxed Folder (cwd)" hint="Absolute path to one directory the worker may access.">
              <input
                value={form.cwd}
                onChange={e => updateForm({ cwd: e.target.value })}
                placeholder="C:\path\to\project"
              />
            </Field>
            <Field label="Device ID (UUID)" hint="Matches this PolyGate install identity.">
              <input
                value={form.deviceId}
                onChange={e => updateForm({ deviceId: e.target.value })}
                placeholder="00000000-0000-4000-8000-000000000001"
              />
            </Field>
            <Field label="Binding ID (UUID)" hint="Derived deterministically from host, account, device & folder inode.">
              <input
                value={form.bindingId}
                onChange={e => updateForm({ bindingId: e.target.value })}
                placeholder="00000000-0000-4000-8000-000000000002"
              />
            </Field>
            <Field label="Project ID">
              <input
                value={form.projectId}
                onChange={e => updateForm({ projectId: e.target.value })}
                placeholder="my-project-id"
              />
            </Field>
            <Field label="Project Name">
              <input
                value={form.projectName}
                onChange={e => updateForm({ projectName: e.target.value })}
              />
            </Field>
            <Field label="API Base URL">
              <input
                value={form.apiBase}
                onChange={e => updateForm({ apiBase: e.target.value })}
              />
            </Field>
          </div>
          {!form.bearerAccountId && (
            <Field
              label="Dedicated Bearer PAT"
              hint={
                dw.hasBearerToken
                  ? `Saved (${dw.bearerHint}). Enter a new token to replace it.`
                  : 'Required if no PAT account is selected above.'
              }
            >
              <input
                type="password"
                autoComplete="off"
                value={form.bearerToken}
                onChange={e => updateForm({ bearerToken: e.target.value })}
                placeholder={dw.hasBearerToken ? 'Saved in vault' : 'cb_...'}
              />
            </Field>
          )}
          <div className="form-actions left" style={{ marginTop: 12 }}>
            <Button variant="primary" type="submit" disabled={!!busy}>
              {busy === 'save' ? 'Saving…' : 'Save Device Worker settings'}
            </Button>
            <ApplyTag when="save" />
          </div>
        </section>
      </form>
    </div>
  );
}

function ModelsProtocolTab({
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

export function FreebuffArea({
  data,
  notice,
  onBack,
  goRouting,
  onDiscover,
  onRefresh,
  onEnable,
  enablePending = false,
  initialTab = 'Accounts',
}: {
  data: Snapshot;
  notice: Notice;
  onBack: () => void;
  goRouting?: () => void;
  onDiscover: () => void;
  onRefresh?: () => void;
  onEnable?: () => void;
  enablePending?: boolean;
  initialTab?: FreebuffTab;
}) {
  const [tab, setTab] = useWorkspaceTab('freebuff-tab', initialTab, TABS);
  const [fbData, setFbData] = useState<FreebuffDataResponse | null>(null);
  const [err, setErr] = useState('');
  const provider = data.settings.providers.find(p => p.kind === 'freebuff');
  const enabled = !!provider?.enabled;
  const active = TABS.find(t => t.name === tab) || TABS[0];

  const load = useCallback(async () => {
    try {
      const next = (await api('/admin/freebuff')) as FreebuffDataResponse;
      setFbData(next);
      setErr('');
    } catch (e: any) {
      setErr(e.message || String(e));
    }
  }, []);

  const fastPoll =
    !!fbData?.deviceWorker.running ||
    (fbData?.pool.cooling ?? 0) > 0 ||
    fbData?.login?.state === 'starting' ||
    fbData?.login?.state === 'awaiting_user';
  useEffect(() => tickWhileVisible(load, fastPoll ? 3000 : 10000), [load, fastPoll]);

  return (
    <div className="app-shell zai-shell">
      <PoolSidebar>
        <PoolSwitch>
          <div className="brand-mark">
            <FolderCode size={30} />
          </div>
          <span>
            Freebuff<small>Accounts &amp; Workspace</small>
          </span>
        </PoolSwitch>
        <button
          type="button"
          className="nav-agent nav-back"
          onClick={onBack}
          title="Leave the Freebuff workspace"
          aria-label="Back to Polygate"
        >
          <ArrowLeft size={18} />
          <span>
            Polygate<small>Back to the gateway</small>
          </span>
        </button>
        <nav aria-label="Freebuff">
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
          {goRouting && (
            <button
              type="button"
              className="nav-item"
              title="Open Routing & exits"
              aria-label="Routing"
              onClick={goRouting}
            >
              <Network size={18} />
              <span>Routing</span>
            </button>
          )}
          <PoolActions/><div className="local-status">
            <span className={`status-dot ${enabled ? 'online' : ''}`} />
            <span>
              {enabled ? 'Provider enabled' : 'Provider off'}
              <small>{provider?.name || 'Freebuff'}</small>
            </span>
          </div>
        </div>
      </PoolSidebar>

      <main>
        <header className="page-header">
          <div>
            <div className="breadcrumb">
              Polygate <ChevronRight size={13} /> Freebuff
            </div>
            <h1>{tab}</h1>
            <p>{active.blurb}</p>
          </div>
        </header>
        <div className="page-content">
          {!enabled && (
            <div className="dialog-note info" style={{ marginBottom: 14 }}>
              <Bot size={16} />
              <p style={{ flex: 1 }}>
                The Freebuff provider is turned off. Enable it to expose Freebuff models, tools, and{' '}
                <code>/v1/agent/turns</code> through your gateway.
              </p>
              {onEnable && (
                <Button variant="primary" disabled={enablePending} onClick={onEnable}>
                  {enablePending ? 'Enabling…' : 'Enable Freebuff'}
                </Button>
              )}
            </div>
          )}
          {!fbData && err && (
            <div className="dialog-note error" role="alert" style={{ marginBottom: 14 }}>
              <AlertCircle size={15} />
              <p style={{ flex: 1 }}>{err}</p>
              <Button onClick={() => void load()}>Try again</Button>
            </div>
          )}
          {!fbData && !err ? (
            <div className="loading">
              <Loader2 className="spin" /> Loading Freebuff…
            </div>
          ) : fbData ? (
            <>
              {tab === 'Accounts' && (
                <FreebuffAccounts
                  data={fbData}
                  onData={setFbData}
                  onChanged={onRefresh}
                  onImported={onRefresh || onDiscover}
                  notice={notice}
                />
              )}
              {tab === 'Models & Protocol' && (
                <ModelsProtocolTab
                  data={fbData}
                  onData={setFbData}
                  onDiscover={onDiscover}
                  notice={notice}
                />
              )}
              {tab === 'Workspace' && (
                <WorkspaceTab data={fbData} onData={setFbData} notice={notice} />
              )}
              {tab === 'Device Worker' && (
                <DeviceWorkerTab data={fbData} onData={setFbData} notice={notice} />
              )}
              {tab === 'Tools & Extras' && (
                <FreebuffToolsTab data={fbData} onData={setFbData} notice={notice} />
              )}
            </>
          ) : null}
        </div>
      </main>
    </div>
  );
}
