import { useEffect, useState } from 'react';
import { AlertCircle, Loader2, Play, Square, Wand2 } from 'lucide-react';
import { api } from '../../api';
import { type FreebuffDataResponse } from './accounts';
import { ApplyTag, Badge, Button, Field, Select, Toggle, when } from '../../ui';
import type { Notice } from '../../panels';

export function DeviceWorkerTab({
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
