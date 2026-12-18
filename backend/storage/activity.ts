import type {Database} from 'bun:sqlite';
import type {LogRow} from '../types';

// Standalone compatibility reference. Only advance retention after commit.
export function activityStore(db:Database){
  let lastPrune = 0;
  const insert=db.transaction((row:LogRow, now:number)=>{
    db.query('INSERT INTO requests (id,time,model,provider,protocol,route,status,ms,input,output,error,keyId,fault,detail,session,accountId) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)').run(row.id,row.time,row.model,row.provider,row.protocol,row.route,row.status,row.ms,row.input,row.output,row.error.slice(0,800),row.keyId,row.fault?1:0,row.detail??null,row.session||null,row.accountId||null);
    const day = Math.floor(row.time / 86400000);
    const daily = db.query('INSERT INTO usage_daily (day,model,route,requests,errors,input,output,ms) VALUES (?,?,?,?,?,?,?,?) ON CONFLICT(day,model,route) DO UPDATE SET requests=requests+excluded.requests, errors=errors+excluded.errors, input=input+excluded.input, output=output+excluded.output, ms=ms+excluded.ms');
    // The request counts once, on the model and route that gave the final answer; its tokens go to the attempts that used them.
    const spent = row.spent?.length ? row.spent : [{ model: row.model, route: row.route, input: row.input || 0, output: row.output || 0 }];
    daily.run(day, row.model, row.route || '', 1, row.status >= 400 ? 1 : 0, 0, 0, row.ms || 0);
    for (const part of spent) if (part.input || part.output) daily.run(day, part.model, part.route || '', 0, 0, part.input || 0, part.output || 0, 0);
    // Hourly totals for "last 24 hours": kept apart from the detailed log, whose row limit would otherwise undercount a busy gateway.
    db.query('INSERT INTO usage_hourly (hour,requests,errors,input,output,ms) VALUES (?,1,?,?,?,?) ON CONFLICT(hour) DO UPDATE SET requests=requests+1, errors=errors+excluded.errors, input=input+excluded.input, output=output+excluded.output, ms=ms+excluded.ms').run(Math.floor(row.time / 3600000), row.status >= 400 ? 1 : 0, row.input || 0, row.output || 0, row.ms || 0);
    db.query('INSERT INTO usage_keys_daily (day,key,requests,errors,input,output,ms) VALUES (?,?,1,?,?,?,?) ON CONFLICT(day,key) DO UPDATE SET requests=requests+1, errors=errors+excluded.errors, input=input+excluded.input, output=output+excluded.output, ms=ms+excluded.ms').run(Math.floor(row.time / 86400000), row.keyId || '', row.status >= 400 ? 1 : 0, row.input || 0, row.output || 0, row.ms || 0);
    if (row.accountId) db.query('INSERT INTO usage_accounts_daily (day,account,requests,errors,input,output,ms) VALUES (?,?,1,?,?,?,?) ON CONFLICT(day,account) DO UPDATE SET requests=requests+1, errors=errors+excluded.errors, input=input+excluded.input, output=output+excluded.output, ms=ms+excluded.ms').run(day, row.accountId, row.status >= 400 ? 1 : 0, row.input || 0, row.output || 0, row.ms || 0);
    if (now - lastPrune > 60000) { db.query('DELETE FROM usage_daily WHERE day < ?').run(Math.floor(now / 86400000) - 400); db.query('DELETE FROM usage_keys_daily WHERE day < ?').run(Math.floor(now / 86400000) - 400); db.query('DELETE FROM usage_accounts_daily WHERE day < ?').run(Math.floor(now / 86400000) - 400); db.query('DELETE FROM usage_hourly WHERE hour < ?').run(Math.floor(now / 3600000) - 72); db.query('DELETE FROM requests WHERE time < ?').run(now - 7 * 86400000);
      // A busy gateway can log far more than a week's worth in a day: the newest 100000 rows are the most that are kept.
      db.query('DELETE FROM requests WHERE time <= (SELECT time FROM requests ORDER BY time DESC LIMIT 1 OFFSET 100000)').run();
      // Failures keep their shape record for the whole retention window; successes only the latest 50, as a baseline to compare with.
      db.exec('UPDATE requests SET detail=NULL WHERE detail IS NOT NULL AND status<400 AND id NOT IN (SELECT id FROM requests WHERE detail IS NOT NULL AND status<400 ORDER BY time DESC LIMIT 50)'); }
  });
  return (row:LogRow)=>{
    const now=Date.now();
    insert.immediate(row,now);
    if(now-lastPrune>60000)lastPrune=now;
  };
}
