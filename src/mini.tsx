import { useEffect, useRef, useState } from 'react';
import {
  AlertCircle,
  Check,
  ChevronRight,
  Copy,
  Loader2,
  Maximize2,
  PanelTopClose,
  PanelTopOpen,
  Pause,
  Pin,
  PinOff,
  Play,
  Power,
  PowerOff,
  Terminal,
} from 'lucide-react';
import { api } from './api';
import { Badge, Logo, Select, usePoll, gatewayState, type Snapshot } from './ui';
import {
  activeManagedExit,
  clock,
  exitGroupLabel,
  filterMiniLogs,
  firstSentence,
  formatLatencyCompact,
  formatTheosCompact,
  formatTokensCompact,
  issueTargetPage,
  routeOptionLabel,
  warpLabel,
  zaiQuotaSummary,
  type DeepaiMiniAvail,
  type FreebuffMiniAvail,
  type MiniTargetPage,
  type ZaiMiniAvail,
} from './mini-logic';

type Metrics = { tokensPerSecond: number };
type WarpInfo = { state: string; busy: boolean; egress: null | { ip: string; colo: string }; progress?: { message: string }; lastError?: string };
type ExitGroupRegion = { region: string; state: string; exitIp?: string; location?: string; country?: string };
type ExitGroupInfo = {
  installed: boolean;
  problem: string;
  busy: string;
  lastError: string;
  running: boolean;
  live: number;
  config: { enabled: boolean; regions: string[] };
  keys?: { saved: boolean };
  regions: ExitGroupRegion[];
};

const HUD_KEY = 'polygate:mini:hud';
const shortModel = (id: string) => id.replace(/^[^/]+\//, '');

function readHudPref(): boolean {
  try {
    return localStorage.getItem(HUD_KEY) === '1';
  } catch {
    return false;
  }
}

// The compact portrait view of the Windows app: live telemetry, pools, exits, and request diagnostics beside your editor.
export function MiniView({
  data,
  base,
  apiKey,
  busy,
  copy,
  notice,
  zaiAvail,
  deepaiAvail,
  freebuffAvail,
  onToggle,
  onRoute,
  onRotate,
  onFull,
  onRefresh,
  pinned,
  onPin,
}: {
  data: Snapshot;
  base: string;
  apiKey: string;
  busy: boolean;
  copy: (value: string) => void;
  notice: (message: string, kind?: 'ok' | 'error') => void;
  zaiAvail?: ZaiMiniAvail | null;
  deepaiAvail?: DeepaiMiniAvail | null;
  freebuffAvail?: FreebuffMiniAvail | null;
  onToggle: () => void;
  onRoute: (id: string) => void;
  onRotate: (value: boolean) => void;
  onFull: (page?: MiniTargetPage) => void;
  onRefresh: () => void;
  pinned: boolean;
  onPin: (value: boolean) => void;
}) {
  const metrics = usePoll<Metrics>('/admin/metrics', 5000).data;
  const managedExit = activeManagedExit(data.settings.routeId, data.settings.routes, {
    ...data.settings,
    surfshark: data.surfsharkEnabled ? { enabled: true } : data.settings.surfshark,
  });
  const [switching,setSwitching]=useState('');
  const routeGeneration=useRef(0);
  useEffect(()=>()=>{routeGeneration.current++;},[]);
  async function switchRoute(id:string){
    if(!['warp','psiphon','surfshark','tor','lantern','urnetwork','mullvad','windscribe'].includes(id)){onRoute(id);return;}
    const generation=++routeGeneration.current;
    setWorking(true);
    try{
      const connected=async()=>{
        const status=await api('/admin/'+id+'/status');
        return (id==='psiphon'||id==='surfshark')?!!status.running:status.state==='connected';
      };
      if(!await connected()){
        if(generation!==routeGeneration.current)return;
        setSwitching(id);
        await api('/admin/'+id+'/connect',{});
        if(!await connected())throw new Error('Connection is not ready. Your previous route is still selected.');
      }
      if(generation===routeGeneration.current)onRoute(id);
    }catch(error){notice(error instanceof Error?error.message:'Could not connect','error');}
    finally{setWorking(false);setSwitching('');}
  }
  const [working, setWorking] = useState(false);
  const warpPoll = usePoll<WarpInfo>('/admin/warp/status', working ? 2000 : 6000, managedExit === 'warp');
  const psiphonPoll = usePoll<ExitGroupInfo>('/admin/psiphon/status', working ? 2000 : 6000, managedExit === 'psiphon');
  const surfsharkPoll = usePoll<ExitGroupInfo>('/admin/surfshark/status', working ? 2000 : 6000, managedExit === 'surfshark');

  const [hud, setHud] = useState<boolean>(readHudPref);
  const [onlyErrors, setOnlyErrors] = useState(false);
  const [expanded, setExpanded] = useState('');
  const [copiedTag, setCopiedTag] = useState<'' | 'base' | 'key'>('');
  const copyTimer = useRef<ReturnType<typeof setTimeout> | null>(null);

  const warp = warpPoll.data;
  const psiphon = psiphonPoll.data;
  const surfshark = surfsharkPoll.data;

  // The route in use stays in the list even when it has been switched off, so it shows its name and not a raw id.
  const routes = data.settings.routes.filter(r => r.enabled || r.id === data.settings.routeId);
  const activeRoute = routes.find(r => r.id === data.settings.routeId);
  const { total, success, latency } = data.stats;
  const rate = total ? Math.round((100 * success) / total) : null;
  const online = data.settings.enabled;
  const gs = gatewayState(data);
  const hasProvider=data.settings.providers.some(p=>p.enabled);
  const inFlight = (data.queue?.active || 0) + (data.queue?.waiting || 0);
  const errCount = data.logs.filter(r => r.status >= 400).length;
  const visibleLogs = filterMiniLogs(data.logs, onlyErrors, 30);

  const zaiEnabled = data.settings.providers.some(p => p.kind === 'zai' && p.enabled) || (zaiAvail?.total ?? 0) > 0;
  const deepaiEnabled = data.settings.providers.some(p => p.kind === 'deepai' && p.enabled) || (deepaiAvail?.total ?? 0) > 0;
  const freebuffEnabled = data.settings.providers.some(p => p.kind === 'freebuff' && p.enabled) || (freebuffAvail?.total ?? 0) > 0;
  const zaiSum = zaiQuotaSummary(zaiAvail);
  const dReady = Math.max(0, Number(deepaiAvail?.ready) || 0);
  const dTotal = Math.max(0, Number(deepaiAvail?.total) || 0);
  const fbReady = Math.max(0, Number(freebuffAvail?.ready) || 0);
  const fbTotal = Math.max(0, Number(freebuffAvail?.total) || 0);
  const extras = (['QwenWork', 'WorkBuddy'] as const).filter(name => {
    const kind = name.toLowerCase();
    const total = name === 'WorkBuddy' ? (data.poolCounts?.workbuddyTotal ?? 0) : (data.poolCounts?.qwenTotal ?? 0);
    return data.settings.providers.some(p => p.kind === kind && p.enabled) || total > 0;
  });
  const poolCardsCount = extras.length + (zaiEnabled ? 1 : 0) + (deepaiEnabled ? 1 : 0) + (freebuffEnabled ? 1 : 0);
  const routeNote = switching ? 'Connecting to ' + switching + '…' : !hud && !data.settings.rotate ? 'Managed routes connect before switching.' : '';

  useEffect(() => () => { if (copyTimer.current) clearTimeout(copyTimer.current); }, []);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.defaultPrevented) return;
      const t = e.target as HTMLElement | null;
      if (t && t.closest('input, textarea, select, [contenteditable="true"], [role="listbox"]')) return;
      if (e.key === 'Escape' && expanded) {
        setExpanded('');
        return;
      }
      if ((e.ctrlKey || e.metaKey) && !e.shiftKey && !e.altKey && e.key.toLowerCase() === 'p') {
        e.preventDefault();
        if (!busy) onToggle();
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [expanded, busy, onToggle]);

  function toggleHud() {
    const next = !hud;
    setHud(next);
    try { localStorage.setItem(HUD_KEY, next ? '1' : '0'); } catch {}
  }

  function copyWithFeedback(tag: 'base' | 'key', value: string) {
    copy(value);
    setCopiedTag(tag);
    if (copyTimer.current) clearTimeout(copyTimer.current);
    copyTimer.current = setTimeout(() => setCopiedTag(''), 1600);
  }

  async function toggleManagedExit(kind: 'warp' | 'psiphon' | 'surfshark', isConnected: boolean) {
    const label = kind === 'warp' ? 'WARP' : kind === 'psiphon' ? 'Psiphon' : 'Surfshark';
    setWorking(true);
    try {
      await api(`/admin/${kind}/${isConnected ? 'disconnect' : 'connect'}`, {});
      notice(isConnected ? `${label} disconnected` : `${label} connected`);
    } catch (e: any) {
      notice(firstSentence(e?.message || `${label} could not change`, 160), 'error');
    } finally {
      setWorking(false);
      if (kind === 'warp') void warpPoll.reload();
      if (kind === 'psiphon') void psiphonPoll.reload();
      if (kind === 'surfshark') void surfsharkPoll.reload();
      onRefresh();
    }
  }

  function renderExitRow() {
    if (managedExit === 'warp' && warp && warp.state !== 'disabled') {
      const connected = warp.state === 'connected';
      const connecting = working || !!warp.busy;
      return <div className="mini-exit">
        <div className="mini-line">
          <span className="subtle">WARP</span>
          <strong className={connected ? 'good' : ''}>{warpLabel(warp.state, connecting)}</strong>
          <span className="toolbar-spacer" />
          {warp.state !== 'not_installed'
            ? <button type="button" className="mini-button mini-inline-btn" disabled={connecting} onClick={() => void toggleManagedExit('warp', connected)}>
                {connecting ? <Loader2 size={13} className="spin" /> : connected ? <PowerOff size={13} /> : <Power size={13} />}
                {connecting ? 'Wait…' : connected ? 'Disconnect' : 'Connect'}
              </button>
            : <button type="button" className="mini-chip" onClick={() => onFull('WARP')}>Setup <ChevronRight size={12} /></button>}
        </div>
        {connected && warp.egress && <div className="mini-route"><span className="subtle">Exit</span><strong className="mono">{warp.egress.colo} · {warp.egress.ip}</strong></div>}
        {connecting && warp.progress?.message && <p className="subtle mini-note">{warp.progress.message}</p>}
        {!connecting && !connected && warp.lastError && <p className="mini-warn" title={warp.lastError}>{firstSentence(warp.lastError)}</p>}
      </div>;
    }

    if (managedExit === 'psiphon' && psiphon) {
      const connecting = working || !!psiphon.busy || (!psiphon.running && psiphon.regions?.some(r => r.state === 'starting'));
      const readyRegions = psiphon.regions?.filter(r => r.state === 'ready') || [];
      const canToggle = (psiphon.running || !!psiphon.config?.enabled) && psiphon.installed && (psiphon.config?.regions?.length || 0) > 0;
      const err = psiphon.problem || psiphon.lastError;
      return <div className="mini-exit">
        <div className="mini-line">
          <span className="subtle">Psiphon</span>
          <strong className={psiphon.running && psiphon.live > 0 ? 'good' : ''}>{exitGroupLabel(psiphon, working)}</strong>
          <span className="toolbar-spacer" />
          {canToggle
            ? <button type="button" className="mini-button mini-inline-btn" disabled={connecting} onClick={() => void toggleManagedExit('psiphon', psiphon.running)}>
                {connecting ? <Loader2 size={13} className="spin" /> : psiphon.running ? <PowerOff size={13} /> : <Power size={13} />}
                {connecting ? 'Wait…' : psiphon.running ? 'Disconnect' : 'Connect'}
              </button>
            : <button type="button" className="mini-chip" onClick={() => onFull('Psiphon')}>Setup <ChevronRight size={12} /></button>}
        </div>
        {psiphon.running && readyRegions.length > 0 && <div className="mini-route">
          <span className="subtle">Exits</span>
          <strong className="mono">{readyRegions[0].region}{readyRegions[0].exitIp ? ` · ${readyRegions[0].exitIp}` : ''}{readyRegions.length > 1 ? ` (+${readyRegions.length - 1})` : ''}</strong>
        </div>}
        {!connecting && err && <p className="mini-warn" title={err}>{firstSentence(err)}</p>}
      </div>;
    }

    if (managedExit === 'surfshark' && surfshark) {
      const connecting = working || !!surfshark.busy;
      const readyRegions = surfshark.regions?.filter(r => r.state === 'ready') || [];
      const canToggle = (surfshark.running || !!surfshark.config?.enabled) && surfshark.installed && !!surfshark.keys?.saved && (surfshark.config?.regions?.length || 0) > 0;
      const err = surfshark.problem || surfshark.lastError;
      return <div className="mini-exit">
        <div className="mini-line">
          <span className="subtle">Surfshark</span>
          <strong className={surfshark.running && surfshark.live > 0 ? 'good' : ''}>{exitGroupLabel(surfshark, working)}</strong>
          <span className="toolbar-spacer" />
          {canToggle
            ? <button type="button" className="mini-button mini-inline-btn" disabled={connecting} onClick={() => void toggleManagedExit('surfshark', surfshark.running)}>
                {connecting ? <Loader2 size={13} className="spin" /> : surfshark.running ? <PowerOff size={13} /> : <Power size={13} />}
                {connecting ? 'Wait…' : surfshark.running ? 'Disconnect' : 'Connect'}
              </button>
            : <button type="button" className="mini-chip" onClick={() => onFull('Surfshark')}>Setup <ChevronRight size={12} /></button>}
        </div>
        {surfshark.running && readyRegions.length > 0 && <div className="mini-route">
          <span className="subtle">Exits</span>
          <strong className="mono">{readyRegions[0].location || readyRegions[0].region}{readyRegions[0].exitIp ? ` · ${readyRegions[0].exitIp}` : ''}{readyRegions.length > 1 ? ` (+${readyRegions.length - 1})` : ''}</strong>
        </div>}
        {!connecting && err && <p className="mini-warn" title={err}>{firstSentence(err)}</p>}
      </div>;
    }

    return null;
  }

  return <div className="mini">
    <header className="mini-head">
      <Logo size={20} />
      <strong>Polygate</strong>
      {inFlight > 0 && <span className="mini-live" title={`${data.queue.active} active, ${data.queue.waiting} waiting`}><i aria-hidden="true" />{data.queue.active}{data.queue.waiting ? `+${data.queue.waiting}` : ''} live</span>}
      <span className="toolbar-spacer" />
      <button type="button" className={`icon-button${hud ? ' on' : ''}`} aria-pressed={hud} aria-label={hud ? 'Expand route controls' : 'Collapse route controls (slim HUD)'} title={hud ? 'Expand route controls' : 'Slim HUD (collapse route controls)'} onClick={toggleHud}>
        {hud ? <PanelTopOpen size={15} /> : <PanelTopClose size={15} />}
      </button>
      <button type="button" className={`icon-button${pinned ? ' on' : ''}`} aria-pressed={pinned} aria-label="Keep on top of other windows" title={pinned ? 'Kept on top of other windows: click to let it go behind' : 'Keep on top of other windows'} onClick={() => onPin(!pinned)}>
        {pinned ? <Pin size={15} /> : <PinOff size={15} />}
      </button>
      <button type="button" className="icon-button" aria-label="Open the full window" title="Back to the full window (Ctrl+Shift+M)" onClick={() => onFull()}>
        <Maximize2 size={15} />
      </button>
    </header>

    <section className="mini-card" aria-label="Gateway status">
      <div className="mini-line">
        {gs.state!=='attention'&&<Badge state={gs.badge}>{gs.label}</Badge>}
        {hud && <span className="mini-route-chip" title={data.settings.rotate ? 'Route rotation active' : activeRoute?.name || data.settings.routeId}>
          {data.settings.rotate ? `Rotating · ${data.spread?.length || routes.length}` : activeRoute?.name || data.settings.routeId}
        </span>}
        <span className="toolbar-spacer" />
        <button type="button" className="mini-button mini-inline-btn" disabled={busy} title={online ? 'Pause gateway (Ctrl+P)' : 'Resume gateway (Ctrl+P)'} onClick={onToggle}>
          {online ? <Pause size={13} /> : <Play size={13} />}
          {online ? 'Pause' : 'Resume'}
        </button>
      </div>

      {!hud && <div className="mini-field">
        <div className="mini-field-head">
          <span className="subtle">Route</span>
          {routes.length > 1 && <button type="button" className={`mini-chip-toggle${data.settings.rotate ? ' on' : ''}`} aria-pressed={!!data.settings.rotate} disabled={busy||working} onClick={() => onRotate(!data.settings.rotate)}>
            {data.settings.rotate ? 'Rotate on' : 'Rotate off'}
          </button>}
        </div>
        {data.settings.rotate
          ? <div className="mini-rotate-box">
              <span>Rotating across {data.spread?.length || routes.length} exits</span>
              <button type="button" className="mini-chip" onClick={() => onFull('Routing')}>Routing <ChevronRight size={12} /></button>
            </div>
          : <Select disabled={busy || working} aria-label="Route for requests" value={data.settings.routeId} onChange={id => void switchRoute(id)}>
              {routes.map(r => <option key={r.id} value={r.id}>{routeOptionLabel(r.name, data.routeInfo?.[r.id])}</option>)}
            </Select>}
      </div>}

      {routeNote && <small className="subtle">{routeNote}</small>}
      {!hud && renderExitRow()}

      {gs.state === 'attention' && <button type="button" className="mini-warn-btn" onClick={() => onFull(issueTargetPage(data.ready.issues[0]?.page))} title="Open the affected page in full view">
        <AlertCircle size={13} />
        <span>{firstSentence(data.ready.issues[0]?.message || 'No model or route can answer right now.', 130)}</span>
        <ChevronRight size={13} />
      </button>}
    </section>

    {poolCardsCount > 0 && <section className={`mini-pools${poolCardsCount === 1 ? ' single' : ''}`} aria-label="Account pools">
      {extras.map(name => {
        const ready = (name === 'WorkBuddy' ? data.poolCounts?.workbuddy : data.poolCounts?.qwenwork) ?? 0;
        const total = (name === 'WorkBuddy' ? data.poolCounts?.workbuddyTotal : data.poolCounts?.qwenTotal) ?? 0;
        const tone = ready > 0 ? 'good' : total > 0 ? 'warn' : 'neutral';
        return <button type="button" className="mini-pool-card" key={name} onClick={() => onFull(name)}>
          <div className="mini-pool-top"><strong>{name}</strong><span className={`mini-pool-count ${tone}`}>{total > 0 ? `${ready}/${total}` : '0'}</span></div>
        </button>;
      })}
      {zaiEnabled && <button type="button" className="mini-pool-card" onClick={() => onFull('Z.ai')} title="Open Z.ai accounts & quotas in full window">
        <div className="mini-pool-top">
          <strong>Z.ai</strong>
          <span className={`mini-pool-count ${zaiSum.ready > 0 ? 'good' : zaiSum.total > 0 ? 'warn' : 'neutral'}`}>
            {zaiSum.total > 0 ? `${zaiSum.ready}/${zaiSum.total}` : '0'}
          </span>
        </div>
        <span className="mini-pool-sub mono">
          {zaiSum.hasQuota ? `5.4 ${formatTokensCompact(zaiSum.glm54Rem)} · F ${formatTokensCompact(zaiSum.flashRem)}` : zaiSum.total > 0 ? `${zaiSum.total} saved` : 'Open Z.ai'}
        </span>
      </button>}
      {deepaiEnabled && <button type="button" className="mini-pool-card" onClick={() => onFull('DeepAI')} title="Open DeepAI accounts & Theos in full window">
        <div className="mini-pool-top">
          <strong>DeepAI</strong>
          <span className={`mini-pool-count ${dReady > 0 ? 'good' : dTotal > 0 ? 'warn' : 'neutral'}`}>
            {dTotal > 0 ? `${dReady}/${dTotal}` : '0'}
          </span>
        </div>
        <span className="mini-pool-sub mono">
          {dTotal > 0 ? `${formatTheosCompact(deepaiAvail?.availableTheos ?? 0)} Theos` : 'Open DeepAI'}
        </span>
      </button>}
      {freebuffEnabled && <button type="button" className="mini-pool-card" onClick={() => onFull('Freebuff')} title="Open Freebuff accounts & economy in full window">
        <div className="mini-pool-top">
          <strong>Freebuff</strong>
          <span className={`mini-pool-count ${fbReady > 0 ? 'good' : fbTotal > 0 ? 'warn' : 'neutral'}`}>
            {fbTotal > 0 ? `${fbReady}/${fbTotal}` : '0'}
          </span>
        </div>
        <span className="mini-pool-sub mono">
          {fbTotal > 0 ? `${Math.round(freebuffAvail?.totalFreebucks ?? 0)} FB` : 'Open Freebuff'}
        </span>
      </button>}
    </section>}

    <section className="mini-stats" aria-label="Last 24 hours">
      <div className="mini-stat" tabIndex={0} title="Total requests"><span>Reqs</span><strong>{total.toLocaleString()}</strong></div>
      <div className="mini-stat" tabIndex={0} title="Successful requests"><span>OK</span><strong className={rate === null ? '' : rate >= 90 ? 'good' : rate >= 70 ? 'warn' : 'bad'}>{rate === null ? '-' : `${rate}%`}</strong></div>
      <div className="mini-stat" tabIndex={0} title="Average response time"><span>Avg</span><strong>{formatLatencyCompact(latency)}</strong></div>
      <div className="mini-stat" tabIndex={0} title={metrics?.tokensPerSecond ? `${metrics.tokensPerSecond} tokens per second` : 'Tokens generated per second'}><span>Speed</span><strong>{metrics?.tokensPerSecond ? `${metrics.tokensPerSecond}/s` : '-'}</strong></div>
    </section>

    <section className="mini-recent" aria-label="Recent requests">
      <div className="mini-recent-head">
        <h2>Recent</h2>
        <div className="mini-seg" role="group" aria-label="Filter recent requests">
          <button type="button" className={!onlyErrors ? 'on' : ''} onClick={() => setOnlyErrors(false)}>All</button>
          <button type="button" className={onlyErrors ? 'on' : ''} onClick={() => setOnlyErrors(true)}>Errors{errCount > 0 ? ` (${errCount})` : ''}</button>
        </div>
        <span className="toolbar-spacer" />
        <button type="button" className="mini-link" onClick={() => onFull('Requests')}>View all</button>
      </div>
      {visibleLogs.length ? <ul>
        {visibleLogs.map(r => {
          const isOpen = expanded === r.id;
          return <li key={r.id}>
            <button type="button" className={`mini-req-row${isOpen ? ' open' : ''}`} aria-expanded={isOpen} title={`${r.model}${r.error ? ' · ' + r.error : ''}`} onClick={() => setExpanded(isOpen ? '' : r.id)}>
              <span className="mono subtle">{clock(r.time)}</span>
              <span className="mini-model">{shortModel(r.model)}</span>
              <span className={`mini-result ${r.status < 400 ? 'ok' : 'bad'}`}>{r.status < 400 ? 'OK' : r.status}</span>
              <span className="mono subtle mini-dur">{formatLatencyCompact(r.ms)}</span>
            </button>
            {isOpen && <div className="mini-req-detail">
              <div className="mini-req-meta">
                <span><small>Model</small><strong className="mono">{r.model}</strong></span>
                <span><small>Route</small><strong>{r.route || 'direct'} · {r.protocol}</strong></span>
                {r.provider && <span><small>Provider</small><strong>{r.provider}</strong></span>}
                {((r.input || 0) > 0 || (r.output || 0) > 0) && <span><small>Tokens</small><strong className="mono">{formatTokensCompact(r.input)} in · {formatTokensCompact(r.output)} out</strong></span>}
              </div>
              {r.error && <p className="mini-req-err">{r.error}</p>}
              {(r.error || r.hasDetail) && <div className="mini-req-actions">
                {r.error && <button type="button" className="mini-chip" onClick={() => copy(r.error)}><Copy size={11} />Copy error</button>}
                {r.hasDetail && <button type="button" className="mini-chip" onClick={() => onFull('Requests')}>Inspect <ChevronRight size={11} /></button>}
              </div>}
            </div>}
          </li>;
        })}
      </ul> : <p className="subtle mini-empty">{onlyErrors && data.logs.length > 0 ? 'No failed requests in recent history.' : 'Requests from your tools appear here.'}</p>}
    </section>

    <footer className="mini-foot">
      <button type="button" className="mini-button" title="Copy the base URL" onClick={() => copyWithFeedback('base', base)}>
        {copiedTag === 'base' ? <Check size={13} /> : <Copy size={13} />}
        {copiedTag === 'base' ? 'Copied' : 'Base URL'}
      </button>
      <button type="button" className="mini-button" title="Copy the client API key" disabled={!apiKey} onClick={() => copyWithFeedback('key', apiKey)}>
        {copiedTag === 'key' ? <Check size={13} /> : <Copy size={13} />}
        {copiedTag === 'key' ? 'Copied' : 'API key'}
      </button>
      <button type="button" className="mini-button mini-foot-play" title={hasProvider?'Open Playground in full window':'Choose a provider to get started'} onClick={() => onFull(hasProvider?'Playground':'Providers')}>
        <Terminal size={13} />
        {hasProvider?'Playground':'Providers'}
      </button>
    </footer>
  </div>;
}
