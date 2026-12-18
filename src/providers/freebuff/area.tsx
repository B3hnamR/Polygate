import { PoolSidebar, PoolActions, PoolSwitch } from '../../pool-navigation';
import { useCallback, useEffect, useState } from 'react';
import { AlertCircle, ArrowLeft, Bot, ChevronRight, FolderCode, Loader2, Network, SlidersHorizontal, Sparkles, Terminal, Users } from 'lucide-react';
import { api } from '../../api';
import { FreebuffAccounts, type FreebuffDataResponse } from './accounts';
import { FreebuffToolsTab } from './tools';
import { useWorkspaceTab } from '../../workspace';
import { Button, tickWhileVisible, type Snapshot } from '../../ui';
import type { Notice } from '../../panels';
import { ModelsProtocolTab } from './models-protocol';
import { WorkspaceTab } from './workspace';
import { DeviceWorkerTab } from './device-worker';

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
