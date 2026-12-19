import {readRelays} from './storage/usage-lookup';
import {drainHistory} from './storage/native-activity';
import type { IncomingMessage, ServerResponse } from 'node:http';
import { randomBytes } from 'node:crypto';
import path from 'node:path';
import { settings, publicSettings, persist, models, logs, stats, changeModels, resetCooldowns, removeModels, redactError, requestDetail, recentFailureDetails, recentBaselineDetails, DEEPAI_ID, DEEPAI_BASE, NEXAMODEL_ID, FREEBUFF_ID, FREEBUFF_BASE } from './state';
import { json, readJson, queue, probeResult, probeSummary, readiness } from './gateway';
import { AUTO_CHECK_CHOICES, checkRuns, startCheck, stopCheck } from './model-checks';
import { discover, identityState, syncIdentity, rankedModels, presentedOpenCodeVersion, detectProviderModels } from './providers';
import { startScan, startImport, stopEngine, removeProxies, proxyLists, fetchList } from './proxy-engine';
import { PROXY_SOURCES } from './proxy-sources';
import { testRoute, describeRoutes, backupChain, providerRoutes, steadyExit, spreadRoutes, zaiSteadyOnly } from './transport';
import { warpStatus, warpConnect, warpDisconnect, warpInstall, warpRotate, setWarpSettings, checkHelperPath } from './warp';
import { psiphonStatus, psiphonConnect, psiphonDisconnect, psiphonUpdateNodes, renewRegion, setPsiphonSettings, reconcilePsiphon, ROUTE_ID as PSIPHON } from './psiphon';
import { surfsharkStatus, surfsharkConnect, surfsharkDisconnect, surfsharkUpdateServers, renewSurfshark, setSurfsharkSettings, setSurfsharkKeys, clearSurfsharkKeys, reconcileSurfshark, ROUTE_ID as SURFSHARK } from './surfshark';
import { poolStatus, testPool, stopPoolTest, poolConfig, poolEntries, attachPool, setPoolRole, apiUrl, aliveUrl } from './pool';
import { createKey, updateKey } from './keys';
import {qwenAccounts,qwenInspect,qwenCapacity} from './providers/qwenwork/provider';
import {freebuffPolicy,QWEN_BASE} from './state';
import { workbuddyAccounts } from './providers/workbuddy/accounts';
import { inspectWorkbuddy, workbuddyCapacity } from './providers/workbuddy/provider';
import { KILO_ID, KILO_BASE } from './providers/kilo/provider';
import { ZAI_BASE, ZAI_ID, exportAccount, importAccount, publicAccounts, refreshQuota, removeAccount, updateAccount, zaiAccounts } from './providers/zai/provider';
import { availabilityMatrix, DEFAULT_POOL_SETTINGS, edgeBreaker, exportAllAccounts, purgeDrainedAccounts, zaiState } from './providers/zai/pool';
import { accountPassword, cancelDeviceLogin, detectLocalZcode, getDeviceLoginStatus, importBulkAccounts, importLocalZcodeCredentials, refreshAllQuotas, startDeviceLogin } from './providers/zai/auth';
import { captchaPool, sidecarMint } from './providers/zai/captcha';
import { claimBatchStatus, claimScheduleConfig, claimStartForAccount, parseDailyTime, startClaimAll, stopClaimBatch, tickClaimScheduler, weekendWindow } from './providers/zai/claims';
import { clearBlockedDomains, configureEmailRouting, deployMailWorker, domainDeliveryStatus, mailPreflight, isMailReady, markDomainBlocked, publicMailSettings, testWorkerInbox, updateMailSettings, usableMailDomains, withMailScope } from './providers/zai/mail';
import { inspectKiloConfig, syncKiloReasoning } from './client-sync';
import { autoGenerate } from './providers/zai/autogen';
import { repairStatus, runDoctor, runEnvironmentRepair } from './providers/zai/doctor';
import { browserStatus, installChromium, installStatus } from './browser';
import { qwenAutoGen } from './providers/qwenwork/autogen';
import {
  cancelSignup, clearFinishedSignupWorkers, publicQwenTempMailLolSettings, qwenMailProvider, qwenTempMailLolSettings,
  qwenTempTfSettings, removeSignupWorker, signupStatus, startSignup, startSignupBatch, updateQwenMailProvider,
} from './providers/qwenwork/generator';
import { normalizeTempMailLolSettings, tempMailLolCreateInbox, tempMailLolDeleteInbox, tempMailLolUsage } from './tempmail-lol';
import { tempTfNewEmail, tempTfStats } from './temptf';
import { clearFinishedWorkers, getWorkerDetails, getWorkerLogs, importGeneratedResultFiles, launchManualWorkers, listWorkers, publicGeneratorSettings, removeGeneratorWorker, stopGeneratorWorker, updateGeneratorSettings } from './providers/zai/generator';
import { clearZaiProxyLists, markZaiProxyOutcome, proxyFilterState, stopZaiProxyVerify, verifyPoolForZaiSignup, zaiProxyStatus } from './providers/zai/proxies';
import { abandonCaptchaCard, getCaptchaCardImage, listCaptchaCards, publishCaptchaCard, refreshCaptchaCard, resolveCaptchaCard, submitCaptchaCardSolve, waitForCaptchaAction } from './providers/zai/captcha-cards';
import { availabilityMatrix as deepaiAvailability, deepaiAccounts, deepaiState, detectLane as detectDeepaiLane, probeAccountTheos, publicDeepaiAccount, publicDeepaiSettings } from './providers/deepai/pool';
import { addManualDeepaiAccount, cancelDeepaiLogin, detectLocalDeepai, fetchDeepaiUsageSummary, getDeepaiLoginStatus, importLocalDeepaiCredentials, probeAllDeepaiAccounts, removeDeepaiAccount, startDeepaiLogin, submitDeepaiLoginCallback, updateDeepaiAccount } from './providers/deepai/auth';
import { clearDeepaiCleanProxies, DEEPAI_CLEAN_ROUTE_ID, deepaiFixRoutingStatus, removeDeepaiCleanProxy, retestDeepaiCleanProxies, startDeepaiFixRouting, stopDeepaiFixRouting, testDeepaiProxyModel } from './providers/deepai/proxies';
import { closeDeepaiProofHelpers, isValidProofHelperPath } from './providers/deepai/proof';
import { startFreebuffMaintenance, stopFreebuffRuntime } from './providers/freebuff/provider';
import { cancelFreebuffLogin, freebuffLogoutAccount, getFreebuffLoginStatus, startFreebuffLogin } from './providers/freebuff/auth';
import { freebuffCatalogManager } from './providers/freebuff/catalog';
import { listFreebuffModels } from './providers/freebuff/models';
import { addFreebuffAccount, exportFreebuffAccounts, freebuffAccounts, freebuffAvailability, freebuffRouteId, freebuffState, importFreebuffAccounts, peekFreebuffAccount, publicFreebuffAccount, publicFreebuffSettings, removeFreebuffAccount, resetFreebuffBreaker, updateFreebuffAccount } from './providers/freebuff/pool';
import { freebuffAds, freebuffSessions, probeAllFreebuffAccounts, probeFreebuffAccount, webDeleteThread, webListThreads } from './providers/freebuff/clients';
import { dispatchFreebuffTool, freebuffFetchProposals } from './providers/freebuff/extras';
import { freebuffDeviceSigner } from './providers/freebuff/signing';
import { clearPendingJournal, createConfiguredWorkspaceClient, readPendingJournal, resolvePendingPath, validateWorkspaceConfig } from './providers/freebuff/workspace';
import { deriveDeviceWorkerBinding, freebuffDeviceWorker, validateDeviceWorkerConfig } from './providers/freebuff/device-worker';
import { deployRelay, inspectVercel, removeFromPlatform } from './relay-deploy';
import { relayReport } from './metrics';
import { metrics, usageLabels, usage, performanceHistory, providerHistory } from './metrics';
import { createBackup, restoreBackup } from './backup';
import { notices, markAllRead, dismissNotices, clearNotices, testWebhook } from './notifications';
import { httpsStatus, httpsApply, httpsDisable, httpsRenew } from './https';
import { clientIp, serverConfig, requirePassword } from './auth';
import { previewRouting } from './routing/preview';
import { normalizeInput } from './native-input';
import { GatewayError } from './queue';
import { cleanChain, MAX_CHAINS } from './chains';
import { version } from './version';
import { DEFAULT_GLM54_REASONING } from './providers/zai/reasoning';
import { checkForUpdates } from './updates';
import * as agentEngine from './agent-engine';
import { agentApi, pruneAgentBackups } from './agent';
import { queryEvents, exportEvents, clearEvents, parseLogQuery, logEvent } from './logbook';
import { mcpConfig, mcpState, serverStatus, cleanServer, knownKeys, parseImport, slug, testServer, saveServers, settle, reconnect, callTool, canManageLocal, syncMcp } from './mcp';
// The MCP page: hub settings, servers, their tools, connection tests and trying a tool.
async function mcpAdmin(req:IncomingMessage,res:ServerResponse,pathname:string){
  const method=req.method;const cfg=mcpConfig();const local=canManageLocal(req);
  const find=(id:unknown)=>{const s=cfg.servers.find(x=>x.id===id);if(!s)throw new GatewayError('No such MCP server',404);return s;};
  if(pathname==='/admin/mcp'&&method==='GET')return json(res,200,mcpState(req));
  if(method!=='POST')throw new GatewayError('Endpoint not found',404);
  const b=await readJson(req);
  if(pathname==='/admin/mcp/settings'){
    // Stale keys are refused before anything changes, so switching the tools on cannot go through with a widened key list.
    const keys=Array.isArray(b.builtinKeys)?knownKeys(b.builtinKeys):undefined;
    if(b.enabled!==undefined)cfg.enabled=!!b.enabled;if(b.builtin!==undefined)cfg.builtin=!!b.builtin;
    if(keys)cfg.builtinKeys=keys.length?keys:undefined;
    persist();syncMcp();return json(res,200,mcpState(req));
  }
  if(pathname==='/admin/mcp/servers'){
    const saved=b.id?find(b.id):undefined;const next=cleanServer(b,saved,local);
    saveServers(saved?cfg.servers.map(s=>s.id===saved.id?next:s):[...cfg.servers,next]);await settle(next.id);return json(res,200,serverStatus(next));
  }
  if(pathname==='/admin/mcp/servers/delete'){const s=find(b.id);saveServers(cfg.servers.filter(x=>x.id!==s.id));return json(res,200,{ok:true});}
  if(pathname==='/admin/mcp/servers/toggle'){const s=find(b.id);const next={...s,enabled:!!b.enabled};saveServers(cfg.servers.map(x=>x.id===s.id?next:x));await settle(next.id);return json(res,200,serverStatus(next));}
  if(pathname==='/admin/mcp/servers/tools'){const s=find(b.id);const next=cleanServer({disabledTools:Array.isArray(b.disabledTools)?b.disabledTools:[]},s,local);saveServers(cfg.servers.map(x=>x.id===s.id?next:x));return json(res,200,serverStatus(next));}
  if(pathname==='/admin/mcp/servers/reconnect')return json(res,200,await reconnect(String(b.id||'')));
  if(pathname==='/admin/mcp/test'){const saved=b.id?find(b.id):undefined;const draft=cleanServer({...b,name:b.name||saved?.name||'test'},saved,local);return json(res,200,await testServer(draft));}
  if(pathname==='/admin/mcp/call'){
    const scope=b.server==='polygate'?'polygate':find(b.server).name;
    return json(res,200,await callTool(String(b.tool||''),b.arguments,undefined,scope,'dashboard'));
  }
  if(pathname==='/admin/mcp/import'){
    const added:any[]=[];const skipped:{name:string;reason:string}[]=[];const servers=[...cfg.servers];
    for(const item of parseImport(b.config)){
      const name=slug(item.name,servers.map(s=>s.name));
      if(item.invalid){skipped.push({name:item.name,reason:item.invalid});continue;}
      try{const next=cleanServer({...item,name},undefined,local);servers.push(next);added.push(next.name);}
      catch(e:any){skipped.push({name:item.name,reason:e.message});}
    }
    if(added.length)saveServers(servers);
    return json(res,200,{added,skipped});
  }
  throw new GatewayError('Endpoint not found',404);
}
import type { Deployed, Provider, ProviderRoutes, Route, Settings } from './types';
const mask='••••••••';
function bounded(v:any,lo:number,hi:number){const n=typeof v==='number'||(typeof v==='string'&&v.trim()!=='')?Number(v):NaN;if(!Number.isFinite(n)||n<lo||n>hi)throw new GatewayError(`Expected a number between ${lo} and ${hi}`,400);return Math.floor(n);}
// A saved secret shown as dots must not follow an edited address to another server: whoever changes the host has to type the secret again.
const sameServer=(a:string,b:string)=>{try{return new URL(a).origin===new URL(b).origin;}catch{return a===b;}};
function url(v:any,schemes=['http:','https:']){let u:URL;try{u=new URL(String(v));}catch{throw new GatewayError('Enter a complete URL including its protocol',400);}if(!schemes.includes(u.protocol))throw new GatewayError('Unsupported URL protocol',400);return u.toString().replace(/\/$/,'');}
// The routes a provider may use, from what a client sent: `routes` ({ids, spread, backups}), null for "follow the route in use", or the single routeId older
// clients send. Nothing sent keeps what the provider has. A relay reaches public HTTPS hosts; a provider on a local address is reached directly whichever route it has.
function chosenRoutes(b: any, old?: Provider): ProviderRoutes | undefined {
  let raw: any;
  if (b.routes === null) raw = null;
  else if (b.routes !== undefined) raw = b.routes;
  else if (typeof b.routeId === 'string') raw = b.routeId ? { ids: [b.routeId], backups: !old?.routes } : null; // a provider pinned the old way keeps the backup exits of OpenCode Free
  else return old?.routes;
  if (raw === null || (Array.isArray(raw.ids) && !raw.ids.length)) return undefined;
  if (typeof raw !== 'object' || !Array.isArray(raw.ids)) throw new GatewayError('Choose the routes as a list of route ids', 400);
  const ids = [...new Set<string>(raw.ids.map(String))]; if (ids.length > 50) throw new GatewayError('At most 50 routes', 400);
  if (b.kind === 'zai' && zaiSteadyOnly()) {
    if (ids.length > 1) throw new GatewayError('Z.ai uses one route at a time while single-account steady mode is active.', 400);
    const route = settings.routes.find(r => r.id === ids[0]);
    if (route && !steadyExit(route)) throw new GatewayError('Z.ai keeps one steady address while single-account steady mode is active, so it can use Direct or a proxy of your own.', 400);
    if (ids[0] === 'direct') return undefined;
  }
  for (const id of ids) {
    const route = settings.routes.find(r => r.id === id);
    if (!route || route.ephemeral) throw new GatewayError('Provider route does not exist', 400);
    if (route.only && route.only !== b.kind && !(route.only === 'kilo' && (b.kind === 'openai' || b.kind === 'workbuddy' || b.kind === 'qwenwork' || b.kind === 'zai' || b.kind === 'deepai' || b.kind === 'freebuff'))) throw new GatewayError('This relay cannot carry that provider: OpenCode refuses a Cloudflare Worker. Choose a Vercel or Netlify relay, Direct, a proxy or WARP.', 400);
  }
  const paused = Array.isArray(raw.paused) ? [...new Set<string>(raw.paused.map(String))].filter(id => ids.includes(id)) : [];
  return { ids, spread: raw.spread === true, backups: (b.kind === 'free' || b.kind === 'kilo') && raw.backups === true, ...(paused.length ? { paused } : {}) };
}
// Providers for which this route is the last enabled one in their list: switching it off or deleting it would leave them nowhere to go.
// Read from the provider's own list, paused routes included: a paused route is still the provider's choice ("send nothing for now"), and
// deleting the last one would otherwise leave no list at all, which means "follow the main route".
const soleRouteOf = (routeId: string) => settings.providers.filter(p => { const ids = p.routes?.ids?.length ? p.routes.ids : p.routeId ? [p.routeId] : []; const paused = p.routes?.paused || []; return ids.includes(routeId) && !ids.some(id => id !== routeId && !paused.includes(id) && settings.routes.some(r => r.id === id && r.enabled)); });
// The text before the slash in every model of a provider ("test1/gpt-4"). The user picks it; without one it comes from the provider's name.
const PREFIX_RESERVED = new Set(['opencode', 'kilo', 'zai', 'deepai', 'nexamodel', 'workbuddy', 'qwenwork', 'freebuff', 'free', 'auto', 'chain']);
function providerPrefix(b: any): string {
  const typed = String(b.idPrefix ?? '').trim().toLowerCase();
  if (typed) {
    if (!/^[a-z0-9][a-z0-9-]{0,29}$/.test(typed)) throw new GatewayError('The model prefix can use lowercase letters, numbers and dashes, up to 30 characters.', 400);
    if (PREFIX_RESERVED.has(typed) || settings.providers.some(x => x.id === typed)) throw new GatewayError(`The prefix "${typed}" is already used. Choose another.`, 400);
    return typed;
  }
  const base = String(b.name || '').toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-+|-+$/g, '').slice(0, 24);
  if (base && !PREFIX_RESERVED.has(base) && !settings.providers.some(x => x.id === base)) return base;
  return (base || 'p') + '-' + randomBytes(3).toString('hex');
}
function zaiSettingsPublic() {
  const z = zaiState();
  return {
    poolMode: z.poolMode || 'pool',
    strategy: z.strategy || 'round_robin',
    maxInFlightPerAccount: z.maxInFlightPerAccount ?? DEFAULT_POOL_SETTINGS.maxInFlightPerAccount,
    maxAttempts: z.maxAttempts ?? DEFAULT_POOL_SETTINGS.maxAttempts,
    acquireWaitMs: z.acquireWaitMs ?? DEFAULT_POOL_SETTINGS.acquireWaitMs,
    cooldownSec: z.cooldownSec ?? DEFAULT_POOL_SETTINGS.cooldownSec,
    blockedModelCooldownSec: z.blockedModelCooldownSec ?? DEFAULT_POOL_SETTINGS.blockedModelCooldownSec,
    balancePollSec: z.balancePollSec ?? DEFAULT_POOL_SETTINGS.balancePollSec,
    refreshLeadSec: z.refreshLeadSec ?? DEFAULT_POOL_SETTINGS.refreshLeadSec,
    allowTokenRefresh: z.allowTokenRefresh ?? DEFAULT_POOL_SETTINGS.allowTokenRefresh,
    bootstrapHarness: z.bootstrapHarness ?? DEFAULT_POOL_SETTINGS.bootstrapHarness,
    clientVersion: z.clientVersion || DEFAULT_POOL_SETTINGS.clientVersion,
    affinityTtlMs: z.affinityTtlMs ?? DEFAULT_POOL_SETTINGS.affinityTtlMs,
    pacing: z.pacing || DEFAULT_POOL_SETTINGS.pacing,
    upstreamReadTimeoutMs: z.upstreamReadTimeoutMs ?? 120000,
    glm54Reasoning: { ...DEFAULT_GLM54_REASONING, ...z.glm54Reasoning },
  };
}
export async function admin(req:IncomingMessage,res:ServerResponse,pathname:string){
  const method=req.method;
  if(pathname==='/admin/updates'&&method==='GET')return json(res,200,await checkForUpdates());
  if(pathname==='/admin/updates/check'&&method==='POST'){await readJson(req);return json(res,200,await checkForUpdates(true));}
  const activity=req.headers['x-pg-analytics']==='requests';
  if(activity&&method==='GET'&&['/admin/state','/admin/request','/admin/diagnostics'].includes(pathname))await drainHistory();
  if(pathname==='/admin/state'&&method==='GET'){
    const qReady=(settings.qwenwork?.accounts||[]).filter(a=>!a.paused&&!a.disabled&&!a.exceeded&&a.credits!==0&&(a.cooldown||0)<=Date.now()).length;
    const wReady=(settings.workbuddy?.accounts||[]).filter(a=>!a.paused&&!a.disabled&&a.credits!==0).length;
    const state={settings:publicSettings(),surfsharkEnabled:Boolean(settings.surfshark?.enabled),inboxWarnings:(['zai','qwenwork'] as const).filter(kind=>{
      const mail=settings[kind]?.mail;
      return mail?.inboxUrl&&!mail.inboxOk&&(kind==='zai'||!settings.qwenwork?.mailProvider||settings.qwenwork.mailProvider==='cloudflare');
    }),poolCounts:{qwenwork:qReady,workbuddy:wReady,qwenTotal:settings.qwenwork?.accounts?.length||0,workbuddyTotal:settings.workbuddy?.accounts?.length||0},models:rankedModels(),...(activity?{}:{logs:logs(),stats:stats()}),queue:{active:queue.active,waiting:queue.waiting.length},identity:identityState(),ready:readiness(),notices:notices().unread,server:{platform:process.platform,mode:serverConfig().desktop?'desktop':'server'},version,runtime:Bun.version,routeInfo:describeRoutes(),backup:backupChain(),spread:settings.rotate?spreadRoutes().map(r=>r.id):[],checks:checkRuns()};
    return json(res,200,activity?{activity:'state',now:Date.now(),state}:state);
  }
  if(pathname==='/admin/metrics'&&method==='GET'){
    const params=new URL(req.url||'/','http://x').searchParams;
    const r=params.get('range');
    const rangeHours=r==='1h'||r==='1'?1:r==='6h'||r==='6'?6:24;
    if(req.headers['x-pg-analytics']==='1')return json(res,200,usageLabels());
    const now=Date.now(), summary=metrics(now,rangeHours);
    if(params.get('view')==='overview')return json(res,200,{...summary,performance:performanceHistory(now),providerHistory:providerHistory(now)});
    return json(res,200,summary);
  }
  // Settings backup: one passphrase-protected file that can be restored on any computer (see backup.ts). The file is sent to the dashboard to be saved; nothing is written on disk here.
  if(pathname==='/admin/backup/export'&&method==='POST'){const b=await readJson(req);requirePassword(req,b.password);const out=createBackup(b.passphrase);logEvent('info','backup',`Settings backup exported (${out.providers} providers, ${out.routes} routes, ${out.keys} keys)`);return json(res,200,out);}
  if(pathname==='/admin/backup/restore'&&method==='POST'){
    const b=await readJson(req,16*1024*1024);requirePassword(req,b.password);const out=restoreBackup(b.content,b.passphrase,canManageLocal(req));
    // A backup carries route flags, not running tunnels. Correct both before yielding to requests or starting any dependent service.
    closeDeepaiProofHelpers();stopFreebuffRuntime();startFreebuffMaintenance();reconcilePsiphon();reconcileSurfshark();queue.max=settings.maxConcurrent;queue.capacity=settings.maxQueue;queue.drain();
    logEvent('warn','backup',`Settings restored from a backup (${out.providers} providers, ${out.routes} routes, ${out.keys} keys); the previous settings were kept as ${out.kept}`);
    syncMcp();await setPsiphonSettings({}).catch(()=>{});await setSurfsharkSettings({}).catch(()=>{});
    return json(res,200,{ok:true,...out});}
  if(pathname==='/admin/usage'&&method==='GET')return json(res,200,req.headers['x-pg-analytics']==='1'?usageLabels():usage(Number(new URL(req.url||'/','http://x').searchParams.get('days'))));
  if(pathname==='/admin/mcp'||pathname.startsWith('/admin/mcp/'))return mcpAdmin(req,res,pathname);
  if(method==='GET' && (pathname==='/admin/events'||pathname==='/admin/events/export')){
    await drainHistory();
    const params=new URL(req.url||'/','http://x').searchParams;
    const events=parseLogQuery(params);
    const native=req.headers['x-pg-analytics']==='events';
    if(pathname==='/admin/events')return json(res,200,native?{events,format:'page'}:queryEvents(events));
    const format=params.get('format')==='json'?'json':'txt';
    const stamp=new Date().toISOString().slice(0,19).replace(/[:T]/g,'-');
    res.writeHead(200,{'content-type':format==='json'?'application/x-ndjson; charset=utf-8':'text/plain; charset=utf-8','content-disposition':`attachment; filename="polygate-logs-${stamp}.${format==='json'?'ndjson':'log'}"`,'cache-control':'no-store'});
    res.end(native?JSON.stringify({events,format}):exportEvents(events,format));return;
  }
  if(pathname==='/admin/events/clear'&&method==='POST'){await readJson(req);await clearEvents();return json(res,200,{ok:true});}
  // Request-shape records (no prompt or completion content) for working out why a request was refused.
  if(pathname==='/admin/request'&&method==='GET'){
    const id=new URL(req.url||'','http://x').searchParams.get('id')||'';
    if(activity)return json(res,200,{activity:'request',id});
    const row=requestDetail(id);
    if(!row)throw new GatewayError('Request not found',404);
    return json(res,200,row);
  }
  if(pathname==='/admin/diagnostics'&&method==='GET'){
    const q=new URL(req.url||'','http://x').searchParams;
    const failures=Math.max(1,Math.min(100,Math.floor(Number(q.get('failures')))||20));
    const baseline=Math.max(1,Math.min(20,Math.floor(Number(q.get('baseline')))||5));
    return json(res,200,activity?{activity:'diagnostics',failures,baseline}:
      {failures:recentFailureDetails(failures),baseline:recentBaselineDetails(baseline)});
  }
  if(pathname==='/admin/settings'&&method==='POST'){
    const b=await readJson(req);const next:Partial<Settings>={};
    for(const key of ['enabled','fallback','rotate','autoProbe','failover','allowDirect','cooldowns','trimTools','exhaustedFailover','relayRecheck','catalogDirect','spreadDirect','agentBackups','agentFreeAllowDrift'] as const)if(key in b){if(typeof b[key]!=='boolean')throw new GatewayError('Expected a boolean',400);next[key]=b[key];}
    for(const [key,lo,hi] of [['maxConcurrent',0,64],['maxQueue',0,512],['timeoutMs',1000,600000],['retries',0,2],['refreshMinutes',5,1440],['warpProxyPort',1024,65535],['queueWaitMs',0,120000],['relayRotations',0,10]] as const)if(key in b)(next as any)[key]=bounded(b[key],lo,hi);
    if(b.strategy){if(!['single','round_robin','random','fastest'].includes(b.strategy))throw new GatewayError('Unknown selection strategy',400);next.strategy=b.strategy;}
    if(b.routeId!==undefined){if(!settings.routes.some(r=>r.id===b.routeId&&r.enabled&&!r.ephemeral))throw new GatewayError('Select an enabled route',400);next.routeId=b.routeId;next.managedChoice=undefined;
      // Remember where requests went, so making the pool "standby only" can give the route back.
      if(b.routeId==='proxy-pool'&&settings.routeId!=='proxy-pool')next.previousRouteId=settings.routeId;
      // The same for Psiphon and Surfshark: when one stops, requests go back to where they went before it.
      if((b.routeId===PSIPHON||b.routeId===SURFSHARK)&&settings.routeId!==b.routeId)next.previousRouteId=settings.routeId;}
    // Everything is validated before anything is applied, so a rejected request never half-applies.
    // Turning cooldowns off also releases models that are cooling down now, so the change takes effect immediately.
    if(next.cooldowns===false)await resetCooldowns();
    Object.assign(settings,next);queue.max=settings.maxConcurrent;queue.capacity=settings.maxQueue;queue.drain();
    // Folder backups switched off: the copies only they kept are removed (once an hour old); turn records keep theirs.
    if(next.agentBackups===false)pruneAgentBackups(true);
    persist();return json(res,200,{ok:true});
  }
  // Acknowledging a checklist warning hides it until its text changes; {clear:true} shows every acknowledged one again.
  if(pathname==='/admin/checklist/ack'&&method==='POST'){
    const b=await readJson(req);
    if(b.clear===true){delete settings.checklistAck;persist();return json(res,200,{ok:true});}
    const item=readiness().checklist.find(i=>i.id===String(b.id||''));
    if(!item)throw new GatewayError('That alert is no longer on the checklist.',404);
    if(item.severity!=='warning')throw new GatewayError('This one stops requests, so it stays on the list until it is fixed.',400);
    // The newest 200 are kept; an older one only ever matched text that has since changed.
    settings.checklistAck=Object.fromEntries([...Object.entries(settings.checklistAck||{}).filter(([id])=>id!==item.id),[item.id,item.detail]].slice(-200));
    persist();return json(res,200,{ok:true});
  }
  // Fallback chains: a named, ordered list of models that a client asks for like any model.
  if(pathname==='/admin/chains/save'&&method==='POST'){
    const b=await readJson(req);const existing=b.id?settings.chains?.find(c=>c.id===b.id):undefined;
    if(b.id&&!existing)throw new GatewayError('Chain not found',404);
    if(!existing&&(settings.chains?.length||0)>=MAX_CHAINS)throw new GatewayError(`Up to ${MAX_CHAINS} chains are supported.`,400,'invalid_chain');
    const chain=cleanChain(b,existing);settings.chains=existing?settings.chains!.map(c=>c.id===chain.id?chain:c):[...(settings.chains||[]),chain];
    persist();return json(res,200,{ok:true,chain});
  }
  if(pathname==='/admin/chains/delete'&&method==='POST'){const b=await readJson(req);if(!settings.chains?.some(c=>c.id===b.id))throw new GatewayError('Chain not found',404);settings.chains=settings.chains.filter(c=>c.id!==b.id);persist();return json(res,200,{ok:true});}
  // Preview routing: which models a request would try, in order, and why each was skipped, without sending anything. It reads the current settings
  // and the health Polygate already knows; it does not prove the provider will accept the next real request.
  if(pathname==='/admin/route-preview'&&method==='POST'){
    const b=await readJson(req);const key=b.keyId?settings.keys.find(k=>k.id===String(b.keyId)):undefined;
    if(b.keyId&&!key)throw new GatewayError('That client key does not exist',404);
    // A request that is already composed (the Playground's) is read exactly as a real request is: what it needs follows from what it contains.
    // Otherwise the needs are the ones the person ticked.
    const tokens=Number(b.tokens);let needs={tools:b.tools===true,images:b.images===true,tokens:Number.isFinite(tokens)&&tokens>0?Math.min(Math.round(tokens),5_000_000):0};
    if(b.request&&typeof b.request==='object'){
      const protocol=['chat','responses','anthropic','completions'].includes(b.protocol)?b.protocol:'chat';
      try { needs=(await normalizeInput(b.request,protocol,res)).needs; }
      catch(e:any){
        if(e instanceof GatewayError && e.status!==400)throw e;
        throw new GatewayError('That request cannot be previewed: '+(e?.message||e),400);
      }
    }
    return json(res,200,await previewRouting(String(b.model||'auto'),key,needs));
  }
  if(pathname==='/admin/discover'&&method==='POST'){const b=await readJson(req);await discover(typeof b.providerId==='string'&&b.providerId?b.providerId:undefined);return json(res,200,{ok:true,count:models.size});}
  if(pathname==='/admin/identity/refresh'&&method==='POST')return json(res,200,await syncIdentity());
  if(pathname==='/admin/probe/provider'&&method==='POST'){const b=await readJson(req);if(b.stop){stopCheck(String(b.id));return json(res,200,{ok:true});}return json(res,200,startCheck(String(b.id)));}
  if(pathname==='/admin/probe'&&method==='POST'){const b=await readJson(req);const r=await probeResult(String(b.id));return json(res,200,{...r.model,summary:probeSummary(r.model,r.status)});}
  if(pathname==='/admin/model'&&method==='POST'){const b=await readJson(req);const m=models.get(b.id);if(!m)throw new GatewayError('Model not found',404);const priority=b.priority!==undefined?bounded(b.priority,0,1000):m.priority;const score=b.score!==undefined?bounded(b.score,0,100):m.score;await changeModels(()=>({...(b.priority!==undefined?{priority}:{}),...(b.score!==undefined?{score}:{})}),m);return json(res,200,{ok:true});}
  if(pathname==='/admin/browser'&&method==='GET'){const s=browserStatus();return json(res,200,canManageLocal(req)?s:{...s,executable:'',installDir:''});}
  if(pathname==='/admin/browser/install'&&method==='GET')return json(res,200,installStatus());
  if(pathname==='/admin/browser/install'&&method==='POST'){if(!canManageLocal(req))throw new GatewayError('Installing Chromium requires desktop or local manager access',403);const b=await readJson(req);void installChromium(b.force===true);return json(res,200,installStatus());}
  if(pathname==='/admin/qwenwork/signup'&&method==='GET')return json(res,200,{...signupStatus(),autogen:qwenAutoGen.snapshot()});
  if(pathname==='/admin/qwenwork/signup'&&method==='POST'){
    if(!canManageLocal(req))throw new GatewayError('Supervised signup browser launch requires desktop or local manager access',403);
    const p=settings.providers.find(p=>p.kind==='qwenwork');
    if(!p)throw new GatewayError('QwenWork unavailable.',404);
    const b=await readJson(req);
    if(b.action==='cancel')return json(res,200,cancelSignup(typeof b.id==='string'?b.id:undefined));
    if(b.action==='remove')return json(res,200,removeSignupWorker(String(b.id||'')));
    if(b.action==='clear')return json(res,200,clearFinishedSignupWorkers());
    if(b.action==='autogen-config')return json(res,200,{autogen:qwenAutoGen.updateConfig(b.config)});
    if(b.action==='autogen-start')return json(res,200,{autogen:await qwenAutoGen.start(p,b.config)});
    if(b.action==='autogen-pause')return json(res,200,{autogen:qwenAutoGen.pause()});
    if(b.action==='autogen-resume')return json(res,200,{autogen:qwenAutoGen.resume()});
    if(b.action==='autogen-stop')return json(res,200,{autogen:qwenAutoGen.stop()});
    if(b.action!=='start')throw new GatewayError('Invalid QwenWork signup operation.',400);
    const opts={
      source:b.source,
      sources:Array.isArray(b.sources)?b.sources:undefined,
      vpnMode:b.vpnMode==='single'?'single' as const:'spread' as const,
      vpnPick:typeof b.vpnPick==='string'?b.vpnPick:'',
      proxy:typeof b.proxy==='string'?b.proxy:'',
      mailProvider:(b.mailProvider==='temptf'||b.mailProvider==='tempmail_lol'||b.mailProvider==='cloudflare'?b.mailProvider:undefined) as ('cloudflare'|'temptf'|'tempmail_lol'|undefined),
      domain:typeof b.domain==='string'?b.domain:'',
      name:typeof b.name==='string'?b.name:'',
      email:typeof b.email==='string'?b.email:'',
      password:typeof b.password==='string'?b.password:'',
      autoCredentials:b.autoCredentials===true,
      timeoutMinutes:b.timeoutMinutes,
      headless:b.headless===true,
    };
    if((typeof b.count==='number'&&b.count>1)||(typeof b.concurrency==='number'&&b.concurrency>1)){
      return json(res,200,await startSignupBatch(p,{...opts,count:b.count,concurrency:b.concurrency}));
    }
    return json(res,200,await startSignup(p,{...opts,allowConcurrent:b.allowConcurrent===true}));
  }
  if(pathname.startsWith('/admin/qwenwork/mail')){
    if(pathname==='/admin/qwenwork/mail'&&method==='GET')return withMailScope('qwenwork',()=>json(res,200,{...publicMailSettings(),mailProvider:qwenMailProvider(),temptf:qwenTempTfSettings(),tempmailLol:publicQwenTempMailLolSettings()}));
    if(pathname==='/admin/qwenwork/mail/provider'&&method==='POST'){
      const b=await readJson(req);
      const updated=updateQwenMailProvider({
        ...(b.mailProvider!==undefined?{mailProvider:b.mailProvider}:{}),
        ...(b.temptf!==undefined?{temptf:b.temptf}:{}),
        ...(b.tempmailLol!==undefined?{tempmailLol:b.tempmailLol}:{}),
      });
      return withMailScope('qwenwork',()=>json(res,200,{...publicMailSettings(),...updated}));
    }
    if(pathname==='/admin/qwenwork/mail/temptf/test'&&method==='POST'){
      const b=await readJson(req);
      const cfg=b.temptf!==undefined?b.temptf:qwenTempTfSettings();
      const stats=await tempTfStats(cfg);
      const sampleEmail=b.previewEmail===true?await tempTfNewEmail(cfg):'';
      return json(res,200,{ok:true,stats,sampleEmail});
    }
    if(pathname==='/admin/qwenwork/mail/tempmail-lol/test'&&method==='POST'){
      const b=await readJson(req);
      const cfg=normalizeTempMailLolSettings(b.tempmailLol,qwenTempMailLolSettings());
      const usage=await tempMailLolUsage(cfg.apiKey);
      let sampleEmail='';
      if(b.previewEmail===true||usage.scopedOnly){
        const inbox=await tempMailLolCreateInbox(cfg,{prefix:'pg-test'});
        sampleEmail=inbox.address;
        await tempMailLolDeleteInbox(inbox.token);
      }
      return json(res,200,{ok:true,usage,sampleEmail});
    }
    if(pathname==='/admin/qwenwork/mail'&&method==='POST'){const b=await readJson(req);return withMailScope('qwenwork',()=>json(res,200,updateMailSettings(b)));}
    if(pathname==='/admin/qwenwork/mail/delivery'&&method==='POST'){const b=await readJson(req);return withMailScope('qwenwork',async()=>json(res,200,await domainDeliveryStatus(String(b.domain||''),b)));}
    if(pathname==='/admin/qwenwork/mail/preflight'&&method==='POST'){const b=await readJson(req);return withMailScope('qwenwork',async()=>json(res,200,await mailPreflight(b)));}
    if(pathname==='/admin/qwenwork/mail/deploy'&&method==='POST'){const b=await readJson(req);return withMailScope('qwenwork',async()=>json(res,200,await deployMailWorker(b)));}
    if(pathname==='/admin/qwenwork/mail/route'&&method==='POST'){
      const b=await readJson(req);
      return withMailScope('qwenwork',async()=>json(res,200,await configureEmailRouting(String(b.domain||''),{...b,replaceExisting:b.replaceExisting===true,confirmationFingerprint:typeof b.confirmationFingerprint==='string'?b.confirmationFingerprint:''})));
    }
    if(pathname==='/admin/qwenwork/mail/test'&&method==='POST'){const b=await readJson(req);return withMailScope('qwenwork',async()=>json(res,200,await testWorkerInbox(typeof b.inboxUrl==='string'?b.inboxUrl:undefined,typeof b.inboxSecret==='string'?b.inboxSecret:undefined)));}
    if(pathname==='/admin/qwenwork/mail/blocked/clear'&&method==='POST'){await readJson(req);return withMailScope('qwenwork',()=>{clearBlockedDomains();return json(res,200,publicMailSettings());});}
    if(pathname==='/admin/qwenwork/mail/block'&&method==='POST'){const b=await readJson(req);return withMailScope('qwenwork',()=>{markDomainBlocked(String(b.domain||''));return json(res,200,publicMailSettings());});}
  }
  if(method==='POST'&&['/admin/qwenwork/accounts','/admin/qwenwork/inspect','/admin/qwenwork/capacity'].includes(pathname)){
    const p=settings.providers.find(p=>p.kind==='qwenwork');
    if(!p)throw new GatewayError('QwenWork unavailable.',404);
    const b=await readJson(req);
    return json(res,200,pathname.endsWith('/accounts')?await qwenAccounts(p,b):
      pathname.endsWith('/capacity')?qwenCapacity(p,b.id):await qwenInspect(p));
  }
  if((pathname==='/admin/workbuddy/accounts'||pathname==='/admin/workbuddy/inspect'||pathname==='/admin/workbuddy/capacity')&&method==='POST'){
    const p=settings.providers.find(p=>p.kind==='workbuddy');
    if(!p)throw new GatewayError('WorkBuddy provider unavailable.',404);
    const b=await readJson(req);
    if(pathname.endsWith('/capacity'))return json(res,200,await workbuddyCapacity(p,String(b.id||'')));
    if(pathname.endsWith('/accounts'))return json(res,200,await workbuddyAccounts(p,b));
    return json(res,200,await inspectWorkbuddy(p));
  }
  if(pathname==='/admin/providers'&&method==='POST'){
    const b=await readJson(req);const old=settings.providers.find(p=>p.id===b.id);
    if(!['free','openai','opencode','kilo','zai','deepai','workbuddy','qwenwork','freebuff'].includes(b.kind))throw new GatewayError('Unknown provider type',400);
    if(b.kind==='qwenwork'){
      if(old?.kind!=='qwenwork')throw new GatewayError('Use the built-in QwenWork provider.',400);
      b.baseUrl=QWEN_BASE;b.apiKey='';b.models=[];
    }
    if(b.kind==='workbuddy'){
      if(old?.kind!=='workbuddy')throw new GatewayError('Use the built-in WorkBuddy provider.',400);
      b.baseUrl='https://www.codebuddy.ai';
      b.apiKey='';
      b.models=[];
    }
    if(b.kind==='zai'&&!old)throw new GatewayError('Z.ai (ZCode) is built in: switch it on and import accounts there',400);
    if(b.kind==='deepai'&&!old)throw new GatewayError('DeepAI Code is built in: switch it on and add accounts there',400);
    if(b.kind==='freebuff'&&!old)throw new GatewayError('Freebuff is built in: switch it on and configure accounts or workspace there',400);
    if(old&&b.kind!==old.kind)throw new GatewayError("A provider's type cannot be changed. Add a new provider instead.",400);
    const routes=chosenRoutes(b,old);
    // The chosen models: left as they are when the request says nothing, cleared (every model) by an empty list.
    const selected:string[]|undefined=b.selected===undefined?old?.selected:Array.isArray(b.selected)?[...new Set<string>(b.selected.filter((x:any)=>typeof x==='string'&&x.length<200))].slice(0,2000):undefined;
    if(b.autoCheckMinutes!==undefined&&!AUTO_CHECK_CHOICES.includes(Number(b.autoCheckMinutes)))throw new GatewayError('Choose how often to check from the list',400);
    if(b.kind==='kilo'&&!old&&settings.providers.some(x=>x.kind==='kilo'))throw new GatewayError('Only one Kilo provider is supported',400);
    const p:Provider={id:old?.id||(b.kind==='kilo'?KILO_ID:b.kind==='zai'?ZAI_ID:b.kind==='deepai'?DEEPAI_ID:b.kind==='freebuff'?FREEBUFF_ID:providerPrefix(b)),name:String(b.name||(b.kind==='kilo'?'Kilo Free':b.kind==='deepai'?'DeepAI Code':b.kind==='freebuff'?'Freebuff':'New provider')).slice(0,80),kind:b.kind,enabled:b.enabled===undefined?(old?old.enabled:true):b.enabled!==false,baseUrl:b.kind==='free'?'':b.kind==='zai'?ZAI_BASE:b.kind==='freebuff'?FREEBUFF_BASE:b.kind==='deepai'?(b.baseUrl?url(b.baseUrl):(old?.baseUrl||DEEPAI_BASE)):b.kind==='kilo'&&!b.baseUrl?KILO_BASE:url(b.baseUrl),apiKey:b.apiKey===mask?(old?.apiKey||''):String(b.apiKey||''),models:Array.isArray(b.models)?b.models.filter((x:any)=>typeof x==='string'&&x.length<200).slice(0,500):[],routeId:routes?.ids[0]||'',...(routes?{routes}:{}),...(b.autoCheckMinutes!==undefined?{autoCheckMinutes:Number(b.autoCheckMinutes)}:{}),...(selected?.length?{selected}:{})};
    if(p.kind==='free'&&settings.providers.some(x=>x.kind==='free'&&x.id!==p.id))throw new GatewayError('Only one adaptive Free provider is supported',400);
    if(old&&b.apiKey===mask&&old.apiKey&&p.baseUrl&&old.baseUrl&&!sameServer(p.baseUrl,old.baseUrl))throw new GatewayError('You changed the server address. Enter the API key again so the saved key is not sent to the new server.',400);
    if(old){if(!routes)delete old.routes;if(!selected?.length)delete old.selected;Object.assign(old,p);}else settings.providers.push(p);persist();if(p.kind==='freebuff')startFreebuffMaintenance();return json(res,200,{ok:true,id:p.id});
  }
  // What a compatible server lists, read with the details in the form (a provider being added) or the saved key (one being edited).
  if(pathname==='/admin/providers/detect'&&method==='POST'){
    const b=await readJson(req);const old=settings.providers.find(p=>p.id===b.id);
    if((old?.kind||b.kind)!=='openai')throw new GatewayError('Only an OpenAI-compatible server lists its models. For other types, type the model IDs.',400);
    const baseUrl=url(b.baseUrl);let apiKey=String(b.apiKey||'');
    if(b.apiKey===mask){if(!old||!sameServer(baseUrl,old.baseUrl))throw new GatewayError('You changed the server address. Enter the API key again so the saved key is not sent to the new server.',400);apiKey=old.apiKey;}
    const asked=typeof b.routeId==='string'?b.routeId:'direct';const routeId=old?(old.routes?.ids?.[0]||old.routeId||settings.routeId):(asked||settings.routeId);
    if(!settings.routes.some(r=>r.id===routeId&&r.enabled))throw new GatewayError('The network route chosen for this provider is switched off. Choose another.',400);
    return json(res,200,{models:await detectProviderModels({baseUrl,apiKey,routeId})});
  }
  if(pathname==='/admin/providers/delete'&&method==='POST'){const b=await readJson(req);if(b.id==='opencode'||b.id===KILO_ID||b.id===ZAI_ID||b.id===DEEPAI_ID||b.id===NEXAMODEL_ID||b.id===FREEBUFF_ID||settings.providers.some(p=>p.id===b.id&&(p.kind==='workbuddy'||p.kind==='qwenwork')))throw new GatewayError('Disable the built-in provider instead of deleting it',400);await removeModels(String(b.id));settings.providers=settings.providers.filter(p=>p.id!==b.id);persist();return json(res,200,{ok:true});}
  // Z.ai (ZCode) accounts & pool management: tokens stay in vault unless explicitly exported.
  if(pathname.startsWith('/admin/zai')){
    const run=async<T>(f:()=>T|Promise<T>)=>{try{return await f();}catch(e:any){if(e instanceof GatewayError)throw e;throw new GatewayError(e.message||String(e),e.status||400,'zai_account');}};
    const known=(id:unknown)=>{if(!zaiAccounts().some(a=>a.id===id))throw new GatewayError('That Z.ai account is not in the list',404);return String(id);};
    if(pathname==='/admin/zai'&&method==='GET')return json(res,200,{...publicAccounts(),pool:availabilityMatrix(),settings:zaiSettingsPublic()});
    if(pathname==='/admin/zai/availability'&&method==='GET')return json(res,200,availabilityMatrix());
    if(pathname==='/admin/zai/zcode-status'&&method==='GET')return json(res,200,await detectLocalZcode());
    if(pathname==='/admin/zai/login/status'&&method==='GET')return json(res,200,getDeviceLoginStatus());
    if(pathname==='/admin/zai/login/start'&&method==='POST'){await readJson(req);return json(res,200,await startDeviceLogin());}
    if(pathname==='/admin/zai/login/cancel'&&method==='POST'){await readJson(req);return json(res,200,cancelDeviceLogin());}
    if(pathname==='/admin/zai/import'&&method==='POST'){const b=await readJson(req);const r=await run(()=>importAccount(b.text));return json(res,200,{...r,...publicAccounts()});}
    if(pathname==='/admin/zai/import-bulk'&&method==='POST'){const b=await readJson(req,4*1024*1024);const r=await run(()=>importBulkAccounts(b.text??b.accounts));return json(res,200,{...r,pool:availabilityMatrix()});}
    if(pathname==='/admin/zai/import-app'&&method==='POST'){if(!canManageLocal(req))throw new GatewayError('Importing local ZCode credentials requires desktop or local manager access',403);const b=await readJson(req);const r=await run(()=>importLocalZcodeCredentials(typeof b.path==='string'&&b.path?b.path:undefined));return json(res,200,{...r,pool:availabilityMatrix()});}
    if(pathname==='/admin/zai/account'&&method==='POST'){const b=await readJson(req);await run(()=>updateAccount(known(b.id),b));return json(res,200,{...publicAccounts(),pool:availabilityMatrix()});}
    if(pathname==='/admin/zai/refresh'&&method==='POST'){const b=await readJson(req);const a=zaiAccounts().find(x=>x.id===known(b.id))!;await run(()=>refreshQuota(a));return json(res,200,{...publicAccounts(),pool:availabilityMatrix()});}
    if(pathname==='/admin/zai/refresh-all'&&method==='POST'){await readJson(req);return json(res,200,{...(await refreshAllQuotas()),pool:availabilityMatrix()});}
    if(pathname==='/admin/zai/remove'&&method==='POST'){const b=await readJson(req);removeAccount(known(b.id));return json(res,200,{...publicAccounts(),pool:availabilityMatrix()});}
    if(pathname==='/admin/zai/purge-drained'&&method==='POST'){const b=await readJson(req);const r=purgeDrainedAccounts(!!b.includeDead,b.reviewed===undefined?undefined:new Set<string>(Array.isArray(b.reviewed)?b.reviewed:[]));return json(res,200,{...r,...publicAccounts(),pool:availabilityMatrix()});}
    if(pathname==='/admin/zai/export'&&method==='POST'){const b=await readJson(req);res.setHeader('cache-control','no-store, private');const localDirect=!(req.headers['x-forwarded-for']||req.headers['forwarded']||req.headers['x-real-ip'])&&/^(?:127\.0\.0\.1|::1|::ffff:127\.0\.0\.1|localhost)$/i.test(clientIp(req));return json(res,200,exportAccount(known(b.id),{includePassword:localDirect}));}
    if(pathname==='/admin/zai/export-all'&&method==='POST'){await readJson(req);res.setHeader('cache-control','no-store, private');const localDirect=!(req.headers['x-forwarded-for']||req.headers['forwarded']||req.headers['x-real-ip'])&&/^(?:127\.0\.0\.1|::1|::ffff:127\.0\.0\.1|localhost)$/i.test(clientIp(req));return json(res,200,exportAllAccounts({includePassword:localDirect}));}
    if(pathname==='/admin/zai/account/password'&&method==='POST'){
      const forwarded=!!(req.headers['x-forwarded-for']||req.headers['forwarded']||req.headers['x-real-ip']);
      if(forwarded||!/^(?:127\.0\.0\.1|::1|::ffff:127\.0\.0\.1|localhost)$/i.test(clientIp(req)))throw new GatewayError('Account passwords are available on the gateway computer only',403);
      const b=await readJson(req);
      res.writeHead(200,{'content-type':'application/json; charset=utf-8','cache-control':'no-store, private',pragma:'no-cache'});
      res.end(JSON.stringify({password:accountPassword(known(b.id))}));
      return;
    }
    if(pathname==='/admin/zai/breaker/reset'&&method==='POST'){await readJson(req);edgeBreaker.reset();return json(res,200,{ok:true,breaker:edgeBreaker.status()});}
    if(pathname==='/admin/zai/settings'&&method==='POST'){
      const b=await readJson(req);const z=zaiState();const patch:Record<string,any>={};
      if(b.poolMode!==undefined){if(!['pool','single'].includes(b.poolMode))throw new GatewayError('poolMode must be pool or single',400);patch.poolMode=b.poolMode;}
      if(b.strategy!==undefined){if(!['drain_first','quota_aware','least_in_flight','lru','round_robin'].includes(b.strategy))throw new GatewayError('Unknown Z.ai pool strategy',400);patch.strategy=b.strategy;}
      if(b.maxInFlightPerAccount!==undefined)patch.maxInFlightPerAccount=bounded(b.maxInFlightPerAccount,0,64);
      if(b.maxAttempts!==undefined)patch.maxAttempts=bounded(b.maxAttempts,1,20);
      if(b.acquireWaitMs!==undefined)patch.acquireWaitMs=bounded(b.acquireWaitMs,0,60000);
      if(b.cooldownSec!==undefined)patch.cooldownSec=bounded(b.cooldownSec,0,3600);
      if(b.blockedModelCooldownSec!==undefined)patch.blockedModelCooldownSec=bounded(b.blockedModelCooldownSec,10,86400);
      if(b.balancePollSec!==undefined)patch.balancePollSec=bounded(b.balancePollSec,10,3600);
      if(b.refreshLeadSec!==undefined)patch.refreshLeadSec=bounded(b.refreshLeadSec,0,86400);
      if(b.allowTokenRefresh!==undefined)patch.allowTokenRefresh=!!b.allowTokenRefresh;
      if(b.bootstrapHarness!==undefined)patch.bootstrapHarness=!!b.bootstrapHarness;
      if(b.clientVersion!==undefined&&typeof b.clientVersion==='string'&&b.clientVersion.trim())patch.clientVersion=b.clientVersion.trim().slice(0,32);
      if(b.affinityTtlMs!==undefined)patch.affinityTtlMs=bounded(b.affinityTtlMs,0,86400000);
      if(b.upstreamReadTimeoutMs!==undefined)patch.upstreamReadTimeoutMs=bounded(b.upstreamReadTimeoutMs,1,600000);
      if(b.glm54Reasoning!==undefined){
        const p=b.glm54Reasoning;if(!p||typeof p!=='object'||Array.isArray(p))throw new GatewayError('Invalid GLM-5.4 reasoning policy',400);
        const cur=z.glm54Reasoning||{enabled:false,maxEffort:'high',thinkingHistory:'follow_client',discussBeforeDiverging:false,executionPacing:false};
        if(p.maxEffort!==undefined&&!['low','high','max'].includes(p.maxEffort))throw new GatewayError('Maximum effort must be low, high or max',400);
        if(p.thinkingHistory!==undefined&&!['follow_client','clear','preserve'].includes(p.thinkingHistory))throw new GatewayError('Unknown thinking history policy',400);
        for(const k of ['enabled','discussBeforeDiverging','executionPacing'])if(p[k]!==undefined&&typeof p[k]!=='boolean')throw new GatewayError(`${k} must be a boolean`,400);
        patch.glm54Reasoning={...cur,...Object.fromEntries(['enabled','maxEffort','thinkingHistory','discussBeforeDiverging','executionPacing'].filter(k=>p[k]!==undefined).map(k=>[k,p[k]]))};
      }
      if(b.pacing&&typeof b.pacing==='object'){const cur=z.pacing||DEFAULT_POOL_SETTINGS.pacing;patch.pacing={enabled:b.pacing.enabled!==undefined?!!b.pacing.enabled:cur.enabled,minGapMs:b.pacing.minGapMs!==undefined?bounded(b.pacing.minGapMs,0,10000):cur.minGapMs,maxGapMs:b.pacing.maxGapMs!==undefined?bounded(b.pacing.maxGapMs,0,10000):cur.maxGapMs};}
      Object.assign(z,patch);persist();return json(res,200,{ok:true,settings:zaiSettingsPublic(),pool:availabilityMatrix()});
    }
    if(pathname==='/admin/zai/captcha/status'&&method==='GET')return json(res,200,captchaPool.stats());
    if(pathname==='/admin/zai/captcha/config'&&method==='POST'){
      const b=await readJson(req);
      captchaPool.configure({size:b.size!==undefined?bounded(b.size,0,20):undefined,ttlSeconds:b.ttlSeconds!==undefined?bounded(b.ttlSeconds,15,90):undefined});
      if(captchaPool.enabled)captchaPool.start();
      return json(res,200,captchaPool.stats());
    }
    if(pathname==='/admin/zai/captcha/mint'&&method==='POST'){
      const b=await readJson(req);
      const t=await sidecarMint({scene:typeof b.scene==='string'?b.scene:undefined,region:typeof b.region==='string'?b.region:undefined,prefix:typeof b.prefix==='string'?b.prefix:undefined});
      if(!t)throw new GatewayError('Could not mint captcha ticket cleanly',502);
      return json(res,200,{ok:true,region:t.region,length:t.param.length,mintedAt:t.mintedAt});
    }
    if(pathname==='/admin/zai/claims/status'&&method==='GET'){
      return json(res,200,{batch:claimBatchStatus(),schedule:claimScheduleConfig(),weekend:weekendWindow(Date.now(),claimScheduleConfig().utcOffsetHours??8),captcha:captchaPool.stats()});
    }
    if(pathname==='/admin/zai/claims/start'&&method==='POST'){
      const b=await readJson(req);
      if(claimBatchStatus().running)throw new GatewayError('Batch claim is already running',409);
      void startClaimAll({includeAlreadyClaimed:!!b.includeAlreadyClaimed,dryRun:!!b.dryRun,planId:typeof b.planId==='string'?b.planId.trim():undefined,dailyOnly:!!b.dailyOnly,forceDirect:!!b.forceDirect}).catch(e=>logEvent('error','zai-claims',redactError(String(e?.message||e))));
      return json(res,200,claimBatchStatus());
    }
    if(pathname==='/admin/zai/claims/stop'&&method==='POST'){await readJson(req);return json(res,200,stopClaimBatch());}
    if(pathname==='/admin/zai/claims/schedule'&&method==='POST'){
      const b=await readJson(req);const cfg=claimScheduleConfig();
      if(b.enabled!==undefined)cfg.enabled=!!b.enabled;
      if(b.dailyTime!==undefined)cfg.dailyTime=parseDailyTime(String(b.dailyTime)).formatted;
      if(b.utcOffsetHours!==undefined){const off=Number(b.utcOffsetHours);if(Number.isFinite(off)&&off>=-12&&off<=14)cfg.utcOffsetHours=off;}
      persist();
      if(b.runNow)await tickClaimScheduler(Date.now(),true);
      return json(res,200,{ok:true,schedule:claimScheduleConfig(),batch:claimBatchStatus()});
    }
    if((pathname==='/admin/zai/claim'||/^\/admin\/zai\/accounts\/[^/]+\/claim(?:-(?:start|check|daily))?$/.test(pathname))&&method==='POST'){
      const b=await readJson(req);
      const m=/^\/admin\/zai\/accounts\/([^/]+)\/claim(?:-(start|check|daily))?$/.exec(pathname);
      const id=known(m?decodeURIComponent(m[1]):b.id);
      const sub=m?.[2];
      const dryRun=sub==='check'||!!b.dryRun;
      const dailyOnly=sub==='daily'||!!b.dailyOnly;
      const r=await run(()=>claimStartForAccount(id,{dryRun,dailyOnly,planId:typeof b.planId==='string'?b.planId.trim():undefined,forceDirect:!!b.forceDirect}));
      return json(res,200,{...r,...publicAccounts(),pool:availabilityMatrix()});
    }
    if(pathname==='/admin/zai/mail'&&method==='GET')return json(res,200,publicMailSettings());
    if(pathname==='/admin/zai/mail'&&method==='POST'){const b=await readJson(req);return json(res,200,updateMailSettings(b));}
    if(pathname==='/admin/zai/mail/delivery'&&method==='POST'){const b=await readJson(req);return json(res,200,await domainDeliveryStatus(String(b.domain||''),b));}
    if(pathname==='/admin/zai/mail/preflight'&&method==='POST'){const b=await readJson(req);return json(res,200,await mailPreflight(b));}
    if(pathname==='/admin/zai/mail/deploy'&&method==='POST'){const b=await readJson(req);return json(res,200,await deployMailWorker(b));}
    if(pathname==='/admin/zai/mail/route'&&method==='POST'){
      const b=await readJson(req);
      return json(res,200,await configureEmailRouting(String(b.domain||''),{...b,replaceExisting:b.replaceExisting===true,confirmationFingerprint:typeof b.confirmationFingerprint==='string'?b.confirmationFingerprint:''}));
    }
    if(pathname==='/admin/zai/mail/test'&&method==='POST'){const b=await readJson(req);return json(res,200,await testWorkerInbox(typeof b.inboxUrl==='string'?b.inboxUrl:undefined,typeof b.inboxSecret==='string'?b.inboxSecret:undefined));}
    if(pathname==='/admin/zai/mail/blocked/clear'&&method==='POST'){await readJson(req);clearBlockedDomains();return json(res,200,publicMailSettings());}
    if(pathname==='/admin/zai/mail/block'&&method==='POST'){const b=await readJson(req);markDomainBlocked(String(b.domain||''));return json(res,200,publicMailSettings());}
    if(pathname==='/admin/zai/generator'&&method==='GET'){
      return json(res,200,{settings:publicGeneratorSettings(),workers:listWorkers(),platform:process.platform,mailReady:isMailReady(),usableDomains:usableMailDomains(),autogen:autoGenerate.snapshot()});
    }
    if(pathname==='/admin/zai/generator/settings'&&method==='POST'){const b=await readJson(req);return json(res,200,{ok:true,settings:updateGeneratorSettings(b)});}
    if(pathname==='/admin/zai/generator/start'&&method==='POST'){
      const b=await readJson(req);
      if(['preparing','running','paused','stopping'].includes(autoGenerate.snapshot().status))throw new GatewayError('Finish or stop Auto Generate first',409);
      const count=b.count?bounded(b.count,1,8):1;
      const {started,error:launchError}=await launchManualWorkers(count,{
        ipSources:Array.isArray(b.ipSources)?b.ipSources:undefined,
        proxyTypes:typeof b.proxyTypes==='string'?b.proxyTypes:undefined,
        countryFilter:typeof b.countryFilter==='string'?b.countryFilter:undefined,
        pinnedProxy:typeof b.pinnedProxy==='string'?b.pinnedProxy:undefined,
        vpnMode:b.vpnMode==='single'?'single':b.vpnMode==='spread'?'spread':undefined,
        vpnPick:typeof b.vpnPick==='string'?b.vpnPick:undefined,
        captcha:typeof b.captcha==='string'?b.captcha:undefined,
        browserDisplay:['auto','desktop','virtual','headless'].includes(b.browserDisplay)?b.browserDisplay:undefined,
        claimStart:typeof b.claimStart==='boolean'?b.claimStart:undefined,
      });
      return json(res,200,{ok:true,started,...(launchError?{error:launchError}:{}),workers:listWorkers()});
    }
    if(pathname==='/admin/zai/generator/stop'&&method==='POST'){const b=await readJson(req);if(typeof b.id!=='string')autoGenerate.stop();return json(res,200,{...stopGeneratorWorker(typeof b.id==='string'?b.id:undefined),workers:listWorkers()});}
    if(pathname==='/admin/zai/generator/workers/remove'&&method==='POST'){const b=await readJson(req);return json(res,200,{...removeGeneratorWorker(typeof b.id==='string'?b.id:''),workers:listWorkers()});}
    if(pathname==='/admin/zai/generator/workers/clear'&&method==='POST'){const b=await readJson(req);return json(res,200,{...clearFinishedWorkers(b.kind==='manual'||b.kind==='autogen'?b.kind:undefined),workers:listWorkers()});}
    if(pathname==='/admin/zai/generator/logs'&&method==='GET'){const id=new URL(req.url||'/','http://x').searchParams.get('id')||'';return json(res,200,{id,logs:getWorkerLogs(id)});}
    if(['/admin/zai/generator/workers/password','/admin/zai/generator/workers/log','/admin/zai/generator/workers/open-log'].includes(pathname)&&method==='POST'){
      const action=pathname.split('/').pop() as 'password'|'log'|'open-log';
      // A same-host reverse proxy makes every request look local, so a request
      // that carries forwarding headers is never treated as the local desktop.
      const forwarded=!!(req.headers['x-forwarded-for']||req.headers['forwarded']||req.headers['x-real-ip']);
      if(action!=='log'&&(forwarded||!/^(?:127\.0\.0\.1|::1|::ffff:127\.0\.0\.1|localhost)$/i.test(clientIp(req))))throw new GatewayError('This action is available on the gateway computer only',403);
      const b=await readJson(req);
      const r=await getWorkerDetails(typeof b.id==='string'?b.id:'',b.startedAt,action);
      res.setHeader('Cache-Control','no-store');
      return json(res,200,r);
    }
    if(pathname==='/admin/zai/generator/import-results'&&method==='POST'){await readJson(req);const r=await importGeneratedResultFiles();return json(res,200,{...r,...publicAccounts(),pool:availabilityMatrix()});}
    if(pathname==='/admin/zai/autogen'&&method==='GET')return json(res,200,{status:autoGenerate.snapshot(),savedConfig:autoGenerate.savedConfig()});
    if(pathname==='/admin/zai/autogen/config'&&method==='POST'){const b=await readJson(req);return json(res,200,{ok:true,savedConfig:autoGenerate.saveConfig(b),status:autoGenerate.snapshot()});}
    if(pathname==='/admin/zai/autogen/start'&&method==='POST'){const b=await readJson(req);return json(res,200,await autoGenerate.start(Object.keys(b).length?b:undefined));}
    if(pathname==='/admin/zai/autogen/pause'&&method==='POST'){await readJson(req);return json(res,200,autoGenerate.pause());}
    if(pathname==='/admin/zai/autogen/resume'&&method==='POST'){await readJson(req);return json(res,200,await autoGenerate.resume());}
    if(pathname==='/admin/zai/autogen/stop'&&method==='POST'){await readJson(req);return json(res,200,autoGenerate.stop());}
    if(pathname==='/admin/zai/autogen/reset'&&method==='POST'){await readJson(req);return json(res,200,autoGenerate.reset());}
    if(pathname==='/admin/zai/doctor'&&method==='GET')return json(res,200,await runDoctor(true));
    if(pathname==='/admin/zai/doctor/repair'&&method==='GET')return json(res,200,repairStatus());
    if(pathname==='/admin/zai/doctor/repair'&&method==='POST'){
      const b=await readJson(req);const action=['venv','deps','chromium','all'].includes(b.action)?b.action:'all';
      void runEnvironmentRepair(action);
      return json(res,200,repairStatus());
    }
    if(pathname==='/admin/zai/client-sync'&&method==='GET')return json(res,200,inspectKiloConfig());
    if(pathname==='/admin/zai/client-sync'&&method==='POST'){const b=await readJson(req);const customPath=typeof b.path==='string'&&b.path.trim()?b.path.trim():undefined;if(customPath&&!canManageLocal(req))throw new GatewayError('Syncing a custom client config path requires desktop or local manager access',403);return json(res,200,syncKiloReasoning({dryRun:!!b.dryRun,path:customPath}));}
    if(pathname==='/admin/zai/proxies'&&method==='GET')return json(res,200,zaiProxyStatus());
    if(pathname==='/admin/zai/proxies/verify'&&method==='POST'){
      const b=await readJson(req);
      if(typeof b.preset==='string'&&['balanced','thorough','fast'].includes(b.preset)){proxyFilterState().preset=b.preset;persist();}
      void verifyPoolForZaiSignup({action:['all','verify','recheck','countries'].includes(b.action)?b.action:'verify',concurrency:b.concurrency?bounded(b.concurrency,1,1000):undefined,timeoutMs:b.timeoutMs?bounded(b.timeoutMs,2000,30000):undefined,limit:b.limit?bounded(b.limit,1,150000):undefined});
      return json(res,200,zaiProxyStatus());
    }
    if(pathname==='/admin/zai/proxies/stop'&&method==='POST'){await readJson(req);stopZaiProxyVerify();return json(res,200,zaiProxyStatus());}
    if(pathname==='/admin/zai/proxies/clear'&&method==='POST'){const b=await readJson(req);const w=['used','bad','dead','all'].includes(b.which)?b.which:'all';await clearZaiProxyLists(w);return json(res,200,zaiProxyStatus());}
    if(pathname==='/admin/zai/proxies/mark'&&method==='POST'){const b=await readJson(req);if(typeof b.url==='string'&&['used','bad','dead'].includes(b.outcome))await markZaiProxyOutcome(b.url,b.outcome);return json(res,200,zaiProxyStatus());}
    if(pathname==='/admin/zai/captcha-cards'&&method==='GET'){const q=new URL(req.url||'','http://localhost').searchParams.get('kind');const kind=q==='manual'||q==='autogen'?q:undefined;return json(res,200,listCaptchaCards(kind));}
    if(pathname==='/admin/zai/captcha-cards/solve'&&method==='POST'){const b=await readJson(req);return json(res,200,submitCaptchaCardSolve(String(b.id||''),b.distance));}
    if(pathname==='/admin/zai/captcha-cards/refresh'&&method==='POST'){const b=await readJson(req);return json(res,200,refreshCaptchaCard(String(b.id||'')));}
    if(pathname==='/admin/zai/captcha-cards/abandon'&&method==='POST'){const b=await readJson(req);return json(res,200,abandonCaptchaCard(String(b.id||'')));}
    if(pathname==='/admin/zai/captcha-cards/publish'&&method==='POST'){const b=await readJson(req,4*1024*1024);return json(res,200,publishCaptchaCard(b));}
    if(pathname==='/admin/zai/captcha-cards/wait'&&method==='GET'){const sp=new URL(req.url||'','http://localhost').searchParams;const id=String(sp.get('id')||'').trim();if(!id)throw new GatewayError('id is required',400);const timeoutMs=Number(sp.get('timeoutMs')||25000);const ac=new AbortController();const onClose=()=>{if(!res.writableEnded)ac.abort();};res.once('close',onClose);try{const result=await waitForCaptchaAction(id,Number.isFinite(timeoutMs)?timeoutMs:25000,ac.signal);if(res.writableEnded||res.destroyed)return;return json(res,200,result);}finally{res.off?.('close',onClose);res.removeListener?.('close',onClose);}}
    if(pathname==='/admin/zai/captcha-cards/resolve'&&method==='POST'){const b=await readJson(req);return json(res,200,resolveCaptchaCard(String(b.id||''),String(b.outcome||'')));}
    const cardImg=method==='GET'&&/^\/admin\/zai\/captcha-cards\/([a-f0-9]{12,64})\/img\/(bg|piece)$/i.exec(pathname);
    if(cardImg){const {bytes,contentType}=getCaptchaCardImage(cardImg[1],cardImg[2] as 'bg'|'piece');res.writeHead(200,{'content-type':contentType,'content-length':String(bytes.length),'cache-control':'private, max-age=300'});res.end(bytes);return;}
  }
  // DeepAI Code accounts & pool management: API keys stay in vault and are masked in all admin responses.
  if(pathname==='/admin/deepai'||pathname.startsWith('/admin/deepai/')){
    const statePayload=()=>({accounts:deepaiAccounts().map(a=>publicDeepaiAccount(a)),pool:deepaiAvailability(),settings:publicDeepaiSettings()});
    const knownDeepai=(id:unknown)=>{if(!deepaiAccounts().some(a=>a.id===id))throw new GatewayError('That DeepAI account is not in the list',404);return String(id);};
    if(pathname==='/admin/deepai'&&method==='GET')return json(res,200,statePayload());
    if(pathname==='/admin/deepai/availability'&&method==='GET')return json(res,200,deepaiAvailability());
    if(pathname==='/admin/deepai/app-status'&&method==='GET')return json(res,200,detectLocalDeepai());
    if(pathname==='/admin/deepai/login/status'&&method==='GET')return json(res,200,getDeepaiLoginStatus());
    if(pathname==='/admin/deepai/login/start'&&method==='POST'){await readJson(req);return json(res,200,await startDeepaiLogin());}
    if(pathname==='/admin/deepai/login/cancel'&&method==='POST'){await readJson(req);return json(res,200,cancelDeepaiLogin());}
    if(pathname==='/admin/deepai/login/callback'&&method==='POST'){
      const b=await readJson(req);
      const r=await submitDeepaiLoginCallback({url:typeof b.url==='string'?b.url:undefined,code:typeof b.code==='string'?b.code:undefined,state:typeof b.state==='string'?b.state:undefined});
      return json(res,200,{...r,...statePayload()});
    }
    if(pathname==='/admin/deepai/import-app'&&method==='POST'){
      if(!canManageLocal(req))throw new GatewayError('Importing local DeepAI desktop credentials requires desktop or local manager access',403);
      const b=await readJson(req);
      const r=await importLocalDeepaiCredentials(typeof b.path==='string'&&b.path?b.path:undefined);
      return json(res,200,{...r,...statePayload()});
    }
    if(pathname==='/admin/deepai/add'&&method==='POST'){
      const b=await readJson(req);
      const r=addManualDeepaiAccount({apiKey:b.apiKey,name:b.name,group:b.group,isPro:b.isPro});
      return json(res,200,{...r,...statePayload()});
    }
    if(pathname==='/admin/deepai/account'&&method==='POST'){
      const b=await readJson(req);
      const updated=updateDeepaiAccount(knownDeepai(b.id),b);
      return json(res,200,{account:updated,...statePayload()});
    }
    if(pathname==='/admin/deepai/remove'&&method==='POST'){
      const b=await readJson(req);
      removeDeepaiAccount(knownDeepai(b.id));
      return json(res,200,statePayload());
    }
    if(pathname==='/admin/deepai/probe'&&method==='POST'){
      const b=await readJson(req);
      const acct=deepaiAccounts().find(x=>x.id===knownDeepai(b.id))!;
      const resProbe=await probeAccountTheos(acct,{strict:true,timeoutMs:20_000});
      return json(res,200,{probe:resProbe,...statePayload()});
    }
    if(pathname==='/admin/deepai/probe-all'&&method==='POST'){
      const b=await readJson(req);
      const resAll=await probeAllDeepaiAccounts({staleOnly:!!b.staleOnly,group:typeof b.group==='string'?b.group:undefined});
      return json(res,200,{summary:resAll,...statePayload()});
    }
    if(pathname==='/admin/deepai/usage'&&method==='POST'){
      const b=await readJson(req);
      const acct=deepaiAccounts().find(x=>x.id===knownDeepai(b.id))!;
      const usageData=await fetchDeepaiUsageSummary(acct);
      return json(res,200,{account:acct.id,username:acct.name,usage:usageData});
    }
    if(pathname==='/admin/deepai/detect-lane'&&method==='POST'){
      const b=await readJson(req);
      const acct=(typeof b.id==='string'&&b.id)?deepaiAccounts().find(x=>x.id===b.id):deepaiAccounts().find(x=>x.enabled);
      if(!acct)throw new GatewayError('Add or enable a DeepAI account first to probe the lane version',400);
      const resLane=await detectDeepaiLane(acct);
      if(resLane.error&&!resLane.lane)throw new GatewayError(resLane.error,502,'upstream_error');
      return json(res,200,{ok:true,lane:resLane.lane,...statePayload()});
    }
    if(pathname==='/admin/deepai/routing'&&method==='GET')return json(res,200,deepaiFixRoutingStatus());
    if(pathname==='/admin/deepai/routing/fix'&&method==='POST'){const b=await readJson(req);return json(res,200,startDeepaiFixRouting({fromPool:b.fromPool===true,chatModel:typeof b.chatModel==='string'&&b.chatModel?b.chatModel:undefined}));}
    if(pathname==='/admin/deepai/routing/stop'&&method==='POST'){await readJson(req);stopDeepaiFixRouting();return json(res,200,deepaiFixRoutingStatus());}
    if(pathname==='/admin/deepai/routing/clear'&&method==='POST'){await readJson(req);return json(res,200,clearDeepaiCleanProxies());}
    if(pathname==='/admin/deepai/routing/retest'&&method==='POST'){
      const b=await readJson(req);
      return json(res,200,await retestDeepaiCleanProxies({model:typeof b.model==='string'&&b.model?b.model:undefined,pruneDead:b.pruneDead!==false}));
    }
    if(pathname==='/admin/deepai/routing/test'&&method==='POST'){
      const b=await readJson(req);
      return json(res,200,await testDeepaiProxyModel({model:typeof b.model==='string'&&b.model?b.model:undefined,proxyUrl:typeof b.proxyUrl==='string'&&b.proxyUrl?b.proxyUrl:undefined}));
    }
    if(pathname==='/admin/deepai/routing/remove'&&method==='POST'){
      const b=await readJson(req);
      if(typeof b.url!=='string'||!b.url.trim())throw new GatewayError('Proxy URL is required',400);
      return json(res,200,removeDeepaiCleanProxy(b.url.trim()));
    }
    if(pathname==='/admin/deepai/settings'&&method==='POST'){
      const b=await readJson(req);
      const d=deepaiState();
      const patch:Record<string,any>={};
      if(b.origin!==undefined){patch.origin=b.origin?url(b.origin):'';}
      if(b.lane!==undefined){
        const laneStr=String(b.lane||'').trim();
        if(laneStr&&!/^[a-zA-Z0-9]{1,16}$/.test(laneStr))throw new GatewayError('DeepAI lane must be 1 to 16 alphanumeric characters',400);
        patch.lane=laneStr;
      }
      if(b.checkInBudgetMs!==undefined)patch.checkInBudgetMs=bounded(b.checkInBudgetMs,500,60000);
      if(b.maxRetries!==undefined)patch.maxRetries=bounded(b.maxRetries,0,10);
      if(b.maxInFlightPerAccount!==undefined)patch.maxInFlightPerAccount=bounded(b.maxInFlightPerAccount,0,64);
      if(b.contextBodyBytes!==undefined)patch.contextBodyBytes=bounded(b.contextBodyBytes,16384,2097152);
      if(b.bodyCapMode!==undefined){if(!['warn','reject'].includes(b.bodyCapMode))throw new GatewayError('bodyCapMode must be warn or reject',400);patch.bodyCapMode=b.bodyCapMode;}
      if(b.presetDesktopShape!==undefined){if(typeof b.presetDesktopShape!=='boolean')throw new GatewayError('presetDesktopShape must be a boolean',400);patch.presetDesktopShape=b.presetDesktopShape;}
      if(b.requestTimeoutMs!==undefined)patch.requestTimeoutMs=bounded(b.requestTimeoutMs,1000,600000);
      let proofChanged=false;
      if(b.proofHelper!==undefined){
        const hp=String(b.proofHelper||'').trim();
        if(hp!==(d.proofHelper||'')){
          if(!canManageLocal(req))throw new GatewayError('Configuring local proof helper requires desktop or local manager access',403);
          if(hp&&(!isValidProofHelperPath(hp)||!path.isAbsolute(hp)))throw new GatewayError('Proof helper path must be an absolute path',400);
          patch.proofHelper=hp;proofChanged=true;
        }
      }
      if(b.proofMode!==undefined){
        if(!['off','random','helper'].includes(b.proofMode))throw new GatewayError('proofMode must be off, random, or helper',400);
        if(b.proofMode==='helper'&&!canManageLocal(req))throw new GatewayError('Enabling local proof helper requires desktop or local manager access',403);
        if(d.proofMode!==b.proofMode){patch.proofMode=b.proofMode;proofChanged=true;}
      }
      Object.assign(d,patch);
      if(proofChanged)closeDeepaiProofHelpers();
      persist();
      return json(res,200,{ok:true,...statePayload()});
    }
    throw new GatewayError('Endpoint not found',404);
  }
  if(pathname.startsWith('/admin/freebuff')){
    const freebuffPayload=()=>{
      const f=freebuffState();
      let pending=null;
      try{pending=readPendingJournal(resolvePendingPath(f.workspace?.pendingPath));}catch{}
      const prices=freebuffAccounts().find(a=>a.enabled&&a.freebucks?.prices)?.freebucks?.prices
        ??freebuffAccounts().find(a=>a.freebucks?.prices)?.freebucks?.prices;
      return {
        accounts:freebuffAccounts().map(a=>publicFreebuffAccount(a)),
        pool:freebuffAvailability(),
        settings:publicFreebuffSettings(),
        models:listFreebuffModels(new Date(),freebuffCatalogManager.liveRows(),prices,freebuffPolicy),
        catalog:freebuffCatalogManager.summary(),
        deviceKey:freebuffDeviceSigner.status(),
        login:getFreebuffLoginStatus(),
        ads:freebuffAds.snapshot(),
        pending,
        deviceWorker:freebuffDeviceWorker.status(),
      };
    };
    const knownFreebuff=(id:unknown)=>{
      if(!freebuffAccounts().some(a=>a.id===id))throw new GatewayError('Freebuff account not found',404);
      return String(id);
    };
    const pickBearerOrThrow=(id:unknown)=>{
      if(id!==undefined&&id!==''){
        const acct=freebuffAccounts().find(x=>x.id===knownFreebuff(id))!;
        if(acct.kind!=='bearer')throw new GatewayError('This action applies only to Bearer PAT accounts',400);
        return acct;
      }
      const acct=peekFreebuffAccount('bearer')||freebuffAccounts().find(a=>a.kind==='bearer');
      if(!acct)throw new GatewayError('Add or enable a Freebuff Bearer PAT account first',400);
      return acct;
    };
    const syncFreebuffCatalogIfEnabled=()=>{
      if(settings.providers.some(p=>p.kind==='freebuff'&&p.enabled))void discover(FREEBUFF_ID).catch(()=>{});
    };
    if(pathname==='/admin/freebuff'&&method==='GET')return json(res,200,freebuffPayload());
    if(pathname==='/admin/freebuff/availability'&&method==='GET')return json(res,200,freebuffAvailability());
    if(pathname==='/admin/freebuff/login/start'&&method==='POST'){
      await readJson(req);
      const login=await startFreebuffLogin({allowLoopback:canManageLocal(req),routeId:freebuffRouteId()});
      return json(res,200,{...freebuffPayload(),login});
    }
    if(pathname==='/admin/freebuff/login/status'&&method==='GET'){
      return json(res,200,{login:getFreebuffLoginStatus()});
    }
    if(pathname==='/admin/freebuff/login/cancel'&&method==='POST'){
      await readJson(req);
      const login=cancelFreebuffLogin();
      return json(res,200,{...freebuffPayload(),login});
    }
    if(pathname==='/admin/freebuff/add'&&method==='POST'){
      const b=await readJson(req);
      const r=addFreebuffAccount({token:b.token,name:b.name,kind:b.kind==='cookie'||b.kind==='bearer'?b.kind:undefined});
      syncFreebuffCatalogIfEnabled();
      return json(res,200,{created:r.created,...freebuffPayload()});
    }
    if(pathname==='/admin/freebuff/import'&&method==='POST'){
      const b=await readJson(req,4*1024*1024);
      const r=importFreebuffAccounts(b.text??b.tokens??b.accounts??b);
      syncFreebuffCatalogIfEnabled();
      return json(res,200,{...r,...freebuffPayload()});
    }
    if(pathname==='/admin/freebuff/export'&&method==='POST'){
      await readJson(req);
      res.setHeader('cache-control','no-store, private');
      return json(res,200,exportFreebuffAccounts());
    }
    if(pathname==='/admin/freebuff/account'&&method==='POST'){
      const b=await readJson(req);
      const id=knownFreebuff(b.id);
      if(b.resetBreaker===true)resetFreebuffBreaker(id);
      const acct=updateFreebuffAccount(id,{name:typeof b.name==='string'?b.name:undefined,enabled:typeof b.enabled==='boolean'?b.enabled:undefined,kind:b.kind==='cookie'||b.kind==='bearer'?b.kind:undefined});
      syncFreebuffCatalogIfEnabled();
      return json(res,200,{account:publicFreebuffAccount(acct),...freebuffPayload()});
    }
    if(pathname==='/admin/freebuff/account/logout'&&method==='POST'){
      const b=await readJson(req);
      const acct=pickBearerOrThrow(b.id);
      await freebuffLogoutAccount(acct,freebuffRouteId());
      return json(res,200,{ok:true,...freebuffPayload()});
    }
    if(pathname==='/admin/freebuff/account/session'&&method==='POST'){
      const b=await readJson(req);
      const acct=pickBearerOrThrow(b.id);
      const routeId=freebuffRouteId();
      const action=String(b.action||'');
      const model=String(b.model||'deepseek/deepseek-v4-flash');
      if(action==='renew'){
        const instanceId=await freebuffSessions.renew(acct,model,routeId);
        return json(res,200,{ok:true,instanceId,...freebuffPayload()});
      }
      if(action==='takeover'){
        if(typeof b.takeoverInstanceId!=='string'||!b.takeoverInstanceId.trim())throw new GatewayError('takeoverInstanceId is required',400);
        const instanceId=await freebuffSessions.takeover(acct,model,b.takeoverInstanceId.trim(),routeId);
        return json(res,200,{ok:true,instanceId,...freebuffPayload()});
      }
      if(action==='reuse'){
        const session=await freebuffSessions.reuse(acct,routeId);
        return json(res,200,{ok:true,session,...freebuffPayload()});
      }
      if(action==='release'){
        const released=await freebuffSessions.release(acct,routeId);
        return json(res,200,{ok:released,...freebuffPayload()});
      }
      throw new GatewayError('session action must be renew, takeover, reuse, or release',400);
    }
    if(pathname==='/admin/freebuff/remove'&&method==='POST'){
      const b=await readJson(req);
      removeFreebuffAccount(knownFreebuff(b.id));
      syncFreebuffCatalogIfEnabled();
      return json(res,200,freebuffPayload());
    }
    if(pathname==='/admin/freebuff/probe'&&method==='POST'){
      const b=await readJson(req);
      const acct=freebuffAccounts().find(x=>x.id===knownFreebuff(b.id))!;
      const probe=await probeFreebuffAccount(acct);
      return json(res,200,{probe,...freebuffPayload()});
    }
    if(pathname==='/admin/freebuff/probe-all'&&method==='POST'){
      await readJson(req);
      const summary=await probeAllFreebuffAccounts();
      return json(res,200,{summary,...freebuffPayload()});
    }
    if(pathname==='/admin/freebuff/catalog/refresh'&&method==='POST'){
      const b=await readJson(req);
      const routeId=freebuffRouteId();
      const targets=b.id?[pickBearerOrThrow(b.id)]:freebuffAccounts().filter(a=>a.enabled&&a.kind==='bearer');
      if(!targets.length)throw new GatewayError('No enabled Bearer PAT accounts available to fetch catalog',400);
      let ok=0;let unsupported=0;let error=0;
      for(const a of targets){
        const r=await freebuffCatalogManager.fetchForAccount(a,routeId);
        if(r.kind==='ok')ok++;else if(r.kind==='unsupported')unsupported++;else error++;
      }
      if(settings.providers.some(p=>p.kind==='freebuff'&&p.enabled))void discover(FREEBUFF_ID).catch(()=>{});
      return json(res,200,{result:{ok,unsupported,error},...freebuffPayload()});
    }
    if(pathname==='/admin/freebuff/device-key/rotate'&&method==='POST'){
      if(!canManageLocal(req))throw new GatewayError('Rotating the device signing key requires desktop or local manager access',403);
      await readJson(req);
      const rotated=await freebuffDeviceSigner.rotateKey();
      return json(res,200,{rotated,...freebuffPayload()});
    }
    if(pathname==='/admin/freebuff/ads/policy'&&method==='POST'){
      const b=await readJson(req);
      const acct=pickBearerOrThrow(b.id);
      const policy=await freebuffAds.fetchPolicy(acct.token,freebuffRouteId());
      return json(res,200,{policy,...freebuffPayload()});
    }
    if(pathname==='/admin/freebuff/proposals'&&method==='POST'){
      const b=await readJson(req);
      const acct=pickBearerOrThrow(b.id);
      const result=await freebuffFetchProposals(acct.token,{workspace:typeof b.workspace==='string'?b.workspace:undefined,repo:typeof b.repo==='string'?b.repo:undefined},freebuffRouteId());
      return json(res,200,{result,...freebuffPayload()});
    }
    if(pathname==='/admin/freebuff/tools/run'&&method==='POST'){
      const b=await readJson(req);
      const acct=pickBearerOrThrow(b.id);
      const tool=String(b.tool||'');
      const result=await dispatchFreebuffTool(acct.token,tool,(b.input&&typeof b.input==='object'?b.input:b),freebuffRouteId());
      return json(res,200,{ok:true,tool,result,...freebuffPayload()});
    }
    if(pathname==='/admin/freebuff/ad-refresh'&&method==='POST'){
      const b=await readJson(req);
      const acct=freebuffAccounts().find(x=>x.id===knownFreebuff(b.id))!;
      if(acct.kind!=='bearer')throw new GatewayError('Ad refresh applies only to Bearer PAT accounts',400);
      const refreshed=await freebuffAds.refresh(acct.token,freebuffRouteId());
      return json(res,200,{ok:refreshed,...freebuffPayload()});
    }
    if(pathname==='/admin/freebuff/threads'&&method==='POST'){
      const b=await readJson(req);
      const acct=freebuffAccounts().find(x=>x.id===knownFreebuff(b.id))!;
      if(acct.kind!=='cookie')throw new GatewayError('Threads belong to Web Cookie accounts',400);
      const data=await webListThreads(acct.token,freebuffRouteId());
      return json(res,200,{accountId:acct.id,...data});
    }
    if(pathname==='/admin/freebuff/threads/delete'&&method==='POST'){
      const b=await readJson(req);
      const acct=freebuffAccounts().find(x=>x.id===knownFreebuff(b.id))!;
      if(acct.kind!=='cookie')throw new GatewayError('Threads belong to Web Cookie accounts',400);
      if(typeof b.threadId!=='string'||!b.threadId.trim())throw new GatewayError('threadId is required',400);
      const deleted=await webDeleteThread(acct.token,b.threadId.trim(),freebuffRouteId());
      return json(res,200,{ok:true,deleted});
    }
    if(pathname==='/admin/freebuff/workspace/reconcile'&&method==='POST'){
      await readJson(req);
      const client=createConfiguredWorkspaceClient();
      const result=await client.reconcilePending(freebuffRouteId());
      return json(res,200,{result,...freebuffPayload()});
    }
    if(pathname==='/admin/freebuff/workspace/clear-pending'&&method==='POST'){
      await readJson(req);
      const f=freebuffState();
      const cleared=clearPendingJournal(resolvePendingPath(f.workspace?.pendingPath));
      return json(res,200,{cleared,...freebuffPayload()});
    }
    if(pathname==='/admin/freebuff/device-worker/derive'&&method==='POST'){
      if(!canManageLocal(req))throw new GatewayError('Inspecting local folder identity requires desktop or local manager access',403);
      const b=await readJson(req);
      const derived=deriveDeviceWorkerBinding({
        cwd:String(b.cwd||freebuffState().deviceWorker?.cwd||''),
        apiBase:typeof b.apiBase==='string'?b.apiBase:undefined,
        bearerAccountId:typeof b.bearerAccountId==='string'?b.bearerAccountId:undefined,
        installId:typeof b.installId==='string'?b.installId:undefined,
      });
      return json(res,200,{ok:true,derived});
    }
    if(pathname==='/admin/freebuff/device-worker/start'&&method==='POST'){
      if(!canManageLocal(req))throw new GatewayError('Starting the local device worker requires desktop or local manager access',403);
      await readJson(req);
      const status=await freebuffDeviceWorker.start(freebuffRouteId());
      return json(res,200,{ok:true,status,...freebuffPayload()});
    }
    if(pathname==='/admin/freebuff/device-worker/stop'&&method==='POST'){
      await readJson(req);
      const stopped=freebuffDeviceWorker.stop();
      return json(res,200,{ok:true,stopped,...freebuffPayload()});
    }
    if(pathname==='/admin/freebuff/settings'&&method==='POST'){
      const b=await readJson(req);
      const f=freebuffState();
      const topPatch:Partial<typeof f>={};
      if(b.transportMode!==undefined){
        if(!['auto','workspace','web_cookie','bearer'].includes(b.transportMode))throw new GatewayError('transportMode must be auto, workspace, web_cookie, or bearer',400);
        topPatch.transportMode=b.transportMode;
      }
      if(b.baseUrl!==undefined)topPatch.baseUrl=b.baseUrl?url(b.baseUrl):'https://www.codebuff.com';
      if(b.webHost!==undefined)topPatch.webHost=b.webHost?url(b.webHost):FREEBUFF_BASE;
      if(Array.isArray(b.fallbackChain))topPatch.fallbackChain=b.fallbackChain.map((x:any)=>String(x||'').trim()).filter(Boolean).slice(0,20);
      if(b.keepalive!==undefined)topPatch.keepalive=!!b.keepalive;
      if(b.threadCleanupIntervalSec!==undefined)topPatch.threadCleanupIntervalSec=bounded(b.threadCleanupIntervalSec,0,86400);
      if(b.requestTimeoutMs!==undefined)topPatch.requestTimeoutMs=bounded(b.requestTimeoutMs,1000,600000);
      if(b.catalogEnabled!==undefined)topPatch.catalogEnabled=!!b.catalogEnabled;
      if(b.deviceSigningEnabled!==undefined)topPatch.deviceSigningEnabled=!!b.deviceSigningEnabled;
      if(b.compressRequests!==undefined)topPatch.compressRequests=!!b.compressRequests;
      if(b.multiSession!==undefined)topPatch.multiSession=!!b.multiSession;
      if(b.cliVersion!==undefined){
        const v=String(b.cliVersion||'').trim();
        if(!v||v.length>32)throw new GatewayError('cliVersion must be 1-32 characters',400);
        topPatch.cliVersion=v;
      }

      let nextWs=f.workspace;
      if(b.workspace&&typeof b.workspace==='object'){
        const cur=f.workspace||{enabled:false,workspaceId:'',projectId:'',deviceSessionId:'',bindingId:'',instanceId:'',model:'deepseek/deepseek-v4-flash',effort:'high' as const};
        let pendingPath=cur.pendingPath;
        if(b.workspace.pendingPath!==undefined){
          const rawPending=String(b.workspace.pendingPath||'').trim();
          if(rawPending){
            if(!canManageLocal(req))throw new GatewayError('Configuring workspace pendingPath requires desktop or local manager access',403);
            resolvePendingPath(rawPending);
          }
          pendingPath=rawPending;
        }
        const rawCookie=typeof b.workspace.cookie==='string'?b.workspace.cookie.trim():'';
        nextWs={
          ...cur,
          ...(b.workspace.enabled!==undefined?{enabled:!!b.workspace.enabled}:{}),
          ...(b.workspace.workspaceId!==undefined?{workspaceId:String(b.workspace.workspaceId||'').trim()}:{}),
          ...(b.workspace.projectId!==undefined?{projectId:String(b.workspace.projectId||'').trim()}:{}),
          ...(b.workspace.deviceSessionId!==undefined?{deviceSessionId:String(b.workspace.deviceSessionId||'').trim()}:{}),
          ...(b.workspace.bindingId!==undefined?{bindingId:String(b.workspace.bindingId||'').trim()}:{}),
          ...(b.workspace.instanceId!==undefined?{instanceId:String(b.workspace.instanceId||'').trim()}:{}),
          ...(b.workspace.model!==undefined?{model:String(b.workspace.model||'').trim()}:{}),
          ...(b.workspace.effort!==undefined?{effort:(['low','medium','high'].includes(b.workspace.effort)?b.workspace.effort:'high') as 'low'|'medium'|'high'}:{}),
          ...(b.workspace.cookieAccountId!==undefined?{cookieAccountId:String(b.workspace.cookieAccountId||'').trim()}:{}),
          ...(b.workspace.clearCookie===true?{cookie:''}:rawCookie&&rawCookie!==mask?{cookie:rawCookie}:{}),
          ...(pendingPath!==undefined?{pendingPath}:{}),
        };
        if(nextWs.enabled)validateWorkspaceConfig(nextWs,true);
      }

      let nextDw=f.deviceWorker;
      if(b.deviceWorker&&typeof b.deviceWorker==='object'){
        if(!canManageLocal(req))throw new GatewayError('Configuring the local device worker requires desktop or local manager access',403);
        const cur=f.deviceWorker||{enabled:false,cwd:'',deviceId:'',bindingId:'',projectId:'',projectName:'Freebuff'};
        const rawToken=typeof b.deviceWorker.bearerToken==='string'?b.deviceWorker.bearerToken.trim():'';
        nextDw={
          ...cur,
          ...(b.deviceWorker.enabled!==undefined?{enabled:!!b.deviceWorker.enabled}:{}),
          ...(b.deviceWorker.cwd!==undefined?{cwd:String(b.deviceWorker.cwd||'').trim()}:{}),
          ...(b.deviceWorker.deviceId!==undefined?{deviceId:String(b.deviceWorker.deviceId||'').trim()}:{}),
          ...(b.deviceWorker.bindingId!==undefined?{bindingId:String(b.deviceWorker.bindingId||'').trim()}:{}),
          ...(b.deviceWorker.projectId!==undefined?{projectId:String(b.deviceWorker.projectId||'').trim()}:{}),
          ...(b.deviceWorker.projectName!==undefined?{projectName:String(b.deviceWorker.projectName||'').trim()||'Freebuff'}:{}),
          ...(b.deviceWorker.bearerAccountId!==undefined?{bearerAccountId:String(b.deviceWorker.bearerAccountId||'').trim()}:{}),
          ...(b.deviceWorker.clearBearerToken===true?{bearerToken:''}:rawToken&&rawToken!==mask?{bearerToken:rawToken}:{}),
          ...(b.deviceWorker.apiBase!==undefined?{apiBase:b.deviceWorker.apiBase?url(b.deviceWorker.apiBase):'https://www.codebuff.com'}:{}),
          ...(b.deviceWorker.safetyMode!==undefined?{safetyMode:(()=>{const m=b.deviceWorker.safetyMode;if(m!=='read_only'&&m!=='full_tools')throw new GatewayError('deviceWorker.safetyMode must be read_only or full_tools',400);return m;})()}:{}),
          ...(b.deviceWorker.installId!==undefined?{installId:String(b.deviceWorker.installId||'').trim()}:{}),
        };
        if(nextDw.enabled)validateDeviceWorkerConfig(nextDw,true);
      }

      Object.assign(f,topPatch);
      if(nextWs!==undefined)f.workspace=nextWs;
      if(nextDw!==undefined)f.deviceWorker=nextDw;
      persist();
      startFreebuffMaintenance();
      if(settings.providers.some(p=>p.kind==='freebuff'&&p.enabled))void discover(FREEBUFF_ID).catch(()=>{});
      return json(res,200,{ok:true,...freebuffPayload()});
    }
    throw new GatewayError('Endpoint not found',404);
  }
  if(pathname==='/admin/routes'&&method==='POST'){
    const b=await readJson(req);if(!['proxy','relay','warp'].includes(b.kind))throw new GatewayError('Choose proxy, relay, or WARP',400);
    const old=settings.routes.find(r=>r.id===b.id);if(old&&(old.id==='direct'||old.id==='proxy-pool'||old.id===DEEPAI_CLEAN_ROUTE_ID||old.managed||old.ephemeral))throw new GatewayError('This route is managed by Polygate and cannot be edited',409);
    if(old&&b.url===publicSettings().routes.find(r=>r.id===old.id)?.url)b.url=old.url;
    const route:Route={id:old?.id||'r-'+randomBytes(4).toString('hex'),name:String(b.name||'New route').slice(0,80),kind:b.kind,url:b.kind==='warp'?(b.url?url(b.url,['http:','https:','socks5:']):`socks5://127.0.0.1:${settings.warpProxyPort}`):url(b.url,b.kind==='proxy'?['http:','https:','socks4:','socks5:']:['https:','http:']),token:b.token===mask?old?.token:String(b.token||''),enabled:b.enabled!==false,models:Array.isArray(b.models)?b.models.map(String).slice(0,100):[],buffered:!!b.buffered};
    // A relay holds an access token that every request sends; over plain http it would cross the network readable, so http is only for a relay on this computer.
    if(route.kind==='relay'&&route.url.startsWith('http:')&&!['127.0.0.1','localhost','[::1]'].includes(new URL(route.url).hostname))throw new GatewayError('A relay must use https://, because its access token is sent with every request. Plain http:// is only allowed for a relay on this computer.',400);
    if(old&&b.token===mask&&old.token&&!sameServer(route.url,old.url))throw new GatewayError('You changed the address. Enter the access token again so the saved token is not sent to the new server.',400);
    if(old&&!route.enabled&&old.enabled){if(old.id===settings.routeId)throw new GatewayError('Select another route before disabling this one',409);const only=soleRouteOf(old.id);if(only.length)throw new GatewayError(`Select another route before disabling this one: it is the only route chosen for ${only.map(p=>p.name).join(', ')}. Add another route to that provider first.`,409);}
    if(old)Object.assign(old,route);else settings.routes.push(route);persist();return json(res,200,{ok:true,id:route.id});
  }
  if(pathname==='/admin/routes/toggle'&&method==='POST'){
    const b=await readJson(req);const route=settings.routes.find(r=>r.id===b.id);if(!route)throw new GatewayError('Route not found',404);
    if(route.ephemeral)throw new GatewayError('This exit belongs to a running signup and cannot be switched here.',409);
    if(typeof b.enabled!=='boolean')throw new GatewayError('Expected a boolean',400);
    if(!b.enabled&&route.id===settings.routeId)throw new GatewayError('Select another route before disabling this one',409);
    if(!b.enabled){const only=soleRouteOf(route.id);if(only.length)throw new GatewayError(`Select another route before disabling this one: it is the only route chosen for ${only.map(p=>p.name).join(', ')}. Add another route to that provider first.`,409);}
    // Direct can be switched off so requests never leave from this network's own address, but only while another route is on to carry them.
    if(!b.enabled&&route.id==='direct'&&!settings.routes.some(r=>r.id!=='direct'&&r.enabled&&!r.ephemeral))throw new GatewayError('Turn on another route first (a proxy, a relay or WARP): with Direct off, requests need somewhere else to go',409);
    // The Psiphon route is on exactly while Psiphon runs: switching it is connecting or disconnecting Psiphon.
    if(route.id===PSIPHON){await (b.enabled?psiphonConnect():psiphonDisconnect());return json(res,200,{ok:true});}
    if(route.id===SURFSHARK){await (b.enabled?surfsharkConnect():surfsharkDisconnect());return json(res,200,{ok:true});}
    route.enabled=b.enabled;if(b.enabled){route.cooldownUntil=0;route.failures=0;route.opened=0;}persist();return json(res,200,{ok:true});
  }
  // A route the breaker paused after failures (a dropped connection) is tried again at once instead of waiting out the pause.
  if(pathname==='/admin/routes/resume'&&method==='POST'){
    const b=await readJson(req);const route=settings.routes.find(r=>r.id===b.id);if(!route)throw new GatewayError('Route not found',404);
    route.cooldownUntil=0;route.failures=0;route.opened=0;persist();logEvent('info','routes',`${route.name} was resumed by hand`,{route:route.id});return json(res,200,{ok:true});
  }
  // Deleting a route is refused while a provider or the main selection depends on it; the checks are shared with removing a relay from its platform.
  const assertRouteDeletable=(id:string)=>{const route=settings.routes.find(r=>r.id===id);if(route?.ephemeral)throw new GatewayError('This exit belongs to a running signup and is removed when it ends.',409);if(settings.mcp?.servers.some(s=>s.transport!=='stdio'&&s.routeId===id))throw new GatewayError('Select another route for the MCP servers using this one before deleting it.',409);if(id===PSIPHON)throw new GatewayError('The Psiphon route belongs to Psiphon. Disconnect it, or turn Psiphon off, under Routing → Psiphon.',409);if(id===SURFSHARK)throw new GatewayError('The Surfshark route belongs to Surfshark. Disconnect it, or turn Surfshark off, under Routing → Surfshark.',409);if(id==='direct'||id===settings.routeId)throw new GatewayError('Select another route before deleting this one',409);{const only=soleRouteOf(id);if(only.length)throw new GatewayError(`Select another route before deleting this one: it is the only route chosen for ${only.map(p=>p.name).join(', ')}.`,409);}if(route?.managed&&route.id==='warp')throw new GatewayError('The WARP route is managed by Polygate. Disable WARP in its panel instead.',409);};
  const deleteRoute=(id:string)=>{settings.routes=settings.routes.filter(r=>r.id!==id);for(const p of settings.providers)if(p.routes?.ids.includes(id)){p.routes={...p.routes,ids:p.routes.ids.filter(i=>i!==id),...(p.routes.paused?{paused:p.routes.paused.filter(i=>i!==id)}:{})};p.routeId=p.routes.ids[0]||'';}persist();};
  if(pathname==='/admin/routes/delete'&&method==='POST'){const b=await readJson(req);assertRouteDeletable(String(b.id));deleteRoute(String(b.id));return json(res,200,{ok:true});}
  if(pathname==='/admin/routes/test'&&method==='POST'){const b=await readJson(req);return json(res,200,await testRoute(b.id,b.providerId?String(b.providerId):undefined));}
  // Platform tokens: a token the user chose to remember (b.useSaved) is read from the encrypted settings here and never sent to the dashboard.
  // Without that choice a token is used for the one call and dropped.
  const labels={netlify:'Netlify',cloudflare:'Cloudflare',vercel:'Vercel',deno:'Deno Deploy'} as const;
  const platformOf=(raw:unknown)=>{if(raw!=='vercel'&&raw!=='netlify'&&raw!=='cloudflare'&&raw!=='deno')throw new GatewayError('Choose Vercel, Netlify, Cloudflare or Deno Deploy',400);return raw;};
  const deployToken=(b:any)=>{if(b.useSaved!==true)return String(b.token||'');const platform=platformOf(b.platform);const saved=settings.deployTokens?.[platform];if(!saved)throw new GatewayError(`No ${labels[platform]} token is saved. Paste a token to continue.`,400);return saved;};
  const deployAccount=(b:any)=>{const platform=platformOf(b.platform);const raw=String(b.accountId||b.orgDomain||'').trim();if(raw)return raw;if(b.useSaved===true)return platform==='deno'?settings.deployAccounts?.deno||'':settings.deployAccounts?.cloudflare||'';return '';};
  // An existing relay is changed only in the account it was deployed to. The remembered account (or one typed now) may belong to another
  // Cloudflare account, where a Worker of the same name would be updated or removed instead.
  const relayAccount=(b:any,d:{account?:string})=>{const asked=deployAccount(b).toLowerCase();if(d.account){if(asked&&asked!==d.account.toLowerCase()&&asked.split('.')[0]!==d.account.toLowerCase())throw new GatewayError(`This relay was deployed to ${b.platform==='deno'?'Deno organization':'Cloudflare account'} ${d.account}. Use a token for that account; nothing was changed.`,409,'wrong_account');return d.account;}return deployAccount(b)||'';};
  const remember=(platform:'vercel'|'netlify'|'cloudflare'|'deno',token:string,account?:string)=>{settings.deployTokens={...settings.deployTokens,[platform]:token.trim()};if((platform==='cloudflare'||platform==='deno')&&account)settings.deployAccounts={...settings.deployAccounts,[platform]:account.trim().toLowerCase()};};
  // What a deployed relay is called on its platform: stored when Polygate deployed it, or read from the route's name ("Vercel relay fra1 (polygate-relay-fra1-a2d9)") for relays deployed by earlier versions.
  const deployedOf=(route:Route):Deployed|undefined=>{
    if(route.kind!=='relay')return undefined;if(route.deployed)return route.deployed;
    const m=/^(Vercel|Netlify|Cloudflare|Deno Deploy) relay(?: ([a-z]{3}\d))? \(([a-z0-9][a-z0-9-]*)\)$/.exec(route.name);if(!m)return undefined;
    const pl=(m[1]==='Deno Deploy'?'deno':m[1].toLowerCase()) as Deployed['platform'];
    return {platform:pl,name:m[3],...(m[2]?{region:m[2]}:{})};
  };
  const relayRoute=(id:unknown)=>{const route=settings.routes.find(r=>r.id===id);if(!route||route.kind!=='relay')throw new GatewayError('Relay not found',404);return route;};
  // Reads the plan of a Vercel account (Hobby allows one function region per project; Pro up to five) before anything is deployed.
  if(pathname==='/admin/relays/inspect'&&method==='POST'){const b=await readJson(req);if(b.platform!=='vercel')throw new GatewayError('Only Vercel accounts can be inspected',400);return json(res,200,await inspectVercel(deployToken(b),b.teamId?String(b.teamId):undefined));}
  if(pathname==='/admin/relays/token/forget'&&method==='POST'){const b=await readJson(req);if(b.platform){const p=platformOf(b.platform);if(settings.deployTokens)delete settings.deployTokens[p];if(settings.deployAccounts&&(p==='cloudflare'||p==='deno'))delete settings.deployAccounts[p];}else{delete settings.deployTokens;delete settings.deployAccounts;}if(settings.deployTokens&&!Object.keys(settings.deployTokens).length)delete settings.deployTokens;if(settings.deployAccounts&&!Object.keys(settings.deployAccounts).length)delete settings.deployAccounts;persist();return json(res,200,{ok:true});}
  // One-click relay: deploys the bundled template with the platform's API token, then saves the relay as a route (with what the platform calls it, for updating or removing it later).
  if(pathname==='/admin/relays/deploy'&&method==='POST'){
    const b=await readJson(req);const platform=platformOf(b.platform);const token=deployToken(b);const accountId=deployAccount(b);
    const r=await deployRelay({platform,token,name:b.name?String(b.name):undefined,region:b.region?String(b.region):undefined,runtime:b.runtime==='node'?'node':undefined,teamId:b.teamId?String(b.teamId):undefined,accountId:accountId||undefined});
    const deployed:Deployed={platform,name:r.name,...(r.region?{region:r.region}:{}),...(r.siteId?{siteId:r.siteId}:{}),...(r.account?{account:r.account}:{}),...(platform==='vercel'&&b.teamId?{team:String(b.teamId)}:{}),...(platform==='vercel'?{runtime:b.runtime==='node'?'node' as const:'bun' as const}:{})};
    const route:Route={id:'r-'+randomBytes(4).toString('hex'),name:`${labels[platform]} relay${r.region?' '+r.region:''} (${r.name})`.slice(0,80),kind:'relay',url:r.url,token:r.accessToken,enabled:true,models:[],...(r.buffered?{buffered:true}:{}),...(r.only?{only:r.only}:{}),deployed};
    settings.routes.push(route);if(b.remember===true&&b.useSaved!==true)remember(platform,token,r.account);persist();
    return json(res,200,{ok:true,id:route.id,name:r.name,url:r.url,platform:r.platform,runtime:r.runtime,region:r.region,only:r.only,reachable:r.reachable,status:r.status,detail:r.detail});
  }
  // Deploys the current relay code again under the same name, address and access token, so a relay deployed by an older version gets what newer versions changed.
  if(pathname==='/admin/relays/update'&&method==='POST'){
    const b=await readJson(req);const route=relayRoute(b.id);const d=deployedOf(route);
    if(!d)throw new GatewayError('Polygate did not deploy this relay, so it cannot update it. Deploy a new one instead.',400);
    if(!route.token)throw new GatewayError('This relay has no access token saved, so it cannot be updated',400);
    const body={...b,platform:d.platform};const token=deployToken(body);const accountId=relayAccount(body,d);
    const r=await deployRelay({platform:d.platform,token,name:d.name,region:d.region,runtime:d.runtime,teamId:d.team,accountId:accountId||undefined,update:{access:route.token,siteId:d.siteId}});
    route.url=r.url;if(r.buffered)route.buffered=true;else delete route.buffered;route.deployed={...d,name:r.name,...(r.siteId?{siteId:r.siteId}:{}),...(r.account?{account:r.account}:{})};if(r.reachable)route.status='healthy';
    if(b.remember===true&&b.useSaved!==true)remember(d.platform,token,r.account);persist();
    logEvent('info','relays',`${route.name} updated to the current relay code${r.reachable?'':' (not answering yet)'}`);
    return json(res,200,{ok:true,id:route.id,url:r.url,reachable:r.reachable,status:r.status,detail:r.detail});
  }
  // Removes the relay's project, site or Worker from its platform, then the route here. Nothing is removed from the platform while the route cannot be deleted.
  if(pathname==='/admin/relays/remove'&&method==='POST'){
    const b=await readJson(req);const route=relayRoute(b.id);const d=deployedOf(route);
    if(!d)throw new GatewayError('Polygate did not deploy this relay, so there is nothing for it to remove on a platform. Delete the route instead.',400);
    assertRouteDeletable(route.id);
    const body={...b,platform:d.platform};const token=deployToken(body);const accountId=relayAccount(body,d)||undefined;
    await removeFromPlatform({platform:d.platform,token,name:d.name,siteId:d.siteId,accountId,teamId:d.team});
    if(b.remember===true&&b.useSaved!==true)remember(d.platform,token,accountId);
    deleteRoute(route.id);logEvent('info','relays',`${route.name} removed from ${labels[d.platform]} and from Polygate`);
    return json(res,200,{ok:true});
  }
  // How each relay has done: what came back through it, per day, for the last 7 or 30 days.
  if(pathname==='/admin/relays/report'&&method==='GET'){const days=new URL(req.url||'/','http://x').searchParams.get('days')==='30'?30:7;return json(res,200,relayReport(days,await readRelays(days)));}
  // --- Cloudflare WARP ---
  // The dashboard shows the helper field read-only when this session may not change it (see checkHelperPath).
  const local=canManageLocal(req);
  const warpOut=async(p:Promise<object>)=>({...await p,canSetHelper:local});
  if(pathname==='/admin/warp/status'&&method==='GET')return json(res,200,await warpOut(warpStatus()));
  if(pathname==='/admin/warp/connect'&&method==='POST')return json(res,200,await warpOut(warpConnect()));
  if(pathname==='/admin/warp/disconnect'&&method==='POST')return json(res,200,await warpOut(warpDisconnect()));
  if(pathname==='/admin/warp/install'&&method==='POST')return json(res,200,await warpOut(warpInstall()));
  if(pathname==='/admin/warp/rotate'&&method==='POST')return json(res,200,await warpOut(warpRotate()));
  if(pathname==='/admin/warp/settings'&&method==='POST'){const b=await readJson(req);const patch:any={};for(const k of ['engine','autoStart','pool','rotateMinutes','helperPath','endpoint','split'])if(k in b)patch[k]=b[k];const port='port' in b?bounded(b.port,1024,65535):undefined;checkHelperPath(b.helperPath,local);await setWarpSettings(patch,port);return json(res,200,await warpOut(warpStatus()));}
  // --- Psiphon (backend/psiphon.ts): the bundled client is the only program it runs, so a dashboard session may control it ---
  if(pathname==='/admin/psiphon/status'&&method==='GET')return json(res,200,psiphonStatus());
  if(pathname==='/admin/psiphon/connect'&&method==='POST')return json(res,200,await psiphonConnect());
  if(pathname==='/admin/psiphon/disconnect'&&method==='POST')return json(res,200,await psiphonDisconnect());
  if(pathname==='/admin/psiphon/update'&&method==='POST')return json(res,200,await psiphonUpdateNodes());
  if(pathname==='/admin/psiphon/renew'&&method==='POST'){const b=await readJson(req);return json(res,200,await renewRegion(String(b.region||'').toUpperCase()));}
  if(pathname==='/admin/psiphon/settings'&&method==='POST'){const b=await readJson(req);const patch:any={};for(const k of ['enabled','autoStart','regions','mode','pinned','skip','renew'])if(k in b)patch[k]=b[k];return json(res,200,await setPsiphonSettings(patch));}
  // --- Surfshark (backend/surfshark.ts): the account's WireGuard key pair and the bundled client. The private key is accepted here and never sent back ---
  if(pathname==='/admin/surfshark/status'&&method==='GET')return json(res,200,surfsharkStatus());
  if(pathname==='/admin/surfshark/keys'&&method==='POST'){const b=await readJson(req);return json(res,200,await setSurfsharkKeys({privateKey:b.privateKey,publicKey:b.publicKey}));}
  if(pathname==='/admin/surfshark/keys/remove'&&method==='POST'){await readJson(req);return json(res,200,await clearSurfsharkKeys());}
  if(pathname==='/admin/surfshark/connect'&&method==='POST')return json(res,200,await surfsharkConnect());
  if(pathname==='/admin/surfshark/disconnect'&&method==='POST')return json(res,200,await surfsharkDisconnect());
  if(pathname==='/admin/surfshark/update'&&method==='POST')return json(res,200,await surfsharkUpdateServers());
  if(pathname==='/admin/surfshark/renew'&&method==='POST'){const b=await readJson(req);return json(res,200,await renewSurfshark(String(b.region||'').toLowerCase()));}
  if(pathname==='/admin/surfshark/settings'&&method==='POST'){const b=await readJson(req);const patch:any={};for(const k of ['enabled','autoStart','regions','mode','pinned','skip','renew'])if(k in b)patch[k]=b[k];return json(res,200,await setSurfsharkSettings(patch));}
  // --- scoped client keys ---
  if(pathname==='/admin/keys'&&method==='POST'){const b=await readJson(req);return json(res,200,{ok:true,key:createKey(b)});}
  if(pathname==='/admin/keys/update'&&method==='POST'){const b=await readJson(req);return json(res,200,{ok:true,key:updateKey(String(b.id),b)});}
  if(pathname==='/admin/keys/delete'&&method==='POST'){const b=await readJson(req);if(!settings.keys.some(k=>k.id===b.id))throw new GatewayError('Key not found',404);if(settings.keys.length<=1)throw new GatewayError('Keep at least one API key',409);settings.keys=settings.keys.filter(k=>k.id!==b.id);
    // A deleted key leaves the MCP lists it was in. A server or the built-in tools that only that key could use are switched off rather than opened to every key.
    const gone=(list?:string[])=>{const next=list?.filter(id=>id!==b.id);return {next:next?.length?next:undefined,emptied:!!list?.length&&!next?.length};};
    const cfg=mcpConfig();const own=gone(cfg.builtinKeys);cfg.builtinKeys=own.next;if(own.emptied)cfg.builtin=false;
    for(const s of cfg.servers){const r=gone(s.keys);s.keys=r.next;if(r.emptied)s.enabled=false;}
    persist();syncMcp();return json(res,200,{ok:true});}
  if(pathname==='/admin/logs/clear'&&method==='POST'){const {clearRequests}=await import('./state');await clearRequests();return json(res,200,{ok:true});}
  // --- notifications ---
  if(pathname==='/admin/notifications'&&method==='GET')return json(res,200,notices());
  if(pathname==='/admin/notifications/read'&&method==='POST'){markAllRead();return json(res,200,{ok:true});}
  if(pathname==='/admin/notifications/dismiss'&&method==='POST'){
    const {ids}=await readJson(req);
    if(!Array.isArray(ids)||ids.length>100||!ids.every(id=>typeof id==='string'))throw new GatewayError('Choose notifications to dismiss',400);
    dismissNotices(ids);
    return json(res,200,{ok:true});
  }
  if(pathname==='/admin/notifications/clear'&&method==='POST'){clearNotices();return json(res,200,{ok:true});}
  if(pathname==='/admin/notify/settings'&&method==='POST'){
    const b=await readJson(req);const current=settings.notify?.webhookUrl||'';
    const webhookUrl=b.webhookUrl===mask?current:String(b.webhookUrl||'').trim();if(webhookUrl)url(webhookUrl,['https:','http:']);
    const minLevel=['info','success','warning','error'].includes(b.minLevel)?b.minLevel:settings.notify?.minLevel||'warning';
    settings.notify={webhookUrl:webhookUrl||undefined,minLevel};persist();return json(res,200,{ok:true});
  }
  if(pathname==='/admin/notify/test'&&method==='POST'){await testWebhook();return json(res,200,{ok:true});}
  // --- proxy pool (model-aware) ---
  if(pathname==='/admin/pool'&&method==='GET'){const q=new URL(req.url||'','http://x').searchParams;return json(res,200,await poolStatus({tab:q.get('tab')||undefined,q:q.get('q')||undefined,proto:q.get('proto')||undefined,sort:q.get('sort')||undefined,page:Number(q.get('page'))||1,pageSize:Number(q.get('pageSize'))||50}));}
  if(pathname==='/admin/pool/test'&&method==='POST'){const b=await readJson(req);return json(res,200,await testPool({deep:typeof b.deep==='boolean'?b.deep:undefined,urls:Array.isArray(b.urls)?b.urls.map(String).slice(0,1000):undefined}));}
  if(pathname==='/admin/pool/stop'&&method==='POST'){stopPoolTest();return json(res,200,{ok:true});}
  if(pathname==='/admin/pool/settings'&&method==='POST'){
    const b=await readJson(req);const cur=poolConfig();const next={...cur};
    if(b.mode!==undefined){if(!['ready','selected'].includes(b.mode))throw new GatewayError('Unknown pool mode',400);next.mode=b.mode;}
    if(b.deepTest!==undefined){if(typeof b.deepTest!=='boolean')throw new GatewayError('Expected a boolean',400);next.deepTest=b.deepTest;}
    if(b.recheckMinutes!==undefined)next.recheckMinutes=bounded(b.recheckMinutes,5,1440);
    if(b.maxTested!==undefined)next.maxTested=bounded(b.maxTested,1,500);
    if(b.concurrency!==undefined)next.concurrency=bounded(b.concurrency,1,32);
    if(b.retries!==undefined)next.retries=bounded(b.retries,1,8);
    if(b.standby!==undefined){if(typeof b.standby!=='boolean')throw new GatewayError('Expected a boolean',400);next.standby=b.standby;}
    if(b.standbyTarget!==undefined)next.standbyTarget=bounded(b.standbyTarget,1,20);
    if(b.standbyFreshMinutes!==undefined)next.standbyFreshMinutes=bounded(b.standbyFreshMinutes,5,240);
    if(b.keepWarm!==undefined){if(typeof b.keepWarm!=='boolean')throw new GatewayError('Expected a boolean',400);next.keepWarm=b.keepWarm;}
    if(b.apiCheck!==undefined){if(typeof b.apiCheck!=='boolean')throw new GatewayError('Expected a boolean',400);next.apiCheck=b.apiCheck;}
    if(b.apiMaxLatencyMs!==undefined)next.apiMaxLatencyMs=bounded(b.apiMaxLatencyMs,200,30000);
    if(b.apiTimeoutSec!==undefined)next.apiTimeoutSec=bounded(b.apiTimeoutSec,2,30);
    if(b.apiRecheckMinutes!==undefined)next.apiRecheckMinutes=bounded(b.apiRecheckMinutes,5,1440);
    settings.pool=next;persist();return json(res,200,{ok:true});
  }
  // Attach proxies from the verified pool as one rotating route: all model-ready ones, or an explicit selection.
  if(pathname==='/admin/proxy/attach'&&method==='POST'){
    const b=await readJson(req);const urls:string[]=Array.isArray(b.urls)?b.urls.map(String):b.url?[String(b.url)]:[];
    return json(res,200,{ok:true,...await attachPool({urls,select:b.select!==false})});
  }
  // Switches the existing pool route between active (every request) and standby (only when the active exit is used up).
  if(pathname==='/admin/pool/role'&&method==='POST'){const b=await readJson(req);if(typeof b.select!=='boolean')throw new GatewayError('Expected select to be true or false',400);if(!settings.routes.some(r=>r.id==='proxy-pool'&&r.enabled))throw new GatewayError('Attach the pool first',400);setPoolRole(b.select);persist();return json(res,200,{ok:true,routeId:settings.routeId});}
  // Finding proxies: download the public lists (or read a pasted one), keep the ones that pass the general HTTPS alive check, and optionally test them on a chosen provider.
  const engineOptions=(after?:()=>void)=>{const c=poolConfig();return {api:aliveUrl(),timeoutSec:c.apiTimeoutSec!,gateMs:c.apiMaxLatencyMs!,after};};
  const afterProvider=(b:any):(()=>void)|undefined=>{
    if(b?.find===false||b?.provider==='none')return undefined;
    if(b?.provider==='opencode'||(b?.provider===undefined&&b?.find===true))return ()=>{void testPool({deep:true,api:true,attach:{select:b.select===true}}).catch(()=>{});};
    if(b?.provider==='deepai')return ()=>{try{startDeepaiFixRouting({fromPool:true,chatModel:typeof b.chatModel==='string'&&b.chatModel?b.chatModel:undefined});}catch{}};
    if(b?.provider==='zai')return ()=>{try{void Promise.resolve(verifyPoolForZaiSignup({action:'verify'})).catch(()=>{});}catch{}};
    return undefined;
  };
  if(pathname==='/admin/proxies/scan'&&method==='POST'){const b=await readJson(req);return json(res,200,startScan(engineOptions(afterProvider(b))));}
  if(pathname==='/admin/proxies/import'&&method==='POST'){const b=await readJson(req);const text=String(b.text||'');if(!text.trim())throw new GatewayError('Paste at least one proxy address or list link',400);const hint=['http','https','socks4','socks5'].includes(b.proto)?b.proto:'all';return json(res,200,startImport(text,engineOptions(afterProvider(b)),hint));}
  // The list links "Find working proxies" downloads: the built-in public ones (on or off) and the user's own.
  if(pathname==='/admin/proxies/sources'&&method==='GET'){const c=proxyLists();return json(res,200,{builtin:c.builtin!==false,builtinCount:PROXY_SOURCES.length,sources:c.sources});}
  if(pathname==='/admin/proxies/sources'&&method==='POST'){
    const b=await readJson(req);const c=proxyLists();const next={...c};
    if(b.builtin!==undefined)next.builtin=!!b.builtin;
    if(Array.isArray(b.sources)){
      if(b.sources.length>200)throw new GatewayError('At most 200 list links',400);
      const seen=new Set<string>();
      next.sources=b.sources.map((x:any)=>{
        const link=url(x?.url);if(seen.has(link))throw new GatewayError(`${link} is listed twice`,400);seen.add(link);
        const proto=['http','https','socks4','socks5','all'].includes(x?.proto)?x.proto:'all';const prior=c.sources.find(s=>s.id===x?.id||s.url===link);
        return {id:prior?.id||randomBytes(6).toString('hex'),url:link,proto,enabled:x?.enabled!==false,label:String(x?.label||'').trim().slice(0,60)||undefined,...(prior&&prior.url===link&&prior.proto===proto?{lastAt:prior.lastAt,lastCount:prior.lastCount,lastError:prior.lastError}:{})};
      });
    }
    Object.assign(c,next);persist();return json(res,200,{builtin:c.builtin!==false,builtinCount:PROXY_SOURCES.length,sources:c.sources});
  }
  // Downloads one link now and says what is in it, without checking or saving anything.
  if(pathname==='/admin/proxies/sources/test'&&method==='POST'){const b=await readJson(req);const link=url(b.url);const proto=['http','https','socks4','socks5'].includes(b.proto)?b.proto:'all';const r=await fetchList(link,proto);const by:Record<string,number>={};for(const c of r.found)by[c.proto]=(by[c.proto]||0)+1;return json(res,200,{count:r.found.length,byProtocol:by,error:r.error,sample:r.found.slice(0,5).map(c=>c.url)});}
  if(pathname==='/admin/proxies/stop'&&method==='POST'){stopEngine();stopPoolTest();return json(res,200,{ok:true});}
  if(pathname==='/admin/proxies/remove'&&method==='POST'){const b=await readJson(req);if(b.all===true)removeProxies();else if(Array.isArray(b.urls))removeProxies(b.urls.map(String).slice(0,5000));else throw new GatewayError('Say which proxies to remove',400);await poolEntries(true);return json(res,200,{ok:true});}
  // Model-test the proxies already saved: OpenCode API check, speed gate, model test, then the working ones go into the pool.
  if(pathname==='/admin/pool/find'&&method==='POST'){const b=await readJson(req);return json(res,200,await testPool({deep:true,api:true,attach:{select:b.select===true}}));}
  // --- Agent engine ---
  // The agent runs in the desktop app only; a server install never downloads or starts it. Installing takes a while (a 100 MB download),
  // so it answers at once and the dashboard follows the status.
  if(pathname.startsWith('/admin/agent/')&&!serverConfig().desktop)throw new GatewayError('The agent runs in the desktop app only',404);
  // freeIdentity says whether the agent can use OpenCode Free now (the bridge presents the engine's OpenCode version).
  if(pathname==='/admin/agent/engine'&&method==='GET'){const presented=presentedOpenCodeVersion();return json(res,200,{...agentEngine.engineStatus(),backups:settings.agentBackups===true,freeIdentity:{presented,engine:agentEngine.ENGINE_VERSION,usable:!agentEngine.freeIdentityProblem(presented),allowDrift:settings.agentFreeAllowDrift===true}});}
  if(pathname==='/admin/agent/engine/install/cancel'&&method==='POST'){await readJson(req);return json(res,200,{cancelled:agentEngine.cancelInstall(),...agentEngine.engineStatus()});}
  if(pathname==='/admin/agent/engine/install'&&method==='POST'){await readJson(req);agentEngine.installEngine().catch(()=>{/* the status carries the reason */});return json(res,202,agentEngine.engineStatus());}
  if(pathname==='/admin/agent/engine/start'&&method==='POST'){await readJson(req);if(agentEngine.freeIdentityProblem(presentedOpenCodeVersion()))await syncIdentity();return json(res,200,await agentEngine.startEngine());}
  if(pathname==='/admin/agent/engine/stop'&&method==='POST'){await readJson(req);const {stopAllTerminals}=await import('./agent-terminal');stopAllTerminals();await agentEngine.stopEngine();return json(res,200,agentEngine.engineStatus());}
  // Sessions, messages, approvals and the event stream of the Agent page (agent.ts).
  if(pathname.startsWith('/admin/agent/'))return await agentApi(req,res,pathname,readJson,json);
  // --- HTTPS ---
  // The desktop app is pinned to a loopback HTTP listener; HTTPS would bind every interface on 443/80 at the next start.
  if(pathname.startsWith('/admin/https')&&serverConfig().desktop)throw new GatewayError('HTTPS is configured on a server install, not in the desktop app',404);
  if(pathname==='/admin/https'&&method==='GET')return json(res,200,await httpsStatus());
  if(pathname==='/admin/https/apply'&&method==='POST'){const b=await readJson(req);return json(res,200,await httpsApply(b));}
  if(pathname==='/admin/https/renew'&&method==='POST')return json(res,200,await httpsRenew());
  if(pathname==='/admin/https/disable'&&method==='POST')return json(res,200,await httpsDisable());
  throw new GatewayError('Admin endpoint not found',404);
}
