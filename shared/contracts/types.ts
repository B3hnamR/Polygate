// The routes a provider is allowed to use, and only those: in order (the next one when a connection fails) or spread over all of them.
// backups: OpenCode Free only, also use the backup exits when every route in the list is used up. No list means the provider follows the route in use.
// paused: routes kept in the list, in their place, but not used until they are resumed.
export type ProviderRoutes = { ids: string[]; spread?: boolean; backups?: boolean; paused?: string[] };
export type Provider = { id: string; name: string; kind: 'free' | 'openai' | 'opencode' | 'kilo' | 'zai' | 'deepai' | 'workbuddy' | 'qwenwork' | 'freebuff'; enabled: boolean; baseUrl: string; apiKey: string; models: string[]; routeId: string; routes?: ProviderRoutes; autoCheckMinutes?: number;
  // The models of the server's own list that the user chose to show. Absent: every model it reports, including new ones.
  selected?: string[] };
// Set when Polygate deployed a relay itself: what the platform calls it, so it can be updated or removed there later.
export type Deployed = { platform: 'vercel' | 'netlify' | 'cloudflare' | 'deno'; name: string; region?: string; siteId?: string; account?: string; team?: string; runtime?: 'bun' | 'node' };
export type Route = { id: string; name: string; kind: 'direct' | 'proxy' | 'relay' | 'warp'; url: string; token?: string; enabled: boolean; models: string[]; status?: string; latency?: number; cooldownUntil?: number; failures?: number; buffered?: boolean; poolUrls?: string[]; poolCount?: number; managed?: boolean; openUntil?: number; opened?: number; exhaustedUntil?: number; recheckedAt?: number; only?: Provider['kind']; deployed?: Deployed;
  // A temporary exit reserved for one provider signup. Hidden from the dashboard and removed when the signup ends.
  ephemeral?: boolean };
// A Z.ai (ZCode coding plan) account imported into Polygate (backend/zai.ts). Tokens stay only in the encrypted settings vault.
// quotas are per model, from the account's billing balance (resetsAt in ms; 0 = no reset known). exhausted, blocked and modelCaps are per model too.
export type ZaiErrorEntry = { ts: number; status: number; code: string; message: string; model: string };
export type ZaiModelCap = { code: string; message: string; releaseAt: number };
export type ZaiAccount = { id: string; email: string; name: string; deviceMid: string; token: string; expiresAt: number; enabled: boolean; addedAt: number; checkedAt?: number;
  refreshToken?: string; refreshCookie?: string; chatToken?: string; password?: string; clientId?: string; issuer?: string; source?: 'oauth' | 'app' | 'generator' | 'import' | 'pool';
  lastUsed?: number; errorCount?: number; cooldownUntil?: number; authStrikes?: number; quotaStrikes?: number; suspendedUntil?: number;
  plans?: { name: string; planId?: string; status: string; startsAt?: number; endsAt: number }[]; quotas?: Record<string, { remaining: number; total: number; used: number; resetsAt: number; startsAt?: number; pendingRemaining?: number; pendingTotal?: number; pendingStartsAt?: number }>;
  problem?: string; deathReason?: string; quotaCheckError?: string; exhausted?: Record<string, number>; blocked?: Record<string, { at: number; message: string }>;
  modelCaps?: Record<string, ZaiModelCap>; errorHistory?: ZaiErrorEntry[]; hasPlan?: boolean; planCheckedAt?: number;
  generatorRunId?: string; generatorAttemptId?: string; generatorRegisteredAt?: number };
export type ZaiStrategy = 'drain_first' | 'quota_aware' | 'least_in_flight' | 'lru' | 'round_robin';
export type MailDeliveryStatus = {
  domain: string; ok: boolean; zoneOk: boolean; catchAllOk: boolean; checkedAt: number;
  zone?: string; zoneStatus?: string; error?: string;
  mx: { ok: boolean | null; hosts: string[]; missing?: string[]; foreign?: string[]; error?: string } | null;
};
export type ZaiMailDomain = { domain: string; enabled: boolean; routingStatus?: string; zoneId?: string; catchAllTag?: string; lastCheckedAt?: number; delivery?: MailDeliveryStatus; deliveryFingerprint?: string };
export type ZaiMailSettings = {
  cfAuthMode?: 'token' | 'global'; cfApiToken?: string; cfEmail?: string; cfGlobalKey?: string; cfAccountId?: string;
  workerName?: string; workerUrl?: string; inboxUrl?: string; inboxSecret?: string; inboxOk?: boolean;
  domains?: ZaiMailDomain[]; rotateDomains?: boolean; activeDomain?: string; blockedDomains?: string[];
};
export type ZaiClaimSchedule = { enabled: boolean; dailyTime: string; utcOffsetHours: number; mode?: 'direct' | 'proxy'; lastRunDate?: string; lastRunAt?: number; lastResult?: any; lastError?: string };
export type ZaiGeneratorOptions = {
  browsers?: number; captcha?: 'auto' | 'ai' | 'classic' | 'mint' | 'manual' | 'cards'; aiJudge?: 'auto' | 'ai' | 'classic';
  ipSources?: ('pool' | 'direct' | 'pin' | 'psiphon' | 'surfshark')[]; vpnMode?: 'spread' | 'single'; vpnPick?: string;
  proxyTypes?: 'all' | 'socks' | 'socks5' | 'socks4' | 'http'; countryFilter?: string; pinnedProxy?: string;
  browserDisplay?: 'auto' | 'desktop' | 'virtual' | 'headless'; retries?: number; claimStart?: boolean;
};
export type ZaiAutoGenConfig = {
  mode: 'goal' | 'attempts'; target: number; attemptLimit: number; concurrency: number; cooldownSeconds: number;
  ipSource: 'pool' | 'direct' | 'pin' | 'psiphon' | 'surfshark'; ipSources: ('pool' | 'direct' | 'pin' | 'psiphon' | 'surfshark')[];
  ipMode: 'spread' | 'single'; ipPick: string; captcha: 'auto' | 'ai' | 'classic' | 'mint' | 'cards';
  timeoutSeconds: number; failureLimit: number; browserDisplay: 'background' | 'desktop';
};
export type ZaiGeneratorSettings = {
  zcodeautoDir?: string; pythonExe?: string; options?: ZaiGeneratorOptions;
  autoGenerate?: ZaiAutoGenConfig; aiJudge?: { url?: string; model?: string; apiKey?: string };
};
export type ZaiProxyFilterSettings = {
  zaiVerify?: boolean; usedProxies?: string[]; badProxies?: string[]; deadCache?: Record<string, number>;
  countries?: Record<string, string>; sourceYield?: Record<string, { fetched: number; verified: number; lastAt: number }>;
  autoRecheckMinutes?: number; preset?: 'balanced' | 'thorough' | 'fast';
};
export type ZaiSettings = {
  active: string; accounts: ZaiAccount[];
  poolMode?: 'pool' | 'single'; strategy?: ZaiStrategy;
  maxInFlightPerAccount?: number; maxAttempts?: number; acquireWaitMs?: number; cooldownSec?: number; blockedModelCooldownSec?: number;
  balancePollSec?: number; refreshLeadSec?: number; allowTokenRefresh?: boolean;
  pacing?: { enabled: boolean; minGapMs: number; maxGapMs: number };
  affinityTtlMs?: number; bootstrapHarness?: boolean; clientVersion?: string;
  upstreamReadTimeoutMs?: number;
  glm54Reasoning?: { enabled: boolean; maxEffort: 'low' | 'high' | 'max'; thinkingHistory: 'follow_client' | 'clear' | 'preserve'; discussBeforeDiverging: boolean; executionPacing: boolean };
  autoFreeFallback?: { enabled: boolean; chain: string[] };
  mail?: ZaiMailSettings; claimSchedule?: ZaiClaimSchedule; generator?: ZaiGeneratorSettings; proxyFilter?: ZaiProxyFilterSettings;
};
export type DeepaiAllowance = {
  enabled: boolean; balance?: string; granted?: string; remaining?: number; refreshAt?: string;
  laneVersion?: number; checkedAt: number; pro?: boolean; checkInNonce?: string; checkInSeconds?: number;
};
export type DeepaiAccount = {
  id: string; name: string; apiKey: string; isPro?: boolean; enabled: boolean; group?: string;
  addedAt: number; lastUsed?: number; status?: 'ok' | 'error' | 'blocked' | 'unknown';
  lastError?: string; lastErrAt?: number; failures?: number; quotaUntil?: number;
  probeAfter?: number; probeFailures?: number; machineId?: string;
  theos?: DeepaiAllowance; checkInNonce?: string; checkInSeconds?: number; checkInAt?: number;
  ackedNonce?: string; ackedAt?: number; checkInLockedUntil?: number;
  source?: 'oauth' | 'app' | 'manual';
};
export type DeepaiProofMode = 'off' | 'random' | 'helper';
export type DeepaiSettings = {
  accounts: DeepaiAccount[]; origin?: string; lane?: string; detectedLane?: string;
  checkInBudgetMs?: number; maxRetries?: number; maxInFlightPerAccount?: number;
  contextBodyBytes?: number; bodyCapMode?: 'warn' | 'reject'; presetDesktopShape?: boolean;
  proofMode?: DeepaiProofMode; proofHelper?: string; requestTimeoutMs?: number;
};
export type Model = { learnedOutput?: number; id: string; upstreamId: string; providerId: string; name: string; context: number; output: number; reasoning: boolean; tools: boolean; images?: boolean; state: 'unchecked' | 'available' | 'cooldown' | 'unavailable'; latency: number; score: number; priority: number; failCount: number; cooldownUntil: number; checkedAt: number; error: string; lastStatus?: number; okAt?: number };
// Set by a provider adapter on a refusal that is known to belong to one model's own allowance, so a run over the provider goes on to the next model.
export const LIMIT_SCOPE = 'x-polygate-limit-scope';
export type WarpSettings = { engine: 'embedded' | 'disabled'; autoStart: boolean; pool: number; rotateMinutes: number; helperPath: string; endpoint: string; split?: 'auto' | 'off' | 'on' };
// Psiphon (backend/psiphon.ts): one client per chosen region, together one route. mode: take turns over the regions, or stay on `pinned`.
// skip: a used-up exit is passed over for the next one. renew: a used-up region reconnects for a new address. spent: exit IP → used up until.
export type PsiphonSettings = { enabled: boolean; autoStart: boolean; regions: string[]; mode: 'spread' | 'single'; pinned: string; skip: boolean; renew: boolean; available?: string[]; updatedAt?: number; spent?: Record<string, number> };
// Surfshark (backend/surfshark.ts): the account's WireGuard key pair and one wireproxy client per chosen location, together one route. The same
// options as Psiphon. privateKey never leaves the encrypted settings (the dashboard only learns that one is saved). servers: Surfshark's public
// server list (host, server key, country, city), refreshed with Update servers. regions: chosen locations by id ("de-fra").
export type SurfsharkServer = { id: string; host: string; country: string; countryCode: string; location: string; pubKey: string; load?: number };
export type SurfsharkSettings = { enabled: boolean; autoStart: boolean; regions: string[]; mode: 'spread' | 'single'; pinned: string; skip: boolean; renew: boolean; privateKey?: string; publicKey?: string; address?: string; servers?: SurfsharkServer[]; updatedAt?: number; spent?: Record<string, number> };
export type TorSettings = { country?: string; socksPort?: number; controlPort?: number; helperPath?: string; autoStart?: boolean };
export type LanternSettings = { country?: string; httpPort?: number; socksPort?: number; helperPath?: string; autoStart?: boolean };
export type UrnetworkSettings = { autoStart?: boolean };
export type VpnClientSettings = { location?: string; locations?: string[]; autoStart?: boolean };
export type ModelGrantKind = 'qualified' | 'upstream';
// Companion metadata preserves each models string's meaning after catalog changes. Legacy slash grants default to qualified IDs.
export type ApiKey = { id: string; name: string; value: string; enabled: boolean; limit: number; rpm?: number; tpm?: number; budget?: number; used?: number; requests?: number; models?: string[]; modelGrantKinds?: Record<string, ModelGrantKind>; expiresAt?: number; lastUsed?: number; created?: number };
export type HttpsSettings = { mode: 'off' | 'domain' | 'ip' | 'custom'; domain?: string; ip?: string; email?: string; port?: number; httpPort: number; redirect: boolean; staging?: boolean; issuedAt?: number; expiresAt?: number; lastError?: string };
// standby: keep a few proxies that have just proven they can carry a model request, so a used-up exit is replaced without a wait.
export type PoolSettings = { mode: 'ready' | 'selected'; deepTest: boolean; recheckMinutes: number; maxTested: number; concurrency: number; retries: number; standby?: boolean; standbyTarget?: number; standbyFreshMinutes?: number; apiCheck?: boolean; apiMaxLatencyMs?: number; apiTimeoutSec?: number; apiRecheckMinutes?: number; keepWarm?: boolean };
// An MCP server the hub connects to. Header and environment values are secrets: kept in the encrypted vault and masked in the dashboard.
// keys: client API key ids allowed to use it (empty or missing: every key). routeId applies to remote servers only.
export type McpServer = { id: string; name: string; title?: string; enabled: boolean; transport: 'http' | 'sse' | 'stdio'; url?: string; headers?: Record<string, string>; command?: string; args?: string[]; env?: Record<string, string>; cwd?: string; routeId?: string; timeoutSec?: number; keys?: string[]; disabledTools?: string[]; created?: number };
// A proxy list link the user added: downloaded by every "Find working proxies" run, next to (or instead of) the built-in public lists.
export type ProxySource = { id: string; url: string; proto: 'http' | 'https' | 'socks4' | 'socks5' | 'all'; enabled: boolean; label?: string; lastAt?: number; lastCount?: number; lastError?: string };
export type McpSettings = { enabled: boolean; builtin: boolean; builtinKeys?: string[]; servers: McpServer[]; };
// A named list of models, tried in order: asking for `name` as the model uses the first one that is ready and moves on when one fails.
// A step is a model id, or one of the auto aliases (auto, auto:smart, auto:fast).
export type Chain = { id: string; name: string; description?: string; enabled: boolean; models: string[]; created?: number };
export type BuddyAccount={
  uid:string; name:string; site:'cn'|'intl'|'workbuddy'; token:string; refresh:string; expires:number;
  group:string; remark:string; paused:boolean; disabled:boolean; credits:number|null; total:number|null;
  history:{time:string;before:number;after:number;delta:number}[]; models?:string[]; checked?:number;
};
export type QwenExitSource = 'psiphon' | 'surfshark' | 'routes' | 'pool' | 'warp' | 'direct' | 'pin';
export type QwenMailProvider = 'cloudflare' | 'temptf' | 'tempmail_lol';
export type TempTfProvider = 'outlook' | 'hotmail' | 'gmail' | 'high.edu.pl';
export type TempTfSettings = { providers: TempTfProvider[]; dot: boolean; plus: boolean };
export type TempMailLolSettings = { apiKey: string; domain: string; community: boolean };
export type QwenAutoGenConfig = {
  mode: 'goal' | 'attempts';
  target: number;
  attemptLimit: number;
  concurrency: number;
  cooldownSeconds: number;
  sources: QwenExitSource[];
  vpnMode: 'spread' | 'single';
  vpnPick: string;
  pinnedProxy: string;
  mailProvider?: QwenMailProvider;
  domain: string;
  timeoutMinutes: number;
  failureLimit: number;
};
export type QwenAccount=Omit<BuddyAccount,'site'|'models'> & {
  problems?:{time:number;operation:string;code:number}[];subscription?:Record<string,string|number|boolean>;
  balance?:Record<string,number>;balanceChecked?:number;exceeded?:boolean;
  plan?:string; catalog?:Array<{id:string;reasoning:boolean;toggle:boolean;format:string}>; formats?:Record<string,string>; cooldown?:number; failures?:number;
  session?:{id:string;access:string;expires:number;base:string};
};
export type FreebuffCredentialKind = 'cookie' | 'bearer';
export type FreebuffTransportMode = 'auto' | 'workspace' | 'web_cookie' | 'bearer';
export type FreebuffFreebucksSnapshot = {
  daily?: {
    limit: number;
    spent: number;
    remaining: number;
    streakBonus?: number;
    resetAt?: string;
    note?: string;
    openHours?: Array<{ amount: number; startsAt: string; endsAt: string }>;
  };
  wallet?: {
    balance: number;
    monthlyBonus?: number;
    monthlyUsage?: { limit: number; spent: number; remaining: number };
    nextBonusAt?: string;
  };
  monthlyAllowance?: {
    limitUsd: number;
    spentUsd: number;
    remainingUsd: number;
    resetAt?: string;
  };
  prices?: Record<string, number>;
  refunds?: Array<{ id: string; daily: number; wallet: number }>;
};
export type FreebuffSubscriptionSnapshot = {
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
};
export type FreebuffStreakSnapshot = {
  streak: number;
  todayUsed: boolean;
  todayCredited?: boolean | null;
  freebucksDailyBonus?: number | null;
  nextResetAt?: string;
  timeZone?: string;
  checkedAt?: number;
};
export type FreebuffAccount = {
  id: string; name: string; kind: FreebuffCredentialKind; token: string; enabled: boolean; addedAt: number;
  lastUsed?: number; status?: 'ok' | 'error' | 'cooldown' | 'unknown'; lastError?: string; lastErrAt?: number;
  userId?: string; fingerprintId?: string; fingerprintHash?: string;
  email?: string; accessTier?: string; countryCode?: string;
  freebucksBalance?: number; dailyRemaining?: number; dailyLimit?: number; dailyResetAt?: string;
  freebucks?: FreebuffFreebucksSnapshot;
  subscription?: FreebuffSubscriptionSnapshot;
  streak?: FreebuffStreakSnapshot;
  cloudTurns?: { enabled: boolean; arm: string | null; checkedAt?: number };
  sessionStatus?: string; instanceId?: string; expiresAt?: string; checkedAt?: number;
  rateLimitsByModel?: Record<string, any>;
};
export type FreebuffWorkspaceSettings = {
  enabled: boolean; workspaceId: string; projectId: string; deviceSessionId: string; bindingId: string; instanceId: string;
  model: string; effort: 'low' | 'medium' | 'high'; cookieAccountId?: string; cookie?: string; pendingPath?: string;
};
export type FreebuffDeviceWorkerSettings = {
  enabled: boolean; cwd: string; deviceId: string; bindingId: string; projectId: string; projectName: string;
  bearerAccountId?: string; bearerToken?: string; apiBase?: string;
  safetyMode?: 'read_only' | 'full_tools';
  installId?: string;
};
export type FreebuffSettings = {
  accounts: FreebuffAccount[]; transportMode?: FreebuffTransportMode; baseUrl?: string; webHost?: string;
  fallbackChain?: string[]; keepalive?: boolean; threadCleanupIntervalSec?: number; requestTimeoutMs?: number;
  catalogEnabled?: boolean; deviceSigningEnabled?: boolean; compressRequests?: boolean; multiSession?: boolean;
  cliVersion?: string; installId?: string;
  workspace?: FreebuffWorkspaceSettings; deviceWorker?: FreebuffDeviceWorkerSettings;
};
export type Settings = { qwenwork?:{accounts:QwenAccount[];strategy:string;selected?:string;options?:import('./qwenwork').QOptions;next?:string;autogen?:QwenAutoGenConfig;mail?:ZaiMailSettings;mailProvider?:QwenMailProvider;temptf?:TempTfSettings;tempmailLol?:TempMailLolSettings}; workbuddy?:{accounts:BuddyAccount[];strategy:string}; freebuff?: FreebuffSettings; chains?: Chain[]; enabled: boolean; maxConcurrent: number; noLimitDefaults?: boolean; maxQueue: number; timeoutMs: number; retries: number; fallback: boolean; strategy: 'single' | 'round_robin' | 'random' | 'fastest'; routeId: string; rotate: boolean; spreadDirect?: boolean; deployTokens?: { vercel?: string; netlify?: string; cloudflare?: string; deno?: string }; deployAccounts?: { cloudflare?: string; deno?: string }; refreshMinutes: number; autoProbe: boolean; warpProxyPort: number; warp?: WarpSettings; psiphon?: PsiphonSettings; surfshark?: SurfsharkSettings; tor?: TorSettings; lantern?: LanternSettings; urnetwork?: UrnetworkSettings; mullvad?: VpnClientSettings; windscribe?: VpnClientSettings; pool?: PoolSettings; failover?: boolean; cooldowns?: boolean; trimTools?: boolean; checklistAck?: Record<string, string>; exhaustedFailover?: boolean; relayRecheck?: boolean; relayRotations?: number; catalogDirect?: boolean; previousRouteId?: string; defaultKeyId?: string; managedChoice?: string; allowDirect?: boolean; queueWaitMs?: number; notify?: { webhookUrl?: string; minLevel?: 'info' | 'success' | 'warning' | 'error' }; https?: HttpsSettings; mcp?: McpSettings; zai?: ZaiSettings; deepai?: DeepaiSettings; proxyLists?: { builtin: boolean; sources: ProxySource[] }; providers: Provider[]; routes: Route[]; admin?: { password?: { salt: string; hash: string }; epoch?: number }; keys: ApiKey[] };
export type LogRow = { id: string; time: number; model: string; provider: string; protocol: string; route: string; status: number; ms: number; input: number; output: number; error: string; keyId: string; fault?: boolean; detail?: string; hasDetail?: number; session?: string; accountId?: string;
  // Tokens by the attempt that used them (a failed model or exit before the one that answered); only for usage totals, not the log row.
  spent?: { model: string; route: string; input: number; output: number }[] };
