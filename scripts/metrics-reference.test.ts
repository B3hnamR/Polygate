// Invoked in a separate Bun process by the Rust parity test. No real state or network.
import { mock, test } from 'bun:test';
import { Database } from 'bun:sqlite';

test.if(!!process.env.PG_PARITY_DIR)('export synthetic compatibility metrics', async () => {
  const target = process.env.PG_PARITY_DIR;
  if (!target) throw Error('Run via cargo test worker_parity -- --ignored');
  const db = new Database(target + '/sample.sqlite', {create: true});
  const settings = {keys: [{id: 'client', name: 'Local'}], deepai: {accounts: [{id: 'one', name: 'Example'}]}};
  mock.module('../backend/state', () => ({standaloneDatabase:()=>db, settings, models: new Map()}));
  mock.module('../backend/gateway', () => ({queue: {active: 2, waiting: [1]}, readiness: () => ({ready:true,routes:3})}));
  const m = await import('../backend/metrics');
  const now = Date.UTC(2026, 9, 1);
  Date.now = () => now;
  const hour = 3600000;
  db.exec(`
    CREATE TABLE requests(time INTEGER,model TEXT,provider TEXT,route TEXT,status INTEGER,ms INTEGER,input INTEGER,output INTEGER,error TEXT,keyId TEXT,accountId TEXT,fault INTEGER);
    CREATE TABLE usage_hourly(hour INTEGER, requests INTEGER,errors INTEGER,input INTEGER,output INTEGER,ms INTEGER);
  `);
  const add = db.prepare('INSERT INTO requests VALUES(?,?,?,?,?,?,?,?,?,?,?,?)');
  for (const [i, age] of [48*hour,24*hour,24*hour-1,6*hour,hour,60000,59999,5000,100,1,0,-1].entries()) {
    const status = [200,499,503,200,429][i%5];
    add.run(now-age, 'm'+i%3, i%2?'zai':'deepai', i%2?'direct':'', status, i*90, i, 3*i,
      status===503 ? JSON.stringify({error:{message:'Retry in '+i}}) : '', i%2?'client':'removed',i%2?'one':'gone',+(status===503));
  }
  const sums = 'count(*),sum(status>=400),sum(input),sum(output),sum(ms)';
  db.run('INSERT INTO usage_hourly SELECT time/3600000,'+sums+' FROM requests GROUP BY 1');
  for (const [table, columns] of [['usage_daily','model,route'],['usage_keys_daily','keyId AS key'],['usage_accounts_daily','accountId AS account']]) {
    db.run(`CREATE TABLE ${table} AS SELECT time/86400000 AS day,${columns},count(*) AS requests,
      sum(status>=400) AS errors,sum(input) AS input,sum(output) AS output,sum(ms) AS ms FROM requests GROUP BY 1,2${table==='usage_daily'?',3':''}`);
  }
  const labels = m.usageLabels();
  const reports = [1,6,24].map(h => ({...m.metrics(now,h as 1|6|24),uptimeSeconds:labels.uptimeSeconds,
    performance:m.performanceHistory(now), providerHistory:m.providerHistory(now)}));
  const usage = [7,30,90,365].map(m.usage);
  const state = m.scrapeState();
  const exposition = m.prometheus().replace(/polygate_uptime_seconds \d+\n$/, 'polygate_uptime_seconds '+state.uptime+'\n');
  db.close();
  await Bun.write(target+'/expected.json', JSON.stringify({labels,reports,usage,state,exposition}));
});
