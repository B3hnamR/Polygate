import type { DeepaiAllowance } from '../../../shared/contracts/types';

export type PublicDeepaiAccount = {
  id: string;
  name: string;
  keyHint: string;
  isPro: boolean;
  enabled: boolean;
  group: string;
  addedAt: number;
  lastUsed: number;
  status: string;
  ready: boolean;
  degraded: boolean;
  inFlight: number;
  lastError: string;
  lastErrAt: number;
  failures: number;
  quotaUntil: number;
  machineId: string;
  machineFp: string;
  theos?: DeepaiAllowance;
  checkInAt: number;
  ackedAt: number;
  checkInLockedUntil: number;
  source: string;
};

export type PoolAvail = {
  total: number;
  enabled: number;
  ready: number;
  degraded: number;
  blocked: number;
  quotaExhausted: number;
  totalTheos: number;
  availableTheos?: number;
  totalGranted?: number;
  knownTheosAccounts?: number;
  withTheosAccounts?: number;
  nextRefreshAt?: number;
  inFlightTotal: number;
  lane: string;
};

export type DeepaiListResponse = {
  accounts: PublicDeepaiAccount[];
  pool: PoolAvail;
  settings?: any;
};

export type LoginStatus = {
  id: string;
  running: boolean;
  status: 'idle' | 'pending' | 'succeeded' | 'failed' | 'cancelled' | 'expired';
  authUrl?: string;
  redirectUri?: string;
  callbackListening?: boolean;
  error?: string;
};

export type AppStatus = {
  found: boolean;
  path?: string;
  username?: string;
  isPro?: boolean;
};

export type DeepaiRoutingStatus = {
  running: boolean;
  phase: 'idle' | 'download' | 'check' | 'done' | 'stopped' | 'error';
  sourcesTotal: number;
  sourcesDone: number;
  candidatesTotal: number;
  tested: number;
  clean: number;
  chatVerified?: number;
  nonProxyErrors: number;
  dirty: number;
  message: string;
  error?: string;
  startedAt: number;
  finishedAt: number;
  routeAttached: boolean;
  cleanCount: number;
  proxies: {
    url: string;
    proto: string;
    latencyMs: number;
    checkedAt: number;
    chatOk?: boolean;
    chatLatencyMs?: number;
    chatModel?: string;
    chatError?: string;
  }[];
};
