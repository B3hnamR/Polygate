import {Database} from 'bun:sqlite';
import {expect,test} from 'bun:test';
import {modelStore} from '../backend/storage/models';
import type {ModelWriter} from '../backend/storage/model-writer';
import type {Model} from '../backend/types';

const row=()=>({id:'demo/a',providerId:'demo',priority:10,state:'unchecked'} as Model);
function setup(write:ModelWriter){
  const db=new Database(':memory:');
  db.exec('CREATE TABLE models(id TEXT PRIMARY KEY,data TEXT NOT NULL)');
  const m=row();
  db.query('INSERT INTO models VALUES (?,?)').run(m.id,JSON.stringify(m));
  // A desktop store must never attempt a direct SQLite write.
  db.exec('PRAGMA query_only=ON');
  const store=modelStore(db,write);
  return {db,store,m:store.models.get(m.id)!};
}

test('failed batch never publishes and successful replacement retires stale references',async()=>{
  let failed=true;
  const {db,store,m}=setup(async()=>{if(failed)throw Error('disk error');});
  try {
    await expect(store.commitCatalog([{...m,id:'demo/b'}],[m.id])).rejects.toThrow('disk error');
    expect(store.models.get(m.id)).toBe(m);
    expect(store.models.has('demo/b')).toBe(false);
    failed=false;
    await store.removeModels('demo');
    const fresh=row();
    await store.saveModel(fresh);
    await store.saveModel(m);
    await store.changeModels(()=>({priority:99}),m);
    await store.learnOutput(m,1024);
    expect(fresh.output).toBeUndefined();
    expect(store.models.get(m.id)).toBe(fresh);
    expect(fresh.priority).toBe(10);
  } finally {db.close();}
});

test('queued edits read committed state and a failed patch preserves the published object',async()=>{
  const gate=Promise.withResolvers<void>();
  const writes:Model[]=[];
  const {db,store,m}=setup(async updates=>{
    writes.push(updates[0]);
    if(writes.length===1)await gate.promise;
    if(writes.length===3)throw Error('disk error');
  });
  try {
    const first=store.changeModels(()=>({priority:40}),m);
    const second=store.changeModels(()=>({score:80}),m);
    let drained=false;
    const drain=store.drainModels().then(()=>{drained=true;});
    await Promise.resolve();
    expect(drained).toBe(false);
    expect(writes.length).toBe(1);
    expect(m.priority).toBe(10);
    gate.resolve();
    await drain;
    expect(drained).toBe(true);
    expect(writes.length).toBe(2);
    await Promise.all([first,second]);
    expect(writes[1]).toMatchObject({priority:40,score:80});
    expect(store.models.get(m.id)).toBe(m);
    await expect(store.changeModels(()=>({priority:11}),m)).rejects.toThrow('disk error');
    expect(m.priority).toBe(40);
    await store.changeModels(()=>({priority:12}),m);
    expect(m.priority).toBe(12);
  } finally {db.close();}
});
