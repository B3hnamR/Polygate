import {orderedWrites,type ModelWriter} from './model-writer';
import type { Database } from 'bun:sqlite';
import type { Model } from '../types';

export function modelStore(...source:[db:Database,write?:ModelWriter,initial?:Model[]]|[db:undefined,write:ModelWriter,initial:Model[]]) {
  const [db,write,initial]=source;
  const enqueue=orderedWrites(write);
  const models = new Map<string, Model>();
  const generations = new Map<string, number>();
  const instances = new WeakMap<Model, number>();

  function publish(m: Model) {
    models.set(m.id, m);
    instances.set(m, generations.get(m.id) ?? 0);
  }
  if(initial)initial.forEach(publish);
  else if(db)for (const row of db.query('SELECT data FROM models').all() as {data: string}[]) {
    try {
      const m = JSON.parse(row.data);
      if (typeof m?.id === 'string') publish(m);
    } catch { /* Leave broken rows for the next catalog refresh. */ }
  }

  function retire(id: string) {
    generations.set(id, (generations.get(id) ?? 0) + 1);
    models.delete(id);
  }

  const replace = db && !write ? localWriter(db) : undefined;

  function persist(updates:Model[],removed:string[],publishAll:()=>void){
    if(!updates.length&&!removed.length)return;
    if(write)return write(updates,removed).then(publishAll);
    if(!replace)throw Error("Missing model writer");
    replace.immediate(updates,removed);
    publishAll();
  }

  type Plan = {updates:Model[]; removed:string[]};
  function reconcileModels(plan:()=>Plan|undefined){
    return enqueue(()=>{
      const batch=plan();
      if(!batch)return;
      const {updates,removed}=batch;
      return persist(updates,removed,()=>{
        for(const m of updates)publish(m);
        for(const id of removed)retire(id);
      });
    });
  }

  function commitCatalog(updates:Model[],removed:string[]){
    return reconcileModels(()=>({updates,removed}));
  }

  function saveModel(m:Model){
    return reconcileModels(()=>{
      const previous=instances.get(m);
      if(previous!==undefined && (previous!==(generations.get(m.id)??0) || models.get(m.id)!==m))return;
      return {updates:[m],removed:[]};
    });
  }

  function removeModel(id:string){return commitCatalog([],[id]);}
  function removeModels(providerId:string){
    return reconcileModels(()=>({updates:[],removed:[...models.values()]
      .filter(m=>m.providerId===providerId).map(m=>m.id)}));
  }

  // Construct patches at the head of the queue, preserving other fields edited
  // since submission. Keep object identities stable for in-flight requests.
  function changeModels(change:(m:Model)=>Partial<Model>|undefined, target?:Model, done?:()=>void){
    return enqueue(()=>{
      if(target && models.get(target.id)!==target)return;
      const updates:Model[]=[];
      const originals:Model[]=[];
      for(const m of target?[target]:models.values()){
        const patch=change(m);
        if(!patch)continue;
        originals.push(m);
        updates.push({...m,...patch,id:m.id,providerId:m.providerId});
      }
      return persist(updates,[],()=>{
        updates.forEach((m,i)=>Object.assign(originals[i],m));
        done?.();
      });
    });
  }

  // A directly supplied model may learn its first output limit before discovery.
  // Never republish an object previously replaced or retired by this store.
  function learnOutput(m:Model,output:number){
    return enqueue(()=>{
      const current=models.get(m.id);
      if(current!==m && instances.has(m))return;
      const row=current??m;
      const learnedOutput=Math.min(row.learnedOutput||output,output);
      const change={learnedOutput,output:Math.min(row.output||output,learnedOutput)};
      return persist([{...row,...change}],[],()=>{
        Object.assign(m,change);
        Object.assign(row,change);
        if(!current)publish(m);
      });
    });
  }

  function resetCooldowns(){
    return changeModels(m=>m.cooldownUntil||m.state==='cooldown'
      ? {cooldownUntil:0,failCount:0,state:m.state==='cooldown'?'unchecked':m.state}
      : undefined);
  }

  return {drainModels:enqueue.drain,models,saveModel,removeModel,removeModels,commitCatalog,reconcileModels,changeModels,learnOutput,resetCooldowns};
}

function localWriter(db:Database){
  const upsert=db.query('INSERT OR REPLACE INTO models(id,data) VALUES (?,?)');
  const remove=db.query('DELETE FROM models WHERE id=?');
  return db.transaction((updates:Model[],removed:string[])=>{
    for(const m of updates)upsert.run(m.id,JSON.stringify(m));
    for(const id of removed)remove.run(id);
  });
}
