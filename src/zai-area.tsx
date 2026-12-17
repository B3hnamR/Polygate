import {PoolSidebar,PoolActions,PoolSwitch} from './pool-navigation';
import {useWorkspaceTab} from './workspace';
import { useState } from 'react';
import { ArrowLeft, Bot, ChevronRight, Gift, Globe, Mail, SlidersHorizontal, Stethoscope, Users, Workflow, Wrench } from 'lucide-react';
import { ZaiAccounts } from './zai-accounts';
import { ZaiGeneratorPage } from './zai-generator';
import { ZaiMailPage } from './zai-mail';
import { ZaiClaimsPage } from './zai-claims';
import { ZaiReasoningSettings } from './zai-reasoning';
import { ZaiSignupProxyBar, type Notice } from './panels';
import { Button, usePoll, type Snapshot } from './ui';

export type ZaiTab =
  | 'Accounts'
  | 'Inference'
  | 'Manual signup'
  | 'Auto Generate'
  | 'Email setup'
  | 'Proxy filter'
  | 'Batch claims';

export const ZAI_TABS: { name: ZaiTab; group: 'Pool' | 'Generation' | 'Setup'; icon: any; blurb: string }[] = [
  { name: 'Accounts', group: 'Pool', icon: Users, blurb: 'Your pooled Z.ai accounts, their plans, quotas, and routing.' },
  { name: 'Inference', group: 'Pool', icon: SlidersHorizontal, blurb: 'GLM-5.4 reasoning policy, optional guidance, and upstream read timing.' },
  { name: 'Manual signup', group: 'Generation', icon: Wrench, blurb: 'Run a supervised signup with proxies, in-app captcha cards, captcha mint, or AI Judge.' },
  { name: 'Auto Generate', group: 'Generation', icon: Bot, blurb: 'Goal-driven generation with concurrency, failure limits, and in-app captcha cards.' },
  { name: 'Email setup', group: 'Setup', icon: Mail, blurb: 'Connect a Cloudflare domain to the verification inbox.' },
  { name: 'Proxy filter', group: 'Setup', icon: Globe, blurb: 'Fetch, verify, and reserve signup proxies with the AutoZCoder pool.' },
  { name: 'Batch claims', group: 'Setup', icon: Gift, blurb: 'Claim Start Plan and Global/Weekend Build cards across the pool.' },
];
const TABS = ZAI_TABS;
const ZAI_GROUPS: ('Pool' | 'Generation' | 'Setup')[] = ['Pool', 'Generation', 'Setup'];

/**
 * The Z.ai area: one full page that owns every Z.ai-specific screen, entered
 * from Providers and left with a single back button. Everything that is only
 * meaningful for Z.ai lives here instead of in the global sidebar.
 */
export function ZaiArea({
  data,
  notice,
  onBack,
  onDiscover,
  onRefresh,
  onEnable,
  enablePending = false,
  goDoctor,
  goRouting,
  initialTab = 'Accounts',
}: {
  data: Snapshot;
  notice: Notice;
  onBack: () => void;
  onDiscover: () => void;
  onRefresh?: () => void;
  onEnable?: () => void;
  enablePending?: boolean;
  goDoctor: () => void;
  goRouting?: () => void;
  initialTab?: ZaiTab;
}) {
  const [tab, setTab] = useWorkspaceTab('zai-tab',initialTab,TABS);
  const cardsPoll = usePoll<{ count?: number; counts?: { manual?: number; autogen?: number } }>('/admin/zai/captcha-cards', 5000);
  const manualWaiting = cardsPoll.data?.counts?.manual || 0;
  const autogenWaiting = cardsPoll.data?.counts?.autogen || 0;
  const provider = data.settings.providers.find(p => p.kind === 'zai');
  const enabled = !!provider?.enabled;
  const active = TABS.find(t => t.name === tab) || TABS[0];

  return (
    <div className="app-shell zai-shell">
      <PoolSidebar>
        <div className="brand zai-brand"><PoolSwitch/>
          <div className="brand-mark"><Bot size={30} /></div>
          <span>Z.ai<small>ZCode gateway</small></span>
        </div>
        <button type="button" className="nav-agent nav-back" onClick={onBack} title="Leave the Z.ai workspace" aria-label="Back to Polygate">
          <ArrowLeft size={18} /><span>Polygate<small>Back to the gateway</small></span>
        </button>
        <nav aria-label="Z.ai">
          {ZAI_GROUPS.map(group => (
            <div key={group} className="zai-nav-group">
              <div className="zai-nav-label">{group}</div>
              {TABS.filter(t => t.group === group).map(t => (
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
                  {t.name === 'Manual signup' && manualWaiting > 0 && <span className="zai-nav-badge" title={`${manualWaiting} waiting captcha`}>{manualWaiting}</span>}
                  {t.name === 'Auto Generate' && autogenWaiting > 0 && <span className="zai-nav-badge" title={`${autogenWaiting} waiting captcha`}>{autogenWaiting}</span>}
                </button>
              ))}
            </div>
          ))}
        </nav>
        <div className="sidebar-bottom">
          {goRouting && <button type="button" className="nav-item" title="Routing" aria-label="Routing" onClick={goRouting}><Workflow size={18} />Routing</button>}
          <button type="button" className="nav-item" title="Doctor" aria-label="Doctor" onClick={goDoctor}><Stethoscope size={18} />Doctor</button>
          <PoolActions/><div className="local-status">
            <span className={`status-dot ${enabled ? 'online' : ''}`} />
            <span>{enabled ? 'Provider enabled' : 'Provider off'}<small>{data.settings.providers.find(p => p.kind === 'zai')?.name || 'Z.ai (ZCode)'}</small></span>
          </div>
        </div>
      </PoolSidebar>

      <main>
        <header className="page-header">
          <div>
            <div className="breadcrumb">Polygate <ChevronRight size={13} /> Z.ai</div>
            <h1>{tab}</h1>
            <p>{active.blurb}</p>
          </div>
        </header>
        <div className="page-content">
          {!enabled && (
            <div className="dialog-note info" style={{ marginBottom: 14 }}>
              <Bot size={16} />
              <p style={{ flex: 1 }}>The Z.ai provider is turned off. Generation and claims still run, but the pool will not serve gateway requests until enabled.</p>
              {onEnable && <Button variant="primary" disabled={enablePending} onClick={onEnable}>{enablePending ? 'Enabling…' : 'Enable Z.ai'}</Button>}
            </div>
          )}
          {tab === 'Accounts' && <ZaiAccounts enabled={enabled} onImported={()=>{onRefresh?.();if(enabled)onDiscover?.();}} />}
          {tab === 'Inference' && <ZaiReasoningSettings />}
          {tab === 'Manual signup' && (
            <ZaiGeneratorPage mode="manual" notice={notice} go={p => (p === 'Doctor' ? goDoctor() : p === 'Email setup' ? setTab('Email setup') : onBack())} />
          )}
          {tab === 'Auto Generate' && (
            <ZaiGeneratorPage mode="autogen" notice={notice} go={p => (p === 'Doctor' ? goDoctor() : p === 'Email setup' ? setTab('Email setup') : onBack())} />
          )}
          {tab === 'Email setup' && <ZaiMailPage notice={notice} />}
          {tab === 'Proxy filter' && <section className="section-block form-section"><ZaiSignupProxyBar notice={notice} standalone /></section>}
          {tab === 'Batch claims' && <ZaiClaimsPage notice={notice} />}
        </div>
      </main>
    </div>
  );
}
