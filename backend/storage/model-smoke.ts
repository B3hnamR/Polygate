import {Database} from 'bun:sqlite';
import {join} from 'node:path';
import {lstatSync} from 'node:fs';
import layout from '../../shared/storage/provider-layout.json';
import {dataPath,type Integration} from './provider-paths';
import {strict as assert} from 'node:assert';
import type {Model} from '../types';
import {models,commitCatalog,changeModels,removeModel} from '../state';

// Only called by the isolated desktop smoke harness. Check the Rust connection
// and an independent read-only connection can observe each other's commits under WAL.
export async function verifyModelWrites(){
  if(process.env.POLYGATE_HARNESS!=='1' || process.env.PG_V2_SMOKE!=='1')
    throw Error('Temporary smoke profile required');
  for(const kind of Object.keys(layout) as Integration[]){
    const data=lstatSync(dataPath(process.env.POLYGATE_STATE!,kind));
    assert.ok(data.isDirectory()&&!data.isSymbolicLink(),'Invalid provider layout for '+kind);
  }
  const db=new Database(join(process.env.POLYGATE_STATE!,'activity.sqlite'),{readonly:true});
  try { await verifyReadback(db); } finally { db.close(); }
}

async function verifyReadback(db:Database){
  const id='smoke/'+crypto.randomUUID();
  const model:Model={id,providerId:'smoke',upstreamId:'fixture',name:'模型 🌐',
    context:0,output:0,reasoning:false,tools:false,state:'unchecked',latency:0,
    score:50,priority:100,failCount:0,cooldownUntil:0,checkedAt:0,error:''};
  const query=db.query('SELECT data FROM models WHERE id=?');
  assert.equal(query.get(id),null);
  await commitCatalog([model],[]);
  try{
    assert.equal(models.get(id),model);
    assert.deepEqual(query.get(id),{data:JSON.stringify(model)});
    await changeModels(()=>({priority:77}),model);
    assert.equal(model.priority,77);
    assert.deepEqual(query.get(id),{data:JSON.stringify(model)});
  }finally{
    await removeModel(id);
  }
  assert.equal(query.get(id),null);
  assert.equal(models.has(id),false);
}
