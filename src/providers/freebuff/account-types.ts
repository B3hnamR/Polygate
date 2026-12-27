export type PublicFreebuffAccount = {
  id: string;
  name: string;
  kind: 'cookie' | 'bearer';
  tokenHint: string;
  enabled: boolean;
  addedAt: number;
  lastUsed: number;
  status: string;
  lastError: string;
  lastErrAt: number;
  userId?: string;
  email: string;
  accessTier: string;
  countryCode: string;
  freebucksBalance: number | null;
  dailyRemaining: number | null;
  dailyLimit: number | null;
  dailyResetAt: string;
  freebucks?: {
    daily?: { limit: number; spent: number; remaining: number; streakBonus?: number; resetAt?: string; note?: string };
    wallet?: { balance: number; monthlyBonus?: number; nextBonusAt?: string };
    monthlyAllowance?: { limitUsd: number; spentUsd: number; remainingUsd: number; resetAt?: string };
    prices?: Record<string, number>;
  } | null;
  subscription?: {
    tierId?: string;
    displayName?: string;
    active?: boolean;
    usage?: {
      dayUsed: number;
      dayLimit: number;
      fiveDayUsed: number;
      fiveDayLimit: number;
      monthUsed: number;
      monthLimit: number;
      dayPremiumUsed: number;
      dayPremiumLimit: number;
      dayResetAt?: string;
      periodEndsAt?: string;
    };
  } | null;
  streak?: {
    streak: number;
    todayUsed: boolean;
    todayCredited?: boolean | null;
    freebucksDailyBonus?: number | null;
    nextResetAt?: string;
    timeZone?: string;
  } | null;
  cloudTurns?: {
    enabled: boolean;
    arm: string | null;
  } | null;
  sessionStatus: string;
  instanceId: string;
  expiresAt: string;
  checkedAt: number;
  rateLimitsByModel?: Record<string, any> | null;
  hasOauthSession?: boolean;
  healthScore: number;
  circuitState: 'closed' | 'open' | 'half_open';
  cooldownUntil: number | null;
  cooldownSeconds: number | null;
  trips: number;
  breakerReason: string;
  lastOkAt: number;
};

export type FreebuffLoginSnapshot = {
  state: 'idle' | 'starting' | 'awaiting_user' | 'done' | 'cancelled' | 'expired' | 'error';
  launchUrl: string;
  hostedLoginUrl: string;
  loopbackActive: boolean;
  expiresAt: string;
  email: string;
  accountId: string;
  error: string;
};

export type FreebuffPoolAvail = {
  total: number;
  enabled: number;
  ready: number;
  cooling: number;
  cookieCount: number;
  bearerCount: number;
  totalFreebucks: number;
  totalDailyRemaining?: number;
  activeStreaks?: number;
  workspaceEnabled: boolean;
  deviceWorkerRunning: boolean;
};

export type FreebuffDataResponse = {
  accounts: PublicFreebuffAccount[];
  pool: FreebuffPoolAvail;
  settings: any;
  models: any[];
  catalog?: {
    enabled: boolean;
    active: boolean;
    accountCount: number;
    version: string;
    issuedAt: number;
    refreshAt: number;
    fetchIdHint: string;
    plansUrl: string;
    rowCount: number;
    rows: any[];
    sections: any[];
    costLadder: {
      stops: Array<{ stop: string; label: string; tooltip: string; rowKey?: string; effort?: string; state: string }>;
      top: string;
      newTab: string;
      resetsAt: string;
    } | null;
  };
  deviceKey?: {
    available: boolean;
    hasKey: boolean;
    publicKeyHint: string;
    registrationsCount: number;
  };
  login?: FreebuffLoginSnapshot;
  ads: {
    requests: number;
    impressionsConfirmed: number;
    lastError: string | null;
    policy?: Record<string, any> | null;
    lastPolicyAt?: number;
  };
  pending: { runId: string; workspaceId: string; createdAt: string } | null;
  deviceWorker: {
    running: boolean;
    state?: 'stopped' | 'connecting' | 'connected' | 'reconnecting';
    protocolVersion?: number;
    safetyMode?: 'read_only' | 'full_tools';
    startedAt: number;
    sessionIdMasked: string;
    projectId?: string;
    bindingIdMasked?: string;
    operationsHandled: number;
    activeBackgroundPids?: number;
    journalCount?: number;
    lastEventAt: number;
    lastError: string;
    cwd: string;
  };
};
