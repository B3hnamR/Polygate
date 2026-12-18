// Bun stands in for SQLx here. The worker uses its actual desktop store.
import {Database} from 'bun:sqlite';
import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {randomBytes} from 'node:crypto';
import {mkdtempSync,readFileSync,rmSync,writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {createInterface} from 'node:readline';
import {fileURLToPath} from 'node:url';

const root=fileURLToPath(new URL('../',import.meta.url));
const dir=mkdtempSync(join(tmpdir(),'pg-model-check-'));
const script=`
  import assert from 'node:assert/strict';
  const {verifyModelWrites}=await import('./backend/storage/model-smoke');
  const {commitCatalog,models,db}=await import('./backend/state');
  await verifyModelWrites();
  const row={id:'fixture/old',providerId:'fixture'};
  await commitCatalog([row],[]);
  await assert.rejects(commitCatalog([{...row,id:'fixture/new'}],[row.id]),/commit/);
  assert.equal(models.get(row.id),row);
  assert.equal(models.has('fixture/new'),false);
  assert.deepEqual(db.query('SELECT id FROM models').all(),[{id:row.id}]);
  await commitCatalog([],[row.id]);
  assert.equal(models.size,0);
  process.exit(0);
`;
const env=Object.fromEntries(Object.entries(process.env).filter(([k])=>!k.startsWith('POLYGATE_')));
const worker=spawn(process.execPath,['--preload','./tests/setup.ts','-e',script],{
  cwd:root,windowsHide:true,stdio:['pipe','pipe','inherit'],
  env:{...env,POLYGATE_STATE:dir,POLYGATE_HARNESS:'1',PG_V2_SMOKE:'1',POLYGATE_V2_QUEUE:'synthetic'},
});
const stopped=new Promise((resolve,reject)=>{
  worker.once('exit',resolve);
  worker.once('error',reject);
});
const timer=setTimeout(()=>worker.kill(),15000);
let db, count=0;
try{
  for await(const line of createInterface({input:worker.stdout})){
    if(!line)continue;
    if(line==='PGI synthetic {}'){
      assert.ok(!db);
      writeFileSync(join(dir,'vault.key'),randomBytes(32),{flag:'wx'});
      db=new Database(join(dir,'activity.sqlite'));
      db.exec('PRAGMA journal_mode=WAL');
      const sql=name=>readFileSync(join(root,'native/src/storage/schema',name+'.sql'),'utf8');
      db.exec(sql('base'));
      db.exec(sql('fault'));
      db.exec('ALTER TABLE requests ADD COLUMN detail TEXT; ALTER TABLE requests ADD COLUMN session TEXT; ALTER TABLE requests ADD COLUMN accountId TEXT');
      db.exec(sql('rollups'));
      worker.stdin.write('I ok 0\n');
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
      if(id===5)throw Error('synthetic disk failure');
      for(const key of removed)db.query('DELETE FROM models WHERE id=?').run(key);
    });
    if(id===5)assert.throws(()=>apply.immediate(),/synthetic disk failure/);
    else apply.immediate();
    worker.stdin.write('M'+id+(id===5?' failed\n':' ok\n'));
  }
  assert.equal(await stopped,0);
  assert.equal(count,6);
  assert.deepEqual(db.query('SELECT id FROM models').all(),[]);
  console.log('Verified six worker writes, cross-connection reads, rollback and recovery.');
}finally{
  clearTimeout(timer);
  if(worker.exitCode===null)worker.kill();
  await stopped.catch(()=>{});
  db?.close();
  rmSync(dir,{recursive:true,force:true});
}
