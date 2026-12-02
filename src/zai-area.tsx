import { useState } from 'react';
import { ArrowLeft, Bot, Gift, Mail, Users, Wrench } from 'lucide-react';
import { ZaiAccounts } from './zai-accounts';
import { ZaiGeneratorPage } from './zai-generator';
import { ZaiMailPage } from './zai-mail';
import { ZaiClaimsPage } from './zai-claims';
import type { Notice } from './panels';
import type { Snapshot } from './ui';

export type ZaiTab = 'Accounts' | 'Manual signup' | 'Auto Generate' | 'Email setup' | 'Batch claims';

const TABS: { name: ZaiTab; icon: any; blurb: string }[] = [
  { name: 'Accounts', icon: Users, blurb: 'Your pooled Z.ai accounts, their plans, quotas, and routing.' },
  { name: 'Manual signup', icon: Wrench, blurb: 'Run a supervised signup with proxies, captcha mint, and AI Judge.' },
  { name: 'Auto Generate', icon: Bot, blurb: 'Goal-driven generation with concurrency, failure limits, and restart recovery.' },
  { name: 'Email setup', icon: Mail, blurb: 'Connect a Cloudflare domain to the verification inbox.' },
  { name: 'Batch claims', icon: Gift, blurb: 'Claim Start Plan and Global/Weekend Build cards across the pool.' },
];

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
  goDoctor,
  initialTab = 'Accounts',
}: {
  data: Snapshot;
  notice: Notice;
  onBack: () => void;
  onDiscover: () => void;
  goDoctor: () => void;
  initialTab?: ZaiTab;
}) {
  const [tab, setTab] = useState<ZaiTab>(initialTab);
  const provider = data.settings.providers.find(p => p.kind === 'zai');
  const enabled = !!provider?.enabled;
  const active = TABS.find(t => t.name === tab) || TABS[0];

  return (
    <div className="zai-area">
      <div className="zai-area-head">
        <button type="button" className="back-button" onClick={onBack}>
          <ArrowLeft size={16} /> Back
        </button>
        <div>
          <h2>Z.ai (ZCode)</h2>
          <p className="subtle">{active.blurb}</p>
        </div>
      </div>

      <div className="seg zai-area-tabs" role="tablist" aria-label="Z.ai sections">
        {TABS.map(t => (
          <button
            key={t.name}
            type="button"
            role="tab"
            aria-selected={tab === t.name}
            className={tab === t.name ? 'on' : ''}
            onClick={() => setTab(t.name)}
          >
            <t.icon size={15} /> {t.name}
          </button>
        ))}
      </div>

      {!enabled && tab !== 'Accounts' && (
        <p className="subtle">The Z.ai provider is turned off. Generation and claims still run, but the pool will not serve requests.</p>
      )}

      {tab === 'Accounts' && <ZaiAccounts enabled={enabled} onImported={onDiscover} />}
      {tab === 'Manual signup' && (
        <ZaiGeneratorPage mode="manual" notice={notice} go={p => (p === 'Doctor' ? goDoctor() : p === 'Email setup' ? setTab('Email setup') : onBack())} />
      )}
      {tab === 'Auto Generate' && (
        <ZaiGeneratorPage mode="autogen" notice={notice} go={p => (p === 'Doctor' ? goDoctor() : p === 'Email setup' ? setTab('Email setup') : onBack())} />
      )}
      {tab === 'Email setup' && <ZaiMailPage notice={notice} />}
      {tab === 'Batch claims' && <ZaiClaimsPage notice={notice} />}
    </div>
  );
}
