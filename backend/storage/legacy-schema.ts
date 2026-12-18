import type { Database } from 'bun:sqlite';

// Standalone compatibility reference and read-only in-memory snapshots.
export function initializeLegacy(db: Database) {
  db.exec('PRAGMA journal_mode=WAL; CREATE TABLE IF NOT EXISTS models (id TEXT PRIMARY KEY, data TEXT NOT NULL); CREATE TABLE IF NOT EXISTS requests (id TEXT PRIMARY KEY,time INTEGER,model TEXT,provider TEXT,protocol TEXT,route TEXT,status INTEGER,ms INTEGER,input INTEGER,output INTEGER,error TEXT,keyId TEXT); CREATE INDEX IF NOT EXISTS requests_time ON requests(time);');
  // fault=1 marks rows where an upstream model returned the failing verdict; queue rejections, cancellations and local errors are not model faults.
  if(!(db.query('PRAGMA table_info(requests)').all() as {name:string}[]).some(c=>c.name==='fault'))db.exec('ALTER TABLE requests ADD COLUMN fault INTEGER NOT NULL DEFAULT 0; UPDATE requests SET fault=1 WHERE status>=500 OR status=429;');
  // detail is the request-shape record (sizes, counts, header names, upstream answer; no content) described in diagnostics.ts.
  if(!(db.query('PRAGMA table_info(requests)').all() as {name:string}[]).some(c=>c.name==='detail'))db.exec('ALTER TABLE requests ADD COLUMN detail TEXT;');
  // session is the agent session a request belongs to (agent key only), for the Agent page's per-session usage.
  if(!(db.query('PRAGMA table_info(requests)').all() as {name:string}[]).some(c=>c.name==='session'))db.exec('ALTER TABLE requests ADD COLUMN session TEXT;');
  if(!(db.query('PRAGMA table_info(requests)').all() as {name:string}[]).some(c=>c.name==='accountId'))db.exec('ALTER TABLE requests ADD COLUMN accountId TEXT;');
  db.exec('CREATE INDEX IF NOT EXISTS requests_session ON requests(session) WHERE session IS NOT NULL; CREATE INDEX IF NOT EXISTS requests_account ON requests(accountId) WHERE accountId IS NOT NULL;');
  // The request log keeps a week. This table keeps one row per day, model and route for 400 days, so usage over months stays on the Usage page.
  // Days are UTC days. A new table is filled from the requests that are still in the log.
  db.exec('CREATE TABLE IF NOT EXISTS usage_daily (day INTEGER NOT NULL, model TEXT NOT NULL, route TEXT NOT NULL, requests INTEGER NOT NULL DEFAULT 0, errors INTEGER NOT NULL DEFAULT 0, input INTEGER NOT NULL DEFAULT 0, output INTEGER NOT NULL DEFAULT 0, ms INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (day, model, route));');
  if (!(db.query('SELECT 1 FROM usage_daily LIMIT 1').get())) db.exec("INSERT INTO usage_daily (day,model,route,requests,errors,input,output,ms) SELECT time/86400000, COALESCE(model,''), COALESCE(route,''), COUNT(*), SUM(CASE WHEN status>=400 THEN 1 ELSE 0 END), COALESCE(SUM(input),0), COALESCE(SUM(output),0), COALESCE(SUM(ms),0) FROM requests GROUP BY time/86400000, COALESCE(model,''), COALESCE(route,'')");
  // The same daily summary per client key (Usage, grouped by key), so each client's share, the agent's own key included, stays visible past
  // the week the request log keeps. A new table is filled from the requests that are still in the log.
  db.exec('CREATE TABLE IF NOT EXISTS usage_keys_daily (day INTEGER NOT NULL, key TEXT NOT NULL, requests INTEGER NOT NULL DEFAULT 0, errors INTEGER NOT NULL DEFAULT 0, input INTEGER NOT NULL DEFAULT 0, output INTEGER NOT NULL DEFAULT 0, ms INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (day, key));');
  if (!(db.query('SELECT 1 FROM usage_keys_daily LIMIT 1').get())) db.exec("INSERT INTO usage_keys_daily (day,key,requests,errors,input,output,ms) SELECT time/86400000, COALESCE(keyId,''), COUNT(*), SUM(CASE WHEN status>=400 THEN 1 ELSE 0 END), COALESCE(SUM(input),0), COALESCE(SUM(output),0), COALESCE(SUM(ms),0) FROM requests GROUP BY time/86400000, COALESCE(keyId,'')");
  db.exec('CREATE TABLE IF NOT EXISTS usage_accounts_daily (day INTEGER NOT NULL, account TEXT NOT NULL, requests INTEGER NOT NULL DEFAULT 0, errors INTEGER NOT NULL DEFAULT 0, input INTEGER NOT NULL DEFAULT 0, output INTEGER NOT NULL DEFAULT 0, ms INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (day, account));');
  if (!(db.query('SELECT 1 FROM usage_accounts_daily LIMIT 1').get())) db.exec("INSERT INTO usage_accounts_daily (day,account,requests,errors,input,output,ms) SELECT time/86400000, COALESCE(accountId,''), COUNT(*), SUM(CASE WHEN status>=400 THEN 1 ELSE 0 END), COALESCE(SUM(input),0), COALESCE(SUM(output),0), COALESCE(SUM(ms),0) FROM requests WHERE accountId IS NOT NULL AND accountId<>'' GROUP BY time/86400000, COALESCE(accountId,'')");
  migrateHourly(db);
  // How each route did, per day: what the relay results table on the Relays page reads. outcome is ok, refused, used_up, redirected or failed. Kept 90 days.
  db.exec('CREATE TABLE IF NOT EXISTS route_outcomes (day INTEGER NOT NULL, route TEXT NOT NULL, outcome TEXT NOT NULL, n INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (day, route, outcome));');
}

export function migrateHourly(database: Database, now = Date.now()) {
  if ((database.query('PRAGMA user_version').get() as { user_version: number }).user_version >= 1) return;
  database.transaction(() => {
    database.exec('CREATE TABLE IF NOT EXISTS usage_hourly (hour INTEGER PRIMARY KEY, requests INTEGER NOT NULL DEFAULT 0, errors INTEGER NOT NULL DEFAULT 0, input INTEGER NOT NULL DEFAULT 0, output INTEGER NOT NULL DEFAULT 0, ms INTEGER NOT NULL DEFAULT 0)');
    // Pre-rollup installs have only detail; early rollup installs may already count requests lost to pruning.
    // Never add the two overlapping histories or shrink a counter to match a truncated log.
    database.query(`INSERT INTO usage_hourly (hour,requests,errors,input,output,ms)
      SELECT time/3600000, COUNT(*), SUM(CASE WHEN status>=400 THEN 1 ELSE 0 END), COALESCE(SUM(input),0), COALESCE(SUM(output),0), COALESCE(SUM(ms),0)
      FROM requests WHERE time>=? GROUP BY time/3600000
      ON CONFLICT(hour) DO UPDATE SET requests=excluded.requests, errors=excluded.errors, input=excluded.input, output=excluded.output, ms=excluded.ms
      WHERE excluded.requests > usage_hourly.requests`).run((Math.floor(now / 3600000) - 72) * 3600000);
    database.exec('PRAGMA user_version=1');
  }).immediate();
}
