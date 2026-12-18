import { Database } from 'bun:sqlite';
import { randomBytes, createCipheriv, createDecipheriv, createHmac, timingSafeEqual } from 'node:crypto';
import { mkdirSync, existsSync, readFileSync, writeFileSync, renameSync, openSync, writeSync, fsyncSync, closeSync, unlinkSync } from 'node:fs';
import path from 'node:path';
import os from 'node:os';
import type { Settings, Model, LogRow, Provider, Route, McpServer } from './types';

// Windows keeps state under %LOCALAPPDATA%; Linux follows XDG (a service sets POLYGATE_STATE explicitly).
export const stateDir = process.env.POLYGATE_STATE || (process.platform === 'win32' ? path.join(process.env.LOCALAPPDATA || os.homedir(), 'Polygate', 'state') : path.join(process.env.XDG_STATE_HOME || path.join(os.homedir(), '.local', 'state'), 'polygate'));
// The folder holds the vault key, the encrypted settings and the activity database: owner-only where the platform supports it.
const readOnly = process.env.POLYGATE_READ_ONLY_STATE === '1';
if (!readOnly) mkdirSync(stateDir, { recursive: true, mode: 0o700 });
const masterPath = path.join(stateDir, 'vault.key');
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
function load(): Settings {
  if (!existsSync(configPath)) return initialSettings();
  try {
    const raw = readFileSync(configPath); const iv = raw.subarray(0, 12); const tag = raw.subarray(12, 28);
    const d = createDecipheriv('aes-256-gcm', master, iv); d.setAuthTag(tag);
    const loaded = { ...initialSettings(), ...noLimitDefaults(JSON.parse(Buffer.concat([d.update(raw.subarray(28)), d.final()]).toString())) };
    loaded.routes = Array.isArray(loaded.routes) ? loaded.routes.filter((r: Route) => !r?.ephemeral) : initialSettings().routes;
    return withBuiltIns(loaded);
  } catch (e: any) {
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
export let settings = load();
export function persist() { writeVault(settings); }
// Writes the given settings as the vault: complete, flushed to disk, then renamed over the old one, so a crash, a power cut or a full disk
// leaves either the old or the new vault, never a truncated one. Used for a candidate (a restore) before it replaces the running settings.
export function writeVault(value: Settings) {
  // Offline management may explicitly save after a read-only import of a fresh installation.
  if (!existsSync(masterPath)) { mkdirSync(stateDir, { recursive: true, mode: 0o700 }); writeFileSync(masterPath, master, { mode: 0o600, flag: 'wx' }); }
  const iv = randomBytes(12); const c = createCipheriv('aes-256-gcm', master, iv);
  const body = Buffer.concat([c.update(JSON.stringify(value)), c.final()]);
  writeFileAtomic(configPath, Buffer.concat([iv, c.getAuthTag(), body]), 0o600);
}
if(process.env.POLYGATE_READ_ONLY_STATE!=='1')persist();
export function equal(a: string, b: string) { const x = Buffer.from(a); const y = Buffer.from(b); return x.length === y.length && timingSafeEqual(x, y); }
// Inspect a consistent SQLite snapshot in memory; migrations must not modify a live gateway's database.
const databasePath = path.join(stateDir, 'activity.sqlite');
export const db = readOnly ? (() => {
  if (!existsSync(databasePath)) return new Database(':memory:');
  const source = new Database(databasePath, { readonly: true });
  try {
    const snapshot = source.serialize();
    // serialize includes committed WAL pages, but its header still asks SQLite to open a WAL file.
    // An in-memory snapshot has no sidecar: mark its read/write format as rollback-journal.
    snapshot[18] = 1; snapshot[19] = 1;
    return Database.deserialize(snapshot);
  } finally { source.close(); }
})() : new Database(databasePath, { create: true });
db.exec('PRAGMA journal_mode=WAL; CREATE TABLE IF NOT EXISTS models (id TEXT PRIMARY KEY, data TEXT NOT NULL); CREATE TABLE IF NOT EXISTS requests (id TEXT PRIMARY KEY,time INTEGER,model TEXT,provider TEXT,protocol TEXT,route TEXT,status INTEGER,ms INTEGER,input INTEGER,output INTEGER,error TEXT,keyId TEXT); CREATE INDEX IF NOT EXISTS requests_time ON requests(time);');
// fault=1 marks rows where an upstream model returned the failing verdict; queue rejections, cancellations and local errors are not model faults.
if(!(db.query('PRAGMA table_info(requests)').all() as {name:string}[]).some(c=>c.name==='fault'))db.exec('ALTER TABLE requests ADD COLUMN fault INTEGER NOT NULL DEFAULT 0; UPDATE requests SET fault=1 WHERE status>=500 OR status=429;');
// detail is the request-shape record (sizes, counts, header names, upstream answer; no content) described in diagnostics.ts.
if(!(db.query('PRAGMA table_info(requests)').all() as {name:string}[]).some(c=>c.name==='detail'))db.exec('ALTER TABLE requests ADD COLUMN detail TEXT;');
// cached is the cached share of the gross input count (prompt_tokens_details.cached_tokens), kept
// beside input so the log can show gross vs cached without rewriting the reported totals.
if(!(db.query('PRAGMA table_info(requests)').all() as {name:string}[]).some(c=>c.name==='cached'))db.exec('ALTER TABLE requests ADD COLUMN cached INTEGER NOT NULL DEFAULT 0;');
// session is the agent session a request belongs to (agent key only), for the Agent page's per-session usage.
if(!(db.query('PRAGMA table_info(requests)').all() as {name:string}[]).some(c=>c.name==='session'))db.exec('ALTER TABLE requests ADD COLUMN session TEXT;');
if(!(db.query('PRAGMA table_info(requests)').all() as {name:string}[]).some(c=>c.name==='accountId'))db.exec('ALTER TABLE requests ADD COLUMN accountId TEXT;');
db.exec('CREATE INDEX IF NOT EXISTS requests_session ON requests(session) WHERE session IS NOT NULL; CREATE INDEX IF NOT EXISTS requests_account ON requests(accountId) WHERE accountId IS NOT NULL;');
// The request log keeps a week. This table keeps one row per day, model and route for 400 days, so usage over months stays on the Usage page.
// Days are UTC days. A new table is filled from the requests that are still in the log.
db.exec('CREATE TABLE IF NOT EXISTS usage_daily (day INTEGER NOT NULL, model TEXT NOT NULL, route TEXT NOT NULL, requests INTEGER NOT NULL DEFAULT 0, errors INTEGER NOT NULL DEFAULT 0, input INTEGER NOT NULL DEFAULT 0, output INTEGER NOT NULL DEFAULT 0, ms INTEGER NOT NULL DEFAULT 0, cached INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (day, model, route));');
if (!(db.query('SELECT 1 FROM usage_daily LIMIT 1').get())) db.exec("INSERT INTO usage_daily (day,model,route,requests,errors,input,output,ms,cached) SELECT time/86400000, COALESCE(model,''), COALESCE(route,''), COUNT(*), SUM(CASE WHEN status>=400 THEN 1 ELSE 0 END), COALESCE(SUM(input),0), COALESCE(SUM(output),0), COALESCE(SUM(ms),0), COALESCE(SUM(cached),0) FROM requests GROUP BY time/86400000, COALESCE(model,''), COALESCE(route,'')");
// The same daily summary per client key (Usage, grouped by key), so each client's share, the agent's own key included, stays visible past
// the week the request log keeps. A new table is filled from the requests that are still in the log.
db.exec('CREATE TABLE IF NOT EXISTS usage_keys_daily (day INTEGER NOT NULL, key TEXT NOT NULL, requests INTEGER NOT NULL DEFAULT 0, errors INTEGER NOT NULL DEFAULT 0, input INTEGER NOT NULL DEFAULT 0, output INTEGER NOT NULL DEFAULT 0, ms INTEGER NOT NULL DEFAULT 0, cached INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (day, key));');
if (!(db.query('SELECT 1 FROM usage_keys_daily LIMIT 1').get())) db.exec("INSERT INTO usage_keys_daily (day,key,requests,errors,input,output,ms,cached) SELECT time/86400000, COALESCE(keyId,''), COUNT(*), SUM(CASE WHEN status>=400 THEN 1 ELSE 0 END), COALESCE(SUM(input),0), COALESCE(SUM(output),0), COALESCE(SUM(ms),0), COALESCE(SUM(cached),0) FROM requests GROUP BY time/86400000, COALESCE(keyId,'')");
db.exec('CREATE TABLE IF NOT EXISTS usage_accounts_daily (day INTEGER NOT NULL, account TEXT NOT NULL, requests INTEGER NOT NULL DEFAULT 0, errors INTEGER NOT NULL DEFAULT 0, input INTEGER NOT NULL DEFAULT 0, output INTEGER NOT NULL DEFAULT 0, ms INTEGER NOT NULL DEFAULT 0, cached INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (day, account));');
if (!(db.query('SELECT 1 FROM usage_accounts_daily LIMIT 1').get())) db.exec("INSERT INTO usage_accounts_daily (day,account,requests,errors,input,output,ms,cached) SELECT time/86400000, COALESCE(accountId,''), COUNT(*), SUM(CASE WHEN status>=400 THEN 1 ELSE 0 END), COALESCE(SUM(input),0), COALESCE(SUM(output),0), COALESCE(SUM(ms),0), COALESCE(SUM(cached),0) FROM requests WHERE accountId IS NOT NULL AND accountId<>'' GROUP BY time/86400000, COALESCE(accountId,'')");
// Daily/hourly rollup tables created before the cached column existed gain it here (default 0),
// so old rows keep their gross totals and new rows accumulate the cached share beside them.
for (const tbl of ['usage_daily','usage_keys_daily','usage_accounts_daily']) if(!(db.query(`PRAGMA table_info(${tbl})`).all() as {name:string}[]).some(c=>c.name==='cached'))db.exec(`ALTER TABLE ${tbl} ADD COLUMN cached INTEGER NOT NULL DEFAULT 0;`);
export function migrateHourly(database: Database, now = Date.now()) {
  if ((database.query('PRAGMA user_version').get() as { user_version: number }).user_version >= 1) return;
  database.transaction(() => {
    database.exec('CREATE TABLE IF NOT EXISTS usage_hourly (hour INTEGER PRIMARY KEY, requests INTEGER NOT NULL DEFAULT 0, errors INTEGER NOT NULL DEFAULT 0, input INTEGER NOT NULL DEFAULT 0, output INTEGER NOT NULL DEFAULT 0, ms INTEGER NOT NULL DEFAULT 0, cached INTEGER NOT NULL DEFAULT 0)');
    if(!(database.query('PRAGMA table_info(usage_hourly)').all() as {name:string}[]).some(c=>c.name==='cached'))database.exec('ALTER TABLE usage_hourly ADD COLUMN cached INTEGER NOT NULL DEFAULT 0;');
    // Backfill cached as well, but only when the source log actually has the column (it did not
    // before this fork); without it the cached share stays at the default.
    const hasCached = (database.query('PRAGMA table_info(requests)').all() as {name:string}[]).some(c=>c.name==='cached');
    const cachedExpr = hasCached ? 'COALESCE(SUM(cached),0)' : '0';
    // Pre-rollup installs have only detail; early rollup installs may already count requests lost to pruning.
    // Never add the two overlapping histories or shrink a counter to match a truncated log.
    database.query(`INSERT INTO usage_hourly (hour,requests,errors,input,output,ms,cached)
      SELECT time/3600000, COUNT(*), SUM(CASE WHEN status>=400 THEN 1 ELSE 0 END), COALESCE(SUM(input),0), COALESCE(SUM(output),0), COALESCE(SUM(ms),0), ${cachedExpr}
      FROM requests WHERE time>=? GROUP BY time/3600000
      ON CONFLICT(hour) DO UPDATE SET requests=excluded.requests, errors=excluded.errors, input=excluded.input, output=excluded.output, ms=excluded.ms, cached=excluded.cached
      WHERE excluded.requests > usage_hourly.requests`).run((Math.floor(now / 3600000) - 72) * 3600000);
    database.exec('PRAGMA user_version=1');
  }).immediate();
}
migrateHourly(db);
// How each route did, per day: what the relay results table on the Relays page reads. outcome is ok, refused, used_up, redirected or failed. Kept 90 days.
db.exec('CREATE TABLE IF NOT EXISTS route_outcomes (day INTEGER NOT NULL, route TEXT NOT NULL, outcome TEXT NOT NULL, n INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (day, route, outcome));');
let lastOutcomePrune = 0;
export function tallyRoute(routeId: string, outcome: 'ok' | 'refused' | 'used_up' | 'redirected' | 'failed') {
  try {
    db.query('INSERT INTO route_outcomes (day,route,outcome,n) VALUES (?,?,?,1) ON CONFLICT(day,route,outcome) DO UPDATE SET n=n+1').run(Math.floor(Date.now() / 86400000), routeId, outcome);
    if (Date.now() - lastOutcomePrune > 3600000) { lastOutcomePrune = Date.now(); db.query('DELETE FROM route_outcomes WHERE day < ?').run(Math.floor(Date.now() / 86400000) - 90); }
  } catch { /* a counter is never worth failing a request */ }
}
export const models = new Map<string, Model>();
for (const row of db.query('SELECT data FROM models').all() as {data: string}[]) { try { const m = JSON.parse(row.data); models.set(m.id, m); } catch { /* a damaged row is skipped; the next catalog refresh adds the model again */ } }
const modelGenerations = new Map<string, number>();
const modelInstanceGenerations = new WeakMap<Model, number>();
for (const m of models.values()) modelInstanceGenerations.set(m, 0);
export function saveModel(m: Model) { const generation = modelGenerations.get(m.id) || 0; const previous = modelInstanceGenerations.get(m); if (previous !== undefined && previous !== generation) return; modelInstanceGenerations.set(m, generation); models.set(m.id, m); db.query('INSERT OR REPLACE INTO models VALUES (?,?)').run(m.id, JSON.stringify(m)); }
export function removeModel(id: string) { db.query('DELETE FROM models WHERE id=?').run(id); modelGenerations.set(id, (modelGenerations.get(id) || 0) + 1); models.delete(id); }
export function removeModels(providerId: string) { for (const [id, m] of models) if (m.providerId === providerId) removeModel(id); }
let lastPrune = 0;
export function record(row: LogRow) {
  db.query('INSERT INTO requests (id,time,model,provider,protocol,route,status,ms,input,output,cached,error,keyId,fault,detail,session,accountId) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)').run(row.id,row.time,row.model,row.provider,row.protocol,row.route,row.status,row.ms,row.input,row.output,row.cached??0,row.error.slice(0,800),row.keyId,row.fault?1:0,row.detail??null,row.session||null,row.accountId||null);
  const day = Math.floor(row.time / 86400000);
  const daily = db.query('INSERT INTO usage_daily (day,model,route,requests,errors,input,output,ms,cached) VALUES (?,?,?,?,?,?,?,?,?) ON CONFLICT(day,model,route) DO UPDATE SET requests=requests+excluded.requests, errors=errors+excluded.errors, input=input+excluded.input, output=output+excluded.output, ms=ms+excluded.ms, cached=cached+excluded.cached');
  // The request counts once, on the model and route that gave the final answer; its tokens go to the attempts that used them.
  const spent = row.spent?.length ? row.spent : [{ model: row.model, route: row.route, input: row.input || 0, output: row.output || 0 }];
  daily.run(day, row.model, row.route || '', 1, row.status >= 400 ? 1 : 0, 0, 0, row.ms || 0, 0);
  for (const part of spent) if (part.input || part.output) daily.run(day, part.model, part.route || '', 0, 0, part.input || 0, part.output || 0, 0, part.cached || 0);
  // Hourly totals for "last 24 hours": kept apart from the detailed log, whose row limit would otherwise undercount a busy gateway.
  db.query('INSERT INTO usage_hourly (hour,requests,errors,input,output,ms,cached) VALUES (?,1,?,?,?,?,?) ON CONFLICT(hour) DO UPDATE SET requests=requests+1, errors=errors+excluded.errors, input=input+excluded.input, output=output+excluded.output, ms=ms+excluded.ms, cached=cached+excluded.cached').run(Math.floor(row.time / 3600000), row.status >= 400 ? 1 : 0, row.input || 0, row.output || 0, row.ms || 0, row.cached || 0);
  db.query('INSERT INTO usage_keys_daily (day,key,requests,errors,input,output,ms,cached) VALUES (?,?,1,?,?,?,?,?) ON CONFLICT(day,key) DO UPDATE SET requests=requests+1, errors=errors+excluded.errors, input=input+excluded.input, output=output+excluded.output, ms=ms+excluded.ms, cached=cached+excluded.cached').run(Math.floor(row.time / 86400000), row.keyId || '', row.status >= 400 ? 1 : 0, row.input || 0, row.output || 0, row.ms || 0, row.cached || 0);
  if (row.accountId) db.query('INSERT INTO usage_accounts_daily (day,account,requests,errors,input,output,ms,cached) VALUES (?,?,1,?,?,?,?,?) ON CONFLICT(day,account) DO UPDATE SET requests=requests+1, errors=errors+excluded.errors, input=input+excluded.input, output=output+excluded.output, ms=ms+excluded.ms, cached=cached+excluded.cached').run(day, row.accountId, row.status >= 400 ? 1 : 0, row.input || 0, row.output || 0, row.ms || 0, row.cached || 0);
  if (Date.now() - lastPrune > 60000) { lastPrune = Date.now(); db.query('DELETE FROM usage_daily WHERE day < ?').run(Math.floor(Date.now() / 86400000) - 400); db.query('DELETE FROM usage_keys_daily WHERE day < ?').run(Math.floor(Date.now() / 86400000) - 400); db.query('DELETE FROM usage_accounts_daily WHERE day < ?').run(Math.floor(Date.now() / 86400000) - 400); db.query('DELETE FROM usage_hourly WHERE hour < ?').run(Math.floor(Date.now() / 3600000) - 72); db.query('DELETE FROM requests WHERE time < ?').run(Date.now() - 7 * 86400000);
    // A busy gateway can log far more than a week's worth in a day: the newest 100000 rows are the most that are kept.
    db.query('DELETE FROM requests WHERE time <= (SELECT time FROM requests ORDER BY time DESC LIMIT 1 OFFSET 100000)').run();
    // Failures keep their shape record for the whole retention window; successes only the latest 50, as a baseline to compare with.
    db.exec('UPDATE requests SET detail=NULL WHERE detail IS NOT NULL AND status<400 AND id NOT IN (SELECT id FROM requests WHERE detail IS NOT NULL AND status<400 ORDER BY time DESC LIMIT 50)'); }
}
// One agent session's model requests, from the request log (kept a week): how many, how many failed, tokens, and the routes they took.
export function sessionUsage(session: string) {
  const t = db.query('SELECT COUNT(*) n, COALESCE(SUM(CASE WHEN status>=400 THEN 1 ELSE 0 END),0) errors, COALESCE(SUM(input),0) input, COALESCE(SUM(output),0) output, MAX(time) last FROM requests WHERE session=?').get(session) as any;
  const routes = (db.query('SELECT route, COUNT(*) n FROM requests WHERE session=? GROUP BY route ORDER BY n DESC, MAX(time) DESC').all(session) as any[]).map(r => ({ route: String(r.route || ''), requests: Number(r.n) }));
  return { requests: Number(t?.n || 0), errors: Number(t?.errors || 0), input: Number(t?.input || 0), output: Number(t?.output || 0), last: Number(t?.last || 0), routes };
}
export function logs(limit = 150) { return db.query('SELECT id,time,model,provider,protocol,route,status,ms,input,output,error,keyId,accountId,(detail IS NOT NULL) AS hasDetail FROM requests ORDER BY time DESC LIMIT ?').all(limit) as LogRow[]; }
export function requestDetail(id: string) { const r = db.query('SELECT id,time,model,provider,protocol,route,status,ms,input,output,error,keyId,accountId,detail FROM requests WHERE id=?').get(id) as any; if (!r) return undefined; const { detail, ...row } = r; return { ...row, detail: detail ? JSON.parse(detail) : null }; }
export function recentFailureDetails(limit = 20) { return (db.query('SELECT id,time,model,protocol,route,status,ms,error,detail FROM requests WHERE fault=1 AND detail IS NOT NULL ORDER BY time DESC LIMIT ?').all(limit) as any[]).map(({ detail, ...row }) => ({ ...row, detail: JSON.parse(detail) })); }
export function recentBaselineDetails(limit = 5) { return (db.query('SELECT id,time,model,protocol,route,status,ms,detail FROM requests WHERE status<400 AND detail IS NOT NULL ORDER BY time DESC LIMIT ?').all(limit) as any[]).map(({ detail, ...row }) => ({ ...row, detail: JSON.parse(detail) })); }
export function stats() { return db.query('SELECT COUNT(*) total, SUM(CASE WHEN status < 400 THEN 1 ELSE 0 END) success, COALESCE(AVG(ms),0) latency, COALESCE(SUM(input),0) input, COALESCE(SUM(output),0) output FROM requests WHERE time > ?').get(Date.now() - 86400000) as any; }
export function usagePenalties() { const out = new Map<string, number>(); for (const x of db.query('SELECT model,COUNT(*) n,SUM(fault) errors FROM requests WHERE time>? AND (fault=1 OR status<400) GROUP BY model').all(Date.now()-7*86400000) as {model: string, n: number, errors: number}[]) out.set(x.model, x.n < 5 ? 0 : x.errors/x.n >= .8 ? 8 : x.errors/x.n >= .5 ? 4 : 0); return out; }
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
