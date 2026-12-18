import {refreshQwen} from './providers/qwenwork/auth';
import {qwenAutoGen} from './providers/qwenwork/autogen';
import {stopSignupOnShutdown} from './providers/qwenwork/generator';
import type { IncomingMessage } from 'node:http';
import path from 'node:path';
import { withRequestCancel } from './cancel';
import { existsSync, readFileSync, statSync, writeFileSync } from 'node:fs';
import { randomBytes } from 'node:crypto';
import { settings, models, stateDir, equal, redactError, saveModel } from './state';
import { admin } from './admin';
import { GatewayError } from './queue';
import { inference, clientKey, readJson, json, readiness } from './gateway';
import { startAutoChecks } from './model-checks';
import { initBridge, discover, stopBridge } from './providers';
import { serve } from './serve';
import { serverConfig, hostAllowed, clientIp, isHttps, loginGate, ensureAdminPassword, verifyPassword, createSession, sessionValid, sessionCookie, readSession, changePassword, resetPassword, signOutEverywhere, passwordManagedByEnv, rememberAdminToken } from './auth';
import { startWarp, stopWarp } from './warp';
import { startPsiphon, stopPsiphon } from './psiphon';
import { startSurfshark, stopSurfshark } from './surfshark';
import { startNotifier } from './notifications';
import { startPoolMaintenance } from './pool';
import { startExitRecheck } from './transport';
import { prometheus, scrapeState } from './metrics';
import { httpsRuntime, startHttps, stopHttps } from './https';
import { authenticateRequest, flushKeys, modelAllowed } from './keys';
import { version } from './version';
import { closeSocksBridges } from './socks-bridge';
import { logEvent, captureConsole, adminAction } from './logbook';
import { handleMcp, syncMcp, stopMcp } from './mcp';
import { setEngineGateway, stopEngine, pruneOldEngines, enginePaths } from './agent-engine';
import { pruneAgentBackups, stopAgent } from './agent';
import { startZaiMaintenance } from './providers/zai/auth';
import { captchaPool } from './providers/zai/captcha';
import { startClaimScheduler, stopClaimScheduler } from './providers/zai/claims';
import { autoGenerate } from './providers/zai/autogen';
import { importGeneratedResultFiles, setGeneratorGateway, stopGeneratorWorker } from './providers/zai/generator';
import { clearAllCaptchaCards } from './providers/zai/captcha-cards';
import { stopZaiProxyVerify } from './providers/zai/proxies';
import { startDeepaiMaintenance } from './providers/deepai/pool';
import { closeDeepaiLogins } from './providers/deepai/auth';
import { stopDeepaiFixRouting } from './providers/deepai/proxies';
import { closeDeepaiProofHelpers } from './providers/deepai/proof';
import { handleDeepaiFindService, handleDeepaiTheosExtension, handleDeepaiTranscribe, handleDeepaiUsageExtension, handleDeepaiWebSearch } from './providers/deepai/provider';
import { handleFreebuffToolHttp, startFreebuffMaintenance, stopFreebuffRuntime } from './providers/freebuff/provider';
import type { FreebuffHostedToolName } from './providers/freebuff/extras';
import { handleFreebuffAgentTurn } from './providers/freebuff/workspace';
const mimeTypes:Record<string,string>={'.js':'text/javascript','.mjs':'text/javascript','.css':'text/css','.svg':'image/svg+xml','.json':'application/json','.png':'image/png','.ico':'image/x-icon','.woff':'font/woff','.woff2':'font/woff2','.map':'application/json','.txt':'text/plain'};
export function childGatewayOrigin(host:string,port:number,tls=false):string{
  const bare=host.replace(/^\[|\]$/g,'');
  const target=bare==='::'||bare==='0:0:0:0:0:0:0:0'?'::1':bare==='0.0.0.0'?'127.0.0.1':bare;
  return `${tls?'https':'http'}://${target.includes(':')?`[${target}]`:target}:${port}`;
}
export async function startGateway(port=Number(process.env.POLYGATE_PORT||4317),host=serverConfig().host){
  const token=process.env.POLYGATE_ADMIN_TOKEN||randomBytes(32).toString('hex');rememberAdminToken(token);
  if(!process.env.POLYGATE_ADMIN_TOKEN)writeFileSync(path.join(stateDir,'admin-token'),token,{mode:0o600});
  const password=ensureAdminPassword(token);
  await initBridge();
  // Model pauses are off unless switched on: a pause saved by an earlier version is released at start, so it cannot outlast the setting.
  if(settings.cooldowns!==true)for(const m of models.values())if(m.cooldownUntil||m.state==='cooldown'){m.cooldownUntil=0;m.failCount=0;if(m.state==='cooldown')m.state='unchecked';saveModel(m);}
  // The admin token (root-only file on a server) is what the local manager signs in with; dashboard sessions use the password.
  const authed=(req:IncomingMessage)=>{const bearer=String(req.headers.authorization||'').replace(/^Bearer\s+/i,'');if(!!bearer&&equal(bearer,token)){(req as any).polygateManager=true;return true;}return sessionValid(readSession(req));};
  const handler=async(req:IncomingMessage,res:any)=>{
    res.setHeader('x-content-type-options','nosniff');res.setHeader('referrer-policy','no-referrer');
    try{
      const hostHeader=String(req.headers.host||'');if(!hostAllowed(hostHeader))throw new GatewayError('Unrecognized Host header. Set POLYGATE_ALLOWED_HOSTS to this hostname.',403);
      let url:URL;try{if(!hostHeader||/[\s/@\\?#]/.test(hostHeader))throw new Error();url=new URL(req.url||'/','http://'+hostHeader);}catch{throw new GatewayError('Invalid Host header or request URL',400,'invalid_request_error');}let p=url.pathname;
      // With a dashboard path (POLYGATE_DASHBOARD_PATH=/polygate) everything under it is the same app, so "/polygate/admin/..." and "/polygate/v1/..."
      // behave like "/admin/..." and "/v1/...". The bare root only forwards to it; the pages and assets are not served there. The API, the health
      // checks and the local management commands keep answering at the root as well, so existing clients and monitoring do not break.
      const dashboard=serverConfig().dashboardPath;
      if(dashboard){
        if(p===dashboard){res.writeHead(301,{location:dashboard+'/'+url.search});return res.end();}
        if(p.startsWith(dashboard+'/'))p=p.slice(dashboard.length);
        else if(p==='/'&&req.method==='GET'){res.writeHead(302,{location:dashboard+'/'+url.search});return res.end();}
        else if(req.method==='GET'&&!/^\/(v1\/|admin\/|mcp(\/|$)|health$|healthz$|readyz$|metrics$)/.test(p))throw new GatewayError('Endpoint not found',404);
      }
      // The MCP hub: client API keys, like the model API, and callable from browser-based MCP clients.
      if(p==='/mcp'||p.startsWith('/mcp/'))return await handleMcp(req,res,p);
      // The OpenAI/Anthropic surface is protected by API keys and must be callable from browser clients; everything else is same-origin only.
      if(p.startsWith('/v1/')){res.setHeader('access-control-allow-origin','*');res.setHeader('access-control-allow-headers','authorization, content-type, x-api-key, anthropic-version, anthropic-beta, x-session-id, x-session-affinity, x-zcode-affinity-scope, x-deepai-group, x-freebuff-workspace-id');res.setHeader('access-control-allow-methods','GET, POST, OPTIONS');res.setHeader('access-control-expose-headers','x-polygate-model, x-polygate-route, x-polygate-chain, x-polygate-skipped, retry-after');res.setHeader('access-control-max-age','600');if(req.method==='OPTIONS'){res.writeHead(204);res.end();return;}}
      else if(req.headers.origin){let sameOrigin=false;try{const scheme=isHttps(req)?'https:':'http:';sameOrigin=new URL(String(req.headers.origin)).origin===new URL(scheme+'//'+hostHeader).origin;}catch{/* malformed origin is refused below */}
        if(!sameOrigin&&!(process.env.POLYGATE_DEV==='1'&&req.headers.origin==='http://127.0.0.1:5173'))throw new GatewayError('Cross-origin request refused',403);}
      if(isHttps(req))res.setHeader('strict-transport-security','max-age=31536000');
      if(p==='/health'||p==='/healthz')return json(res,200,{ok:true,app:'Polygate',version,enabled:settings.enabled,uptime:Math.round(process.uptime())});
      if(p==='/readyz'){const r=readiness();return json(res,r.ready?200:503,{status:r.ready?'ready':'not_ready',...r});}
      if (p === '/metrics' && req.method === 'GET') {
        if (!authed(req)) throw new GatewayError('Sign in required',401,'authentication_error');
        const secret = process.env.POLYGATE_V2_PROJECTION;
        if (secret && equal(String(req.headers['x-pg-projection'] || ''),secret)) {
          return json(res,200,scrapeState());
        }
        res.writeHead(200,{'content-type':'text/plain; version=0.0.4; charset=utf-8','cache-control':'no-store'});
        res.end(prometheus());
        return;
      }
      if(p==='/admin/whoami'&&req.method==='GET')return json(res,200,{authenticated:authed(req),mode:serverConfig().desktop?'desktop':'server',passwordManagedByEnv:passwordManagedByEnv()});
      if(p==='/admin/login'&&req.method==='POST'){
        if(!String(req.headers['content-type']||'').startsWith('application/json'))throw new GatewayError('JSON content type required',415);
        const ip=clientIp(req);const wait=loginGate.retryAfter(ip);if(wait){logEvent('warn','auth',`Sign-in blocked for ${ip} after too many attempts`);res.setHeader('retry-after',String(wait));throw new GatewayError(`Too many sign-in attempts. Try again in ${Math.ceil(wait/60)} minute(s).`,429,'rate_limited');}
        // The attempt is counted before the body is read: parallel slow-body requests used to all pass the check above before any failed.
        loginGate.fail(ip);
        const b=await readJson(req,4096);if(!verifyPassword(String(b.password||''),token)){logEvent('warn','auth',`Wrong dashboard password from ${ip}`);throw new GatewayError('Incorrect password',401,'authentication_error');}
        loginGate.clear(ip);logEvent('info','auth',`Signed in to the dashboard from ${ip}`);res.setHeader('set-cookie',sessionCookie(createSession(),isHttps(req)));return json(res,200,{ok:true});
      }
      if(p==='/admin/logout'&&req.method==='POST'){logEvent('info','auth',`Signed out from ${clientIp(req)}`);res.setHeader('set-cookie',sessionCookie('',isHttps(req),0));return json(res,200,{ok:true});}
      if(p.startsWith('/admin/')){
        if(!authed(req))throw new GatewayError('Sign in required',401,'authentication_error');
        if(req.method==='POST'&&!String(req.headers['content-type']||'').startsWith('application/json'))throw new GatewayError('JSON content type required',415);
        if(p==='/admin/session'&&req.method==='POST'){res.setHeader('set-cookie',sessionCookie(createSession(),isHttps(req)));return json(res,200,{ok:true});}
        // Every change made from the dashboard or the manager is logged once it has gone through, or with the reason it was refused.
        const action=req.method==='POST'?adminAction(p):undefined;
        try{
          if(p==='/admin/password'&&req.method==='POST'){const b=await readJson(req,4096);changePassword(String(b.current||''),String(b.next||''),token,clientIp(req));res.setHeader('set-cookie',sessionCookie(createSession(),isHttps(req)));json(res,200,{ok:true});}
          else if(p==='/admin/reset-password'&&req.method==='POST'){if(!(req as any).polygateManager)throw new GatewayError('Only the local manager can reset the password',403);const b=await readJson(req);resetPassword(String(b.password||''));json(res,200,{ok:true});}
          else if(p==='/admin/signout-all'&&req.method==='POST'){signOutEverywhere();res.setHeader('set-cookie',sessionCookie('',isHttps(req),0));json(res,200,{ok:true});}
          else if(p==='/admin/shutdown'&&req.method==='POST'){json(res,200,{ok:true});setTimeout(()=>{void close().then(()=>process.exit(0),e=>{console.error('[gateway] Shutdown failed:',redactError(String(e)));process.exit(1);});},100);}
          else await withRequestCancel(res,req,()=>admin(req,res,p));
          if(action)logEvent('info',action[0],action[1]);return;
        }catch(e:any){if(action)logEvent('warn',action[0],`${action[2]} failed: ${redactError(e?.message||String(e))}`);throw e;}
      }
      // Only the parent gateway can request a private projection. Authenticate the client separately.
      const native=process.env.POLYGATE_V2_PROJECTION;
      if(native&&equal(String(req.headers['x-pg-projection']||''),native)){
        if(p==='/v1/models'&&req.method==='GET'){
          const key=await clientKey(req);
          return json(res,200,{
            providers:settings.providers.filter(x=>x.enabled).map(x=>x.id),
            chains:(settings.chains||[]).filter(c=>c.enabled).map(c=>c.name),
            grants:key.models||[],kinds:key.modelGrantKinds||{},
            models:[...models.values()].map(m=>({id:m.id,provider:m.providerId,upstream:m.upstreamId||'',unavailable:m.state==='unavailable'}))
          });
        }
        if(p==='/v1/messages/count_tokens'&&req.method==='POST'){
          await clientKey(req);
          return json(res,200,{authorized:true});
        }
      }
      if(p==='/v1/models'&&req.method==='GET'){const k=await clientKey(req);return json(res,200,{object:'list',data:[{id:'auto',object:'model',owned_by:'polygate'},...(settings.chains||[]).filter(c=>c.enabled).map(c=>({id:c.name,object:'model',owned_by:'polygate-chain'})),...[...models.values()].filter(m=>settings.providers.some(x=>x.id===m.providerId&&x.enabled)&&m.state!=='unavailable'&&modelAllowed(k,m.id)).map(m=>({id:m.id,object:'model',owned_by:m.providerId}))]});}
      if(req.method==='POST'&&['/v1/chat/completions','/v1/completions','/v1/responses','/v1/messages'].includes(p)){
        const protocol=p==='/v1/responses'?'responses':p==='/v1/messages'?'anthropic':p==='/v1/completions'?'completions':'chat';
        const project=protocol!=='chat'&&!!native&&equal(String(req.headers['x-pg-projection']||''),native);
        delete req.headers['x-pg-projection'];
        return await inference(req,res,protocol,project);
      }
      if(p==='/v1/messages/count_tokens'&&req.method==='POST'){await clientKey(req);const b=await readJson(req);return json(res,200,{input_tokens:Math.ceil(JSON.stringify(b).length/4),estimated:true});}
      if(p==='/v1/audio/transcriptions'&&req.method==='POST'){await clientKey(req);return await handleDeepaiTranscribe(req,res);}
      if(p==='/v1/deepai/web_search'&&req.method==='POST'){await clientKey(req);return await handleDeepaiWebSearch(req,res);}
      if(p==='/v1/deepai/find_service'&&req.method==='POST'){await clientKey(req);return await handleDeepaiFindService(req,res);}
      if(p==='/v1/deepai/theos'&&req.method==='GET'){await clientKey(req);return await handleDeepaiTheosExtension(req,res,url);}
      if(p==='/v1/deepai/usage'&&req.method==='GET'){await clientKey(req);return await handleDeepaiUsageExtension(req,res,url);}
      if((p==='/v1/agent/turns'||p==='/v1/freebuff/agent/turns')&&req.method==='POST'){const k=await authenticateRequest(req);return await handleFreebuffAgentTurn(req,res,k);}
      const freebuffTools:Record<string,FreebuffHostedToolName>={'/v1/freebuff/tools/web-search':'web-search','/v1/freebuff/tools/web-fetch':'web-fetch','/v1/freebuff/tools/docs-search':'docs-search','/v1/freebuff/tools/generate-image':'generate-image','/v1/freebuff/title':'title','/v1/freebuff/quick-status':'quick-status'};
      if(req.method==='POST'&&Object.hasOwn(freebuffTools,p)){await clientKey(req);return await handleFreebuffToolHttp(req,res,freebuffTools[p],readJson,json);}
      if(req.method==='GET'&&!p.startsWith('/v1/')){
        const root=process.env.POLYGATE_UI_DIST||path.resolve('dist');let decoded:string;try{decoded=decodeURIComponent(p);}catch{throw new GatewayError('Invalid asset path',400);}
        const target=path.resolve(root,'.'+decoded);if(!target.startsWith(path.resolve(root)+path.sep)&&target!==path.resolve(root))throw new GatewayError('Invalid asset path',400);
        const file=p!=='/'&&existsSync(target)&&statSync(target).isFile()?target:path.join(root,'index.html');if(!existsSync(file))return json(res,503,{error:{message:'UI is not built. Run bun run build:ui.'}});
        const mime=mimeTypes[path.extname(file).toLowerCase()]||'text/html';res.writeHead(200,{'content-type':mime,'content-security-policy':"default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self' data:; connect-src 'self'; frame-src 'self'; frame-ancestors 'none'"});res.end(readFileSync(file));return;
      }
      throw new GatewayError('Endpoint not found',404);
    }catch(e:any){
      // Requests turned away before they reach a model (wrong API key, unknown model, gateway paused, bad body) are logged here.
      if(String(req.url||'').includes('/v1/'))logEvent((e.status||500)>=500?'error':'warn','requests',`${e.status||500} ${req.method} ${String(req.url||'').split('?')[0]} · ${redactError(e.message||String(e),300)}`,{ip:clientIp(req),status:e.status||500,type:e.type});
      if(!res.headersSent&&e.retryAfter&&!res.getHeader('retry-after'))res.setHeader('retry-after',String(e.retryAfter));if(!res.headersSent)json(res,e.status||500,{error:{type:e.type||'gateway_error',message:redactError(e.message||String(e))}});else res.end();}
  };
  // HTTPS (when configured) applies from the first request: the same handler is bound with a certificate, on the configured port.
  // The desktop app never serves HTTPS: a saved HTTPS setting (from a server install's state, or set through the API) is ignored there.
  const desktop=serverConfig().desktop;
  const secure:ReturnType<typeof httpsRuntime>=desktop?{}:httpsRuntime();
  const recoveryOnly=!desktop&&!!settings.https&&settings.https.mode!=='off'&&!secure.tls;
  const firstHost=secure.tls?'0.0.0.0':recoveryOnly?'127.0.0.1':host;
  // The desktop app asks for the port it used last time, so clients keep working; if another program holds it now, any free port will do.
  let server:ReturnType<typeof serve>;
  try{server=serve(handler,secure.port||port,firstHost,secure.tls);}
  catch(e){if(!desktop||!port)throw e;console.error(`[gateway] Port ${port} is not available (${redactError(String((e as any)?.message||e))}); using a free port instead.`);server=serve(handler,0,firstHost,secure.tls);}
  if(recoveryOnly)console.error('[https] Configured certificate is unavailable; HTTP recovery is loopback-only until issuance succeeds.');
  let actual=server.port as number;
  // Wildcard listeners advertise a connectable address in the same IP family.
  let activeTls=Boolean(secure.tls);
  const updateChildOrigins=(listenerHost:string)=>{
    const origin=childGatewayOrigin(listenerHost,actual,activeTls);
    setEngineGateway(origin);
    setGeneratorGateway(origin, settings.keys[0]?.value || '', token);
  };
  updateChildOrigins(firstHost);
  // Agent backup copies nothing needs any more (folder backups are off by default) are cleaned up a minute after the start.
  const backupPrune=desktop?setTimeout(()=>pruneAgentBackups(true),60000):undefined;backupPrune?.unref?.();
  let current:{port:number;host:string;tls?:{cert:string;key:string}}={port:actual,host:firstHost,tls:secure.tls};
  // Swaps the listener (new certificate, new port, HTTPS on or off). The new socket is up before the old one stops accepting, so requests are not refused.
  // Where the port cannot be shared (same port, no reusePort), the old socket closes first; if the new bind then fails too, the previous
  // listener is bound again, so a failed swap never leaves the panel unreachable until a restart.
  const rebind=async(o:{port:number;host:string;tls?:{cert:string;key:string}})=>{
    let next;
    try{next=serve(handler,o.port,o.host,o.tls,true);}
    catch{
      server.stop();
      try{next=serve(handler,o.port,o.host,o.tls);}
      catch(e){
        try{server=serve(handler,current.port,current.host,current.tls);actual=server.port as number;}
        catch(restore){console.error('[https] Could not restore the previous listener:',redactError(String(restore)));}
        throw e;
      }
      server=next;actual=next.port as number;current={...o,port:actual};activeTls=Boolean(current.tls);updateChildOrigins(current.host);return actual;
    }
    const old=server;server=next;actual=next.port as number;current={...o,port:actual};activeTls=Boolean(current.tls);updateChildOrigins(current.host);old.stop();return actual;
  };
  let closing:Promise<void>|undefined;
  const close=()=>closing??=(async()=>{clearInterval(timer);clearTimeout(backupPrune);clearTimeout(enginePrune);stopAutoChecks();stopZaiMaintenance();stopDeepaiMaintenance();stopDeepaiFixRouting();closeDeepaiLogins();closeDeepaiProofHelpers();stopFreebuffRuntime();stopClaimScheduler();autoGenerate.stop();stopGeneratorWorker();qwenAutoGen.stop();stopSignupOnShutdown();clearAllCaptchaCards();stopZaiProxyVerify();captchaPool.stop();stopNotifier();stopRecheck();stopPool();logEvent('info','gateway','Polygate is stopping');stopMcp();flushKeys();server.stop(true);stopHttps();stopBridge();closeSocksBridges();stopAgent();await Promise.all([stopWarp(),stopPsiphon(),stopSurfshark(),stopEngine()]);})();
  if(process.env.POLYGATE_NO_DISCOVERY!=='1')discover().catch(e=>console.error('[catalog]',redactError(String(e))));
  startWarp().catch(e=>console.error('[warp]',redactError(String(e))));
  startPsiphon().catch(e=>console.error('[psiphon]',redactError(String(e))));
  startSurfshark().catch(e=>console.error('[surfshark]',redactError(String(e))));
  const prunePaths=desktop?enginePaths():undefined;
  const enginePrune=prunePaths?setTimeout(()=>{try{pruneOldEngines(prunePaths);}catch(e){console.error('[agent]',redactError(String(e)));}},5000):undefined;enginePrune?.unref?.();
  syncMcp();
  const stopPool=startPoolMaintenance();
  const stopZaiMaintenance=startZaiMaintenance();
  const stopDeepaiMaintenance=startDeepaiMaintenance();
  startFreebuffMaintenance();
  if(process.env.POLYGATE_TEST_MODE!=='1')void importGeneratedResultFiles().catch(e=>logEvent('warn','zai-generator',`Saved account recovery failed: ${redactError(String(e?.message||e))}`));
  startClaimScheduler();
  if(!desktop)startHttps(rebind,{port:secure.tls?port:actual,host}).catch(e=>console.error('[https]',redactError(String(e))));
  const stopNotifier=startNotifier();
  const stopRecheck=startExitRecheck();
  const stopAutoChecks=startAutoChecks();let last=Date.now();const timer=setInterval(()=>{
    void refreshQwen().catch(()=>{});
    if(Date.now()-last>=settings.refreshMinutes*60000){last=Date.now();discover().catch(()=>{});}
  },60000);timer.unref();
  if(password.generated)console.log(JSON.stringify({polygateDashboardPassword:{file:password.file}}));
  logEvent('info','gateway',`Polygate ${version} started on ${secure.tls?'https':'http'}://${firstHost.includes(':')?`[${firstHost}]`:firstHost}:${actual}`,{version,runtime:Bun.version,platform:process.platform,mode:desktop?'desktop':'server',state:stateDir});
  console.log(JSON.stringify({polygateReady:true,port:actual,host,https:!!secure.tls}));
  return {get server(){return server;},get port(){return actual;},token,close};
}
if(import.meta.main){
  // A forgotten promise (a cancelled body, a background check) must not end a gateway that is serving other requests: log it instead.
  process.on('unhandledRejection',e=>console.error('[gateway] Unhandled rejection:',redactError(String((e as any)?.stack||e))));
  captureConsole();
  const app=await startGateway();for(const signal of ['SIGINT','SIGTERM'] as const)process.once(signal,()=>{void app.close().then(()=>process.exit(0),e=>{console.error('[gateway] Shutdown failed:',redactError(String(e)));process.exit(1);});});
}
