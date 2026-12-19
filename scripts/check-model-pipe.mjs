import {prepareProviderData} from '../backend/storage/provider-paths.ts';
import {insertHistory} from './activity-parent.mjs';
// Bun stands in for SQLx here. The worker uses its actual desktop store.
import {Database} from 'bun:sqlite';
import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {randomBytes} from 'node:crypto';
import {mkdtempSync,readFileSync,rmSync,writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join,resolve} from 'node:path';
import {createInterface} from 'node:readline';
import {fileURLToPath} from 'node:url';

const root=fileURLToPath(new URL('../',import.meta.url));
const dir=mkdtempSync(join(tmpdir(),'pg-model-check-'));

const env=Object.fromEntries(Object.entries(process.env).filter(([k])=>!k.startsWith('POLYGATE_')));
if(process.argv[2])env.POLYGATE_V2_VAULT=resolve(process.argv[2]);
const worker=spawn(process.execPath,['--preload','./tests/setup.ts','./scripts/model-pipe.fixture.mjs'],{
  cwd:root,windowsHide:true,stdio:['pipe','pipe','inherit'],
  env:{...env,POLYGATE_STATE:dir,POLYGATE_HARNESS:'1',PG_V2_SMOKE:'1',POLYGATE_V2_QUEUE:'synthetic'},
});
const stopped=new Promise((resolve,reject)=>{
  worker.once('exit',resolve);
  worker.once('error',reject);
});
const timer=setTimeout(()=>worker.kill(),15000);
let db, count=0, history=0;
try{
  for await(const line of createInterface({input:worker.stdout})){
    if(!line)continue;
    if(line==='PGI synthetic {}'){
      assert.ok(!db);
      writeFileSync(join(dir,'vault.key'),randomBytes(32),{flag:'wx'});
      prepareProviderData(dir);
      db=new Database(join(dir,'activity.sqlite'));
      db.exec('PRAGMA journal_mode=WAL');
      const sql=name=>readFileSync(join(root,'native/src/storage/schema',name+'.sql'),'utf8');
      db.exec(sql('base'));
      db.exec(sql('fault'));
      db.exec('ALTER TABLE requests ADD COLUMN detail TEXT; ALTER TABLE requests ADD COLUMN session TEXT; ALTER TABLE requests ADD COLUMN accountId TEXT');
      db.exec(sql('rollups'));
      worker.stdin.write('P {}\nI ok 0\n');
      continue;
    }
    if(line.startsWith('PGW synthetic ')){
      assert.ok(!line.includes('private-value'));
      const frame=JSON.parse(line.slice('PGW synthetic '.length));
      const {id,row,op}=frame;
      assert.equal(id,++history);
      assert.equal(op,['append','append','append','clear','event','route','route','purge'][id-1]);
      if(op==='clear')db.exec('DELETE FROM requests');
      else if(op==='event')db.query('INSERT INTO events(time,level,source,message,detail) VALUES (?,?,?,?,?)')
        .run(frame.time,frame.level,frame.source,frame.message,frame.detail);
      else if(op==='route')db.query('INSERT INTO route_outcomes VALUES (?,?,?,1) ON CONFLICT(day,route,outcome) DO UPDATE SET n=n+1')
        .run(Math.floor(frame.time/86400000),frame.route,frame.outcome);
      else if(op==='purge')db.exec('DELETE FROM events');
      else if(id===1)assert.throws(()=>insertHistory(root,db,row),/rollup error/);
      else insertHistory(root,db,row);
      worker.stdin.write('W'+id+(id===1?' failed\n':' ok\n'));
      continue;
    }
    assert.ok(line.startsWith('PGM synthetic '));
    const {id,updates,removed}=JSON.parse(line.slice('PGM synthetic '.length));
    assert.equal(id,++count);
    const apply=db.transaction(()=>{
      for(const [key,data] of updates){
        assert.equal(JSON.parse(data).id,key);
        db.query('INSERT OR REPLACE INTO models VALUES (?,?)').run(key,data);
      }
      for(const key of removed)db.query('DELETE FROM models WHERE id=?').run(key);
    });
    if(id===5)assert.throws(()=>apply.immediate(),/synthetic disk failure/);
    else apply.immediate();
    worker.stdin.write('M'+id+(id===5?' failed\n':' ok\n'));
  }
  assert.equal(await stopped,0);
  assert.equal(count,6);
  assert.equal(history,8);
  assert.deepEqual(db.query('SELECT id FROM models').all(),[]);
  console.log('Verified six model and eight history and telemetry writes, cross-connection reads, failed restore and snapshot recovery.');
}finally{
  clearTimeout(timer);
  if(worker.exitCode===null)worker.kill();
  await stopped.catch(()=>{});
  db?.close();
  rmSync(dir,{recursive:true,force:true});
}
