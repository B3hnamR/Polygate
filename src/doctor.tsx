import { useEffect, useRef, useState } from 'react';
import { AlertCircle, CheckCircle2, Loader2, RefreshCw, Sparkles, Stethoscope, Wrench } from 'lucide-react';
import { api } from './api';
import { Badge, Button, usePoll } from './ui';
import type { Notice } from './panels';

type DoctorCheck = { id: string; label: string; ok: boolean; optional?: boolean; detail: string; fixHint?: string };
type DoctorReport = {
  ok: boolean;
  platform: string;
  canRunLocal: boolean;
  pythonExe: string;
  genenvDir: string;
  generatorDir: string;
  mailWorkerPath: string;
  mintScriptPath: string;
  displayMode: 'desktop' | 'xvfb' | 'headless';
  checks: DoctorCheck[];
  checkedAt: number;
};

type RepairStatus = { running: boolean; action: string; ok: boolean; output: string; error: string; startedAt: number; finishedAt: number };
type KiloSyncStatus = {
  found: boolean;
  path: string;
  gatewayProviders: string[];
  modelsTotal: number;
  modelsFlagged: number;
  modelsMissingFlag: string[];
  needsSync: boolean;
  error: string;
};

export function DoctorPage({ notice }: { notice: Notice }) {
  const { data: doc, reload, error } = usePoll<DoctorReport>('/admin/zai/doctor', 8000);
  const { data: repair, reload: reloadRepair } = usePoll<RepairStatus>('/admin/zai/doctor/repair', 2000);
  const { data: kilo, reload: reloadKilo } = usePoll<KiloSyncStatus>('/admin/zai/client-sync', 10000);
  const [busy, setBusy] = useState('');
  const [results,setResults]=useState<string[]|null>(null);
  async function diagnose(){
    setBusy('diagnose');
    try{
      const [report,installation,client]=await Promise.all([
        api('/admin/zai/doctor') as Promise<DoctorReport>,
        api('/admin/zai/doctor/repair') as Promise<RepairStatus>,
        api('/admin/zai/client-sync') as Promise<KiloSyncStatus>
      ]);
      const fixes=report.checks.filter(c=>!c.ok).map(c=>c.label+(c.optional?' (optional)':'')+' — '+(c.fixHint||c.detail));
      if(installation.running)fixes.push('Setup is running. Wait for it to finish before checking again.');
      if(installation.error&&!installation.ok&&!report.ok)fixes.push('Review the last setup error below before retrying.');
      if(client.needsSync)fixes.push('Review the Kilo changes below, then sync the missing reasoning flags.');
      if(client.found&&!client.gatewayProviders?.length)fixes.push('To use Kilo, add a Polygate provider to its configuration.');
      setResults(fixes);
    }catch(e){notice(e instanceof Error?e.message:'Diagnostics failed. Check the gateway connection.','error');setResults(null);}
    finally{setBusy('');}
  }
  const wasRepairing = useRef(false);
  useEffect(() => {
    if (wasRepairing.current && !repair?.running) void reload();
    wasRepairing.current = !!repair?.running;
  }, [repair?.running, reload]);

  async function triggerRepair(action: 'venv' | 'deps' | 'chromium' | 'all') {
    setBusy(action);
    try {
      await api('/admin/zai/doctor/repair', { action });
      notice(`Started environment setup (${action})…`);
      await reloadRepair();
    } catch (e: any) {
      notice(e?.message || String(e), 'error');
    } finally {
      setBusy('');
    }
  }

  async function syncKilo(dryRun = false) {
    setBusy(dryRun ? 'kilo-dry' : 'kilo-sync');
    try {
      const r: any = await api('/admin/zai/client-sync', { dryRun });
      if (!r.ok && r.error) notice(r.error, 'error');
      else if (dryRun) notice(`Dry run: ${r.models?.length || 0} model(s) ready to update`);
      else notice(`Updated ${r.changed} model(s) in Kilo config${r.backup ? ' (backup saved)' : ''}`);
      await reloadKilo();
    } catch (e: any) {
      notice(e?.message || String(e), 'error');
    } finally {
      setBusy('');
    }
  }

  return (
    <div className="stack-lg">
      <section className="section-block form-section">
        <div className="section-top">
          <div className="section-title">
            <Stethoscope size={19} />
            <h2>Environment Doctor</h2>
          </div>
          {doc && (
            <Badge state={doc.ok ? 'healthy' : 'cooldown'}>
              {doc.ok ? `All required checks pass (${doc.platform} · ${doc.displayMode})` : 'Action required'}
            </Badge>
          )}
        </div>
        <p className="subtle">
          Checks Python <code>genenv</code>, generator dependencies, Playwright Chromium, bundled <code>captcha-mint</code>, Cloudflare Mail Worker sources, and Linux/Windows browser display capabilities.
        </p>

        <Button variant="primary" disabled={!!busy} onClick={()=>void diagnose()}>
          <Stethoscope size={16}/>{busy==='diagnose'?'Checking…':'Run all diagnostics'}
        </Button>
        {results&&<div role="status" className="button-row"><strong>{results.length?'Recommended fixes':'All diagnostics passed'}</strong>
          {!!results.length&&<ul>{results.map((fix,i)=><li key={i}>{fix}</li>)}</ul>}</div>}
        {!doc && error && (
          <div className="error-banner" role="alert">
            <AlertCircle size={16} />
            <span>{error}</span>
            <Button onClick={() => void reload()}>Try again</Button>
          </div>
        )}
        {!doc && !error && (
          <div className="loading">
            <Loader2 className="spin" /> Running environment checks…
          </div>
        )}

        {doc && (
          <>
            <div className="table-wrap" style={{ marginTop: 12 }}>
              <table>
                <thead>
                  <tr>
                    <th>Component</th>
                    <th>Status</th>
                    <th>Details</th>
                  </tr>
                </thead>
                <tbody>
                  {doc.checks.map(c => (
                    <tr key={c.id}>
                      <td>
                        <strong>{c.label}</strong>
                        {c.optional && <span className="muted text-xs" style={{ marginLeft: 6 }}>(optional)</span>}
                      </td>
                      <td>
                        <Badge state={c.ok ? 'healthy' : c.optional ? 'neutral' : 'error'}>
                          {c.ok ? 'Ready' : c.optional ? 'Optional' : 'Missing'}
                        </Badge>
                      </td>
                      <td className="cell-wrap">
                        <div>{c.detail}</div>
                        {!c.ok && c.fixHint && <small className="muted">{c.fixHint}</small>}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>

            <div className="form-actions" style={{ marginTop: 14 }}>
              <Button variant="primary" disabled={!!busy || !!repair?.running} onClick={() => void triggerRepair('all')}>
                {repair?.running ? <Loader2 size={14} className="spin" /> : <Wrench size={14} />}
                Prepare Python &amp; Chromium
              </Button>
              <Button disabled={!!busy || !!repair?.running} onClick={() => void triggerRepair('deps')}>Install Python Packages</Button>
              <Button disabled={!!busy || !!repair?.running} onClick={() => void triggerRepair('chromium')}>Install Chromium</Button>
              <Button disabled={!!busy} onClick={() => void reload()}>
                <RefreshCw size={14} /> Re-check
              </Button>
            </div>
          </>
        )}

        {repair && (repair.running || repair.output || repair.error) && (
          <div className={`dialog-note ${repair.running ? 'info' : repair.ok ? 'good' : 'error'}`} style={{ marginTop: 14 }}>
            {repair.running ? <Loader2 size={16} className="spin" /> : repair.ok ? <CheckCircle2 size={16} /> : <AlertCircle size={16} />}
            <div style={{ flex: 1 }}>
              <strong>{repair.running ? `Running "${repair.action}"…` : repair.ok ? `Setup "${repair.action}" completed` : `Setup "${repair.action}" failed`}</strong>
              {repair.output && <pre className="code-block" style={{ marginTop: 6, maxHeight: 180, overflow: 'auto' }}>{repair.output}</pre>}
              {repair.error && <p style={{ marginTop: 4 }}>{repair.error}</p>}
            </div>
          </div>
        )}
      </section>

      <section className="section-block form-section">
        <div className="section-top">
          <div className="section-title">
            <Sparkles size={19} />
            <h2>Client Sync — Kilo Reasoning Metadata</h2>
          </div>
          {kilo && (
            <Badge state={!kilo.found ? 'neutral' : kilo.needsSync ? 'cooldown' : 'healthy'}>
              {!kilo.found ? 'Kilo config not found' : kilo.needsSync ? `${kilo.modelsMissingFlag.length} missing reasoning flag` : 'All synced'}
            </Badge>
          )}
        </div>
        <p className="subtle">
          Auto-enables <code>"reasoning": true</code> and reasoning effort variants on PolyGate models inside <code>~/.config/kilo/kilo.jsonc</code> so reasoning UI &amp; effort controls unlock automatically (writes a timestamped backup before editing).
        </p>

        {kilo?.found ? (
          <>
            <div className="warp-stats" style={{ marginTop: 10 }}>
              <div><span>Config file</span><strong className="mono">{kilo.path}</strong></div>
              <div><span>Gateway providers</span><strong>{kilo.gatewayProviders.join(', ') || 'None'}</strong></div>
              <div><span>Models flagged</span><strong>{kilo.modelsFlagged} / {kilo.modelsTotal}</strong></div>
            </div>
            {kilo.modelsMissingFlag.length > 0 && (
              <p className="muted" style={{ marginTop: 8 }}>
                Missing flags: <code>{kilo.modelsMissingFlag.join(', ')}</code>
              </p>
            )}
            <div className="form-actions" style={{ marginTop: 12 }}>
              <Button variant="primary" disabled={!!busy || !kilo.needsSync} onClick={() => void syncKilo(false)}>
                Enable Reasoning Flags ({kilo.modelsMissingFlag.length})
              </Button>
              <Button disabled={!!busy} onClick={() => void syncKilo(true)}>Dry Run</Button>
              <Button disabled={!!busy} onClick={() => void reloadKilo()}><RefreshCw size={14} /> Re-scan</Button>
            </div>
          </>
        ) : (
          <div className="form-actions" style={{ marginTop: 12 }}>
            <Button disabled={!!busy} onClick={() => void reloadKilo()}><RefreshCw size={14} /> Check ~/.config/kilo/</Button>
          </div>
        )}
      </section>
    </div>
  );
}
