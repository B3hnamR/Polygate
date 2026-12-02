import { useEffect, useState } from 'react';
import { AlertCircle, CheckCircle2, Cloud, Globe, Loader2, Mail, Plus, RefreshCw, ShieldAlert, Trash2, Wrench } from 'lucide-react';
import { api } from './api';
import { Badge, Button, Field, Select, Toggle, usePoll } from './ui';
import type { Notice } from './panels';

type MailDomain = { domain: string; enabled: boolean; routingStatus?: string; zoneId?: string; lastCheckedAt?: number };
type MailSnapshot = {
  cfAuthMode: 'token' | 'global';
  cfApiToken: string;
  cfApiTokenSet: boolean;
  cfEmail: string;
  cfGlobalKey: string;
  cfGlobalKeySet: boolean;
  cfAccountId: string;
  workerName: string;
  workerUrl: string;
  inboxUrl: string;
  inboxSecret: string;
  inboxSecretSet: boolean;
  domains: MailDomain[];
  rotateDomains: boolean;
  activeDomain: string;
  blockedDomains: string[];
  usableDomains: string[];
  ready: boolean;
};

type RoutingConflict = {
  domain: string;
  zone: string;
  worker: string;
  confirmationFingerprint: string;
  existingRule: { enabled: boolean; actions: { type: string; value: string[] }[]; matchers: any[] };
  expectedRule: { enabled: boolean; actions: { type: string; value: string[] }[]; matchers: any[] };
  error: string;
};

export function ZaiMailPage({ notice }: { notice: Notice }) {
  const { data, reload, error } = usePoll<MailSnapshot>('/admin/zai/mail', 5000);
  const [form, setForm] = useState({
    cfAuthMode: 'token' as 'token' | 'global',
    cfApiToken: '',
    cfEmail: '',
    cfGlobalKey: '',
    cfAccountId: '',
    workerName: 'zai-mail',
    inboxUrl: '',
    inboxSecret: '',
    rotateDomains: true,
    activeDomain: '',
  });
  const [dirty, setDirty] = useState(false);
  const [newDomain, setNewDomain] = useState('');
  const [busy, setBusy] = useState('');
  const [conflict, setConflict] = useState<RoutingConflict | null>(null);
  const [probe, setProbe] = useState<{ ok: boolean; status?: number; count?: number; error?: string } | null>(null);

  useEffect(() => {
    if (data && !dirty) {
      setForm({
        cfAuthMode: data.cfAuthMode || 'token',
        cfApiToken: '',
        cfEmail: data.cfEmail || '',
        cfGlobalKey: '',
        cfAccountId: data.cfAccountId || '',
        workerName: data.workerName || 'zai-mail',
        inboxUrl: data.inboxUrl || '',
        inboxSecret: '',
        rotateDomains: data.rotateDomains !== false,
        activeDomain: data.activeDomain || '',
      });
    }
  }, [data, dirty]);

  async function run<T = any>(name: string, path: string, body: unknown, msg = ''): Promise<T | null> {
    setBusy(name);
    try {
      const res = await api(path, body);
      if (msg) notice(msg);
      await reload();
      return res as T;
    } catch (e: any) {
      notice(e?.message || String(e), 'error');
      return null;
    } finally {
      setBusy('');
    }
  }

  async function saveCreds() {
    const payload: Record<string, any> = {
      cfAuthMode: form.cfAuthMode,
      cfAccountId: form.cfAccountId.trim(),
      cfEmail: form.cfEmail.trim(),
      workerName: form.workerName.trim() || 'zai-mail',
      inboxUrl: form.inboxUrl.trim(),
      rotateDomains: form.rotateDomains,
      activeDomain: form.activeDomain,
    };
    if (form.cfApiToken.trim()) payload.cfApiToken = form.cfApiToken.trim();
    if (form.cfGlobalKey.trim()) payload.cfGlobalKey = form.cfGlobalKey.trim();
    if (form.inboxSecret.trim()) payload.inboxSecret = form.inboxSecret.trim();
    const res = await run('save', '/admin/zai/mail', payload, 'Email settings saved');
    if (res) {
      setDirty(false);
      setForm(f => ({ ...f, cfApiToken: '', cfGlobalKey: '', inboxSecret: '' }));
    }
  }

  async function deployWorker() {
    const payload: Record<string, any> = {
      cfAuthMode: form.cfAuthMode,
      workerName: form.workerName.trim() || 'zai-mail',
      cfAccountId: form.cfAccountId.trim(),
      cfEmail: form.cfEmail.trim(),
    };
    if (form.cfApiToken.trim()) payload.cfApiToken = form.cfApiToken.trim();
    if (form.cfGlobalKey.trim()) payload.cfGlobalKey = form.cfGlobalKey.trim();
    if (form.inboxSecret.trim()) payload.inboxSecret = form.inboxSecret.trim();
    const res = await run<any>('deploy', '/admin/zai/mail/deploy', payload);
    if (res) {
      setProbe(res.probe || null);
      notice(res.ok ? `Mail Worker deployed at ${res.workerUrl}` : res.error || 'Worker deployed; waiting on propagation', res.ok ? 'ok' : 'error');
      setDirty(false);
    }
  }

  async function addDomain() {
    const dom = newDomain.trim().toLowerCase().replace(/^@+/, '');
    if (!dom || !data) return;
    const next = [...data.domains, { domain: dom, enabled: true }];
    const res = await run('add-dom', '/admin/zai/mail', { domains: next, activeDomain: data.activeDomain || dom }, `Added ${dom}`);
    if (res) setNewDomain('');
  }

  async function removeDomain(domain: string) {
    if (!data) return;
    const next = data.domains.filter(d => d.domain !== domain);
    await run('rm-dom', '/admin/zai/mail', { domains: next }, `Removed ${domain}`);
  }

  async function routeDomain(domain: string, replaceExisting = false, fingerprint = '') {
    const payload: Record<string, any> = {
      domain,
      cfAuthMode: form.cfAuthMode,
      cfAccountId: form.cfAccountId.trim(),
      cfEmail: form.cfEmail.trim(),
      ...(replaceExisting ? { replaceExisting: true, confirmationFingerprint: fingerprint } : {}),
    };
    if (form.cfApiToken.trim()) payload.cfApiToken = form.cfApiToken.trim();
    if (form.cfGlobalKey.trim()) payload.cfGlobalKey = form.cfGlobalKey.trim();
    const res = await run<any>('route:' + domain, '/admin/zai/mail/route', payload);
    if (!res) return;
    if (res.needsConfirmation) {
      setConflict(res);
      return;
    }
    setConflict(null);
    notice(res.ok ? `Email Routing configured for ${domain}` : res.error || 'Routing failed', res.ok ? 'ok' : 'error');
  }

  async function testInbox() {
    const res = await run<any>('test', '/admin/zai/mail/test', {
      ...(form.inboxUrl.trim() ? { inboxUrl: form.inboxUrl.trim() } : {}),
      ...(form.inboxSecret.trim() ? { inboxSecret: form.inboxSecret.trim() } : {}),
    });
    if (res) {
      setProbe(res);
      notice(res.ok ? `Inbox answered cleanly (${res.count ?? 0} queued messages)` : res.error || 'Inbox test failed', res.ok ? 'ok' : 'error');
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
        <Loader2 className="spin" /> Loading Cloudflare Email configuration…
      </div>
    );
  }

  return (
    <div className="stack-lg">
      <section className="section-block form-section">
        <div className="section-top">
          <div className="section-title">
            <Cloud size={19} />
            <h2>Cloudflare Mail Worker (Pure REST Deploy)</h2>
          </div>
          <Badge state={data.ready ? 'healthy' : 'cooldown'}>
            {data.ready ? `Ready (${data.usableDomains.length} domain${data.usableDomains.length === 1 ? '' : 's'})` : 'Setup incomplete'}
          </Badge>
        </div>
        <p className="subtle">
          Polygate deploys AutoZCoder&apos;s catch-all Mail Worker + KV namespace + <code>INBOX_SECRET</code> directly through Cloudflare&apos;s REST API — no Node 22 or Wrangler CLI needed.
        </p>

        <div className="form-grid">
          <Field label="Cloudflare Auth Mode">
            <Select
              value={form.cfAuthMode}
              onChange={v => {
                setDirty(true);
                setForm(f => ({ ...f, cfAuthMode: v as 'token' | 'global' }));
              }}
            >
              <option value="token">Scoped API Token (recommended)</option>
              <option value="global">Account Email + Global API Key</option>
            </Select>
          </Field>
          <Field label="Worker Name" hint="Created/updated on your workers.dev subdomain">
            <input
              value={form.workerName}
              onChange={e => {
                setDirty(true);
                setForm(f => ({ ...f, workerName: e.target.value }));
              }}
              placeholder="zai-mail"
            />
          </Field>
          {form.cfAuthMode === 'token' ? (
            <Field label="Cloudflare API Token" hint={data.cfApiTokenSet ? 'Saved encrypted in vault. Enter new value to replace.' : 'Needs Workers Scripts:Edit, Workers KV:Edit, Zone:Read, DNS:Edit, Email Routing:Edit'}>
              <input
                type="password"
                autoComplete="new-password"
                value={form.cfApiToken}
                onChange={e => {
                  setDirty(true);
                  setForm(f => ({ ...f, cfApiToken: e.target.value }));
                }}
                placeholder={data.cfApiTokenSet ? '•••••••• (saved)' : 'cfut_...'}
              />
            </Field>
          ) : (
            <>
              <Field label="Cloudflare Email">
                <input
                  value={form.cfEmail}
                  onChange={e => {
                    setDirty(true);
                    setForm(f => ({ ...f, cfEmail: e.target.value }));
                  }}
                  placeholder="you@example.com"
                />
              </Field>
              <Field label="Global API Key">
                <input
                  type="password"
                  autoComplete="new-password"
                  value={form.cfGlobalKey}
                  onChange={e => {
                    setDirty(true);
                    setForm(f => ({ ...f, cfGlobalKey: e.target.value }));
                  }}
                  placeholder={data.cfGlobalKeySet ? '•••••••• (saved)' : 'Cloudflare Global Key'}
                />
              </Field>
            </>
          )}
          <Field label="Account ID (optional if 1 account)" hint="32 hex chars; auto-resolved when possible">
            <input
              value={form.cfAccountId}
              onChange={e => {
                setDirty(true);
                setForm(f => ({ ...f, cfAccountId: e.target.value }));
              }}
              placeholder="0123456789abcdef0123456789abcdef"
            />
          </Field>
          <Field label="Worker Inbox URL" hint="Set automatically when you deploy; must end with /inbox">
            <input
              value={form.inboxUrl}
              onChange={e => {
                setDirty(true);
                setForm(f => ({ ...f, inboxUrl: e.target.value }));
              }}
              placeholder="https://zai-mail.your-sub.workers.dev/inbox"
            />
          </Field>
          <Field label="Inbox Secret" hint={data.inboxSecretSet ? 'Saved encrypted; generated automatically on deploy if empty' : 'Generated automatically on deploy'}>
            <input
              type="password"
              autoComplete="new-password"
              value={form.inboxSecret}
              onChange={e => {
                setDirty(true);
                setForm(f => ({ ...f, inboxSecret: e.target.value }));
              }}
              placeholder={data.inboxSecretSet ? '•••••••• (saved)' : 'Auto-generated'}
            />
          </Field>
        </div>

        <div className="form-actions">
          <Button variant="primary" disabled={!!busy} onClick={() => void deployWorker()}>
            {busy === 'deploy' ? <Loader2 size={14} className="spin" /> : <Wrench size={14} />}
            Deploy Mail Worker
          </Button>
          <Button disabled={!!busy} onClick={() => void testInbox()}>
            {busy === 'test' ? <Loader2 size={14} className="spin" /> : <RefreshCw size={14} />}
            Test Inbox
          </Button>
          <Button disabled={!!busy || !dirty} onClick={() => void saveCreds()}>
            Save Settings
          </Button>
        </div>

        {probe && (
          <div className={`dialog-note ${probe.ok ? 'good' : 'error'}`} style={{ marginTop: 12 }}>
            {probe.ok ? <CheckCircle2 size={16} /> : <AlertCircle size={16} />}
            <p>{probe.ok ? `Worker inbox reachable (HTTP ${probe.status}, ${probe.count ?? 0} messages stored).` : probe.error}</p>
          </div>
        )}
      </section>

      <section className="section-block form-section">
        <div className="section-top">
          <div className="section-title">
            <Globe size={19} />
            <h2>Catch-All Domains &amp; Email Routing</h2>
          </div>
        </div>
        <p className="subtle">
          Add apex domains hosted in your Cloudflare account. Enabling routing points the zone&apos;s catch-all email rule at <code>{data.workerName}</code>.
        </p>

        <div className="inline-form" style={{ marginBottom: 12 }}>
          <input
            value={newDomain}
            onChange={e => setNewDomain(e.target.value)}
            placeholder="example.com"
            onKeyDown={e => {
              if (e.key === 'Enter') {
                e.preventDefault();
                void addDomain();
              }
            }}
          />
          <Button variant="primary" disabled={!!busy || !newDomain.trim()} onClick={() => void addDomain()}>
            <Plus size={14} /> Add Domain
          </Button>
        </div>

        <Toggle
          checked={form.rotateDomains}
          onChange={v => {
            setForm(f => ({ ...f, rotateDomains: v }));
            void run('rot', '/admin/zai/mail', { rotateDomains: v }, v ? 'Domain rotation enabled' : 'Using active domain only');
          }}
          label="Rotate across all routed domains"
          detail="Distributes signups evenly over routed domains not on Z.ai's block list."
        />

        {data.domains.length > 0 ? (
          <div className="table-wrap" style={{ marginTop: 12 }}>
            <table>
              <thead>
                <tr>
                  <th>Domain</th>
                  <th>Status</th>
                  <th>Blocked by Z.ai</th>
                  <th />
                </tr>
              </thead>
              <tbody>
                {data.domains.map(d => {
                  const isBlocked = data.blockedDomains.includes(d.domain);
                  const isActive = data.activeDomain === d.domain;
                  return (
                    <tr key={d.domain}>
                      <td>
                        <strong className="mono">{d.domain}</strong>
                        {isActive && <span className="inline-label" style={{ marginLeft: 8 }}>Primary</span>}
                      </td>
                      <td>
                        <Badge state={d.routingStatus === 'routed' ? 'healthy' : d.routingStatus === 'partial' ? 'cooldown' : 'neutral'}>
                          {d.routingStatus === 'routed' ? 'Routed to worker' : d.routingStatus || 'Not routed'}
                        </Badge>
                      </td>
                      <td>{isBlocked ? <Badge state="error">Blocked</Badge> : <span className="muted">Clean</span>}</td>
                      <td>
                        <div className="row-actions">
                          {!isActive && (
                            <Button disabled={!!busy} onClick={() => void run('act:' + d.domain, '/admin/zai/mail', { activeDomain: d.domain })}>
                              Set Primary
                            </Button>
                          )}
                          <Button disabled={!!busy} onClick={() => void routeDomain(d.domain)}>
                            {busy === 'route:' + d.domain ? <Loader2 size={13} className="spin" /> : <Mail size={13} />}
                            Configure Routing
                          </Button>
                          <button className="icon-button danger" aria-label={`Remove ${d.domain}`} onClick={() => void removeDomain(d.domain)}>
                            <Trash2 size={14} />
                          </button>
                        </div>
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        ) : (
          <p className="muted" style={{ marginTop: 12 }}>No domains added yet.</p>
        )}

        {conflict && (
          <div className="dialog-note warn" role="alert" style={{ marginTop: 14 }}>
            <ShieldAlert size={18} />
            <div style={{ flex: 1 }}>
              <p>
                <strong>Existing catch-all rule found on {conflict.domain}:</strong> {conflict.error}
              </p>
              <p className="mono muted" style={{ fontSize: 12, marginTop: 4 }}>
                Current rule: {JSON.stringify(conflict.existingRule)}
              </p>
              <div className="row-actions" style={{ marginTop: 8 }}>
                <Button variant="primary" disabled={!!busy} onClick={() => void routeDomain(conflict.domain, true, conflict.confirmationFingerprint)}>
                  Replace Catch-All Rule
                </Button>
                <Button onClick={() => setConflict(null)}>Keep Existing</Button>
              </div>
            </div>
          </div>
        )}

        {data.blockedDomains.length > 0 && (
          <div className="dialog-note error" style={{ marginTop: 14 }}>
            <AlertCircle size={16} />
            <div style={{ flex: 1 }}>
              <p>
                <strong>Z.ai blocked domains (EMAIL_DOMAIN_BLOCKED):</strong> {data.blockedDomains.join(', ')}
              </p>
              <Button style={{ marginTop: 6 }} disabled={!!busy} onClick={() => void run('clear-blk', '/admin/zai/mail/blocked/clear', {}, 'Cleared blocked domain list')}>
                Clear Block List
              </Button>
            </div>
          </div>
        )}
      </section>
    </div>
  );
}
