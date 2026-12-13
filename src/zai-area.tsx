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
  activeTab,
  onTabChange,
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
  activeTab?: ZaiTab;
  onTabChange?: (t: ZaiTab) => void;
}) {
  const [localTab, setLocalTab] = useState<ZaiTab>(initialTab);
  const tab = activeTab ?? localTab;
  const setTab = (t: ZaiTab) => {
    setLocalTab(t);
    onTabChange?.(t);
  };
  const provider = data.settings.providers.find(p => p.kind === 'zai');
  const enabled = !!provider?.enabled;

  return (
    <div className="embedded-area">
      {!enabled && (
        <div className="preset-banner">
          <div className="preset-copy">
            <strong>Z.ai provider is currently turned off</strong>
            <small>Generation and claims still run, but the pool will not serve gateway requests until enabled.</small>
          </div>
          {onEnable && (
            <div className="preset-actions">
              <Button variant="primary" disabled={enablePending} onClick={onEnable}>
                {enablePending ? 'Enabling…' : 'Enable Z.ai'}
              </Button>
            </div>
          )}
        </div>
      )}
      {tab === 'Accounts' && <ZaiAccounts enabled={enabled} onImported={onRefresh || onDiscover} />}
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
  );
}
