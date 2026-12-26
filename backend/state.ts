import { retireWorkspace } from './storage/retired';
import {vaultClient} from './storage/native-vault';
import {desktopLibrary} from './native-library';
import {drainHistory,nativeClear,nativeRecord,nativeRoute} from './storage/native-activity';
import {activityStore} from './storage/activity';
import {nativeWrite} from './storage/model-writer';
import {nativeEnabled} from './native-pipe';
import { modelStore } from './storage/models';
import { databaseReady, nativePenalties, takeSnapshot } from './storage/native-init';
import { openStandalone } from './storage/standalone';
export { migrateHourly } from './storage/legacy-schema';
import {prepareProviderData,dataPath,type Integration} from './storage/provider-paths';
import {providerVault,ProviderReadError} from './storage/provider-vault';
import { randomBytes, createHmac, timingSafeEqual } from 'node:crypto';
import { mkdirSync, existsSync, readFileSync, writeFileSync, renameSync, openSync, writeSync, fsyncSync, closeSync, unlinkSync } from 'node:fs';
import path from 'node:path';
import os from 'node:os';
import type { Settings, Model, LogRow, Provider, Route, McpServer } from './types';

// Windows keeps state under %LOCALAPPDATA%; Linux follows XDG (a service sets POLYGATE_STATE explicitly).
export const stateDir = process.env.POLYGATE_STATE || (process.platform === 'win32' ? path.join(process.env.LOCALAPPDATA || os.homedir(), 'Polygate-v2', 'state') : path.join(process.env.XDG_STATE_HOME || path.join(os.homedir(), '.local', 'state'), 'polygate-v2'));
// The folder holds the vault key, the encrypted settings and the activity database: owner-only where the platform supports it.
const readOnly = process.env.POLYGATE_READ_ONLY_STATE === '1';
if (!readOnly) mkdirSync(stateDir, { recursive: true, mode: 0o700 });
const masterPath = path.join(stateDir, 'vault.key');
if (databaseReady() && !existsSync(masterPath)) throw Error('Native vault key missing. Restore the matching v2 profile.');
if (!existsSync(masterPath) && !readOnly) writeFileSync(masterPath, randomBytes(32), { mode: 0o600, flag: 'wx' });
const master = existsSync(masterPath) ? readFileSync(masterPath) : randomBytes(32);
// Written to a temporary file, flushed, then renamed over the old one: a crash leaves the old file or the new one, never half of one.
export function writeFileAtomic(file: string, data: string | Buffer, mode = 0o600) {
  const tmp = `${file}.${process.pid}.${randomBytes(4).toString('hex')}.tmp`; const fd = openSync(tmp, 'w', mode);
  try { writeAll(fd, typeof data === 'string' ? Buffer.from(data) : data); fsyncSync(fd); }
  catch (e) { closeSync(fd); try { unlinkSync(tmp); } catch { /* already gone */ } throw e; }
  try { closeSync(fd); renameSync(tmp, file); }
  catch (e) { try { unlinkSync(tmp); } catch { /* already gone */ } throw e; }
}
// writeSync may write fewer bytes than asked without an error; a file renamed over the old one must be complete.
export function writeAll(fd: number, bytes: Buffer, write: (fd: number, b: Buffer, offset: number, length: number) => number = writeSync) {
  for (let offset = 0; offset < bytes.length;) {
    const n = write(fd, bytes, offset, bytes.length - offset);
    if (!Number.isInteger(n) || n <= 0) throw new Error('The file could not be written completely (the disk may be full).');
    offset += n;
  }
}
export const deriveKey = (label: string) => createHmac('sha256', master).update(label).digest();
const configPath = path.join(stateDir, 'settings.vault');
// Built-in providers: present in every install, switched off instead of deleted. Kilo's catalog is the same free tier the dashboard lists.
export const KILO_ID = 'kilo';
export const KILO_BASE = 'https://api.kilo.ai/api/gateway';
const kiloProvider = (): Provider => ({ id: KILO_ID, name: 'Kilo Free', kind: 'kilo', enabled: true, baseUrl: KILO_BASE, apiKey: '', models: [], routeId: '' });
// Z.ai's coding plan (backend/zai.ts): built in, but off until an account is imported and it is switched on.
export const ZAI_ID = 'zai';
export const ZAI_BASE = 'https://zcode.z.ai/api/v1';
const zaiProvider = (): Provider => ({ id: ZAI_ID, name: 'Z.ai (ZCode)', kind: 'zai', enabled: false, baseUrl: ZAI_BASE, apiKey: '', models: [], routeId: '' });
// DeepAI Code (backend/deepai.ts): built in, off until accounts are added and switched on.
export const DEEPAI_ID = 'deepai';
export const DEEPAI_BASE = 'https://api.deepai.org';
const deepaiProvider = (): Provider => ({ id: DEEPAI_ID, name: 'DeepAI Code', kind: 'deepai', enabled: false, baseUrl: DEEPAI_BASE, apiKey: '', models: [], routeId: '' });
// Sponsored default OpenAI-compatible gateway preset (off until the user enters an API key).
export const NEXAMODEL_ID = 'nexamodel';
export const NEXAMODEL_BASE = 'https://api.nexamodel.app/v1';
const nexamodelProvider = (): Provider => ({ id: NEXAMODEL_ID, name: 'NexaModel (Sponsored)', kind: 'openai', enabled: false, baseUrl: NEXAMODEL_BASE, apiKey: '', models: [], routeId: '' });
// Keep custom provider prefixes when adding native providers to an existing vault.
export const QWEN_BASE='https://gateway.qwenwork.ai';
function qwenProvider(existing:Provider[]=[]):Provider{
  let id='qwenwork';
  for(let n=2;existing.some(p=>p.id===id);n++)id='qwenwork-'+n;
  return {id,name:'QwenWork',kind:'qwenwork',enabled:false,baseUrl:QWEN_BASE,apiKey:'',models:[],routeId:''};
}
function workbuddyProvider(existing: Provider[]=[]): Provider {
  let id='workbuddy';
  for(let n=2;existing.some(p=>p.id===id);n++)id='workbuddy-'+n;
  return {id,name:'WorkBuddy',kind:'workbuddy',enabled:false,baseUrl:'https://www.codebuddy.ai',apiKey:'',models:[],routeId:''};
}
export const FREEBUFF_ID = 'freebuff';
export const FREEBUFF_BASE = 'https://freebuff.com';
const freebuffProvider = (): Provider => ({ id: FREEBUFF_ID, name: 'Freebuff', kind: 'freebuff', enabled: false, baseUrl: FREEBUFF_BASE, apiKey: '', models: [], routeId: '' });
// Settings saved before a built-in provider existed get it added (Kilo enabled, behind OpenCode in auto; Z.ai, DeepAI, NexaModel and WorkBuddy off) without touching anything else.
// The built-ins always come first, in this order (OpenCode, Kilo, Z.ai, DeepAI, NexaModel, WorkBuddy, QwenWork, Freebuff), then the providers the user added, in the order they were added.
const BUILT_IN_ORDER: Record<string, number> = { free: 0, kilo: 1, zai: 2, deepai: 3, workbuddy: 5, qwenwork: 6, freebuff: 7 };
const builtInRank = (p: Provider) => p.id === NEXAMODEL_ID ? 4 : (BUILT_IN_ORDER[p.kind] ?? Number.MAX_SAFE_INTEGER);
export const withBuiltIns = (s: Settings): Settings => {
  const missing = [
    ...(s.providers.some(p => p.id === KILO_ID) ? [] : [kiloProvider()]),
    ...(s.providers.some(p => p.id === ZAI_ID) ? [] : [zaiProvider()]),
    ...(s.providers.some(p => p.id === DEEPAI_ID) ? [] : [deepaiProvider()]),
    ...(s.providers.some(p=>p.kind==='qwenwork')?[]:[qwenProvider(s.providers)]),
    ...(s.providers.some(p => p.kind === 'workbuddy') ? [] : [workbuddyProvider(s.providers)]),
    ...(s.providers.some(p => p.id === NEXAMODEL_ID) ? [] : [nexamodelProvider()]),
    ...(s.providers.some(p => p.id === FREEBUFF_ID) ? [] : [freebuffProvider()]),
  ];
  // Retire the old connector without sending a panel key to WorkBuddy.
  const providers = [...s.providers, ...missing].map(p=>p.kind==='workbuddy'&&(p.apiKey||p.baseUrl!=='https://www.codebuddy.ai')
    ?{...p,enabled:false,baseUrl:'https://www.codebuddy.ai',apiKey:'',selected:[],models:[]}:p).map((p, i) => ({ p, i })).sort((a, b) => builtInRank(a.p) - builtInRank(b.p) || a.i - b.i).map(x => x.p);
  return missing.length || providers.some((p, i) => p !== s.providers[i]) ? { ...s, providers } : s;
};
export const initialSettings = (): Settings => ({
  enabled: true, maxConcurrent: 0, noLimitDefaults: true, maxQueue: 32, timeoutMs: 120000, retries: 1, fallback: true,
  strategy: 'single', rotate: false, routeId: 'direct', refreshMinutes: 60, autoProbe: false, warpProxyPort: 40000,
  providers: [{ id: 'opencode', name: 'OpenCode Free', kind: 'free', enabled: true, baseUrl: '', apiKey: '', models: [], routeId: '' }, kiloProvider(), zaiProvider(), deepaiProvider(), nexamodelProvider(), workbuddyProvider(), qwenProvider(), freebuffProvider()],
  routes: [{ id: 'direct', name: 'Direct connection', kind: 'direct', url: '', enabled: true, models: [] }],
  keys: [{ id: crypto.randomUUID(), name: 'Local client', value: 'pg_' + randomBytes(24).toString('hex'), enabled: true, limit: 0 }]
});
// Concurrency is unlimited by default (0 = no limit). Settings saved while the default was 4 still hold that 4, for the gateway and for each
// key: those are moved to no limit once. Any other number was chosen by hand and is kept, and so is a 4 set after this change.
export function noLimitDefaults(s: any) {
  if (!s || s.noLimitDefaults) return s;
  return { ...s, noLimitDefaults: true, ...(s.maxConcurrent === 4 ? { maxConcurrent: 0 } : {}), ...(Array.isArray(s.keys) ? { keys: s.keys.map((k: any) => k?.limit === 4 ? { ...k, limit: 0 } : k) } : {}) };
}
const vault=providerVault(stateDir,master,writeFileAtomic);
// The isolated SQL fixture has a scripted parent and no native binary.
function loadLibrary(){
  if(readOnly||!nativeEnabled)return;
  if(!databaseReady())throw Error('Native database handshake required');
  const library=process.env.POLYGATE_V2_VAULT;
  delete process.env.POLYGATE_V2_VAULT;
  if(!library){
    if(process.env.POLYGATE_HARNESS==='1'&&process.env.POLYGATE_V2_QUEUE==='synthetic')return;
    throw Error('Native settings library required');
  }
  return desktopLibrary(library);
}
const bindings=loadLibrary();
export const desktopHost=bindings?(process.env.POLYGATE_V2_DESKTOP_HOST??""):undefined;
delete process.env.POLYGATE_V2_DESKTOP_HOST;
const writer=bindings?vaultClient(stateDir,master,bindings.commit):vault;
export const adminPolicy=bindings?.adminPolicy;
export const dashboardGate=bindings?.gate;
export const authPolicy=bindings?.authPolicy;
export const diagnosticsPolicy=bindings?.diagnosticsPolicy;
export const checklistPolicy=bindings?.checklistPolicy;
export const checksPolicy=bindings?.checksPolicy;
export const browserPolicy=bindings?.browserPolicy;
export const logbookPolicy=bindings?.logbookPolicy;
export const exitPolicy=bindings?.exitPolicy;
export const dashboardSession=bindings?.session;
export const providerSchedule=bindings?.schedule;
export const agentPrune=bindings?.agentPrune;
export const agentCopy=bindings?.agentCopy;
export const agentRestore=bindings?.agentRestore;
export const agentDiff=bindings?.agentDiff;
export const agentUndo=bindings?.undo;
export const agentPermission=bindings?.agentPermission;
export const agentPolicy=bindings?.agentPolicy;
export const mcpStream=bindings?.mcpStream;
export const mcpDecoder=bindings?.mcpDecoder;
export const mcpBridge=bindings?.mcpBridge;
export const qwenGeneratorPolicy=bindings?.qwenGeneratorPolicy;
export const qwenPolicy=bindings?.qwenPolicy;
export const qwenQuota=bindings?.qwenQuota;
export const workbuddyBalance=bindings?.buddyBalance;
export const workbuddyPolicy=bindings?.buddyPolicy;
export const zaiPolicy=bindings?.zaiPolicy;
export const zaiClaimsPolicy=bindings?.zaiClaimsPolicy;
export const zaiGeneratorPolicy=bindings?.zaiGeneratorPolicy;
export const zaiImportPolicy=bindings?.zaiImportPolicy;
export const zaiMailPolicy=bindings?.zaiMailPolicy;
export const freebuffPolicy=bindings?.freebuffPolicy;
export const freebuffWire=bindings?.freebuffWire;
export const kiloPolicy=bindings?.kiloPolicy;
export const keysPolicy=bindings?.keysPolicy;
export const toolargsPolicy=bindings?.toolargsPolicy;
export const planPolicy=bindings?.planPolicy;
export const deepaiPolicy=bindings?.deepaiPolicy;
export const deepaiIdentity=bindings?.deepaiIdentity;
export const deepaiProxyPolicy=bindings?.deepaiProxyPolicy;
export const deepaiReply=bindings?.deepaiReply;
export const messagesFrame=bindings?.frame;
export const providerPayload=bindings?.payload;
export const providerCatalog=bindings?.catalog;
export const modelOrder=bindings?.order;
export const routeEligibility=bindings?.eligible;
export const edgePolicy=bindings?.edgePolicy;
export const explainPolicy=bindings?.explainPolicy;
export const backupPolicy=bindings?.backupPolicy;
export const kdfCrypto=bindings?.kdfCrypto;
export const pickNetworkRoute=bindings?.pickRoute;
export const opencodeBridgePolicy=bindings?.opencodeBridgePolicy;
export const opencodeIdentityPolicy=bindings?.opencodeIdentityPolicy;
export const opencodeServerPolicy=bindings?.opencodeServerPolicy;
export const inspectCompatibleError=bindings?.inspectError;
export const compatibleLimit=bindings?.chatLimit;
export const encodeCompatibleChat=bindings?.encodeChat;
export const locateCompatiblePage=bindings?.locatePage;
function load(): Settings {
  if (!existsSync(configPath)) return initialSettings();
  try {
    const loaded = { ...initialSettings(), ...noLimitDefaults(vault.load()) };
    loaded.routes = Array.isArray(loaded.routes) ? loaded.routes.filter((r: Route) => !r?.ephemeral) : initialSettings().routes;
    return retireWorkspace(withBuiltIns(loaded));
  } catch (e: any) {
    if(e instanceof ProviderReadError || process.env.POLYGATE_V2_QUEUE)throw e;
    // The vault key and the vault no longer belong together (one was replaced or deleted) or the file is damaged. Starting with a clear message and a
    // copy kept aside is better than failing on every launch with a raw crypto error.
    // Inspection (the command line, a health check) never moves the files it was asked to look at, and never runs on defaults it could
    // later save over the vault: it stops with the reason instead. Only the gateway itself sets the file aside and starts fresh.
    if (process.env.POLYGATE_READ_ONLY_STATE === '1') throw new Error(`Polygate could not open its saved settings (${e?.message || e}). Nothing was changed. Start Polygate itself to set the file aside, or put the original vault.key back.`);
    const kept = configPath + '.unreadable-' + Date.now();
    let moved = false, why = ''; try { renameSync(configPath, kept); moved = true; } catch (m: any) { why = m?.code || m?.message || String(m); }
    // Starting on defaults would save them over the path at once, and then the only copy of the old settings would be gone: stop instead.
    if (!moved) throw new Error(`Polygate could not open its saved settings (${e?.message || e}) and could not set the file aside (${why}), so it did not start and changed nothing. Close anything that holds ${configPath} open, or move it away yourself, then start Polygate again.`);
    console.error(`[settings] Polygate could not open its saved settings (${e?.message || e}). ${moved ? `The file was kept as ${kept}.` : `The file could not be set aside and was left at ${configPath}.`} Starting with default settings; if vault.key was replaced, put the original back and restore that file.`);
    return initialSettings();
  }
}
export const snapshotVault=writer.snapshot;
export let settings = load();
export function persist() { writeVault(settings); }
// Writes the given settings as the vault: complete, flushed to disk, then renamed over the old one, so a crash, a power cut or a full disk
// leaves either the old or the new vault, never a truncated one. Used for a candidate (a restore) before it replaces the running settings.
export function writeVault(value: Settings) {
  // Offline management may explicitly save after a read-only import of a fresh installation.
  if (writer===vault && !existsSync(masterPath)) { mkdirSync(stateDir, { recursive: true, mode: 0o700 }); writeFileSync(masterPath, master, { mode: 0o600, flag: 'wx' }); }
  writer.save(value);
}
export function providerData(kind:Integration){return dataPath(stateDir,kind);}
if(!readOnly){
  if(!databaseReady())prepareProviderData(stateDir);
  persist();
}
export function equal(a: string, b: string) { const x = Buffer.from(a); const y = Buffer.from(b); return x.length === y.length && timingSafeEqual(x, y); }
export const nativeStorage=!readOnly && databaseReady();
const local=nativeStorage ? undefined : openStandalone(stateDir,readOnly);
export function standaloneDatabase(){
  if(!local)throw Error('Desktop activity belongs to the Rust parent');
  return local;
}
let lastOutcomePrune = 0;
export function tallyRoute(routeId: string, outcome: 'ok' | 'refused' | 'used_up' | 'redirected' | 'failed') {
  if(nativeStorage)return nativeRoute(routeId,outcome);
  try {
    standaloneDatabase().query('INSERT INTO route_outcomes (day,route,outcome,n) VALUES (?,?,?,1) ON CONFLICT(day,route,outcome) DO UPDATE SET n=n+1').run(Math.floor(Date.now() / 86400000), routeId, outcome);
    if (Date.now() - lastOutcomePrune > 3600000) { lastOutcomePrune = Date.now(); standaloneDatabase().query('DELETE FROM route_outcomes WHERE day < ?').run(Math.floor(Date.now() / 86400000) - 90); }
  } catch { /* a counter is never worth failing a request */ }
}
export const { drainModels, models, saveModel, removeModel, removeModels, commitCatalog, reconcileModels, changeModels, learnOutput, resetCooldowns } = nativeStorage
  ? modelStore(undefined,nativeWrite,takeSnapshot()) : modelStore(standaloneDatabase());
export async function drainStorage(){
  await Promise.all([drainModels(),drainHistory()]);
}
export const clearRequests=nativeStorage ? nativeClear : ()=>standaloneDatabase().exec('DELETE FROM requests');
export const record=nativeStorage ? nativeRecord : activityStore(standaloneDatabase());
// One agent session's model requests, from the request log (kept a week): how many, how many failed, tokens, and the routes they took.
export function sessionUsage(session: string) {
  const t = standaloneDatabase().query('SELECT COUNT(*) n, COALESCE(SUM(CASE WHEN status>=400 THEN 1 ELSE 0 END),0) errors, COALESCE(SUM(input),0) input, COALESCE(SUM(output),0) output, MAX(time) last FROM requests WHERE session=?').get(session) as any;
  const routes = (standaloneDatabase().query('SELECT route, COUNT(*) n FROM requests WHERE session=? GROUP BY route ORDER BY n DESC, MAX(time) DESC').all(session) as any[]).map(r => ({ route: String(r.route || ''), requests: Number(r.n) }));
  return { requests: Number(t?.n || 0), errors: Number(t?.errors || 0), input: Number(t?.input || 0), output: Number(t?.output || 0), last: Number(t?.last || 0), routes };
}
export function logs(limit = 150) { return standaloneDatabase().query('SELECT id,time,model,provider,protocol,route,status,ms,input,output,error,keyId,accountId,(detail IS NOT NULL) AS hasDetail FROM requests ORDER BY time DESC LIMIT ?').all(limit) as LogRow[]; }
export function requestDetail(id: string) { const r = standaloneDatabase().query('SELECT id,time,model,provider,protocol,route,status,ms,input,output,error,keyId,accountId,detail FROM requests WHERE id=?').get(id) as any; if (!r) return undefined; const { detail, ...row } = r; return { ...row, detail: detail ? JSON.parse(detail) : null }; }
export function recentFailureDetails(limit = 20) { return (standaloneDatabase().query('SELECT id,time,model,protocol,route,status,ms,error,detail FROM requests WHERE fault=1 AND detail IS NOT NULL ORDER BY time DESC LIMIT ?').all(limit) as any[]).map(({ detail, ...row }) => ({ ...row, detail: JSON.parse(detail) })); }
export function recentBaselineDetails(limit = 5) { return (standaloneDatabase().query('SELECT id,time,model,protocol,route,status,ms,detail FROM requests WHERE status<400 AND detail IS NOT NULL ORDER BY time DESC LIMIT ?').all(limit) as any[]).map(({ detail, ...row }) => ({ ...row, detail: JSON.parse(detail) })); }
export function stats() { return standaloneDatabase().query('SELECT COUNT(*) total, SUM(CASE WHEN status < 400 THEN 1 ELSE 0 END) success, COALESCE(AVG(ms),0) latency, COALESCE(SUM(input),0) input, COALESCE(SUM(output),0) output FROM requests WHERE time > ?').get(Date.now() - 86400000) as any; }
export function usagePenalties() { if(nativeStorage)return nativePenalties(); const out = new Map<string, number>(); for (const x of standaloneDatabase().query('SELECT model,COUNT(*) n,SUM(fault) errors FROM requests WHERE time>? AND (fault=1 OR status<400) GROUP BY model').all(Date.now()-7*86400000) as {model: string, n: number, errors: number}[]) out.set(x.model, x.n < 5 ? 0 : x.errors/x.n >= .8 ? 8 : x.errors/x.n >= .5 ? 4 : 0); return out; }
// Surfshark's settings hold the account's WireGuard private key: they never go to the dashboard (its page reads /admin/surfshark/status).
export function publicSettings() { const { admin, zai, workbuddy: _workbuddy, qwenwork: _qwen, deepai: _deepai, freebuff: _freebuff, surfshark: _surfshark, ...rest } = settings; return { ...rest, deployTokens: settings.deployTokens ? Object.fromEntries(Object.entries(settings.deployTokens).filter(([, v]) => v).map(([k]) => [k, '••••••••'])) : undefined, notify: settings.notify ? { ...settings.notify, webhookUrl: settings.notify.webhookUrl ? '••••••••' : '' } : undefined, providers: settings.providers.map(p => ({ ...p, apiKey: p.apiKey ? '••••••••' : '' })), routes: settings.routes.filter(r => !r.ephemeral).map(r => ({ ...r, token: r.token ? '••••••••' : '', url: redactUrl(r.url) })), mcp: settings.mcp ? { ...settings.mcp, servers: settings.mcp.servers.map(maskMcp) } : undefined }; }
const maskValues = (o?: Record<string, string>) => o ? Object.fromEntries(Object.keys(o).map(k => [k, '••••••••'])) : undefined;
// Remote MCP addresses often carry their key in the query (?api_key=…): those values are secrets too.
const SECRET_PARAM = /key|token|secret|auth|pass|sig|credential/i;
export const secretParams = (raw?: string) => { try { return [...new URL(raw || '').searchParams].filter(([k, v]) => SECRET_PARAM.test(k) && v).map(([, v]) => v); } catch { return []; } };
export const maskUrl = (raw: string) => { try { const u = new URL(redactUrl(raw)); for (const [k, v] of [...u.searchParams]) if (SECRET_PARAM.test(k) && v) u.searchParams.set(k, '••••••••'); return u.toString(); } catch { return raw; } };
export const maskMcp = (s: McpServer): McpServer => ({ ...s, url: s.url ? maskUrl(s.url) : s.url, headers: maskValues(s.headers), env: maskValues(s.env) });
export function redactUrl(raw: string) { try { const u = new URL(raw); if (u.username || u.password) { u.username='redacted'; u.password='redacted'; } return u.toString(); } catch { return raw; } }
export function redactError(raw: string, max = 800) { let s = raw; for (const v of [...(settings.qwenwork?.accounts||[]).flatMap(a=>[a.token,a.refresh,a.session?.access]),...(settings.workbuddy?.accounts||[]).flatMap(a=>[a.token,a.refresh]),...(settings.freebuff?.accounts||[]).flatMap(a=>[a.token,a.fingerprintHash||'']),settings.freebuff?.workspace?.cookie||'',settings.freebuff?.deviceWorker?.bearerToken||'',...settings.providers.map(p=>p.apiKey),...settings.routes.flatMap(r=>[r.token||'',r.url]),...settings.keys.map(k=>k.value),...Object.values(settings.deployTokens||{}),...(settings.mcp?.servers||[]).flatMap(m=>[...Object.values(m.headers||{}),...Object.values(m.env||{}),...secretParams(m.url)]),...(settings.zai?.accounts||[]).flatMap(a=>[a.token,a.refreshToken||'',a.refreshCookie||'',a.chatToken||'',a.password||'']),...(settings.deepai?.accounts||[]).map(a=>a.apiKey),settings.zai?.mail?.cfApiToken||'',settings.zai?.mail?.cfGlobalKey||'',settings.zai?.mail?.inboxSecret||'',settings.qwenwork?.mail?.cfApiToken||'',settings.qwenwork?.mail?.cfGlobalKey||'',settings.qwenwork?.mail?.inboxSecret||'',settings.qwenwork?.tempmailLol?.apiKey||'',settings.zai?.generator?.aiJudge?.apiKey||'',settings.zai?.mail?.inboxSecret||'',...(settings.routes||[]).filter(r=>r.ephemeral).map(r=>r.url),settings.notify?.webhookUrl,settings.surfshark?.privateKey||'',settings.surfshark?.publicKey||'']) if(typeof v === 'string' && v.length>5) s=s.split(v).join('[redacted]'); return s.replace(/(Bearer\s+)[^\s"']+/gi,'$1[redacted]').slice(0,max); }
