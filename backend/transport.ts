import {networkIndex} from './routing/network';
import { AsyncLocalStorage } from 'node:async_hooks';
import { execFile } from 'node:child_process';
import { cancellable, isCancelled, cancelledError, stopIfCancelled, detached } from './cancel';
import { promisify } from 'node:util';
import { settings, persist, redactError, tallyRoute, pickNetworkRoute } from './state';
import { GatewayError } from './queue';
import type { Route, Provider, ProviderRoutes } from './types';
import { socksBridge, parseSocksUrl } from './socks-bridge';
import { warpTarget, warpFailure, warpSuccess, warpTargetActive, pinWarpTarget, releaseWarpPin, warpPinnedTarget, warpVirtualRoute, warpSpent } from './warp';
import { pickPoolProxy, poolReport, virtualPoolRoute, poolExhausted, hasCleanStandby, poolSummary } from './pool';
import { DEEPAI_CLEAN_ROUTE_ID, deepaiCleanSummary, isDeepaiRouteAttached, pickDeepaiCleanProxy, reportDeepaiCleanProxy } from './providers/deepai/proxies';
import { looksLikeHtmlBody } from './providers/deepai/pool';
import { exitGroupOf, exitGroups, exitOfVirtual, scopeOfUrl, scopeOfKind, type ExitGroup } from './exit-group';
// Loaded here so their exit groups are registered before the first request (backend/exit-group.ts).
import './psiphon';
import { clearSurfsharkKiloLimit } from './surfshark';
import { detectExhaustion, suspectExhaustion, FREE_LIMIT_TEXT, noteExhaustion, noteRefused, noteInconclusive, takeExhaustion, isCanary, newCanaryId, refusedExhaustion, nextResetAt, resetTime, type Exhaustion } from './exhaustion';
import { beginAttempt, finishAttempt } from './diagnostics';
import { logEvent } from './logbook';
const exec = promisify(execFile);
// requestId ties outbound calls to the gateway request that caused them, so their shape can be logged with it.
export const routeContext = new AsyncLocalStorage<{routeId: string; requestId?: string; providerKind?: Provider['kind']}>();
const requestScope=(url:string)=>{const kind=routeContext.getStore()?.providerKind;return kind?scopeOfKind(kind):scopeOfUrl(url);};
let cursor=0;
const now=()=>Date.now();
// A route is out of play while it cools down after connection failures, or while its exit address has used up its daily Free allowance.
const coolingDown=(r:Route)=>(!!r.cooldownUntil&&r.cooldownUntil>now())||isExhausted(r);
// "Used up today" is OpenCode Free's allowance for an exit address. A provider on its own server (or Kilo, which has its own limit) is not affected by it,
// so a route that is used up for OpenCode is still the right one for them.
const exhaustionApplies=(kind?:string)=>!kind||kind==='free';
// The verified proxy pool is public proxies: a provider on its own server (its key and prompts) never falls back to it unless it is chosen for that provider.
const publicPool=(r:Route,kind?:string)=>r.id==='proxy-pool'&&!!kind&&kind!=='free'&&kind!=='kilo'&&kind!=='zai'&&kind!=='deepai'&&kind!=='freebuff';
// Kilo's free tier limits anonymous use per network address. Like OpenCode's allowance it belongs to the exit, not to a model: the exit is set aside
// for Kilo only (every other provider can still use it) until the pause is over, and Kilo's requests move to another exit meanwhile.
const kiloLimits=new Map<string,number>();
export const kiloLimitUntil=(r:Route)=>kiloLimits.get(r.id)||0;
export const kiloLimited=(r:Route)=>kiloLimitUntil(r)>now();
export function kiloLimitRoute(r:Route,until:number){const fresh=!kiloLimited(r);kiloLimits.set(r.id,until);if(fresh)logEvent('warn','routes',`${r.name} reached Kilo's free limit for its address; Kilo uses other exits until ${resetTime(until)}`,{route:r.id,until});}
export const __resetKiloLimits=()=>kiloLimits.clear();
const coolingDownFor=(r:Route,kind?:string)=>exhaustionApplies(kind)?coolingDown(r):(!!r.cooldownUntil&&r.cooldownUntil>now())||(kind==='kilo'&&kiloLimited(r));
// Out of play for this provider because of an allowance that belongs to the exit's address: OpenCode Free's, or Kilo's.
const spentFor=(r:Route,kind?:string)=>(exhaustionApplies(kind)&&(isExhausted(r)||(r.kind==='warp'&&!!warpTarget(undefined,true)&&!warpTarget('free',true))))||(kind==='kilo'&&kiloLimited(r));
// The exits a spread takes turns over, before each request's own filters (provider, model list, health). Shared with the dashboard's list and map.
export const spreadRoutes=()=>settings.routes.filter(r=>!r.ephemeral&&r.enabled&&(r.kind!=='direct'||settings.spreadDirect===true));
// Direct is the route that sends from this computer's own address; switched off, nothing may leave from it.
const directOn=()=>settings.routes.some(r=>r.kind==='direct'&&r.enabled);
export const isExhausted=(r:Route)=>r.kind!=='warp'&&!!r.exhaustedUntil&&r.exhaustedUntil>now();
// Counted once, when the mark is first set: the periodic re-asks of an exit that is still used up renew the mark without being new events.
export function routeExhausted(route:Route,ex:Exhaustion,sendId=route.id){if(route.kind==='warp'){const target=warpPinnedTarget(sendId);if(target)warpSpent(target,ex.until);return;}if(route.kind==='relay'&&!isExhausted(route))tallyRoute(route.id,ex.refused?'refused':'used_up');route.exhaustedUntil=ex.until;route.status=ex.refused?`Refused by OpenCode; cause unconfirmed (recheck ${resetTime(ex.until)})`:`OpenCode limit/access error (retry after ${resetTime(ex.until)})`;persist();}
// A relay is judged like a direct connection only when it says its TLS handshake is Bun's: it runs on Bun, or on Node with Bun's cipher list (relays/netlify-relay.js).
const trustedRuntime=(v:string|null)=>/^(bun|node-bun-ciphers)/i.test(v||'');
// A 429 with a countdown is only a suspicion of a used-up exit: a wrong request shape or a TLS client other than Bun's gets the same answer.
// One small known-good request through the same exit settles it. Replaceable so tests need no network.
// undefined when there is nothing to send with or the connection failed; canaryNote says which.
let canaryNote='',canaryModel='';
// Whether a chat that was accepted (HTTP 2xx) also ran to its end. Empty when it did; otherwise why not, in a few words.
async function unfinished(r:Response):Promise<string>{
  let text:string;try{text=await r.text();}catch{return 'the answer stopped arriving';}
  let done=false,problem='';
  const read=(d:any)=>{if(d?.error)problem=redactError(String(d.error?.message||d.error)).replace(/\s+/g,' ').slice(0,140);if(Array.isArray(d?.choices)&&d.choices.some((c:any)=>c?.finish_reason))done=true;};
  for(const line of text.split(/\r?\n/)){if(!line.startsWith('data:'))continue;const raw=line.slice(5).trim();if(raw==='[DONE]'){done=true;continue;}try{read(JSON.parse(raw));}catch{/* a partial line is not a verdict */}}
  if(!done&&!problem)try{read(JSON.parse(text));}catch{/* not a JSON answer */}
  return problem?`the provider reported: ${problem}`:done?'':'the answer ended before it was complete';
}
// The order OpenCode Free models are asked in by the small check through an exit: DeepSeek 4.1 Flash, GLM 5.3 Flash, MiniMax M3.1 Flash, then any other.
const CHECK_MODELS=[/deepseek-v4\.1-flash/i,/glm-5\.3-flash/i,/minimax-m3\.1-flash/i];
export const checkRank=(id:string)=>{const i=CHECK_MODELS.findIndex(x=>x.test(id));return i<0?CHECK_MODELS.length:i;};
async function canaryResponse(routeId:string):Promise<Response|undefined>{
  const {rankedModels,providerChat,sessionFor}=await import('./providers');
  const provider=settings.providers.find(p=>p.enabled&&p.kind==='free');
  // Models that last answered come first; one the provider calls unavailable would fail for a reason that has nothing to do with the exit.
  // The models people work with come first (CHECK_MODELS), so a check that passes says the exit takes them; the rest follow.
  const usable=provider?rankedModels().filter(m=>m.providerId===provider.id&&(m.state==='available'||m.state==='unchecked')&&m.cooldownUntil<=Date.now()).sort((a,b)=>checkRank(a.id)-checkRank(b.id)||(a.state==='available'?0:1)-(b.state==='available'?0:1)||(a.latency||1e9)-(b.latency||1e9)):[];
  if(!provider||!usable.length){canaryNote='no enabled OpenCode Free provider has an available model';return;}
  let last:Response|undefined;
  for(const model of usable.slice(0,3)){
    canaryModel=model.name;
    try{
      const r=await providerChat(provider,model,{messages:[{role:'user',content:'Reply with OK.'}],max_tokens:8,stream:true},cancellable(20000),routeId,sessionFor('canary',[{role:'user',content:'canary'}],{}),newCanaryId());
      // A refusal or success says something about the exit; a model-level error (unavailable, deprecated) says nothing, so the next model is tried.
       if(r.ok||r.status===429||![400,404,410,502,503].includes(r.status)){last?.body?.cancel().catch(()=>{});return r;}
      last?.body?.cancel().catch(()=>{});last=r;
    }catch(e:any){canaryNote=redactError(String(e?.message||e)).slice(0,160);return;}
  }
  canaryNote='';return last;
}
// Unrelated errors and unavailable checks prove nothing, even when the original response had a countdown.
async function defaultVerifier(routeId:string):Promise<'exhausted'|'refused'|'unknown'>{
  const r=await canarySender(routeId);if(!r)return 'unknown';
  try{return r.ok?'refused':await suspectExhaustion(r)?'exhausted':'unknown';}
  finally{r.body?.cancel().catch(()=>{});}
}
let canarySender=canaryResponse;export const __setCanarySender=(fn?:typeof canaryResponse)=>{canarySender=fn||canaryResponse;};
// `model` is the one the request went to; `unfinished` (only asked for by a route test) says why an accepted request did not complete.
export type ChatCheck={chat:'ok'|'used-up'|'refused'|'unknown';until?:number;note?:string;model?:string;unfinished?:string};
// A "used up" mark is only the countdown the provider announced. Asking again settles it: a passing request clears the mark, a refusal renews it.
export async function checkChat(route:Route,complete=false,viaId?:string):Promise<ChatCheck>{
  if(!viaId&&route.kind==='warp'&&!route.id.startsWith('warp-pin:')){
    const target=warpTarget();const pin=target&&pinWarpTarget(route.id,target);
    if(!pin)return {chat:'unknown',note:'the WARP tunnel is unavailable'};
    try{return await checkChat(route,complete,pin);}finally{releaseWarpPin(pin);}
  }
  const sendId=viaId||route.id;
  canaryModel='';const r=await canarySender(sendId);const model=canaryModel||undefined;if(!r)return {chat:'unknown',note:canaryNote};
  if(sendId.startsWith('warp-pin:')){const target=warpPinnedTarget(sendId);if(!target){void r.body?.cancel().catch(()=>{});return {chat:'unknown',note:'the WARP tunnel changed during the check'};}if(r.ok)warpSpent(target,0);}
  // Being accepted is what settles the used-up mark. Whether the answer also finishes is a separate fact, read only when the caller asks.
  if(r.ok){route.exhaustedUntil=0;route.recheckedAt=0;route.cooldownUntil=0;route.status='healthy';persist();if(!complete){r.body?.cancel().catch(()=>{});return {chat:'ok',model};}const why=await unfinished(r);return {chat:'ok',model,...(why?{unfinished:why}:{})};}
  // Never invent a midnight reset when upstream did not advertise a retry time.
  let seen=await detectExhaustion(r);const text=seen?'':await r.text().catch(()=>'');r.body?.cancel().catch(()=>{});
  if(!seen&&r.status===429&&FREE_LIMIT_TEXT.test(text)){const ex=refusedExhaustion();routeExhausted(route,ex,sendId);return {chat:'refused',until:ex.until,note:'OpenCode returned a limit/access error without a retry time. Cause unconfirmed; rechecking in 15 minutes, not assuming a daily reset.'};}
  if(!seen)return {chat:'unknown',note:`HTTP ${r.status} ${redactError(text.replace(/\s+/g,' ')).slice(0,140)}`.trim()};
  const ex=route.kind==='relay'&&!trustedRuntime(r.headers.get('x-relay-runtime'))?refusedExhaustion():seen;
  routeExhausted(route,ex,sendId);return {chat:ex.refused?'refused':'used-up',until:ex.until,note:ex.refused?'OpenCode returned a limit/access error, but the relay runtime could not be verified. This does not prove a relay or TLS failure.':'OpenCode returned a limit/access error with Retry-After. The advertised time is not a guaranteed quota reset.'};
}
// Routes marked used up are asked again every few minutes, so a stale mark (an address that recovered, a wrong countdown) does not keep a working exit out of play.
export function startExitRecheck(){
  const run=async()=>{for(const r of settings.routes)if(!r.ephemeral&&r.enabled&&isExhausted(r)&&!r.status?.startsWith('Refused')&&r.id!=='proxy-pool'&&!exitGroupOf(r.id))await (r.kind==='relay'&&settings.relayRecheck!==false?rerollRelay(r):checkChat(r)).catch(()=>{});};
  const first=setTimeout(()=>void run(),60000);const timer=setInterval(()=>void run(),10*60000);first.unref?.();timer.unref?.();
  return ()=>{clearTimeout(first);clearInterval(timer);};
}
// A used-up relay can come back on a new address: Vercel and Netlify hand out a different one now and then, and a relay that runs the Polygate
// Bun template can be recycled to get one on purpose. So a relay marked used up is asked again once or twice, a little apart (recycling it
// first when it can be), and then left to the slow re-check above. A refusal is never retried: a new address does not change that.
const REROLL_TRIES=2,REROLL_PAUSE_MS=12000,REROLL_GAP_MS=9*60000;
const rerolling=new Set<string>(),lastReroll=new Map<string,number>();
export const __resetReroll=()=>{rerolling.clear();lastReroll.clear();};
export async function rerollRelay(route:Route,pauseMs=REROLL_PAUSE_MS):Promise<boolean>{
  if(settings.relayRecheck===false||route.kind!=='relay'||rerolling.has(route.id)||now()-(lastReroll.get(route.id)||0)<REROLL_GAP_MS)return false;
  rerolling.add(route.id);lastReroll.set(route.id,now());
  try{
    for(let i=0;i<REROLL_TRIES;i++){
      if(!route.enabled||!isExhausted(route)||route.status?.startsWith('Refused'))return !isExhausted(route);
      if(bunRelays.has(route.id))await rotateRelay(route).catch(()=>false);
      const check=await checkChat(route).catch(()=>undefined);
      if(check?.chat==='ok'){logEvent('info','routes',`${route.name} found a fresh address and is usable again`,{route:route.id,tries:i+1});return true;}
      if(check?.chat!=='used-up')break;
      if(i+1<REROLL_TRIES)await new Promise(r=>setTimeout(r,pauseMs));
    }
    route.recheckedAt=now();persist();logEvent('info','routes',`${route.name} is still used up after being asked again; it is left until the next check`,{route:route.id});return false;
  }finally{rerolling.delete(route.id);}
}
// Called when a live request has just found a relay used up: the first re-ask comes a few seconds later, while requests use other exits.
const scheduleReroll=(route:Route)=>{if(route.kind!=='relay'||settings.relayRecheck===false)return;const t=detached(()=>setTimeout(()=>void rerollRelay(route).catch(()=>{}),15000));t.unref?.();};
let exitVerifier=defaultVerifier;export const __setExitVerifier=(fn?:typeof defaultVerifier)=>{exitVerifier=fn||defaultVerifier;};
// Returns the exhaustion to record, or undefined when the exit is fine and only this request was refused.
// null: nothing could be confirmed either way, so the answer is left as it is (neither the exit's limit nor a refusal of this request).
async function judgeExhaustion(routeId:string,viaRelay:boolean,response:Response,ex:Exhaustion,rid?:string):Promise<Exhaustion|undefined|null>{
  if(rid?.startsWith('pool-test-'))return ex; // pool tests already are the known-good request
  // A relay is the TLS client the provider sees. Only one that says it runs Bun can be judged like a direct connection (relays/vercel-bun).
  if(viaRelay&&!trustedRuntime(response.headers.get('x-relay-runtime')))return refusedExhaustion();
  if(routeId.startsWith('warp-pin:')&&!warpPinnedTarget(routeId))return null;
  let verdict:Awaited<ReturnType<typeof defaultVerifier>>;try{verdict=await exitVerifier(routeId);}catch{return null;}
  if(routeId.startsWith('warp-pin:')&&!warpPinnedTarget(routeId))return null;
  return verdict==='refused'?undefined:verdict==='exhausted'?ex:null;
}
// Where a request goes when its route's exit is used up: a pool proxy that just proved itself clean, else the next healthy route.
// Some relays carry one provider only (the Cloudflare Worker forwards to Kilo and refuses every other host), so they are skipped for any other.
// A relay forwards to any public HTTPS host. The one limit is a relay marked `only`: a Cloudflare Worker is refused by OpenCode Free, so it carries Kilo, Z.ai and the providers the user added, not OpenCode.
const carries=(r:Route,kind?:string)=>!r.only||r.only===kind||(r.only==='kilo'&&(kind==='openai'||kind==='workbuddy'||kind==='qwenwork'||kind==='zai'||kind==='deepai'||kind==='freebuff'));
export function exhaustedAlternative(current:Route,excluded:readonly string[]=[],kind?:string):Route|undefined{
  if(settings.exhaustedFailover===false)return;
  // Kilo's limit is not OpenCode's allowance, so the pool's clean-for-OpenCode standby means nothing for it: the next usable exit in the failover order.
  if(kind==='kilo')return standbyRoute(current,kind,excluded);
  const pool=settings.routes.find(r=>r.id==='proxy-pool'&&r.enabled&&r.id!==current.id&&!excluded.includes(r.id)&&!coolingDown(r));
  if(pool&&hasCleanStandby())return pool;
  return standbyRoute(current,kind,[...excluded,'proxy-pool']);
}
// An exit group's route (Psiphon, Surfshark) can take a request only while one of its exits could: connected, and not used up for that provider.
const groupCan=(r:Route,kind?:string)=>{const g=exitGroupOf(r.id);return (!g||g.ready(scopeOfKind(kind))>0)&&(r.kind!=='warp'||!!warpTarget(kind||'free',true));};
// Virtual routes ("pool:<proxy>") let the pool tester send real traffic through one specific proxy without saving a route for it.
// "<group>:<exit>" does the same for one exit of a group ("psiphon:NL", "surfshark:de-fra"), so a used-up check goes through exactly that exit.
const virtualExit=(id:string)=>{const v=exitOfVirtual(id);return v?v.group.virtualRoute(v.region):undefined;};
export const findRoute=(id:string):Route|undefined=>id.startsWith('warp-pin:')?warpVirtualRoute(id):id.startsWith('pool:')?virtualPoolRoute(id.slice(5)):exitOfVirtual(id)?virtualExit(id):settings.routes.find(r=>r.id===id&&r.enabled);
// peek: only ask which route would be chosen. The rotation does not move on, so a readiness check never changes where real requests go.
export function routeFor(model='', explicit='', kind?: string, peek=false): Route {
  const selected=explicit||settings.routeId;
  const current=findRoute(selected);
  const rotating=settings.rotate&&!explicit;
  if(!rotating){
    if(!current)throw new GatewayError('Selected network route is disabled or missing',503,'route_unavailable');
    if(!carries(current,kind))throw new GatewayError('Selected network route cannot carry this provider',503,'route_unavailable');
    // A transport cooldown applies to every provider. Follow connection failover, not the allowance policy, and never silently switch a named route.
    if(current.cooldownUntil && current.cooldownUntil>now()){
      const alt=!explicit && settings.failover!==false ? standbyRoute(current,kind) : undefined;
      if(alt)return alt;
      throw new GatewayError(whyNot(current.id,kind),503,'route_unavailable');
    }
    if(!groupCan(current,kind)){
      const alt=!explicit && settings.failover!==false ? standbyRoute(current,kind) : undefined;
      if(alt)return alt;
      throw new GatewayError(whyNot(current.id,kind),503,'route_unavailable');
    }
    if(!explicit&&spentFor(current,kind)){const alt=exhaustedAlternative(current,[],kind);if(alt&&carries(alt,kind))return alt;}
    return current;
  }
  // Direct is left out of the spread unless the user includes it.
  const pool=spreadRoutes().filter(r=>carries(r,kind)&&!publicPool(r,kind)&&(!r.models.length||r.models.some(x=>model===x||model.endsWith('/'+x)))&&!coolingDownFor(r,kind)&&groupCan(r,kind));
  if(!pool.length){
    // Nothing in the rotation can take it: the backup exits (and Direct, when allowed) are the last resort.
    const last=current&&spentFor(current,kind)?exhaustedAlternative(current,[],kind):undefined;if(last)return last;
    // Direct allowed as the last resort still answers when every exit in the spread is out of play.
    const direct=settings.routes.find(r=>r.kind==='direct'&&r.enabled);
    if(direct&&settings.allowDirect===true&&carries(direct,kind)&&!coolingDownFor(direct,kind))return direct;
    // Say why, so a spread that has nothing to spread over does not read as a broken connection.
    const why=!direct?' Direct is switched off.':settings.allowDirect===true?' Direct, the last resort, is resting too.':' Direct fallback is disabled: choose "As the last resort" or "In the spread" under "Your own address" on the Routing page, or turn spreading off.';
    throw new GatewayError(`All configured routes are unavailable or cooling down.${why}`,503,'route_unavailable');
  }
  const strategy=settings.strategy;
  const rotatingOrder=strategy==='round_robin'||strategy==='single';
  const mode=rotatingOrder||strategy==='random'?'rotate':strategy==='fastest'?'fastest':'preferred';
  const at=strategy==='random'?Math.floor(Math.random()*pool.length):rotatingOrder?cursor:0;
  const rows=pool.map(r=>({
    available:true,excluded:false,preferred:r.id===selected,
    latency:Number.isFinite(r.latency)?r.latency:undefined,
  }));
  const index=networkIndex(rows,mode,at,pickNetworkRoute);
  if(rotatingOrder&&!peek)cursor++;
  return pool[index];
}
// ---- the routes a provider may use
// No list: the provider follows the route in use, with the global rotation, failover and backup switches. A list: only those routes, never any other.
// The old single route of a provider reads as a list of one.
export function providerRoutes(p: Provider): ProviderRoutes | undefined {
  if (p.routes?.ids?.length) { const paused = p.routes.paused; return paused?.length ? { ...p.routes, ids: p.routes.ids.filter(id => !paused.includes(id)) } : p.routes; }
  // A provider pinned the old way keeps what a pinned OpenCode Free provider always had: the backup exits when its route is used up.
  return p.routeId ? { ids: [p.routeId], backups: p.kind === 'free' } : undefined;
}
const spreadAt = new Map<string, number>();
const routeUsable = (r: Route | undefined, kind?: string): r is Route => !!r && r.enabled && carries(r, kind) && !coolingDownFor(r, kind) && (r.kind !== 'warp' || !!warpTarget(kind, true)) && groupCan(r, kind);
function listedRoute(p:Provider,set:ProviderRoutes,peek:boolean,current?:Route,tried:readonly string[]=[]){
  const routes=set.ids.map(id=>findRoute(id));
  const rows=routes.map(route=>({
    available:routeUsable(route,p.kind),
    excluded:!!route&&(route.id===current?.id||tried.includes(route.id)),
  }));
  const rotate=!current&&!!set.spread;
  const at=rotate?spreadAt.get(p.id)??0:0;
  const index=networkIndex(rows,rotate?'rotate':'ordered',at,pickNetworkRoute);
  if(index<0)return;
  if(rotate&&!peek&&rows.filter(r=>r.available).length>1)spreadAt.set(p.id,at+1);
  return routes[index];
}

function whyNot(id: string, kind?: string): string {
  const r = settings.routes.find(x => x.id === id);
  if (!r) return `${id} was deleted`;
  if (!r.enabled) return `${r.name} is switched off`;
  if (!carries(r, kind)) return `${r.name} cannot carry this provider`;
  if (exhaustionApplies(kind) && isExhausted(r)) return `${r.name} is used up until ${resetTime(r.exhaustedUntil!)}`;
  if (kind === 'kilo' && kiloLimited(r)) return `${r.name} has reached Kilo's free limit for its address until ${resetTime(kiloLimitUntil(r))}`;
  if (r.kind === 'warp' && !warpTarget(undefined,true)) return `${r.name} is not connected`;
  if (!groupCan(r, kind)) return exitGroupOf(r.id)?.unavailable(scopeOfKind(kind)) || `${r.name} has no exit available for this provider`;
  return `${r.name} is resting after errors${r.cooldownUntil && r.cooldownUntil > now() ? ` until ${new Date(r.cooldownUntil).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', second: '2-digit' })}. Resume it on the Routes page if the connection is back` : ''}`;
}
// Z.ai supports AutoZCoder's pooled multi-exit rotation by default; when poolMode is explicitly 'single', it keeps one steady exit (Direct or one user proxy).
export const steadyExit = (r: Route) => r.kind === 'direct' || (r.kind === 'proxy' && r.id !== 'proxy-pool' && r.id !== DEEPAI_CLEAN_ROUTE_ID && !exitGroupOf(r.id) && !r.poolUrls?.length);
export const zaiSteadyOnly = () => settings.zai?.poolMode === 'single';
export function routeForProvider(p: Provider, model: string, peek=false): Route {
  if (p.kind === 'zai' && zaiSteadyOnly()) {
    const id = p.routes?.ids?.[0] || 'direct';
    const r = settings.routes.find(x => x.id === id);
    if (p.routes?.paused?.includes(id)) throw new GatewayError(`The route of ${p.name} is paused. Resume it on the Routing page.`, 503, 'route_unavailable');
    if (!r || !r.enabled) throw new GatewayError(`The route chosen for ${p.name} (${r?.name || 'a deleted route'}) is switched off. Choose another on the Routing page.`, 503, 'route_unavailable');
    if (!steadyExit(r) || (!p.routes?.ids?.length && r.kind !== 'direct')) throw new GatewayError('Z.ai requires Direct or one steady proxy', 503, 'route_unavailable');
    return r;
  }
  const set = providerRoutes(p);
  if (!set) return routeFor(model, '', p.kind, peek);
  // Every connection is paused: that is the user's choice, so nothing else is tried, not even the backup exits.
  if (!set.ids.length) throw new GatewayError(`Every route of ${p.name} is paused. Resume one on the Routing page.`, 503, 'route_unavailable');
  const chosen=listedRoute(p,set,peek);
  if(chosen)return chosen;
  // Nothing in the list can take it. OpenCode Free and Kilo may be allowed the backup exits; every other provider stays inside its list.
  if (set.backups) { const from = settings.routes.find(r => r.id === set.ids[0]) || settings.routes.find(r => r.id === 'direct'); const alt = from && exhaustedAlternative(from, set.paused, p.kind); if (alt) return alt; }
  throw new GatewayError(`None of the routes chosen for ${p.name} can take this request right now: ${set.ids.map(id => whyNot(id, p.kind)).join('; ')}. ${(p.kind === 'free' || p.kind === 'kilo') && !set.backups && settings.exhaustedFailover !== false ? 'Its own route list does not allow the backup exits: on the Routing page, choose "Let it move on to the backup exits", or change its routes on the Providers page.' : 'Change them on the Providers page.'}`, 503, 'route_unavailable');
}
// The route to move to after a connection failure: the next one in the provider's list, never one outside it. A provider that follows the route
// in use uses the global fallback order.
// `tried` are the exits this request already used: with A, B and C in the list, a failure on B moves on to C, not back to A.
export function routeAfter(p: Provider, current: Route, tried: readonly string[] = []): Route | undefined {
  if (p.kind === 'zai' && zaiSteadyOnly()) return;
  const set = providerRoutes(p);
  if(set)return listedRoute(p,set,true,current,tried);
  return standbyRoute(current,p.kind,tried);
}
// The route to move to when the one in use has used up the allowance of its address (OpenCode Free's, or Kilo's). `tried` are the exits this
// request already went through, so an exit whose mark did not stick is not tried twice.
export function exhaustedRouteAfter(p: Provider, current: Route, tried: readonly string[] = []): Route | undefined {
  if (p.kind === 'zai' && zaiSteadyOnly()) return;
  const set = providerRoutes(p);
  if (!set) return exhaustedAlternative(current, tried, p.kind);
  if (!set.ids.length) return;
  const next=listedRoute(p,set,true,current,tried);
  return next || (set.backups ? exhaustedAlternative(current, [...(set.paused || []), ...tried], p.kind) : undefined);
}
// Spread: every attempt picks again. Otherwise a failed connection moves on to the next route.
export const providerPicksAgain = (p: Provider) => { const set = providerRoutes(p); return set ? !!set.spread : settings.rotate; };
export const providerSwitches = (p: Provider) => !providerPicksAgain(p);
// Deterministic order used when a connection fails: WARP first, then the other routes in the order they were added, direct only if allowed.
function standbyCandidates(current:Route,kind?:string){
  return settings.routes.filter(r=>!r.ephemeral&&r.enabled&&r.id!==current.id&&carries(r,kind)&&!publicPool(r,kind)&&!coolingDownFor(r,kind)&&(r.kind!=='direct'||settings.allowDirect===true)&&(r.kind!=='warp'||!!warpTarget(undefined,true))&&groupCan(r,kind));
}
function standbyRoute(current:Route,kind?:string,excluded:readonly string[]=[]){
  const pool=standbyCandidates(current,kind);
  if(!pool.length)return;
  const rows=pool.map(r=>({
    available:true,excluded:excluded.includes(r.id),warp:r.kind==='warp',direct:r.kind==='direct',
  }));
  const index=networkIndex(rows,'standby',0,pickNetworkRoute);
  return index<0?undefined:pool[index];
}
export function failoverRoutes(current: Route, kind?: string): Route[] {
  const usable=standbyCandidates(current,kind);
  return [...usable.filter(r=>r.kind==='warp'),...usable.filter(r=>r.kind!=='warp'&&r.kind!=='direct'),...usable.filter(r=>r.kind==='direct')];
}
// One description of every route, used by the Routing page and the Proxies page so they cannot disagree.
// role: active = where requests go now; backup = used when the active exit is used up or cannot connect; off = never used.
export type RouteInfo = { role: 'active' | 'backup' | 'off'; label: string; tone: 'healthy' | 'cooldown' | 'error' | 'neutral'; detail: string };
export function describeRoutes(): Record<string, RouteInfo> {
  const out: Record<string, RouteInfo> = {}; const backupOn = settings.exhaustedFailover !== false;
  for (const r of settings.routes) {
    if (r.ephemeral) continue;
    const deepaiAttached = r.id === DEEPAI_CLEAN_ROUTE_ID && isDeepaiRouteAttached();
    const role: RouteInfo['role'] = !r.enabled ? 'off' : r.only === 'deepai' ? (deepaiAttached ? 'active' : 'off') : r.id === settings.routeId ? 'active' : backupOn && (r.id === 'proxy-pool' || r.kind !== 'direct' || settings.allowDirect === true) ? 'backup' : 'off';
    let label = r.status || 'Not tested'; let tone: RouteInfo['tone'] = 'neutral'; let detail = '';
    if (!r.enabled) { label = 'Disabled'; }
    else if (isExhausted(r)) { const refused = !!r.status?.startsWith('Refused'); label = refused ? 'OpenCode refused; cause unconfirmed' : 'OpenCode limit/access error'; tone = 'cooldown'; detail = refused ? `Recheck after ${resetTime(r.exhaustedUntil!)}. This is not evidence of relay transport failure.` : rerolling.has(r.id) ? 'Rechecking the relay…' : `Provider retry time ${resetTime(r.exhaustedUntil!)}; reset not guaranteed` + (r.recheckedAt ? ` · checked ${new Date(r.recheckedAt).toISOString().slice(11, 16)} UTC` : ''); }
    else if (exitGroupOf(r.id)) { const g = exitGroupOf(r.id)!; const live = g.live(); const out = live - g.ready('opencode'); label = !r.enabled ? 'Not running' : live ? `${live} ${g.unit}${live > 1 ? 's' : ''} connected` : 'Connecting'; tone = !r.enabled ? 'neutral' : live && out < live ? 'healthy' : 'cooldown'; detail = live && out ? `${out} used up for OpenCode Free today` : `Managed under Routing → ${g.label}`; }
    else if (r.id === 'proxy-pool') { const s = poolSummary(); label = s.clean ? `${s.clean} clean exit${s.clean > 1 ? 's' : ''} ready` : s.ready ? `${s.ready} model-ready` : 'No clean proxy yet'; tone = s.clean || s.ready ? 'healthy' : 'cooldown'; detail = `${s.exhausted} used up today · keeps ${s.target} ready`; }
    else if (r.id === DEEPAI_CLEAN_ROUTE_ID) { const s = deepaiCleanSummary(); label = s.healthy ? `${s.healthy} clean DeepAI ${s.healthy === 1 ? 'proxy' : 'proxies'} ready` : 'No clean DeepAI proxy yet'; tone = s.healthy ? 'healthy' : 'cooldown'; detail = 'Managed under DeepAI → Accounts (Fix Routing)'; }
    else if (r.kind === 'warp') { const up = !!warpTarget(undefined,true); label = up ? 'Connected' : 'Not connected'; tone = up ? 'healthy' : 'neutral'; detail = up ? '' : 'Connect it in the WARP panel below'; }
    else if (coolingDown(r)) { label = 'Cooling down'; tone = 'cooldown'; detail = `Until ${new Date(r.cooldownUntil!).toISOString().slice(11, 16)} UTC`; }
    else if (r.status === 'healthy') { label = 'Healthy'; tone = 'healthy'; if (r.kind === 'relay') { const i = relayInfo(r.id); if (i.egress) detail = `Address ${i.egress}` + (i.spent ? ` · ${i.spent} used up today` : ''); } }
    else if (r.status?.startsWith('HTTP')) tone = 'cooldown'; else if (r.status) tone = 'error';
    if (r.enabled && kiloLimited(r)) detail = (detail ? detail + ' · ' : '') + `Kilo's free limit until ${resetTime(kiloLimitUntil(r))}; Kilo uses other exits`;
    out[r.id] = { role, label, tone, detail };
  }
  return out;
}
// The order a request would try other exits in when the active one is used up, mirroring exhaustedAlternative.
export function backupChain(): { id: string; name: string; usable: boolean; why: string }[] {
  const current = settings.routes.find(r => r.id === settings.routeId); const chain: { id: string; name: string; usable: boolean; why: string }[] = [];
  if (settings.exhaustedFailover === false) return chain;
  const add = (r: Route, usable: boolean, why: string) => chain.push({ id: r.id, name: r.name, usable, why });
  const pool = settings.routes.find(r => r.id === 'proxy-pool' && r.id !== current?.id);
  if (pool) { const s = poolSummary(); const ok = pool.enabled && !coolingDown(pool) && s.ready > 0; add(pool, ok, !pool.enabled ? 'disabled' : s.ready ? `${s.ready} model-ready` : 'no clean proxy yet'); }
  const others = settings.routes.filter(r => !r.ephemeral && r.id !== 'proxy-pool' && r.id !== DEEPAI_CLEAN_ROUTE_ID && (!r.only || r.only === 'free') && r.id !== current?.id && r.kind !== 'direct');
  for (const r of [...others.filter(r => r.kind === 'warp'), ...others.filter(r => r.kind !== 'warp')]) { const g = exitGroupOf(r.id); add(r, r.enabled && !coolingDown(r) && (r.kind !== 'warp' || !!warpTarget(undefined,true)) && (!g || g.ready('opencode') > 0), !r.enabled ? 'disabled' : isExhausted(r) ? 'used up today' : coolingDown(r) ? 'cooling down' : r.kind === 'warp' && !warpTarget(undefined,true) ? 'not connected' : g && !g.live() ? 'not connected' : g && !g.ready('opencode') ? `every ${g.unit} used up` : g ? `${g.ready('opencode')} ${g.unit}${g.ready('opencode') > 1 ? 's' : ''} ready` : 'ready'); }
  const direct = settings.routes.find(r => r.kind === 'direct' && r.id !== current?.id); if (direct) add(direct, direct.enabled && settings.allowDirect === true && !coolingDown(direct), !direct.enabled ? 'switched off' : settings.allowDirect === true ? (isExhausted(direct) ? 'used up today' : 'allowed as last resort') : 'not a backup (see Your own address)');
  return chain;
}
// --- Relay instances ---
// A Bun relay on a serverless platform sends from the address of whichever instance serves the request, and a new instance has a new address
//. The relay reports its address on every answer; when OpenCode confirms that address is used up, Polygate asks the
// relay to recycle that instance and retries on the new one, and only retires the whole relay after several instances in a row are used up.
const spentEgress = new Map<string, Map<string, number>>(); const liveEgress = new Map<string, string>(); const bunRelays = new Set<string>(); const rotating = new Map<string, Promise<boolean>>();
const spentList = (id: string) => { const m = spentEgress.get(id); if (!m) return []; for (const [ip, until] of m) if (until <= now()) m.delete(ip); return [...m.keys()]; };
export const relayInfo = (id: string) => ({ egress: liveEgress.get(id) || '', spent: spentList(id).length, bun: bunRelays.has(id) });
const markSpent = (id: string, ip: string | null | undefined, until: number) => { if (!ip) return; let m = spentEgress.get(id); if (!m) spentEgress.set(id, m = new Map()); m.set(ip, until); };
const pause = (ms: number) => new Promise(r => setTimeout(r, ms));
async function relayControl(route: Route, control: string): Promise<{ instance: string; egress: string }> {
  const r = await fetch(route.url, { headers: { 'x-relay-key': route.token || '', 'x-relay-control': control }, signal: cancellable(10000) });
  if (!r.ok) { await r.body?.cancel(); throw new Error('HTTP ' + r.status); } return await r.json() as any;
}
// One rotation at a time per relay; concurrent requests that hit the same used-up instance wait for the same new one.
function rotateRelay(route: Route): Promise<boolean> {
  const running = rotating.get(route.id); if (running) return running;
  const job = (async () => {
    let before: { instance: string; egress: string }; try { before = await relayControl(route, 'ping'); await relayControl(route, 'recycle'); } catch { return false; }
    for (let i = 0; i < 10; i++) {
      await pause(i ? 800 : 1200);
      try { const p = await relayControl(route, 'ping'); if (p.instance !== before.instance && !spentList(route.id).includes(p.egress)) { liveEgress.set(route.id, p.egress); return true; } } catch { /* the old instance may still be draining */ }
    }
    return false;
  })().finally(() => rotating.delete(route.id)); rotating.set(route.id, job); return job;
}
const usedUpAnswer = () => new Response(JSON.stringify({ error: { type: 'FreeUsageLimitError', message: 'Free usage limit reached. Every instance of this relay that was tried is used up.', code: 429 } }), { status: 429, headers: { 'content-type': 'application/json', 'retry-after': String(Math.max(1, Math.round((nextResetAt() - now()) / 1000))) } });
export function relayRequest(url: string, init: RequestInit, route: Route) {
  const target=new URL(url);const headers=new Headers(init.headers);
  headers.set('x-relay-target',target.origin);headers.set('x-relay-path',target.pathname+target.search);
  if(route.token)headers.set('x-relay-key',route.token);
  headers.delete('host');headers.delete('content-length');
  // 'manual': the relay passes the site's own answer through, a redirect included. It is never followed (the access token header must not reach another host)
  // and is reported by relayRedirect instead of the bare "UnexpectedRedirect" the runtime used to throw.
  return {url:route.url,init:{...init,headers,redirect:'manual' as RequestRedirect}};
}
// A 3xx that came back through a relay: the site (or the platform in front of the relay) sent the request somewhere else instead of answering it.
export function relayRedirect(response:Response):Error|undefined{
  const location=response.headers.get('location')||'';
  if(response.status<300||response.status>=400||!location)return undefined;let where='another address';
  try{const u=new URL(location,'https://relay.invalid');where=(u.host==='relay.invalid'?'a path on the same address':u.host)+(u.host==='relay.invalid'?'':u.pathname.slice(0,40));}catch{/* keep the generic text */}
  return new Error(`redirected (HTTP ${response.status}) to ${where}`);
}
// Circuit breaker: three consecutive connection failures open the route for 30s, doubling on each re-open up to 5 minutes. One success closes it.
const BREAKER_THRESHOLD=3;
// What a failed route shows in the dashboard: the network's verdict in a few plain words. The raw text stays in the log.
export function plainRouteError(raw:string,kind?:string):string{
  const t=String(raw);
  const moved=/redirected \(HTTP (\d+)\) to (.+)$/i.exec(t);
  if(moved)return `The site sent the request to ${moved[2]} (HTTP ${moved[1]}) instead of answering it${kind==='relay'?'. This exit address may be blocked; another exit or region may work':''}`;
  if(/ECONNRESET|socket connection was closed|connection (was )?reset|forcibly closed|closed unexpectedly/i.test(t))return kind==='relay'?'Connection reset: the network or the relay host closed it (a network that blocks the site looks like this)':'Connection reset: the network closed it';
  if(/ETIMEDOUT|timed? ?out|TimeoutError|deadline/i.test(t))return 'No answer in time';
  if(/ENOTFOUND|EAI_AGAIN|getaddrinfo|no such host|could not resolve/i.test(t))return "Name not found: check the address and this computer's DNS";
  if(/ECONNREFUSED|connection refused|unable to connect/i.test(t))return 'Connection refused: nothing is listening at that address';
  if(/certificate|CERT_|self.signed|SSL|TLS handshake|unable to verify/i.test(t))return 'Secure connection failed: the certificate or handshake was rejected';
  return t.replace(/^(Type|Syntax)?Error:\s*/i,'').slice(0,160);
}
const canStandIn=(route:Route)=>settings.failover!==false&&settings.routes.some(r=>!r.ephemeral&&r.id!==route.id&&r.enabled&&!coolingDown(r)&&(r.kind!=='direct'||settings.allowDirect===true||settings.spreadDirect===true)&&(r.kind!=='warp'||!!warpTarget(undefined,true))&&groupCan(r)&&(r.id!=='proxy-pool'||hasCleanStandby()));
export function routeFailed(route:Route,reason:string,immediate=false){
  const raw=redactError(reason);route.status=plainRouteError(raw,route.kind);route.failures=(route.failures||0)+1;
  if(route.kind==='relay')tallyRoute(route.id,/redirected \(HTTP \d+\)/i.test(raw)?'redirected':'failed');
  // Resting only helps when another exit can take the requests meanwhile. With none (Direct alone, or failover off), a rest would only keep
  // refusing requests after the connection is back, until someone pressed Resume; the failure is still shown, and the next request tries again.
  if(!canStandIn(route)){if(route.failures>=BREAKER_THRESHOLD)route.failures=0;return;}
  if(immediate||route.failures>=BREAKER_THRESHOLD){route.opened=(route.opened||0)+1;route.cooldownUntil=now()+Math.min(300000,30000*2**(route.opened-1));route.failures=0;
    logEvent('warn','routes',`${route.name} is paused for ${Math.round((route.cooldownUntil-now())/1000)} s after failing: ${route.status}`,{route:route.id,kind:route.kind,reason:route.status,raw:raw===route.status?undefined:raw,pausedUntil:route.cooldownUntil});}
}
// The bundled relays answer a wrong or missing x-relay-key with this exact message; an upstream 401 passing through a relay looks different.
// A relay deployed before relays could reach any host answers a host outside OpenCode and Kilo with this refusal (Netlify words it differently).
const relayRefusedHost=async(r:Response)=>/Target (host not allowed|is not in the HTTPS host allowlist)/i.test(await r.clone().text().catch(()=>''));
const relayRejectedKey=async(r:Response)=>/Unauthorized relay request/i.test(await r.clone().text().catch(()=>''));
// The hosting platform answered instead of the relay: it switched the deployment off (Vercel's DEPLOYMENT_DISABLED once the free usage is spent,
// a paused, blocked or deleted project), Cloudflare stopped the Worker for the day (error 1027), or Netlify paused the site at its usage limit.
// The bundled relays mark every answer of theirs with x-relay-runtime, so an answer without it, saying one of these, came from the platform.
// Nothing sent to that relay will get through, so the request moves to another route and the relay rests for a while.
const nextUtcMidnight=()=>{const d=new Date();d.setUTCHours(24,0,0,0);return d.getTime();};
export async function relayPlatformOff(r:Response,name:string):Promise<{message:string;until:number}|undefined>{
  if(r.status<400||r.headers.get('x-relay-runtime'))return undefined;
  const header=r.headers.get('x-vercel-error')||'';const text=(await r.clone().text().catch(()=>'')).slice(0,2000);
  const vercel=/^DEPLOYMENT_(DISABLED|PAUSED|BLOCKED|NOT_FOUND|DELETED)$/.exec(header)||/\bDEPLOYMENT_(DISABLED|PAUSED|BLOCKED|NOT_FOUND|DELETED)\b/.exec(text);
  if(vercel){const code=`DEPLOYMENT_${vercel[1]}`;const gone=vercel[1]==='NOT_FOUND'||vercel[1]==='DELETED';
    // Vercel switches the whole account off, so another instance of the same relay never helps; the usage rarely comes back within hours.
    return {until:now()+6*3600000,message:gone?`Vercel no longer has this relay's deployment (${name}, ${code}): the project was deleted or renamed. Deploy the relay again on the Relays page, or remove it. Requests use the other routes meanwhile.`
      :`Vercel has switched off this relay's deployment (${name}, ${code}). This usually means the Vercel account went over its free usage this month, or the project was paused or blocked; see the project on vercel.com. Deploy the relay on another account or platform, or wait for the usage to reset. Requests use the other routes meanwhile.`};}
  if(/error code:?\s*1027\b/i.test(text))return {until:nextUtcMidnight(),message:`Cloudflare has stopped this relay Worker for today (${name}, error 1027): the free plan's daily request limit is used up. It works again after 00:00 UTC. Requests use the other routes meanwhile.`};
  if(/(paused|suspended)[^.]{0,80}usage limit|usage limit[^.]{0,80}(paused|suspended)/i.test(text)&&/netlify/i.test(text+(r.headers.get('server')||'')))return {until:now()+6*3600000,message:`Netlify has paused this relay site (${name}): the account reached its usage limits. See the site on netlify.com, or deploy the relay on another platform. Requests use the other routes meanwhile.`};
  return undefined;
}
export function routeSucceeded(route:Route,ms:number){route.latency=ms;route.status='healthy';route.failures=0;route.opened=0;route.cooldownUntil=0;}
// A caller-side abort (client disconnect, request deadline) says nothing about the route; a timeout the caller set on the route itself does.
const callerCancelled=(init:any)=>{const s=init?.signal as AbortSignal|undefined;return !!s?.aborted&&(s.reason as any)?.name!=='TimeoutError';};
const LOOPBACK=['127.0.0.1','localhost','[::1]'];
// What a relay can reach: public HTTPS hosts. A provider on a local address or plain http is reached directly, whichever route is in use.
export const relayReaches=(u:URL)=>{const h=u.hostname.toLowerCase();return u.protocol==='https:'&&!(/^[\d.]+$/.test(h)||h.includes(':')||h==='localhost'||/\.(localhost|local|internal|lan)$/.test(h));};
const directOff=()=>!directOn();
// A host on this machine or the local network: loopback, private and link-local addresses, single-label names and local-only suffixes.
export function privateHost(raw:string){
  const h=raw.toLowerCase().replace(/^\[|\]$/g,'').replace(/\.$/,'');
  if(h==='localhost'||/\.(localhost|local|internal|lan|home\.arpa)$/.test(h)||(!h.includes('.')&&!h.includes(':')))return true;
  // URL.hostname serializes a mapped IPv4 address as two hex words, even when the URL used dotted decimal.
  const mapped=/^::ffff:([\da-f]{1,4}):([\da-f]{1,4})$/.exec(h);
  const v4=h.replace(/^::ffff:/,'').split('.');
  if(mapped || (v4.length===4 && v4.every(o=>/^\d{1,3}$/.test(o)&&Number(o)<=255))){
    const hi=mapped?parseInt(mapped[1],16):Number(v4[0])*256+Number(v4[1]),a=hi>>8,b=hi&255;
    return a===10||a===127||a===0||(a===172&&b>=16&&b<=31)||(a===192&&b===168)||(a===169&&b===254)||(a===100&&b>=64&&b<=127);
  }
  if(h.includes(':'))return h==='::1'||/^f[cd][0-9a-f]{2}:/.test(h)||/^fe[89ab][0-9a-f]:/.test(h);
  return false;
}
// Turns any proxy URL into one Bun's fetch can use: HTTP(S) proxies pass through, SOCKS5 goes through the native bridge, SOCKS4 and SOCKS5 through the local bridge (backend/socks-bridge.ts).
export async function usableProxy(proxy:string):Promise<string>{
  const socks=parseSocksUrl(proxy);if(socks)return socksBridge(socks);
  return proxy;
}
async function viaPool(route:Route,url:string,init:any,quiet=false):Promise<Response>{
  const attempts=Math.max(1,settings.pool?.retries??3);let last:unknown;let exhausted:Response|undefined;const rid=routeContext.getStore()?.requestId;const failedProxies=new Set<string>();
  for(let i=0;i<attempts;i++){
    const pick=await pickPoolProxy(route,failedProxies);
    if(!pick){if(exhausted)return exhausted;throw new GatewayError('No model-ready proxy is available in the pool. Test the pool with models on the Proxies page, or add proxies.',503,'route_unavailable');}
    const started=now();
    try{
      const response=await fetch(url,{...init,proxy:await usableProxy(pick.proxy)});
      // A used-up daily allowance belongs to this proxy's exit address: retire it until the reset and try the next clean one.
      if(!quiet&&response.status===429&&!isCanary(rid)){const seen=await suspectExhaustion(response);if(seen){const ex=await judgeExhaustion('pool:'+pick.url,false,response,seen,rid);if(ex){poolExhausted(pick.url,ex);noteExhaustion(rid,ex);exhausted?.body?.cancel().catch(()=>{});exhausted=response;continue;}if(ex===undefined){takeExhaustion(rid);noteRefused(rid);}else{takeExhaustion(rid);noteInconclusive(rid);}}}
      // Clear any exhaustion recorded on an earlier proxy so this proxy's answer is judged on its own merits.
      if(exhausted){exhausted.body?.cancel().catch(()=>{});exhausted=undefined;takeExhaustion(rid);}
      // 403 is how the free tier answers an IP it dislikes; the proxy is rotated out instead of blamed on the model.
      if(!quiet)poolReport(pick.url,response.status===403?'blocked':response.status<500?'ok':'bad',now()-started,false);return response;
    }catch(e){if(callerCancelled(init)){exhausted?.body?.cancel().catch(()=>{});takeExhaustion(rid);throw e;}if(!quiet)poolReport(pick.url,'unreachable',0);if(init?.signal?.aborted){exhausted?.body?.cancel().catch(()=>{});takeExhaustion(rid);throw e;}failedProxies.add(pick.url);last=e;}
  }
  if(exhausted)return exhausted;
  throw last;
}
export async function viaDeepaiCleanPool(route:Route,url:string,init:any,quiet=false,headerTimeoutMs=18_000):Promise<Response>{
  const tried=new Set<string>();
  let last:unknown;
  let wafFallback:Response|undefined;
  for(let i=0;i<4;i++){
    const picked=pickDeepaiCleanProxy(tried)||(()=>{
      const raw=route.poolUrls?.find(u=>!tried.has(u));
      return raw?{url:raw,proxy:raw}:undefined;
    })();
    if(!picked)break;
    tried.add(picked.url);
    const t0=now();
    const attemptAc=new AbortController();
    const upstreamSignal:AbortSignal|undefined=init?.signal;
    const onCallerAbort=()=>{attemptAc.abort(upstreamSignal?.reason);};
    if(upstreamSignal){
      if(upstreamSignal.aborted)attemptAc.abort(upstreamSignal.reason);
      else upstreamSignal.addEventListener('abort',onCallerAbort,{once:true});
    }
    const headerTimer=headerTimeoutMs>0?setTimeout(()=>{
      attemptAc.abort(new GatewayError(`DeepAI proxy ${picked.url} timed out after ${headerTimeoutMs} ms`,504,'timeout'));
    },headerTimeoutMs):undefined;
    try{
      const response=await fetch(url,{...init,signal:attemptAc.signal,proxy:await usableProxy(picked.proxy)});
      clearTimeout(headerTimer);
      const ms=Math.max(1,now()-t0);
      if(response.status===400||response.status===404||response.status===429){
        const ct=response.headers.get('content-type')||'';
        let html=ct.toLowerCase().includes('text/html');
        if(!html&&!ct.toLowerCase().includes('application/json')){
          const snippet=await response.clone().text().catch(()=>'');
          html=looksLikeHtmlBody(snippet,ct);
        }
        if(!html){
          if(!quiet)reportDeepaiCleanProxy(picked.url,'non_proxy_error',ms);
          await wafFallback?.body?.cancel().catch(()=>{});
          return response;
        }
      }
      if(response.status===403||response.status>=500){
        const ct=response.headers.get('content-type')||'';
        const snippet=ct.toLowerCase().includes('text/html')?'<!doctype html>':await response.clone().text().catch(()=>'');
        const badGateway=response.status>=502&&!snippet.trim();
        if(badGateway||looksLikeHtmlBody(snippet,ct)){
          if(!quiet)reportDeepaiCleanProxy(picked.url,'dirty');
          await wafFallback?.body?.cancel().catch(()=>{});
          wafFallback=response;
          continue;
        }
      }
      if(!quiet)reportDeepaiCleanProxy(picked.url,'clean',ms);
      await wafFallback?.body?.cancel().catch(()=>{});
      return response;
    }catch(e){
      if(callerCancelled(init)){await wafFallback?.body?.cancel().catch(()=>{});throw e;}
      if(!quiet)reportDeepaiCleanProxy(picked.url,'dirty');
      if(upstreamSignal?.aborted){await wafFallback?.body?.cancel().catch(()=>{});throw e;}
      last=e;
    }finally{
      clearTimeout(headerTimer);
      upstreamSignal?.removeEventListener('abort',onCallerAbort);
    }
  }
  if(wafFallback)return wafFallback;
  if(last)throw last;
  throw new GatewayError('DeepAI Clean Proxies has no working proxy right now. Run Fix Routing on the DeepAI page to scan for clean proxies.',503,'route_unavailable');
}
// An exit group's route (Psiphon, Surfshark): one exit per request. A confirmed used-up exit is remembered by its address and the
// request goes on through the next exit; with skipping off, the refusal is returned as it is.
// OpenCode's daily allowance and Kilo's per-address limit are each judged for the service the request goes to: an exit used up for one
// stays in turn for the other and for every other provider.
// The exit each request's answer came through, read once by the gateway for the request log (the route name stays "Psiphon").
const exitRegions=new Map<string,string>();
export const takeExitRegion=(rid:string|undefined)=>{if(!rid)return;const r=exitRegions.get(rid);exitRegions.delete(rid);return r;};
export const takePsiphonRegion=takeExitRegion;
async function viaGroup(g:ExitGroup,url:string,init:any,quiet=false):Promise<Response>{
  const rid=routeContext.getStore()?.requestId;const scope=requestScope(url);const tried=new Set<string>();let last:unknown;let exhausted:Response|undefined;let exhaustedAt='';
  // A request refused through a region whose small check passed: OpenCode's limits are not all per address and per day (one model can be
  // limited on an exit where another still answers), so it goes on to another region, at most twice, before the refusal is returned.
  let refused:Response|undefined;let refusedAt='';let refusals=0;
  const via=(r:Response,region:string)=>{if(!quiet&&rid&&!isCanary(rid)){exitRegions.set(rid,region);if(exitRegions.size>300)exitRegions.delete(exitRegions.keys().next().value!);}return r;};
  // A refusal goes back as a refusal: a used-up note from an earlier region is dropped, or the gateway would read the next exit's failure as used up.
  const giveUp=()=>{if(refused){exhausted?.body?.cancel().catch(()=>{});takeExhaustion(rid);noteRefused(rid);return via(refused,refusedAt);}return exhausted&&via(exhausted,exhaustedAt);};
  // Why the request left the region it was on, said in the log line when it reaches the next one.
  let moved:{from:string;why:string}|undefined;
  const attempts=Math.max(1,Math.min(6,g.live()));
  for(let i=0;i<attempts;i++){
    const pick=g.pick(tried,scope);
    if(!pick){const r=giveUp();if(r)return r;if(last)throw last;throw new GatewayError(g.unavailable(scope),503,'route_unavailable');}
    tried.add(pick.region);
    if(!quiet&&moved&&!isCanary(rid))logEvent('info',g.source,`A request moved from ${g.label} ${moved.from} (${moved.why}) to ${pick.region}`,{from:moved.from,to:pick.region,request:rid});
    moved=undefined;
    try{
      const response=await fetch(url,{...init,proxy:await socksBridge({host:'127.0.0.1',port:pick.port})});
      if(!quiet&&response.status===429&&!isCanary(rid)&&scope==='opencode'){const seen=await suspectExhaustion(response);if(seen){const ex=await judgeExhaustion(g.id+':'+pick.region,false,response,seen,rid);
        if(ex){if(!ex.refused)g.spent(pick.region,ex.until);noteExhaustion(rid,ex);if(!g.skips()){refused?.body?.cancel().catch(()=>{});exhausted?.body?.cancel().catch(()=>{});return via(response,pick.region);}exhausted?.body?.cancel().catch(()=>{});exhausted=response;exhaustedAt=pick.region;moved={from:pick.region,why:ex.refused?'refused by OpenCode Free':'its exit is used up for OpenCode Free'};continue;}
        if(ex===undefined){refused?.body?.cancel().catch(()=>{});refused=response;refusedAt=pick.region;if(++refusals<=2&&g.skips()){moved={from:pick.region,why:'OpenCode Free refused the request though a small check passed'};continue;}return giveUp()!;}takeExhaustion(rid);noteInconclusive(rid);}}
      // Kilo's anonymous limit belongs to the exit's address (backend/kilo.ts): set this region aside for Kilo and try the next one. When every
      // region is limited the last answer goes back, and the gateway rests the whole route for Kilo as it does for any exit.
      if(!quiet&&response.status===429&&scope==='kilo'){const text=await response.clone().text().catch(()=>'');if(/PROMOTION_MODEL_LIMIT_REACHED/.test(text)){g.kiloLimited(pick.region,now()+30*60000);if(!g.skips()){refused?.body?.cancel().catch(()=>{});return via(response,pick.region);}exhausted?.body?.cancel().catch(()=>{});exhausted=response;exhaustedAt=pick.region;moved={from:pick.region,why:"Kilo's free limit for its address"};continue;}}
      if(exhausted){exhausted.body?.cancel().catch(()=>{});exhausted=undefined;takeExhaustion(rid);}
      if(refused){refused.body?.cancel().catch(()=>{});refused=undefined;}
      if(!quiet)g.ok(pick.region);return via(response,pick.region);
    }catch(e){if(callerCancelled(init)){exhausted?.body?.cancel().catch(()=>{});refused?.body?.cancel().catch(()=>{});takeExhaustion(rid);throw e;}if(!quiet)g.failed(pick.region);if(init?.signal?.aborted){exhausted?.body?.cancel().catch(()=>{});refused?.body?.cancel().catch(()=>{});takeExhaustion(rid);throw e;}last=e;moved={from:pick.region,why:'it could not connect'};}
  }
  const r=giveUp();if(r)return r;
  throw last;
}
const isReadOnly=(init:any)=>['GET','HEAD'].includes(String(init?.method||'GET').toUpperCase());
// Keep gateway failover semantics without treating a provider's allowance as a broken connection.
class WarpFreeUnavailable extends GatewayError {
  constructor(){super('Cloudflare WARP has no tunnel with available OpenCode Free allowance.',503,'route_unavailable');}
}
async function viaWarp(route:Route,url:string,init:any,quiet:boolean){
  const rid=routeContext.getStore()?.requestId;
  const check=!quiet&&!isCanary(rid)&&!isReadOnly(init)&&requestScope(url)==='opencode';
  const tried=new Set<number>();
  for(let i=0;i<4;i++){
    const target=route.id.startsWith('warp-pin:')?warpPinnedTarget(route.id):warpTarget(check?'free':undefined,false,tried);
    if(!target){
      if(check&&!route.id.startsWith('warp-pin:')&&warpTarget(undefined,true,tried))throw new WarpFreeUnavailable();
      throw new GatewayError('Cloudflare WARP has no usable tunnel for this request.',503,'route_unavailable');
    }
    tried.add(target.port);
    let response:Response;
    try{const proxy=await socksBridge(target);if(!warpTargetActive(target))throw new GatewayError('The selected WARP tunnel changed before dispatch.',503,'route_unavailable');response=await fetch(url,{...init,proxy});}
    catch(e){if(!callerCancelled(init)&&!quiet&&!isCanary(rid)&&!isReadOnly(init)&&warpTargetActive(target))warpFailure(target.port);throw e;}
    const seen=check?await suspectExhaustion(response):undefined;
    let ex:Exhaustion|undefined|null;
    if(seen){
      const pin=pinWarpTarget(route.id,target);
      try{ex=pin?await judgeExhaustion(pin,false,response,seen,rid):null;}
      finally{if(pin)releaseWarpPin(pin);}
      if(ex){
        warpSpent(target,ex.until);
        if(i<3&&settings.exhaustedFailover!==false&&warpTarget('free',true,tried)){void response.body?.cancel().catch(()=>{});continue;}
      }
    }
    if(warpTargetActive(target)&&!quiet)warpSuccess(target.port);
    return {response,judged:{seen,ex}};
  }
  throw new GatewayError('Cloudflare WARP has no usable tunnel for this request.',503,'route_unavailable');
}
export async function networkFetch(raw: string|URL|Request, init: any = {}, explicit?: string): Promise<Response> {
  const url=typeof raw==='string'?raw:raw instanceof URL?raw.toString():raw.url;
  const local=new URL(url);if(LOOPBACK.includes(local.hostname)) return fetch(url,init);
  const id=explicit||routeContext.getStore()?.routeId||settings.routeId;
  const route=findRoute(id);
  if(!route)throw new GatewayError('Network route is disabled or missing',503,'route_unavailable');
  if(route.kind==='relay'&&!relayReaches(local)){
    // A relay cannot carry this destination, so it would leave from this computer's own address. That is allowed for a local or private
    // address, but not for a public one once Direct is switched off ("Never use my own address").
    if(directOff()&&!privateHost(local.hostname))throw new GatewayError(`${local.protocol==='http:'?'This plain-http address':'This address'} (${local.host}) cannot go through a relay, and Direct is switched off, so it was not sent. Use an HTTPS host name, or another exit.`,503,'route_unavailable');
    return fetch(url,init);
  }
  const started=now();let judged:{seen?:Exhaustion;ex?:Exhaustion|null}|undefined;
  // Diagnostic lookups (egress identity) must not move a route's health or open its breaker.
  const quiet=!!init?.polygateQuiet;if(quiet){init={...init};delete init.polygateQuiet;}
  const attempt=quiet?undefined:beginAttempt(routeContext.getStore()?.requestId||'',url,init);
  try{
    let response:Response;
    if(route.kind==='relay'){
      const max=Math.max(0,Math.min(10,Number(settings.relayRotations??4)));const rid0=routeContext.getStore()?.requestId;
      for(let spin=0;;spin++){
        const r=relayRequest(url,init,route);const avoid=spentList(route.id);if(avoid.length&&bunRelays.has(route.id))(r.init.headers as Headers).set('x-relay-avoid',avoid.join(','));
        // A relay that is known to run Bun is a pool of instances: when one cannot be reached, take another before giving the route up.
        try{response=await fetch(r.url,r.init);const moved=relayRedirect(response);if(moved){await response.body?.cancel().catch(()=>{});throw moved;}}
        catch(e){if(callerCancelled(init)||init?.signal?.aborted||!bunRelays.has(route.id)||isCanary(rid0)||spin>=max||!await rotateRelay(route))throw e;continue;}
        const egress=response.headers.get('x-relay-egress');// A relay that reports its egress address can be rotated (relays/vercel-bun); the Netlify relay trusts the same handshake but has no instances.
      const bun=!!response.headers.get('x-relay-egress')&&trustedRuntime(response.headers.get('x-relay-runtime'));
        if(egress)liveEgress.set(route.id,egress);if(bun)bunRelays.add(route.id);
        if(!(bun||bunRelays.has(route.id))||isCanary(rid0))break;
        // The instance did not answer: the platform's own 5xx or the relay's own 502 carry no runtime header. A new instance usually works.
        if(!bun&&[500,502,503,504].includes(response.status)&&spin<max){if(await rotateRelay(route)){await response.body?.cancel().catch(()=>{});continue;}break;}
        // The instance knew its address was used up and refused before calling OpenCode: take another instance.
        if(response.headers.get('x-relay-rotate')==='1'){await response.body?.cancel().catch(()=>{});if(spin<max&&await rotateRelay(route))continue;response=usedUpAnswer();judged={seen:{until:nextResetAt(),seconds:0},ex:{until:nextResetAt(),seconds:0}};break;}
        if(response.status!==429)break;
        const seen=await suspectExhaustion(response);if(!seen)break;
        const ex=await judgeExhaustion(route.id,true,response,seen,rid0);judged={seen,ex};
        // Confirmed used up on this instance's address: recycle the instance and retry on the new one.
        if(ex&&!ex.refused&&spin<max){markSpent(route.id,egress,ex.until);if(await rotateRelay(route)){await response.body?.cancel().catch(()=>{});judged=undefined;continue;}}
        break;
      }
      const off=await relayPlatformOff(response,route.name);
      if(off){await response.body?.cancel().catch(()=>{});
        if(!quiet&&!isReadOnly(init)&&!isCanary(rid0))logEvent('warn','routes',off.message,{route:route.id,kind:route.kind,status:response.status});
        throw Object.assign(new GatewayError(off.message,503,'route_unavailable'),{restUntil:off.until});}
    }
    else if(route.kind==='warp'){const result=await viaWarp(route,url,init,quiet);response=result.response;judged=result.judged;}
    else if(route.kind==='proxy'){
      // Only a chat request spends Free allowance; catalog, version and other reads are not limited, so they skip the slow shared proxies.
      // Only while Direct is on: switched off, nothing leaves from this computer's own address, not even a model list.
      if(route.id==='proxy-pool'&&settings.catalogDirect!==false&&directOn()&&isReadOnly(init))response=await fetch(url,init);
      else if(route.id==='proxy-pool')response=await viaPool(route,url,init,quiet);
      else if(route.id===DEEPAI_CLEAN_ROUTE_ID)response=await viaDeepaiCleanPool(route,url,init,quiet);
      else if(exitGroupOf(route.id))response=await viaGroup(exitGroupOf(route.id)!,url,init,quiet);
      else {
        const proxyUrl=(route.url||'').trim();
        if(!proxyUrl)throw new GatewayError(`Proxy route "${route.name}" has no proxy URL configured.`,503,'route_unavailable');
        response=await fetch(url,{...init,proxy:await usableProxy(proxyUrl)});
      }
    }
    else response=await fetch(url,init);
    if(route.kind==='relay'&&response.status===403&&await relayRefusedHost(response)){await response.body?.cancel().catch(()=>{});response=new Response(JSON.stringify({error:{message:`This relay (${route.name}) is an older version that only forwards to OpenCode and Kilo. Press Update on the Relays page so it can reach any host.`,type:'relay_host_not_allowed'}}),{status:400,headers:{'content-type':'application/json'}});}
    finishAttempt(attempt,response);
    // A 429 with a Retry-After that counts down to the daily reset is probably this exit's allowance, but is confirmed first (judgeExhaustion); the gateway learns of it by request id.
    let exhausted=false;const rid=routeContext.getStore()?.requestId;
    if(response.status===429&&!quiet&&!isCanary(rid)&&route.id!=='proxy-pool'&&route.id!==DEEPAI_CLEAN_ROUTE_ID&&!exitGroupOf(route.id)){const seen=judged?judged.seen:await suspectExhaustion(response);const ex=judged?judged.ex:seen&&await judgeExhaustion(route.id,route.kind==='relay',response,seen,rid);if(ex&&route.kind==='relay')markSpent(route.id,liveEgress.get(route.id),ex.until);if(seen&&ex===undefined)noteRefused(rid);if(seen&&ex===null)noteInconclusive(rid);if(ex){exhausted=true;noteExhaustion(routeContext.getStore()?.requestId,ex);if(route.id.startsWith('pool:'))poolExhausted(route.id.slice(5),ex);else if(exitOfVirtual(route.id)){const v=exitOfVirtual(route.id)!;if(!ex.refused)v.group.spent(v.region,ex.until);}else if(route.id!=='proxy-pool'&&route.id!==DEEPAI_CLEAN_ROUTE_ID&&route.kind!=='warp'){routeExhausted(route,ex);if(!ex.refused)scheduleReroll(route);}}}
    // Route health follows delivery, not the model's verdict: a 429 or 500 from the provider means the route worked.
    if(quiet||isCanary(rid)){/* diagnostic lookup or confirmation: leave route health alone */}
    else if(route.id.startsWith('pool:')){/* virtual route: the pool keeps its own health */}
    else if(exitOfVirtual(route.id)){/* one exit of a group: the group keeps its own health */}
    // The relay's own refusal of a wrong access token is not delivery: the relay answered, but nothing it is sent will ever get through.
    else if(route.kind==='relay'&&response.status===401&&await relayRejectedKey(response))routeFailed(route,'The relay rejected its access token (HTTP 401). Check the token on the Relays page.',true);
    else if(route.kind==='relay'&&(response.status===502||response.status===504))routeFailed(route,`HTTP ${response.status}`);
    else if(!exhausted&&(response.status<500||route.kind==='direct')){if(route.kind==='relay'&&response.status<400)tallyRoute(route.id,'ok');routeSucceeded(route,now()-started);}
    return response;
  }catch(e){
    finishAttempt(attempt,undefined,e);
    if(e instanceof WarpFreeUnavailable)throw e;
    // Background reads (model lists, version and identity checks) carry no one's request, and a slow one times out now and then: they never
    // put an exit to rest. Only requests that send something (chat) count toward the breaker.
    if(quiet||callerCancelled(init)||isCanary(routeContext.getStore()?.requestId)||route.id.startsWith('pool:')||!!exitOfVirtual(route.id)||isReadOnly(init))throw e;
    routeFailed(route,e instanceof GatewayError?e.message:String(e),e instanceof GatewayError&&e.type==='route_unavailable'&&route.kind!=='proxy');
    // A relay its platform switched off rests until it may be back, not the breaker's few minutes, when another exit can stand in.
    const restUntil=Number((e as any)?.restUntil)||0;if(restUntil&&route.cooldownUntil&&route.cooldownUntil>now()){route.cooldownUntil=Math.max(route.cooldownUntil,restUntil);persist();}
    throw e;
  }
}
// What a route test sends, and how its answer is read, depends on the provider chosen in the dialog. OpenCode Free keeps its own check (the model list
// plus a chat that also settles the daily-allowance mark, checkChat); any other provider gets its model list and one small chat, read in plain words.
// chat 'ok' means the test model answered to the end; 'incomplete' means the request was accepted and the answer did not finish.
// One model is asked (`model`), so a pass says the exit works for that provider, not that every model of it will answer.
// until: when a check found the exit used up, the end of the wait the provider gave.
export type RouteTest={ok:boolean;status:number;latency?:number;buffered:boolean;chat:string;summary:string;provider?:string;model?:string;until?:number;regions?:ExitTest[]};
export type ExitTest={region:string;exitIp:string;ok:boolean;chat:string;latency?:number;summary:string};
export type PsiphonRegionTest=ExitTest;
function testProvider(route:Route,providerId?:string):Provider|undefined{
  const enabled=settings.providers.filter(p=>p.enabled&&(p.kind!=='zai'||!!settings.zai?.accounts?.some(a=>a.enabled))&&(p.kind!=='deepai'||!!settings.deepai?.accounts?.some(a=>a.enabled))&&(p.kind!=='freebuff'||!!settings.freebuff?.accounts?.some(a=>a.enabled)||!!settings.freebuff?.workspace?.enabled));
  const chosen=providerId?enabled.find(p=>p.id===providerId):route.only?enabled.find(p=>p.kind===route.only):undefined;
  if(providerId&&!chosen)throw new GatewayError('That provider is not enabled',400);
  if(chosen&&route.only&&chosen.kind!==route.only&&!(route.only==='kilo'&&(chosen.kind==='openai'||chosen.kind==='workbuddy'||chosen.kind==='qwenwork'||chosen.kind==='zai'||chosen.kind==='deepai'||chosen.kind==='freebuff')))throw new GatewayError(`This relay carries ${route.only==='kilo'?'Kilo':route.only} only, so it cannot be tested with ${chosen.name}`,400);
  if(!chosen&&route.only)throw new GatewayError(`This relay carries ${route.only==='kilo'?'Kilo':route.only} only; enable that provider to test it`,400);
  return chosen&&chosen.kind!=='free'?chosen:undefined;
}
async function chatCheck(route:Route,p:Provider):Promise<{chat:string;line:string;model?:string}>{
  if(p.kind==='freebuff'){const {freebuffRouteCheck}=await import('./providers/freebuff/provider');return freebuffRouteCheck(route.id);}
  const {rankedModels,providerChat,sessionFor}=await import('./providers');const {isAddressLimit}=await import('./providers/kilo/provider');
  const usable=rankedModels().filter(m=>m.providerId===p.id&&m.state!=='unavailable'&&m.cooldownUntil<=Date.now()).sort((a,b)=>(a.state==='available'?0:1)-(b.state==='available'?0:1)||(a.latency||1e9)-(b.latency||1e9));
  const model=usable[0];if(!model)return {chat:'unknown',line:`a chat request could not be sent: no ${p.name} model is ready`};
  let r:Response;
  try{r=await providerChat(p,model,{messages:[{role:'user',content:'Reply with OK.'}],max_tokens:8,stream:true},cancellable(30000),route.id,sessionFor('route-test',[{role:'user',content:'route-test'}],{}),newCanaryId());}
  catch(e:any){return {chat:'unknown',line:`a chat request could not be sent (${redactError(String(e?.message||e)).slice(0,140)})`};}
  if(r.ok){const why=await unfinished(r);return why?{chat:'incomplete',model:model.name,line:`and ${p.name} accepted a small chat request to ${model.name}, but ${why}`}:{chat:'ok',model:model.name,line:`and ${model.name} answered a small ${p.name} chat request`};}
  const text=await r.text().catch(()=>'');const brief=redactError(text.replace(/\s+/g,' ')).slice(0,140);
  if(p.kind==='kilo'&&isAddressLimit(r.status,text))return {chat:'limited',line:`but Kilo's free tier has stopped answering from this network address (it limits anonymous use per address). Try again later, from another exit, or with a saved Kilo key`};
  if(r.status===429)return {chat:'busy',model:model.name,line:`but ${model.name} was busy (HTTP 429). Try again in a minute`};
  if(r.status===401||r.status===403)return {chat:'refused',model:model.name,line:`but ${p.name} refused the request to ${model.name} (HTTP ${r.status}) from this exit${brief?': '+brief:''}`};
  return {chat:'unknown',model:model.name,line:`but a chat request to ${model.name} through it failed (HTTP ${r.status}${brief?' '+brief:''})`};
}
// Every route test leaves its outcome in the Logs page: a test that passed and a chat that is then refused are easier to understand side by side.
function tested<T extends {chat:string;summary:string;status?:number;latency?:number}>(route:Route,res:T):T{logEvent(res.chat==='ok'?'info':'warn','routes',res.summary,{route:route.id,chat:res.chat,status:res.status,ms:res.latency});return res;}
// An exit group is several exits behind one route: each connected exit is checked through itself, at the same time, so a used-up answer
// marks that exit alone and a passing one clears a stale mark. A check through the route itself would test one exit and judge them all.
async function testGroup(g:ExitGroup,route:Route,providerId?:string):Promise<RouteTest>{
  const ready=g.regionsReady();
  if(!route.enabled||!ready.length)throw new GatewayError(g.unavailable(),503,'route_unavailable');
  const scope=providerId?scopeOfKind(settings.providers.find(p=>p.id===providerId)?.kind):'opencode';
  const kilo=scope==='kilo';
  const regions:ExitTest[]=await Promise.all(ready.map(async({region,exitIp})=>{
    try{const t=await regionTester(g.id+':'+region,providerId);
      if(scope==='opencode'&&t.chat==='used-up')g.spent(region,t.until||nextResetAt());
      else if(scope==='opencode'&&t.chat==='ok')g.clean(region);
      else if(kilo&&t.chat==='limited')g.kiloLimited(region,now()+30*60000);
      else if(kilo&&t.chat==='ok'&&g.id==='surfshark')clearSurfsharkKiloLimit(exitIp);
      return {region,exitIp,ok:t.chat==='ok',chat:t.chat,latency:t.latency,summary:t.summary};}
    catch(e:any){return {region,exitIp,ok:false,chat:'unknown',summary:`${g.label} ${region}: ${redactError(String(e?.message||e)).slice(0,160)}`};}
  }));
  const good=regions.filter(r=>r.ok);const times=regions.map(r=>r.latency).filter((n):n is number=>typeof n==='number').sort((a,b)=>a-b);
  route.latency=times.length?times[Math.floor(times.length/2)]:route.latency;route.status=good.length?'healthy':route.status;if(good.length){route.failures=0;route.opened=0;route.cooldownUntil=0;}persist();
  const others=regions.filter(r=>!r.ok).map(r=>`${r.region} ${r.chat==='used-up'?'is used up':r.chat==='limited'?'reached Kilo\'s limit':r.chat==='refused'?'was refused':r.chat==='busy'?'was busy':'did not answer'}`);
  const summary=`${g.label}: ${good.length} of ${regions.length} ${g.unit}${regions.length>1?'s':''} answered${good.length?` (${good.map(r=>r.region).join(', ')})`:''}${others.length?`; ${others.join(', ')}`:''}.`;
  logEvent(good.length?'info':'warn','routes',summary,{route:route.id});
  return {ok:good.length>0,status:good.length?200:503,latency:route.latency,buffered:false,chat:good.length?'ok':regions[0]?.chat||'unknown',summary,provider:kilo?'Kilo Free':undefined,regions};
}
// Checks an exit's new address with the provider whose limit it had reached, through exactly that exit (Psiphon, Surfshark):
// OpenCode Free with the same small request as a route test, Kilo with one small chat request to a Kilo model.
for(const group of exitGroups())group.setChecker(async(region,scope)=>{
  const route=group.virtualRoute(region);if(!route)return {result:'unknown',note:`the ${group.unit} stopped`};
  if(scope==='opencode'){const c=await checkChat(route);return c.chat==='ok'?{result:'ok'}:c.chat==='used-up'||c.chat==='refused'?{result:'used-up',until:c.until}:{result:'unknown',note:c.note};}
  const kilo=settings.providers.find(p=>p.kind==='kilo'&&p.enabled);if(scope!=='kilo'||!kilo)return {result:'unknown',note:'Kilo is not enabled'};
  const c=await chatCheck(route,kilo);return c.chat==='ok'?{result:'ok'}:c.chat==='limited'?{result:'used-up',until:now()+30*60000}:{result:'unknown',note:c.line};
});
// Replaceable so tests can give each region's result without the network.
let regionTester=(id:string,providerId?:string)=>testRoute(id,providerId);export const __setPsiphonRegionTester=(fn?:typeof regionTester)=>{regionTester=fn||((id,p)=>testRoute(id,p));};
// A test cancelled from the dashboard reports the cancel, whichever step it was in (a check that is cut short only says "no answer").
export async function testRoute(id:string,providerId?:string):Promise<RouteTest>{const r=await testRouteOnce(id,providerId);stopIfCancelled();return r;}
async function testRouteOnce(id:string,providerId?:string):Promise<RouteTest>{
  if(typeof id!=='string'||!id)throw new GatewayError('Say which route to test',400);
  const group=exitGroupOf(id);if(group){const r=settings.routes.find(x=>x.id===id);if(!r)throw new GatewayError('Route not found',404);return testGroup(group,r,providerId);}
  const route=id.startsWith('pool:')?virtualPoolRoute(id.slice(5)):exitOfVirtual(id)?virtualExit(id):settings.routes.find(r=>r.id===id);if(!route)throw new GatewayError('Route not found',404);
  const other=testProvider(route,providerId);
  const start=now();
  try{
    // Reachability: OpenCode's catalog (not counted against any allowance), or the chosen provider's own catalog.
    const catalog=other&&other.kind!=='opencode'&&other.kind!=='zai'&&other.kind!=='deepai'&&other.kind!=='freebuff'?other.baseUrl.replace(/\/$/,'')+'/models':'https://opencode.ai/inference/v1/models';
    const r=(other?.kind==='opencode'||other?.kind==='zai'||other?.kind==='deepai'||other?.kind==='freebuff')?undefined:await networkFetch(catalog,{headers:other?.apiKey?{authorization:`Bearer ${other.apiKey}`}:{},signal:cancellable(15000)},id);await r?.body?.cancel();
    let reached=r?r.ok:true;let code=r?.status??200;
    if(other){
      const check=reached?await chatCheck(route,other):{chat:'unknown',line:`but ${other.name}'s model list answered HTTP ${code}`};
      if(other.kind==='freebuff'&&check.chat!=='ok'){
        reached=false;
        code=check.chat==='refused'?403:check.chat==='busy'?429:502;
        route.status=check.chat==='unknown'?'unreachable':`HTTP ${code}`;
      }else{
        route.status=reached?'healthy':`HTTP ${code}`;
      }
      route.latency=now()-start;if(reached&&code<500){route.failures=0;route.opened=0;route.cooldownUntil=0;}persist();
      return tested(route,{ok:reached,status:code,latency:route.latency,buffered:!!route.buffered,chat:check.chat,provider:other.name,model:check.model,summary:`${route.name}: ${reached?'connected, ':'reached, '}${check.line}.`});
    }
    route.status=reached?'healthy':`HTTP ${code}`;route.latency=now()-start;if(code<500){route.failures=0;route.opened=0;route.cooldownUntil=0;}persist();
    // The model list is not counted against the allowance, so reaching it proves only the connection. A chat request shows whether the Free tier accepts this exit.
    const check:ChatCheck=r!.ok&&!id.startsWith('pool:')&&id!=='proxy-pool'?await checkChat(route,true):{chat:'unknown'};const asked=check.model?` to ${check.model}`:'';
    const summary=check.chat==='ok'&&check.unfinished?`${route.name}: connected, and OpenCode Free accepted a small chat request${asked}, but ${check.unfinished}.`
      :check.chat==='ok'?`${route.name}: connected, and ${check.model||'a model'} answered a small OpenCode Free chat request.`
      :check.chat==='used-up'?`${route.name}: connected, but OpenCode returned a limit/access error (provider retry time ${resetTime(check.until!)}; reset not guaranteed).`
      :check.chat==='refused'?`${route.name}: connected, but OpenCode Free refused a chat request${asked} through it.`
      :`${route.name}: connected, but a chat request could not be checked${check.note?' ('+check.note+')':''}.`;
    return tested(route,{ok:r!.ok,status:r!.status,latency:route.latency,buffered:!!route.buffered,chat:check.chat==='ok'&&check.unfinished?'incomplete':check.chat,summary,provider:'OpenCode Free',model:check.model,...(check.until?{until:check.until}:{})});
  }catch(e){if(isCancelled())throw cancelledError(); // a cancelled test leaves the route as it was
    const raw=redactError(String((e as Error)?.message||e));route.status='unreachable';if(route.kind==='relay')tallyRoute(route.id,/redirected \(HTTP \d+\)/i.test(raw)?'redirected':'failed');persist();const said=plainRouteError(raw,route.kind);logEvent('warn','routes',`Tested ${route.name}: could not connect (${said})`,{route:route.id,error:raw});throw e instanceof GatewayError?e:new GatewayError('Could not connect through this route: '+said+'.',502,'route_unreachable');}
}
