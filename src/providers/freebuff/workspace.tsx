import { useEffect, useState } from 'react';
import { AlertCircle, Copy, Loader2, RefreshCw, Wand2 } from 'lucide-react';
import { BASE, api } from '../../api';
import { useConfirm } from '../../confirm';
import { type FreebuffDataResponse } from './accounts';
import { ApplyTag, Badge, Button, Field, Select, Toggle, when } from '../../ui';
import type { Notice } from '../../panels';

export function WorkspaceTab({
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
