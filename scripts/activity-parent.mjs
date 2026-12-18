import {readFileSync} from 'node:fs';
import {join} from 'node:path';

// Exercise the exact SQL embedded in the Rust implementation with Bun SQLite.
export function insertHistory(root,db,r){
  const run=(table,...params)=>{
    const sql=readFileSync(join(root,'native/src/storage/activity',table+'.sql'),'utf8');
    db.query(sql).run(...params);
  };
  db.transaction(()=>{
    run('requests',r.id,r.time,r.model,r.provider,r.protocol,r.route,r.status,r.ms,
      r.input,r.output,r.error,r.keyId,Number(!!r.fault),r.detail??null,r.session||null,r.accountId||null);
    const day=Math.floor(r.time/86400000);
    const metrics=[Number(r.status>=400),r.input,r.output,r.ms];
    run('usage_daily',day,r.model,r.route,1,metrics[0],r.spent?.length?0:r.input,r.spent?.length?0:r.output,r.ms);
    for(const a of r.spent||[])if(a.input||a.output)
      run('usage_daily',day,a.model,a.route,0,0,a.input,a.output,0);
    run('usage_hourly',Math.floor(r.time/3600000),...metrics);
    run('usage_keys_daily',day,r.keyId,...metrics);
    if(r.accountId)run('usage_accounts_daily',day,r.accountId,...metrics);
  }).immediate();
}
