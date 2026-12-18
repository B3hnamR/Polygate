import { useEffect, useState } from 'react';
import { AlertCircle, CheckCircle2, Cloud, Globe, Loader2, Mail, Plus, RefreshCw, ShieldAlert, Trash2, Wrench } from 'lucide-react';
import { api } from '../../api';
import { useConfirm } from '../../confirm';
import { Badge, Button, Field, Select, Toggle, usePoll } from '../../ui';
import type { Notice } from '../../panels';

type Delivery = { ok: boolean; checkedAt: number; zoneOk: boolean; catchAllOk: boolean; error?: string; mx?: { ok: boolean | null; hosts: string[]; missing?: string[]; foreign?: string[]; error?: string } | null };
type MailDomain = { domain: string; enabled: boolean; routingStatus?: string; zoneId?: string; lastCheckedAt?: number; delivery?: Delivery };
type Preflight = { ok: boolean; checks: { name: string; title: string; status: string; detail: string; fix?: string }[]; accounts: { id: string; name: string }[]; caveat: string };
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
  inboxOk: boolean;
  domains: MailDomain[];
  rotateDomains: boolean;
  activeDomain: string;
  blockedDomains: string[];
  usableDomains: string[];
  ready: boolean;
  mailProvider?: 'cloudflare' | 'temptf' | 'tempmail_lol';
  temptf?: { providers: string[]; dot: boolean; plus: boolean };
  tempmailLol?: { apiKey: string; apiKeySet: boolean; domain: string; community: boolean };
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

const MAIL_ENDPOINTS = {
  zai: {
    base: '/admin/zai/mail',
    deploy: '/admin/zai/mail/deploy',
    route: '/admin/zai/mail/route',
    test: '/admin/zai/mail/test',
    delivery: '/admin/zai/mail/delivery',
    preflight: '/admin/zai/mail/preflight',
    clearBlocked: '/admin/zai/mail/blocked/clear',
  },
  qwenwork: {
    base: '/admin/qwenwork/mail',
    deploy: '/admin/qwenwork/mail/deploy',
    route: '/admin/qwenwork/mail/route',
    test: '/admin/qwenwork/mail/test',
    delivery: '/admin/qwenwork/mail/delivery',
    preflight: '/admin/qwenwork/mail/preflight',
    clearBlocked: '/admin/qwenwork/mail/blocked/clear',
  },
} as const;

export function ZaiMailPage({ notice, scope = 'zai' }: { notice: Notice; scope?: 'zai' | 'qwenwork' }) {
  const routes = MAIL_ENDPOINTS[scope];
  const base = routes.base;
  const label = scope === 'qwenwork' ? 'QwenWork' : 'Z.ai';
  const fallbackWorker = scope === 'qwenwork' ? 'qwen-mail' : 'zai-mail';
  const { data, reload, error } = usePoll<MailSnapshot>(routes.base, 5000);
  const [form, setForm] = useState({
    cfAuthMode: 'token' as 'token' | 'global',
    cfApiToken: '',
    cfEmail: '',
    cfGlobalKey: '',
    cfAccountId: '',
    workerName: fallbackWorker,
    inboxUrl: '',
    inboxSecret: '',
    rotateDomains: true,
    activeDomain: '',
  });
  const [dirty, setDirty] = useState(false);
  const [newDomain, setNewDomain] = useState('');
  const [busy, setBusy] = useState('');
  const [conflict, setConflict] = useState<RoutingConflict | null>(null);
  const [probe, setProbe] = useState<{ ok: boolean; status?: number; count?: number; error?: string; workersDevBlocked?: boolean } | null>(null);
  const [customOpen, setCustomOpen] = useState(false);
  const [customUserToggled, setCustomUserToggled] = useState(false);
  const { confirm, dialog } = useConfirm();
  const [preflight, setPreflight] = useState<Preflight | null>(null);
  const [accounts, setAccounts] = useState<Preflight['accounts']>([]);
  const [tempTf, setTempTf] = useState<{ providers: string[]; dot: boolean; plus: boolean }>({ providers: ['outlook', 'hotmail', 'gmail'], dot: true, plus: true });
  const [tempTfDirty, setTempTfDirty] = useState(false);
  const [tempTfTest, setTempTfTest] = useState<{ stats: { totalFormatted: string; totalReceived: number; accounts: Record<string, number> }; sampleEmail: string } | null>(null);
  const [lolForm, setLolForm] = useState<{ apiKey: string; domain: string; community: boolean }>({ apiKey: '', domain: '', community: false });
  const [lolDirty, setLolDirty] = useState(false);
  const [lolTest, setLolTest] = useState<{ usage: { tier: string; limit: number; used: number; remaining: number; scopedOnly?: boolean }; sampleEmail: string } | null>(null);

  function clearPreflightOnly() {
    setPreflight(null);
  }
  function clearCloudflareSession() {
    setPreflight(null);
    setAccounts([]);
  }

  function credentials() {
    return {
      cfAuthMode: form.cfAuthMode, cfAccountId: form.cfAccountId.trim(), cfEmail: form.cfEmail.trim(),
      ...(form.cfApiToken.trim() ? { cfApiToken: form.cfApiToken.trim() } : {}),
      ...(form.cfGlobalKey.trim() ? { cfGlobalKey: form.cfGlobalKey.trim() } : {}),
    };
  }

  useEffect(() => {
    setDirty(false);
    setTempTfDirty(false);
    setLolDirty(false);
    setPreflight(null);
    setAccounts([]);
    setProbe(null);
    setConflict(null);
    setTempTfTest(null);
    setLolTest(null);
    setNewDomain('');
  }, [scope]);

  useEffect(() => {
    if (data && !dirty) {
      setForm({
        cfAuthMode: data.cfAuthMode || 'token',
        cfApiToken: '',
        cfEmail: data.cfEmail || '',
        cfGlobalKey: '',
        cfAccountId: data.cfAccountId || '',
        workerName: data.workerName || fallbackWorker,
        inboxUrl: data.inboxUrl || '',
        inboxSecret: '',
        rotateDomains: data.rotateDomains !== false,
        activeDomain: data.activeDomain || '',
      });
    }
    if (data?.temptf && !tempTfDirty) {
      setTempTf(data.temptf);
    }
    if (data?.tempmailLol && !lolDirty) {
      setLolForm({ apiKey: '', domain: data.tempmailLol.domain || '', community: Boolean(data.tempmailLol.community) });
    }
  }, [data, dirty, tempTfDirty, lolDirty]);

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
      workerName: form.workerName.trim() || fallbackWorker,
      inboxUrl: form.inboxUrl.trim(),
    };
    if (form.cfApiToken.trim()) payload.cfApiToken = form.cfApiToken.trim();
    if (form.cfGlobalKey.trim()) payload.cfGlobalKey = form.cfGlobalKey.trim();
    if (form.inboxSecret.trim()) payload.inboxSecret = form.inboxSecret.trim();
    const res = await run('save', base, payload, 'Email settings saved');
    if (res) {
      setDirty(false);
      setForm(f => ({ ...f, cfApiToken: '', cfGlobalKey: '', inboxSecret: '' }));
    }
  }

  async function deployWorker() {
    const payload: Record<string, any> = {
      cfAuthMode: form.cfAuthMode,
      workerName: form.workerName.trim() || fallbackWorker,
      cfAccountId: form.cfAccountId.trim(),
      cfEmail: form.cfEmail.trim(),
    };
    if (form.cfApiToken.trim()) payload.cfApiToken = form.cfApiToken.trim();
    if (form.cfGlobalKey.trim()) payload.cfGlobalKey = form.cfGlobalKey.trim();
    if (form.inboxSecret.trim()) payload.inboxSecret = form.inboxSecret.trim();
    const res = await run<any>('deploy', `${base}/deploy`, payload);
    if (res) {
      setProbe(res.probe || null);
      notice(res.ok ? `Mail Worker deployed at ${res.workerUrl}` : res.error || 'Worker deployed; waiting on propagation', res.ok ? 'ok' : 'error');
      setForm(f => ({ ...f, cfApiToken: '', cfGlobalKey: '', inboxSecret: '',
        cfAccountId: res.mail?.cfAccountId || f.cfAccountId, workerName: res.mail?.workerName || f.workerName,
        inboxUrl: res.mail?.inboxUrl || f.inboxUrl }));
      setDirty(false);
    }
  }

  async function addDomain() {
    const parsed = [...new Set(newDomain.trim().split(/[,\s]+/).map(d => d.toLowerCase().replace(/^@+/, '')).filter(Boolean))];
    if (!parsed.length || !data) return;
    const existing = new Set(data.domains.map(d => d.domain.toLowerCase()));
    const fresh = parsed.filter(domain => !existing.has(domain));
    if (!fresh.length) {
      notice('All entered domains are already saved.', 'error');
      return;
    }
    const next = [...data.domains, ...fresh.map(domain => ({ domain, enabled: true }))];
    const res = await run('add-dom', base, { domains: next, activeDomain: data.activeDomain || fresh[0] }, 'Domains saved');
    if (res) setNewDomain('');
  }

  async function removeDomain(domain: string) {
    if (!data) return;
    if (!await confirm(
      <>Remove <strong>{domain}</strong> from {label} email setup? Its saved routing and delivery verification status will be cleared (Cloudflare DNS and routing rules are not deleted).</>,
      { title: 'Remove domain', confirm: 'Remove' },
    )) return;
    const next = data.domains.filter(d => d.domain !== domain);
    await run('rm-dom', base, { domains: next }, `Removed ${domain}`);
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
    const res = await run<any>('route:' + domain, `${base}/route`, payload);
    if (!res) return;
    if (res.needsConfirmation) {
      setConflict(res);
      return;
    }
    setConflict(null);
    notice(res.ok ? `Email Routing configured for ${domain}` : res.error || 'Routing failed', res.ok ? 'ok' : 'error');
  }

  async function testInbox() {
    const res = await run<any>('test', `${base}/test`, {
      ...(form.inboxUrl.trim() ? { inboxUrl: form.inboxUrl.trim() } : {}),
      ...(form.inboxSecret.trim() ? { inboxSecret: form.inboxSecret.trim() } : {}),
    });
    if (res) {
      setProbe(res);
      if (res.workersDevBlocked && !customUserToggled) setCustomOpen(true);
      notice(res.ok ? `Inbox answered cleanly (${res.count ?? 0} queued messages)` : res.error || 'Inbox test failed', res.ok ? 'ok' : 'error');
    }
  }

  async function saveAndTestInbox() {
    const payload: Record<string, any> = {
      cfAuthMode: form.cfAuthMode,
      cfAccountId: form.cfAccountId.trim(),
      cfEmail: form.cfEmail.trim(),
      workerName: form.workerName.trim() || fallbackWorker,
      inboxUrl: form.inboxUrl.trim(),
    };
    if (form.cfApiToken.trim()) payload.cfApiToken = form.cfApiToken.trim();
    if (form.cfGlobalKey.trim()) payload.cfGlobalKey = form.cfGlobalKey.trim();
    if (form.inboxSecret.trim()) payload.inboxSecret = form.inboxSecret.trim();
    const saved = await run<MailSnapshot>('save', base, payload, 'Inbox URL saved');
    if (!saved) return;
    setDirty(false);
    setForm(f => ({ ...f, cfApiToken: '', cfGlobalKey: '', inboxSecret: '', inboxUrl: saved.inboxUrl || f.inboxUrl }));
    const res = await run<any>('test', `${base}/test`, {});
    if (res) {
      setProbe(res);
      notice(res.ok ? `Inbox answered cleanly (${res.count ?? 0} queued messages)` : res.error || 'Inbox test failed', res.ok ? 'ok' : 'error');
    }
  }

  async function checkDelivery(domain: string) {
    const res = await run<Delivery>('delivery:' + domain, routes.delivery, { domain });
    if (res) notice(res.ok ? `Cloudflare delivery configuration verified for ${domain}` : res.error || 'Delivery configuration not verified', res.ok ? 'ok' : 'error');
  }

  async function checkPreflight() {
    const res = await run<Preflight>('preflight', routes.preflight, credentials());
    if (res) { setPreflight(res); setAccounts(res.accounts); }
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

  const activeProvider: 'cloudflare' | 'temptf' | 'tempmail_lol' =
    scope === 'qwenwork' && (data.mailProvider === 'temptf' || data.mailProvider === 'tempmail_lol') ? data.mailProvider : 'cloudflare';
  const showCloudflare = scope !== 'qwenwork' || activeProvider === 'cloudflare';
  const lolReady = Boolean(data.tempmailLol?.apiKeySet);
  const TEMPTF_OPTS = [
    { id: 'outlook', label: 'outlook.com' },
    { id: 'hotmail', label: 'hotmail.com' },
    { id: 'gmail', label: 'gmail.com' },
    { id: 'high.edu.pl', label: 'high.edu.pl' },
  ];

  async function saveMailProvider(mailProvider: 'cloudflare' | 'temptf' | 'tempmail_lol') {
    const nameMap = { temptf: 'temp.tf', tempmail_lol: 'TempMail.lol (v3)', cloudflare: 'Cloudflare Mail' };
    const res = await run('provider', `${base}/provider`, { mailProvider }, `Email source switched to ${nameMap[mailProvider]}`);
    if (res) { setTempTfDirty(false); setLolDirty(false); }
  }

  async function saveTempTf() {
    const res = await run('temptf-save', `${base}/provider`, { mailProvider: 'temptf', temptf: tempTf }, 'temp.tf settings saved');
    if (res) setTempTfDirty(false);
  }

  async function testTempTf() {
    const res = await run<any>('temptf-test', `${base}/temptf/test`, { temptf: tempTf, previewEmail: true });
    if (res?.ok) {
      setTempTfTest({ stats: res.stats, sampleEmail: res.sampleEmail || '' });
      notice(res.sampleEmail ? `temp.tf ready (${res.sampleEmail})` : 'temp.tf answered cleanly');
    }
  }

  async function saveTempMailLol() {
    const payload: Record<string, any> = { domain: lolForm.domain.trim(), community: lolForm.community };
    if (lolForm.apiKey.trim()) payload.apiKey = lolForm.apiKey.trim();
    const res = await run('lol-save', `${base}/provider`, { mailProvider: 'tempmail_lol', tempmailLol: payload }, 'TempMail.lol v3 settings saved');
    if (res) {
      setLolDirty(false);
      setLolForm(f => ({ ...f, apiKey: '' }));
    }
  }

  async function clearTempMailLolKey() {
    const res = await run('lol-clear', `${base}/provider`, { tempmailLol: { clearApiKey: true } }, 'TempMail.lol API key cleared');
    if (res) {
      setLolDirty(false);
      setLolForm(f => ({ ...f, apiKey: '' }));
      setLolTest(null);
    }
  }

  async function testTempMailLol() {
    const payload: Record<string, any> = { domain: lolForm.domain.trim(), community: lolForm.community };
    if (lolForm.apiKey.trim()) payload.apiKey = lolForm.apiKey.trim();
    const res = await run<any>('lol-test', `${base}/tempmail-lol/test`, { tempmailLol: payload, previewEmail: true });
    if (res?.ok) {
      setLolTest({ usage: res.usage, sampleEmail: res.sampleEmail || '' });
      notice(res.sampleEmail ? `TempMail.lol ready (${res.sampleEmail})` : 'TempMail.lol API key verified');
    }
  }

  return (
    <>
      {dialog}
      {(dirty||tempTfDirty||lolDirty)&&<div className="unsaved-edits"><span>Unsaved changes</span>
        <Button disabled={!!busy} onClick={()=>{setDirty(false);setTempTfDirty(false);setLolDirty(false);clearCloudflareSession();setProbe(null);}}>Discard</Button></div>}
      <fieldset className="stack-lg" disabled={!!busy} style={{ border: 0, padding: 0, margin: 0, minWidth: 0 }}>
      <legend className="sr-only">Email setup</legend>
      {scope === 'qwenwork' && <section className="section-block form-section">
        <div className="section-top">
          <div className="section-title"><Mail size={19} /><h2>Email Source</h2></div>
          <Badge state={activeProvider === 'temptf' || (activeProvider === 'tempmail_lol' ? lolReady : data.ready) ? 'healthy' : 'cooldown'}>
            {activeProvider === 'temptf'
              ? 'temp.tf ready'
              : activeProvider === 'tempmail_lol'
                ? (lolReady ? 'TempMail.lol ready' : 'API key required')
                : (data.ready ? 'Cloudflare ready' : 'Setup required')}
          </Badge>
        </div>
        <p className="subtle">Choose how QwenWork Manual Signup and Auto Generate create verification emails.</p>
        <div className="chip-row" style={{ marginTop: 8 }}>
          <button type="button" className={`button ${activeProvider === 'temptf' ? 'primary' : ''}`}
            aria-pressed={activeProvider === 'temptf'} disabled={!!busy} onClick={() => void saveMailProvider('temptf')}>
            temp.tf (Instant — no setup)
          </button>
          <button type="button" className={`button ${activeProvider === 'tempmail_lol' ? 'primary' : ''}`}
            aria-pressed={activeProvider === 'tempmail_lol'} disabled={!!busy} onClick={() => void saveMailProvider('tempmail_lol')}>
            TempMail.lol (API v3)
          </button>
          <button type="button" className={`button ${activeProvider === 'cloudflare' ? 'primary' : ''}`}
            aria-pressed={activeProvider === 'cloudflare'} disabled={!!busy} onClick={() => void saveMailProvider('cloudflare')}>
            Cloudflare Mail Worker
          </button>
        </div>
        {activeProvider === 'tempmail_lol' && <div style={{ marginTop: 14, paddingTop: 14, borderTop: '1px solid var(--line)' }}>
          <div className="form-grid">
            <Field label="TempMail.lol API Key (v3)" hint="Required (free or paid account) from tempmail.lol/en/api — primary or scoped key with inboxes:create">
              <input type="password" aria-label="TempMail.lol API key"
                placeholder={lolReady ? '•••••••• (saved)' : 'tempmail.2026... or tempmail.sk....'}
                value={lolForm.apiKey} onChange={e => { setLolDirty(true); setLolForm({ ...lolForm, apiKey: e.target.value }); }} />
            </Field>
            <Field label="Domain (optional)" hint="Leave empty for a random pool domain, or enter a custom domain verified on your TempMail.lol account">
              <input aria-label="TempMail.lol domain" placeholder="Random domain"
                value={lolForm.domain} onChange={e => { setLolDirty(true); setLolForm({ ...lolForm, domain: e.target.value }); }} />
            </Field>
          </div>
          <div style={{ marginTop: 10 }}>
            <Toggle checked={lolForm.community} disabled={!!busy}
              onChange={v => { setLolDirty(true); setLolForm({ ...lolForm, community: v }); }}
              label="Prefer community domains" detail="Passes community=true when creating v3 inboxes." />
          </div>
          <div className="form-actions" style={{ marginTop: 12 }}>
            <Button variant="primary" disabled={!!busy} onClick={() => void saveTempMailLol()}>Save TempMail.lol settings</Button>
            <Button disabled={!!busy || (!lolForm.apiKey.trim() && !lolReady)} onClick={() => void testTempMailLol()}>Test API Key</Button>
            {lolReady && <Button disabled={!!busy} onClick={() => void clearTempMailLolKey()}>Clear saved key</Button>}
          </div>
          {lolTest && <div className="dialog-note" style={{ marginTop: 10 }}>
            <CheckCircle2 size={16} />
            <div style={{ flex: 1 }}>
              {lolTest.sampleEmail && <p>Sample v3 inbox created &amp; cleaned up: <span className="mono">{lolTest.sampleEmail}</span></p>}
              <p className="subtle">
                Tier: {lolTest.usage.tier}
                {lolTest.usage.scopedOnly ? ' (scoped key)' : ` · remaining quota: ${lolTest.usage.remaining} / ${lolTest.usage.limit}`}
              </p>
            </div>
          </div>}
        </div>}
        {activeProvider === 'temptf' && <div style={{ marginTop: 14, paddingTop: 14, borderTop: '1px solid var(--line)' }}>
          <div className="field">
            <span>Allowed temp.tf providers</span>
            <div className="chip-row" style={{ marginTop: 6 }}>
              {TEMPTF_OPTS.map(opt => {
                const on = tempTf.providers.includes(opt.id);
                return <button key={opt.id} type="button" className={`button ${on ? 'primary' : ''}`} aria-pressed={on}
                  disabled={!!busy} onClick={() => {
                    const next = on ? tempTf.providers.filter(x => x !== opt.id) : [...tempTf.providers, opt.id];
                    if (!next.length) return;
                    setTempTfDirty(true);
                    setTempTf({ ...tempTf, providers: next });
                  }}>{opt.label}</button>;
              })}
            </div>
          </div>
          <div style={{ marginTop: 10 }}>
            <Toggle checked={tempTf.dot} disabled={!!busy} onChange={v => { setTempTfDirty(true); setTempTf({ ...tempTf, dot: v }); }}
              label="Gmail dot-trick variants" detail="Enables dotted Gmail aliases (dot=1) when gmail.com is selected." />
            <Toggle checked={tempTf.plus} disabled={!!busy} onChange={v => { setTempTfDirty(true); setTempTf({ ...tempTf, plus: v }); }}
              label="Plus-addressing aliases" detail="Enables +tag email variants (plus=1) for larger pools." />
          </div>
          <div className="form-actions" style={{ marginTop: 12 }}>
            <Button variant="primary" disabled={!!busy} onClick={() => void saveTempTf()}>Save temp.tf settings</Button>
            <Button disabled={!!busy} onClick={() => void testTempTf()}>Test temp.tf</Button>
          </div>
          {tempTfTest && <div className="dialog-note" style={{ marginTop: 10 }}>
            <CheckCircle2 size={16} />
            <div style={{ flex: 1 }}>
              {tempTfTest.sampleEmail && <p>Sample address: <span className="mono">{tempTfTest.sampleEmail}</span></p>}
              <p className="subtle">Pool capacity: outlook={tempTfTest.stats.accounts.outlook ?? '?'}, hotmail={tempTfTest.stats.accounts.hotmail ?? '?'}, gmail={tempTfTest.stats.accounts.gmail ?? '?'}, high.edu.pl={tempTfTest.stats.accounts.highEduPl ?? '?'}</p>
            </div>
          </div>}
        </div>}
      </section>}
      {showCloudflare && <>
      <section className="section-block form-section">
        <div className="section-top">
          <div className="section-title"><Globe size={19} /><h2>1. Signup domains</h2></div>
          <Badge state={data.domains.some(d => d.enabled) ? 'healthy' : 'cooldown'}>{data.domains.filter(d => d.enabled).length} enabled</Badge>
        </div>
        <p className="subtle">Add apex domains you manage in Cloudflare. Delivery is checked separately in step 4.</p>
        <div className="inline-form">
          <input aria-label="New signup domains" disabled={!!busy} value={newDomain} onChange={e => setNewDomain(e.target.value)} placeholder="example.com, another-domain.com"
            onKeyDown={e => { if (e.key === 'Enter' && !busy) { e.preventDefault(); void addDomain(); } }} />
          <Button variant="primary" disabled={!!busy || !newDomain.trim()} onClick={() => void addDomain()}><Plus size={14} /> Add domains</Button>
        </div>
        {data.domains.length > 0 && <p className="subtle">Saved: {data.domains.map(d => d.domain).join(', ')}</p>}
        {scope === 'zai' && (/\.ir(?:[,\s]|$)/i.test(newDomain) || data.domains.some(d => /\.ir$/i.test(d.domain))) &&
          <p className="subtle" role="status">Z.ai does not accept .ir domains for signups. Keep this domain if needed, but use another for registration.</p>}
        <Toggle checked={data.rotateDomains} disabled={!!busy} onChange={v => {
          if (busy) return;
          void run('rot', base, { rotateDomains: v }, v ? 'Domain rotation enabled' : 'Using primary domain only');
        }} label="Rotate across verified domains" detail={scope === 'qwenwork' ? 'Only domains with verified delivery are usable. Choose the primary domain below for single-domain mode.' : 'Only domains with verified delivery and no Z.ai block are usable. Choose the primary domain below for single-domain mode.'} />
      </section>
      <section className="section-block form-section">
        <div className="section-top">
          <div className="section-title">
            <Cloud size={19} />
            <h2>2. Cloudflare access</h2>
          </div>
          <Badge state={data.ready ? 'healthy' : 'cooldown'}>
            {data.ready ? `Ready (${data.usableDomains.length} domain${data.usableDomains.length === 1 ? '' : 's'})` : 'Setup incomplete'}
          </Badge>
        </div>
        <p className="subtle">
          Polygate deploys the Mail Worker and KV storage through Cloudflare&apos;s REST API. No Node or Wrangler is required. Preflight checks access without changing Cloudflare.
        </p>

        <div className="form-grid">
          <Field label="Cloudflare Auth Mode">
            <Select
              disabled={!!busy}
              value={form.cfAuthMode}
              onChange={v => {
                clearCloudflareSession();
                setDirty(true);
                setForm(f => ({ ...f, cfAuthMode: v as 'token' | 'global' }));
              }}
            >
              <option value="token">Scoped API Token (recommended)</option>
              <option value="global">Account Email + Global API Key</option>
            </Select>
          </Field>
          {form.cfAuthMode === 'token' ? (
            <Field label="Cloudflare API Token" hint={data.cfApiTokenSet ? 'Saved encrypted in vault. Enter new value to replace.' : 'Needs Workers Scripts:Edit, Workers KV:Edit, Account Settings:Read, Zone:Read, DNS:Edit, Email Routing:Edit, Zone Settings:Edit'}>
              <input
                type="password"
                autoComplete="new-password"
                value={form.cfApiToken}
                onChange={e => {
                  clearCloudflareSession();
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
                    clearCloudflareSession();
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
                    clearCloudflareSession();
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
                clearPreflightOnly();
                setDirty(true);
                setForm(f => ({ ...f, cfAccountId: e.target.value }));
              }}
              placeholder="0123456789abcdef0123456789abcdef"
            />
          </Field>
          {accounts.length > 0 && <Field
            label="Visible Cloudflare accounts"
            hint={accounts.length === 1 && form.cfAccountId === accounts[0].id
              ? '1 Cloudflare account detected for this credential.'
              : 'Choose an account, save settings, then rerun preflight.'}
          >
            <Select disabled={!!busy} value={form.cfAccountId} onChange={id => {
              clearPreflightOnly(); setDirty(true); setForm(f => ({ ...f, cfAccountId: id }));
            }}><option value="">Choose an account</option>{accounts.map(a => <option key={a.id} value={a.id}>{a.name} ({a.id})</option>)}</Select>
          </Field>}
        </div>
        <div className="form-actions">
          <Button disabled={!!busy} onClick={() => void checkPreflight()}>{busy === 'preflight' ? <Loader2 size={14} className="spin" /> : <RefreshCw size={14} />} Check preflight</Button>
          <Button disabled={!!busy || !dirty} onClick={() => void saveCreds()}>Save settings</Button>
        </div>
        {preflight && <div className="stack zai-preflight" role="status">
          {preflight.checks.map(c => <div className={`dialog-note ${c.status === 'ok' ? 'good' : c.status === 'warn' ? 'warn' : 'error'}`} key={c.name}>
            {c.status === 'ok' ? <CheckCircle2 size={16} /> : <AlertCircle size={16} />}
            <div className="zai-preflight-body">
              <p><strong>{c.title}</strong> — {c.detail}</p>
              {c.fix && <p className="subtle">{c.fix}</p>}
            </div>
          </div>)}
          <p className="subtle">{preflight.caveat}</p>
        </div>}
      </section>
      <section className="section-block form-section">
        <div className="section-top">
          <div className="section-title"><Mail size={19} /><h2>3. Verification inbox</h2></div>
          <Badge state={data.inboxOk ? 'healthy' : 'cooldown'}>{data.inboxOk ? 'Inbox verified' : 'Needs inbox test'}</Badge>
        </div>
        <p className="subtle">Deploy once, then retry the inbox test without redeploying. A working inbox does not yet prove domain delivery.</p>
        <div className="form-grid">
          <Field label="Worker name" hint="Created or updated on your workers.dev subdomain">
            <input value={form.workerName} onChange={e => { setDirty(true); setForm(f => ({ ...f, workerName: e.target.value })); }} placeholder={fallbackWorker} />
          </Field>
          <Field label="Worker Inbox URL" hint="Set automatically when you deploy; bare domains normalize to /inbox">
            <input
              value={form.inboxUrl}
              onChange={e => {
                setProbe(null);
                setDirty(true);
                setForm(f => ({ ...f, inboxUrl: e.target.value }));
              }}
              placeholder="https://mail.yourdomain.com/inbox"
            />
          </Field>
          <Field label="Inbox Secret" hint={data.inboxSecretSet ? 'Saved encrypted; generated automatically on deploy if empty' : 'Generated automatically on deploy'}>
            <input
              type="password"
              autoComplete="new-password"
              value={form.inboxSecret}
              onChange={e => {
                setProbe(null);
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

        <details
          className="disclosure"
          open={customOpen}
          onToggle={e => {
            const isOpen = (e.currentTarget as HTMLDetailsElement).open;
            if (isOpen !== customOpen) {
              setCustomOpen(isOpen);
              setCustomUserToggled(true);
            }
          }}
        >
          <summary>Use a custom domain (recommended if workers.dev is blocked)</summary>
          <div className="stack" style={{ marginTop: 10 }}>
            <ol style={{ margin: '0 0 8px', paddingLeft: 18 }}>
              <li>In Cloudflare Dashboard &rarr; Workers &amp; Pages &rarr; <code>{data.workerName}</code> &rarr; Settings &rarr; Domains &amp; Routes, add a Custom Domain (for example <code>mail.yourdomain.com</code>).</li>
              <li>Enter <code>https://mail.yourdomain.com/inbox</code> (or <code>https://mail.yourdomain.com</code>) below and click <strong>Save &amp; test inbox</strong>. Redeploying later keeps your custom URL.</li>
            </ol>
            <div className="inline-form">
              <input
                aria-label="Custom inbox URL"
                placeholder="https://mail.yourdomain.com/inbox"
                value={form.inboxUrl}
                onChange={e => {
                  setDirty(true);
                  setProbe(null);
                  setForm(f => ({ ...f, inboxUrl: e.target.value }));
                }}
              />
              <Button disabled={!!busy} onClick={() => void saveAndTestInbox()}>
                {busy === 'save' || busy === 'test' ? <Loader2 size={14} className="spin" /> : <RefreshCw size={14} />}
                Save &amp; test inbox
              </Button>
            </div>
          </div>
        </details>
      </section>

      <section className="section-block form-section">
        <div className="section-top">
          <div className="section-title">
            <Globe size={19} />
            <h2>4. Mail routing and delivery</h2>
          </div>
        </div>
        <p className="subtle">
          Route catch-all mail to <code>{data.workerName}</code>, then check the active zone, catch-all destination, and all three Cloudflare MX hosts. This checks Cloudflare configuration, not an actual email round trip or public DNS propagation. Foreign MX records are never deleted automatically.
        </p>

        {dirty && <div className="inline-form" style={{ marginTop: 8 }}>
          <p className="subtle" role="status">Save settings before checking delivery. The saved configuration, not unsaved fields, determines readiness.</p>
          <Button disabled={!!busy} onClick={() => void saveCreds()}>Save settings</Button>
        </div>}

        {data.domains.length > 0 ? (
          <div className="table-wrap" style={{ marginTop: 12 }}>
            <table>
              <thead>
                <tr>
                  <th>Domain</th>
                  <th>Status</th>
                  <th>Blocked by {label}</th>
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
                      <td className="cell-wrap">
                        <Badge state={d.delivery?.ok ? 'healthy' : d.delivery?.ok === false ? 'error' : d.routingStatus === 'routed' || d.routingStatus === 'partial' ? 'cooldown' : 'neutral'}>
                          {d.delivery?.ok ? 'Delivery config verified' : d.routingStatus === 'routed' ? 'Routed; check delivery' : d.routingStatus || 'Not routed'}
                        </Badge>
                        {d.delivery && <p className="subtle" role={d.delivery.ok ? 'status' : 'alert'}>
                          {d.delivery.error || `Checked ${new Date(d.delivery.checkedAt).toLocaleString()}`}
                          {d.delivery.mx?.error && d.delivery.mx.error !== d.delivery.error ? ` ${d.delivery.mx.error}` : ''}
                        </p>}
                      </td>
                      <td>{isBlocked ? <Badge state="error">Blocked</Badge> : <span className="muted">Clean</span>}</td>
                      <td>
                        <div className="row-actions">
                          {!isActive && (
                            <Button disabled={!!busy} onClick={() => void run('act:' + d.domain, base, { activeDomain: d.domain })}>
                              Set Primary
                            </Button>
                          )}
                          <Button disabled={!!busy} onClick={() => void routeDomain(d.domain)}>
                            {busy === 'route:' + d.domain ? <Loader2 size={13} className="spin" /> : <Mail size={13} />}
                            Configure Routing
                          </Button>
                          <Button disabled={!!busy || dirty} onClick={() => void checkDelivery(d.domain)}>
                            {busy === 'delivery:' + d.domain ? <Loader2 size={13} className="spin" /> : <RefreshCw size={13} />} Check delivery
                          </Button>
                          <button disabled={!!busy} className="icon-button danger" aria-label={`Remove ${d.domain}`} onClick={() => void removeDomain(d.domain)}>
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
              <p className="subtle">Replacing it stops your current destination from receiving unmatched mail. Named-address rules are unchanged.</p>
              <pre className="code-block text-xs" style={{ marginTop: 6 }}>
                {JSON.stringify(conflict.existingRule, null, 2)}
              </pre>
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
                <strong>Blocked by {label}:</strong> <span className="mono">{data.blockedDomains.join(', ')}</span>
              </p>
              <p className="subtle" style={{ marginTop: 4 }}>
                {label} rejected signups using {data.blockedDomains.length === 1 ? 'this domain' : 'these domains'}. Switch to another domain or clear the list to retry.
              </p>
              <Button style={{ marginTop: 8 }} disabled={!!busy} onClick={async () => { if (await confirm(`Clear the list of ${label} blocked domains?`, { title: 'Clear blocked domains', confirm: 'Clear' })) void run('clear-blk', `${base}/blocked/clear`, {}, 'Cleared blocked domain list'); }}>
                Clear blocked domains
              </Button>
            </div>
          </div>
        )}
      </section>
      </>}
    </fieldset>
    </>
  );
}
