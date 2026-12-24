// Small pure helpers for the compact view, kept apart from the screen so they can be tested without a browser.
export type WarpState = 'disabled' | 'not_installed' | 'not_registered' | 'disconnected' | 'connecting' | 'connected' | 'error' | string;
export type ZaiMiniAvail = {
  ready?: number;
  total?: number;
  inFlightTotal?: number;
  models?: Record<string, { knownRemaining?: number; knownTotal?: number; availableOn?: number }>;
};
export type DeepaiMiniAvail = {
  ready?: number;
  total?: number;
  availableTheos?: number;
  totalTheos?: number;
  inFlightTotal?: number;
};
export type FreebuffMiniAvail = {
  ready?: number;
  total?: number;
  totalFreebucks?: number;
  totalDailyRemaining?: number;
  workspaceEnabled?: boolean;
  deviceWorkerRunning?: boolean;
};
export type MiniTargetPage =
  | 'Overview'
  | 'Models'
  | 'Providers'
  | 'Z.ai'
  | 'DeepAI'
  | 'QwenWork'
  | 'WorkBuddy'
  | 'Freebuff'
  | 'Proxies'
  | 'Relays'
  | 'WARP'
  | 'Psiphon'
  | 'Surfshark'
  | 'Tor'
  | 'Lantern'
  | 'URnetwork'
  | 'Mullvad'
  | 'Windscribe'
  | 'Routing'
  | 'Doctor'
  | 'Playground'
  | 'Requests'
  | 'Settings';

const MINI_TARGET_PAGES: readonly MiniTargetPage[] = [
  'Overview',
  'Models',
  'Providers',
  'Z.ai',
  'DeepAI',
  'QwenWork',
  'WorkBuddy',
  'Freebuff',
  'Proxies',
  'Relays',
  'WARP',
  'Psiphon',
  'Surfshark',
  'Tor',
  'Lantern',
  'URnetwork',
  'Mullvad',
  'Windscribe',
  'Routing',
  'Doctor',
  'Playground',
  'Requests',
  'Settings',
];

// How the WARP row names its state in a few words.
export function warpLabel(state: WarpState, busy: boolean): string {
  if (busy || state === 'connecting') return 'Connecting…';
  return state === 'connected' ? 'Connected' : state === 'not_installed' ? 'Helper missing' : 'Off';
}

// How Psiphon / Surfshark exit groups describe their live state in a compact row.
export function exitGroupLabel(info: { installed: boolean; running: boolean; live: number; busy?: string }, working: boolean): string {
  if (working || info.busy) return !info.running ? 'Connecting…' : 'Working…';
  if (!info.installed) return 'Helper missing';
  if (info.running) return info.live > 0 ? `${info.live} live` : 'Connecting…';
  return 'Off';
}

// Picks which managed exit control card should appear in compact mode.
export function activeManagedExit(
  routeId: string,
  routes: { id: string; enabled: boolean }[],
  cfg?: { warp?: { engine?: string }; psiphon?: { enabled?: boolean }; surfshark?: { enabled?: boolean } },
): 'warp' | 'psiphon' | 'surfshark' | null {
  if (routeId === 'psiphon' || routeId === 'surfshark') return routeId;
  if (routeId === 'warp' && cfg?.warp?.engine !== 'disabled') return 'warp';
  if (routes.some(r => r.id === 'warp') && cfg?.warp?.engine !== 'disabled') return 'warp';
  if (cfg?.psiphon?.enabled || routes.some(r => r.id === 'psiphon' && r.enabled)) return 'psiphon';
  if (cfg?.surfshark?.enabled || routes.some(r => r.id === 'surfshark' && r.enabled)) return 'surfshark';
  return null;
}

export function zaiQuotaSummary(avail?: ZaiMiniAvail | null): {
  ready: number;
  total: number;
  glm54Rem: number;
  glm54Tot: number;
  flashRem: number;
  flashTot: number;
  hasQuota: boolean;
} {
  const glm54 = avail?.models?.['GLM-5.4'];
  const flash = avail?.models?.['GLM-5.3-Flash'];
  const glm54Rem = Math.max(0, Number(glm54?.knownRemaining) || 0);
  const glm54Tot = Math.max(0, Number(glm54?.knownTotal) || 0);
  const flashRem = Math.max(0, Number(flash?.knownRemaining) || 0);
  const flashTot = Math.max(0, Number(flash?.knownTotal) || 0);
  return {
    ready: Math.max(0, Number(avail?.ready) || 0),
    total: Math.max(0, Number(avail?.total) || 0),
    glm54Rem,
    glm54Tot,
    flashRem,
    flashTot,
    hasQuota: glm54Tot > 0 || flashTot > 0,
  };
}

export function formatTokensCompact(n: number): string {
  const val = Math.max(0, Number(n) || 0);
  if (val >= 1e9) return `${(val / 1e9).toFixed(1)}B`;
  if (val >= 1e6) return `${(val / 1e6).toFixed(1)}M`;
  if (val >= 1e5) return `${Math.round(val / 1e3)}k`;
  if (val >= 1e3) return `${(val / 1e3).toFixed(1).replace(/\.0$/, '')}k`;
  return String(Math.round(val));
}

export function formatTheosCompact(n: number): string {
  const val = Math.max(0, Number(n) || 0);
  if (val >= 1e6) return `${(val / 1e6).toFixed(1)}M`;
  if (val >= 1e3) return `${(val / 1e3).toFixed(1).replace(/\.0$/, '')}k`;
  return String(Math.round(val * 100) / 100);
}

export function formatLatencyCompact(msVal: number): string {
  const val = Number(msVal) || 0;
  if (val <= 0) return '-';
  if (val >= 10000) return `${Math.round(val / 1000)}s`;
  if (val >= 1000) return `${(Math.round(val / 100) / 10).toFixed(1)}s`;
  return `${Math.round(val)}ms`;
}

export function issueTargetPage(page?: string): MiniTargetPage {
  const raw = String(page || '').trim().toLowerCase();
  if (!raw) return 'Overview';
  return MINI_TARGET_PAGES.find(p => p.toLowerCase() === raw) || 'Overview';
}

export function filterMiniLogs<T extends { status: number }>(logs: T[], onlyErrors: boolean, limit = 30): T[] {
  const cap = Math.max(1, limit);
  const rows = onlyErrors ? logs.filter(r => r.status >= 400) : logs;
  return rows.slice(0, cap);
}

// The compact window has room for one short sentence of an error; the full text stays in the tooltip and on the Routing page.
export function firstSentence(text: string, max = 110): string {
  const first = text.trim().split(/(?<=[.!?])\s+/)[0] || '';
  return first.length > max ? first.slice(0, max - 1).trimEnd() + '…' : first;
}
// A route in the dropdown, with its health when it is not simply fine ("Cloudflare WARP · Used up today").
export function routeOptionLabel(name: string, info?: { label: string; role?: string }): string {
  const note = info?.label && !/^(healthy|selected|active|ready|not tested)$/i.test(info.label) ? ` · ${info.label}` : '';
  return name + note;
}
// 24-hour clock with seconds: shorter than the 12-hour form, which matters in a narrow window.
export const clock = (ms: number): string => new Date(ms).toLocaleTimeString([], { hour12: false });
